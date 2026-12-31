# ToDo-Hub

One place for your to-dos, the unfinished tasks in your Obsidian vault, and the appointments in your calendars and email. It runs on your own computer or server.

**Status: in development. No release yet.** Your own to-dos, the tasks in your Obsidian vault Apple and Google calendars and appointments from email work in the web page and in the Windows app, and the two stay in step: build it yourself to try it. There is no installer yet. Email has only been tried against test mail servers so far.

## The problem it solves

Tasks sit in notes, appointments sit in several calendars, and some appointments only exist in an email. ToDo-Hub shows them together, by day.

## Planned for the first release

- [x] Your own to-dos: lists, tags, priorities, due dates, repeats and quick entry ("buy milk Monday")
- [x] A Windows app that works offline and stays in sync with a server on Unraid or a Raspberry Pi
- [x] Unfinished tasks from an Obsidian vault: tick them or add a line under them
- [x] Appointments from several Apple calendar accounts, read only
- [x] Appointments from several Google calendar accounts, read only
- [x] Appointments found in several Google and Apple mailboxes, read only
- [x] Month, week and agenda views
- [ ] A Windows desktop widget with the next 3 days

Drafts of the screens are in [docs/mockups](docs/mockups). Download the folder and open `index.html`. The design rules are in [DESIGN.md](DESIGN.md).

## What works now

- To-dos with lists, tags, priorities, due date and time, repeats and notes. Tick, untick, edit, delete.
- Today (with overdue) and Upcoming.
- Quick entry: `buy milk Monday 9:00 #errands`.
  - Dates: `today`, `tomorrow`, a weekday (the next one after today), `next week`, `in 3 days`, `14 January`, `2027-01-14`.
  - Times: `9:00`, `17:30`, `9am`. A time without a date means today.
  - Repeats: `every day`, `every 3 weeks`, `every weekday`, `every month`, `every year`, `every Friday`.
  - `#name` puts it in the list with that name, or adds a tag if there is none. `@name` is always a tag. `!high`, `!medium`, `!low`.
  - A date or time after `before`, `by`, `until`, `after`, `from` or `till` stays in the title.
- Ticking a repeating to-do makes the next one.
- Light and dark, computer and phone width.
- Sign-in with a password on every page.
- A Windows app with its own window and a tray icon. It keeps its own database and works fully without a server. Closing the window leaves it in the tray.
- Sync between the app and your server. Changes to different fields of one to-do both stay. For the same field the later change wins, and the older value stays under "Earlier values". Deleted to-dos stay deleted. How it works: [docs/sync.md](docs/sync.md).

- Unfinished tasks from an Obsidian vault: search and filter them, give them a date, tags, a priority or a star, tick them, or add a note line under them.

- Month, week and agenda views with due dates and appointments. Appointments also show on Today and Upcoming.
- A Windows desktop widget (overdue, today and the next two days) and Windows reminders. Details: [docs/windows.md](docs/windows.md).

## Apple calendars

Open Accounts and choose "Add Apple account". It needs your Apple Account email and an **app-specific password**, not your Apple password: sign in at account.apple.com, open Sign-In and Security, then App-Specific Passwords, and make one. Changing your Apple password cancels it.

- ToDo-Hub only reads. Nothing at Apple is added, changed or deleted.
- You can add several accounts, choose which calendars show and give each a color.
- It fetches every 15 minutes, and when you choose "Fetch now".
- "Remove" deletes the password and the appointments in ToDo-Hub, also on connected PCs.
- With a server, add accounts on the server: it fetches, and the Windows app gets the appointments with sync. Without one, the app fetches itself.

Details and limits: [docs/calendars.md](docs/calendars.md).

## Google calendars

Sign in with the Windows app: Google does not allow the sign-in on a home server. Open Accounts and choose "Add Google account".

