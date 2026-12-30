-- Sync. A next task taken back by unticking is not a deleted one.
ALTER TABLE tasks ADD COLUMN withdrawn_at INTEGER;

-- derived: the program made the value, so any change by a person wins over it.
-- sent: the server has this record (only used on a PC).
ALTER TABLE changes ADD COLUMN derived INTEGER NOT NULL DEFAULT 0;
ALTER TABLE changes ADD COLUMN sent INTEGER NOT NULL DEFAULT 0;

-- The first values of a next task were derived.
UPDATE changes SET derived = 1
WHERE entity = 'tasks'
  AND entity_id IN (SELECT id FROM tasks WHERE spawned_from IS NOT NULL)
  AND at = (SELECT MIN(at) FROM changes AS first WHERE first.entity_id = changes.entity_id);

-- A record that arrives twice is stored once.
DROP INDEX changes_field;
CREATE UNIQUE INDEX changes_record ON changes (entity_id, field, at, device, value);
CREATE INDEX changes_unsent ON changes (seq) WHERE sent = 0;

-- PCs that may sync with this server. Local, never synced.
CREATE TABLE devices (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL,
    last_used_at INTEGER
);
