//! Rebuild deterministic memberships from current observations within one privacy boundary.
pub(crate) mod checkpoint;
pub(crate) mod preview;
use crate::{
    annotations::{self, Privacy, Store},
    fs_scope,
    inventory::Inventory,
    policy,
};
use anyhow::{Result, ensure};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    path::PathBuf,
};

#[derive(Default)]
struct Counts {
    current: u64,
    skipped: u64,
    setup: u64,
    copies: u64,
    links: u64,
    bytes: u64,
    capped: usize,
    groups: BTreeMap<String, u64>,
}

#[derive(Debug)]
struct Frame {
    id: i64,
    start: i64,
    end: i64,
    utc: bool,
    device: Option<String>,
    explicit: bool,
    precise: bool,
    still: bool,
    digest: String,
}

// A known offset allows comparison across devices. A floating time requires a device.
fn clusters(
    rows: &mut [Frame],
    burst: bool,
    gap: i64,
    span: i64,
    mut emit: impl FnMut(&[i64]) -> Result<()>,
) -> Result<()> {
    let key = |r: &Frame| {
        (
            r.utc,
            if burst || !r.utc {
                r.device.as_deref().unwrap_or("").to_owned()
            } else {
                String::new()
            },
        )
    };
    rows.sort_by_cached_key(|r| (key(r), r.start, r.id));
    let mut current = None;
    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    let (mut first, mut end) = (0, 0);
    for r in rows.iter() {
        if (!r.utc && r.device.is_none())
            || (burst && (!r.still || !r.precise || r.explicit || r.device.is_none()))
        {
            continue;
        }
        let group = key(r);
        if current.as_ref() != Some(&group) || r.start - end > gap || r.start - first > span {
            if ids.len() >= 2 {
                emit(&ids)?;
            }
            ids.clear();
            seen.clear();
            current = Some(group);
            first = r.start;
            end = r.start;
        }
        if !seen.insert(&r.digest) {
            continue;
        }
        ids.push(r.id);
        end = end.max(if burst { r.start } else { r.end });
    }
    if ids.len() >= 2 {
        emit(&ids)?;
    }
    Ok(())
}

#[derive(Clone, Copy, clap::Args, serde::Serialize, serde::Deserialize)]
pub(crate) struct Timing {
    #[arg(long, default_value_t = 2000)]
    pub burst_gap_ms: u32,
    #[arg(long, default_value_t = 30000)]
    pub burst_span_ms: u32,
    #[arg(long, default_value_t = 1800)]
    pub session_gap_s: u32,
}

