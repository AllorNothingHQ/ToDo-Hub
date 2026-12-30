//! The read-only CalDAV client. The only requests it can make are the two in [`Method`].

use std::fmt;
use std::time::Duration;

use http::Uri;
use roxmltree::{Document, Node, ParsingOptions};

use crate::rules::{Rules, origin};

const REQUEST_LIMIT: Duration = Duration::from_secs(30);
const ANSWER_LIMIT: u64 = 16 * 1024 * 1024;
const REDIRECTS: usize = 5;
/// An answer nested deeper than this is not a calendar server's.
const MAX_DEPTH: usize = 40;
const MAX_NODES: u32 = 500_000;

pub(crate) const DAV: &str = "DAV:";
pub(crate) const CALDAV: &str = "urn:ietf:params:xml:ns:caldav";
pub(crate) const CALSERVER: &str = "http://calendarserver.org/ns/";

/// The request kinds that exist. Both only read.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Method {
    Propfind,
    Report,
}

impl Method {
    fn name(self) -> &'static str {
        match self {
            Self::Propfind => "PROPFIND",
            Self::Report => "REPORT",
        }
    }
}

/// Why a fetch did not work, in words for the person. Never holds an address or a password.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Refused,
    Unreachable,
    Status(u16),
    Answer,
    Foreign,
    TooLarge,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused => f.write_str(
                "Apple refused the password. Make a new app-specific password and add the account again.",
            ),
            Self::Unreachable => f.write_str(
                "Apple's calendar server cannot be reached. ToDo-Hub tries again later.",
            ),
            Self::Status(code) => write!(
                f,
                "Apple's calendar server answered with error {code}. ToDo-Hub tries again later."
            ),
            Self::Answer => f.write_str(
                "The calendar server's answer could not be read. ToDo-Hub tries again later.",
            ),
            Self::Foreign => f.write_str(
                "The calendar server pointed to an address that is not Apple's. Nothing was sent there.",
            ),
            Self::TooLarge => {
                f.write_str("The calendars are larger than ToDo-Hub reads. Nothing was changed.")
            }
        }
    }
}

impl std::error::Error for Error {}

/// One account's connection.
pub struct Client {
    pub(crate) rules: Rules,
    authorization: String,
    agent: ureq::Agent,
}

impl Client {
    pub fn new(rules: Rules, address: &str, password: &str) -> Self {
        let secret = format!("{address}:{password}");
        let agent = ureq::Agent::config_builder()
            // Followed by hand, so that each address is checked before the password goes there.
            .max_redirects(0)
            .max_redirects_will_error(false)
            .http_status_as_error(false)
            .allow_non_standard_methods(true)
            .proxy(None)
            .timeout_global(Some(REQUEST_LIMIT))
            .user_agent("ToDo-Hub")
            .build()
            .into();
        Self {
            rules,
            authorization: format!("Basic {}", data_encoding::BASE64.encode(secret.as_bytes())),
            agent,
        }
    }

    /// The full address of an `href` an answer from `from` gave, if the password may go there.
    pub(crate) fn resolve(&self, from: &str, href: &str) -> Result<String, Error> {
        let href = href.trim();
        let address = if href.contains("://") {
            href.to_owned()
        } else if href.starts_with("//") || href.is_empty() {
            return Err(Error::Foreign);
        } else {
            let base = from
                .parse::<Uri>()
                .ok()
                .and_then(|uri| origin(&uri))
                .ok_or(Error::Answer)?;
            if href.starts_with('/') {
                format!("{base}{href}")
            } else {
                let folder = from.rfind('/').map_or(from, |at| &from[..=at]);
                format!("{folder}{href}")
            }
        };
        if self.rules.allows(&address) {
            Ok(address)
        } else {
            Err(Error::Foreign)
        }
    }

