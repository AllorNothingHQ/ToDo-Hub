-- Appointments found in email. See docs/mail.md.

-- Which appointment a calendar's event is (its iCalendar UID), so that the same invitation in
-- the mail is not shown twice.
ALTER TABLE calendar_events ADD COLUMN uid TEXT NOT NULL DEFAULT '';
-- Events kept before have none: read them all again. Nothing of them is removed for this.
UPDATE calendars SET marker = NULL;
UPDATE calendar_events SET etag = '';
DELETE FROM settings WHERE name = 'calendar_mirrored_rev';

-- Local, like calendar_accounts. A server's mailboxes are copied to a PC without passwords.
CREATE TABLE mail_accounts (
    id TEXT PRIMARY KEY,
    source TEXT NOT NULL,
    address TEXT NOT NULL,
    server INTEGER NOT NULL DEFAULT 0,
    sealed TEXT NOT NULL DEFAULT '',
    active INTEGER NOT NULL DEFAULT 1,
    problem TEXT NOT NULL DEFAULT '',
    paused INTEGER NOT NULL DEFAULT 0,
    checked_at INTEGER
);

-- How far each folder was read. days: the first look back it was read with.
CREATE TABLE mail_folders (
    account_id TEXT NOT NULL,
    folder TEXT NOT NULL,
    validity INTEGER NOT NULL,
    last_uid INTEGER NOT NULL,
    days INTEGER NOT NULL,
    checked_at INTEGER NOT NULL,
    PRIMARY KEY (account_id, folder)
) WITHOUT ROWID;

-- What was found: the appointment, sender, subject and message ID. Never the mail.
CREATE TABLE mail_finds (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL,
    found_at INTEGER NOT NULL,
    data TEXT NOT NULL
);
CREATE INDEX mail_finds_account ON mail_finds (account_id);

-- Synced: what a person decided about a find. It holds no words of the mail.
CREATE TABLE mail_choices (
    id TEXT PRIMARY KEY,
    choice TEXT NOT NULL DEFAULT '',
    title TEXT,
    day TEXT,
    time TEXT
);
