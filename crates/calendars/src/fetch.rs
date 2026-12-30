//! One look at one account: finds its calendars and reads what changed in them. A failure never
//! removes appointments: it gives no result, or only what had been read by then.

use std::collections::HashMap;

use http::Uri;

use crate::dav::{
    CALDAV, CALSERVER, Client, DAV, Error, Method, child, escape, prop, responses, status_of,
    text_of,
};
use crate::ics::{Record, parse};
use crate::ics;

pub const MAX_CALENDARS: usize = 50;
const MAX_LISTED: usize = 10_000;
const MAX_CHANGED: usize = 20_000;
const MAX_RESOURCE: usize = 256 * 1024;
const MAX_RECORD: usize = 64 * 1024;
/// All events of one look together, so that they can also be kept.
const MAX_BYTES: usize = 12 * 1024 * 1024;
const MAX_HREF: usize = 1000;
const PER_REQUEST: usize = 50;
const NAME_LIMIT: usize = 100;

/// What is already kept of one calendar.
#[derive(Debug, Clone, Default)]
pub struct Known {
    pub href: String,
    /// The server's sign that nothing in the calendar changed (`getctag`).
    pub marker: Option<String>,
    /// Each event's address and version.
    pub events: HashMap<String, String>,
    /// What is kept of them, for a source that sends changes to a series on their own.
    pub records: HashMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct Event {
    pub href: String,
    pub etag: String,
    /// Which appointment it is, as its invitations name it.
    pub uid: String,
    /// `None`: nothing to show from it.
    pub record: Option<Record>,
}

/// How far one calendar was read, which says what may be removed from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Read {
    /// Not looked into: `present` and `changed` are empty.
    Nothing,
    /// All of it: `present` is every event there is now.
    All,
    /// What changed since the marker: `removed` is what is gone.
    Changes,
    /// Some of it, before the fetch broke off: nothing is known to be gone.
    Part,
}

/// What one look at an account gave.
#[derive(Debug, Clone)]
pub struct Found<E = Error> {
    pub calendars: Vec<Fetched>,
    /// Why it broke off. `calendars` then holds what had been read by then.
    pub stopped: Option<E>,
}

#[derive(Debug, Clone)]
pub struct Fetched {
    /// The calendar's path on the server, which stays when Apple moves it to another host.
    pub href: String,
    pub name: String,
    pub marker: Option<String>,
    pub read: Read,
    pub present: Vec<String>,
    pub removed: Vec<String>,
    pub changed: Vec<Event>,
}

const PRINCIPAL: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:"><d:prop><d:current-user-principal/></d:prop></d:propfind>"#;
const HOME: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><c:calendar-home-set/></d:prop></d:propfind>"#;
const CALENDARS: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:s="http://calendarserver.org/ns/"><d:prop><d:resourcetype/><d:displayname/><s:getctag/><c:supported-calendar-component-set/></d:prop></d:propfind>"#;
const LIST: &str = r#"<?xml version="1.0" encoding="utf-8"?><c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:getetag/></d:prop><c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VEVENT"/></c:comp-filter></c:filter></c:calendar-query>"#;

fn path_of(address: &str) -> String {
    address
        .parse::<Uri>()
        .map(|uri| uri.path().to_owned())
        .unwrap_or_default()
}

/// The `href` inside one property of the only response.
fn link(
    client: &Client,
    from: &str,
    body: &str,
    namespace: &str,
    name: &str,
) -> Result<String, Error> {
    let (at, xml) = client.ask(Method::Propfind, from, 0, body)?;
    let mut href = None;
    responses(&xml, |response| {
        if let Some(node) = prop(response, namespace, name).and_then(|n| child(n, DAV, "href")) {
            href.get_or_insert(text_of(node));
        }
        Ok(())
    })?;
    client.resolve(&at, &href.ok_or(Error::Answer)?)
}

struct Listed {
    address: String,
    name: String,
    marker: Option<String>,
}

