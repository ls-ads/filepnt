//! All-folders queries are terminal-only. Resolve file details through the
//! original folder's privacy and annotation rules, never through the CWD.
use super::{App, Inventory, ROWS, Result, Value, dashboard::Dashboard};
use crate::inventory::key_path;
use rusqlite::{Connection, OpenFlags, params};
use std::{collections::BTreeMap, path::Path};

pub(super) fn all(inv: &Inventory) -> bool {
    inv.root_key.is_empty() && !inv.agent
}
pub(super) fn label(path: &Path) -> String {
    let text = path.to_string_lossy();
    text.strip_prefix(r"\\?\")
        .unwrap_or(&text)
        .replace(|c: char| c.is_control(), "�")
}
pub(super) fn scope(inv: &Inventory, key: Vec<u8>) -> Result<Inventory> {
    let root = key_path(&key);
    anyhow::ensure!(
        all(inv) && root.is_absolute() && !crate::policy::private_storage(&root),
        "invalid inventory scope"
    );
    Ok(Inventory {
        db: Connection::open_with_flags(&inv.database, OpenFlags::SQLITE_OPEN_READ_ONLY)?,
        database: inv.database.clone(),
        root,
        root_key: key,
        agent: false,
        blind: false,
        refusal: None,
        quick_hash: false,
        adapters: Default::default(),
    })
}

pub(super) fn plans(inv: &Inventory) -> Result<Value> {
    let sql = "SELECT DISTINCT root FROM (SELECT root FROM plans ORDER BY id DESC LIMIT ?1)";
    let mut stmt = inv.db.prepare(sql)?;
    let keys = stmt
        .query_map([ROWS], |r| r.get::<_, Vec<u8>>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut rows = Vec::new();
    for key in keys {
        let folder = scope(inv, key)?;
        let mut page = folder.plans(0, ROWS)?["items"]
            .as_array_mut()
            .map(std::mem::take)
            .unwrap_or_default();
        for row in &mut page {
            row["folder"] = Value::String(label(&folder.root));
        }
        rows.extend(page);
    }
    rows.sort_by_key(|r| std::cmp::Reverse(r["plan_id"].as_i64()));
    rows.truncate(ROWS as usize);
    Ok(Value::Array(rows))
}

pub(super) fn summary(inv: &Inventory, id: i64) -> Result<Option<Value>> {
    if !all(inv) {
        return crate::properties::summary(inv, id, true);
    }
    let key = inv
        .db
        .query_row("SELECT root FROM files WHERE id=?1", [id], |r| r.get(0))?;
    crate::properties::summary(&scope(inv, key)?, id, true)
}

pub(super) fn files(inv: &Inventory, start: usize) -> Result<Vec<Value>> {
    let mut stmt = inv
        .db
        .prepare("SELECT id,root FROM files ORDER BY id LIMIT ?1 OFFSET ?2")?;
    let mut keys = BTreeMap::<Vec<u8>, (i64, u32)>::new();
    let mut rows = stmt.query(params![ROWS, start as i64])?;
    while let Some(r) = rows.next()? {
        keys.entry(r.get(1)?)
            .or_insert((r.get::<_, i64>(0)? - 1, 0))
            .1 += 1;
    }
    drop(rows);
    let mut items = Vec::new();
    for (key, (after, n)) in keys {
        let folder = scope(inv, key)?;
        let mut page = folder.files(after, n, None)?;
        for row in page["items"].as_array_mut().into_iter().flatten() {
            if let Some(path) = row["path"].as_str() {
                row["path"] = Value::String(label(&folder.root.join(path)));
            }
            items.push(row.take());
        }
    }
    items.sort_by_key(|r| r["file_id"].as_i64());
    Ok(items)
}

#[derive(Default)]
pub(super) struct Queues {
    pub(super) current: Option<Inventory>,
    keys: Vec<Vec<u8>>,
    selected: Option<Vec<u8>>,
    pub(super) title: String,
}

impl App {
    pub(super) fn read_queues(&mut self, inv: &Inventory, step: Option<bool>) -> Result<()> {
        let list = &mut self.queues;
        let mut stmt=inv.db.prepare("SELECT root FROM media_queue ORDER BY (json_extract(progress,'$.state')='running') DESC, json_extract(progress,'$.scan') DESC,root")?;
        list.keys = stmt
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let n = list.keys.len();
        if n == 0 {
            self.dashboard = Dashboard::default();
            *list = Queues::default();
            self.dashboard.read_jobs(inv)?;
            return Ok(());
        }
        let mut i = list
            .selected
            .as_ref()
            .and_then(|k| list.keys.iter().position(|key| key == k))
            .unwrap_or(0);
        if let Some(forward) = step {
            i = if forward {
                (i + 1) % n
            } else {
                (i + n - 1) % n
            };
            list.selected = Some(list.keys[i].clone());
        }
        let key = &list.keys[i];
        if list.current.as_ref().is_none_or(|s| s.root_key != *key) {
            list.current = Some(scope(inv, key.clone())?);
            self.dashboard = Dashboard::default();
        }
        if let Some(folder) = &list.current {
            list.title = format!("{}/{} {}", i + 1, n, label(&folder.root));
            self.dashboard.read(folder)?;
        }
        self.dashboard.read_jobs(inv)?;
        Ok(())
    }
}
