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
CREATE TABLE IF NOT EXISTS tag_vocabulary (
    tag TEXT PRIMARY KEY,
    label TEXT NOT NULL
);
-- Tags whose label the person's own run assigned (convention 13.8).
CREATE TABLE IF NOT EXISTS tag_vocabulary_person (
    tag TEXT PRIMARY KEY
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

const PRIVATE_STORE: &str = "annotations.sqlite3";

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

/// A stored record: identity, revision, data and path.
type Row = (String, String, String, Option<String>);

impl Store<'_> {
    pub(crate) fn is_private(&self) -> bool {
        matches!(self, Self::Private(_))
    }

    /// The record for the file at `path` (an absolute path) whose current
    /// revision is `revision`, and the identity it is stored under. A record
    /// under the file's identity counts only when its path or its content
    /// agrees, so a reused identity never brings an unrelated file's fields.
    /// A file with a new identity takes the record kept for its path (an
    /// editor's save, a delete and re-create), or a record of the same
    /// content whose file is gone (a move a rename cannot make) (AUG-007).
    pub(crate) fn find(
        &self,
        identity: &str,
        path: &Path,
        revision: &str,
    ) -> Result<Option<(String, String, Value)>> {
        let hash = content_hash(revision);
        if !has_column(self, "file_annotations", "path")? {
            // A store from before paths were kept: its content must agree.
            return Ok(self
                .get(identity)?
                .filter(|(stored, _)| !hash.is_empty() && content_hash(stored) == hash)
                .map(|(stored, data)| (identity.to_owned(), stored, data)));
        }
        let path = path_text(path);
        let row = |sql: &str, value: &str| -> Result<Vec<Row>> {
            let mut statement = self.prepare(sql)?;
            let rows = statement.query_map([value], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        };
        let decode = |(identity, revision, data, _): Row| {
            Ok::<_, anyhow::Error>(Some((identity, revision, serde_json::from_str(&data)?)))
        };
        let columns = "SELECT identity, revision, data, path FROM file_annotations";
        if let Some(found) = row(&format!("{columns} WHERE identity=?1"), identity)?
            .into_iter()
            .next()
        {
            // A record the upgrade found no file for (no path) agrees only
            // by its content: identity alone never brings fields.
            if found.3.as_deref() == Some(path.as_str())
                || (!hash.is_empty() && content_hash(&found.1) == hash)
            {
                return decode(found);
            }
        }
        if let Some(found) = row(
            &format!("{columns} WHERE path=?1 ORDER BY recorded DESC, rowid DESC"),
            &path,
        )?
        .into_iter()
        .next()
        {
            return decode(found);
        }
        if !hash.is_empty() {
            for found in row(
                &format!("{columns} WHERE substr(revision, -64)=?1 ORDER BY recorded DESC"),
                hash,
            )? {
                if found
                    .3
                    .as_deref()
                    .is_some_and(|old| !Path::new(old).exists())
                {
                    return decode(found);
                }
            }
        }
        Ok(None)
    }

    /// Store `data` for the file at `path` under `identity`; a record found
    /// under another identity (`earlier`) moves to it.
    pub(crate) fn put_at(
        &self,
        identity: &str,
        path: &Path,
        revision: &str,
        data: &Value,
        earlier: Option<&str>,
    ) -> Result<()> {
        if !has_column(self, "file_annotations", "path")? {
            return self.put(identity, revision, data);
        }
        if let Some(earlier) = earlier.filter(|earlier| *earlier != identity) {
            self.execute("DELETE FROM file_annotations WHERE identity=?1", [earlier])?;
        }
        // One record per path: an older one there is the same file's.
        self.execute(
            "DELETE FROM file_annotations WHERE path=?1 AND identity<>?2",
            params![path_text(path), identity],
        )?;
        self.execute(
            "INSERT INTO file_annotations(identity, revision, data, path) VALUES (?1, ?2, ?3, ?4)
            ON CONFLICT(identity) DO UPDATE SET revision=excluded.revision,
                data=excluded.data, path=excluded.path, recorded=CURRENT_TIMESTAMP",
            params![identity, revision, data.to_string(), path_text(path)],
        )?;
        Ok(())
    }

    pub(crate) fn get(&self, identity: &str) -> Result<Option<(String, Value)>> {
        self.query_row(
            "SELECT revision, data FROM file_annotations WHERE identity=?1",
            [identity],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?
        .map(|(revision, data)| Ok((revision, serde_json::from_str(&data)?)))
        .transpose()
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

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

pub(crate) fn has_column(db: &Connection, table: &str, column: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
        params![table, column],
        |row| row.get(0),
    )?)
}

/// Give an annotation store the `path` column records keep (AUG-007), and
/// say whether it was added now.
pub(crate) fn add_path_column(db: &Connection) -> Result<bool> {
    let added = !has_column(db, "file_annotations", "path")?;
    if added {
        db.execute_batch("ALTER TABLE file_annotations ADD COLUMN path TEXT;")?;
    }
    db.execute_batch(
        "CREATE INDEX IF NOT EXISTS file_annotations_path ON file_annotations(path);",
    )?;
    Ok(added)
}

/// The person's upgrade: give every record kept from before paths were
/// kept the path of the file it still belongs to, in the shared store and
/// in private folders' stores. A file counts only when it is on disk with
/// the identity the record is stored under. A record left without a path
/// has no file; it agrees with a file by content alone (AUG-007).
pub(crate) fn record_paths(db: &Connection, added: bool) -> Result<()> {
    // Once, with the column: a record left without a path stays so.
    if !added {
        return Ok(());
    }
    let tx = db.unchecked_transaction()?;
    let mut privacy = Privacy::default();
    let mut private: HashMap<PathBuf, Connection> = HashMap::new();
    let mut statement = tx.prepare("SELECT root, path, metadata FROM files")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let Ok(metadata) = serde_json::from_str::<Value>(&row.get::<_, String>(2)?) else {
            continue;
        };
        let Ok(identity) = identity(&metadata) else {
            continue;
        };
        let absolute = key_path(&row.get::<_, Vec<u8>>(0)?).join(row.get::<_, String>(1)?);
        let Ok(on_disk) = std::fs::symlink_metadata(&absolute) else {
            continue;
        };
        let live = crate::inventory::platform_metadata(&absolute, &on_disk);
        if live["identity"].as_str() != Some(identity.as_str()) {
            continue;
        }
        let record = "UPDATE file_annotations SET path=?1 WHERE identity=?2 AND path IS NULL";
        let values = params![path_text(&absolute), identity];
        match privacy.file_root(&absolute) {
            Ok(None) => {
                tx.execute(record, values)?;
            }
            Ok(Some(private_root)) => {
                if !private_store_exists(&private_root) {
                    continue;
                }
                if !private.contains_key(&private_root) {
                    let Ok(store) = private_store(&private_root) else {
                        continue;
                    };
                    store.execute_batch("BEGIN")?;
                    private.insert(private_root.clone(), store);
                }
                private[&private_root].execute(record, values)?;
            }
            Err(_) => {}
        }
    }
    drop(rows);
    drop(statement);
    for store in private.values() {
        store.execute_batch("COMMIT")?;
    }
    tx.commit()?;
    Ok(())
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
    let db = Connection::open(&path).context("open private annotation store")?;
    db.busy_timeout(std::time::Duration::from_secs(10))?;
    // Only the command line adds tables to the person's store (A17).
    if !crate::folders::is_read_only() {
        db.execute_batch(STORE_SCHEMA)?;
        add_path_column(&db)?;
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
    data.get("observed")
        == Some(&json!({"bytes":metadata["bytes"],"modified_ns":metadata["modified_ns"]}))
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
    if table("file_annotations")? && !has_column(db, "file_annotations", "path")? {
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

    /// A reused identity does not bring an unrelated file's fields: a record
    /// under the identity counts only when its path or content agrees.
    #[test]
    fn a_reused_identity_needs_its_path_or_content_to_agree() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(STORE_SCHEMA).unwrap();
        add_path_column(&db).unwrap();
        let store = Store::Main(&db);
        let hash = |c: char| c.to_string().repeat(64);
        let first = std::env::temp_dir().join("filepnt-reuse-first.txt");
        let other = std::env::temp_dir().join("filepnt-reuse-other.txt");
        let data = json!({"summary":"Mine.","authors":{"summary":{"actor":"cli:terminal"}}});
        store
            .put_at(
                "7:42",
                &first,
                &format!("7:42:5:1.0:{}", hash('a')),
                &data,
                None,
            )
            .unwrap();
        // Another file, at another path with other content, now has 7:42.
        let unrelated = format!("7:42:9:2.0:{}", hash('b'));
        assert!(store.find("7:42", &other, &unrelated).unwrap().is_none());
        // The same identity at the same path is the same file, edited.
        assert!(store.find("7:42", &first, &unrelated).unwrap().is_some());
        // Or the same content under the identity at another path.
        let same = format!("7:42:5:3.0:{}", hash('a'));
        assert!(store.find("7:42", &other, &same).unwrap().is_some());
        // A new identity at the record's path takes the record.
        let found = store.find("8:1", &first, &unrelated).unwrap().unwrap();
        assert_eq!(found.0, "7:42");
        // A record the upgrade found no file for has no path: only its
        // content agrees, never its identity alone.
        db.execute("UPDATE file_annotations SET path=NULL", [])
            .unwrap();
        assert!(store.find("7:42", &first, &unrelated).unwrap().is_none());
        assert!(store.find("7:42", &other, &same).unwrap().is_some());
        // So for a store from before the column.
        let old = Connection::open_in_memory().unwrap();
        old.execute_batch(STORE_SCHEMA).unwrap();
        let old = Store::Main(&old);
        old.put("7:42", &format!("7:42:5:1.0:{}", hash('a')), &data)
            .unwrap();
        assert!(old.find("7:42", &other, &unrelated).unwrap().is_none());
        assert!(old.find("7:42", &other, &same).unwrap().is_some());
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
