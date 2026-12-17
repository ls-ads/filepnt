//! Annotation storage.
//!
//! Annotations are keyed by the file's platform identity, so every inventory
//! that contains a file sees the same summary, tags and flags. Annotations of
//! files in private folders live in `.filepnt-private/annotations.sqlite3`
//! inside the protected folder, so operating-system permissions on that
//! folder also protect what models derived from it.

use std::{
    collections::{BTreeSet, HashMap},
    ops::Deref,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::{
    fs_scope,
    inventory::{Inventory, key_path},
    policy,
};

pub(crate) const STORE_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS file_annotations (
    identity TEXT PRIMARY KEY,
    revision TEXT NOT NULL,
    data TEXT NOT NULL,
    recorded TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE TABLE IF NOT EXISTS photo_inference (
    cache_key TEXT PRIMARY KEY,
    model TEXT NOT NULL,
    result TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS tag_vocabulary (
    tag TEXT PRIMARY KEY,
    label TEXT NOT NULL
);
-- Tags whose label the person's own run assigned (convention 13.8).
CREATE TABLE IF NOT EXISTS tag_vocabulary_person (
    tag TEXT PRIMARY KEY
);
-- Records holding the person's fields that could belong to more than one
-- file, and those files, until the person says which (AUG-007).
CREATE TABLE IF NOT EXISTS file_annotation_waiting (
    record TEXT NOT NULL,
    identity TEXT NOT NULL,
    path TEXT NOT NULL
);
-- Upgrades a store has had (AUG-007).
CREATE TABLE IF NOT EXISTS store_marks (
    name TEXT PRIMARY KEY
);";

/// Labels for freeform tags, and which of them the person's run assigned.
pub(crate) struct Vocabulary {
    pub(crate) labels: HashMap<String, String>,
    pub(crate) person: std::collections::HashSet<String>,
}

impl Deref for Vocabulary {
    type Target = HashMap<String, String>;
    fn deref(&self) -> &HashMap<String, String> {
        &self.labels
    }
}

pub(crate) const PRIVATE_STORE: &str = "annotations.sqlite3";

/// Memoizes private-folder lookups for the duration of one operation. Never
/// keep one across requests: a folder can be marked private at any time.
#[derive(Default)]
pub(crate) struct Privacy {
    roots: HashMap<PathBuf, Option<PathBuf>>,
}

impl Privacy {
    /// The nearest folder at or above `directory` that holds a private marker.
    pub(crate) fn root_for(&mut self, directory: &Path) -> Result<Option<PathBuf>> {
        if let Some(found) = self.roots.get(directory) {
            return Ok(found.clone());
        }
        let found = if policy::has_marker(directory)? {
            Some(directory.to_owned())
        } else {
            match directory.parent() {
                Some(parent) => self.root_for(parent)?,
                None => None,
            }
        };
        self.roots.insert(directory.to_owned(), found.clone());
        Ok(found)
    }

    pub(crate) fn file_root(&mut self, absolute: &Path) -> Result<Option<PathBuf>> {
        self.root_for(absolute.parent().context("expected a file path")?)
    }
}

pub(crate) enum Store<'a> {
    Main(&'a Connection),
    Private(Connection),
}

impl Deref for Store<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        match self {
            Self::Main(db) => db,
            Self::Private(db) => db,
        }
    }
}

/// A stored record and where it was kept.
#[derive(Clone, Debug)]
pub(crate) struct Kept {
    pub(crate) identity: String,
    pub(crate) revision: String,
    pub(crate) data: Value,
    pub(crate) path: Option<String>,
}

impl Kept {
    /// Whether the file now at `path` was created at another time than the
    /// file this record was written for: a later file reusing its identity.
    /// Unknown when either time is missing, and then not reused.
    pub(crate) fn reused_at(&self, path: &Path) -> bool {
        let Some(recorded) = self.data["observed"]["created_ns"].as_str() else {
            return false;
        };
        std::fs::symlink_metadata(path)
            .ok()
            .and_then(|metadata| crate::inventory::timestamp(metadata.created()))
            .is_some_and(|now| now != recorded)
    }

    /// Whether it holds any field the person wrote.
    pub(crate) fn persons(&self) -> bool {
        FIELDS.iter().any(|field| by_person(&self.data, field))
    }

    /// The fields the person wrote that it holds for a file at `revision`:
    /// all of them for its own revision, what carries forward for another.
    pub(crate) fn held(&self, revision: &str, fields: &[&'static str]) -> Vec<&'static str> {
        let data = if self.revision == revision {
            self.data.clone()
        } else {
            carry_forward(&self.data)
        };
        fields
            .iter()
            .copied()
            .filter(|field| by_person(&data, field))
            .collect()
    }
}

/// What a store keeps that concerns one file: its own record (kept under
/// its identity at its path) and every other record that could be its: one
/// under its identity at another path, one at its path under another
/// identity, one of its content whose file is gone, one waiting for the
/// person to say which file it belongs to (AUG-007).
#[derive(Debug, Default)]
pub(crate) struct Found {
    pub(crate) own: Option<Kept>,
    pub(crate) others: Vec<Kept>,
}

impl Found {
    /// The person's fields among `fields` that any record that could be the
    /// file's holds: a guarded actor replaces none of them.
    pub(crate) fn held(&self, revision: &str, fields: &[&'static str]) -> Vec<&'static str> {
        let mut held: Vec<&'static str> = Vec::new();
        for kept in self.own.iter().chain(&self.others) {
            for field in kept.held(revision, fields) {
                if !held.contains(&field) {
                    held.push(field);
                }
            }
        }
        held
    }
}

/// Below this many bytes, content alone never says two files are one:
/// empty and tiny files share their content too often (AUG-007).
pub(crate) const CONTENT_MATCH_MIN: u64 = 64;

/// Whether paths on this platform's usual filesystems ignore case.
const CASE_FOLDS: bool = cfg!(any(windows, target_os = "macos"));

/// Whether two stored paths name the same place.
pub(crate) fn same_path(left: &str, right: &str) -> bool {
    if CASE_FOLDS {
        left.to_lowercase() == right.to_lowercase()
    } else {
        left == right
    }
}

/// Whether `path` lies inside `root`, as the filesystem compares names.
pub(crate) fn inside(path: &str, root: &Path) -> bool {
    let root = path_text(root);
    let root = root.trim_end_matches(['/', '\\']);
    path.len() > root.len()
        && same_path(&path[..root.len()], root)
        && path[root.len()..].starts_with(['/', '\\'])
}

/// The byte count a revision records.
pub(crate) fn revision_len(revision: &str) -> Option<u64> {
    revision.rsplit(':').nth(2)?.parse().ok()
}

impl Store<'_> {
    pub(crate) fn is_private(&self) -> bool {
        matches!(self, Self::Private(_))
    }

    fn kept<P: rusqlite::Params>(&self, sql: &str, values: P) -> Result<Vec<Kept>> {
        let mut statement = self.prepare(sql)?;
        let rows = statement.query_map(values, |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })?;
        let mut kept = Vec::new();
        for row in rows {
            let (identity, revision, data, path) = row?;
            kept.push(Kept {
                identity,
                revision,
                data: serde_json::from_str(&data)?,
                path,
            });
        }
        Ok(kept)
    }

    /// Everything kept that concerns the file at `path` (absolute) with
    /// `identity`, in the inventory at `root`. With `hash`, the file's
    /// content hash, a record of that content whose file is gone counts
    /// too, if the content is large enough to tell files apart and the
    /// record is of the same root. The one lookup every reader uses: it
    /// moves nothing (AUG-007).
    pub(crate) fn lookup(
        &self,
        identity: &str,
        path: &Path,
        hash: Option<&str>,
        root: &Path,
    ) -> Result<Found> {
        let mut found = Found::default();
        let columns = "SELECT identity, revision, data, path FROM file_annotations";
        if !has_column(self, "file_annotations", "path")? {
            // A store from before paths were kept: its content must agree.
            found.own = self
                .kept(
                    "SELECT identity, revision, data, NULL FROM file_annotations WHERE identity=?1",
                    [identity],
                )?
                .into_iter()
                .find(|kept| {
                    hash.is_some_and(|hash| {
                        !hash.is_empty() && content_hash(&kept.revision) == hash
                    })
                });
            return Ok(found);
        }
        let text = path_text(path);
        let add = |found: &mut Found, kept: Kept| {
            let seen = found
                .own
                .iter()
                .chain(&found.others)
                .any(|other| other.identity == kept.identity);
            if !seen {
                found.others.push(kept);
            }
        };
        for kept in self.kept(&format!("{columns} WHERE identity=?1"), [identity])? {
            // A later file that reuses the identity at the same path, as a
            // freed inode is, is told apart by its creation time (AUG-007).
            if kept
                .path
                .as_deref()
                .is_some_and(|stored| same_path(stored, &text))
                && !kept.reused_at(path)
            {
                found.own = Some(kept);
            } else {
                add(&mut found, kept);
            }
        }
        let by_path = if CASE_FOLDS {
            format!("{columns} WHERE path=?1 COLLATE NOCASE")
        } else {
            format!("{columns} WHERE path=?1")
        };
        for kept in self.kept(&by_path, [&text])? {
            if kept
                .path
                .as_deref()
                .is_some_and(|stored| same_path(stored, &text))
            {
                add(&mut found, kept);
            }
        }
        if let Some(hash) = hash.filter(|hash| hash.len() == 64) {
            for kept in self.kept(&format!("{columns} WHERE substr(revision, -64)=?1"), [hash])? {
                let large =
                    revision_len(&kept.revision).is_some_and(|len| len >= CONTENT_MATCH_MIN);
                // Its file is gone from where it was kept: nothing there, or
                // another file, even one that reuses its identity.
                let gone = kept.path.as_deref().is_some_and(|old| {
                    inside(old, root)
                        && (kept.reused_at(Path::new(old))
                            || std::fs::symlink_metadata(old).map_or(true, |metadata| {
                                crate::inventory::platform_metadata(Path::new(old), &metadata)
                                    ["identity"]
                                    .as_str()
                                    != Some(kept.identity.as_str())
                            }))
                });
                if large && gone {
                    add(&mut found, kept);
                }
            }
        }
        if has_table(self, "file_annotation_waiting")? {
            let waiting = if CASE_FOLDS {
                format!(
                    "{columns} WHERE identity IN (SELECT record FROM file_annotation_waiting
                        WHERE identity=?1 OR path=?2 COLLATE NOCASE)"
                )
            } else {
                format!(
                    "{columns} WHERE identity IN (SELECT record FROM file_annotation_waiting
                        WHERE identity=?1 OR path=?2)"
                )
            };
            for kept in self.kept(&waiting, params![identity, text])? {
                // A waiting record is no file's own until the person says so.
                if found
                    .own
                    .as_ref()
                    .is_some_and(|own| own.identity == kept.identity)
                {
                    let own = found.own.take().expect("checked");
                    found.others.push(own);
                } else {
                    add(&mut found, kept);
                }
            }
        }
        Ok(found)
    }

    /// The file's own record, for showing what is current.
    pub(crate) fn own(&self, identity: &str, path: &Path, root: &Path) -> Result<Option<Kept>> {
        Ok(self.lookup(identity, path, None, root)?.own)
    }

    /// Store `data` as the record of the file at `path` under `identity`.
    /// `adopted`, a record the person's own write takes over, moves to it;
    /// no other record is deleted or moved here (AUG-007).
    pub(crate) fn put_at(
        &self,
        identity: &str,
        path: &Path,
        revision: &str,
        data: &Value,
        adopted: Option<&str>,
    ) -> Result<()> {
        if !has_column(self, "file_annotations", "path")? {
            return self.put(identity, revision, data);
        }
        if let Some(adopted) = adopted.filter(|adopted| *adopted != identity) {
            self.execute("DELETE FROM file_annotations WHERE identity=?1", [adopted])?;
            if has_table(self, "file_annotation_waiting")? {
                self.execute(
                    "DELETE FROM file_annotation_waiting WHERE record=?1",
                    [adopted],
                )?;
            }
        }
        self.execute(
            "INSERT INTO file_annotations(identity, revision, data, path) VALUES (?1, ?2, ?3, ?4)
            ON CONFLICT(identity) DO UPDATE SET revision=excluded.revision,
                data=excluded.data, path=excluded.path, recorded=CURRENT_TIMESTAMP",
            params![identity, revision, data.to_string(), path_text(path)],
        )?;
        Ok(())
    }

    /// Move the record under `from` to the file with `identity` at `path`,
    /// keeping its data: what the person's scan, an organize move or the
    /// person's settling does, never a guarded actor (AUG-007).
    pub(crate) fn follow(&self, from: &str, identity: &str, path: &Path) -> Result<()> {
        if from != identity {
            self.execute("DELETE FROM file_annotations WHERE identity=?1", [identity])?;
        }
        self.execute(
            "UPDATE file_annotations SET identity=?2, path=?3 WHERE identity=?1",
            params![from, identity, path_text(path)],
        )?;
        self.execute(
            "DELETE FROM file_annotation_waiting WHERE record=?1",
            [from],
        )?;
        Ok(())
    }

    /// Mark the record under `record` as waiting for the person to say which
    /// of `candidates` (identity, absolute path) it belongs to.
    pub(crate) fn wait(&self, record: &str, candidates: &[(String, String)]) -> Result<()> {
        self.execute(
            "DELETE FROM file_annotation_waiting WHERE record=?1",
            [record],
        )?;
        for (identity, path) in candidates {
            self.execute(
                "INSERT INTO file_annotation_waiting(record, identity, path) VALUES (?1, ?2, ?3)",
                params![record, identity, path],
            )?;
        }
        Ok(())
    }

    /// How many records wait for the person.
    pub(crate) fn waiting(&self) -> Result<u64> {
        if !has_table(self, "file_annotation_waiting")? {
            return Ok(0);
        }
        Ok(self.query_row(
            "SELECT count(DISTINCT record) FROM file_annotation_waiting",
            [],
            |row| row.get::<_, i64>(0),
        )? as u64)
    }

    pub(crate) fn put(&self, identity: &str, revision: &str, data: &Value) -> Result<()> {
        self.execute(
            "INSERT INTO file_annotations(identity, revision, data) VALUES (?1, ?2, ?3)
            ON CONFLICT(identity) DO UPDATE SET revision=excluded.revision,
                data=excluded.data, recorded=CURRENT_TIMESTAMP",
            params![identity, revision, data.to_string()],
        )?;
        Ok(())
    }

    pub(crate) fn vocabulary(&self) -> Result<Vocabulary> {
        let mut statement = self.prepare("SELECT tag, label FROM tag_vocabulary")?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let labels = rows.collect::<rusqlite::Result<_>>()?;
        // A store an agent reads may predate the table: nothing is the
        // person's mapping then, so hand-written tags show no label.
        let person = if has_table(self, "tag_vocabulary_person")? {
            let mut statement = self.prepare("SELECT tag FROM tag_vocabulary_person")?;
            let rows = statement.query_map([], |row| row.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        } else {
            Default::default()
        };
        Ok(Vocabulary { labels, person })
    }
}

/// Whether a private folder has no annotation store yet while serving an
/// agent, which creates none: its files are skipped, not refused (A17).
pub(crate) fn private_store_missing(private_root: &Path) -> bool {
    crate::folders::is_read_only() && !private_store_exists(private_root)
}

/// Whether a private folder already has its annotation store.
pub(crate) fn private_store_exists(private_root: &Path) -> bool {
    private_root
        .join(policy::PRIVATE_DIR)
        .join(PRIVATE_STORE)
        .exists()
}

/// The content hash a revision ends with.
pub(crate) fn content_hash(revision: &str) -> &str {
    revision.rsplit(':').next().unwrap_or_default()
}

pub(crate) fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

pub(crate) fn has_column(db: &Connection, table: &str, column: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
        params![table, column],
        |row| row.get(0),
    )?)
}

