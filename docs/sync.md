# Sync

How the Windows app and a ToDo-Hub server keep the same to-dos. The server is the meeting point: each PC talks only to the server, never to another PC. A PC works without it and catches up later.

## What is sent

The database already records every changed field in the `changes` table. Sync sends those records, not rows.

| Part | Meaning |
|---|---|
| `entity`, `id` | The kind of item (`lists`, `tasks`, and for the vault `vaults`, `vault_tasks`, `vault_requests`) and its permanent ID |
| `field`, `value` | One field and its new value, as JSON |
| `at` | Time of the change, milliseconds since 1970 |
| `device` | The installation that made it |
| `derived` | The program made the value itself (the next task of a repeat), not a person |

Both sides keep every record they receive, also the ones that lose. That is the item's history. A record with a kind or field this version does not know is stored and passed on, but not shown. A later kind of item needs new names only, not a new protocol. An older server passes vault records on without showing them, and shows them after its update. What the vault kinds hold: [vault.md](vault.md).

## Which value wins

For one field of one item, all records are ordered by:

1. a person's change before a derived one,
2. then the later `at`,
3. then `device` and `value` as text, so that two machines never disagree.

The winner is shown. The order does not depend on when a record arrives, so both sides end with the same values however often and in whatever order they exchange records.

- **Different fields** changed on both sides both stay.
- **The same field**: the later change wins, the older value stays in the history.
- The edit page sends only the fields you changed there, so saving an old page does not undo a change that arrived meanwhile.

## Deleted things

`deleted_at` is only ever set, never cleared, so a deletion by a person is final. An edit made elsewhere to a deleted item is kept in its history but does not bring it back. A to-do in a list that was deleted shows in the Inbox.

## Repeats

The next task has an ID computed from the ticked one, so two machines that tick the same task make the same next task, not two.

- Its values are **derived**: any change a person makes to it wins, also one made earlier by the clock. They carry the time of the ticked task's own values.
- Unticking takes the next task away with `withdrawn_at`, which is not the same as deleting. Ticking brings it back.
- Each tick and untick writes `done_at` and the next task's `withdrawn_at` with one time stamp, so the two cannot disagree after a merge.

Example. PC A ticks "Water" (next task N appears), renames N to "Water the ferns". PC B, offline the whole time, ticks "Water" later. After sync there is one open N, named "Water the ferns".

Example. B ticks and unticks, then A, offline, ticks. A's tick is later, so the task is done and N is there.

Example. A deletes N. B ticks "Water" again. N stays deleted.

## Clock differences

A change is stamped `max(now, newest stamp in the database + 1)`. A change made after another one was seen is therefore always later, whatever the clocks say. Each sync, the PC also reads the server's time and from then on stamps with that time, so that offline changes on both sides compare fairly. A PC whose clock differs from the server's by more than five minutes says so under Settings. Limit: changes made before the first contact, or after the clock was moved while offline, use the clock they were made with. A stamp after the year 2100 is refused.

## Order

Records are sent in the order they were stored, but no order is needed: a task may arrive before its list.

## Protocol

`POST /api/sync`, with `Authorization: Bearer <device token>` and JSON. The route reads no cookie, and no other route accepts the token.

Request: `protocol` (1), `device`, `cursor` and `mark` (where this PC has read up to), `changes` (at most 500 records or about 1 MB).

Answer: `time`, `device`, `changes` (records after `cursor`), `cursor`, `mark`, `more`, or `reset`.

The PC repeats the call while it has records to send or `more` is true. It syncs every 3 seconds, and within a second of a change of its own.

## A broken connection

The server saves a request in one transaction. The PC marks records as sent, and moves its cursor, only after it has saved the answer. If anything breaks, the next call sends the same records again. A record that is already there is not stored twice.

## A server restored from an older backup

The cursor is a line number in the server's record list, and numbers are used again after a restore. So the PC also sends `mark`, a fingerprint of the record at its cursor. If the server has no such record there, it answers `reset`. The PC then forgets its cursor and sends everything it has, including what came from other PCs. Nothing is stored twice, and the server gets back what the backup did not have, as far as any PC still holds it.

Also after a restore: a PC token removed after the backup was made works again (remove it once more), and a PC connected after the backup has to be connected again. Changes made on the server after the backup that no PC had fetched are lost.

## Connecting a PC

1. On the server, a signed-in user chooses **Add a PC** under Settings. The page shows a code once. It works once, for ten minutes, and only until the server restarts.
2. On the PC, under Settings, enter the server's address and the code.
3. The PC sends both to `POST /api/pair` and gets a device token (`th_` and 32 random bytes). Tries are rate limited.

The server stores only the SHA-256 of the token, shows each PC with the time it was last seen, and removes it on request. The token opens sync, the server's calendars without their passwords, "fetch now", and handing over a sealed Google sign-in that a signed-in person still has to approve ([calendars.md](calendars.md)), and nothing else. It is never in an address or a log. On Windows it is encrypted for your Windows account (DPAPI) in a file in the data folder. The PC follows no redirects, so the token cannot be passed on.

The server speaks plain HTTP. The PC accepts `http` only for an address on your own network (this computer, a private address, a `.local`, `.lan` or `.home.arpa` name, or a name without a dot); anything else needs `https`. Over plain `http` the PC cannot tell whether the other end is really your server. On a foreign network, someone who answers for that address or name gets the token and the to-dos. Use `https` for a PC that leaves your home. `reset-password` on the server removes every connected PC.

## The window on the PC

The Windows app runs the same server inside itself. It listens on `127.0.0.1` only, on a port the system picks.

- The widget is a second window on the same pages, with the same key ([windows.md](windows.md)).
- App and server limit slow connections: 30 seconds for the headers of a request (also the idle time of a kept connection), 60 for its body, 60 for an answer nobody takes, and 128 connections at once, plus 8 kept for this computer.
- Every request needs a random key that exists only while the app runs. The app puts it in its own window as a cookie. Other programs and web pages get "403" for every page, the sign-in page included.
- First start: the account has no password yet. As the sign-in spec asks, you choose one with the setup code, which the app's own window fills in (a local window may show the code). The window is not signed in before that.
- After that the window is signed in without typing the password, as long as the request has the key and comes from this computer (spec S-NET-7 and S-2FA-8). The server you run on your network is unchanged: it has no such key and no such shortcut.

Protection of the data on the PC is your Windows account: who can read your files can read the database.

## Calendars

Appointments are not change records. The sync answer says what revision of them the server has, and the PC fetches them all when it differs: `GET /api/calendars`. Only which calendars show, and their colors (`calendar_choices`), are records. See [calendars.md](calendars.md).

Mailboxes (without passwords) and what was found in them come the same way. What a person decided about a find (`mail_choices`: added, ignored, or a title, day and time they wrote) is a record. See [mail.md](mail.md).
