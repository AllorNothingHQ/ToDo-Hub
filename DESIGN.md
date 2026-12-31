# ToDo-Hub design rules

Read this before you change a screen. If a change needs something this file does not cover, add the rule here first, then build it.

Status: approved 2026-12-30. The mockups in `docs/mockups/index.html` follow these rules.

## Reference

**Todoist** for how the task list works: plain rows, one line to add a task, dates as short words. **List-Hub** for how it looks, so the Hub apps belong together: gray sidebar, white panels, hairlines, one blue.

What we do differently from Todoist:

- The accent is the Hub blue, not red. Red only means overdue or an error.
- Tasks from notes, appointments and own to-dos share one list. The source is always written in words.

## Colors

| Token | Light | Dark | Use |
|---|---|---|---|
| `--bg` | `#ffffff` | `#1c1c1e` | Page |
| `--side` | `#f4f5f7` | `#242426` | Sidebar, input fill |
| `--card` | `#ffffff` | `#242426` | Panels |
| `--hover` | `#f4f5f7` | `#2c2c2f` | Row hover, gray pills |
| `--line` | `#e5e7eb` | `#38383c` | Lines between rows, panel edges |
| `--control` | `#7f8691` | `#7d7d84` | Lines around inputs and tick boxes |
| `--text` | `#1f2328` | `#ececee` | Text |
| `--muted` | `#5f6672` | `#a3a3a9` | Dates, sources, labels |
| `--accent` | `#0a6db5` | `#4db2ff` | Links, main button, today |
| `--accent-text` | `#ffffff` | `#1c1c1e` | Text on `--accent` |
| `--accent-soft` / text | `#e8f2fb` / `#0a6db5` | `#13324a` / `#8fd0ff` | Current section, today's column |
| `--danger` / soft / text | `#c62828` / `#fde8e8` / `#a51c1c` | `#ff6b6b` / `#3a1c1c` / `#ff8a80` | Overdue, errors, delete |
| `--warn-soft` / text | `#fff4d6` / `#7a4f00` | `#3a2f12` / `#ffc94d` | Waiting for PC, needs a look |

### Calendar colors

Each linked calendar gets one of six: `--cal-1` blue, `--cal-2` green, `--cal-3` violet, `--cal-4` orange, `--cal-5` teal, `--cal-6` pink. They appear only as a 3px bar beside an appointment and as a dot in the calendar list. Text never takes these colors, and the calendar's name is always available in words.

Appointments found in email take `--cal-mail` (ochre, `#8a6d00` light, `#e0c04a` dark), used the same way. They always carry the words "From email".

The Review screen lists finds as rows: title, date and time, sender, then Add, Edit and Ignore. Words from a mail are text, never markup, and a link shows the host it leads to. Buttons of a row move under it at phone width.

## Fonts

- `-apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Helvetica, Arial, sans-serif`
- Body 14px, line height 1.45. Page title 20px 600. Group title 13px 600. Meta 12.5px `--muted`.
- Times and day numbers use `font-variant-numeric: tabular-nums`.

## Spacing and shape

- Base unit 4px. Page padding 24px, 12px on a phone. Sidebar 220px.
- Corners: 8px panels, buttons and inputs; 4px tick boxes, badges and calendar items; 999px tags.
- Panels have a 1px `--line` edge and no shadow. Only the Windows widget has a shadow, because it floats on the desktop.

## Task row

Tick box, title, then one meta line: date, source, tags. Order is fixed.

- Tick box: 18px square, at least 32px of clickable space, 44px on a phone.
- Priority is a word at the end of the meta line ("High"), never color alone.
- Overdue dates are red and say "Overdue".
- Done tasks turn gray with a line through the title and stay until the page is left.
- Vault tasks show the note's name. A tick that has not reached the PC shows "Waiting for PC".
- Appointments have a time in place of the tick box, because they cannot be ticked.

## Calendar

- Month cells show up to three items, then "2 more". Today has a filled blue number.
- Tasks have a small square outline, appointments a color bar.
- On a phone the month shows dots, and the chosen day is listed below.
- Above the calendar: the title, earlier, Today and later, and the Month, Week, Agenda switch. The day picked in the month is listed below it on every width.
- The week is seven columns of full rows without an hour grid; two columns in a narrow window, one on a phone.
- Accounts: one panel per account with its address, when it was fetched, a problem in words, and one row per calendar with a show box and a color by name. Adding is closed behind a button once there is an account.

## Forms and messages

- Fields stand in one column in a panel, each with its label above it. Date and time, and the two repeat fields, sit side by side, stacked on a phone.
- A message is a box above what it is about: blue for done, red for what went wrong.
- Something used now and then (add on Upcoming and Lists, new list, rename, done to-dos) is closed until its button or title is opened.
- A list page starts with all lists as chips, the current one filled, because a phone has no sidebar lists.
- A button that deletes has red text and asks first.
- Sign-in and first login are one narrow column without the sidebar.

## Sync

- Settings on a server has "PCs": one row per connected PC with its name and when it was last seen, a red-text "Remove" that asks first, and "Add a PC". The pairing code shows once, large, in a fixed-width font, with what to do with it.
- Settings in the Windows app has "Sync": the fields to connect, or the server's address with its state and "Disconnect".
- The app shows the state in one muted line at the foot of the sidebar: "Synced 10:42", "Server not reachable". A problem is in words, never color alone. Nothing shows while no server is connected.
- A page reloads by itself when a change arrives from another computer, but never while something is being typed.
- Earlier values of a to-do are closed under "Earlier values" on its edit page.

## Vault

- The Vault screen groups tasks by note and heading: the note's name, then its folders and heading in muted text. Search and two filters (section, with or without a date) stand above.
- A vault row is a task row. "Set date" opens what ToDo-Hub keeps about it; "Add note" opens one field under it. Notes added through ToDo-Hub show under the task; other lines of the note never do.
- "Starred" is a word in the meta line. A vault task reaches Today and Upcoming only with a date or a star; starred without a date counts as today.
- "Waiting for PC" (warn) until the PC has written. "Changed in the vault" or "Not written" (danger), with a sentence that says why and a button to clear it. No undo: ToDo-Hub never unticks a note.
- With writing off, the tick boxes are off and a message at the top says so.
- Settings in the app has "Vault": the folder with "Choose folder" and "Stop reading", then the writing switch and the folder lists.

## Windows widget

340px wide at first, same tokens. A normal Windows window with its title bar, no frameless panel: moving, resizing and closing work as everywhere. Under the bar: the heading, "Pin" and "Open". Overdue first, then today and the next two days. An empty day says "Nothing due". Quick add stays at the bottom. Shows when it last synced, and says so when the server cannot be reached. Long titles wrap; the list scrolls.

## Words

- Sentence case, plain verbs: "Add", "Ignore", "Connect". The same action keeps the same name everywhere.
- Dates near today are words: Today, Tomorrow, Friday. Later dates: 14 January.
- An error says what happened and what to do next.
- An empty screen says what will appear there and offers the first step.

## Accessibility

- Text contrast at least 4.5:1, controls 3:1. Everything works with the keyboard and has a visible 2px focus ring.
- Respect `prefers-reduced-motion`. Animation is limited to a 120ms tick.

## Do not

- Do not load fonts, scripts or images from outside.
- Do not add a second accent color or gradients.
- Do not put each task in its own card.
- Do not use emoji as icons.
- Do not hard-code colors outside the token block.
- Do not show text from mail, calendars or notes as HTML.
