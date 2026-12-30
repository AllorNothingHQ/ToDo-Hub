# Calendars

How ToDo-Hub reads Apple and Google calendars. It only reads: nothing is ever added, changed or deleted there.

## Who fetches

| Setup | Who asks Apple or Google |
|---|---|
| A server (Unraid, Pi) | The server |
| The Windows app without a server | The app |
| The Windows app connected to a server | The server; the app gets the appointments with sync |

The fetch runs every 15 minutes and on "Fetch now". Each account is read on its own, so a slow one holds up no other. A button or an app waits at most 20 seconds; a longer fetch goes on by itself.

### Connecting an app to a server later

An account stays on the computer it was added on, and its password never moves. When an app that has its own accounts connects to a server:

- An account the server has too (same kind and email address) is removed from the app, with its password, at the first sync. The server's copy takes its place. So it is fetched once.
- An account the server does not have stays in the app, and the app goes on fetching it. The server and other devices do not see it. To share it, add it on the server.
- New Apple accounts are added on the server. The app's Accounts page points there. New Google accounts are added in the app, which hands them to the server (below).
- Disconnecting removes the server's calendars from the app. Accounts that were removed as doubles have to be added again.

## Adding an Apple account

It needs the Apple Account address and an app-specific password (account.apple.com, Sign-In and Security, App-Specific Passwords). The password is tried at once, with the list of calendars; if Apple does not take it, nothing is saved. The appointments follow.

## Passwords and Google secrets at rest

- The same holds for a Google client secret and refresh token.
- Sealed with AES-256-GCM (spec S-2FA-9) with the key in `signin.key` in the data folder, and bound to the account. Back the key file up with the database; without it the account has to be added again.
- Never shown again, logged, synced or put in an error message.
- Sent only over `https` to `icloud.com` and hosts below it, on port 443. Redirects are followed by hand, and every address an answer gives is checked the same way.
- The browser sends it to your server when you add the account. Over plain `http` on your own network it can be read there, like your ToDo-Hub password. Add accounts from the server computer itself, from the Windows app, or over `https` if that matters.

Anyone who can read both the database and the key file can open the password. That is the protection of the data folder.

## Google

### Your own app registration

Google lets an app read calendars only with a registration. ToDo-Hub uses yours; it is free, and one serves all your Google accounts. The same steps are in the app.

1. Open <https://console.cloud.google.com/> and make a project.
2. Under **APIs & Services**, enable the **Google Calendar API**.
3. Open **Google Auth Platform**. Under **Branding**, give the app a name and your email address. Under **Audience**, choose **External**.
4. Still under **Audience**, choose **Publish app**, so that the status is **In production**. In **Testing**, access ends after 7 days and you would have to sign in again every week.
5. Under **Clients**, create a client of the type **Desktop app**. Copy its client ID and client secret at once.
6. When you sign in, Google warns that it has not verified the app. It is your own: choose **Advanced**, then go on to it. Leave both calendar boxes ticked.

Google limits an unverified app to 100 users in total, which is far more than you need.

### Signing in

Only the Windows app can sign in: Google accepts an address on the computer you use, not one of a home server. A server without the app says so.

- The sign-in opens in your normal browser, never inside the app. It uses authorization code with PKCE (S256), a `state` made for this one sign-in, and a listener on `127.0.0.1` on a free port that exists only while the sign-in runs, at most 5 minutes. An answer with another `state` is turned away.
- Only two permissions are asked for: `calendar.calendarlist.readonly` and `calendar.events.readonly`. If one is missing, nothing is saved.
- The account's address is the ID of its primary calendar. Signing the same account in again replaces its access.

### Handing it to a server

When the app is connected to a server, the server reads the calendars, so the access has to get there, often over plain `http`:

1. The app asks the server for a one-time key (`GET /api/google/offer`), makes its own, and sends client ID, client secret and refresh token sealed with what only those two can compute (X25519, HKDF-SHA256, AES-256-GCM) to `POST /api/google`. It keeps no refresh token.
2. The server only holds it in memory, for 10 minutes. It asks Google nothing yet. Three can wait at once; a fourth is refused, so that none is pushed out unseen.
3. The app shows a code of 12 characters, computed from both public keys. A signed-in person types it on the server's Accounts page. Only then is the account added. Five wrong codes drop it.

