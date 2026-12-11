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
    pub(crate) db: Connection,
    pub(crate) root: PathBuf,
    pub(crate) root_key: Vec<u8>,
    pub(crate) database: PathBuf,
    pub(crate) adapters: crate::content::Adapters,
}

#[cfg(unix)]
pub(crate) fn path_key(path: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().to_vec()
}

#[cfg(windows)]
pub(crate) fn path_key(path: &Path) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str()
        .encode_wide()
        .flat_map(u16::to_le_bytes)
        .collect()
}

pub(crate) fn timestamp(time: std::io::Result<SystemTime>) -> Option<String> {
    let time = time.ok()?;
    let nanos = match time.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(duration) => duration.as_nanos() as i128,
        Err(error) => -(error.duration().as_nanos() as i128),
    };
    Some(nanos.to_string())
}

#[cfg(unix)]
fn platform_metadata(_path: &Path, metadata: &fs::Metadata) -> Value {
    use std::os::unix::fs::MetadataExt;
    json!({"identity":format!("{}:{}",metadata.dev(),metadata.ino()),
        "links":metadata.nlink(),"mode":metadata.mode(),"uid":metadata.uid(),"gid":metadata.gid()})
}

#[cfg(windows)]
fn platform_metadata(path: &Path, metadata: &fs::Metadata) -> Value {
    use std::os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        GetFileInformationByHandle,
    };
    let mut value = json!({"attributes":metadata.file_attributes()});
    if let Ok(file) = fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
    {
        let mut information = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
        // Windows initializes the structure when the call reports success.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), information.as_mut_ptr()) }
            != 0
        {
            let information = unsafe { information.assume_init() };
            if information.dwFileAttributes & 0x400 == 0 {
                value["identity"] = json!(format!(
                    "{}:{}:{}",
                    information.dwVolumeSerialNumber,
                    information.nFileIndexHigh,
                    information.nFileIndexLow
                ));
                value["links"] = json!(information.nNumberOfLinks);
            }
        }
    }
    value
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
        if policy::sensitivity(Path::new(name)).is_some() {
            bail!("database path has a sensitive filename");
        }
        if let Ok(metadata) = fs::symlink_metadata(&database)
            && (policy::linked(&metadata) || !metadata.is_file())
        {
            bail!("database must be a regular file");
        }

        let db = Connection::open(&database)?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.execute_batch(include_str!("schema.sql"))?;
        let root_key = path_key(&root);
        Ok(Self {
            db,
            root,
            root_key,
            database,
            adapters: crate::content::Adapters::default(),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn scan(&mut self, actor: &str) -> Result<Value> {
        let _lock = self.writer_lock()?;
        self.reconcile()?;
        self.scan_locked(actor)
    }

    pub(crate) fn writer_lock(&self) -> Result<fs::File> {
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.database.with_added_extension("lock"))?;
        lock.try_lock().context("another Filepnt write is active")?;
        Ok(lock)
    }

    pub(crate) fn scan_locked(&mut self, actor: &str) -> Result<Value> {
        self.db.execute(
            "INSERT INTO events (root, actor, kind) VALUES (?1, ?2, 'scan_started')",
            params![self.root_key, actor],
        )?;
        let run = self.db.last_insert_rowid();
        self.complete_scan(run, actor)
    }

    pub fn start_index(&self) -> Result<Value> {
        let _lock = self.writer_lock()?;
        self.reconcile()?;
        self.db.execute(
            "INSERT INTO events(root,actor,kind) VALUES (?1,'mcp','scan_queued')",
            [&self.root_key],
        )?;
        let run = self.db.last_insert_rowid();
        let worker = std::process::Command::new(std::env::current_exe()?)
            .arg("--db")
            .arg(&self.database)
            .arg("--root")
            .arg(&self.root)
            .arg("run-index")
            .arg(run.to_string())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        match worker {
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
            }
            Err(err) => {
                self.db.execute(
                    "UPDATE events SET kind='scan_failed',path='could not launch scan worker'
                    WHERE id=?1",
                    [run],
                )?;
                return Err(err.into());
            }
        }
        Ok(json!({"run_id":run,"status":"queued"}))
    }

    pub fn run_index(&mut self, run: i64) -> Result<Value> {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let _lock = loop {
            match self.writer_lock() {
                Ok(lock) => break lock,
                Err(_)
                    if std::time::Instant::now() < deadline
                        && self.run_status(run)?["status"] == "queued" =>
                {
                    std::thread::sleep(Duration::from_millis(250))
                }
                Err(error) => {
                    let _ = self.db.execute("UPDATE events SET kind='scan_failed',path='scan worker could not acquire writer lock'
                        WHERE root=?1 AND id=?2 AND kind='scan_queued'",params![self.root_key,run]);
                    return Err(error);
                }
            }
        };
        self.reconcile()?;
        if self.db.execute(
            "UPDATE events SET kind='scan_started' WHERE root=?1 AND id=?2 AND kind='scan_queued'",
            params![self.root_key, run],
        )? != 1
        {
            bail!("scan is not queued for this root");
        }
        self.complete_scan(run, "mcp")
    }

    pub fn run_status(&self, run: i64) -> Result<Value> {
        let (kind,detail,data): (String,Option<String>,Option<String>) = self.db.query_row(
            "SELECT kind,path,after FROM events WHERE root=?1 AND (id=?2 OR run=?2)
             AND kind IN ('scan_queued','scan_started','scan_completed','scan_failed','scan_interrupted')
             ORDER BY id DESC LIMIT 1",params![self.root_key,run],
            |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
        ).context("scan run is not in this root's ledger")?;
        Ok(
            json!({"run_id":run,"status":kind.trim_start_matches("scan_"),
            "detail":detail,"result":data.as_deref().map(serde_json::from_str::<Value>).transpose()?}),
        )
    }

    fn complete_scan(&mut self, run: i64, actor: &str) -> Result<Value> {
        let started = std::time::Instant::now();
        match self.snapshot(run, actor) {
            Ok(count) => Ok(json!({"run_id": run, "files": count, "status": "completed",
                "elapsed_ms":started.elapsed().as_millis()})),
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
            let inherited_rules = policy::inherited_rules(&self.root)?;
            let mut local_rules = Vec::new();
            let mut insert = tx
                .prepare("INSERT INTO pending (native_path, path, metadata) VALUES (?1, ?2, ?3)")?;
            let mut previous =
                tx.prepare("SELECT metadata FROM files WHERE root=?1 AND native_path=?2")?;
            let mut detected = tx.prepare(
                "SELECT EXISTS(SELECT 1 FROM detected_sensitive WHERE root=?1 AND native_path=?2)",
            )?;
            let mut prior_sensitive = tx.prepare("SELECT EXISTS(SELECT 1 FROM files WHERE root=?1
                AND json_extract(metadata,'$.platform.identity')=?2 AND json_extract(metadata,'$.sensitive')=1)")?;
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
                let key = path_key(relative);
                let platform = platform_metadata(path, &metadata);
                let sensitive =
                    if detected.query_row(params![self.root_key, key], |r| r.get::<_, bool>(0))? {
                        Some("detected_content")
                    } else if let Some(identity) = platform["identity"].as_str()
                        && prior_sensitive
                            .query_row(params![self.root_key, identity], |r| r.get::<_, bool>(0))?
                    {
                        policy::sensitivity(relative).or(Some("inherited_sensitive_identity"))
                    } else {
                        policy::sensitivity(relative)
                    };
                let modified = timestamp(metadata.modified());
                let created = timestamp(metadata.created());
                let modified_date = modified
                    .as_deref()
                    .and_then(|value| value.parse::<i128>().ok())
                    .and_then(|nanos| i64::try_from(nanos.div_euclid(1_000_000_000)).ok())
                    .and_then(|seconds| chrono::DateTime::from_timestamp(seconds, 0))
                    .map(|date| date.format("%Y-%m-%d").to_string());
                let format = if sensitive.is_some()
                    || !matches!(crate::content::kind(relative), "image" | "audio")
                {
                    Value::Null
                } else {
                    use rusqlite::OptionalExtension;
                    let prior = previous
                        .query_row(params![self.root_key, key], |r| r.get::<_, String>(0))
                        .optional()?;
                    let prior = prior
                        .as_deref()
                        .map(serde_json::from_str::<Value>)
                        .transpose()?;
                    prior
                        .filter(|p| {
                            p["bytes"] == metadata.len()
                                && p["modified_ns"] == json!(modified)
                                && p["created_ns"] == json!(created)
                                && p.get("format").is_some()
                        })
                        .map(|p| p["format"].clone())
                        .unwrap_or_else(|| {
                            crate::content::format_metadata(&self.root, relative, false)
                        })
                };
                let attributes = json!({
                    "bytes": metadata.len(),
                    "modified_ns": modified,
                    "modified_date": modified_date,
                    "created_ns": created,
                    "readonly": metadata.permissions().readonly(),
                    "extension": relative.extension().and_then(|part| part.to_str()),
                    "sensitive": sensitive.is_some(),
                    "sensitivity_reason": sensitive,
                    "kind": crate::content::kind(relative),
                    "format": format,
                    "platform":platform,
                });
                insert.execute(params![
                    key,
                    relative.to_string_lossy(),
                    attributes.to_string()
                ])?;
                count += 1;
            }
        }
        tx.execute_batch("DELETE FROM observed_moves;")?;
        tx.execute("INSERT INTO observed_moves
            WITH missing AS (
                SELECT f.id, f.metadata, json_extract(f.metadata,'$.platform.identity') AS identity
                FROM files f WHERE f.root=?1 AND json_extract(f.metadata,'$.platform.links')=1
                AND NOT EXISTS(SELECT 1 FROM pending p WHERE p.native_path=f.native_path)
            ), added AS (
                SELECT p.native_path,p.path,p.metadata,json_extract(p.metadata,'$.platform.identity') AS identity
                FROM pending p WHERE json_extract(p.metadata,'$.platform.links')=1
                AND NOT EXISTS(SELECT 1 FROM files f WHERE f.root=?1 AND f.native_path=p.native_path)
            )
            SELECT min(m.id),min(a.native_path),min(a.path)
            FROM missing m JOIN added a ON m.identity=a.identity
            WHERE json_extract(m.metadata,'$.bytes') = json_extract(a.metadata,'$.bytes')
              AND json_extract(m.metadata,'$.modified_ns') = json_extract(a.metadata,'$.modified_ns')
              AND json_extract(m.metadata,'$.created_ns') = json_extract(a.metadata,'$.created_ns')
            GROUP BY m.identity HAVING count(*)=1",
            [&self.root_key])?;
        tx.execute(
            "INSERT OR IGNORE INTO detected_sensitive
            SELECT ?1,m.native_path FROM observed_moves m JOIN files f ON f.id=m.file
            WHERE json_extract(f.metadata,'$.sensitive')=1",
            [&self.root_key],
        )?;
        tx.execute("UPDATE pending SET metadata=json_set(metadata,'$.sensitive',json('true'),
             '$.sensitivity_reason','inherited_sensitive_identity','$.format',NULL)
            WHERE native_path IN (SELECT m.native_path FROM observed_moves m JOIN files f ON f.id=m.file
            WHERE json_extract(f.metadata,'$.sensitive')=1)",[])?;
        tx.execute("INSERT INTO events(root,run,actor,kind,path,native_path,before,after)
            SELECT ?1,?2,?3,'external_move',m.path,m.native_path,
                json_object('path',f.path,'sensitive',json(CASE WHEN json_extract(f.metadata,'$.sensitive')=1 THEN 'true' ELSE 'false' END)),
                json_object('path',m.path,'identity_evidence','platform_id_and_stat',
                    'sensitive',json(CASE WHEN json_extract(p.metadata,'$.sensitive')=1 THEN 'true' ELSE 'false' END))
            FROM observed_moves m JOIN files f ON f.id=m.file JOIN pending p ON p.native_path=m.native_path",
            params![self.root_key,run,actor])?;
        tx.execute(
            "UPDATE files AS f SET (native_path,path,metadata)=(m.native_path,m.path,p.metadata)
            FROM observed_moves m JOIN pending p ON p.native_path=m.native_path WHERE f.id=m.file",
            [],
        )?;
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
            "INSERT INTO events (root, run, actor, kind, after) VALUES (?1, ?2, ?3, 'scan_completed',?4)",
            params![self.root_key, run, actor, json!({"files":count}).to_string()],
        )?;
        tx.commit()?;
        Ok(count)
    }

    pub fn files(&self, after: i64, limit: u32) -> Result<Value> {
        let mut statement = self.db.prepare(
            "SELECT f.id, f.path, f.metadata, a.data FROM files f LEFT JOIN annotations a ON a.file=f.id
             WHERE f.root = ?1 AND f.id > ?2 ORDER BY f.id LIMIT ?3",
        )?;
        let mut rows = statement.query(params![self.root_key, after, limit.clamp(1, 100)])?;
        let mut records = Vec::new();
        while let Some(row) = rows.next()? {
            let metadata = serde_json::from_str::<Value>(&row.get::<_, String>(2)?)?;
            let stored: Option<String> = row.get(3)?;
            let mut annotation = Value::Null;
            if metadata["sensitive"] != true
                && let Some(stored) = stored
            {
                let mut data: Value = serde_json::from_str(&stored)?;
                let observed = data
                    .as_object_mut()
                    .and_then(|object| object.remove("observed"));
                annotation = if observed.as_ref()
                    == Some(
                        &json!({"bytes":metadata["bytes"],"modified_ns":metadata["modified_ns"]}),
                    ) {
                    json!({"status":"current","data":data})
                } else {
                    json!({"status":"stale"})
                };
            }
            records.push(json!({
                "id": row.get::<_, i64>(0)?,
                "path": row.get::<_, String>(1)?,
                "metadata": metadata,
                "annotation":annotation,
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
