# ToDo-Hub

One place for your to-dos, the unfinished tasks in your Obsidian vault, and the appointments in your calendars and email. It runs on your own computer or server.

**Status: in development. There is nothing to install yet.** The server starts and answers a health check, and that is all it does today.

## The problem it solves

Tasks sit in notes, appointments sit in several calendars, and some appointments only exist in an email. ToDo-Hub shows them together, by day.

## Planned for the first release

- [ ] Your own to-dos: lists, tags, priorities, due dates, repeats and quick entry ("buy milk Monday")
- [ ] A Windows app that works offline and stays in sync with a server on Unraid or a Raspberry Pi
- [ ] Unfinished tasks from an Obsidian vault: tick them or add a line under them
- [ ] Appointments from several Google and Apple calendars, read only
- [ ] Appointments found in several Google and Apple mailboxes, read only
- [ ] Month, week and agenda views
- [ ] A Windows desktop widget with the next 3 days

Drafts of the screens are in [docs/mockups](docs/mockups). Download the folder and open `index.html`. The design rules are in [DESIGN.md](DESIGN.md).

## Build it

You need [Rust](https://rustup.rs). The right version installs itself.

```sh
cargo test --workspace
cargo run --bin todo-hub
```

The server listens on `http://127.0.0.1:20190`. Set `TODOHUB_ADDR` to change the address. `http://127.0.0.1:20190/healthz` answers `ok`.

With Docker, on amd64 or arm64:

```sh
docker compose up -d --build
```

| Setting | Default in the container | Meaning |
|---|---|---|
| `TODOHUB_ADDR` | `0.0.0.0:20190` | Address the server listens on |
| `PUID`, `PGID` | `99`, `100` | Owner of the data folder. The server runs as this user, never as root |

## License

[MIT](LICENSE)
