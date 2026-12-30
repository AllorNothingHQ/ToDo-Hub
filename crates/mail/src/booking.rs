//! Booking data as schema.org writes it: flights, trains, hotels, tables, events and the like.

use jiff::civil::{Date, DateTime};
use serde_json::Value;
use todo_hub_calendars::{Instance, When, safe_link};

const MAX_BOOKINGS: usize = 10;
const MAX_NODES: usize = 500;
const MAX_WORDS: usize = 200;

pub(crate) struct Booking {
    /// Tells the booking apart, without its times.
    pub key: String,
    pub organizer: String,
    pub cancelled: bool,
    pub instance: Instance,
    /// A plain event without a reservation, as adverts carry too.
    pub bare: bool,
}

fn words(value: &str) -> String {
    value
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_WORDS)
        .collect()
}

/// A property as text; of a thing, its name.
fn text(of: &Value, name: &str) -> String {
    let value = &of[name];
    let value = value
        .as_array()
        .and_then(|all| all.first())
        .unwrap_or(value);
    match value {
        Value::String(s) => words(s),
        Value::Number(n) => n.to_string(),
        Value::Object(o) => o
            .get("name")
            .and_then(Value::as_str)
            .map(words)
            .unwrap_or_default(),
        _ => String::new(),
    }
}

fn kind(of: &Value) -> &str {
    let value = &of["@type"];
    let value = value
        .as_array()
        .and_then(|all| all.first())
        .unwrap_or(value);
    let word = value.as_str().unwrap_or_default();
    word.rsplit(['/', ':']).next().unwrap_or_default()
}

/// `2027-01-14` or `2027-01-14T09:30[:00][Z|+01:00]`.
fn when(value: &str) -> Option<When> {
    let value = value.trim();
    let years = |year: i16| (1900..=2200).contains(&year);
    if value.len() == 10 {
        let day: Date = value.parse().ok()?;
        return years(day.year()).then_some(When::Day(day));
    }
    let time_from = value.find(['T', ' '])?;
    let (local, zone) = match value[time_from..].find(['Z', '+', '-']) {
        Some(at) => {
            let (local, zone) = value.split_at(time_from + at);
            let zone = match zone {
                "Z" => "UTC".to_owned(),
                z if z.len() == 6 && z.is_ascii() => z.to_owned(),
                z if z.len() == 5 && z.is_ascii() => format!("{}:{}", &z[..3], &z[3..]),
                _ => return None,
            };
            (local, Some(zone))
        }
        None => (value, None),
    };
    let local: DateTime = local.parse().ok()?;
    years(local.year()).then_some(When::At { local, zone })
}

/// Days of an all-day booking, seconds of a timed one.
fn length(start: &When, end: Option<&When>) -> i64 {
    match (start, end) {
        (When::Day(from), Some(When::Day(to))) => {
            (i64::from((*to - *from).get_days()) + 1).clamp(1, 400)
        }
        (When::Day(_), _) => 1,
        (When::At { local: from, zone }, Some(When::At { local: to, zone: z })) => {
            let at = |local: DateTime, zone: &Option<String>| {
                let zone = zone
                    .as_deref()
                    .and_then(|z| {
                        jiff::fmt::temporal::Pieces::parse(&format!("2000-01-01T00:00{z}"))
                            .ok()?
                            .to_numeric_offset()
                    })
                    .unwrap_or(jiff::tz::Offset::UTC);
                zone.to_timestamp(local).ok()
            };
            match (at(*from, zone), at(*to, z)) {
                (Some(a), Some(b)) => (b.as_second() - a.as_second()).clamp(0, 400 * 86_400),
                _ => 0,
            }
        }
        _ => 0,
    }
}

