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

impl Store<'_> {
    pub(crate) fn is_private(&self) -> bool {
        matches!(self, Self::Private(_))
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
    matches!(actor, "cli:terminal" | "cli")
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
            store.put(&identity, &revision, &data)?;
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
                store.prepare("SELECT identity, revision, data FROM file_annotations")?;
            let rows = rows.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?;
            for row in rows {
                let (identity, revision, data) = row?;
                moved += tx.execute(
                    "INSERT INTO file_annotations(identity,revision,data) VALUES (?1,?2,?3)
                    ON CONFLICT(identity) DO UPDATE SET revision=excluded.revision, data=excluded.data",
                    params![identity, revision, data],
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