    /// Sends one request and returns where it was answered and the XML.
    pub(crate) fn ask(
        &self,
        method: Method,
        address: &str,
        depth: u8,
        body: &str,
    ) -> Result<(String, String), Error> {
        let mut address = address.to_owned();
        for _ in 0..=REDIRECTS {
            if !self.rules.allows(&address) {
                return Err(Error::Foreign);
            }
            let request = http::Request::builder()
                .method(method.name())
                .uri(&address)
                .header("Authorization", &self.authorization)
                .header("Depth", depth.to_string())
                .header("Content-Type", "application/xml; charset=utf-8")
                .body(body.to_owned())
                .map_err(|_| Error::Answer)?;
            let mut response = self.agent.run(request).map_err(|_| Error::Unreachable)?;
            match response.status().as_u16() {
                207 => {
                    let text = response
                        .body_mut()
                        .with_config()
                        .limit(ANSWER_LIMIT)
                        .read_to_string()
                        .map_err(|error| match error {
                            ureq::Error::BodyExceedsLimit(_) => Error::TooLarge,
                            _ => Error::Answer,
                        })?;
                    return Ok((address, text));
                }
                301 | 302 | 307 | 308 => {
                    let to = response
                        .headers()
                        .get("location")
                        .and_then(|value| value.to_str().ok())
                        .ok_or(Error::Answer)?;
                    address = self.resolve(&address, to)?;
                }
                401 => return Err(Error::Refused),
                200..=300 => return Err(Error::Answer),
                code => return Err(Error::Status(code)),
            }
        }
        Err(Error::Answer)
    }
}

/// Where a tag that starts `rest` ends: the first `>` outside quotes.
fn tag_end(rest: &str) -> Option<usize> {
    let mut quote = None;
    rest.bytes().position(|byte| {
        match quote {
            Some(open) if byte == open => quote = None,
            Some(_) => {}
            None if byte == b'"' || byte == b'\'' => quote = Some(byte),
            None => return byte == b'>',
        }
        false
    })
}

/// Refuses what would make the parser recurse without end.
fn shallow(text: &str) -> bool {
    let mut depth = 0usize;
    let mut rest = text;
    while let Some(at) = rest.find('<') {
        rest = &rest[at..];
        // What holds no elements is skipped whole, whatever it looks like inside.
        let skipped = [("<![CDATA[", "]]>"), ("<!--", "-->"), ("<?", "?>")]
            .iter()
            .find_map(|(open, close)| Some((rest.strip_prefix(open)?, close)));
        if let Some((inside, close)) = skipped {
            rest = inside
                .find(close)
                .map_or("", |end| &inside[end + close.len()..]);
            continue;
        }
        let Some(end) = tag_end(rest) else {
            break;
        };
        let tag = &rest[..=end];
        if tag.starts_with("</") {
            depth = depth.saturating_sub(1);
        } else if !tag.starts_with("<!") && !tag.ends_with("/>") {
            depth += 1;
            if depth > MAX_DEPTH {
                return false;
            }
        }
        rest = &rest[end + 1..];
    }
    true
}

/// Parses a `multistatus` answer and hands each `response` to `each`.
pub(crate) fn responses(
    xml: &str,
    mut each: impl FnMut(Node<'_, '_>) -> Result<(), Error>,
) -> Result<(), Error> {
    if !shallow(xml) {
        return Err(Error::Answer);
    }
    let options = ParsingOptions {
        nodes_limit: MAX_NODES,
        ..ParsingOptions::default()
    };
    let document = Document::parse_with_options(xml, options).map_err(|_| Error::Answer)?;
    let root = document.root_element();
    if !root.has_tag_name((DAV, "multistatus")) {
        return Err(Error::Answer);
    }
    for node in root
        .children()
        .filter(|n| n.has_tag_name((DAV, "response")))
    {
        each(node)?;
    }
    Ok(())
}

pub(crate) fn child<'a, 'input>(
    node: Node<'a, 'input>,
    namespace: &str,
    name: &str,
) -> Option<Node<'a, 'input>> {
    node.children().find(|n| n.has_tag_name((namespace, name)))
}

/// The property of a response, from the part the server answered with success.
pub(crate) fn prop<'a, 'input>(
    response: Node<'a, 'input>,
    namespace: &str,
    name: &str,
) -> Option<Node<'a, 'input>> {
    response
        .children()
        .filter(|n| n.has_tag_name((DAV, "propstat")))
        .filter(|n| status_of(*n).is_none_or(|status| status == 200))
        .filter_map(|n| child(n, DAV, "prop"))
        .find_map(|n| child(n, namespace, name))
}

/// The number of `HTTP/1.1 200 OK`.
pub(crate) fn status_of(node: Node<'_, '_>) -> Option<u16> {
    child(node, DAV, "status")?
        .text()?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

pub(crate) fn text_of(node: Node<'_, '_>) -> String {
    node.children().filter_map(|n| n.text()).collect::<String>()
}

pub(crate) fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
