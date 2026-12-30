//! ToDo-Hub for Windows. See `windows.rs`.

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod windows;

#[cfg(windows)]
fn main() {
    windows::run();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("The ToDo-Hub app is for Windows. On this system, run the server: todo-hub");
    std::process::exit(1);
}
