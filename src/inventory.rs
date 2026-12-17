use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::{Value, json};
use walkdir::WalkDir;

use rusqlite::OptionalExtension;

use crate::{
    annotations::{Privacy, Store, is_current, public_view},
    policy,
};

pub struct Inventory {
    pub(crate) db: Connection,
    pub(crate) root: PathBuf,
    pub(crate) root_key: Vec<u8>,
    pub(crate) database: PathBuf,
    pub(crate) adapters: crate::content::Adapters,
    /// Whether an agent is reading over MCP; the person sees detected
    /// sensitivity at once, an agent from the next scan (SAFE-007).
    pub(crate) agent: bool,
    /// Why an agent's server may not use this inventory, if it may not.
    pub(crate) refusal: Option<&'static str>,
    /// Whether a scan compares a quick hash of each file whose size and
    /// times are unchanged, to see content that changed in place (JOB-002).
    pub(crate) quick_hash: bool,
    /// Whether the agent reading has no content: a file kept from the
    /// person's fields then shows as a processed one does (IFACE-027).
    pub(crate) blind: bool,
}

/// The folders the person has indexed into `database`, read without
/// writing anything; none when there is no inventory, or one an earlier
/// filepnt made that only the person's command upgrades (MCP-002).
pub fn indexed_roots(database: &Path) -> Result<Vec<PathBuf>> {
    if !database.is_file() {
        return Ok(Vec::new());
    }
    let db = read_only(database)?;
    if crate::annotations::needs_upgrade(&db)? {
        return Ok(Vec::new());
    }
    let mut statement =
        db.prepare("SELECT DISTINCT root FROM events WHERE kind='scan_completed'")?;
    let roots = statement
        .query_map([], |row| row.get::<_, Vec<u8>>(0))?
        .map(|key| key.map(|key| key_path(&key)))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(roots)
}

/// The indexed folder that holds `folder`, the innermost when indexed
/// folders nest (A19). `folder` is resolved first; one that cannot be is
/// held by none.
pub fn containing(database: &Path, folder: &Path) -> Result<Option<PathBuf>> {
    let Ok(folder) = folder.canonicalize() else {
        return Ok(None);
    };
    Ok(indexed_roots(database)?
        .into_iter()
        .filter(|root| folder.starts_with(root))
        .max_by_key(|root| root.components().count()))
}

/// Join a live WAL read-only so committed schema changes are visible.
/// Without both sidecars, use immutable mode to avoid creating them (A17).
fn read_only(database: &Path) -> Result<Connection> {
    let mut uri = String::from("file:");
    let path = database.to_string_lossy();
    // A canonical Windows path carries a verbatim prefix a URI cannot hold.
    let path = match path.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!("//{share}"),
        None => path.strip_prefix(r"\\?\").unwrap_or(&path).to_owned(),
    }
    .replace('\\', "/");
    if path.starts_with("//") {
        // A network share: file://server/share/...
    } else if !path.starts_with('/') {
        uri.push('/');
    }
    for ch in path.chars() {
        match ch {
            '?' | '#' | '%' | ' ' => uri.push_str(&format!("%{:02X}", ch as u32)),
            _ => uri.push(ch),
        }
    }
    let sidecar = |suffix: &str| {
        let mut name = database.as_os_str().to_os_string();
        name.push(suffix);
        fs::symlink_metadata(name).is_ok_and(|m| m.is_file() && !policy::linked(&m))
    };
    uri.push_str(if sidecar("-wal") && sidecar("-shm") {
        "?mode=ro"
    } else {
        "?mode=ro&immutable=1"
    });
    Ok(Connection::open_with_flags(
        uri,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI,
    )?)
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

#[cfg(unix)]
pub(crate) fn key_path(key: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(key))
}

#[cfg(windows)]
pub(crate) fn key_path(key: &[u8]) -> PathBuf {
    use std::os::windows::ffi::OsStringExt;
    let wide: Vec<u16> = key
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    PathBuf::from(std::ffi::OsString::from_wide(&wide))
}

/// `YYYY-MM-DD` (UTC) for seconds since the Unix epoch, using Howard
/// Hinnant's days-to-civil algorithm.
/// A time kept as nanoseconds since 1970 as it leaves the tool: RFC 3339 in
/// UTC, to the nanosecond.
pub(crate) fn rfc3339_from_nanos(nanos: &str) -> Option<String> {
    let nanos: i128 = nanos.parse().ok()?;
    let seconds = i64::try_from(nanos.div_euclid(1_000_000_000)).ok()?;
    let fraction = nanos.rem_euclid(1_000_000_000);
    let of_day = seconds.rem_euclid(86_400);
    Some(format!(
        "{}T{:02}:{:02}:{:02}.{fraction:09}Z",
        civil_date(seconds),
        of_day / 3_600,
        of_day % 3_600 / 60,
        of_day % 60
    ))
}

/// Replace every `<name>_ns` time in an answer with `<name>` in RFC 3339, so
/// no time leaves the tool as a count since 1970 (IFACE-007).
pub(crate) fn public_times(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            let times: Vec<String> = fields
                .iter()
                .filter(|(key, value)| key.ends_with("_ns") && value.is_string())
                .map(|(key, _)| key.clone())
                .collect();
            for key in times {
                let nanos = fields.remove(&key).unwrap_or_default();
                let time = nanos.as_str().and_then(rfc3339_from_nanos);
                fields.insert(key.trim_end_matches("_ns").to_owned(), json!(time));
            }
            fields.values_mut().for_each(public_times);
        }
        Value::Array(items) => items.iter_mut().for_each(public_times),
        _ => {}
    }
}

