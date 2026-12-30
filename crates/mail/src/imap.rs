//! The part of IMAP ToDo-Hub speaks. The commands are a closed list: it can sign in, open a
//! folder read only, search it and fetch without marking. Nothing in it can change, move, delete
//! or send a mail.

use std::io::{BufRead, BufReader, Read as _, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};

use jiff::Timestamp;
use jiff::tz::TimeZone;
#[cfg(feature = "test-server")]
use rustls::pki_types::CertificateDer;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

const PORT: u16 = 993;
const CONNECT: Duration = Duration::from_secs(20);
const QUIET: Duration = Duration::from_secs(30);
/// One run of one mailbox, whatever the server does.
const SESSION: Duration = Duration::from_secs(10 * 60);
/// Bytes of one mail that are read. What a longer one holds after them is not looked at.
pub const FETCH_LIMIT: usize = 2 * 1024 * 1024;
const MAX_LINE: usize = 64 * 1024;
/// One answer: a search of a very full folder is the longest.
const MAX_ANSWER: usize = 4 * 1024 * 1024;
/// Mails read in one run of one folder. The next run goes on.
const MAX_MAILS: usize = 2000;
/// Mails after which what was found is kept.
const CHUNK: usize = 20;
/// Mails looked for again, before the last look, when the server renumbered them.
const OVERLAP_DAYS: i64 = 2;

/// Whose mail server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Google,
    Apple,
}

impl Source {
    pub fn parse(word: &str) -> Option<Self> {
        match word {
            "google" => Some(Self::Google),
            "apple" => Some(Self::Apple),
            _ => None,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::Apple => "apple",
        }
    }

    pub fn host(self) -> &'static str {
        match self {
            Self::Google => "imap.gmail.com",
            Self::Apple => "imap.mail.me.com",
        }
    }
}

/// Why a mailbox was not read. The words hold nothing of the mail or the password.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The server does not take the sign-in.
    Refused,
    /// Not reached, or the connection broke off.
    Unreachable,
    /// The server's certificate is not good.
    Certificate,
    /// The server asks to wait.
    Busy,
    /// The folder is not there.
    NoFolder,
    /// An answer that makes no sense.
    Answer,
    /// Address or password cannot be sent.
    Unusable,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Refused => {
                "The mail server does not take the sign-in. Check the address and make a new app password."
            }
            Self::Unreachable => "The mail server is not reachable. ToDo-Hub tries again.",
            Self::Certificate => {
                "The mail server's certificate is not right, so nothing was sent to it."
            }
            Self::Busy => "The mail server is asking to wait. ToDo-Hub tries again later.",
            Self::NoFolder => "A folder under Settings is not in this mailbox.",
            Self::Answer => "The mail server gave an answer ToDo-Hub does not understand.",
            Self::Unusable => "Enter the email address and the app password.",
        })
    }
}

impl std::error::Error for Error {}

/// Where mail servers are. Only a test build can be pointed elsewhere.
#[derive(Debug, Clone, Default)]
pub struct Rules {
    #[cfg(feature = "test-server")]
    test: Option<Test>,
}

#[cfg(feature = "test-server")]
#[derive(Debug, Clone)]
struct Test {
    address: SocketAddr,
    /// TLS with these roots and this name, or none.
    tls: Option<(Vec<CertificateDer<'static>>, String)>,
}

impl Rules {
    /// `TODOHUB_TEST_IMAP` in a test build, as `127.0.0.1:143`, without TLS.
    pub fn from_env() -> Self {
        #[cfg(feature = "test-server")]
        if let Some(address) = std::env::var("TODOHUB_TEST_IMAP")
            .ok()
            .and_then(|text| text.parse().ok())
        {
            return Self::test(address);
        }
        Self::default()
    }

    #[cfg(feature = "test-server")]
    pub fn test(address: SocketAddr) -> Self {
        Self {
            test: Some(Test { address, tls: None }),
        }
    }

