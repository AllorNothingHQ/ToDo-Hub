# Windows widget and reminders

Both are part of the Windows app. The server you run on your network has neither, and it sends no notifications.

## Widget

A small window on the desktop: overdue items, today and the next two days, with to-dos, dated vault tasks and appointments. It has tick boxes, quick add, "Pin", "Open" for the main window and the sync state.

- A vault task shows only when it has a date. A starred task without a date is on Today in the main window, not in the widget.
- A tick on a vault task follows the [vault rules](vault.md): off when writing is off, "Waiting for PC" until written.
- It is an ordinary window with the Windows title bar: drag it, resize it. Place and size are kept. If its screen is gone, it comes back on the main screen.
- Not pinned, it stays under other windows, has no taskbar button and takes no focus when it opens or updates. "Show desktop" (Win+D) hides it until you bring the windows back.
- Pinned, it stays above other windows.
- Its close button hides it. Show it again from the tray icon or under Settings.
- For the keyboard: choose "Go to the widget" in the tray menu. Tab moves through it.
- It reads again every 10 seconds, so a change, a new day or a sync shows within a minute.

It is a page of the server inside the app, behind the same window key as the main window. Other programs and web pages get "403".

"Start with Windows" (Settings) adds one entry for your user under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`. The app then starts in the tray, with the widget if it is shown.

## Reminders

| Reminder | Default |
|---|---|
| To-do with a due time | at that time |
| Appointment with a time | 15 minutes before |
| Summary of what is due today without a time, and overdue | 9:00, once a day |

Each kind can be switched off, and the times can be changed, under Settings. "Hide titles" shows only counts, such as "1 to-do is due", because a notification can show on the lock screen.

- Each reminder comes once, also after a restart or a sync. A changed time gives a new one. A done, deleted, moved or cancelled item gives none.
- Reminders missed while the computer slept or the app was closed come as one notification. One missed by more than 24 hours is left to the summary.
- Nothing from before the first start of this feature comes.
- A click opens the item. A single to-do also has a "Done" button.
- Reminders come only while the app runs, in the tray too. A click on a notification after you quit the app does nothing.
- With the app on two computers, both remind you.
- Windows decides whether a notification pops up. With "Do not disturb" on, it goes to the notification centre only.

## The name Windows shows

Windows shows notifications only for a program ID it knows. At the first notification the app writes `HKCU\Software\Classes\AppUserModelId\io.github.allornothinghq.todo-hub` with its name and icon. That works for a build run from `target\release`. The installer sets the same ID on its Start menu shortcut, and uninstalling removes the key. See [install.md](install.md).
