//! Incremental estimates for the root store. Never writes memberships or opens originals.
use super::{Counts, Timing};
use crate::{annotations, inventory::Inventory, policy, similarity};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    time::{Duration, Instant},
};

const CHUNK: usize = 16;
const CHUNKS: usize = 8;
type Timeline = BTreeMap<(i64, i64), i64>;

// Each timeline is one compatible clock. Inserting an earlier capture can
// bridge sessions or shift a burst boundary. Walk ordered times, not files.
fn count_runs(lines: &HashMap<String, Timeline>, gap: i64, span: i64) -> u64 {
    let mut result = 0;
    for line in lines.values() {
        let (mut first, mut end, mut n) = (0i64, 0i64, 0usize);
        for (&(start, _), &stop) in line {
            if n == 0 || start.saturating_sub(end) > gap || start.saturating_sub(first) > span {
                n = 0;
                first = start;
                end = start;
            }
            n += 1;
            if n == 2 {
                result += 1;
            }
            end = end.max(stop);
        }
    }
    result
}

#[derive(Default)]
pub(crate) struct Preview {
    key: Option<(i64, String, PathBuf)>,
    after: i64,
    target: i64,
    processed: u64,
    counts: Counts,
    stamps: HashSet<String>,
    digests: HashMap<String, bool>,
    explicit: HashMap<String, bool>,
    anchors: HashSet<(i64, &'static str)>,
    visual: similarity::Index,
    sessions: HashMap<String, Timeline>,
    bursts: HashMap<String, Timeline>,
    pub(crate) summary: Option<Value>,
}

struct Observation {
    id: i64,
    stamp: String,
    digest: String,
    burst: Option<String>,
    video: bool,
    duration: Option<f64>,
    device: Option<String>,
    time: Option<String>,
    samples: Option<String>,
}
impl Preview {
    pub(super) fn through(&self) -> i64 {
        self.after
    }

    pub(crate) fn pending(&self) -> bool {
        self.after < self.target
    }

    fn add(&mut self, o: Observation) {
        self.counts.current += 1;
        if !self.stamps.insert(o.stamp.clone()) {
            self.counts.links += 1;
            return;
        }
        let groups = &mut self.counts.groups;
        let explicit = o.burst.is_some();
        if let Some(tag) = o.burst {
            self.explicit
                .entry(tag)
                .and_modify(|seen| {
                    if !*seen {
                        *groups.entry("burst".into()).or_default() += 1;
                    }
                    *seen = true;
                })
                .or_insert(false);
        }
        if let Some(has_copy) = self.digests.get_mut(&o.digest) {
            if !*has_copy {
                *groups.entry("exact".into()).or_default() += 1;
                *has_copy = true;
            }
            self.counts.copies += 1;
            let bytes = o
                .stamp
                .rsplit(':')
                .nth(1)
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            self.counts.bytes = self.counts.bytes.saturating_add(bytes);
            return;
        }
        self.digests.insert(o.digest, false);
        if let Some(raw) = o.samples
            && let Ok(samples) = serde_json::from_str(&raw)
            && let Some((anchor, kind, _)) = self.visual.add(o.id, o.video, o.duration, &samples)
            && self.anchors.insert((anchor, kind))
        {
            *groups.entry(kind.into()).or_default() += 1;
        }
        let Some(time) = o.time.and_then(|t| serde_json::from_str::<Value>(&t).ok()) else {
            return;
        };
        let utc = time["utc_ms"].as_i64();
        let Some(start) = utc.or_else(|| time["local_ms"].as_i64()) else {
            return;
        };
        let duration = o
            .duration
            .filter(|d| (0.0..=604800.0).contains(d))
            .unwrap_or(0.0);
        let device = o.device.map(|d| format!("{}:{d}", utc.is_some()));
        let clock = if utc.is_some() {
            String::new()
        } else if let Some(d) = &device {
            d.clone()
        } else {
            return;
        };
        self.sessions.entry(clock).or_default().insert(
            (start, o.id),
            start.saturating_add((duration * 1000.0).round() as i64),
        );
        if !o.video
            && !explicit
            && time["fraction_digits"].as_u64().unwrap_or(0) > 0
            && let Some(d) = device
        {
            self.bursts
                .entry(d)
                .or_default()
                .insert((start, o.id), start);
        }
    }