    #[cfg(feature = "test-server")]
    pub fn test_tls(address: SocketAddr, roots: Vec<CertificateDer<'static>>, name: &str) -> Self {
        Self {
            test: Some(Test {
                address,
                tls: Some((roots, name.to_owned())),
            }),
        }
    }
}

trait Stream: std::io::Read + Write + Send {}
impl<T: std::io::Read + Write + Send> Stream for T {}

fn connect_tcp(address: SocketAddr) -> Result<TcpStream, Error> {
    let stream = TcpStream::connect_timeout(&address, CONNECT).map_err(|_| Error::Unreachable)?;
    stream
        .set_read_timeout(Some(QUIET))
        .and_then(|()| stream.set_write_timeout(Some(QUIET)))
        .map_err(|_| Error::Unreachable)?;
    Ok(stream)
}

fn tls(tcp: TcpStream, name: &str, roots: RootCertStore) -> Result<Box<dyn Stream>, Error> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| Error::Certificate)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = ServerName::try_from(name.to_owned()).map_err(|_| Error::Certificate)?;
    let mut connection =
        ClientConnection::new(Arc::new(config), name).map_err(|_| Error::Certificate)?;
    let mut tcp = tcp;
    // The certificate is checked before anything is sent.
    while connection.is_handshaking() {
        connection.complete_io(&mut tcp).map_err(|error| {
            if error.kind() == std::io::ErrorKind::InvalidData {
                Error::Certificate
            } else {
                Error::Unreachable
            }
        })?;
    }
    Ok(Box::new(StreamOwned::new(connection, tcp)))
}

fn open(source: Source, rules: &Rules) -> Result<Box<dyn Stream>, Error> {
    let _ = rules;
    #[cfg(feature = "test-server")]
    if let Some(test) = &rules.test {
        let tcp = connect_tcp(test.address)?;
        let Some((certificates, name)) = &test.tls else {
            return Ok(Box::new(tcp));
        };
        let mut roots = RootCertStore::empty();
        for certificate in certificates {
            roots
                .add(certificate.clone())
                .map_err(|_| Error::Certificate)?;
        }
        return tls(tcp, name, roots);
    }
    let addresses = (source.host(), PORT)
        .to_socket_addrs()
        .map_err(|_| Error::Unreachable)?;
    let mut tcp = Err(Error::Unreachable);
    for address in addresses.take(4) {
        tcp = connect_tcp(address);
        if tcp.is_ok() {
            break;
        }
    }
    let roots = RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    tls(tcp?, source.host(), roots)
}

/// Everything that can be asked of a mail server.
enum Command<'a> {
    Login(&'a str, &'a str),
    /// Opens a folder read only.
    Examine(&'a str),
    SearchSince(jiff::civil::Date),
    SearchFrom(u32),
    /// The first bytes of one mail, without marking it as read.
    Fetch(u32),
    Logout,
}