- You need your own free Google app registration of the type "Desktop app", and it must be "In production", or Google ends the access after 7 days. The app shows the steps; they are also in [docs/calendars.md](docs/calendars.md#your-own-app-registration).
- Google warns that it has not verified the app. It is your own app.
- ToDo-Hub asks only to read your calendar list and events.
- If the app is connected to your server, it hands the access to the server, sealed. Type the code the app shows on the server's Accounts page.
- Removing an account deletes it in ToDo-Hub. To also end the access at Google, open <https://myaccount.google.com/permissions>.

## Email

Open Accounts and choose "Add mailbox". It needs an **app password** for the mailbox, not your normal password. ToDo-Hub only reads: no mail is marked, moved, deleted or sent.

- Calendar invitations and booking data (flights, hotels, restaurants and the like) are added by themselves.
- Dates found in ordinary text wait on the Review screen until you add them.
- The mail itself is not stored, only the appointment, sender, subject and message ID.

How to make the password, what is read and the limits: [docs/mail.md](docs/mail.md).

## Your Obsidian vault

Only the Windows app reads and changes the vault. In the app, open Settings, choose "Choose folder" under Vault, and pick the folder. ToDo-Hub never looks for one itself.

- It lists open checkboxes (`- [ ]`) from your notes, not those in code blocks or frontmatter. You can limit it to some folders and leave others out. `.obsidian`, `.trash`, `.claude`, `_Templates` and hidden folders are always left out.
- **Changing notes is off until you switch it on.** Then it can do two things: tick a box (`[ ]` becomes `[x]`), or add one indented line under a task, such as `- Note 2027-01-05: called the shop`. Nothing else, and there is no untick.
- Before each change the note is read again. If the line is gone or there is now more or less than one like it as before, nothing is written and the task says "Changed in the vault". The old version of the note is kept for 30 days in `vault-backups` in the app's data folder.
- A server gets only the task's line, its heading and the note's path, not the rest of the note. A tick or note made on the server waits for the PC ("Waiting for PC").
- Dates, priorities, tags and stars are kept in ToDo-Hub, not in the note. Only dated or starred vault tasks show on Today and Upcoming. A task whose line, heading or note name you change in Obsidian counts as a new task.
- A note that is only in the cloud (OneDrive), larger than 2 MB or not UTF-8 is not read, and the Vault screen lists it.
- Use one PC for the vault. If two read the same vault, only one of them carries out changes.

Details: [docs/vault.md](docs/vault.md).

## Build it

You need [Rust](https://rustup.rs). The right version installs itself.

```sh
cargo test --workspace
cargo run --bin todo-hub
```

Open `http://127.0.0.1:20190`. This runs on Windows, and on Linux on amd64 and arm64.

With Docker, on amd64 or arm64 (also a Raspberry Pi):

```sh
docker compose up -d --build
docker compose logs
```

## Windows app

Build it on Windows. It needs the WebView2 runtime, which Windows 11 already has.

```sh
cargo build --release -p todo-hub-desktop
target\release\todo-hub-app.exe
```

The app shows the same screens as the server. It runs them itself, reachable from this computer only and from its own window only. It does not listen for other machines.

### Connect a PC to your server

1. On the server, open Settings and choose "Add a PC" under PCs. It shows a pairing code that works once, for 10 minutes.
2. In the app, open Settings and enter the server's address, the code and a name for this PC.

After that the app syncs by itself and shows the state at the bottom of the side bar. The PC gets its own token, which only allows sync (with the server's calendars) and handing over a Google sign-in that you still approve on the server. The server keeps a hash of it, and the app stores it encrypted for your Windows account. To shut a PC out, remove it under Settings on the server. Changing your password does not disconnect PCs.

Plain `http://` is accepted for addresses on your own network only. From anywhere else the address must be `https://`. Over plain HTTP, others on the same network could read what is sent, the token included.

## First login

The first page asks for a setup code. The server writes it to its log (`docker compose logs`, or the window of `cargo run`). Enter it and choose a password of at least 12 characters. No password ships with ToDo-Hub. First login only works from your own network.

In the Windows app the setup code is filled in for you.

Forgot the password? This clears it, ends all sessions, removes all connected PCs and makes the server log a new setup code:

```sh
docker exec todo-hub-dev todo-hub reset-password
```

Without Docker: `todo-hub reset-password`.

## Settings

| Setting | Default | Meaning |
|---|---|---|
| `AUTH_USERNAME` | `admin` | Name of the account |
| `TODOHUB_ADDR` | `127.0.0.1:20190`, in the container `0.0.0.0:20190` | Address the server listens on |
| `TODOHUB_DATA_DIR` | `%LOCALAPPDATA%\ToDo-Hub` on Windows (app and server), `~/.local/share/todo-hub` on Linux, `/data` in the container | Folder of the database |
| `TRUSTED_PROXIES` | empty | Addresses or networks of your reverse proxy or tunnel |
| `CORS_ORIGINS` | empty | Other web origins that may send changes |
| `TZ` | `UTC` in the compose file | Time zone, until you pick one under Settings |
| `PUID`, `PGID` | `99`, `100` | Container only: owner of the data folder. The server runs as this user, never as root |

Behind a reverse proxy or a Cloudflare tunnel, set `TRUSTED_PROXIES`, and keep the public `Host` header. Without it every visitor has the proxy's address: first login is judged by that address, and 50 failed sign-ins by anyone block everyone for up to 15 minutes.

The server itself speaks plain HTTP. Keep it on your home network, or put HTTPS in front of it.

## Back up

Stop the server or quit the app, and copy the data folder (`todo-hub.db` and the files next to it, `signin.key` among them). After you restore an older copy on the server, connected PCs send it what it lost. A PC connected after that copy was made has to be connected again. A PC you removed after it can connect again with its old token, so remove it once more.

The file `sync.token` only works for the Windows account that made it. On another PC or account, connect again.

## License

[MIT](LICENSE)
