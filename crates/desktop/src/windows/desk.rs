//! The widget's window, the reminders and the tray's choices. One thread does all of it, so that
//! no two happen at once, and none on the main thread, which making a window would block.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use tauri::menu::CheckMenuItem;
use tauri::webview::Cookie;
use tauri::{
    AppHandle, Manager, PhysicalPosition, PhysicalSize, Theme, Url, WebviewUrl,
    WebviewWindowBuilder, Wry,
};
use todo_hub_core::place::{HEIGHT, Place, Rect, Screen, WIDTH, moved_to, place};
use todo_hub_server::{App, Shell, WINDOW_COOKIE, Widget};

use super::{WINDOW, open_in_browser, show, system};

pub const WIDGET: &str = "widget";
/// How often it is looked for a reminder, a changed clock or a changed screen.
const EVERY: Duration = Duration::from_secs(15);
/// A longer gap between two looks means the computer slept.
const SLEPT: SignedDuration = SignedDuration::from_secs(60);

pub enum Command {
    /// The widget's settings or the look changed.
    Apply,
    /// Show the main window on this page.
    Open(String),
    /// Tick this to-do.
    Done(String),
    /// The tray's choices.
    ToggleShown,
    TogglePinned,
    /// Bring the widget to the front, for the keyboard.
    GoTo,
    /// The widget's close button.
    Closed,
}

/// What the server asks of the windows.
pub struct Desk(pub Sender<Command>);

impl Shell for Desk {
    fn apply(&self) {
        let _ = self.0.send(Command::Apply);
    }

    fn open(&self, path: &str) {
        let _ = self.0.send(Command::Open(path.to_owned()));
    }

    fn starts_with_windows(&self) -> bool {
        system::starts_with_windows()
    }

    fn start_with_windows(&self, on: bool) -> Result<(), String> {
        system::start_with_windows(on)
    }
}

/// The tray's two check marks.
pub struct Checks {
    pub shown: CheckMenuItem<Wry>,
    pub pinned: CheckMenuItem<Wry>,
}

pub struct Worker {
    pub handle: AppHandle,
    pub app: Arc<App>,
    pub origin: Url,
    pub key: String,
    pub checks: Checks,
    pub commands: Sender<Command>,
    pub data: std::path::PathBuf,
    /// The screens as last seen.
    pub screens: Vec<Screen>,
    /// Where the program itself last put the widget, until the person moves it.
    pub put: Option<Place>,
    /// The look last given to the widget.
    pub theme: Option<Theme>,
}