fn calendars(client: &Client) -> Result<Vec<Listed>, Error> {
    let base = client.rules.base.clone();
    let principal = link(client, &base, PRINCIPAL, DAV, "current-user-principal")?;
    let home = link(client, &principal, HOME, CALDAV, "calendar-home-set")?;
    let (at, xml) = client.ask(Method::Propfind, &home, 1, CALENDARS)?;
    let mut found = Vec::new();
    // Without the folder itself, the list is not the folder's.
    let mut whole = false;
    responses(&xml, |response| {
        // A list with a hole in it would remove the calendar that fell through.
        let kind = prop(response, DAV, "resourcetype").ok_or(Error::Answer)?;
        let address = child(response, DAV, "href").ok_or(Error::Answer)?;
        whole |= path_of(&client.resolve(&at, &text_of(address))?).trim_end_matches('/')
            == path_of(&at).trim_end_matches('/');
        let calendar = child(kind, CALDAV, "calendar").is_some();
        // Reminder lists are calendars too, but hold no appointments.
        let events = prop(response, CALDAV, "supported-calendar-component-set").is_none_or(|set| {
            set.children()
                .any(|c| c.attribute("name") == Some("VEVENT"))
        });
        if !calendar || !events {
            return Ok(());
        }
        let href = child(response, DAV, "href").ok_or(Error::Answer)?;
        let address = client.resolve(&at, &text_of(href))?;
        let name: String = prop(response, DAV, "displayname")
            .map(text_of)
            .unwrap_or_default()
            .chars()
            .filter(|c| !c.is_control())
            .take(NAME_LIMIT)
            .collect();
        let name = name.trim();
        found.push(Listed {
            address,
            name: if name.is_empty() { "Calendar" } else { name }.to_owned(),
            marker: prop(response, CALSERVER, "getctag").map(text_of),
        });
        if found.len() > MAX_CALENDARS {
            return Err(Error::TooLarge);
        }
        Ok(())
    })?;
    if !whole {
        return Err(Error::Answer);
    }
    Ok(found)
}

/// The address and version of every event.
fn list(client: &Client, calendar: &str) -> Result<Vec<(String, String)>, Error> {
    let (at, xml) = client.ask(Method::Report, calendar, 1, LIST)?;
    let mut found = Vec::new();
    responses(&xml, |response| {
        // A server that cut its answer says so with 507; any other failure is as bad.
        if status_of(response).is_some_and(|status| status != 200) {
            return Err(Error::Answer);
        }
        // An event left out here would be taken as deleted.
        let href = child(response, DAV, "href").ok_or(Error::Answer)?;
        let etag = prop(response, DAV, "getetag").ok_or(Error::Answer)?;
        client.resolve(&at, &text_of(href))?;
        let (href, etag) = (text_of(href).trim().to_owned(), text_of(etag));
        if href.len() > MAX_HREF || etag.len() > MAX_HREF {
            return Err(Error::TooLarge);
        }
        found.push((href, etag));
        if found.len() > MAX_LISTED {
            return Err(Error::TooLarge);
        }
        Ok(())
    })?;
    Ok(found)
}

/// The events at these addresses. One deleted in the meantime is left out.
fn read(client: &Client, calendar: &str, hrefs: &[String]) -> Result<Vec<Event>, Error> {
    let mut body = String::from(
        r#"<?xml version="1.0" encoding="utf-8"?><c:calendar-multiget xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:getetag/><c:calendar-data/></d:prop>"#,
    );
    for href in hrefs {
        body.push_str("<d:href>");
        body.push_str(&escape(href));
        body.push_str("</d:href>");
    }
    body.push_str("</c:calendar-multiget>");
    let (_, xml) = client.ask(Method::Report, calendar, 1, &body)?;
    let mut found: HashMap<String, Option<Event>> = HashMap::new();
    responses(&xml, |response| {
        let href = text_of(child(response, DAV, "href").ok_or(Error::Answer)?)
            .trim()
            .to_owned();
        if status_of(response) == Some(404) {
            found.insert(href, None);
            return Ok(());
        }
        let (Some(etag), Some(data)) = (
            prop(response, DAV, "getetag"),
            prop(response, CALDAV, "calendar-data"),
        ) else {
            return Err(Error::Answer);
        };
        let data = text_of(data);
        let record = (data.len() <= MAX_RESOURCE)
            .then(|| parse(&data))
            .flatten()
            .filter(|record| {
                serde_json::to_string(record).is_ok_and(|json| json.len() <= MAX_RECORD)
            });
        let event = Event {
            href: href.clone(),
            etag: text_of(etag),
            uid: ics::uid(&data),
            record,
        };
        found.insert(href, Some(event));
        Ok(())
    })?;
    let mut events = Vec::new();
    for href in hrefs {
        // An answer that leaves one out without saying why was cut short.
        events.extend(found.remove(href).ok_or(Error::Answer)?);
    }
    Ok(events)
}