fn one(of: &Value) -> Option<Booking> {
    let kind = kind(of);
    let reservation = kind.ends_with("Reservation");
    let bare = !reservation && (kind == "Event" || kind.ends_with("Event"));
    if !reservation && !bare {
        return None;
    }
    let item = if bare { of } else { &of["reservationFor"] };
    let item = item.as_array().and_then(|a| a.first()).unwrap_or(item);
    let number = [text(of, "reservationNumber"), text(of, "reservationId")]
        .into_iter()
        .find(|n| !n.is_empty())
        .unwrap_or_default();
    let to = |place: &str| {
        let place = text(item, place);
        (!place.is_empty()).then(|| format!(" to {place}"))
    };
    // Title, start, end, place, and what tells this leg apart from another of the same booking.
    let (title, start, end, place, leg) = match kind {
        "FlightReservation" => {
            let airline = &item["airline"];
            let flight = format!(
                "{}{}",
                text(airline, "iataCode"),
                text(item, "flightNumber")
            );
            (
                format!(
                    "Flight {flight}{}",
                    to("arrivalAirport").unwrap_or_default()
                ),
                text(item, "departureTime"),
                text(item, "arrivalTime"),
                text(item, "departureAirport"),
                flight,
            )
        }
        "TrainReservation" | "BusReservation" | "BoatReservation" => {
            let (word, from, towards) = match kind {
                "TrainReservation" => ("Train", "departureStation", "arrivalStation"),
                "BusReservation" => ("Bus", "departureBusStop", "arrivalBusStop"),
                _ => ("Boat", "departureBoatTerminal", "arrivalBoatTerminal"),
            };
            (
                format!("{word}{}", to(towards).unwrap_or_default()),
                text(item, "departureTime"),
                text(item, "arrivalTime"),
                text(item, from),
                format!("{}|{}", text(item, from), text(item, towards)),
            )
        }
        "LodgingReservation" => {
            let day = |name: &str, other: &str| {
                let value = [text(of, name), text(of, other)]
                    .into_iter()
                    .find(|v| !v.is_empty())
                    .unwrap_or_default();
                value.chars().take(10).collect::<String>()
            };
            (
                format!("Stay at {}", text(of, "reservationFor")),
                day("checkinTime", "checkinDate"),
                day("checkoutTime", "checkoutDate"),
                String::new(),
                text(of, "reservationFor"),
            )
        }
        "RentalCarReservation" => (
            "Rental car".to_owned(),
            text(of, "pickupTime"),
            text(of, "dropoffTime"),
            text(of, "pickupLocation"),
            String::new(),
        ),
        "FoodEstablishmentReservation" => (
            format!("Table at {}", text(of, "reservationFor")),
            text(of, "startTime"),
            text(of, "endTime"),
            String::new(),
            text(of, "reservationFor"),
        ),
        _ => {
            let start = [text(item, "startDate"), text(of, "startTime")]
                .into_iter()
                .find(|v| !v.is_empty())
                .unwrap_or_default();
            (
                text(item, "name"),
                start,
                text(item, "endDate"),
                text(item, "location"),
                text(item, "name"),
            )
        }
    };
    let start = when(&start)?;
    let end = when(&end);
    let length = length(&start, end.as_ref());
    let link = [&of["modifyReservationUrl"], &of["url"], &item["url"]]
        .iter()
        .find_map(|v| v.as_str().and_then(safe_link));
    let key = if number.is_empty() {
        let day = serde_json::to_string(&start).unwrap_or_default();
        format!("{kind}|{leg}|{day}")
    } else {
        format!("{kind}|{number}|{leg}")
    };
    let organizer = ["provider", "seller", "broker", "bookingAgent"]
        .iter()
        .map(|name| text(of, name))
        .find(|n| !n.is_empty())
        .unwrap_or_default()
        .to_lowercase();
    Some(Booking {
        key,
        organizer,
        cancelled: text(of, "reservationStatus").contains("Cancel")
            || text(item, "eventStatus").contains("Cancel"),
        instance: Instance {
            start,
            length,
            title: words(&title),
            place,
            link,
        },
        bare,
    })
}

/// The bookings in a page's data.
pub(crate) fn bookings(data: &[Value]) -> Vec<Booking> {
    let mut found: Vec<Booking> = Vec::new();
    let mut waiting: Vec<&Value> = data.iter().rev().collect();
    let mut seen = 0;
    while let Some(value) = waiting.pop() {
        seen += 1;
        if seen > MAX_NODES || found.len() >= MAX_BOOKINGS {
            break;
        }
        match value {
            Value::Array(all) => waiting.extend(all.iter().rev().take(MAX_NODES)),
            Value::Object(object) => {
                if let Some(graph) = object.get("@graph") {
                    waiting.push(graph);
                } else if let Some(booking) = one(value)
                    && !found.iter().any(|b| b.key == booking.key)
                {
                    found.push(booking);
                }
            }
            _ => {}
        }
    }
    found
}