/// The mark a store carries once the person's upgrade gave its records
/// their paths (AUG-007, MCP-002).
const PATHS_RECORDED: &str = "paths_recorded";

/// Whether a store has had the person's upgrade.
pub(crate) fn upgraded(db: &Connection) -> Result<bool> {
    Ok(has_table(db, "store_marks")?
        && db.query_row(
            "SELECT EXISTS(SELECT 1 FROM store_marks WHERE name=?1)",
            [PATHS_RECORDED],
            |row| row.get(0),
        )?)
}

/// Add the `path` column to a store that lacks it, inside the caller's
/// transaction.
fn add_path_column(db: &Connection) -> Result<()> {
    if !has_column(db, "file_annotations", "path")? {
        db.execute_batch("ALTER TABLE file_annotations ADD COLUMN path TEXT;")?;
    }
    db.execute_batch(
        "CREATE INDEX IF NOT EXISTS file_annotations_path ON file_annotations(path);",
    )?;
    Ok(())
}

/// The person's upgrade of the shared store and of every private folder's
/// store the inventory's files reach: in one transaction per store, add the
/// `path` column, give each record without one the path of the file on
/// disk with its identity and its content, and mark the store done. A
/// failure leaves the store unmarked, so it stays refused to agents and the
/// next command tries again; a private store not reached stays unmarked
/// until the person's index reaches it (AUG-007, MCP-002).
pub(crate) fn upgrade_stores(db: &Connection, root_key: Option<&[u8]>) -> Result<()> {
    let mut privacy = Privacy::default();
    let mut private: HashMap<PathBuf, Connection> = HashMap::new();
    let mut done = std::collections::HashSet::new();
    let main = !upgraded(db)?;
    let tx = db.unchecked_transaction()?;
    if main {
        add_path_column(&tx)?;
    }
    // The files are read one at a time, never held, so the person's scan
    // that runs this keeps its memory flat (IDX-004).
    let mut statement =
        tx.prepare("SELECT root, path, metadata FROM files WHERE ?1 IS NULL OR root=?1")?;
    let mut rows = statement.query([root_key])?;
    while let Some(row) = rows.next()? {
        let (root, path, metadata): (Vec<u8>, String, String) =
            (row.get(0)?, row.get(1)?, row.get(2)?);
        let absolute = key_path(&root).join(&path);
        let store: &Connection = match privacy.file_root(&absolute) {
            Ok(None) if main => &tx,
            Ok(Some(private_root))
                if private_store_exists(&private_root) && !done.contains(&private_root) =>
            {
                if !private.contains_key(&private_root) {
                    let Ok(store) = private_store(&private_root) else {
                        done.insert(private_root);
                        continue;
                    };
                    if upgraded(&store)? {
                        done.insert(private_root);
                        continue;
                    }
                    store.execute_batch("BEGIN")?;
                    add_path_column(&store)?;
                    private.insert(private_root.clone(), store);
                }
                &private[&private_root]
            }
            _ => continue,
        };
        let Ok(metadata) = serde_json::from_str::<Value>(&metadata) else {
            continue;
        };
        let Ok(identity) = identity(&metadata) else {
            continue;
        };
        let Some(revision): Option<String> = store
            .query_row(
                "SELECT revision FROM file_annotations WHERE identity=?1 AND path IS NULL",
                [&identity],
                |row| row.get(0),
            )
            .optional()?
        else {
            continue;
        };
        // The file on disk must still have the identity and the content
        // the record was kept for: identity alone never attaches it.
        let Ok(on_disk) = std::fs::symlink_metadata(&absolute) else {
            continue;
        };
        let live = crate::inventory::platform_metadata(&absolute, &on_disk);
        if live["identity"].as_str() != Some(identity.as_str()) {
            continue;
        }
        let Some(parent) = absolute.parent() else {
            continue;
        };
        let Some(name) = absolute.file_name() else {
            continue;
        };
        let Ok(current) = fs_scope::revision(parent, Path::new(name)) else {
            continue;
        };
        if content_hash(&current) != content_hash(&revision) {
            continue;
        }
        store.execute(
            "UPDATE file_annotations SET path=?1 WHERE identity=?2 AND path IS NULL",
            params![path_text(&absolute), identity],
        )?;
    }
    drop(rows);
    drop(statement);
    for store in private.values() {
        store.execute(
            "INSERT OR IGNORE INTO store_marks(name) VALUES (?1)",
            [PATHS_RECORDED],
        )?;
        store.execute_batch("COMMIT")?;
    }
    if main {
        tx.execute(
            "INSERT OR IGNORE INTO store_marks(name) VALUES (?1)",
            [PATHS_RECORDED],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// A file of the inventory as the person's scan left it.
#[derive(Clone)]
struct Seen {
    relative: String,
    path: String,
    identity: Option<String>,
    bytes: u64,
    created: Value,
}

/// The creation times the files of the root had before a scan, by identity:
/// what tells a renamed file from a new one that reused its identity.
pub(crate) fn creation_times(db: &Connection, root_key: &[u8]) -> Result<HashMap<String, Value>> {
    let mut statement = db.prepare(
        "SELECT json_extract(metadata,'$.platform.identity'), json_extract(metadata,'$.created_ns')
        FROM files WHERE root=?1
          AND json_extract(metadata,'$.platform.identity') IN (SELECT identity FROM file_annotations)",
    )?;
    let rows = statement.query_map([root_key], |row| {
        Ok((
            row.get::<_, Option<String>>(0)?,
            row.get::<_, Option<String>>(1)?,
        ))
    })?;
    let mut times = HashMap::new();
    for row in rows {
        if let (Some(identity), created) = row? {
            times.insert(identity, json!(created));
        }
    }
    Ok(times)
}

/// After the person's scan: each record of the root's files goes with its
/// file. A record whose file has a new path (a rename, a folder renamed,
/// a case-only rename) or a new identity (an editor's save, a re-create, a
/// move a rename cannot make) follows it when exactly one file can be it,
/// by identity and creation time, by path, or by content of at least
/// CONTENT_MATCH_MIN bytes within the root. A record holding the person's
/// fields that more than one file could be waits for the person, and each
/// of those files is guarded by it meanwhile (AUG-007).
pub(crate) fn follow_files(
    db: &Connection,
    root: &Path,
    root_key: &[u8],
    before: &HashMap<String, Value>,
) -> Result<()> {
    let mut privacy = Privacy::default();
    // Each store's records, loaded once; the files are then read one at a
    // time and only those a record could be are kept, so the person's scan
    // keeps its memory flat (IDX-004).
    let mut states: Vec<Following> = Vec::new();
    if let Some(state) = Following::open(None, Store::Main(db), root, before)? {
        states.push(state);
    }
    let mut opened: Vec<Option<PathBuf>> = vec![None];
    let mut statement = db.prepare("SELECT path, metadata FROM files WHERE root=?1")?;
    let mut rows = statement.query([root_key])?;
    while let Some(row) = rows.next()? {
        let (relative, metadata): (String, String) = (row.get(0)?, row.get(1)?);
        let absolute = root.join(&relative);
        let private_root = privacy.file_root(&absolute)?;
        if !opened.contains(&private_root) {
            opened.push(private_root.clone());
            if let Some(folder) = &private_root
                && private_store_exists(folder)
                && let Ok(store) = private_store(folder)
                && let Some(state) =
                    Following::open(private_root.clone(), Store::Private(store), root, before)?
            {
                states.push(state);
            }
        }
        let Some(state) = states.iter_mut().find(|state| state.root == private_root) else {
            continue;
        };
        let Ok(metadata) = serde_json::from_str::<Value>(&metadata) else {
            continue;
        };
        state.offer(Seen {
            path: path_text(&absolute),
            relative,
            identity: metadata["platform"]["identity"].as_str().map(str::to_owned),
            bytes: metadata["bytes"].as_u64().unwrap_or(0),
            created: metadata["created_ns"].clone(),
        });
    }
    drop(rows);
    drop(statement);
    for state in states {
        state.settle(root)?;
    }
    Ok(())
}

/// A record of the person's scan and the files that could be it.
struct Candidate {
    record: Kept,
    stored: String,
    created: Value,
    by_identity: Vec<Seen>,
    at_path: Vec<Seen>,
    same_size: Vec<Seen>,
}

/// One store's records, as the person's scan matches files to them.
struct Following<'a> {
    root: Option<PathBuf>,
    store: Store<'a>,
    candidates: Vec<Candidate>,
    by_identity: HashMap<String, Vec<usize>>,
    by_path: HashMap<String, Vec<usize>>,
    by_size: HashMap<u64, Vec<usize>>,
}

fn path_key(path: &str) -> String {
    if CASE_FOLDS {
        path.to_lowercase()
    } else {
        path.to_owned()
    }
}

impl<'a> Following<'a> {
    /// The store's records inside `root`, or none to follow.
    fn open(
        private_root: Option<PathBuf>,
        store: Store<'a>,
        root: &Path,
        before: &HashMap<String, Value>,
    ) -> Result<Option<Self>> {
        if !upgraded(&store)? {
            return Ok(None);
        }
        let records = store.kept(
            "SELECT identity, revision, data, path FROM file_annotations WHERE path IS NOT NULL",
            [],
        )?;
        let mut following = Self {
            root: private_root,
            store,
            candidates: Vec::new(),
            by_identity: HashMap::new(),
            by_path: HashMap::new(),
            by_size: HashMap::new(),
        };
        for record in records {
            let Some(stored) = record.path.clone().filter(|stored| inside(stored, root)) else {
                continue;
            };
            let created = record.data["observed"]
                .get("created_ns")
                .cloned()
                .or_else(|| before.get(&record.identity).cloned())
                .unwrap_or(Value::Null);
            let index = following.candidates.len();
            following
                .by_identity
                .entry(record.identity.clone())
                .or_default()
                .push(index);
            following
                .by_path
                .entry(path_key(&stored))
                .or_default()
                .push(index);
            if let Some(len) =
                revision_len(&record.revision).filter(|len| *len >= CONTENT_MATCH_MIN)
            {
                following.by_size.entry(len).or_default().push(index);
            }
            following.candidates.push(Candidate {
                record,
                stored,
                created,
                by_identity: Vec::new(),
                at_path: Vec::new(),
                same_size: Vec::new(),
            });
        }
        Ok((!following.candidates.is_empty()).then_some(following))
    }

    /// Keep `file` for each record it could be.
    fn offer(&mut self, file: Seen) {
        if let Some(identity) = &file.identity
            && let Some(indexes) = self.by_identity.get(identity)
        {
            for &index in indexes {
                let candidate = &mut self.candidates[index];
                if candidate.created.is_null()
                    || file.created.is_null()
                    || file.created == candidate.created
                {
                    candidate.by_identity.push(file.clone());
                }
            }
        }
        if let Some(indexes) = self.by_path.get(&path_key(&file.path)) {
            for &index in indexes {
                self.candidates[index].at_path.push(file.clone());
            }
        }
        if let Some(indexes) = self.by_size.get(&file.bytes) {
            for &index in indexes {
                self.candidates[index].same_size.push(file.clone());
            }
        }
    }

    /// Move, keep or hold each record, as its candidates allow.
    fn settle(self, root: &Path) -> Result<()> {
        let store = self.store;
        let tx = store.unchecked_transaction()?;
        for Candidate {
            record,
            stored,
            by_identity,
            at_path,
            same_size,
            ..
        } in self.candidates
        {
            // An earlier record of this pass may have taken this one's place.
            let still: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM file_annotations WHERE identity=?1)",
                [&record.identity],
                |row| row.get(0),
            )?;
            if !still {
                continue;
            }
            let mut candidates: Vec<&Seen> = Vec::new();
            for file in by_identity.iter().chain(&at_path) {
                if !candidates.iter().any(|seen| seen.path == file.path) {
                    candidates.push(file);
                }
            }
            if by_identity.is_empty() {
                let hash = content_hash(&record.revision);
                for file in &same_size {
                    if candidates.iter().any(|seen| seen.path == file.path) {
                        continue;
                    }
                    if fs_scope::revision(root, Path::new(&file.relative))
                        .is_ok_and(|revision| content_hash(&revision) == hash)
                    {
                        candidates.push(file);
                    }
                }
            }
            let target = match candidates.as_slice() {
                [] => continue,
                [file] => *file,
                _ => {
                    if record.persons() {
                        let listed: Vec<(String, String)> = candidates
                            .iter()
                            .filter_map(|file| Some((file.identity.clone()?, file.path.clone())))
                            .collect();
                        Store::Main(&tx).wait(&record.identity, &listed)?;
                    }
                    continue;
                }
            };
            let Some(identity) = target.identity.clone() else {
                continue;
            };
            if identity == record.identity && target.path == stored {
                tx.execute(
                    "DELETE FROM file_annotation_waiting WHERE record=?1",
                    [&record.identity],
                )?;
                continue;
            }
            let theirs: Option<Kept> = if identity == record.identity {
                None
            } else {
                Store::Main(&tx)
                .kept(
                    "SELECT identity, revision, data, path FROM file_annotations WHERE identity=?1",
                    [&identity],
                )?
                .into_iter()
                .next()
            };
            match theirs {
                // Both hold the person's fields: the person says which stays.
                Some(theirs) if theirs.persons() && record.persons() => {
                    Store::Main(&tx).wait(&record.identity, &[(identity, target.path.clone())])?;
                }
                Some(_) if !record.persons() => {
                    tx.execute(
                        "DELETE FROM file_annotations WHERE identity=?1",
                        [&record.identity],
                    )?;
                }
                _ => {
                    Store::Main(&tx).follow(&record.identity, &identity, Path::new(&target.path))?
                }
            }
        }
        tx.commit()?;
        Ok(())
    }
}

