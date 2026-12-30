-- Tasks from an Obsidian vault. Only the Windows app reads and writes the vault; these rows are
-- what it tells the server, and what a person asked for. See docs/vault.md.

-- Synced. One row per PC's vault: what the screens have to say about it.
CREATE TABLE vaults (
    id TEXT PRIMARY KEY,
    writing INTEGER NOT NULL DEFAULT 0,
    unread TEXT NOT NULL DEFAULT '[]'
);

-- Synced. note, heading, text, ord, equal and state come from the PC; due_date, priority, tags and
-- starred are kept here only, never in the note.
CREATE TABLE vault_tasks (
    id TEXT PRIMARY KEY,
    vault TEXT NOT NULL DEFAULT '',
    note TEXT NOT NULL DEFAULT '',
    heading TEXT NOT NULL DEFAULT '',
    text TEXT NOT NULL DEFAULT '',
    ord INTEGER NOT NULL DEFAULT 0,
    equal INTEGER NOT NULL DEFAULT 1,
    state TEXT NOT NULL DEFAULT '',
    done_at INTEGER,
    due_date TEXT,
    priority INTEGER NOT NULL DEFAULT 0,
    tags TEXT NOT NULL DEFAULT '[]',
    starred INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX vault_tasks_shown ON vault_tasks (state);

-- Synced. A tick or a note that was asked for, and what the PC did about it.
CREATE TABLE vault_requests (
    id TEXT PRIMARY KEY,
    ask TEXT NOT NULL DEFAULT '',
    result TEXT NOT NULL DEFAULT '',
    dismissed_at INTEGER
);

-- Local, never synced: what this PC has written or was about to write, so that a request is never
-- carried out twice, not after a crash and not after a restored server.
CREATE TABLE vault_journal (
    request TEXT PRIMARY KEY,
    before TEXT NOT NULL,
    after TEXT NOT NULL,
    result TEXT NOT NULL DEFAULT ''
);
