//! Time zone names as calendars write them.

use jiff::tz::{Offset, TimeZone};

/// Names Microsoft programs use, for the zones invitations most often come from.
const WINDOWS: [(&str, &str); 24] = [
    ("Dateline Standard Time", "Etc/GMT+12"),
    ("Hawaiian Standard Time", "Pacific/Honolulu"),
    ("Alaskan Standard Time", "America/Anchorage"),
    ("Pacific Standard Time", "America/Los_Angeles"),
    ("Mountain Standard Time", "America/Denver"),
    ("US Mountain Standard Time", "America/Phoenix"),
    ("Central Standard Time", "America/Chicago"),
    ("Eastern Standard Time", "America/New_York"),
    ("Atlantic Standard Time", "America/Halifax"),
    ("E. South America Standard Time", "America/Sao_Paulo"),
    ("GMT Standard Time", "Europe/London"),
    ("W. Europe Standard Time", "Europe/Berlin"),
    ("Central Europe Standard Time", "Europe/Budapest"),
    ("Central European Standard Time", "Europe/Warsaw"),
    ("Romance Standard Time", "Europe/Paris"),
    ("GTB Standard Time", "Europe/Bucharest"),
    ("FLE Standard Time", "Europe/Kyiv"),
    ("Russian Standard Time", "Europe/Moscow"),
    ("Arabian Standard Time", "Asia/Dubai"),
    ("India Standard Time", "Asia/Kolkata"),
    ("China Standard Time", "Asia/Shanghai"),
    ("Tokyo Standard Time", "Asia/Tokyo"),
    ("AUS Eastern Standard Time", "Australia/Sydney"),
    ("New Zealand Standard Time", "Pacific/Auckland"),
];

/// A zone as [`crate::When`] names it: an IANA name or an offset like `+05:30`.
pub fn time_zone(name: &str) -> Option<TimeZone> {
    if name.starts_with(['+', '-']) {
        return offset(&name.replace(':', "")).map(TimeZone::fixed);
    }
    TimeZone::get(name).ok()
}

/// `+0530` or `-080000`.
fn offset(text: &str) -> Option<Offset> {
    let sign = match text.get(..1)? {
        "+" => 1,
        "-" => -1,
        _ => return None,
    };
    let hours: i32 = text.get(1..3)?.parse().ok()?;
    let minutes: i32 = text.get(3..5)?.parse().ok()?;
    Offset::from_seconds(sign * (hours * 3600 + minutes * 60)).ok()
}

fn known(id: &str) -> Option<String> {
    let id = id.trim();
    // The search below costs with the square of the length.
    if id.len() > 200 {
        return None;
    }
    if let Some((_, name)) = WINDOWS.iter().find(|(windows, _)| *windows == id) {
        return Some((*name).to_owned());
    }
    // Some programs put a path in front: "/example.org/2027/Europe/Berlin".
    let mut rest = id;
    loop {
        if let Ok(zone) = TimeZone::get(rest) {
            return zone.iana_name().map(str::to_owned);
        }
        rest = rest.split_once('/')?.1;
    }
}

/// The zones a resource defines itself, for names that mean nothing elsewhere.
#[derive(Default)]
pub struct Zones {
    defined: Vec<(String, String)>,
}

impl Zones {
    pub fn begin(&mut self) {
        if self.defined.len() < 20 {
            self.defined.push(Default::default());
        }
    }

    pub fn name(&mut self, id: &str) {
        if let Some(last) = self.defined.last_mut() {
            id.trim().clone_into(&mut last.0);
        }
    }

    /// The offset in winter. Summer time of a self-made zone is not followed.
    pub fn offset(&mut self, value: &str) {
        let value = value.trim();
        if let Some(last) = self.defined.last_mut()
            && offset(value).is_some()
        {
            value.clone_into(&mut last.1);
        }
    }

    pub fn resolve(&self, id: &str) -> Option<String> {
        known(id).or_else(|| {
            self.defined
                .iter()
                .find(|(name, offset)| name == id && !offset.is_empty())
                .map(|(_, offset)| offset.clone())
        })
    }
}
