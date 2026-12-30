//! An IMAP server with invented mail on 127.0.0.1:20194, for trying the screens.
//! `cargo run -p todo-hub-mail --features test-server --example fake-imap -- some-words`

use todo_hub_mail::fake::{Fake, hotel, invitation, letter, spoken, train};

fn main() {
    let password = std::env::args().nth(1).expect("give the password to use");
    let fake = Fake::listen("127.0.0.1:20194", None);
    for address in ["first@example.com", "second@example.com"] {
        fake.account(address, &password);
    }
    let first = "first@example.com";
    fake.put(
        first,
        &invitation(
            "Sam Example <sam@example.org>",
            "planning",
            "Planning talk",
            1,
            0,
            "REQUEST",
        ),
    );
    fake.put(
        first,
        &train(
            "Invented Rail <tickets@rail.example.com>",
            "R7Q2",
            3,
            "07:45",
            "ReservationConfirmed",
        ),
    );
    fake.put(
        first,
        &letter(
            "Northside Garage <desk@garage.example.net>",
            "Car service",
            &format!("We look forward to seeing you on {} at 8:30.", spoken(9)),
        ),
    );
    fake.put(
        "second@example.com",
        &hotel("Pension Quill <desk@quill.example.org>", "H55", 6),
    );
    fake.put(
        "second@example.com",
        &letter(
            "Hillcrest School <office@school.example.org>",
            "Parent evening <b>not bold</b>",
            &format!("The parent evening is on {}. Please come.", spoken(15)),
        ),
    );
    println!("fake IMAP on {} (no TLS)", fake.address);
    loop {
        std::thread::park();
    }
}
