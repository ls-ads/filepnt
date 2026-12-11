PRAGMA journal_mode = WAL;

CREATE TABLE IF NOT EXISTS files (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    root BLOB NOT NULL,
    native_path BLOB NOT NULL,
    path TEXT NOT NULL,
    metadata TEXT NOT NULL,
    UNIQUE (root, native_path)
);
CREATE INDEX IF NOT EXISTS files_root_id ON files (root, id);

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

CREATE TEMP TABLE pending (
    native_path BLOB PRIMARY KEY,
    path TEXT NOT NULL,
    metadata TEXT NOT NULL
) WITHOUT ROWID;