/// A text as IMAP quotes it. Only plain printable ASCII is sent.
fn quoted(text: &str) -> Result<String, Error> {
    if text.is_empty() || text.len() > 254 || !text.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        return Err(Error::Unusable);
    }
    Ok(format!(
        "\"{}\"",
        text.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

impl Command<'_> {
    fn words(&self) -> Result<String, Error> {
        const MONTHS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        Ok(match self {
            Self::Login(user, password) => format!("LOGIN {} {}", quoted(user)?, quoted(password)?),
            Self::Examine(folder) => format!("EXAMINE {}", quoted(folder)?),
            Self::SearchSince(day) => format!(
                "UID SEARCH SINCE {}-{}-{}",
                day.day(),
                MONTHS[usize::try_from(day.month() - 1).unwrap_or(0)],
                day.year()
            ),
            Self::SearchFrom(uid) => format!("UID SEARCH UID {uid}:*"),
            Self::Fetch(uid) => {
                format!("UID FETCH {uid} (UID BODY.PEEK[]<0.{FETCH_LIMIT}>)")
            }
            Self::Logout => "LOGOUT".to_owned(),
        })
    }
}

/// One untagged line of an answer, with the data that came in it.
struct Untagged {
    line: String,
    data: Option<Vec<u8>>,
}

pub struct Session {
    stream: BufReader<Box<dyn Stream>>,
    sent: u32,
    until: Instant,
}

impl Session {
    /// Signs in. An Apple mailbox is often known by the name before the `@` only.
    pub fn open(
        source: Source,
        address: &str,
        password: &str,
        rules: &Rules,
    ) -> Result<Self, Error> {
        let session = Self::sign_in(source, address, password, rules);
        let icloud = ["@icloud.com", "@me.com", "@mac.com"];
        match (session, address.split_once('@')) {
            (Err(Error::Refused), Some((name, _)))
                if source == Source::Apple
                    && icloud
                        .iter()
                        .any(|end| address.to_lowercase().ends_with(end)) =>
            {
                Self::sign_in(source, name, password, rules)
            }
            (session, _) => session,
        }
    }

    fn sign_in(source: Source, user: &str, password: &str, rules: &Rules) -> Result<Self, Error> {
        // Checked before anything is connected.
        let login = Command::Login(user, password);
        login.words()?;
        let mut session = Self {
            stream: BufReader::new(open(source, rules)?),
            sent: 0,
            until: Instant::now() + SESSION,
        };
        let greeting = session.line()?;
        if !greeting.starts_with("* OK") {
            return Err(if greeting.starts_with("* BYE") {
                Error::Busy
            } else {
                Error::Answer
            });
        }
        session.run(&login)?;
        Ok(session)
    }

    fn line(&mut self) -> Result<String, Error> {
        if Instant::now() > self.until {
            return Err(Error::Unreachable);
        }
        let mut line = Vec::new();
        let read = (&mut self.stream)
            .take(MAX_LINE as u64 + 1)
            .read_until(b'\n', &mut line)
            .map_err(|_| Error::Unreachable)?;
        if read == 0 || !line.ends_with(b"\n") {
            return Err(if read > MAX_LINE {
                Error::Answer
            } else {
                Error::Unreachable
            });
        }
        while line.last().is_some_and(|b| matches!(b, b'\r' | b'\n')) {
            line.pop();
        }
        Ok(String::from_utf8_lossy(&line).into_owned())
    }

    fn literal(&mut self, length: usize) -> Result<Vec<u8>, Error> {
        let mut data = vec![0; length];
        let mut filled = 0;
        while filled < length {
            if Instant::now() > self.until {
                return Err(Error::Unreachable);
            }
            let read = self
                .stream
                .read(&mut data[filled..])
                .map_err(|_| Error::Unreachable)?;
            if read == 0 {
                return Err(Error::Unreachable);
            }
            filled += read;
        }
        Ok(data)
    }

    fn run(&mut self, command: &Command<'_>) -> Result<Vec<Untagged>, Error> {
        self.sent += 1;
        let tag = format!("t{}", self.sent);
        let words = format!("{tag} {}\r\n", command.words()?);
        let stream = self.stream.get_mut();
        stream
            .write_all(words.as_bytes())
            .and_then(|()| stream.flush())
            .map_err(|_| Error::Unreachable)?;
        let mut answer = Vec::new();
        let mut size = 0_usize;
        loop {
            let mut line = self.line()?;
            let mut data = None;
            // A literal: `{n}` ends the line, n bytes follow, then the line goes on.
            while let Some(length) = line
                .strip_suffix('}')
                .and_then(|rest| rest.rsplit_once('{'))
                .and_then(|(_, number)| number.parse::<usize>().ok())
            {
                size = size.saturating_add(length);
                if length > FETCH_LIMIT || size > MAX_ANSWER {
                    return Err(Error::Answer);
                }
                data = Some(self.literal(length)?);
                let rest = self.line()?;
                line.truncate(line.rfind('{').unwrap_or(0));
                line.push_str(&rest);
                if line.len() > MAX_LINE {
                    return Err(Error::Answer);
                }
            }
            if let Some(status) = line
                .strip_prefix(&tag)
                .and_then(|rest| rest.strip_prefix(' '))
            {
                return done(command, status).map(|()| answer);
            }
            if line.starts_with("* BYE") && !matches!(command, Command::Logout) {
                return Err(Error::Busy);
            }
            size += line.len() + 64;
            if size > MAX_ANSWER {
                return Err(Error::Answer);
            }
            answer.push(Untagged { line, data });
        }
    }

    /// The folder's numbering and the number its next mail gets.
    fn examine(&mut self, folder: &str) -> Result<(u32, u32), Error> {
        let answer = self.run(&Command::Examine(folder))?;
        let value = |name: &str| {
            answer.iter().find_map(|untagged| {
                let (_, rest) = untagged.line.split_once(name)?;
                rest.trim_start()
                    .split(|c: char| !c.is_ascii_digit())
                    .next()?
                    .parse::<u32>()
                    .ok()
            })
        };
        Ok((
            value("[UIDVALIDITY ").ok_or(Error::Answer)?,
            value("[UIDNEXT ").unwrap_or(1),
        ))
    }

    fn search(&mut self, command: &Command<'_>) -> Result<Vec<u32>, Error> {
        let answer = self.run(command)?;
        let mut found: Vec<u32> = answer
            .iter()
            .filter_map(|untagged| untagged.line.strip_prefix("* SEARCH"))
            .flat_map(str::split_ascii_whitespace)
            .filter_map(|number| number.parse().ok())
            .collect();
        found.sort_unstable();
        found.dedup();
        Ok(found)
    }

    /// The mail, or `None` if it is gone meanwhile.
    fn fetch(&mut self, uid: u32) -> Result<Option<Vec<u8>>, Error> {
        let answer = self.run(&Command::Fetch(uid))?;
        let wanted = format!("UID {uid}");
        Ok(answer.into_iter().find_map(|untagged| {
            let ours = untagged.line.match_indices(&wanted).any(|(at, _)| {
                !untagged.line[at + wanted.len()..].starts_with(|c: char| c.is_ascii_digit())
            });
            untagged.data.filter(|_| ours)
        }))
    }

    pub fn logout(mut self) {
        let _ = self.run(&Command::Logout);
    }
}

fn done(command: &Command<'_>, status: &str) -> Result<(), Error> {
    let upper = status.to_ascii_uppercase();
    if upper.starts_with("OK") {
        return Ok(());
    }
    let waits = [
        "[UNAVAILABLE]",
        "[LIMIT]",
        "[INUSE]",
        "TOO MANY",
        "TRY AGAIN",
    ];
    if waits.iter().any(|word| upper.contains(word)) {
        return Err(Error::Busy);
    }
    Err(match command {
        Command::Login(..) if upper.starts_with("NO") => Error::Refused,
        Command::Examine(_) if upper.starts_with("NO") => Error::NoFolder,
        _ => Error::Answer,
    })
}

/// How far one folder was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub validity: u32,
    pub last_uid: u32,
    /// The first look back it was read with.
    pub days: u32,
    /// Milliseconds since 1970.
    pub checked_at: i64,
}

