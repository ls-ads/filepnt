PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS files (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    root BLOB NOT NULL,
    native_path BLOB NOT NULL,
    path TEXT NOT NULL,
    metadata TEXT NOT NULL,
    UNIQUE (root, native_path)
);
CREATE INDEX IF NOT EXISTS files_root_id ON files (root, id);
CREATE INDEX IF NOT EXISTS files_identity ON files (root,json_extract(metadata,'$.platform.identity'));

CREATE TABLE IF NOT EXISTS events (
    id INTEGER PRIMARY KEY,
    root BLOB NOT NULL,
    run INTEGER REFERENCES events (id),
    actor TEXT NOT NULL,
    kind TEXT NOT NULL,
    path TEXT,
    native_path BLOB,
    happened TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    before TEXT,
    after TEXT
);
CREATE INDEX IF NOT EXISTS events_root_id ON events (root, id);
CREATE INDEX IF NOT EXISTS events_scan_run ON events (run,kind);

CREATE TABLE IF NOT EXISTS plans (
    id INTEGER PRIMARY KEY,
    root BLOB NOT NULL,
    scan INTEGER NOT NULL,
    scheme TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'preview'
);
CREATE TABLE IF NOT EXISTS moves (
    id INTEGER PRIMARY KEY,
    plan INTEGER NOT NULL REFERENCES plans(id),
    file INTEGER NOT NULL,
    source TEXT NOT NULL,
    target TEXT NOT NULL,
    revision TEXT NOT NULL,
    status TEXT NOT NULL,
    detail TEXT
);
CREATE INDEX IF NOT EXISTS moves_plan_status ON moves(plan, status);
CREATE TABLE IF NOT EXISTS extract_cache (
    revision TEXT NOT NULL,
    extractor TEXT NOT NULL,
    text TEXT NOT NULL,
    used INTEGER NOT NULL,
    PRIMARY KEY (revision, extractor)
);
CREATE TABLE IF NOT EXISTS detected_sensitive (
    root BLOB NOT NULL,
    native_path BLOB NOT NULL,
    PRIMARY KEY (root, native_path)
) WITHOUT ROWID;
-- Files a scan has read for secrets, by the state it read (SAFE-008).
CREATE TABLE IF NOT EXISTS content_checked (
    root BLOB NOT NULL,
    native_path BLOB NOT NULL,
    stamp TEXT NOT NULL,
    PRIMARY KEY (root, native_path)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS jobs (
    id TEXT PRIMARY KEY,
    root BLOB NOT NULL,
    cadence INTEGER NOT NULL,
    status TEXT NOT NULL,
    last_run INTEGER,
    last_finished INTEGER
);

CREATE TABLE IF NOT EXISTS media_queue (
    root BLOB PRIMARY KEY,
    progress TEXT NOT NULL
);
-- Derived dashboard totals only. No per-file evidence or membership data.
CREATE TABLE IF NOT EXISTS media_preview (
    root BLOB PRIMARY KEY,
    scan INTEGER NOT NULL,
    tools TEXT NOT NULL,
    processed INTEGER NOT NULL,
    elapsed_ms INTEGER NOT NULL,
    through_id INTEGER NOT NULL,
    summary TEXT NOT NULL
);
CREATE TEMP TABLE pending (
    native_path BLOB PRIMARY KEY,
    path TEXT NOT NULL,
    metadata TEXT NOT NULL
) WITHOUT ROWID;
CREATE TEMP TABLE observed_moves (
    file INTEGER PRIMARY KEY,
    native_path BLOB NOT NULL UNIQUE,
    path TEXT NOT NULL
);
