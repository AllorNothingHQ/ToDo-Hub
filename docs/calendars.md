# Calendars

How ToDo-Hub reads Apple calendars. It only reads: nothing is ever added, changed or deleted there.

## Who fetches

| Setup | Who asks Apple |
|---|---|
| A server (Unraid, Pi) | The server |
| The Windows app without a server | The app |
| The Windows app connected to a server | The server; the app gets the appointments with sync |

The fetch runs every 15 minutes and on "Fetch now".

### Connecting an app to a server later

An account stays on the computer it was added on, and its password never moves. When an app that has its own accounts connects to a server:

- An account the server has too (same email address) is removed from the app, with its password, at the first sync. The server's copy takes its place. So it is fetched once.
- An account the server does not have stays in the app, and the app goes on fetching it. The server and other devices do not see it. To share it, add it on the server.
- New accounts are added on the server. The app's Accounts page points there.
- Disconnecting removes the server's calendars from the app. Accounts that were removed as doubles have to be added again.

## Adding an account

It needs the Apple Account address and an app-specific password (account.apple.com, Sign-In and Security, App-Specific Passwords). The password is tried at once; if Apple does not take it, nothing is saved.

## The password

- Sealed with AES-256-GCM (spec S-2FA-9) with the key in `signin.key` in the data folder, and bound to the account. Back the key file up with the database; without it the account has to be added again.
- Never shown again, logged, synced or put in an error message.
- Sent only over `https` to `icloud.com` and hosts below it, on port 443. Redirects are followed by hand, and every address an answer gives is checked the same way.
- The browser sends it to your server when you add the account. Over plain `http` on your own network it can be read there, like your ToDo-Hub password. Add accounts from the server computer itself, from the Windows app, or over `https` if that matters.

Anyone who can read both the database and the key file can open the password. That is the protection of the data folder.

## What is asked

`PROPFIND` and `REPORT` only; the code cannot make another request, and a test checks what arrives. A calendar whose change marker (`getctag`) is the same is not read. Otherwise the version of every event is listed, and only new and changed ones are read. Reminder lists are left out.

A fetch that fails for any reason changes nothing: an unreadable, cut off or too large answer never removes appointments. A refused password stops the tries until it is entered again.

## What is kept

For each event: start, length, repeat rules with their exceptions, title, place and link. Not the description, guests or attachments. Each appointment is placed on days when a page is shown, in the time zone under Settings:

- All-day appointments keep their date everywhere.
- Timed ones are converted from their own zone, also across clock changes. A time without a zone is meant where you are.
- Repeats, skipped dates, extra dates, moved and cancelled dates are followed. Every-second and every-minute rules are not.
- A link is offered only if it starts with `http` or `https`. All text is shown as text.

## For a connected PC

`GET /api/calendars` (with the PC's token) gives accounts without passwords, calendars and events. The PC replaces its copy when the server's revision, sent with every sync answer, differs. `POST /api/calendars/refresh` asks the server to fetch now. None of this goes into the change log, so removing an account removes its appointments and not only hides them. Which calendars show, and their colors, sync like any other change.

A PC that is offline keeps its copy until it syncs again. A PC that was removed on the server keeps its copy until it disconnects.

A PC trusts the server it is connected to: the server decides which appointments it shows, and which of its own accounts count as doubles.

## Limits

- At most 10 accounts, 50 calendars per account, 10,000 events per calendar and 20,000 events in all. An event over 256 KB is left out.
- One appointment covers at most 400 days. One series shows at most 1,000 dates on a page.
- All events together take at most 12 MB, so that a connected PC can take them in one answer. An account that would go over is not saved.
- A rule that names more than 24 times of one day is not followed; the first date shows.
- A page shows at most 5,000 appointment days and spends at most 2 seconds placing them. The rest is left off.
- One look at an account stops after 5 minutes and changes nothing.
- "This and all later dates" changes written as `RANGE=THISANDFUTURE` change only that date. Apple splits the series instead.
- A time zone a calendar defines itself, under a name nothing else knows, is taken at its winter offset.
- Upcoming shows appointments of the next 60 days. The calendar shows any time.

## Other sources

An account has a `source` (`apple`). Google calendars and appointments from email are later sources of the same records.

## Trying it without Apple

```sh
cargo run -p todo-hub-calendars --features test-server --example fake-caldav -- invented-words
```

It serves invented calendars on `127.0.0.1:20192` for `first@example.com` and `second@example.com`, with the password given on the command line. A program built with the Cargo feature `test-server` (`cargo run -p todo-hub-server --features test-server --bin todo-hub`) talks to it instead of Apple when `TODOHUB_TEST_CALDAV_URL` is set. Released builds do not have the feature, so no setting can point them elsewhere; CI checks the image for it.