pub(crate) fn has_table(db: &Connection, name: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
        [name],
        |row| row.get(0),
    )?)
}

/// Open or create the annotation store inside a private folder's marker.
pub(crate) fn private_store(private_root: &Path) -> Result<Connection> {
    let marker = private_root.join(policy::PRIVATE_DIR);
    let metadata = std::fs::symlink_metadata(&marker).context("inspect private marker")?;
    if !metadata.is_dir() || policy::linked(&metadata) {
        bail!("private marker must be a regular directory");
    }
    let path = marker.join(PRIVATE_STORE);
    // An agent creates nothing inside a private folder (MCP-002).
    if crate::folders::is_read_only() && !path.exists() {
        bail!(
            "a private folder's annotation store is made only from the command line; run `filepnt file annotate` on it there first"
        );
    }
    if let Ok(metadata) = std::fs::symlink_metadata(&path)
        && (!metadata.is_file() || policy::linked(&metadata))
    {
        bail!("private annotation store must be a regular file");
    }
    let new = !path.exists();
    let db = Connection::open(&path).context("open private annotation store")?;
    db.busy_timeout(std::time::Duration::from_secs(10))?;
    // Only the command line adds tables to the person's store (A17), and an
    // agent reaches none the person's upgrade has not reached (AUG-007).
    if crate::folders::is_read_only() {
        if !upgraded(&db)? {
            bail!(crate::folders::RUN_INDEX_FIRST);
        }
    } else {
        db.execute_batch(STORE_SCHEMA)?;
        // A new store has nothing to upgrade.
        if new {
            add_path_column(&db)?;
            db.execute(
                "INSERT OR IGNORE INTO store_marks(name) VALUES (?1)",
                [PATHS_RECORDED],
            )?;
        }
    }
    Ok(db)
}

