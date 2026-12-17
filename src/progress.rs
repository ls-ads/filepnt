//! Best-effort live counters outside the inventory transaction. A scan holds
//! that transaction until publication. Never send file names or annotations.
use crate::{inventory::Inventory, policy};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{Read, Seek, Write},
    path::PathBuf,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) enum Job {
    Index,
    ScheduledIndex,
    Annotate,
    Plan,
    Undo,
    Validate,
    Move,
    Group,
    Follow,
    Analyze,
    Retry,
    Prune,
}
impl Job {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Index => "Indexing",
            Self::ScheduledIndex => "Scheduled index",
            Self::Annotate => "Annotation",
            Self::Plan => "Planning moves",
            Self::Undo => "Planning undo",
            Self::Validate => "Checking moves",
            Self::Move => "Moving files",
            Self::Group => "Grouping",
            Self::Follow => "Group preview",
            Self::Analyze => "File analysis",
            Self::Retry => "Retry",
            Self::Prune => "Pruning history",
        }
    }
}
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub job: Job,
    pub done: u64,
    pub total: Option<u64>,
    pub failed: u64,
    pub started: u64,
    pub event: i64,
    root: [u8; 32],
}
fn directory(inv: &Inventory) -> PathBuf {
    inv.database.with_added_extension("monitor")
}
fn now() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

struct Publisher {
    path: PathBuf,
    _lease: File,
    data: File,
    last: Instant,
}
impl Publisher {
    fn open(inv: &Inventory) -> std::io::Result<Self> {
        let dir = directory(inv);
        if let Err(e) = fs::create_dir(&dir)
            && e.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(e);
        }
        if policy::linked(&fs::symlink_metadata(&dir)?) {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        let path = dir.join(format!("{}-{}.live", std::process::id(), now().as_nanos()));
        let lease = File::create_new(&path)?;
        lease.try_lock()?;
        let data = File::create_new(path.with_extension("counts"))?;
        Ok(Self {
            path,
            _lease: lease,
            data,
            last: Instant::now(),
        })
    }
    fn publish(&mut self, snap: &Snapshot) -> std::io::Result<()> {
        let bytes = serde_json::to_vec(snap)?;
        self.data.rewind()?;
        self.data.write_all(&bytes)?;
        self.data.set_len(bytes.len() as u64)?;
        self.last = Instant::now();
        Ok(())
    }
}
impl Drop for Publisher {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.path.with_extension("counts"));
        let _ = fs::remove_file(&self.path);
    }
}
pub(crate) struct Progress {
    publisher: Option<Publisher>,
    snap: Snapshot,
}
impl Progress {
    pub(crate) fn start(inv: &Inventory, job: Job, total: Option<u64>) -> Self {
        let event = inv
            .db
            .query_row(
                "SELECT coalesce(max(id),0) FROM events WHERE root=?1",
                [&inv.root_key],
                |r| r.get(0),
            )
            .unwrap_or_default();
        let snap = Snapshot {
            job,
            done: 0,
            failed: 0,
            total,
            started: now().as_secs(),
            event,
            root: *blake3::hash(&inv.root_key).as_bytes(),
        };
        let mut publisher = Publisher::open(inv).ok();
        if let Some(p) = publisher.as_mut() {
            let _ = p.publish(&snap);
        }
        Self { publisher, snap }
    }
    pub(crate) fn step(&mut self, failed: bool) {
        self.set(self.snap.done + 1, self.snap.failed + u64::from(failed));
    }
    pub(crate) fn set(&mut self, done: u64, failed: u64) {
        self.snap.done = done;
        self.snap.failed = failed;
        if let Some(p) = self.publisher.as_mut()
            && (done == 1 || p.last.elapsed() >= Duration::from_millis(450))
        {
            let _ = p.publish(&self.snap);
        }
    }
}

pub(crate) fn live(inv: &Inventory) -> Vec<Snapshot> {
    let dir = directory(inv);
    if !fs::symlink_metadata(&dir).is_ok_and(|m| !policy::linked(&m)) {
        return vec![];
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return vec![];
    };
    let mut jobs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("live")
            || !entry.file_type().is_ok_and(|t| t.is_file())
        {
            continue;
        }
        let Ok(lock) = File::open(&path) else {
            continue;
        };
        // Exclusive lease vanishes automatically on worker exit or crash.
        if !matches!(lock.try_lock_shared(), Err(fs::TryLockError::WouldBlock)) {
            continue;
        }
        let data = path.with_extension("counts");
        if !fs::symlink_metadata(&data).is_ok_and(|m| m.is_file() && !policy::linked(&m)) {
            continue;
        }
        let Ok(file) = File::open(data) else { continue };
        if let Ok(s) = serde_json::from_reader::<_, Snapshot>(file.take(1024))
            && (inv.root_key.is_empty() || s.root == *blake3::hash(&inv.root_key).as_bytes())
        {
            jobs.push(s);
        }
    }
    jobs.sort_by_key(|s| (s.started, s.event, s.job.label()));
    jobs
}
