//! Windows on the server code running inside this program, a tray icon, sync and reminders. The
//! server listens on this computer only and answers only these windows (docs/sync.md).

mod desk;
mod system;

use std::net::{Ipv4Addr, TcpListener};
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};

use aon_signin::new_token;
use tauri::menu::{CheckMenuItem, Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::webview::{Cookie, PageLoadEvent};
use tauri::{AppHandle, Manager, Url, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_dialog::DialogExt;
use todo_hub_server::{App, Config, Desktop, WINDOW_COOKIE};
use todo_hub_sync::{Client, Keeper, Picker, TokenFile};

use desk::{Checks, Command, Desk, WIDGET, Worker};

const WINDOW: &str = "main";
const LOG: &str = "desktop.log";
const LOG_LIMIT: u64 = 1_000_000;
/// Ends the running app. The installer and the uninstaller use it before they touch the program.
const QUIT: &str = "--quit";

pub fn run() {
    let result = tauri::Builder::default()
        // Must come first: a second start only brings up the running one.
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            if args.iter().any(|arg| arg == QUIT) {
                app.exit(0);
            } else if !args.iter().any(|arg| arg == system::AUTOSTART) {
                show(app);
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            // Nothing was running to end.
            if std::env::args().any(|arg| arg == QUIT) {
                app.handle().exit(0);
                return Ok(());
            }
            start(app.handle())
        })
        .on_window_event(|window, event| {
            // Closing hides it: the tray keeps the app and its sync running.
            match event {
                WindowEvent::CloseRequested { api, .. } => {
                    api.prevent_close();
                    // The widget's close button is the same as switching it off.
                    if window.label() == WIDGET {
                        send(window.app_handle(), Command::Closed);
                    } else {
                        let _ = window.hide();
                    }
                }
                // After "Go to the widget", it goes back under the others.
                WindowEvent::Focused(false)
                    if window.label() == WIDGET && !window.is_always_on_top().unwrap_or(false) =>
                {
                    let _ = window.set_always_on_bottom(true);
                }
                _ => {}
            }
        })
        .run(tauri::generate_context!());
    if let Err(error) = result {
        tracing::error!(%error, "ToDo-Hub stopped");
        std::process::exit(1);
    }
}

fn show(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(WINDOW) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// The thread that does the widget's and the tray's work, once it runs.
struct Commands(Sender<Command>);

fn send(app: &AppHandle, command: Command) {
    if let Some(commands) = app.try_state::<Commands>() {
        let _ = commands.0.send(command);
    }
}

/// Windows that share their data folder have to be started with the same settings.
fn like_the_main_window<'a>(
    builder: WebviewWindowBuilder<'a, tauri::Wry, AppHandle>,
    data: &Path,
) -> WebviewWindowBuilder<'a, tauri::Wry, AppHandle> {
    // Development builds only: lets a test drive the real window.
    #[cfg(debug_assertions)]
    let builder = match std::env::var("TODOHUB_DEBUG_BROWSER_ARGS") {
        // The first part is what the window uses anyway.
        Ok(extra) => builder.additional_browser_args(&format!(
            "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection {extra}"
        )),
        Err(_) => builder,
    };
    // Cookies and cache stay with the data, also in a test folder.
    builder.data_directory(data.join("webview"))
}

fn log_to(folder: &Path) {
    let path = folder.join(LOG);
    let large = std::fs::metadata(&path).is_ok_and(|file| file.len() > LOG_LIMIT);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(!large)
        .write(true)
        .truncate(large)
        .open(path);
    if let Ok(file) = file {
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(Mutex::new(file))
            .init();
    }
}

/// Hands a web address to the person's browser. Nothing else is opened.
fn open_in_browser(url: &Url) {
    if !matches!(url.scheme(), "http" | "https") {
        return;
    }
    // No shell: the address is one argument, whatever it holds.
    let opened = std::process::Command::new("rundll32.exe")
        .args(["url.dll,FileProtocolHandler", url.as_str()])
        .spawn();
    if let Err(error) = opened {
        tracing::warn!(%error, "a link was not opened");
    }
}

/// Opens the Google sign-in. A test build can write the address to a file instead, so that a
/// trial never opens the person's own browser.
fn open_google_sign_in(address: &str) {
    #[cfg(debug_assertions)]
    if let Some(file) = std::env::var_os("TODOHUB_DEBUG_OPEN_FILE") {
        if let Err(error) = std::fs::write(file, address) {
            tracing::warn!(%error, "the address was not written");
        }
        return;
    }
    match Url::parse(address) {
        Ok(url) => open_in_browser(&url),
        Err(error) => tracing::warn!(%error, "the sign-in was not opened"),
    }
}

/// The server inside the app, and what the window needs to use it.
struct Inside {
    origin: Url,
    key: String,
    /// The setup code while the account is not claimed.
    code: Arc<Mutex<String>>,
    app: Arc<App>,
}

/// The folder dialog. The app never looks for a vault itself.
fn folder_dialog(app: AppHandle) -> Picker {
    Box::new(move || {
        // Development builds only: a test cannot click through the system's dialog.
        #[cfg(debug_assertions)]
        if let Some(folder) = std::env::var_os("TODOHUB_DEBUG_VAULT_FOLDER") {
            return Some(folder.into());
        }
        app.dialog()
            .file()
            .set_title("Choose your vault folder")
            .blocking_pick_folder()
            .and_then(|folder| folder.into_path().ok())
    })
}