fn civil_date(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    /// The upgrade check reads the schema on a connection that cannot write
    /// (MCP-002, A17).
    #[test]
    fn the_upgrade_checks_connection_cannot_write() {
        let dir = std::env::temp_dir().join(format!(
            "filepnt-readonly-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("with space#and%marks.sqlite3");
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE events (id INTEGER PRIMARY KEY);")
            .unwrap();
        let before = std::fs::read(&path).unwrap();
        let check = super::read_only(&path).unwrap();
        assert!(crate::annotations::needs_upgrade(&check).unwrap());
        let refused = check
            .execute_batch("CREATE TABLE added (x); INSERT INTO events DEFAULT VALUES;")
            .unwrap_err();
        assert!(refused.to_string().contains("readonly"), "{refused}");
        drop(check);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn civil_dates_match_known_days() {
        assert_eq!(super::civil_date(0), "1970-01-01");
        assert_eq!(super::civil_date(951_782_400), "2000-02-29");
        assert_eq!(super::civil_date(1_797_009_921), "2026-12-11");
        assert_eq!(super::civil_date(-86_400), "1969-12-31");
        assert_eq!(
            super::rfc3339_from_nanos("1797009921000000123").as_deref(),
            Some("2026-12-11T17:25:21.000000123Z")
        );
        assert_eq!(
            super::rfc3339_from_nanos("-1").as_deref(),
            Some("1969-12-31T23:59:59.999999999Z")
        );
    }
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
pub(crate) fn platform_metadata(_path: &Path, metadata: &fs::Metadata) -> Value {
    use std::os::unix::fs::MetadataExt;
    json!({"identity":format!("{}:{}",metadata.dev(),metadata.ino()),
        "links":metadata.nlink(),"mode":metadata.mode(),"uid":metadata.uid(),"gid":metadata.gid()})
}

#[cfg(windows)]
pub(crate) fn platform_metadata(path: &Path, metadata: &fs::Metadata) -> Value {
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
        Self::open_with(database, Some(root), true)
    }

    /// Open for an agent: an inventory an earlier filepnt made is refused
    /// rather than upgraded, so starting `filepnt mcp` changes nothing of the
    /// person's (MCP-002).
    pub fn open_for_agent(database: &Path, root: &Path) -> Result<Self> {
        Self::open_with(database, Some(root), false)
    }

    /// A terminal-only inventory connection. An empty key never names a file root.
    pub(crate) fn viewer_all(database: &Path) -> Result<Self> {
        Self::open_with(database, None, true)
    }

    fn open_with(database: &Path, folder: Option<&Path>, upgrade: bool) -> Result<Self> {
        let root = if let Some(root) = folder {
            let root = root.canonicalize().context("resolve inventory root")?;
            if policy::private_storage(&root) {
                bail!("private result storage cannot be inventoried");
            }
            if !root.is_dir() {
                bail!("inventory root must be a directory");
            }
            root
        } else {
            PathBuf::new()
        };
        let name = database
            .file_name()
            .context("database must have a filename")?;
        let parent = database
            .parent()
            .filter(|path| !path.as_os_str().is_empty());
        let parent = parent.unwrap_or(Path::new("."));
        // An agent's start creates no data folder: one that does not exist
        // yet holds no inventory (A17).
        let parent = match parent.canonicalize() {
            Ok(parent) => parent,
            Err(_) if !upgrade && !parent.exists() => parent.to_path_buf(),
            Err(error) => return Err(error.into()),
        };
        let database = parent.join(name);
        if policy::private_storage(&database) {
            bail!("private result storage cannot be used as an inventory database");
        }
        if folder.is_some() && database.starts_with(&root) {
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

        // An agent's start creates no inventory and upgrades none (MCP-002).
        // The server still starts, on an empty in-memory inventory, and every
        // call answers with the refusal, so the person's client shows why.
        let mut refusal = None;
        if !upgrade
            && (!database.exists() || crate::annotations::needs_upgrade(&read_only(&database)?)?)
        {
            refusal = Some(crate::folders::RUN_INDEX_FIRST);
        }
        let db = match refusal {
            Some(_) => Connection::open_in_memory()?,
            None => Connection::open(&database)?,
        };
        db.busy_timeout(Duration::from_secs(5))?;
        db.execute_batch(include_str!("schema.sql"))?;
        let has_message: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('events') WHERE name='message')",
            [],
            |row| row.get(0),
        )?;
        if !has_message {
            db.execute_batch("ALTER TABLE events ADD COLUMN message TEXT;")?;
        }
        // Every event this connection writes carries the call's message and
        // is counted for the result's `changed` (convention 7.10).
        db.execute_batch(
            "CREATE TEMP TABLE write_message (message TEXT NOT NULL);
             CREATE TEMP TABLE written (id INTEGER PRIMARY KEY);
             CREATE TEMP TRIGGER record_written AFTER INSERT ON main.events BEGIN
                 UPDATE main.events SET message = (SELECT message FROM temp.write_message)
                     WHERE id = NEW.id AND NEW.message IS NULL
                     AND EXISTS (SELECT 1 FROM temp.write_message);
                 INSERT OR IGNORE INTO temp.written (id) VALUES (NEW.id);
             END;",
        )?;
        db.execute_batch(crate::annotations::STORE_SCHEMA)?;
        // Only the CLI migrates (MCP-002); an agent's open found nothing to do.
        if upgrade {
            crate::annotations::migrate(&db)?;
            if !crate::annotations::upgraded(&db)? {
                crate::annotations::upgrade_stores(&db, None)?;
            }
        }
        let root_key = path_key(&root);
        // A folder's first index is the person's: over MCP, a folder never
        // indexed answers every call with the refusal, whatever else the
        // shared database holds (MCP-002).
        if !upgrade
            && refusal.is_none()
            && !db.query_row(
                "SELECT EXISTS(SELECT 1 FROM events WHERE root=?1 AND kind='scan_completed')",
                [&root_key],
                |row| row.get::<_, bool>(0),
            )?
        {
            refusal = Some(crate::folders::RUN_INDEX_FIRST);
        }
        Ok(Self {
            db,
            root,
            root_key,
            database,
            adapters: crate::content::Adapters::default(),
            agent: false,
            blind: false,
            refusal,
            quick_hash: false,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// An inventory for a server that serves no folder: every call answers
    /// with the sentence naming `filepnt index` (A19, A17).
    pub fn unserved(database: &Path) -> Result<Self> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("schema.sql"))?;
        db.execute_batch(
            "CREATE TEMP TABLE write_message (message TEXT NOT NULL);
             CREATE TEMP TABLE written (id INTEGER PRIMARY KEY);",
        )?;
        db.execute_batch(crate::annotations::STORE_SCHEMA)?;
        Ok(Self {
            db,
            root: PathBuf::new(),
            root_key: Vec::new(),
            database: database.to_path_buf(),
            adapters: crate::content::Adapters::default(),
            agent: true,
            blind: true,
            refusal: Some(crate::folders::RUN_INDEX_FIRST),
            quick_hash: false,
        })
    }

    /// Start a write: events recorded from now carry `message`, and
    /// `changed` counts them (convention 7.10).
    pub(crate) fn begin_write(&self, message: Option<&str>) -> Result<()> {
        self.db
            .execute_batch("DELETE FROM temp.write_message; DELETE FROM temp.written;")?;
        if let Some(message) = message {
            let message = message.trim();
            crate::limits::check(
                "message length",
                message.chars().count() as u64,
                1,
                crate::limits::MESSAGE,
            )?;
            ensure!(
                !message.chars().any(char::is_control),
                "message must be one line of text"
            );
            self.db.execute(
                "INSERT INTO temp.write_message (message) VALUES (?1)",
                [message],
            )?;
        }
        Ok(())
    }

    /// What this write recorded, in the schema both faces share.
    pub(crate) fn changed(&self) -> Result<Value> {
        let (events, first, last): (i64, Option<i64>, Option<i64>) = self.db.query_row(
            "SELECT count(*), min(id), max(id) FROM temp.written",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        Ok(json!({"events":events,"first_event_id":first,"last_event_id":last}))
    }

    pub(crate) fn scan_with_scope(&mut self, actor: &str, recursive: bool) -> Result<Value> {
        let _lock = self.writer_lock()?;
        self.reconcile()?;
        self.scan_locked_with_scope(actor, recursive)
    }

    /// Take the writer lock, waiting up to ten seconds for another writer.
    pub(crate) fn writer_lock(&self) -> Result<fs::File> {
        self.writer_lock_within(Duration::from_secs(10))
    }

    pub(crate) fn writer_lock_within(&self, wait: Duration) -> Result<fs::File> {
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.database.with_added_extension("lock"))?;
        let deadline = std::time::Instant::now() + wait;
        loop {
            match lock.try_lock() {
                Ok(()) => return Ok(lock),
                Err(fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(100))
                }
                Err(fs::TryLockError::WouldBlock) => {
                    bail!("another Filepnt write is still active; try again shortly")
                }
                Err(fs::TryLockError::Error(error)) => return Err(error.into()),
            }
        }
    }

    pub(crate) fn scan_locked(&mut self, actor: &str) -> Result<Value> {
        self.scan_locked_with_scope(actor, true)
    }

    fn scan_locked_with_scope(&mut self, actor: &str, recursive: bool) -> Result<Value> {
        self.db.execute(
            "INSERT INTO events (root, actor, kind) VALUES (?1, ?2, 'scan_started')",
            params![self.root_key, actor],
        )?;
        let run = self.db.last_insert_rowid();
        self.complete_scan(run, actor, recursive)
    }

    pub fn start_index(&self, actor: &str, recursive: bool) -> Result<Value> {
        let _lock = self.writer_lock()?;
        self.reconcile()?;
        self.db.execute(
            "INSERT INTO events(root,actor,kind,after) VALUES (?1,?2,'scan_queued',?3)",
            params![
                self.root_key,
                actor,
                json!({"recursive":recursive}).to_string()
            ],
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
        let _lock = match self.writer_lock_within(Duration::from_secs(30)) {
            Ok(lock) => lock,
            Err(error) => {
                let _ = self.db.execute("UPDATE events SET kind='scan_failed',path='scan worker could not acquire writer lock'
                    WHERE root=?1 AND id=?2 AND kind='scan_queued'",params![self.root_key,run]);
                return Err(error);
            }
        };
        // The worker's events carry the message the queued run was given.
        self.db.execute(
            "INSERT INTO temp.write_message (message)
             SELECT message FROM events WHERE root=?1 AND id=?2 AND message IS NOT NULL",
            params![self.root_key, run],
        )?;
        let (actor, options): (String, Option<String>) = self.db.query_row(
            "SELECT actor, after FROM events WHERE root=?1 AND id=?2",
            params![self.root_key, run],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let recursive = options
            .as_deref()
            .and_then(|text| serde_json::from_str::<Value>(text).ok())
            .is_some_and(|options| options["recursive"] == true);
        self.reconcile()?;
        if self.db.execute(
            "UPDATE events SET kind='scan_started' WHERE root=?1 AND id=?2 AND kind='scan_queued'",
            params![self.root_key, run],
        )? != 1
        {
            bail!("scan is not queued for this root");
        }
        self.complete_scan(run, &actor, recursive)
    }

    pub fn run_status(&self, run: i64) -> Result<Value> {
        let (kind,detail,data): (String,Option<String>,Option<String>) = self.db.query_row(
            "SELECT kind,path,after FROM events WHERE root=?1 AND (id=?2 OR run=?2)
             AND kind IN ('scan_queued','scan_started','scan_completed','scan_failed','scan_interrupted')
             ORDER BY id DESC LIMIT 1",params![self.root_key,run],
            |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
        ).context("scan run is not in this root's ledger")?;
        Ok(
            json!({"run_id":run,"status":kind.trim_start_matches("scan_"),"detail":detail,
            "result":data.as_deref().filter(|_| kind == "scan_completed")
                .map(serde_json::from_str::<Value>).transpose()?}),
        )
    }

    /// An error as the ledger keeps it: paths inside the folder are written
    /// relative to it, and the database by name, so no absolute path is
    /// stored or shown (A9).
    fn relative_error(&self, error: &anyhow::Error) -> String {
        let mut text = format!("{error:#}");
        for (absolute, shown) in [
            (
                self.database.display().to_string(),
                "the inventory database",
            ),
            (
                format!("{}{}", self.root.display(), std::path::MAIN_SEPARATOR),
                "",
            ),
            (self.root.display().to_string(), "."),
        ] {
            text = text.replace(&absolute, shown);
        }
        text
    }

    fn complete_scan(&mut self, run: i64, actor: &str, recursive: bool) -> Result<Value> {
        let started = std::time::Instant::now();
        match self.snapshot(run, actor, recursive) {
            Ok(count) => Ok(json!({"run_id": run, "files": count, "status": "completed",
                "elapsed_ms":started.elapsed().as_millis()})),
            Err(error) => {
                self.db.execute(
                    "INSERT INTO events (root, run, actor, kind, path)
                     VALUES (?1, ?2, ?3, 'scan_failed', ?4)",
                    params![self.root_key, run, actor, self.relative_error(&error)],
                )?;
                Err(error)
            }
        }
    }

    fn snapshot(&mut self, run: i64, actor: &str, recursive: bool) -> Result<u64> {
        let mut progress = crate::progress::Progress::start(
            self,
            if actor == "scheduler" {
                crate::progress::Job::ScheduledIndex
            } else {
                crate::progress::Job::Index
            },
            None,
        );
        // The person's scan is where a file's records follow it (AUG-007).
        let person = crate::annotations::is_person(actor) && !self.agent;
        let before = if person {
            crate::annotations::creation_times(&self.db, &self.root_key)?
        } else {
            Default::default()
        };
        // Hold the writer reservation from walk through publication. Readers see
        // the previous completed inventory while this transaction is open.
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch("DELETE FROM pending;")?;
        let mut count = 0;
        {
            let inherited_rules = policy::inherited_rules(&self.root)?;
            let mut privacy = crate::annotations::Privacy::default();
            let mut local_rules = Vec::new();
            let mut insert = tx
                .prepare("INSERT INTO pending (native_path, path, metadata) VALUES (?1, ?2, ?3)")?;
            let mut previous =
                tx.prepare("SELECT metadata FROM files WHERE root=?1 AND native_path=?2")?;
            let mut detected = tx.prepare(
                "SELECT EXISTS(SELECT 1 FROM detected_sensitive WHERE root=?1 AND native_path=?2)",
            )?;
            let mut checked =
                tx.prepare("SELECT stamp FROM content_checked WHERE root=?1 AND native_path=?2")?;
            let mut check = tx.prepare(
                "INSERT OR REPLACE INTO content_checked(root,native_path,stamp) VALUES (?1,?2,?3)",
            )?;
            let mut detect =
                tx.prepare("INSERT OR IGNORE INTO detected_sensitive VALUES (?1,?2)")?;
            let mut prior_sensitive = tx.prepare("SELECT EXISTS(SELECT 1 FROM files WHERE root=?1
                AND json_extract(metadata,'$.platform.identity')=?2 AND json_extract(metadata,'$.sensitive')=1)")?;
            let walker = WalkDir::new(&self.root)
                .follow_links(false)
                .follow_root_links(false);
            let mut entries = if recursive {
                walker
            } else {
                walker.max_depth(1)
            }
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
                // Look for secrets now, in what a built-in reader handles, so
                // the flag exists before an agent sees the file (SAFE-008).
                // A file read before in the same state is not read again.
                let sensitive = if sensitive.is_none()
                    && metadata.len() <= crate::content::SCAN_DETECT_BYTES
                    && privacy.file_root(path)?.is_none()
                {
                    let stamp = format!("{}:{modified:?}:{created:?}", metadata.len());
                    let seen = checked
                        .query_row(params![self.root_key, key], |r| r.get::<_, String>(0))
                        .optional()?;
                    if seen.as_deref() == Some(stamp.as_str()) {
                        None
                    } else if crate::content::holds_secret(&self.root, relative) {
                        detect.execute(params![self.root_key, key])?;
                        Some("detected_content")
                    } else {
                        check.execute(params![self.root_key, key, stamp])?;
                        None
                    }
                } else {
                    sensitive
                };
                let modified_date = modified
                    .as_deref()
                    .and_then(|value| value.parse::<i128>().ok())
                    .and_then(|nanos| i64::try_from(nanos.div_euclid(1_000_000_000)).ok())
                    .map(civil_date);
                let format = if sensitive.is_some()
                    || !matches!(crate::content::kind(relative), "image" | "audio")
                    || privacy.file_root(path)?.is_some()
                {
                    Value::Null
                } else {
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
                // A quick hash, never of a sensitive or private file, so the
                // inventory holds nothing derived from what an agent may not
                // read. Without the option, an unchanged file keeps its last.
                let quick_hash = if sensitive.is_some() || privacy.file_root(path)?.is_some() {
                    Value::Null
                } else if self.quick_hash {
                    json!(crate::fs_scope::quick_hash(
                        &self.root,
                        relative,
                        metadata.len()
                    )?)
                } else {
                    previous
                        .query_row(params![self.root_key, key], |r| r.get::<_, String>(0))
                        .optional()?
                        .as_deref()
                        .map(serde_json::from_str::<Value>)
                        .transpose()?
                        .filter(|p| {
                            p["bytes"] == metadata.len()
                                && p["modified_ns"] == json!(modified)
                                && p["created_ns"] == json!(created)
                        })
                        .map_or(Value::Null, |p| p["quick_hash"].clone())
                };
                let mut attributes = json!({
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
                if !quick_hash.is_null() {
                    attributes["quick_hash"] = quick_hash;
                }
                insert.execute(params![
                    key,
                    relative.to_string_lossy(),
                    attributes.to_string()
                ])?;
                count += 1;
                progress.step(false);
            }
        }
        let separator = std::path::MAIN_SEPARATOR_STR;
        tx.execute_batch("DELETE FROM observed_moves;")?;
        tx.execute("INSERT INTO observed_moves
            WITH missing AS (
                SELECT f.id, f.metadata, json_extract(f.metadata,'$.platform.identity') AS identity
                FROM files f WHERE f.root=?1 AND json_extract(f.metadata,'$.platform.links')=1
                AND (?2 OR instr(f.path, ?3) = 0)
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
            params![self.root_key, recursive, separator])?;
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
             WHERE f.id IS NULL OR (
                 -- A quick hash changes the file only when both scans took one:
                 -- the first records a baseline (JOB-002).
                 (json_remove(f.metadata,'$.quick_hash') <> json_remove(p.metadata,'$.quick_hash')
                     OR json_extract(f.metadata,'$.quick_hash')
                         <> json_extract(p.metadata,'$.quick_hash'))
                 -- Flagging a file found sensitive while reading is no change of
                 -- its own: a marked file has no such event either (8.2a).
                 AND NOT (json_extract(p.metadata,'$.sensitivity_reason') IS 'detected_content'
                     AND json_remove(f.metadata,'$.sensitive','$.sensitivity_reason','$.format','$.quick_hash')
                       = json_remove(p.metadata,'$.sensitive','$.sensitivity_reason','$.format','$.quick_hash')))",
            params![self.root_key, run, actor],
        )?;
        tx.execute(
            "INSERT INTO events (root, run, actor, kind, path, native_path, before)
             SELECT ?1, ?2, ?3, 'missing', path, native_path, metadata FROM files f WHERE root = ?1
             AND (?4 OR instr(f.path, ?5) = 0)
             AND NOT EXISTS (SELECT 1 FROM pending p WHERE p.native_path = f.native_path)",
            params![self.root_key, run, actor, recursive, separator],
        )?;
        tx.execute(
            "DELETE FROM files AS f WHERE root = ?1
             AND (?2 OR instr(f.path, ?3) = 0)
             AND NOT EXISTS (SELECT 1 FROM pending p WHERE p.native_path = f.native_path)",
            params![self.root_key, recursive, separator],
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
        if person {
            crate::annotations::upgrade_stores(&self.db, Some(&self.root_key))?;
            crate::annotations::follow_files(&self.db, &self.root, &self.root_key, &before)?;
        }
        Ok(count)
    }

    /// Inventory rows with their annotation status, after `after`, in ID order.
    fn records(
        &self,
        after: i64,
        limit: Option<u32>,
        privacy: &mut Privacy,
        mut visit: impl FnMut(Record) -> Result<bool>,
    ) -> Result<()> {
        let mut statement = self.db.prepare(
            "SELECT f.id, f.path, f.metadata, a.data, EXISTS(SELECT 1 FROM detected_sensitive d
                 WHERE d.root=f.root AND d.native_path=f.native_path), a.path FROM files f
             LEFT JOIN file_annotations a ON a.identity=json_extract(f.metadata,'$.platform.identity')
             WHERE f.root = ?1 AND f.id > ?2 ORDER BY f.id LIMIT ?3",
        )?;
        let mut rows =
            statement.query(params![self.root_key, after, limit.map_or(-1, i64::from)])?;
        while let Some(row) = rows.next()? {
            let path: String = row.get(1)?;
            let mut metadata = serde_json::from_str::<Value>(&row.get::<_, String>(2)?)?;
            // The quick hash is the scan's own; no answer carries it.
            if let Some(fields) = metadata.as_object_mut() {
                fields.remove("quick_hash");
            }
            let private = privacy.file_root(&self.root.join(&path))?.is_some();
            if private && let Some(metadata) = metadata.as_object_mut() {
                metadata.remove("format");
            }
            if !self.agent
                && metadata["sensitive"] != true
                && row.get::<_, bool>(4)?
                && let Some(fields) = metadata.as_object_mut()
            {
                fields.insert("sensitive".into(), json!(true));
                fields.insert("sensitivity_reason".into(), json!("detected_content"));
                fields.remove("format");
            }
            let sensitive = metadata["sensitive"] == true;
            // Only the file's own record: under its identity at its path
            // (AUG-007).
            let own = row.get::<_, Option<String>>(5)?.is_some_and(|stored| {
                crate::annotations::same_path(
                    &stored,
                    &crate::annotations::path_text(&self.root.join(&path)),
                )
            });
            let annotation = match row.get::<_, Option<String>>(3)? {
                Some(data) if own && !private && !sensitive => Some(serde_json::from_str(&data)?),
                _ => None,
            };
            // To an agent without content, a file kept from the person's
            // fields shows as current, as a processed one does (IFACE-027).
            let kept = self.blind
                && !private
                && !sensitive
                && match crate::annotations::identity(&metadata) {
                    Ok(identity) => !Store::Main(&self.db)
                        .lookup(&identity, &self.root.join(&path), None, &self.root)?
                        .held("", &crate::annotations::FIELDS)
                        .is_empty(),
                    Err(_) => false,
                };
            let record = Record {
                id: row.get(0)?,
                path,
                metadata,
                private,
                sensitive,
                annotation,
                kept,
            };
            if !visit(record)? {
                break;
            }
        }
        Ok(())
    }

    pub fn files(&self, after: i64, limit: u32, fields: Option<&[String]>) -> Result<Value> {
        if let Some(fields) = fields
            && let Some(unknown) = fields
                .iter()
                .find(|field| !FIELDS.contains(&field.as_str()))
        {
            bail!("unknown field {unknown}; choose from {}", FIELDS.join(", "));
        }
        let vocabulary = Store::Main(&self.db).vocabulary()?;
        let mut privacy = Privacy::default();
        let mut records = Vec::new();
        crate::limits::check("limit", u64::from(limit), 1, crate::limits::LIST)?;
        self.records(after, Some(limit + 1), &mut privacy, |record| {
            records.push(match fields {
                None => record.default_view(&vocabulary),
                Some(fields) => {
                    let mut result = record.select(fields, &vocabulary);
                    if !record.private
                        && !record.sensitive
                        && fields.iter().any(|f| f == "media")
                        && !(self.agent && self.blind)
                        && let Some(summary) = crate::properties::summary(self, record.id, false)?
                    {
                        result["media"] = summary;
                    }
                    result
                }
            });
            Ok(true)
        })?;
        // Read one extra row to know whether another page exists.
        let more = records.len() > limit as usize;
        records.truncate(limit as usize);
        let next_after = more.then(|| records.last().map(|record| record["file_id"].clone()));
        Ok(json!({"next_after": next_after.flatten(), "items": records}))
    }

    /// Find files by annotation, kind, date or text, returning compact rows.
    pub fn search(&self, filters: &SearchFilters) -> Result<Value> {
        let vocabulary = Store::Main(&self.db).vocabulary()?;
        let mut privacy = Privacy::default();
        crate::limits::check("limit", u64::from(filters.limit), 1, crate::limits::LIST)?;
        let limit = filters.limit as usize;
        let lower = |text: &str| text.to_lowercase();
        let text = filters.text.as_deref().map(lower);
        let tag = filters.tag.as_deref().map(lower);
        let label = filters.label.as_deref().map(lower);
        let mut matches = Vec::new();
        let mut more = false;
        self.records(filters.after, None, &mut privacy, |record| {
            let view = record.compact(&vocabulary);
            let strings = |key: &str| -> Vec<String> {
                view[key]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(lower)
                    .collect()
            };
            let date = record.metadata["modified_date"].as_str().unwrap_or("");
            let keep = filters
                .kind
                .as_ref()
                .is_none_or(|kind| record.metadata["kind"] == *kind)
                && filters
                    .status
                    .as_ref()
                    .is_none_or(|status| view["status"] == *status)
                && filters
                    .modified_after
                    .as_ref()
                    .is_none_or(|after| date >= after.as_str())
                && filters
                    .modified_before
                    .as_ref()
                    .is_none_or(|before| date <= before.as_str())
                && tag.as_ref().is_none_or(|tag| strings("tags").contains(tag))
                && label
                    .as_ref()
                    .is_none_or(|label| strings("standardized_tags").contains(label))
                && text.as_ref().is_none_or(|text| {
                    lower(&record.path).contains(text)
                        || view["summary"]
                            .as_str()
                            .is_some_and(|summary| lower(summary).contains(text))
                        || strings("tags")
                            .iter()
                            .chain(&strings("standardized_tags"))
                            .any(|tag| tag.contains(text))
                });
            if keep {
                if matches.len() == limit {
                    more = true;
                    return Ok(false);
                }
                matches.push(view);
            }
            Ok(true)
        })?;
        let next_after = more
            .then(|| matches.last().map(|row: &Value| row["file_id"].clone()))
            .flatten();
        Ok(json!({"next_after":next_after,"items":matches}))
    }

    /// A summary of this inventory: what an agent should check first.
    pub fn status(&self) -> Result<Value> {
        self.status_for(false)
    }

    /// `status`; for the person at a terminal, with how many records of
    /// their fields wait for them to say which file is theirs (AUG-007).
    pub fn status_for(&self, person: bool) -> Result<Value> {
        let mut privacy = Privacy::default();
        let mut counts = std::collections::BTreeMap::<&str, u64>::new();
        let mut private_folders = std::collections::BTreeSet::new();
        let mut files = 0;
        self.records(0, None, &mut privacy, |record| {
            files += 1;
            *counts.entry(record.status()).or_default() += 1;
            Ok(true)
        })?;
        let mut statement = self.db.prepare("SELECT path FROM files WHERE root=?1")?;
        for path in statement.query_map([&self.root_key], |row| row.get::<_, String>(0))? {
            if let Some(root) = privacy.file_root(&self.root.join(path?))? {
                private_folders.insert(root);
            }
        }
        let last_scan = self
            .db
            .query_row(
                "SELECT run, strftime('%Y-%m-%dT%H:%M:%SZ', happened), after FROM events WHERE root=?1 AND kind='scan_completed'
                ORDER BY id DESC LIMIT 1",
                [&self.root_key],
                |row| {
                    Ok(json!({"run_id":row.get::<_, Option<i64>>(0)?,"time":row.get::<_, String>(1)?,
                        "result":row.get::<_, Option<String>>(2)?
                            .and_then(|text| serde_json::from_str::<Value>(&text).ok())}))
                },
            )
            .optional()?;
        let events: i64 = self.db.query_row(
            "SELECT count(*) FROM events WHERE root=?1 AND kind != 'sensitive_detected'",
            [&self.root_key],
            |row| row.get(0),
        )?;
        let mut status = json!({
            "root": self.root,
            "root_private": policy::private_root(&self.root)?.is_some(),
            "private_folders": private_folders.len(),
            "files": files,
            "annotations": counts,
            "last_scan": last_scan,
            "events": events,
            "jobs": self.jobs()?,
            "models": crate::models::list()?,
            "database": self.database,
        });
        if let Some(progress) = crate::media_queue::status(self)? {
            status["media_queue"] = progress;
        }
        // Records of the person's fields waiting for the person to say which
        // file is theirs (AUG-007); only the person is told.
        if person && !self.agent {
            status["annotations_waiting"] = json!(Store::Main(&self.db).waiting()?);
        }
        Ok(status)
    }

    /// Delete ledger events older than `keep_days`, keeping anything still
    /// referenced by a later scan, an active plan, or a scheduled job.
    /// Problems a person should look at; an empty list means none found.
    /// Findings name profiles and counts, never paths (convention 5.2).
    pub fn check(&self) -> Result<Value> {
        let mut findings = Vec::new();
        let integrity: String = self
            .db
            .query_row("PRAGMA quick_check", [], |row| row.get(0))?;
        if integrity != "ok" {
            findings.push(json!({"check":"database","message":format!("integrity check failed: {integrity}")}));
        }
        let ambiguous: i64 = self.db.query_row(
            "SELECT count(*) FROM moves JOIN plans ON plans.id=moves.plan
            WHERE plans.root=?1 AND moves.status IN ('ambiguous','intent')",
            [&self.root_key],
            |row| row.get(0),
        )?;
        if ambiguous > 0 {
            findings.push(json!({"check":"moves","message":format!(
                "{ambiguous} move(s) need reconciliation: verify source and destination, then `plan show` the affected plan")}));
        }
        // Setup details stay out of this result, which agents also read (IFACE-016).
        let setup = crate::config::findings(None)?.len();
        if setup > 0 {
            findings.push(json!({"check":"config","message":format!(
                "{setup} configuration problem(s); run filepnt config check in a terminal")}));
        }
        Ok(json!({"findings":findings}))
    }

    /// Changes when another connection commits to the database, so the
    /// viewer can re-read without reading everything on a timer.
    pub fn data_version(&self) -> Result<i64> {
        Ok(self
            .db
            .query_row("PRAGMA data_version", [], |row| row.get(0))?)
    }

    pub fn prune(&self, keep_days: u32, vacuum: bool) -> Result<Value> {
        let _progress = crate::progress::Progress::start(self, crate::progress::Job::Prune, None);
        crate::limits::check(
            "keep_days",
            u64::from(keep_days),
            1,
            crate::limits::KEEP_DAYS,
        )?;
        let _lock = self.writer_lock()?;
        let boundary: Option<i64> = self.db.query_row(
            "SELECT min(boundary) FROM (
                SELECT min(id) AS boundary FROM events
                    WHERE root=?1 AND happened >= datetime('now', printf('-%d days', ?2))
                UNION ALL SELECT min(run) FROM events
                    WHERE root=?1 AND happened >= datetime('now', printf('-%d days', ?2))
                UNION ALL SELECT min(last_run) FROM jobs WHERE root=?1
                UNION ALL SELECT min(scan) FROM plans WHERE root=?1 AND status <> 'applied'
                -- A folder's latest completed scan is never pruned (D-022).
                UNION ALL SELECT max(run) FROM events WHERE root=?1 AND kind='scan_completed'
                UNION ALL SELECT max(id) + 1 FROM events WHERE root=?1
            )",
            params![self.root_key, keep_days],
            |row| row.get(0),
        )?;
        let deleted = match boundary {
            Some(boundary) => self.db.execute(
                "DELETE FROM events WHERE root=?1 AND id < ?2",
                params![self.root_key, boundary],
            )?,
            None => 0,
        };
        if vacuum {
            self.db.execute_batch("VACUUM;")?;
        }
        Ok(json!({"deleted":deleted,"kept_days":keep_days,"vacuumed":vacuum}))
    }

    /// Apply the same privacy filtering to terminal and API history.
    pub(crate) fn history_row(
        row: &rusqlite::Row<'_>,
        root: &std::path::Path,
        privacy: &mut Privacy,
    ) -> Result<Value> {
        let before: Option<String> = row.get(6)?;
        let after: Option<String> = row.get(7)?;
        let path: Option<String> = row.get(4)?;
        let private = match &path {
            Some(path) => privacy.file_root(&root.join(path))?.is_some(),
            None => false,
        };
        let metadata = |text: Option<String>| -> Result<Option<Value>> {
            let mut value = text
                .as_deref()
                .map(serde_json::from_str::<Value>)
                .transpose()?;
            if let Some(value) = value.as_mut().and_then(Value::as_object_mut) {
                value.remove("quick_hash");
                if private {
                    value.remove("format");
                }
            }
            Ok(value)
        };
        Ok(json!({
            "event_id": row.get::<_, i64>(0)?,
            "run_id": row.get::<_, i64>(1)?,
            "actor": row.get::<_, String>(2)?,
            "kind": row.get::<_, String>(3)?,
            "path": path,
            "time": row.get::<_, String>(5)?,
            "before": metadata(before)?,
            "after": metadata(after)?,
            "message": row.get::<_, Option<String>>(8)?,
        }))
    }

    /// Events newest first; `before` is the last event_id of the previous
    /// page, or 0 for the first.
    pub fn history(&self, before: i64, limit: u32) -> Result<Value> {
        let mut privacy = Privacy::default();
        let mut statement = self.db.prepare(
            "SELECT id, COALESCE(run,id), actor, kind, path, strftime('%Y-%m-%dT%H:%M:%SZ', happened), before, after, message
             FROM events WHERE root = ?1 AND (?2 = 0 OR id < ?2)
             AND kind != 'sensitive_detected' ORDER BY id DESC LIMIT ?3",
        )?;
        crate::limits::check("limit", u64::from(limit), 1, crate::limits::LIST)?;
        let mut rows = statement.query(params![self.root_key, before, limit + 1])?;
        let mut events = Vec::new();
        while let Some(row) = rows.next()? {
            events.push(Self::history_row(row, &self.root, &mut privacy)?);
        }
        let more = events.len() > limit as usize;
        events.truncate(limit as usize);
        let next = events
            .last()
            .filter(|_| more)
            .map(|event| event["event_id"].clone());
        Ok(json!({"items":events,"next_after":next}))
    }
}

/// Fields `files --fields` can return besides `id`.
const FIELDS: &[&str] = &[
    "path",
    "kind",
    "bytes",
    "modified_date",
    "sensitive",
    "metadata",
    "annotation",
    "annotation_status",
    "summary",
    "tags",
    "standardized_tags",
    "media",
];

pub(crate) struct Record {
    id: i64,
    path: String,
    metadata: Value,
    private: bool,
    sensitive: bool,
    annotation: Option<Value>,
    /// Kept from the person's fields, to an agent without content.
    kept: bool,
}

impl Record {
    fn status(&self) -> &'static str {
        if self.private {
            "private"
        } else if self.sensitive {
            "sensitive"
        } else {
            match &self.annotation {
                _ if self.kept => "current",
                None => "missing",
                Some(data) if is_current(data, &self.metadata) => "current",
                Some(_) => "stale",
            }
        }
    }

    fn current(&self, vocabulary: &crate::annotations::Vocabulary) -> Option<Value> {
        (self.status() == "current")
            .then(|| {
                self.annotation
                    .as_ref()
                    .map(|data| public_view(data, vocabulary))
            })
            .flatten()
    }

    fn default_view(&self, vocabulary: &crate::annotations::Vocabulary) -> Value {
        let annotation = match self.status() {
            "current" => json!({"status":"current","data":self.current(vocabulary)}),
            // A stale annotation still holds the person's text and its
            // history, for them to read; an agent needs content to see it.
            "stale" => json!({"status":"stale","data":self.annotation.as_ref()
                .map(|data| public_view(data, vocabulary))}),
            _ => Value::Null,
        };
        json!({"file_id":self.id,"path":self.path,"metadata":self.metadata,"annotation":annotation})
    }

    fn compact(&self, vocabulary: &crate::annotations::Vocabulary) -> Value {
        let mut view = json!({"file_id":self.id,"path":self.path,"kind":self.metadata["kind"],
            "modified_date":self.metadata["modified_date"],"status":self.status()});
        if let Some(data) = self.current(vocabulary) {
            for key in ["summary", "tags", "standardized_tags"] {
                if !data[key].is_null() {
                    view[key] = data[key].clone();
                }
            }
        }
        view
    }

    fn select(&self, fields: &[String], vocabulary: &crate::annotations::Vocabulary) -> Value {
        let current = self.current(vocabulary);
        let mut view = json!({"file_id":self.id});
        for field in fields {
            view[field.as_str()] = match field.as_str() {
                "path" => json!(self.path),
                "kind" | "bytes" | "modified_date" | "sensitive" => {
                    self.metadata[field.as_str()].clone()
                }
                "metadata" => self.metadata.clone(),
                "annotation" => self.default_view(vocabulary)["annotation"].clone(),
                "annotation_status" => json!(self.status()),
                key => current
                    .as_ref()
                    .map_or(Value::Null, |data| data[key].clone()),
            };
        }
        view
    }
}

#[derive(clap::Args, serde::Deserialize, Default)]
pub struct SearchFilters {
    /// Match a freeform tag exactly (case-insensitive).
    #[arg(long)]
    #[serde(default)]
    tag: Option<String>,
    /// Match a standardized label exactly (case-insensitive).
    #[arg(long)]
    #[serde(default)]
    label: Option<String>,
    /// Match the file kind: image, audio, video, archive, document, or other.
    #[arg(long)]
    #[serde(default)]
    kind: Option<String>,
    /// Match text in the path, summary, tags, or labels (case-insensitive).
    #[arg(long)]
    #[serde(default)]
    text: Option<String>,
    /// Match the annotation status: current, stale, missing, private, or sensitive.
    #[arg(long)]
    #[serde(default)]
    status: Option<String>,
    /// Modified on or after this date (YYYY-MM-DD).
    #[arg(long)]
    #[serde(default)]
    modified_after: Option<String>,
    /// Modified on or before this date (YYYY-MM-DD).
    #[arg(long)]
    #[serde(default)]
    modified_before: Option<String>,
    /// Continue from a previous next_cursor.
    #[arg(long = "cursor", id = "cursor", default_value_t = 0)]
    #[serde(default)]
    after: i64,
    /// Maximum matches to return (1 to 100).
    #[arg(long, default_value_t = 50)]
    #[serde(default = "default_search_limit")]
    limit: u32,
}

fn default_search_limit() -> u32 {
    50
}
