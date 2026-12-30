-- Calendars. See docs/calendars.md.

-- Local. A server's accounts are copied to a PC ("server" = 1), without their passwords; that copy
-- is replaced as a whole and never goes into the change log, so that removing an account really
-- removes its appointments.
CREATE TABLE calendar_accounts (
    id TEXT PRIMARY KEY,
    source TEXT NOT NULL,
    address TEXT NOT NULL,
    server INTEGER NOT NULL DEFAULT 0,
    -- The password, sealed with the key file. Empty for a server's account.
    sealed TEXT NOT NULL DEFAULT '',
    problem TEXT NOT NULL DEFAULT '',
    -- The password was refused: no further try until it is entered again.
    paused INTEGER NOT NULL DEFAULT 0,
    fetched_at INTEGER
);

CREATE TABLE calendars (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL,
    href TEXT NOT NULL DEFAULT '',
    name TEXT NOT NULL,
    marker TEXT
);
CREATE INDEX calendars_account ON calendars (account_id);

-- One line per event on the server. record: what is kept of it (JSON), or empty.
CREATE TABLE calendar_events (
    calendar_id TEXT NOT NULL,
    href TEXT NOT NULL,
    etag TEXT NOT NULL,
    record TEXT NOT NULL,
    PRIMARY KEY (calendar_id, href)
) WITHOUT ROWID;

-- Synced: which calendars show, and in which color. 0: the color it gets by its place.
CREATE TABLE calendar_choices (
    id TEXT PRIMARY KEY,
    shown INTEGER NOT NULL DEFAULT 1,
    color INTEGER NOT NULL DEFAULT 0
);