    pub(crate) fn update(&mut self, inv: &Inventory, q: &Value, timing: Timing) -> Result<()> {
        let (Some(scan), Some(tools)) = (q["scan"].as_i64(), q["tools"].as_str()) else {
            *self = Self::default();
            return Ok(());
        };
        let path = if let Some(root) = policy::private_root(inv.root())? {
            root.join(policy::PRIVATE_DIR)
                .join(annotations::PRIVATE_STORE)
        } else {
            inv.database.clone()
        };
        let processed = q["processed"].as_u64().unwrap_or(0);
        let target = q["cursor"]
            .as_i64()
            .unwrap_or(if processed > 0 { i64::MAX } else { 0 });
        let key = (scan, tools.to_owned(), path.clone());
        if self.key.as_ref() != Some(&key) || processed < self.processed || target < self.target {
            *self = Self {
                key: Some(key),
                ..Default::default()
            };
        }
        self.target = target;
        self.processed = processed;
        if !self.pending() {
            return Ok(());
        }
        let meta = std::fs::symlink_metadata(&path)?;
        ensure!(
            meta.is_file() && !policy::linked(&meta),
            "invalid observation store"
        );
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        // Yield to a writer rather than waiting on the default five-second timeout.
        db.busy_timeout(Duration::from_millis(10))?;
        let started = Instant::now();
        let mut ids = inv.db.prepare(
            "SELECT id FROM files WHERE root=?1 AND id>?2 AND id<=?3 ORDER BY id LIMIT ?4",
        )?;
        let mut read=db.prepare("SELECT file,stamp,digest,json_extract(observation,'$.burst'),
            json_extract(observation,'$.kind')='video',json_extract(observation,'$.duration_seconds'),
            json_extract(observation,'$.device'),json_extract(observation,'$.capture_time'),
            json_extract(observation,'$.samples') FROM json_each(?2) AS batch CROSS JOIN media_observations AS o
            WHERE o.root=?1 AND o.file=batch.value AND o.extractor=?3 ORDER BY o.file")?;
        for _ in 0..CHUNKS {
            let page = ids
                .query_map(
                    params![inv.root_key, self.after, target, CHUNK as i64],
                    |r| r.get::<_, i64>(0),
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let rows = read
                .query_map(
                    params![inv.root_key, serde_json::to_string(&page)?, tools],
                    |r| {
                        Ok(Observation {
                            id: r.get(0)?,
                            stamp: r.get(1)?,
                            digest: r.get(2)?,
                            burst: r.get(3)?,
                            video: r.get(4)?,
                            duration: r.get(5)?,
                            device: r.get(6)?,
                            time: r.get(7)?,
                            samples: r.get(8)?,
                        })
                    },
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            // Release the read transaction before hashing, comparing or sorting.
            for row in rows {
                self.add(row);
            }
            self.after = if page.len() < CHUNK {
                target
            } else {
                page[CHUNK - 1]
            };
            if !self.pending() || started.elapsed() >= Duration::from_millis(25) {
                break;
            }
        }
        let c = &mut self.counts;
        c.groups.insert(
            "session".into(),
            count_runs(
                &self.sessions,
                i64::from(timing.session_gap_s) * 1000,
                i64::MAX,
            ),
        );
        c.groups.insert(
            "inferred_burst".into(),
            count_runs(
                &self.bursts,
                timing.burst_gap_ms.into(),
                timing.burst_span_ms.into(),
            ),
        );
        self.summary = Some(
            json!({"current":c.current,"groups":c.groups,"duplicate_copies":c.copies,"hard_link_paths":c.links,"candidate_bytes":c.bytes}),
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn preview_matches_grouping_and_honours_checkpoint() {
        let dir = std::env::temp_dir().join(format!("filepnt-preview-{}", std::process::id()));
        let root = dir.join("root");
        fs::create_dir_all(&root).unwrap();
        for i in 0..5 {
            let mut data = include_bytes!("../../tests/fixtures/camera.jpg").to_vec();
            data.push(i);
            fs::write(root.join(format!("{i}.jpg")), data).unwrap();
        }
        fs::copy(root.join("0.jpg"), root.join("copy.jpg")).unwrap();
        fs::hard_link(root.join("0.jpg"), root.join("link.jpg")).unwrap();
        let mut inv = Inventory::open(&dir.join("index.sqlite3"), &root).unwrap();
        inv.scan_with_scope("cli:terminal", false).unwrap();
        crate::media::analyze(&inv, 0, 10, 1, Some("run"), None, "cli:terminal").unwrap();
        let mut q = crate::media_queue::load(&inv).unwrap().unwrap();
        let db = Connection::open(&inv.database).unwrap();
        let ids = db
            .prepare("SELECT file FROM media_observations ORDER BY file")
            .unwrap()
            .query_map([], |r| r.get::<_, i64>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(ids.len(), 7);
        let timing = Timing {
            burst_gap_ms: 2000,
            burst_span_ms: 30000,
            session_gap_s: 1800,
        };
        let mut p = Preview::default();
        let before = inv.db.total_changes();
        let version: i64 = db
            .query_row("PRAGMA data_version", [], |r| r.get(0))
            .unwrap();
        q["cursor"] = json!(ids[1]);
        q["processed"] = json!(2);
        p.update(&inv, &q, timing).unwrap();
        assert_eq!(p.counts.current, 2);
        // A busy database must never make the viewer take the worker lease.
        let lease = inv.writer_lock().unwrap();
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        q["cursor"] = Value::Null;
        q["processed"] = json!(7);
        p.update(&inv, &q, timing).unwrap();
        db.execute_batch("ROLLBACK").unwrap();
        drop(lease);
        assert!(!p.pending());
        assert_eq!(
            (p.counts.current, p.counts.copies, p.counts.links),
            (7, 1, 1)
        );
        assert_eq!(inv.db.total_changes(), before);
        assert_eq!(
            db.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            version
        );
        let mut older = q.clone();
        older["cursor"] = json!(ids[1]);
        older["processed"] = json!(2);
        let mut late = Preview::default();
        super::super::checkpoint::advance(&inv, &mut late, &older, timing).unwrap();
        assert_eq!(
            super::super::checkpoint::load(&inv, &q).unwrap().unwrap()["current"],
            7
        );
        let saved = super::super::group(&inv, "cli:terminal", timing).unwrap();
        let live = p.summary.as_ref().unwrap();
        for k in [
            "current",
            "duplicate_copies",
            "hard_link_paths",
            "candidate_bytes",
        ] {
            assert_eq!(live[k], saved[k]);
        }
        for (k, v) in saved["groups"].as_object().unwrap() {
            assert_eq!(&live["groups"][k], v);
        }
        q["cursor"] = json!(ids[0]);
        q["processed"] = json!(1);
        p.update(&inv, &q, timing).unwrap();
        assert_eq!(p.counts.current, 1);
        q["tools"] = json!("other");
        p.update(&inv, &q, timing).unwrap();
        assert_eq!(p.counts.current, 0);
        drop((inv, db));
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn catch_up_is_bounded_and_does_not_replay_a_page() {
        let dir = std::env::temp_dir().join(format!("filepnt-catchup-{}", std::process::id()));
        let root = dir.join("root");
        fs::create_dir_all(&root).unwrap();
        let inv = Inventory::open(&dir.join("index.sqlite3"), &root).unwrap();
        inv.db.execute_batch("CREATE TABLE media_observations(root BLOB,file INTEGER,stamp TEXT,digest TEXT,extractor TEXT,observation TEXT,PRIMARY KEY(root,file))").unwrap();
        let n = (CHUNK * CHUNKS + 1) as i64;
        for i in 1..=n {
            inv.db
                .execute(
                    "INSERT INTO files(root,native_path,path,metadata) VALUES(?1,?2,?3,'{}')",
                    params![inv.root_key, i.to_le_bytes().as_slice(), i.to_string()],
                )
                .unwrap();
            inv.db.execute("INSERT INTO media_observations VALUES(?1,?2,?3,'same','fixture','{\"kind\":\"image\"}')",params![inv.root_key,i,format!("{i}:42:0")]).unwrap();
        }
        let q = json!({"scan":1,"tools":"fixture","processed":n,"cursor":null});
        let timing = Timing {
            burst_gap_ms: 2000,
            burst_span_ms: 30000,
            session_gap_s: 1800,
        };
        let mut p = Preview::default();
        p.update(&inv, &q, timing).unwrap();
        assert!(p.pending());
        assert!(p.counts.current < n as u64);
        for _ in 0..n {
            if !p.pending() {
                break;
            }
            p.update(&inv, &q, timing).unwrap();
        }
        assert!(!p.pending());
        p.update(&inv, &q, timing).unwrap();
        assert_eq!(p.counts.current, n as u64);
        assert_eq!(p.counts.copies, n as u64 - 1);
        assert_eq!(p.counts.groups["exact"], 1);
        drop(inv);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn later_capture_bridges_sessions_without_recounting_visual_matches() {
        let mut p = Preview::default();
        for (id, start) in [0, 1000, 3000000, 3001000, 1500000].into_iter().enumerate() {
            p.add(Observation {
                id: id as i64,
                stamp: format!("{id}:42:0"),
                digest: id.to_string(),
                device: Some("camera".into()),
                video: false,
                duration: None,
                time: Some(json!({"utc_ms":start,"fraction_digits":3}).to_string()),
                samples: Some(json!([{"dhash":"aaaa5555aaaa5555","mean_luma":100}]).to_string()),
                burst: (id <= 1).then(|| "burst".into()),
            });
            if id == 3 {
                assert_eq!(count_runs(&p.sessions, 1800000, i64::MAX), 2);
            }
        }
        assert_eq!(count_runs(&p.sessions, 1800000, i64::MAX), 1);
        assert_eq!(count_runs(&p.bursts, 2000, 30000), 1);
        assert_eq!(p.counts.groups["burst"], 1);
        assert_eq!(p.counts.groups["similar_photo"], 1);
    }
}