fn rebuild(
    timing: Timing,
    db: &Connection,
    root: &[u8],
    active: &[(i64, String)],
    counts: &mut Counts,
) -> Result<()> {
    let tx = db.unchecked_transaction()?;
    tx.execute_batch(
        "DROP TABLE IF EXISTS temp.active_media;
 CREATE TEMP TABLE active_media(file INTEGER PRIMARY KEY,stamp TEXT NOT NULL);",
    )?;
    {
        let mut insert = tx.prepare("INSERT INTO active_media VALUES(?1,?2)")?;
        for (id, stamp) in active {
            insert.execute(params![id, stamp])?;
        }
    }
    let mut frames = Vec::new();
    let mut copies = std::collections::HashMap::new();
    let mut identities = HashSet::new();
    let before = counts.current;
    let mut similarity = crate::similarity::Index::default();
    let mut candidates = Vec::new();
    {
        let mut read = tx.prepare(
            "SELECT o.file,o.stamp,o.digest,
 json_extract(o.observation,'$.capture_time'),json_extract(o.observation,'$.device'),
 json_extract(o.observation,'$.duration_seconds'),json_extract(o.observation,'$.kind'),
 json_extract(o.observation,'$.burst') IS NOT NULL,json_extract(o.observation,'$.samples')
 FROM media_observations o JOIN active_media a USING(file,stamp) WHERE o.root=?1 ORDER BY o.file",
        )?;
        let mut rows = read.query([root])?;
        while let Some(row) = rows.next()? {
            counts.current += 1;
            let id = row.get(0)?;
            let stamp: String = row.get(1)?;
            let digest: String = row.get(2)?;
            if !identities.insert(stamp.clone()) {
                counts.links += 1;
                continue;
            }
            if copies.insert(digest.clone(), id).is_some() {
                counts.copies += 1;
                if let Some(len) = stamp.rsplit(':').nth(1).and_then(|n| n.parse::<u64>().ok()) {
                    counts.bytes = counts.bytes.saturating_add(len);
                }
                continue;
            }
            if let Some(raw) = row.get::<_, Option<String>>(8)?
                && let Some((anchor, kind, _)) = similarity.add(
                    id,
                    row.get::<_, String>(6)? == "video",
                    row.get(5)?,
                    &serde_json::from_str(&raw)?,
                )
            {
                candidates.push((id, anchor, kind));
            }
            let Some(time) = row.get::<_, Option<String>>(3)? else {
                continue;
            };
            let time: Value = serde_json::from_str(&time)?;
            let utc = time["utc_ms"].as_i64();
            let Some(start) = utc.or_else(|| time["local_ms"].as_i64()) else {
                continue;
            };
            let duration = row
                .get::<_, Option<f64>>(5)?
                .filter(|d| (0.0..=604800.0).contains(d))
                .unwrap_or_default();
            frames.push(Frame {
                id,
                start,
                end: start + (duration * 1000.0).round() as i64,
                utc: utc.is_some(),
                device: row.get(4)?,
                explicit: row.get(7)?,
                precise: time["fraction_digits"].as_u64().unwrap_or_default() > 0,
                still: row.get::<_, String>(6)? == "image",
                digest,
            });
        }
    }
    counts.capped += similarity.capped;
    counts.skipped += active.len() as u64 - (counts.current - before);
    tx.execute(
        "DELETE FROM media_members WHERE root=?1 AND kind IN ('session','inferred_burst','visual','similar_photo','similar_video','overlap')",
        [root],
    )?;
    {
        let mut put = tx.prepare("INSERT INTO media_members VALUES(?1,?2,?3,?4)")?;
        let mut anchor_seen = HashSet::new();
        for (id, anchor, kind) in candidates {
            let group = format!("v1:{anchor}");
            if anchor_seen.insert((anchor, kind)) {
                put.execute(params![root, anchor, kind, group])?;
            }
            put.execute(params![root, id, kind, group])?;
        }
        for (kind, burst, gap, span) in [
            (
                "session",
                false,
                i64::from(timing.session_gap_s) * 1000,
                i64::MAX,
            ),
            (
                "inferred_burst",
                true,
                i64::from(timing.burst_gap_ms),
                i64::from(timing.burst_span_ms),
            ),
        ] {
            clusters(&mut frames, burst, gap, span, |ids| {
                let group = format!("v1:{}", ids[0]);
                for id in ids {
                    put.execute(params![root, id, kind, group])?;
                }
                Ok(())
            })?;
        }
    }
    {
        let mut q = tx.prepare(
            "SELECT kind,count(*) FROM (SELECT m.kind,m.evidence FROM media_members m
 JOIN media_observations o USING(root,file) JOIN active_media a USING(file,stamp)
 WHERE m.root=?1 GROUP BY m.kind,m.evidence HAVING COUNT(DISTINCT o.stamp)>1) GROUP BY kind",
        )?;
        let mut rows = q.query([root])?;
        while let Some(row) = rows.next()? {
            *counts.groups.entry(row.get(0)?).or_default() += u64::try_from(row.get::<_, i64>(1)?)?;
        }
    }
    tx.execute_batch("DROP TABLE temp.active_media")?;
    tx.commit()?;
    Ok(())
}