impl Worker {
    pub fn run(mut self, commands: Receiver<Command>) {
        let mut last = Timestamp::now();
        let mut woke = last;
        self.settle();
        loop {
            match commands.recv_timeout(EVERY) {
                Ok(command) => self.take(command),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            let now = Timestamp::now();
            // Slept, or the clock was set: what is open is read again first.
            if now.duration_since(last) > SLEPT || now < last {
                woke = now;
            }
            last = now;
            self.settle();
            if self.app.ready_to_remind(now, woke) {
                match self.app.take_reminders(now) {
                    Ok(Some(message)) => system::notify(
                        &message,
                        &self.handle.config().identifier,
                        &self.data,
                        self.commands.clone(),
                    ),
                    Ok(None) => {}
                    Err(error) => {
                        tracing::warn!(error = %format!("{error:#}"), "no reminders");
                    }
                }
            }
        }
    }

    fn take(&mut self, command: Command) {
        let done = match command {
            Command::Apply => Ok(()),
            Command::Open(path) => {
                self.open(&path);
                Ok(())
            }
            Command::Done(task) => self.app.finish_task(&task),
            Command::ToggleShown => self
                .app
                .widget()
                .and_then(|w| self.app.set_widget_shown(!w.shown)),
            Command::TogglePinned => self
                .app
                .widget()
                .and_then(|w| self.app.set_widget_pinned(!w.pinned)),
            Command::GoTo => self.go_to(),
            Command::Closed => self.app.set_widget_shown(false),
        };
        if let Err(error) = done {
            tracing::warn!(error = %format!("{error:#}"), "not done");
        }
    }

    fn open(&self, path: &str) {
        if let (Some(window), Ok(url)) = (
            self.handle.get_webview_window(WINDOW),
            self.origin.join(path),
        ) {
            if let Err(error) = window.navigate(url) {
                tracing::warn!(%error, "the page was not opened");
            }
            show(&self.handle);
        }
    }

    /// Shows the widget if it is not, and gives it the keyboard.
    fn go_to(&mut self) -> anyhow::Result<()> {
        self.app.set_widget_shown(true)?;
        self.settle();
        if let Some(window) = self.handle.get_webview_window(WIDGET) {
            // Back under the others once the keyboard leaves it.
            window.set_always_on_bottom(false)?;
            window.set_focus()?;
        }
        Ok(())
    }

    /// Makes the windows and the tray match the settings.
    fn settle(&mut self) {
        if let Err(error) = self.settle_or_fail() {
            tracing::warn!(error = %format!("{error:#}"), "the widget is not as set");
        }
    }

    fn settle_or_fail(&mut self) -> anyhow::Result<()> {
        let widget = self.app.widget()?;
        self.checks.shown.set_checked(widget.shown)?;
        self.checks.pinned.set_checked(widget.pinned)?;
        let theme = match self.app.theme()?.as_str() {
            "dark" => Some(Theme::Dark),
            "light" => Some(Theme::Light),
            _ => None,
        };
        let wanted = widget.shown && widget.claimed;
        let open = self.handle.get_webview_window(WIDGET);
        let screens = self.screens()?;
        let moved = screens != self.screens;
        self.screens = screens;
        match (wanted, open) {
            (false, Some(window)) => {
                self.keep_place(&window)?;
                window.destroy()?;
            }
            (true, None) => self.make(widget, theme)?,
            (true, Some(window)) => {
                if window.is_always_on_top()? != widget.pinned {
                    window.set_always_on_bottom(false)?;
                    window.set_always_on_top(widget.pinned)?;
                    window.set_always_on_bottom(!widget.pinned)?;
                }
                if theme != self.theme {
                    window.set_theme(theme)?;
                }
                // A screen came or went: where the window was may be nowhere now.
                if moved {
                    self.put(&window, widget.place)?;
                } else {
                    self.keep_place(&window)?;
                }
            }
            (false, None) => {}
        }
        self.theme = theme;
        Ok(())
    }

    /// The screens, the main one first.
    fn screens(&self) -> anyhow::Result<Vec<Screen>> {
        let main = self.handle.primary_monitor()?;
        let mut monitors = self.handle.available_monitors()?;
        monitors.sort_by_key(|m| {
            main.as_ref()
                .is_none_or(|main| m.position() != main.position())
        });
        Ok(monitors
            .iter()
            .map(|monitor| {
                let work = monitor.work_area();
                Screen {
                    work: Rect {
                        x: work.position.x,
                        y: work.position.y,
                        width: work.size.width,
                        height: work.size.height,
                    },
                    scale: monitor.scale_factor(),
                }
            })
            .collect())
    }

    /// Where the window is now; nothing while it is minimized or has no size.
    fn place_of(window: &tauri::WebviewWindow) -> anyhow::Result<Option<Place>> {
        if window.is_minimized()? {
            return Ok(None);
        }
        let at = window.outer_position()?;
        let size = window
            .inner_size()?
            .to_logical::<f64>(window.scale_factor()?);
        if size.width < 1.0 || size.height < 1.0 {
            return Ok(None);
        }
        Ok(Some(Place {
            x: at.x,
            y: at.y,
            width: size.width.round(),
            height: size.height.round(),
        }))
    }

    fn keep_place(&mut self, window: &tauri::WebviewWindow) -> anyhow::Result<()> {
        let Some(now) = Self::place_of(window)? else {
            return Ok(());
        };
        if let Some(moved) = moved_to(now, &mut self.put)
            && self.app.widget()?.place != Some(moved)
        {
            self.app.set_widget_place(moved)?;
        }
        Ok(())
    }

    /// Moves and sizes the window, with room for its frame.
    fn put(&mut self, window: &tauri::WebviewWindow, saved: Option<Place>) -> anyhow::Result<()> {
        let (outer, inner) = (window.outer_size()?, window.inner_size()?);
        let frame = (
            outer.width.saturating_sub(inner.width),
            outer.height.saturating_sub(inner.height),
        );
        let screens: Vec<Screen> = self
            .screens
            .iter()
            .map(|screen| Screen {
                work: Rect {
                    width: screen.work.width.saturating_sub(frame.0),
                    height: screen.work.height.saturating_sub(frame.1),
                    ..screen.work
                },
                ..*screen
            })
            .collect();
        let rect = place(saved, &screens);
        let size = PhysicalSize::new(rect.width, rect.height);
        // The position first: on another screen, Windows scales the size on the way.
        window.set_position(PhysicalPosition::new(rect.x, rect.y))?;
        window.set_size(size)?;
        self.put = Self::place_of(window)?;
        Ok(())
    }

    /// A new window each time it is shown: only then does Windows leave the keyboard where it is.
    fn make(&mut self, widget: Widget, theme: Option<Theme>) -> anyhow::Result<()> {
        let blank = Url::parse("about:blank")?;
        let ours = self.origin.origin();
        let builder = WebviewWindowBuilder::new(&self.handle, WIDGET, WebviewUrl::External(blank));
        let builder = super::like_the_main_window(builder, &self.data);
        let window = builder
            .title("ToDo-Hub: next 3 days")
            .inner_size(WIDTH, HEIGHT)
            .theme(theme)
            .focused(false)
            .skip_taskbar(true)
            .minimizable(false)
            .maximizable(false)
            .always_on_top(widget.pinned)
            .always_on_bottom(!widget.pinned)
            .on_navigation(move |url| {
                let ours = url.as_str() == "about:blank" || url.origin() == ours;
                if !ours {
                    open_in_browser(url);
                }
                ours
            })
            .build()?;
        self.put(&window, widget.place)?;
        // Showing a new window puts it on top; setting this again puts it under the others.
        if !widget.pinned {
            window.set_always_on_bottom(false)?;
            window.set_always_on_bottom(true)?;
        }
        let cookie = Cookie::build((WINDOW_COOKIE, self.key.clone()))
            .domain("127.0.0.1")
            .path("/")
            .http_only(true)
            .build();
        window.set_cookie(cookie)?;
        window.navigate(self.origin.join("/widget")?)?;
        Ok(())
    }
}
