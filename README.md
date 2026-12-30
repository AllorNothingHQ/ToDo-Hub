# ToDo-Hub

One place for your to-dos, the unfinished tasks in your Obsidian vault, and the appointments in your calendars and email. It runs on your own computer or server.

**Status: in development. No release yet.** Your own to-dos work in the web page: build it yourself to try it. Vault tasks, calendars, email, the Windows app and sync are not built yet.

## The problem it solves

Tasks sit in notes, appointments sit in several calendars, and some appointments only exist in an email. ToDo-Hub shows them together, by day.

## Planned for the first release

- [x] Your own to-dos: lists, tags, priorities, due dates, repeats and quick entry ("buy milk Monday")
- [ ] A Windows app that works offline and stays in sync with a server on Unraid or a Raspberry Pi
- [ ] Unfinished tasks from an Obsidian vault: tick them or add a line under them
- [ ] Appointments from several Google and Apple calendars, read only
- [ ] Appointments found in several Google and Apple mailboxes, read only
- [ ] Month, week and agenda views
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

## First login

The first page asks for a setup code. The server writes it to its log (`docker compose logs`, or the window of `cargo run`). Enter it and choose a password of at least 12 characters. No password ships with ToDo-Hub. First login only works from your own network.

Forgot the password? This clears it, ends all sessions and makes the server log a new setup code:

```sh
docker exec todo-hub-dev todo-hub reset-password
```

Without Docker: `todo-hub reset-password`.

## Settings

| Setting | Default | Meaning |
|---|---|---|
| `AUTH_USERNAME` | `admin` | Name of the account |
| `TODOHUB_ADDR` | `127.0.0.1:20190`, in the container `0.0.0.0:20190` | Address the server listens on |
| `TODOHUB_DATA_DIR` | `%LOCALAPPDATA%\ToDo-Hub` on Windows, `~/.local/share/todo-hub` on Linux, `/data` in the container | Folder of the database |
| `TRUSTED_PROXIES` | empty | Addresses or networks of your reverse proxy or tunnel |
| `CORS_ORIGINS` | empty | Other web origins that may send changes |
| `TZ` | `UTC` in the compose file | Time zone, until you pick one under Settings |
| `PUID`, `PGID` | `99`, `100` | Container only: owner of the data folder. The server runs as this user, never as root |

Behind a reverse proxy or a Cloudflare tunnel, set `TRUSTED_PROXIES`, and keep the public `Host` header. Without it every visitor has the proxy's address: first login is judged by that address, and 50 failed sign-ins by anyone block everyone for up to 15 minutes.

The server itself speaks plain HTTP. Keep it on your home network, or put HTTPS in front of it.

## Back up

Stop the server and copy the data folder (`todo-hub.db` and the files next to it).

## License

[MIT](LICENSE)
