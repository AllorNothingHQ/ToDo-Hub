# Vault

How ToDo-Hub reads an Obsidian vault and makes its two changes. The rule behind all of it: when in doubt, nothing is written.

## Who does what

| Part | Job |
|---|---|
| `crates/vault` | Files only: finds checkboxes, makes one change to one note |
| `crates/sync` (`Keeper`) | On the PC: looks every few seconds, records what it finds, carries out what was asked |
| `crates/server` | The screens. A tick or a note there is only a request |

Only the Windows app has a `Keeper`. A server never sees a vault.

## Which notes and which lines

- Files ending in `.md` below the chosen folder, within "Only these folders" and outside "Never these folders". Folders and files starting with a dot are left out. Links and junctions are not followed.
- A checkbox is what CommonMark (with task lists) calls one. So none in code blocks, HTML comments or the frontmatter. Boxes in quotes and callouts count. Other marks, such as `[-]` or `[/]`, are neither open nor listed.
- A task is recognized by its note, heading, text and position among equal lines, ticked ones counted. Its ID is computed from these four.

## What is stored and synced

| Entity | Fields | Written by |
|---|---|---|
| `vault_tasks` | `vault`, `note`, `heading`, `text`, `ord`, `equal`, `near`, `state`, `done_at` | The PC |
| `vault_tasks` | `due_date`, `priority`, `tags`, `starred` | A person, on any screen |
| `vault_requests` | `ask` (task, kind, words, date, how many equal lines there were) | A person |
| `vault_requests` | `result`: `done`, `changed`, `failed`, `off`, `cancelled` | The PC (`cancelled`: a person) |
| `vaults` | `writing`, `unread` (a count; the names stay on the PC) | The PC |

`near` is set for equal lines only: a fingerprint of the task lines before and after, keyed with a secret of the PC. A request carries it back, and a line whose neighbours changed is "changed".

The vault folder, the folder lists and the writing switch are settings of the PC and are never synced.

## What a server can make the PC do

Sync data is not trusted. A request carries a task ID, "tick" or "note", and for a note its words and date. The note, heading and line come from the PC's own last look at the vault under that ID, never from synced fields. So the worst a server can do is tick a task it could have ticked anyway, or add note lines under one. A request for an ID the PC did not find writes nothing.

The words of a note are reduced to one line without control characters. `<` before a tag and `%%` are broken up, so a note cannot hide the rest of the file.

## One write

1. Resolve the path: inside the vault, in the chosen folders, through no link.
2. Wait until the note has been left alone for two seconds.
3. Read it, find the line. Gone, or a different number of equal lines: "changed", nothing written. A note line goes after the lines that continue the task's text and before what is under the task.
4. Make the change in memory: one byte for a tick, one inserted line for a note. Line endings, a byte order mark and a missing last newline stay. Parse the result again: the same checkboxes must be there, every line must be in the same list items as before, and nothing under the new line. Otherwise "no safe place", nothing written.
5. Save the old version to `vault-backups` (kept 30 days).
6. Write the new version to a temporary file next to the note.
7. Record the fingerprints before and after in the local journal.
8. Open the note so that no other program can write to it, compare it once more, and rename the temporary file over it.

A note another program holds open waits and is tried again.

The journal makes a request happen once: after a crash between steps 8 and the answer, the fingerprint shows that it was written; a server restored from a backup that "forgot" the answer gets it again, without a write.

## What can go wrong and what happens

- The vault folder cannot be read: nothing changes, and the screen says so.
- A note is locked, only in the cloud, too large or not UTF-8: its tasks stay as they were, and it is listed.
- A line is missing: it has to be missing on two looks before the task leaves the list, because an editor may be half way through saving. If it comes back, it has its date again.

## Limits

- A program that replaces a note by renaming over it in the instant between the last comparison and the rename would be overwritten. The old version from step 5 is from just before.
- Equal lines are told apart by position and by the task lines around them. Two that also have the same neighbours cannot be told apart, and either may be the one changed.
- Replacing a file gives it a new creation time and drops alternate data streams.
- Renaming a note or heading, or editing a task's text, makes a new task: its date and tags do not move along.
