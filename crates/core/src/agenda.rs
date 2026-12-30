//! What the widget lists: overdue, today and the next two days.

use jiff::civil::{Date, Time};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Groups<T> {
    /// The oldest first.
    pub overdue: Vec<T>,
    pub days: [(Date, Vec<T>); 3],
}

/// Sorts items by their date into the widget's groups. In a day, those with a time come first,
/// in order; the others keep the order they came in. Later dates are left out.
pub fn groups<T>(today: Date, mut items: Vec<(Date, Option<Time>, T)>) -> Groups<T> {
    let next = |day: Date| day.tomorrow().unwrap_or(day);
    let tomorrow = next(today);
    let mut found = Groups {
        overdue: Vec::new(),
        days: [
            (today, Vec::new()),
            (tomorrow, Vec::new()),
            (next(tomorrow), Vec::new()),
        ],
    };
    items.sort_by_key(|(day, time, _)| (*day, time.is_none(), *time));
    for (day, _, item) in items {
        if day < today {
            found.overdue.push(item);
        } else if let Some((_, list)) = found.days.iter_mut().find(|(d, _)| *d == day) {
            list.push(item);
        }
    }
    found
}
