//! An IMAP server with invented mail, for tests and trials. It does change a mailbox when asked
//! to, so that a test can show that ToDo-Hub never asked.

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{BuildHasher, RandomState};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, Mutex, PoisonError};

use jiff::civil::Date;
use jiff::{Span, Zoned};

/// How the server answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Good,
    /// The connection is closed at once.
    Down,
    /// The answer to a fetch is not one.
    Nonsense,
    /// A fetch announces more data than anyone would send.
    Huge,
    /// The sign-in is turned away for now.
    Busy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    pub uid: u32,
    pub raw: Vec<u8>,
    pub flags: BTreeSet<String>,
    pub day: Date,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub validity: u32,
    pub next: u32,
    pub mails: Vec<Stored>,
}

#[derive(Default)]
struct Data {
    /// Address to password.
    accounts: BTreeMap<String, String>,
    folders: BTreeMap<(String, String), Folder>,
    commands: Vec<String>,
    mode: Mode,
}

#[derive(Clone)]
pub struct Fake {
    data: Arc<Mutex<Data>>,
    pub address: SocketAddr,
}

fn lock(data: &Mutex<Data>) -> std::sync::MutexGuard<'_, Data> {
    data.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Fake {
    pub fn start() -> Self {
        Self::listen("127.0.0.1:0", None)
    }

    pub fn start_tls(config: Arc<rustls::ServerConfig>) -> Self {
        Self::listen("127.0.0.1:0", Some(config))
    }

    pub fn listen(at: &str, tls: Option<Arc<rustls::ServerConfig>>) -> Self {
        let listener = TcpListener::bind(at).expect("no free port");
        let fake = Self {
            data: Arc::default(),
            address: listener.local_addr().expect("no address"),
        };
        let server = fake.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let server = server.clone();
                let tls = tls.clone();
                std::thread::spawn(move || match tls {
                    Some(config) => {
                        if let Ok(connection) = rustls::ServerConnection::new(config) {
                            server.serve(rustls::StreamOwned::new(connection, stream));
                        }
                    }
                    None => server.serve(stream),
                });
            }
        });
        fake
    }

    pub fn account(&self, address: &str, password: &str) {
        let mut data = lock(&self.data);
        data.accounts
            .insert(address.to_owned(), password.to_owned());
        data.folders
            .entry((address.to_owned(), "INBOX".to_owned()))
            .or_insert(Folder {
                validity: 1,
                next: 1,
                mails: Vec::new(),
            });
    }

    pub fn mode(&self, mode: Mode) {
        lock(&self.data).mode = mode;
    }

    /// Puts a mail into a folder as it arrived `days_ago`, unread.
    pub fn put_in(&self, address: &str, folder: &str, raw: &str, days_ago: i64) {
        let day = Zoned::now()
            .date()
            .checked_sub(Span::new().days(days_ago))
            .expect("a date");
        let mut data = lock(&self.data);
        let folder = data
            .folders
            .entry((address.to_owned(), folder.to_owned()))
            .or_insert(Folder {
                validity: 1,
                next: 1,
                mails: Vec::new(),
            });
        folder.mails.push(Stored {
            uid: folder.next,
            raw: raw.as_bytes().to_vec(),
            flags: BTreeSet::new(),
            day,
        });
        folder.next += 1;
    }

    pub fn put(&self, address: &str, raw: &str) {
        self.put_in(address, "INBOX", raw, 0);
    }

    /// Numbers every mail of an inbox anew, as servers sometimes do.
    pub fn renumber(&self, address: &str) {
        let mut data = lock(&self.data);
        if let Some(folder) = data
            .folders
            .get_mut(&(address.to_owned(), "INBOX".to_owned()))
        {
            folder.validity += 1;
            let mut next = 1;
            for mail in &mut folder.mails {
                mail.uid = next;
                next += 1;
            }
            folder.next = next;
        }
    }

    /// Every folder of every mailbox, as it is.
    pub fn mailboxes(&self) -> BTreeMap<(String, String), Folder> {
        lock(&self.data).folders.clone()
    }

    /// Every command received, without its tag. Passwords are left out.
    pub fn commands(&self) -> Vec<String> {
        lock(&self.data).commands.clone()
    }

    fn serve(&self, stream: impl Read + Write) {
        let mut stream = BufReader::new(stream);
        if lock(&self.data).mode == Mode::Down {
            return;
        }
        let mut user: Option<String> = None;
        let mut folder: Option<String> = None;
        if send(&mut stream, "* OK invented mail\r\n").is_none() {
            return;
        }
        loop {
            let mut line = String::new();
            if stream.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            let line = line.trim_end();
            let (tag, command) = line.split_once(' ').unwrap_or((line, ""));
            let words: Vec<&str> = command.split(' ').collect();
            let name = words
                .first()
                .copied()
                .unwrap_or_default()
                .to_ascii_uppercase();
            let mode = {
                let mut data = lock(&self.data);
                let kept = if name == "LOGIN" { "LOGIN" } else { command };
                data.commands.push(kept.to_owned());
                data.mode
            };
            let answer = match name.as_str() {
                "LOGIN" => {
                    let quoted: Vec<&str> = command.split('"').collect();
                    let address = quoted.get(1).copied().unwrap_or_default();
                    let password = quoted.get(3).copied().unwrap_or_default();
                    let data = lock(&self.data);
                    if mode == Mode::Busy {
                        format!("{tag} NO [UNAVAILABLE] later\r\n")
                    } else if data.accounts.get(address).is_some_and(|p| p == password) {
                        user = Some(address.to_owned());
                        format!("{tag} OK\r\n")
                    } else {
                        format!("{tag} NO [AUTHENTICATIONFAILED] no\r\n")
                    }
                }
                "LOGOUT" => {
                    let _ = send(&mut stream, &format!("* BYE\r\n{tag} OK\r\n"));
                    return;
                }
                _ => {
                    let Some(user) = &user else {
                        let _ = send(&mut stream, &format!("{tag} BAD sign in first\r\n"));
                        continue;
                    };
                    let mut data = lock(&self.data);
                    match name.as_str() {
                        "EXAMINE" | "SELECT" => {
                            let wanted = command.split('"').nth(1).unwrap_or_default().to_owned();
                            match data.folders.get(&(user.clone(), wanted.clone())) {
                                Some(found) => {
                                    let text = format!(
                                        "* {} EXISTS\r\n* OK [UIDVALIDITY {}] x\r\n* OK [UIDNEXT {}] x\r\n{tag} OK\r\n",
                                        found.mails.len(),
                                        found.validity,
                                        found.next
                                    );
                                    folder = Some(wanted);
                                    text
                                }
                                None => format!("{tag} NO no such folder\r\n"),
                            }
                        }
                        _ => {
                            let found = folder
                                .clone()
                                .and_then(|f| data.folders.get_mut(&(user.clone(), f)));
                            match found {
                                Some(folder) => {
                                    let answer = in_folder(folder, &words, mode);
                                    drop(data);
                                    let mut bytes = answer;
                                    bytes.extend_from_slice(format!("{tag} OK\r\n").as_bytes());
                                    if stream.get_mut().write_all(&bytes).is_err() {
                                        return;
                                    }
                                    let _ = stream.get_mut().flush();
                                    continue;
                                }
                                None => format!("{tag} BAD no folder\r\n"),
                            }
                        }
                    }
                }
            };
            if send(&mut stream, &answer).is_none() {
                return;
            }
        }
    }
}