fn serve(
    config: Config,
    picker: Picker,
    commands: Sender<Command>,
) -> Result<Inside, Box<dyn std::error::Error>> {
    let client = Arc::new(Client::open(
        &config.data_dir,
        Box::new(TokenFile::new(&config.data_dir)),
    )?);
    let keeper = Arc::new(Keeper::open(&config.data_dir, picker)?);
    let key = new_token("");
    let code = Arc::new(Mutex::new(String::new()));
    let shown = code.clone();
    let app = App::open_desktop(
        config,
        // Only for this window; never in the log.
        move |new| new.clone_into(&mut shown.lock().unwrap_or_else(PoisonError::into_inner)),
        Desktop {
            key: key.clone(),
            link: client.clone(),
            notes: keeper.clone(),
            browser: Box::new(open_google_sign_in),
            shell: Arc::new(Desk(commands)),
        },
    )?;
    let calendars = app.clone();
    let worker = app.clone();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    listener.set_nonblocking(true)?;
    let origin = Url::parse(&format!("http://{}/", listener.local_addr()?))?;
    tauri::async_runtime::spawn(async move {
        let served = match tokio::net::TcpListener::from_std(listener) {
            Ok(listener) => todo_hub_server::serve(listener, app, std::future::pending()).await,
            Err(error) => Err(error),
        };
        if let Err(error) = served {
            tracing::error!(%error, "the server inside the app stopped");
        }
    });
    // Runs until the app exits.
    calendars.start_calendar_fetching();
    drop(client.run());
    drop(keeper.run());
    Ok(Inside {
        origin,
        key,
        code,
        app: worker,
    })
}

fn start(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let config = Config::from_env()?;
    std::fs::create_dir_all(&config.data_dir)?;
    log_to(&config.data_dir);
    let data = config.data_dir.clone();
    let (commands, received) = channel();
    app.manage(Commands(commands.clone()));
    let inside = serve(config, folder_dialog(app.clone()), commands.clone());
    if let Err(error) = &inside {
        tracing::error!(%error, "cannot start");
    }

    let blank = Url::parse("about:blank")?;
    let origin = inside.as_ref().ok().map(|inside| inside.origin.origin());
    let code = inside.as_ref().ok().map(|inside| inside.code.clone());
    let builder = WebviewWindowBuilder::new(app, WINDOW, WebviewUrl::External(blank));
    let builder = like_the_main_window(builder, &data);
    // Started with Windows: the tray is enough, unless there is a password to choose first.
    let quiet = std::env::args().any(|arg| arg == system::AUTOSTART)
        && inside
            .as_ref()
            .is_ok_and(|inside| inside.app.widget().is_ok_and(|widget| widget.claimed));
    let window = builder
        .title("ToDo-Hub")
        .inner_size(1100.0, 760.0)
        .min_inner_size(360.0, 480.0)
        .visible(!quiet)
        .focused(!quiet)
        // Nothing but our own pages. A link in an appointment opens in the browser.
        .on_navigation(move |url| {
            let ours = url.as_str() == "about:blank" || Some(url.origin()) == origin;
            if !ours {
                open_in_browser(url);
            }
            ours
        })
        .on_page_load(move |window, page| {
            // The sign-in spec lets a local window show the setup code.
            if page.event() == PageLoadEvent::Finished
                && page.url().path() == "/setup"
                && let Some(code) = &code
            {
                let code = code.lock().unwrap_or_else(PoisonError::into_inner).clone();
                if code.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                    let _ = window.eval(format!(
                        "const field = document.querySelector('input[name=code]'); \
                         if (field) field.value = '{code}';"
                    ));
                }
            }
        })
        .build()?;

    let open = MenuItem::with_id(app, "open", "Open ToDo-Hub", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let shown = CheckMenuItem::with_id(app, "shown", "Show the widget", true, false, None::<&str>)?;
    let pinned = CheckMenuItem::with_id(
        app,
        "pinned",
        "Keep the widget on top",
        true,
        false,
        None::<&str>,
    )?;
    let go = MenuItem::with_id(app, "go", "Go to the widget", true, None::<&str>)?;
    let mut tray = TrayIconBuilder::new()
        .tooltip("ToDo-Hub")
        .menu(&Menu::with_items(
            app,
            &[&open, &shown, &pinned, &go, &quit],
        )?)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show(app),
            "shown" => send(app, Command::ToggleShown),
            "pinned" => send(app, Command::TogglePinned),
            "go" => send(app, Command::GoTo),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;

    // The log already says why.
    let inside = inside.ok();
    let checks = Checks { shown, pinned };
    let handle = app.clone();
    // Setting a cookie from the main thread would wait for itself.
    std::thread::spawn(move || {
        open_and_work(window, inside, handle, checks, data, commands, received)
    });
    Ok(())
}

fn open_and_work(
    window: tauri::WebviewWindow,
    inside: Option<Inside>,
    handle: AppHandle,
    checks: Checks,
    data: std::path::PathBuf,
    commands: Sender<Command>,
    received: Receiver<Command>,
) {
    let Some(inside) = inside else {
        let said = window.eval(
            "document.body.textContent = 'ToDo-Hub cannot start. \
             The file desktop.log in the data folder says why.';",
        );
        if let Err(error) = said {
            tracing::error!(%error, "cannot open the window");
        }
        return;
    };
    let cookie = Cookie::build((WINDOW_COOKIE, inside.key.clone()))
        .domain("127.0.0.1")
        .path("/")
        .http_only(true)
        .build();
    let opened = window
        .set_cookie(cookie)
        .and_then(|()| window.navigate(inside.origin.clone()));
    if let Err(error) = opened {
        tracing::error!(%error, "cannot open the window");
    }
    Worker {
        handle,
        app: inside.app,
        origin: inside.origin,
        key: inside.key,
        checks,
        commands,
        data,
        screens: Vec::new(),
        put: None,
        theme: None,
    }
    .run(received);
}
