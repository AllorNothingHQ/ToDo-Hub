//! A fake Google with invented data, for trying the app without Google:
//! `cargo run -p todo-hub-calendars --features test-server --example fake-google -- <client id> <client secret>`.
//! The client ID and secret are words made up for this run. Point a test build at it with
//! `TODOHUB_TEST_GOOGLE_URL`. Its sign-in page agrees at once, for the two accounts in turn.

use serde_json::json;
use todo_hub_calendars::google_fake::Fake;

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(id), Some(secret)) = (args.next(), args.next()) else {
        eprintln!("usage: fake-google <client id> <client secret>");
        std::process::exit(2);
    };
    let fake = Fake::listen("127.0.0.1:20193");
    fake.set_client(&id, &secret);
    let accounts = ["first@example.com", "second@example.com"];
    let today = jiff::Zoned::now().date();
    let day = |ahead: i64| {
        today
            .checked_add(jiff::Span::new().days(ahead))
            .expect("a date")
            .to_string()
    };
    let timed = |ahead: i64, clock: &str| json!({"dateTime": format!("{}T{clock}:00", day(ahead)), "timeZone": "Europe/Berlin"});
    for address in accounts {
        fake.account(address);
    }
    fake.takes_turns(&accounts);
    let (first, second) = (accounts[0], accounts[1]);
    fake.calendar(first, "home", "Home");
    fake.calendar(second, "club", "Club nights");
    fake.put(
        first,
        first,
        json!({"id": "a", "summary": "Dentist (invented)", "location": "Main street",
               "start": timed(0, "09:30"), "end": timed(0, "10:15")}),
    );
    fake.put(
        first,
        "home",
        json!({"id": "b", "summary": "Garden weekend",
               "start": {"date": day(2)}, "end": {"date": day(4)}}),
    );
    fake.put(
        second,
        "club",
        json!({"id": "c", "summary": "Rehearsal", "recurrence": ["RRULE:FREQ=WEEKLY;COUNT=6"],
               "start": timed(1, "19:00"), "end": timed(1, "21:00")}),
    );
    println!("fake Google on {} for two invented accounts", fake.url());
    loop {
        std::thread::park();
    }
}
