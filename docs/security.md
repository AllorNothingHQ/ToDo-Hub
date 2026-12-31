# Security

ToDo-Hub is meant for one person on a home network. Report a problem through GitHub's private "Report a vulnerability" on the repository.

## How it is protected

- **Sign-in** on every page: the shared sign-in module (password hashing with Argon2id, limited tries, first login only from your own network with a one-time setup code). No password ships.
- **The Windows app** listens on this computer only and answers only its own windows, which carry a key made new at each start.
- **PCs** pair with a one-time code and get their own token, which allows sync and handing over a Google sign-in that you approve on the server. The server keeps only a hash of it.
- **Calendar and mail passwords** are encrypted at rest and never shown or logged. The code holds read requests only.
- **Text from mail, calendars and notes** is shown as text, never as HTML. Links are offered only as `http` or `https`, with the host shown.
- **Vault:** changing notes is off until you switch it on; the server can never name a file or a line.
- **The container** runs the program as an unprivileged user, with a read-only file system and only the capabilities needed to take over the data folder.
- **Connections** have time limits, and their number is limited.
- **Dependencies** are checked in CI for known problems and licences, and CodeQL reads the code.

## Accepted limits

- The server speaks plain HTTP. On a network you do not trust, others can read the password at sign-in, the session and a PC's token, and could pose as your server. Such a fake server could ask a PC to tick a task or add a line under it, if note changes are on. Put HTTPS in front of the server for anything outside your home network.
- The key that encrypts saved passwords lies in the data folder, next to the database. The encryption protects a copy of the database without that file, not the whole folder. On Windows, programs running as you can read the data folder.
- One device on your network can hold all of the server's connections and keep others out while it keeps doing so.
- A connected PC's token can change any to-do. It is as trusted as you are for the data it syncs. It can also keep the three waiting places for a Google sign-in busy for 10 minutes.
- Changing the password does not disconnect PCs. Remove them under Settings, or use `reset-password`.
- A forged sender address that your mail provider lets through passes the sender check. Finds from mail cannot change what you added yourself, and unsure ones wait for review.
- A change to one date of a repeating appointment from mail checks the version number but not its time stamp.
- The Windows installer and program are not code-signed. Compare the download with `SHA256SUMS`.
- Some crates further down the dependency tree are no longer maintained (`chrono` and `chrono-tz`, used by the repeat rules). No known vulnerability applies to them.
- CodeQL reports fixed test values in the copied sign-in module's tests (`crates/aon-signin`). They are used by tests only.

## Before 0.1.0

A review of the whole program found two problems, both fixed: the built-in SQLite had a known memory disclosure (RUSTSEC-2026-0459), and the container could be made to run as root with `PUID=00`.
