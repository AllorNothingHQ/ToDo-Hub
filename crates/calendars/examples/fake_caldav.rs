//! A calendar server with invented appointments around today, to try ToDo-Hub without Apple.
//! Point a test build at it with `TODOHUB_TEST_CALDAV_URL`. See docs/calendars.md.

use todo_hub_calendars::fake::Fake;

fn event(uid: &str, lines: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:{uid}\r\n{}END:VEVENT\r\nEND:VCALENDAR\r\n",
        lines.replace('\n', "\r\n")
    )
}

fn main() {
    let mut arguments = std::env::args().skip(1);
    let Some(chosen) = arguments.next() else {
        eprintln!("usage: fake-caldav <password for the invented accounts> [address]");
        std::process::exit(2);
    };
    let address = arguments
        .next()
        .unwrap_or_else(|| "127.0.0.1:20192".to_owned());
    let fake = Fake::listen(&address);
    let today = jiff::Zoned::now().date();
    let day = |offset: i64| {
        let day = today
            .checked_add(jiff::Span::new().days(offset))
            .expect("a date near today");
        day.strftime("%Y%m%d").to_string()
    };
    let calendars = [
        ("first@example.com", "home", "Home"),
        ("first@example.com", "family", "Family and friends"),
        ("second@example.com", "club", "Club"),
    ];
    for (user, id, name) in calendars {
        fake.account(user, &chosen);
        fake.calendar(user, id, name);
    }
    let zone = ";TZID=Europe/Berlin";
    let put = |user: &str, calendar: &str, uid: &str, lines: String| {
        fake.put(user, calendar, &format!("{uid}.ics"), &event(uid, &lines));
    };
    put(
        "first@example.com",
        "home",
        "dentist",
        format!(
            "SUMMARY:Dentist\nLOCATION:Sample Street 1\nURL:https://example.org/dentist\nDTSTART{zone}:{}T093000\nDTEND{zone}:{}T101500\n",
            day(0),
            day(0)
        ),
    );
    put(
        "first@example.com",
        "home",
        "bins",
        format!(
            "SUMMARY:Bins out\nDTSTART;VALUE=DATE:{}\nRRULE:FREQ=WEEKLY\n",
            day(-13)
        ),
    );
    put(
        "first@example.com",
        "family",
        "trip",
        format!(
            "SUMMARY:Trip to the lake with a rather long title that has to fit\nDTSTART;VALUE=DATE:{}\nDTEND;VALUE=DATE:{}\n",
            day(3),
            day(6)
        ),
    );
    put(
        "first@example.com",
        "family",
        "dinner",
        format!(
            "SUMMARY:Dinner <b>not bold</b>\nDTSTART{zone}:{}T190000\nDURATION:PT2H\n",
            day(1)
        ),
    );
    put(
        "second@example.com",
        "club",
        "practice",
        format!(
            "SUMMARY:Practice\nLOCATION:Hall B\nDTSTART{zone}:{}T180000\nDURATION:PT90M\nRRULE:FREQ=WEEKLY;COUNT=8\n",
            day(-7)
        ),
    );
    for (uid, title, clock) in [
        ("a", "Call with the printer", "080000"),
        ("b", "Lunch", "123000"),
    ] {
        put(
            "second@example.com",
            "club",
            uid,
            format!("SUMMARY:{title}\nDTSTART{zone}:{}T{clock}\n", day(0)),
        );
    }
    println!("Fake calendar server at {}", fake.url());
    println!("Accounts first@example.com and second@example.com, with the password you gave.");
    loop {
        std::thread::park();
    }
}