/// Platform identity recorded at scan time; annotations are keyed by it.
pub(crate) fn identity(metadata: &Value) -> Result<String> {
    metadata["platform"]["identity"]
        .as_str()
        .map(str::to_owned)
        .context("this file has no stable identity on its filesystem, so it cannot be annotated")
}

/// Drop fields written by earlier versions and use booleans for flags.
pub(crate) fn normalize(data: &mut Value) {
    let Some(fields) = data.as_object_mut() else {
        return;
    };
    fields.remove("standardized_tags");
    fields.remove("standardized_tags_private");
    if fields.get("summary").and_then(Value::as_str) == Some("") {
        fields.remove("summary");
    }
    match fields.get("sexual_content").and_then(Value::as_str) {
        Some("present") => {
            fields.insert("sexual_content".into(), json!(true));
        }
        Some("absent") => {
            fields.insert("sexual_content".into(), json!(false));
        }
        Some(_) => {
            fields.remove("sexual_content");
        }
        None => {}
    }
}

/// The annotated fields, each with who wrote it.
pub(crate) const FIELDS: [&str; 4] = ["summary", "tags", "sexual_content", "private_info"];

/// Most earlier revisions of the person's own text an annotation keeps.
const HISTORY: usize = 8;

/// Whether an actor is the person: at a terminal, or `cli` as records from
/// before the terminal/script split name them. A script (`cli:script`) and an
/// agent (`mcp:*`) are guarded alike.
pub(crate) fn is_person(actor: &str) -> bool {
    // The viewer runs only at the person's terminal (IFACE-002).
    matches!(actor, "cli:terminal" | "cli" | "tui")
}

