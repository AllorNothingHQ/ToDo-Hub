//! What Windows keeps for the app, for this user only: whether it starts with Windows, the name
//! its notifications show under, and the notifications themselves.

use std::path::Path;
use std::sync::mpsc::Sender;

use tauri_winrt_notification::Toast;
use todo_hub_core::remind::Message;
use windows_registry::CURRENT_USER;

use super::desk::Command;

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APPS: &str = r"Software\Classes\AppUserModelId";
const NAME: &str = "ToDo-Hub";
/// The argument of the start with Windows: to the tray, without the main window.
pub const AUTOSTART: &str = "--autostart";
const ICON: &[u8] = include_bytes!("../../icons/icon.png");

/// Development builds only: a trial uses names of its own.
fn name_or(variable: &str, name: &str) -> String {
    #[cfg(debug_assertions)]
    if let Ok(other) = std::env::var(variable) {
        return other;
    }
    let _ = variable;
    name.to_owned()
}

fn run_name() -> String {
    name_or("TODOHUB_DEBUG_AUTOSTART_NAME", NAME)
}

fn command_line() -> Result<String, String> {
    let program = std::env::current_exe().map_err(|error| error.to_string())?;
    Ok(format!("\"{}\" {AUTOSTART}", program.display()))
}

/// Whether this program is the one that starts with Windows.
pub fn starts_with_windows() -> bool {
    let entry = CURRENT_USER
        .open(RUN)
        .and_then(|key| key.get_string(run_name()));
    matches!((entry, command_line()), (Ok(entry), Ok(ours)) if entry.eq_ignore_ascii_case(&ours))
}

pub fn start_with_windows(on: bool) -> Result<(), String> {
    let key = CURRENT_USER
        .create(RUN)
        .map_err(|error| error.to_string())?;
    if on {
        key.set_string(run_name(), command_line()?)
            .map_err(|error| error.to_string())
    } else {
        // Not there is what was wanted.
        let _ = key.remove_value(run_name());
        Ok(())
    }
}

/// Windows shows a program's notifications under an ID it knows. Written when the first one is
/// shown, for an installed program and for one that is run where it was built.
fn register(id: &str, data: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let icon = data.join("icon.png");
    std::fs::write(&icon, ICON)?;
    let key = CURRENT_USER.create(format!("{APPS}\\{id}"))?;
    key.set_string("DisplayName", NAME)?;
    key.set_string("IconUri", icon.to_string_lossy())?;
    Ok(())
}

/// Text for a notification: nothing that cannot stand in one.
fn plain(text: &str) -> String {
    text.chars()
        .filter(|c| *c == '\n' || !c.is_control())
        .filter(|c| !matches!(c, '\u{fffe}' | '\u{ffff}'))
        .take(300)
        .collect()
}

/// Shows a notification. A click opens its page, "Done" ticks its to-do, both only while the
/// program runs. What a click does is kept here, never in the notification itself.
pub fn notify(message: &Message, identifier: &str, data: &Path, commands: Sender<Command>) {
    let id = name_or("TODOHUB_DEBUG_APP_ID", identifier);
    if let Err(error) = register(&id, data) {
        tracing::warn!(%error, "the notifications have no name of their own");
    }
    let mut toast = Toast::new(&id).title(&plain(&message.title));
    if !message.body.is_empty() {
        toast = toast.text1(&plain(&message.body));
    }
    if message.done.is_some() {
        toast = toast.add_button("Done", "done");
    }
    let (path, done) = (message.path.clone(), message.done.clone());
    let shown = toast
        .on_activated(move |button| {
            let command = match (&done, button.as_deref()) {
                (Some(task), Some("done")) => Command::Done(task.clone()),
                _ => Command::Open(path.clone()),
            };
            // Gone only when the program is closing.
            let _ = commands.send(command);
            Ok(())
        })
        .show();
    if let Err(error) = shown {
        tracing::warn!(%error, "a notification was not shown");
    }
}