fn send(stream: &mut BufReader<impl Read + Write>, text: &str) -> Option<()> {
    stream.get_mut().write_all(text.as_bytes()).ok()?;
    stream.get_mut().flush().ok()
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// The untagged lines for a command about the open folder.
fn in_folder(folder: &mut Folder, words: &[&str], mode: Mode) -> Vec<u8> {
    let mut out = Vec::new();
    let word = |i: usize| words.get(i).copied().unwrap_or_default();
    let verb = if word(0) == "UID" { word(1) } else { word(0) };
    let at = if word(0) == "UID" { 2 } else { 1 };
    match verb.to_ascii_uppercase().as_str() {
        "SEARCH" => {
            let found: Vec<u32> = if word(at) == "SINCE" {
                let mut part = word(at + 1).split('-');
                let day = part.next().and_then(|d| d.parse().ok()).unwrap_or(1);
                let month = part.next().unwrap_or_default();
                let month = MONTHS.iter().position(|m| *m == month).unwrap_or(0);
                let year = part.next().and_then(|y| y.parse().ok()).unwrap_or(2000);
                let since =
                    Date::new(year, i8::try_from(month + 1).unwrap_or(1), day).expect("a date");
                folder
                    .mails
                    .iter()
                    .filter(|m| m.day >= since)
                    .map(|m| m.uid)
                    .collect()
            } else {
                let from: u32 = word(at + 1)
                    .trim_end_matches(":*")
                    .parse()
                    .unwrap_or(u32::MAX);
                let last = folder.mails.iter().map(|m| m.uid).max();
                // `n:*` always names the last mail.
                folder
                    .mails
                    .iter()
                    .map(|m| m.uid)
                    .filter(|uid| *uid >= from || Some(*uid) == last)
                    .collect()
            };
            out.extend_from_slice(b"* SEARCH");
            for uid in found {
                out.extend_from_slice(format!(" {uid}").as_bytes());
            }
            out.extend_from_slice(b"\r\n");
        }
        "FETCH" => {
            let uid: u32 = word(at).parse().unwrap_or(0);
            let items = words[at + 1..].join(" ");
            let marks = items.contains("BODY[") || items.contains("RFC822 ");
            for mail in folder.mails.iter_mut().filter(|m| m.uid == uid) {
                if marks {
                    mail.flags.insert("\\Seen".to_owned());
                }
                if mode == Mode::Nonsense {
                    out.extend_from_slice(b"* 1 FETCH (UID x BODY[] {nonsense}\r\n)\r\n");
                    continue;
                }
                let length = if mode == Mode::Huge {
                    999_999_999
                } else {
                    mail.raw.len()
                };
                out.extend_from_slice(
                    format!("* 1 FETCH (UID {uid} BODY[]<0> {{{length}}}\r\n").as_bytes(),
                );
                if mode != Mode::Huge {
                    out.extend_from_slice(&mail.raw);
                    out.extend_from_slice(b")\r\n");
                }
            }
        }
        "STORE" => {
            for mail in &mut folder.mails {
                mail.flags.insert("\\Changed".to_owned());
            }
        }
        "EXPUNGE" | "MOVE" => folder.mails.clear(),
        _ => {}
    }
    out
}

/// A date so many days from today, as `20270114`.
pub fn day(days: i64) -> Date {
    Zoned::now()
        .date()
        .checked_add(Span::new().days(days))
        .expect("a date")
}

fn headers(from: &str, subject: &str, id: &str) -> String {
    let now = Zoned::now().strftime("%a, %d %b %Y %H:%M:%S %z");
    format!(
        "From: {from}\r\nTo: you@example.com\r\nSubject: {subject}\r\nMessage-ID: <{id}@example.com>\r\nDate: {now}\r\nMIME-Version: 1.0\r\n"
    )
}

/// A mail with a calendar invitation. `method` is `REQUEST` or `CANCEL`.
pub fn invitation(
    from: &str,
    uid: &str,
    title: &str,
    days: i64,
    sequence: u32,
    method: &str,
) -> String {
    let on = day(days).strftime("%Y%m%d");
    let organizer = from
        .rsplit('<')
        .next()
        .unwrap_or(from)
        .trim_end_matches('>');
    let status = if method == "CANCEL" {
        "STATUS:CANCELLED\r\n"
    } else {
        ""
    };
    format!(
        "{}Content-Type: text/calendar; charset=utf-8; method={method}\r\n\r\nBEGIN:VCALENDAR\r\nMETHOD:{method}\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nSEQUENCE:{sequence}\r\nDTSTAMP:2027010{}T100000Z\r\nORGANIZER:mailto:{organizer}\r\nSUMMARY:{title}\r\nDTSTART:{on}T090000\r\nDTEND:{on}T100000\r\nLOCATION:Invented hall\r\n{status}END:VEVENT\r\nEND:VCALENDAR\r\n",
        headers(from, title, &format!("{uid}-{sequence}-{method}")),
        sequence % 9 + 1,
    )
}

fn page(from: &str, subject: &str, html: &str) -> String {
    format!(
        "{}Content-Type: text/html; charset=utf-8\r\n\r\n{html}\r\n",
        headers(from, subject, subject)
    )
}

/// A train booking as JSON-LD.
pub fn train(from: &str, number: &str, days: i64, clock: &str, status: &str) -> String {
    let on = day(days);
    page(
        from,
        &format!("Your ticket {number} {clock} {status}"),
        &format!(
            r#"<html><head><script type="application/ld+json">{{"@context":"http://schema.org","@type":"TrainReservation","reservationNumber":"{number}","reservationStatus":"http://schema.org/{status}","url":"https://rail.example.com/b/{number}","provider":{{"@type":"Organization","name":"Invented Rail"}},"reservationFor":{{"@type":"TrainTrip","departureStation":{{"name":"Northtown"}},"arrivalStation":{{"name":"Riverton"}},"departureTime":"{on}T{clock}:00","arrivalTime":"{on}T23:10:00"}}}}</script></head><body><p>Thank you.</p><img src="https://tracker.example.com/pixel.gif"></body></html>"#
        ),
    )
}

/// A hotel booking as microdata.
pub fn hotel(from: &str, number: &str, days: i64) -> String {
    let (start, end) = (day(days), day(days + 2));
    page(
        from,
        &format!("Booking {number}"),
        &format!(
            r#"<div itemscope itemtype="http://schema.org/LodgingReservation"><meta itemprop="reservationNumber" content="{number}"><div itemprop="reservationFor" itemscope itemtype="http://schema.org/LodgingBusiness"><span itemprop="name">Pension Quill</span></div><time itemprop="checkinTime" datetime="{start}T15:00:00">arrive</time><time itemprop="checkoutTime" datetime="{end}T11:00:00">leave</time><a itemprop="url" href="javascript:alert(1)">manage</a></div>"#
        ),
    )
}

/// An ordinary mail.
pub fn letter(from: &str, subject: &str, body: &str) -> String {
    format!(
        "{}Content-Type: text/plain; charset=utf-8\r\n\r\n{body}\r\n",
        headers(from, subject, subject)
    )
}

/// The written form of a day, as `14 January`.
pub fn spoken(days: i64) -> String {
    day(days).strftime("%-d %B").to_string()
}

/// A password in the shape Apple gives them, new at every call, so that none is written down.
pub fn password() -> String {
    let random = RandomState::new();
    let groups: Vec<String> = (0..4u32)
        .map(|group| {
            let mut number = random.hash_one(group);
            (0..4)
                .map(|_| {
                    let letter = char::from(b'a' + (number % 26) as u8);
                    number /= 26;
                    letter
                })
                .collect()
        })
        .collect();
    groups.join("-")
}
