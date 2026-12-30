-- The reminders this computer has given, so that each comes once. Never synced.
CREATE TABLE reminders (
    key TEXT PRIMARY KEY,
    at INTEGER NOT NULL
);