pub(crate) fn group(inv: &Inventory, actor: &str, timing: Timing) -> Result<Value> {
    ensure!(
        timing.burst_gap_ms > 0 && timing.burst_span_ms > 0 && timing.session_gap_s > 0,
        "grouping intervals must be positive"
    );
    let _lock = inv.writer_lock()?;
    let mut progress = crate::progress::Progress::start(inv, crate::progress::Job::Group, None);
    let mut scopes = BTreeMap::<Option<PathBuf>, Vec<(i64, PathBuf)>>::new();
    let mut privacy = Privacy::default();
    let mut counts = Counts::default();
    {
        let mut q=inv.db.prepare("SELECT id,native_path,metadata FROM files WHERE root=?1 AND json_extract(metadata,'$.kind') IN ('image','video') ORDER BY id")?;
        let mut rows = q.query([&inv.root_key])?;
        while let Some(r) = rows.next()? {
            let id = r.get(0)?;
            let path = crate::inventory::key_path(&r.get::<_, Vec<u8>>(1)?);
            let meta = serde_json::from_str::<Value>(&r.get::<_, String>(2)?)?;
            if policy::private_storage(&path) || inv.is_sensitive(&path, &meta)? {
                counts.skipped += 1;
                continue;
            }
            let scope = privacy.file_root(&inv.root.join(&path))?;
            scopes.entry(scope).or_default().push((id, path));
        }
    }
    for (scope, active) in scopes {
        let db = match scope {
            Some(root) => {
                if !annotations::private_store_exists(&root) {
                    counts.setup += active.len() as u64;
                    continue;
                }
                ensure!(policy::has_marker(&root)?, "private boundary changed");
                Store::Private(annotations::private_store(&root)?)
            }
            None => Store::Main(&inv.db),
        };
        if !annotations::has_table(&db, "media_observations")? {
            counts.setup += active.len() as u64;
            continue;
        }
        let observed = db
            .prepare("SELECT file FROM media_observations WHERE root=?1")?
            .query_map([&inv.root_key], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<HashSet<_>>>()?;
        let mut stamped = Vec::new();
        for (id, path) in active {
            progress.step(false);
            if !observed.contains(&id) {
                counts.setup += 1;
                continue;
            }
            if let Ok(stamp) = fs_scope::quick_revision(inv.root(), &path) {
                stamped.push((id, stamp));
            } else {
                counts.skipped += 1;
            }
        }
        rebuild(timing, &db, &inv.root_key, &stamped, &mut counts)?;
    }
    let summary = json!({"timing":timing,"current":counts.current,"skipped":counts.skipped,"needs_analysis":counts.setup,"groups":counts.groups,"duplicate_copies":counts.copies,"hard_link_paths":counts.links,"candidate_bytes":counts.bytes,"similarity_index_capped":counts.capped});
    inv.db.execute(
        "INSERT INTO events(root,actor,kind,after) VALUES(?1,?2,'media_grouped',?3)",
        params![inv.root_key, actor, summary.to_string()],
    )?;
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn frame(id: i64, start: i64) -> Frame {
        Frame {
            id,
            start,
            end: start,
            utc: true,
            device: Some("camera".into()),
            explicit: false,
            precise: true,
            still: true,
            digest: id.to_string(),
        }
    }
    #[test]
    fn session_overlaps_recording_and_burst_excludes_explicit_and_coarse() {
        let mut rows = vec![
            frame(1, 0),
            frame(2, 500),
            frame(3, 1500),
            frame(4, 2200),
            frame(5, 2500),
            frame(6, 2_000_000),
        ];
        rows[0].still = false;
        rows[0].end = 1_000_000;
        rows[1].explicit = true;
        rows[2].precise = false;
        let mut groups = vec![];
        clusters(&mut rows, true, 2000, 30000, |ids| {
            groups.push(ids.to_vec());
            Ok(())
        })
        .unwrap();
        assert_eq!(groups, [vec![4, 5]]);
        groups.clear();
        clusters(&mut rows, false, 1_800_000, i64::MAX, |ids| {
            groups.push(ids.to_vec());
            Ok(())
        })
        .unwrap();
        assert_eq!(groups, [vec![1, 2, 3, 4, 5, 6]]);
    }
    #[test]
    fn separate_devices_and_bound_span() {
        let mut rows: Vec<_> = (0..19).map(|i| frame(i, i * 2000)).collect();
        rows[18].device = Some("other".into());
        let mut sizes = vec![];
        clusters(&mut rows, true, 2000, 30000, |ids| {
            sizes.push(ids.len());
            Ok(())
        })
        .unwrap();
        assert_eq!(sizes, [16, 2]);
    }
}