fn written_by_person(author: &Value) -> bool {
    // No recorded actor: written before authors were kept. Fail closed.
    let Some(actor) = author["actor"].as_str() else {
        return true;
    };
    is_person(actor)
        && author["profile"]
            .as_str()
            .is_none_or(|profile| profile == crate::models::CALLER)
}

/// Whether the person wrote this field by hand. A field with no recorded
/// author is the person's until the person replaces it.
pub(crate) fn by_person(data: &Value, field: &str) -> bool {
    if data.get(field).is_none_or(Value::is_null) {
        return false;
    }
    match data.get("authors").and_then(|authors| authors.get(field)) {
        Some(author) => written_by_person(author),
        None => true,
    }
}

/// Note who wrote each field just written. Fields written before authors
/// were kept get no author, so they stay the person's (fail closed).
pub(crate) fn record_authors(
    fields: &mut serde_json::Map<String, Value>,
    written: &[&str],
    author: &Value,
) {
    let mut authors = fields
        .remove("authors")
        .and_then(|authors| authors.as_object().cloned())
        .unwrap_or_default();
    for field in written {
        authors.insert((*field).into(), author.clone());
    }
    fields.insert("authors".into(), Value::Object(authors));
}

/// Keep the person's text for these fields as the newest history entry, so
/// whatever replaces it does not erase it.
pub(crate) fn keep_history(data: &mut Value, fields: &[&str]) {
    let kept: serde_json::Map<String, Value> = fields
        .iter()
        .filter(|field| by_person(data, field))
        .map(|field| ((*field).to_owned(), data[*field].clone()))
        .collect();
    if kept.is_empty() {
        return;
    }
    let mut entry = Value::Object(kept);
    entry["recorded_for"] = data["observed"].clone();
    let mut history: Vec<Value> = data["history"].as_array().cloned().unwrap_or_default();
    history.insert(0, entry);
    history.truncate(HISTORY);
    data["history"] = json!(history);
}