What this gives and does not:

- Someone who only listens on the network learns nothing: neither the token nor the code opens the access.
- A stolen device token can keep those three places and the offers busy, so that your own sign-in is not taken for a while. The name shown for a waiting account is what its PC sent; the address is read from Google after the code. A stolen device token alone adds no account. Its holder can put accounts of their own in front of you to approve; they cannot, without the code from your app, which you would not have.
- Someone who can change what travels in your network could put their own key in between. Then the codes differ and the server refuses. To get past that they must also change the page you read and the form you send. Over `https`, or in a browser on the server itself, they cannot.
- Such an active attacker who controls your browser's plain `http` session controls your ToDo-Hub anyway; that limit is the same as for your password.

### Removing

Removing an account deletes its sign-in and its appointments here and on connected PCs. ToDo-Hub does not tell Google: revoking would also end the access of every other ToDo-Hub that uses the same registration. To end it, open <https://myaccount.google.com/permissions>.

### What is asked of Google

`GET` for the list of calendars and the events, and `POST` only to `https://oauth2.googleapis.com/token`, for the sign-in and for a fresh access token. A test checks both in the code and in what arrives. No redirect is followed. Secrets go only to `oauth2.googleapis.com` and `www.googleapis.com` over `https` on port 443.

The first fetch reads everything, later ones only what changed (`syncToken`). When Google says the marker is too old (`410`), the calendar is read in full again, and replaced only then. "Too many requests" makes the account wait: 1 minute, then twice as long each time, at most 6 hours, or what Google names. A refused or ended access shows "Sign in again" and stops the tries. Access tokens are never stored.

Of each event: start, end, repeat rules and changed dates, title, place and the link to it in Google Calendar. Not the description, the guests (only your own answer) or attachments. Invitations you declined are not shown, also single declined dates of a series; a date you accepted of a declined series shows. Cancelled events and "working location" entries are not shown. Calendars you only see as free or busy are left out.

## What is asked of Apple

`PROPFIND` and `REPORT` only; the code cannot make another request, and a test checks what arrives. A calendar whose change marker (`getctag`) is the same is not read. Otherwise the version of every event is listed, and only new and changed ones are read. Reminder lists are left out.

A fetch that fails removes nothing: an unreadable, cut off or too large answer never takes appointments away. What a broken fetch had read before is kept, and the next one goes on from there. A refused password stops the tries until it is entered again.

## What is kept

For each Apple event: start, length, repeat rules with their exceptions, title, place and link. Not the description, guests or attachments. Each appointment is placed on days when a page is shown, in the time zone under Settings:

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
- A fetch has no time limit of its own. Each request has 30 seconds, and the number of requests is bounded.
- "This and all later dates" changes written as `RANGE=THISANDFUTURE` change only that date. Apple splits the series instead.
- A time zone a calendar defines itself, under a name nothing else knows, is taken at its winter offset.
- Upcoming shows appointments of the next 60 days. The calendar shows any time.

## Other sources

An account has a `source` (`apple` or `google`). Appointments from email use the same kind of record but are kept apart; see [mail.md](mail.md). An invitation whose identifier (UID) a linked calendar has is shown from the calendar.

## Trying it without Apple or Google

```sh
cargo run -p todo-hub-calendars --features test-server --example fake-caldav -- invented-words
```

It serves invented calendars on `127.0.0.1:20192` for `first@example.com` and `second@example.com`, with the password given on the command line. A program built with the Cargo feature `test-server` (`cargo run -p todo-hub-server --features test-server --bin todo-hub`) talks to it instead of Apple when `TODOHUB_TEST_CALDAV_URL` is set. Released builds do not have the feature, so no setting can point them elsewhere; CI checks the image for it.

For Google, with a client ID and secret you make up:

```sh
cargo run -p todo-hub-calendars --features test-server --example fake-google -- my-client my-secret
```

It listens on `127.0.0.1:20193`, and its sign-in agrees at once for `first@example.com` and `second@example.com` in turn. A build with `test-server` talks to it when `TODOHUB_TEST_GOOGLE_URL` is set. CI checks that the released image has neither variable.
