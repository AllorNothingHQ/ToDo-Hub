CREATE TABLE settings (
    name TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE users (
    id TEXT PRIMARY KEY,
    username TEXT NOT NULL UNIQUE COLLATE NOCASE,
    password_hash TEXT NOT NULL DEFAULT '',
    role TEXT NOT NULL DEFAULT 'admin',
    active INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL
);

CREATE TABLE sessions (
    token_hash TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    expires_at INTEGER NOT NULL
);

-- Synced tables. Rows are never removed: deleted_at marks them. No foreign keys, because a
-- synced change can arrive before the row it points to. Times are milliseconds since 1970.
CREATE TABLE lists (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL DEFAULT '',
    created_at INTEGER,
    deleted_at INTEGER
);

CREATE TABLE tasks (
    id TEXT PRIMARY KEY,
    list_id TEXT,
    title TEXT NOT NULL DEFAULT '',
    notes TEXT NOT NULL DEFAULT '',
    priority INTEGER NOT NULL DEFAULT 0,
    due_date TEXT,
    due_time TEXT,
    repeat TEXT,
    tags TEXT NOT NULL DEFAULT '[]',
    done_at INTEGER,
    spawned_from TEXT,
    created_at INTEGER,
    deleted_at INTEGER
);
CREATE INDEX tasks_open ON tasks (done_at) WHERE deleted_at IS NULL;
CREATE INDEX tasks_spawned ON tasks (spawned_from);

-- One line per changed field: the field's time stamp, and its history.
CREATE TABLE changes (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    entity TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    field TEXT NOT NULL,
    value TEXT NOT NULL,
    at INTEGER NOT NULL,
    device TEXT NOT NULL
);
CREATE INDEX changes_field ON changes (entity_id, field, seq);
CREATE INDEX changes_at ON changes (at);
