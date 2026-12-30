# Email

ToDo-Hub reads mailboxes at Google (Gmail) and Apple (iCloud Mail) to find appointments. It only reads.

## What it can do at the mail server

Sign in, open a folder read only (`EXAMINE`), search it, fetch a mail without marking it as read (`BODY.PEEK`), sign out. There is no command in the program that changes, moves, deletes or sends a mail, and a test fails on any other command. It connects only to `imap.gmail.com` and `imap.mail.me.com`, port 993, over TLS with the certificate checked.

## Linking a mailbox

On Accounts, choose "Add mailbox". It needs an **app password**, not your normal password.

- **Google:** turn on 2-Step Verification, then open <https://myaccount.google.com/apppasswords> and make one. Work and school accounts may block app passwords, and so does Advanced Protection. Google cancels app passwords when you change your password. Google advises against app passwords where a program can use "Sign in with Google"; reading mail that way would need an app that Google has reviewed, so ToDo-Hub uses an app password.
- **Apple:** turn on two-factor authentication, sign in at account.apple.com, open Sign-In and Security, then App-Specific Passwords. Use your iCloud Mail address.

A Google calendar sign-in does not give access to mail. An Apple password saved for calendars is used for mail only after you choose "Turn on" for that account.

The password is sealed with the server's `signin.key`. It is never shown again, logged or synced.

"Turn off" stops reading and keeps what was found. "Remove email" deletes the password and what was found in that mailbox, also on connected PCs. Up to 10 mailboxes.

## Who reads

The server, when there is one; a connected Windows app gets the finds with sync. Without a server, the app reads. It checks every 15 minutes and when you choose "Fetch now".

The first check looks 90 days back, in the inbox. Both are under Settings, on the computer that reads. After that only new mail is read, also when the server numbers its mail anew. Looking further back than before reads that far again. One check reads up to 2,000 mails of a folder, the next one goes on.

## What is found

Added without asking:

- Calendar invitations (`text/calendar` and `.ics` files).
- Booking data in the mail (schema.org, as JSON-LD or microdata): flights, trains, buses, boats, hotels, rental cars, restaurants and events.

An invitation that a linked calendar already has is not shown twice; the calendar's own appointment shows.

Waiting on the Review screen:

- A date in ordinary text, in English, from a mail written to a person (not a newsletter). Nothing becomes an appointment without a click, and an ignored find does not come back.

"Added automatically" on the same screen lists the last 7 days, with "Remove".

A decision made on one device counts on all of them.

## Mail is not trusted

Anybody can send a mail.

- A later mail changes or cancels an appointment only if it has the same identifier, a newer version and the same organizer, and comes from the same sender. Otherwise it waits on the Review screen, marked "Changes" or "Cancels". The sender is what the mail says it is: a forged sender address that your provider lets through passes this check.
- A mail never changes an appointment from a linked calendar, or one from another mailbox.
- To keep calendar spam out, one sender adds at most 20 coming appointments on their own, and all senders of a mailbox together at most 100. What is beyond that waits for review: at most 10 per sender and 200 per mailbox. Of one mailbox at most 1,000 finds are kept; past ones make room for new ones. Gmail's and iCloud's spam folders are not read unless you list them under Settings.
- Of a mail, only the first 2 MB are read, with limits on parts, nesting, repeats, finds per mail and time.
- Text from a mail is shown as text. Nothing is loaded from the network because of a mail. A link is offered only if it is `http` or `https`, with the host it leads to.

## What is stored

The appointment, the sender, the subject and the message ID. Never the mail or any other text of it. Subjects and senders are not written to the log.

## Trying it without Google or Apple

```sh
cargo run -p todo-hub-mail --features test-server --example fake-imap -- invented-words
```

It serves invented mail on `127.0.0.1:20194` without TLS. A program built with the Cargo feature `test-server` talks to it when `TODOHUB_TEST_IMAP` is set to that address. Released builds do not have the feature; CI checks the image for it.