/// The account's calendars without their events, which proves that the password works.
pub fn look(client: &Client) -> Result<Vec<Fetched>, Error> {
    Ok(calendars(client)?
        .into_iter()
        .map(|listed| Fetched {
            href: path_of(&listed.address),
            name: listed.name,
            marker: None,
            read: Read::Part,
            present: Vec::new(),
            removed: Vec::new(),
            changed: Vec::new(),
        })
        .collect())
}

/// Reads what changed in one calendar into `into`, which keeps what was read if it breaks off.
fn calendar_events(
    client: &Client,
    address: &str,
    before: Option<&Known>,
    into: &mut Fetched,
    size: &mut Size,
) -> Result<(), Error> {
    let mut wanted = Vec::new();
    for (href, etag) in list(client, address)? {
        if before.and_then(|b| b.events.get(&href)) != Some(&etag) {
            wanted.push(href.clone());
        }
        into.present.push(href);
    }
    size.changed += wanted.len();
    if size.changed > MAX_CHANGED {
        return Err(Error::TooLarge);
    }
    for some in wanted.chunks(PER_REQUEST) {
        let events = read(client, address, some)?;
        size.bytes += events
            .iter()
            .filter_map(|event| event.record.as_ref())
            .filter_map(|record| serde_json::to_string(record).ok())
            .map(|json| json.len())
            .sum::<usize>();
        if size.bytes > MAX_BYTES {
            return Err(Error::TooLarge);
        }
        for gone in some
            .iter()
            .filter(|h| !events.iter().any(|e| &e.href == *h))
        {
            into.present.retain(|href| href != gone);
        }
        into.changed.extend(events);
    }
    Ok(())
}

#[derive(Default)]
struct Size {
    changed: usize,
    bytes: usize,
}

/// Reads an account. `known` is what the last fetch gave. It takes as long as it takes: every
/// request has its own limit, and the number of requests is bounded.
pub fn fetch(client: &Client, known: &[Known]) -> Result<Found, Error> {
    let listed = calendars(client)?;
    let mut result = Vec::new();
    let mut size = Size::default();
    let mut stopped = None;
    for listed in listed {
        let href = path_of(&listed.address);
        let before = known.iter().find(|calendar| calendar.href == href);
        let same =
            before.is_some_and(|before| listed.marker.is_some() && before.marker == listed.marker);
        let mut fetched = Fetched {
            href,
            name: listed.name,
            marker: listed.marker,
            read: Read::Nothing,
            present: Vec::new(),
            removed: Vec::new(),
            changed: Vec::new(),
        };
        if !same && stopped.is_none() {
            match calendar_events(client, &listed.address, before, &mut fetched, &mut size) {
                Ok(()) => fetched.read = Read::All,
                Err(error) => {
                    fetched.read = Read::Part;
                    fetched.present.clear();
                    stopped = Some(error);
                }
            }
        }
        result.push(fetched);
    }
    // With nothing read, there is nothing to hand back.
    if let Some(error) = stopped
        && !result
            .iter()
            .any(|c| c.read == Read::All || !c.changed.is_empty())
    {
        return Err(error);
    }
    Ok(Found {
        calendars: result,
        stopped,
    })
}