/// A record for a file's next revision: the fields the person wrote carry
/// forward as theirs, with their authors, so no agent or model run replaces
/// them until the person changes or clears them (AUG-007). Earlier history
/// stays; everything else starts again.
pub(crate) fn carry_forward(earlier: &Value) -> Value {
    let mut record = serde_json::Map::new();
    let mut authors = serde_json::Map::new();
    for field in FIELDS.iter().filter(|field| by_person(earlier, field)) {
        record.insert((*field).to_owned(), earlier[*field].clone());
        if let Some(author) = earlier
            .get("authors")
            .and_then(|authors| authors.get(*field))
        {
            authors.insert((*field).to_owned(), author.clone());
        }
    }
    if !authors.is_empty() {
        record.insert("authors".into(), Value::Object(authors));
    }
    if let Some(history) = earlier.get("history").filter(|history| !history.is_null()) {
        record.insert("history".into(), history.clone());
    }
    Value::Object(record)
}

/// Whether an annotation still describes the file as last scanned.
pub(crate) fn is_current(data: &Value, metadata: &Value) -> bool {
    // The creation time, kept since AUG-007, only tells files apart.
    data.get("observed").is_some_and(|observed| {
        observed.get("bytes") == Some(&metadata["bytes"])
            && observed.get("modified_ns") == Some(&metadata["modified_ns"])
    })
}

/// The annotation as shown to callers: without bookkeeping, with standardized
/// labels resolved from the vocabulary.
pub(crate) fn public_view(data: &Value, vocabulary: &Vocabulary) -> Value {
    // A hand-written tag takes only a label the person's run assigned, as the
    // tag is now, whenever its mapping was made (convention 13.8).
    let hand_written = by_person(data, "tags");
    let mut view = data.clone();
    if let Some(fields) = view.as_object_mut() {
        fields.remove("observed");
        if let Some(tags) = fields.get("tags").and_then(Value::as_array) {
            let labels: BTreeSet<&String> = tags
                .iter()
                .filter_map(Value::as_str)
                .filter(|tag| !hand_written || vocabulary.person.contains(*tag))
                .filter_map(|tag| vocabulary.get(tag))
                .collect();
            if !labels.is_empty() {
                fields.insert("standardized_tags".into(), json!(labels));
            }
        }
    }
    view
}

impl Inventory {
    /// The store that holds annotations for a root-relative path.
    pub(crate) fn store_for(&self, privacy: &mut Privacy, path: &Path) -> Result<Store<'_>> {
        Ok(match privacy.file_root(&self.root.join(path))? {
            Some(private_root) => Store::Private(private_store(&private_root)?),
            None => Store::Main(&self.db),
        })
    }
}

