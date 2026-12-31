# Install, update, back up and remove

ToDo-Hub runs as a server (Unraid, Raspberry Pi, any Linux with Docker), as a Windows app, or both. The Windows app also works on its own.

The data is one folder. Nothing is stored anywhere else, apart from the few Windows entries named below.

## Windows

Windows 10 (1809 or later) or 11, 64-bit, with the WebView2 runtime. Windows 11 has it; on Windows 10 get it from <https://developer.microsoft.com/microsoft-edge/webview2/>.

**Install.** Download `ToDo-Hub-<version>-windows-x64-setup.exe` and `SHA256SUMS` from the [releases](https://github.com/AllorNothingHQ/ToDo-Hub/releases). To check the download, compare the two in PowerShell:

```powershell
Get-FileHash .\ToDo-Hub-0.1.0-windows-x64-setup.exe
```

The installer is **not code-signed**. Your browser may warn that the file is not commonly downloaded, and Windows shows "Windows protected your PC" (SmartScreen) with "Unknown publisher". Choose "More info", then "Run anyway", if the checksum matches.

It installs for your user only and asks for no administrator rights. You can choose the folder (`%LOCALAPPDATA%\Programs\ToDo-Hub` if you do not).

**Data.** `%LOCALAPPDATA%\ToDo-Hub`, wherever the program is.

**Update.** Run the newer installer. It ends the running app, replaces the program and keeps the data and your settings.

**Remove.** Windows Settings, Apps, ToDo-Hub, Uninstall. It removes the program, the Start menu entry, the "Start with Windows" entry and the notification entries. It asks whether to delete the data too; the answer is No unless you choose Yes. A silent uninstall keeps the data unless you add `/DELETEDATA`.

**Back up.** Quit the app from its tray icon and copy the data folder. `sync.token` only works for the Windows account that made it: on another PC or account, connect to the server again.

## Unraid

Add the `ToDo-Hub` template (from `aon082910/AoN-Unraid-Apps`), set your username, and apply. Or run the image `allornothing/todo-hub` with port 20190 and `/data` mapped to `/mnt/user/appdata/todo-hub`.

Open `http://<server>:20190` and enter the **setup code** from the container's log (Docker tab, the ToDo-Hub icon, Logs). Then choose a password.

- **Update:** Docker tab, "Check for Updates", then update.
- **Back up:** stop the container, copy `/mnt/user/appdata/todo-hub`, start it.
- **Restore:** stop the container, put the copy back, start it.
- **Remove:** remove the container. Delete `/mnt/user/appdata/todo-hub` only if you want the data gone.

## Raspberry Pi and other Linux servers

A 64-bit system with Docker. Download `compose.yaml` from the release into an empty folder, then:

```sh
AUTH_USERNAME=yourname TZ=Europe/Berlin docker compose up -d
docker compose logs
```

Put the two settings into a file `.env` in the same folder to keep them. The data is in `todo-hub-data` next to the file.

- **Update:** change the version in `compose.yaml`, then `docker compose pull && docker compose up -d`.
- **Back up:** `docker compose stop`, copy `todo-hub-data` (as root), `docker compose start`.
- **Restore:** `docker compose stop`, put the copy back, `docker compose start`.
- **Remove:** `docker compose down`. Delete the folder only if you want the data gone.

## What a backup holds

`todo-hub.db` with the files next to it (`-wal`, `-shm`) and `signin.key`. Copy them together, with the program stopped. Without `signin.key`, saved calendar and mail passwords cannot be opened and have to be entered again. Keep a backup as safe as the server itself: it holds your appointments and the key to the saved passwords.

After restoring an older copy on the server, connected PCs send it what it lost. A PC connected after that copy was made has to be connected again. A PC you removed after it can connect again with its old token, so remove it once more.

## Forgot the password

```sh
docker exec <container> todo-hub reset-password
```

This ends all sessions, removes all connected PCs and writes a new setup code to the log.
