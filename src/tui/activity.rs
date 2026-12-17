//! Keep only event IDs and inferred file IDs in chronological order.
//! New events append without displacing older entries in memory.
use super::{Inventory, ROWS, Result, Value, catalog, index::Index};
use rusqlite::params;
use serde_json::json;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Activity {
    pub(super) nav: Index,
    keys: Vec<(i64, i64)>,
    first: i64,
    last: i64,
}

impl Activity {
    pub(super) fn refresh(&mut self, inv: &Inventory) -> Result<()> {
        let all = catalog::all(inv);
        let filter = if all { "" } else { " WHERE root=:root" };
        let edge = |op: &str| -> Result<i64> {
            let sql = format!("SELECT coalesce({op}(id),0) FROM events{filter}");
            let mut stmt = inv.db.prepare(&sql)?;
            if !all {
                stmt.raw_bind_parameter(1, &inv.root_key)?;
            }
            Ok(stmt.raw_query().next()?.unwrap().get(0)?)
        };
        let first = edge("min")?;
        let last = edge("max")?;
        if self.first == first && self.last == last {
            return Ok(());
        }
        let old = self.keys.len();
        let selected = self.keys.iter().rev().nth(self.nav.position).copied();
        let mut reset = self.first != first || last < self.last;
        loop {
            let mut rescan = false;
            if reset {
                self.keys.clear();
            }
            let mut legacy_pages = BTreeMap::<Vec<u8>, Vec<(i64, usize)>>::new();
            let mut stmt=inv.db.prepare("SELECT id, CASE WHEN path IS NOT NULL THEN 1
                WHEN json_type(after,'$.file_id')='integer' THEN 1 ELSE 0 END,
                CASE WHEN kind='media_analysis' THEN json_extract(after,'$.processed') END,root,kind
                FROM events WHERE id>?1 AND (?2 OR root=?3) AND kind!='sensitive_detected' ORDER BY id")?;
            let mut rows = stmt.query(params![
                if reset { 0 } else { self.last },
                all,
                inv.root_key
            ])?;
            while let Some(r) = rows.next()? {
                let id = r.get(0)?;
                if r.get::<_, bool>(1)? {
                    self.keys.push((id, 0));
                } else if let Some(count) = r.get::<_, Option<u32>>(2)? {
                    legacy_pages
                        .entry(r.get(3)?)
                        .or_default()
                        .push((id, count as usize));
                } else if !reset && r.get_ref(4)?.as_str()? == "scan_completed" {
                    rescan = true;
                    break;
                }
            }
            if rescan || (!reset && !legacy_pages.is_empty()) {
                reset = true;
                continue;
            }

            if !legacy_pages.is_empty() {
                for (root, pages) in legacy_pages {
                    let mut files = legacy(inv, &root, pages.last().unwrap().0)?.into_iter();
                    for (id, count) in pages.into_iter().rev() {
                        self.keys
                            .extend(files.by_ref().take(count).map(|file| (id, file)));
                    }
                }
                self.keys.sort_unstable();
            }
            break;
        }
        self.first = first;
        self.last = last;
        self.nav.total = self.keys.len();
        if self.nav.position != 0
            && let Some(key) = selected
            && let Ok(idx) = self.keys.binary_search(&key)
        {
            self.nav.position = self.keys.len() - 1 - idx;
        }
        if reset {
            self.search(inv, 0)?;
        } else if self.keys.len() > old {
            let added = self.keys.len() - old;
            for hit in &mut self.nav.hits {
                *hit += added;
            }
            self.search(inv, old)?;
        }
        Ok(())
    }

    pub(super) fn search(&mut self, inv: &Inventory, from: usize) -> Result<()> {
        if from == 0 {
            self.nav.hits.clear();
        }
        let needle = self.nav.query.to_lowercase();
        if needle.is_empty() {
            return Ok(());
        }
        let mut hits = Vec::new();
        self.visit(inv, 0, self.keys.len() - from, true, |pos, r, path| {
            let kind = if r.get::<_, i64>(11)? > 0 {
                "media (inferred)"
            } else {
                r.get_ref(3)?.as_str()?
            };
            let actor = r.get_ref(2)?.as_str()?;
            let status = r.get_ref(12)?.as_str_or_null()?.unwrap_or_default();
            let time = crate::text::time(r.get_ref(5)?.as_str()?).unwrap_or_default();
            if [path.as_str(), kind, actor, status, &time]
                .iter()
                .any(|v| v.to_lowercase().contains(&needle))
            {
                hits.push(pos);
            }
            Ok(())
        })?;
        hits.append(&mut self.nav.hits);
        self.nav.hits = hits;
        Ok(())
    }

    pub(super) fn window(&self, inv: &Inventory, start: usize) -> Result<Vec<Value>> {
        let mut result = Vec::new();
        let mut privacy = crate::annotations::Privacy::default();
        self.visit(inv, start, ROWS as usize, false, |_, r, path| {
            let root = crate::inventory::key_path(r.get_ref(9)?.as_blob()?);
            let mut event = Inventory::history_row(r, &root, &mut privacy)?;
            event["path"] = Value::String(path);
            let inferred = r.get::<_, i64>(11)?;
            if inferred > 0 {
                event["kind"] = json!("media (inferred)");
                event["after"] = json!({"file_id":inferred});
            }
            result.push(event);
            Ok(())
        })?;
        Ok(result)
    }

    // Both search and display resolve current file names the same way.
    // Never read annotation content or deserialize file metadata for search.
    fn visit(
        &self,
        inv: &Inventory,
        start: usize,
        count: usize,
        search: bool,
        mut visit: impl FnMut(usize, &rusqlite::Row<'_>, String) -> Result<()>,
    ) -> Result<()> {
        let details = if search {
            "NULL,NULL,NULL"
        } else {
            "e.before,e.after,e.message"
        };
        let mut stmt=inv.db.prepare(&format!("SELECT e.id,coalesce(e.run,e.id),e.actor,e.kind,e.path,
            strftime('%Y-%m-%dT%H:%M:%SZ',e.happened),{details},e.root,
            coalesce(e.path,f.path,'file #'||json_extract(e.after,'$.file_id')),k.value->>1,
            CASE WHEN e.kind IN ('media_analysis','media_retry') THEN json_extract(e.after,'$.status')||' '||coalesce(json_extract(e.after,'$.reason'),'') END
            FROM json_each(?1) k CROSS JOIN events e ON e.id=k.value->>0
            LEFT JOIN files f ON f.id=CASE WHEN e.path IS NULL THEN coalesce(nullif(k.value->>1,0),json_extract(e.after,'$.file_id')) END AND f.root=e.root
            ORDER BY k.key"))?;
        let mut pos = start;
        let end = self.keys.len().saturating_sub(start);
        for chunk in self.keys[end.saturating_sub(count)..end].rchunks(2048) {
            let ids = serde_json::to_string(&chunk.iter().rev().collect::<Vec<_>>())?;
            let mut rows = stmt.query([ids])?;
            while let Some(r) = rows.next()? {
                let mut path: String = r.get(10)?;
                if catalog::all(inv) {
                    path = catalog::label(
                        &crate::inventory::key_path(r.get_ref(9)?.as_blob()?).join(path),
                    );
                }
                visit(pos, r, path)?;
                pos += 1;
            }
        }
        Ok(())
    }
}

fn legacy(inv: &Inventory, root: &[u8], event: i64) -> Result<Vec<i64>> {
    use rusqlite::OptionalExtension;
    let Some(raw) = inv
        .db
        .query_row(
            "SELECT progress FROM media_queue WHERE root=?1",
            [root],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    else {
        return Ok(vec![]);
    };
    let q: Value = serde_json::from_str(&raw)?;
    let Some(scan) = q["scan"].as_i64() else {
        return Ok(vec![]);
    };
    if event <= scan
        || inv.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE root=?1 AND id>?2 AND kind='scan_completed')",
            params![root, scan],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Ok(vec![]);
    }
    let upper = match q["cursor"].as_i64() {
        Some(id) => id,
        None if matches!(
            q["state"].as_str(),
            Some("completed" | "completed_with_errors")
        ) =>
        {
            i64::MAX
        }
        _ => return Ok(vec![]),
    };
    let exact:i64=inv.db.query_row("SELECT count(*) FROM events WHERE root=?1 AND id>?2 AND kind='media_analysis' AND json_type(after,'$.file_id')='integer'",params![root,event],|r|r.get(0))?;
    let limit = (q["processed"].as_i64().unwrap_or(0) - exact).max(0);
    let mut query = inv.db.prepare(
        "SELECT id FROM files WHERE root=?1 AND id<=?2
        AND json_extract(metadata,'$.kind') IN ('image','video') ORDER BY id DESC LIMIT ?3 OFFSET ?4",
    )?;
    let rows = query.query_map(params![root, upper, limit, exact], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}