/// Whether an inventory still holds what an earlier version wrote: the
/// per-inventory annotation table, the old job table, old move revisions or
/// events without their message column.
pub(crate) fn needs_upgrade(db: &Connection) -> Result<bool> {
    let table = |name: &str| -> Result<bool> {
        Ok(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
            [name],
            |row| row.get(0),
        )?)
    };
    if table("annotations")? || table("job_files")? {
        return Ok(true);
    }
    // A table this version adds that the inventory lacks is an upgrade too.
    for line in include_str!("schema.sql")
        .lines()
        .chain(STORE_SCHEMA.lines())
    {
        if let Some(rest) = line.trim().strip_prefix("CREATE TABLE IF NOT EXISTS ")
            && let Some(name) = rest.split([' ', '(']).next()
            && !table(name)?
        {
            return Ok(true);
        }
    }
    if !upgraded(db)? {
        return Ok(true);
    }
    if table("events")?
        && !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('events') WHERE name='message')",
            [],
            |row| row.get::<_, bool>(0),
        )?
    {
        return Ok(true);
    }
    Ok(table("moves")?
        && db.query_row(
            "SELECT EXISTS(SELECT 1 FROM moves WHERE revision LIKE '%SystemTime {%')",
            [],
            |row| row.get::<_, bool>(0),
        )?)
}

/// Move annotations from the per-inventory table used by earlier versions
/// into identity-keyed stores, and upgrade stored revisions.
pub(crate) fn migrate(db: &Connection) -> Result<()> {
    let legacy: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='annotations')",
        [],
        |row| row.get(0),
    )?;
    let tx = db.unchecked_transaction()?;
    if legacy {
        let mut privacy = Privacy::default();
        let mut statement = tx.prepare(
            "SELECT a.revision, a.data, f.root, f.path, f.metadata
            FROM annotations a JOIN files f ON f.id=a.file ORDER BY a.recorded",
        )?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let metadata: Value = serde_json::from_str(&row.get::<_, String>(4)?)?;
            let Ok(identity) = identity(&metadata) else {
                continue;
            };
            let revision: String = row.get(0)?;
            let revision = fs_scope::upgrade_revision(&revision).unwrap_or(revision);
            let mut data: Value = serde_json::from_str(&row.get::<_, String>(1)?)?;
            normalize(&mut data);
            let absolute = key_path(&row.get::<_, Vec<u8>>(2)?).join(row.get::<_, String>(3)?);
            let store = match privacy.file_root(&absolute) {
                Ok(Some(private_root)) => match private_store(&private_root) {
                    Ok(db) => Store::Private(db),
                    Err(_) => continue,
                },
                Ok(None) => Store::Main(&tx),
                Err(_) => continue,
            };
            store.put_at(&identity, &absolute, &revision, &data, None)?;
        }
        drop(rows);
        drop(statement);
        tx.execute_batch("DROP TABLE annotations;")?;
    }
    let mut statement =
        tx.prepare("SELECT id, revision FROM moves WHERE revision LIKE '%SystemTime {%'")?;
    let moves = statement
        .query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(statement);
    for (id, revision) in moves {
        if let Some(upgraded) = fs_scope::upgrade_revision(&revision)
            && let Some((quick, _)) = upgraded.rsplit_once(':')
        {
            tx.execute(
                "UPDATE moves SET revision=?1 WHERE id=?2",
                params![quick, id],
            )?;
        }
    }
    tx.execute_batch("DROP TABLE IF EXISTS job_files;")?;
    tx.commit()?;
    Ok(())
}