fn days_before(now: i64, days: i64) -> jiff::civil::Date {
    Timestamp::from_millisecond(now.saturating_sub(days.saturating_mul(86_400_000)))
        .unwrap_or(Timestamp::UNIX_EPOCH)
        .to_zoned(TimeZone::UTC)
        .date()
}

/// Reads what is new in one folder, oldest first, a few mails at a time. `take` gets each few with
/// the cursor to keep once they are dealt with, and stops the reading with `false`.
pub fn read_folder(
    session: &mut Session,
    folder: &str,
    known: Option<Cursor>,
    days: u32,
    now: i64,
    take: &mut dyn FnMut(Vec<Vec<u8>>, Cursor) -> bool,
) -> Result<(), Error> {
    let (validity, next) = session.examine(folder)?;
    let days = days.clamp(1, 3650);
    // Looking further back than before reads that far again.
    let known = known.filter(|cursor| cursor.days >= days);
    let (search, after) = match known {
        Some(cursor) if cursor.validity == validity => (
            Command::SearchFrom(cursor.last_uid.saturating_add(1)),
            cursor.last_uid,
        ),
        // The server numbered its mails anew: only what arrived since the last look.
        Some(cursor) => {
            let since = (now.saturating_sub(cursor.checked_at) / 86_400_000 + OVERLAP_DAYS)
                .clamp(0, days.into());
            (Command::SearchSince(days_before(now, since)), 0)
        }
        None => (Command::SearchSince(days_before(now, days.into())), 0),
    };
    let mut uids = session.search(&search)?;
    // `n:*` names the last mail even when it is older than n.
    uids.retain(|uid| *uid > after);
    let cut = uids.len() > MAX_MAILS;
    uids.truncate(MAX_MAILS);
    let cursor = |last_uid| Cursor {
        validity,
        last_uid,
        days,
        checked_at: now,
    };
    let mut read = after;
    for chunk in uids.chunks(CHUNK) {
        let mut mails = Vec::new();
        for uid in chunk {
            mails.extend(session.fetch(*uid)?);
            read = *uid;
        }
        if !take(mails, cursor(read)) {
            return Ok(());
        }
    }
    if !cut {
        take(Vec::new(), cursor(read.max(next.saturating_sub(1))));
    }
    Ok(())
}
