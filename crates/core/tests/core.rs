use jiff::civil::{Date, date, time};
use todo_hub_core::{Priority, Repeat, due_words, parse_quick, resolve_hashes};

/// A Tuesday.
const TODAY: Date = date(2027, 1, 5);

fn repeat(text: &str) -> Repeat {
    Repeat::parse(text).unwrap()
}

#[test]
fn quick_entry_reads_the_mockup_example() {
    let quick = parse_quick("buy milk Monday 9:00 #errands", TODAY);
    assert_eq!(quick.title, "buy milk");
    assert_eq!(quick.due_date, Some(date(2027, 1, 11)));
    assert_eq!(quick.due_time, Some(time(9, 0, 0, 0)));
    assert_eq!(quick.hashes, ["errands"]);
}

#[test]
fn quick_entry_reads_dates() {
    for (text, due) in [
        ("x today", date(2027, 1, 5)),
        ("x Tomorrow", date(2027, 1, 6)),
        ("x tuesday", date(2027, 1, 12)),
        ("x on Friday", date(2027, 1, 8)),
        ("x next week", date(2027, 1, 11)),
        ("x in 3 days", date(2027, 1, 8)),
        ("x in 2 weeks", date(2027, 1, 19)),
        ("x in 1 month", date(2027, 2, 5)),
        ("x 14 January", date(2027, 1, 14)),
        ("x January 14", date(2027, 1, 14)),
        ("x 2 Jan", date(2028, 1, 2)),
        ("x 29 February", date(2028, 2, 29)),
        ("x 2027-03-01", date(2027, 3, 1)),
    ] {
        let quick = parse_quick(text, TODAY);
        assert_eq!(
            (quick.title.as_str(), quick.due_date),
            ("x", Some(due)),
            "{text}"
        );
    }
}

#[test]
fn quick_entry_reads_times_and_a_time_alone_means_today() {
    for (text, at) in [
        ("x 17:30", time(17, 30, 0, 0)),
        ("x at 9am", time(9, 0, 0, 0)),
        ("x 12am", time(0, 0, 0, 0)),
        ("x 9:15pm", time(21, 15, 0, 0)),
    ] {
        let quick = parse_quick(text, TODAY);
        assert_eq!(quick.due_time, Some(at), "{text}");
        assert_eq!(
            (quick.title.as_str(), quick.due_date),
            ("x", Some(TODAY)),
            "{text}"
        );
    }
}

#[test]
fn quick_entry_keeps_words_that_are_not_a_due_date() {
    for text in [
        "Pick up the parcel before 17:00",
        "Finish the report by Friday",
        "Meet at 9 Elm Street",
        "Buy sun cream",
        "Read the weekly report",
        "Call 25:00 and 31 February",
    ] {
        let quick = parse_quick(text, TODAY);
        assert_eq!(
            (quick.title.as_str(), quick.due_date),
            (text, None),
            "{text}"
        );
    }
    let quick = parse_quick("Move Monday meeting notes to Friday", TODAY);
    assert_eq!(quick.title, "Move meeting notes to Friday");
}

#[test]
fn quick_entry_reads_priority_tags_and_repeats() {
    let quick = parse_quick("Water the plants every 3 days @home !high", TODAY);
    assert_eq!(quick.title, "Water the plants");
    assert_eq!(quick.tags, ["home"]);
    assert_eq!(quick.priority, Priority::High);
    assert_eq!(quick.repeat, Some(repeat("every 3 days")));
    assert_eq!(quick.due_date, Some(TODAY));

    let quick = parse_quick("Bins every Friday", TODAY);
    assert_eq!(quick.due_date, Some(date(2027, 1, 8)));
    assert_eq!(quick.repeat, Some(repeat("every week")));

    let quick = parse_quick("Rent every month 31 January", TODAY);
    assert_eq!(quick.repeat.unwrap().code(), "month:1:31");
}

#[test]
fn a_hash_names_a_list_when_one_has_that_name() {
    let lists = ["Home".to_owned(), "Errands".to_owned()];
    let (list, tags) = resolve_hashes(&["errands".into(), "phone".into()], &lists);
    assert_eq!(list, Some(1));
    assert_eq!(tags, ["phone"]);
}

#[test]
fn a_repeat_moves_to_the_next_date_after_today() {
    let next = |rule: &str, due: Date| repeat(rule).anchored(due).next(due, TODAY);
    assert_eq!(next("every day", date(2027, 1, 1)), date(2027, 1, 6));
    assert_eq!(next("every 3 days", date(2027, 1, 1)), date(2027, 1, 7));
    assert_eq!(next("every week", date(2027, 1, 7)), date(2027, 1, 14));
    assert_eq!(next("every weekday", date(2027, 1, 8)), date(2027, 1, 11));
    assert_eq!(next("every year", date(2028, 2, 29)), date(2029, 2, 28));
}

#[test]
fn a_monthly_repeat_keeps_its_day_of_the_month() {
    let rule = repeat("every month").anchored(date(2027, 1, 31));
    let february = rule.next(date(2027, 1, 31), TODAY);
    assert_eq!(february, date(2027, 2, 28));
    assert_eq!(rule.next(february, TODAY), date(2027, 3, 31));
}

#[test]
fn a_repeat_survives_being_stored() {
    for text in [
        "every day",
        "every 2 weeks",
        "every weekday",
        "every month",
        "every year",
    ] {
        let rule = repeat(text).anchored(date(2027, 1, 31));
        assert_eq!(Repeat::from_code(&rule.code()), Some(rule), "{text}");
        assert_eq!(rule.words().to_lowercase(), text);
    }
    assert_eq!(Repeat::parse("every 0 days"), None);
    assert_eq!(Repeat::parse("every 5000 days"), None);
}

#[test]
fn due_dates_are_short_words() {
    let words = |day| due_words(day, None, TODAY);
    assert_eq!(words(TODAY), "Today");
    assert_eq!(words(date(2027, 1, 6)), "Tomorrow");
    assert_eq!(words(date(2027, 1, 4)), "Overdue, Yesterday");
    assert_eq!(words(date(2027, 1, 3)), "Overdue, Sunday");
    assert_eq!(words(date(2027, 1, 8)), "Friday");
    assert_eq!(words(date(2027, 1, 14)), "14 January");
    assert_eq!(words(date(2028, 1, 14)), "14 January 2028");
    assert_eq!(
        due_words(TODAY, Some(time(14, 0, 0, 0)), TODAY),
        "Today 14:00"
    );
}

#[test]
fn a_weekday_repeat_does_not_start_on_a_weekend() {
    let saturday = date(2027, 1, 9);
    let quick = parse_quick("x every weekday", saturday);
    assert_eq!(quick.due_date, Some(date(2027, 1, 11)));
}