/// Unmark a folder marked with `--private`. Its stored annotations and
/// labels move into the shared inventory database, then the marker folder
/// is removed. Confirmation at the keyboard is required.
pub(crate) fn make_public(inventory: &Inventory) -> Result<Value> {
    let root = inventory.root();
    if !policy::has_marker(root)? {
        match policy::private_root(root)? {
            Some(parent) => bail!(
                "this folder inherits privacy from {}; unmark that folder instead",
                parent.display()
            ),
            None => bail!("this folder is not marked private"),
        }
    }
    let marker = root.join(policy::PRIVATE_DIR);
    let allowed = [
        PRIVATE_STORE.to_owned(),
        format!("{PRIVATE_STORE}-wal"),
        format!("{PRIVATE_STORE}-shm"),
        format!("{PRIVATE_STORE}-journal"),
    ];
    let unknown: Vec<String> = std::fs::read_dir(&marker)?
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| !allowed.contains(name))
        .collect();
    if !unknown.is_empty() {
        bail!(
            "{} contains other files ({}); move them out before unmarking",
            marker.display(),
            unknown.join(", ")
        );
    }
    let name = root
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| root.display().to_string());
    policy::confirm(
        &format!(
            "Make {} public? Its documents and stored annotations become visible to Filepnt callers.",
            root.display()
        ),
        &name,
    )?;
    let mut moved = 0;
    if marker.join(PRIVATE_STORE).exists() {
        let store = private_store(root)?;
        let tx = inventory.db.unchecked_transaction()?;
        {
            let mut rows =
                store.prepare("SELECT identity, revision, data, path FROM file_annotations")?;
            let rows = rows.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            })?;
            for row in rows {
                let (identity, revision, data, path) = row?;
                moved += tx.execute(
                    "INSERT INTO file_annotations(identity,revision,data,path) VALUES (?1,?2,?3,?4)
                    ON CONFLICT(identity) DO UPDATE SET revision=excluded.revision,
                        data=excluded.data, path=excluded.path",
                    params![identity, revision, data, path],
                )?;
            }
            let mut labels = store.prepare("SELECT tag, label FROM tag_vocabulary")?;
            let labels = labels.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            for label in labels {
                let (tag, label) = label?;
                tx.execute(
                    "INSERT OR IGNORE INTO tag_vocabulary(tag,label) VALUES (?1,?2)",
                    params![tag, label],
                )?;
            }
        }
        tx.commit()?;
        drop(store);
    }
    for name in &allowed {
        match std::fs::remove_file(marker.join(name)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
    }
    std::fs::remove_dir(&marker).context("remove private marker")?;
    inventory.db.execute(
        "INSERT INTO events(root,actor,kind,after) VALUES (?1,'cli','marked_public',?2)",
        params![
            inventory.root_key,
            json!({"annotations_moved":moved}).to_string()
        ],
    )?;
    Ok(json!({"status":"public","annotations_moved":moved}))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The person at a terminal, in the CLI or the viewer, is the person;
    /// scripts and agents are not.
    #[test]
    fn the_person_is_the_terminal_and_the_viewer() {
        for actor in ["cli:terminal", "cli", "tui"] {
            assert!(is_person(actor), "{actor}");
        }
        for actor in ["cli:script", "mcp:agent", "mcp", "tui:script", ""] {
            assert!(!is_person(actor), "{actor}");
        }
    }

    /// The one lookup: the file's own record is the one under its identity
    /// at its path; every other that could be its is listed, never taken
    /// (AUG-007).
    /// A record whose file was created at another time than the file now at
    /// its path, as when a freed inode is reused, is not that file's own
    /// (AUG-007). Without a recorded time it cannot tell, and is not reused.
    #[test]
    fn a_later_file_reusing_an_identity_is_told_apart_by_its_creation_time() {
        let dir = std::env::temp_dir().join(format!("filepnt-reuse-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("note.txt");
        std::fs::write(&file, "now").unwrap();
        let created = std::fs::metadata(&file)
            .ok()
            .and_then(|metadata| crate::inventory::timestamp(metadata.created()));
        let kept = |observed: Value| Kept {
            identity: "1:2".into(),
            revision: String::new(),
            data: json!({"observed":observed}),
            path: Some(path_text(&file)),
        };
        if let Some(created) = created {
            assert!(!kept(json!({"created_ns":created})).reused_at(&file));
            assert!(kept(json!({"created_ns":"1"})).reused_at(&file));
        }
        assert!(!kept(json!({})).reused_at(&file));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_files_own_record_is_its_identity_at_its_path_and_the_rest_only_could_be() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(STORE_SCHEMA).unwrap();
        add_path_column(&db).unwrap();
        let store = Store::Main(&db);
        let hash = |c: char| c.to_string().repeat(64);
        let root = std::env::temp_dir().join("filepnt-lookup-root");
        let first = root.join("first.txt");
        let other = root.join("other.txt");
        let data = json!({"summary":"Mine.","authors":{"summary":{"actor":"cli:terminal"}}});
        store
            .put_at(
                "7:42",
                &first,
                &format!("7:42:100:1.0:{}", hash('a')),
                &data,
                None,
            )
            .unwrap();
        let identities = |found: &Found| -> (Option<String>, Vec<String>) {
            (
                found.own.as_ref().map(|kept| kept.identity.clone()),
                found
                    .others
                    .iter()
                    .map(|kept| kept.identity.clone())
                    .collect(),
            )
        };
        // The same identity at the same path is the file, edited.
        let found = store
            .lookup("7:42", &first, Some(&hash('b')), &root)
            .unwrap();
        assert_eq!(identities(&found), (Some("7:42".into()), vec![]));
        // The same identity elsewhere only could be it: a rename, or a reuse.
        let found = store
            .lookup("7:42", &other, Some(&hash('b')), &root)
            .unwrap();
        assert_eq!(identities(&found), (None, vec!["7:42".into()]));
        assert_eq!(found.held("x", &FIELDS), ["summary"]);
        // Another identity at the record's path only could be it too.
        let found = store
            .lookup("8:1", &first, Some(&hash('b')), &root)
            .unwrap();
        assert_eq!(identities(&found), (None, vec!["7:42".into()]));
        // Its content elsewhere, its file gone, within the root.
        let found = store
            .lookup("9:9", &other, Some(&hash('a')), &root)
            .unwrap();
        assert_eq!(identities(&found), (None, vec!["7:42".into()]));
        // Not across roots, and not unrelated content.
        let elsewhere = std::env::temp_dir().join("filepnt-lookup-elsewhere");
        let found = store
            .lookup(
                "9:9",
                &elsewhere.join("x.txt"),
                Some(&hash('a')),
                &elsewhere,
            )
            .unwrap();
        assert_eq!(identities(&found), (None, vec![]));
        let found = store
            .lookup("9:9", &other, Some(&hash('c')), &root)
            .unwrap();
        assert_eq!(identities(&found), (None, vec![]));
        // Nor small content: empty and tiny files share theirs too often.
        let small = root.join("small.txt");
        store
            .put_at(
                "5:5",
                &small,
                &format!("5:5:0:1.0:{}", hash('e')),
                &data,
                None,
            )
            .unwrap();
        let found = store
            .lookup("9:9", &other, Some(&hash('e')), &root)
            .unwrap();
        assert_eq!(identities(&found), (None, vec![]));
        // A record the upgrade found no file for is never a file's own.
        db.execute(
            "UPDATE file_annotations SET path=NULL WHERE identity='7:42'",
            [],
        )
        .unwrap();
        let found = store
            .lookup("7:42", &first, Some(&hash('a')), &root)
            .unwrap();
        assert_eq!(identities(&found), (None, vec!["7:42".into()]));
        // A store from before the column: content must agree.
        let old = Connection::open_in_memory().unwrap();
        old.execute_batch(STORE_SCHEMA).unwrap();
        let old = Store::Main(&old);
        old.put("7:42", &format!("7:42:100:1.0:{}", hash('a')), &data)
            .unwrap();
        assert!(
            old.lookup("7:42", &other, Some(&hash('b')), &root)
                .unwrap()
                .own
                .is_none()
        );
        assert!(
            old.lookup("7:42", &other, Some(&hash('a')), &root)
                .unwrap()
                .own
                .is_some()
        );
        // Same paths compare as the filesystem does.
        assert!(inside(&path_text(&first), &root));
        assert!(!inside(&path_text(&root), &root));
        assert!(!inside(&path_text(&elsewhere.join("x")), &root));
    }

    /// A store from before the person's marks: its labels are no one's, so a
    /// hand-written tag shows none, and mapping into it still works.
    #[test]
    fn a_store_without_the_person_table_gives_hand_written_tags_no_label() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(STORE_SCHEMA).unwrap();
        db.execute_batch("DROP TABLE tag_vocabulary_person")
            .unwrap();
        db.execute(
            "INSERT INTO tag_vocabulary(tag,label) VALUES ('beach','Shore')",
            [],
        )
        .unwrap();
        let vocabulary = Store::Main(&db).vocabulary().unwrap();
        assert!(vocabulary.person.is_empty());
        let by_hand = json!({"tags":["beach"],"authors":{"tags":{"actor":"cli:terminal"}}});
        assert!(public_view(&by_hand, &vocabulary)["standardized_tags"].is_null());
        let by_agent =
            json!({"tags":["beach"],"authors":{"tags":{"actor":"mcp:x","profile":"caller"}}});
        assert_eq!(
            public_view(&by_agent, &vocabulary)["standardized_tags"],
            json!(["Shore"])
        );
    }
}
