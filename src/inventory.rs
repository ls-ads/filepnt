use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::{Value, json};
use walkdir::WalkDir;

use crate::policy;

pub struct Inventory {
    db: Connection,
    root: PathBuf,
    root_key: Vec<u8>,
}

#[cfg(unix)]
fn path_key(path: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().to_vec()
}

#[cfg(windows)]
fn path_key(path: &Path) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str()
        .encode_wide()
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn timestamp(time: std::io::Result<SystemTime>) -> Option<String> {
    let time = time.ok()?;
    let nanos = match time.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(duration) => duration.as_nanos() as i128,
        Err(error) => -(error.duration().as_nanos() as i128),
    };
    Some(nanos.to_string())
}

impl Inventory {
    pub fn open(database: &Path, root: &Path) -> Result<Self> {
        let root = root.canonicalize().context("resolve inventory root")?;
        if !root.is_dir() {
            bail!("inventory root must be a directory");
        }
        let name = database
            .file_name()
            .context("database must have a filename")?;
        let parent = database
            .parent()
            .filter(|path| !path.as_os_str().is_empty());
        let parent = parent.unwrap_or(Path::new(".")).canonicalize()?;
        let database = parent.join(name);
        if database.starts_with(&root) {
            bail!("database must be outside the inventory root");
        }
        if let Ok(metadata) = fs::symlink_metadata(&database)
            && (policy::linked(&metadata) || !metadata.is_file())
        {
            bail!("database must be a regular file");
        }

        let db = Connection::open(database)?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.execute_batch(include_str!("schema.sql"))?;
        let root_key = path_key(&root);
        Ok(Self { db, root, root_key })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn scan(&mut self, actor: &str) -> Result<Value> {
        self.db.execute(
            "INSERT INTO events (root, actor, kind) VALUES (?1, ?2, 'scan_started')",
            params![self.root_key, actor],
        )?;
        let run = self.db.last_insert_rowid();
        match self.snapshot(run, actor) {
            Ok(count) => Ok(json!({"run_id": run, "files": count, "status": "completed"})),
            Err(error) => {
                self.db.execute(
                    "INSERT INTO events (root, run, actor, kind, path)
                     VALUES (?1, ?2, ?3, 'scan_failed', ?4)",
                    params![self.root_key, run, actor, format!("{error:#}")],
                )?;
                Err(error)
            }
        }
    }

    fn snapshot(&mut self, run: i64, actor: &str) -> Result<u64> {
        // Hold the writer reservation from walk through publication. Readers see
        // the previous completed inventory while this transaction is open.
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch("DELETE FROM pending;")?;
        let mut count = 0;
        {
            let mut inherited_rules = Vec::new();
            if !self.root.join(".git").exists() {
                let mut ancestors = Vec::new();
                for ancestor in self.root.ancestors().skip(1) {
                    ancestors.push(ancestor);
                    if ancestor.join(".git").exists() {
                        for directory in ancestors.into_iter().rev() {
                            inherited_rules.extend(policy::gitignore(directory)?);
                        }
                        break;
                    }
                }
            }
            let mut local_rules = Vec::new();
            let mut insert = tx
                .prepare("INSERT INTO pending (native_path, path, metadata) VALUES (?1, ?2, ?3)")?;
            let mut entries = WalkDir::new(&self.root)
                .follow_links(false)
                .follow_root_links(false)
                .into_iter();
            while let Some(entry) = entries.next() {
                let entry = entry?;
                let depth = entry.depth();
                let path = entry.path();
                let metadata = fs::symlink_metadata(entry.path())
                    .with_context(|| format!("inspect {}", entry.path().display()))?;
                if depth == 0 && (policy::linked(&metadata) || !metadata.is_dir()) {
                    bail!("inventory root changed during scan");
                }
                local_rules.truncate(depth);
                let rules = inherited_rules
                    .iter()
                    .map(Some)
                    .chain(local_rules.iter().map(Option::as_ref));
                let ignored = depth > 0
                    && rules
                        .rev()
                        .flatten()
                        .map(|rules| rules.matched(path, metadata.is_dir()))
                        .find(|rule| !rule.is_none())
                        .is_some_and(|rule| rule.is_ignore());
                if depth > 0 && (ignored || policy::excluded(path, &metadata)) {
                    if entry.file_type().is_dir() {
                        entries.skip_current_dir();
                    }
                    continue;
                }
                if metadata.is_dir() {
                    local_rules.push(policy::gitignore(path)?);
                }
                if !metadata.is_file() {
                    continue;
                }
                let relative = entry.path().strip_prefix(&self.root)?;
                let sensitive = policy::sensitivity(relative);
                let attributes = json!({
                    "bytes": metadata.len(),
                    "modified_ns": timestamp(metadata.modified()),
                    "created_ns": timestamp(metadata.created()),
                    "readonly": metadata.permissions().readonly(),
                    "extension": relative.extension().and_then(|part| part.to_str()),
                    "sensitive": sensitive.is_some(),
                    "sensitivity_reason": sensitive,
                });
                insert.execute(params![
                    path_key(relative),
                    relative.to_string_lossy(),
                    attributes.to_string()
                ])?;
                count += 1;
            }
        }
        tx.execute(
            "INSERT INTO events (root, run, actor, kind, path, native_path, before, after)
             SELECT ?1, ?2, ?3, CASE WHEN f.id IS NULL THEN 'added' ELSE 'modified' END,
                    p.path, p.native_path, f.metadata, p.metadata
             FROM pending p LEFT JOIN files f ON f.root = ?1 AND f.native_path = p.native_path
             WHERE f.id IS NULL OR f.metadata <> p.metadata",
            params![self.root_key, run, actor],
        )?;
        tx.execute(
            "INSERT INTO events (root, run, actor, kind, path, native_path, before)
             SELECT ?1, ?2, ?3, 'missing', path, native_path, metadata FROM files f WHERE root = ?1
             AND NOT EXISTS (SELECT 1 FROM pending p WHERE p.native_path = f.native_path)",
            params![self.root_key, run, actor],
        )?;
        tx.execute(
            "DELETE FROM files AS f WHERE root = ?1
             AND NOT EXISTS (SELECT 1 FROM pending p WHERE p.native_path = f.native_path)",
            [&self.root_key],
        )?;
        tx.execute(
            "INSERT INTO files (root, native_path, path, metadata)
             SELECT ?1, native_path, path, metadata FROM pending WHERE true
             ON CONFLICT (root, native_path) DO UPDATE SET metadata = excluded.metadata
             WHERE files.metadata <> excluded.metadata",
            [&self.root_key],
        )?;
        tx.execute(
            "INSERT INTO events (root, run, actor, kind) VALUES (?1, ?2, ?3, 'scan_completed')",
            params![self.root_key, run, actor],
        )?;
        tx.commit()?;
        Ok(count)
    }

    pub fn files(&self, after: i64, limit: u32) -> Result<Value> {
        let mut statement = self.db.prepare(
            "SELECT id, path, metadata FROM files WHERE root = ?1 AND id > ?2
             ORDER BY id LIMIT ?3",
        )?;
        let mut rows = statement.query(params![self.root_key, after, limit.clamp(1, 100)])?;
        let mut records = Vec::new();
        while let Some(row) = rows.next()? {
            let metadata: String = row.get(2)?;
            records.push(json!({
                "id": row.get::<_, i64>(0)?,
                "path": row.get::<_, String>(1)?,
                "metadata": serde_json::from_str::<Value>(&metadata)?,
            }));
        }
        Ok(json!({"next_after": records.last().map(|record| &record["id"]), "files": records}))
    }

    pub fn history(&self, limit: u32) -> Result<Value> {
        let mut statement = self.db.prepare(
            "SELECT id, COALESCE(run,id), actor, kind, path, happened, before, after
             FROM events WHERE root = ?1 ORDER BY id DESC LIMIT ?2",
        )?;
        let mut rows = statement.query(params![self.root_key, limit.clamp(1, 100)])?;
        let mut events = Vec::new();
        while let Some(row) = rows.next()? {
            let before: Option<String> = row.get(6)?;
            let after: Option<String> = row.get(7)?;
            events.push(json!({
                "id": row.get::<_, i64>(0)?,
                "run_id": row.get::<_, i64>(1)?,
                "actor": row.get::<_, String>(2)?,
                "kind": row.get::<_, String>(3)?,
                "path": row.get::<_, Option<String>>(4)?,
                "time": row.get::<_, String>(5)?,
                "before": before.as_deref().map(serde_json::from_str::<Value>).transpose()?,
                "after": after.as_deref().map(serde_json::from_str::<Value>).transpose()?,
            }));
        }
        Ok(Value::Array(events))
    }
}
