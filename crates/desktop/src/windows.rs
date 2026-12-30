//! A window on the server code running inside this program, a tray icon, and sync. The server
//! listens on this computer only and answers only this window (docs/sync.md).

use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use aon_signin::new_token;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::webview::{Cookie, PageLoadEvent};
use tauri::{AppHandle, Manager, Url, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_dialog::DialogExt;
use todo_hub_server::{App, Config, Desktop, WINDOW_COOKIE};
use todo_hub_sync::{Client, Keeper, Picker, TokenFile};

const WINDOW: &str = "main";
const LOG: &str = "desktop.log";
const LOG_LIMIT: u64 = 1_000_000;

pub fn run() {
    let result = tauri::Builder::default()
        // Must come first: a second start only brings up the running one.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| show(app)))
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| start(app.handle()))
        .on_window_event(|window, event| {
            // Closing hides it: the tray keeps the app and its sync running.
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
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

fn serve(config: Config, picker: Picker) -> Result<Inside, Box<dyn std::error::Error>> {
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
        },
    )?;
    let calendars = app.clone();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    listener.set_nonblocking(true)?;
    let origin = Url::parse(&format!("http://{}/", listener.local_addr()?))?;
    let service = todo_hub_server::router(app).into_make_service_with_connect_info::<SocketAddr>();
    tauri::async_runtime::spawn(async move {
        let served = match tokio::net::TcpListener::from_std(listener) {
            Ok(listener) => axum::serve(listener, service).await,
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
    Ok(Inside { origin, key, code })
}

fn start(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let config = Config::from_env()?;
    std::fs::create_dir_all(&config.data_dir)?;
    log_to(&config.data_dir);
    let web_data = config.data_dir.join("webview");
    let inside = serve(config, folder_dialog(app.clone()));
    if let Err(error) = &inside {
        tracing::error!(%error, "cannot start");
    }

    let blank = Url::parse("about:blank")?;
    let origin = inside.as_ref().ok().map(|inside| inside.origin.origin());
    let code = inside.as_ref().ok().map(|inside| inside.code.clone());
    let builder = WebviewWindowBuilder::new(app, WINDOW, WebviewUrl::External(blank));
    // Development builds only: lets a test drive the real window.
    #[cfg(debug_assertions)]
    let builder = match std::env::var("TODOHUB_DEBUG_BROWSER_ARGS") {
        // The first part is what the window uses anyway.
        Ok(extra) => builder.additional_browser_args(&format!(
            "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection {extra}"
        )),
        Err(_) => builder,
    };
    let window = builder
        .title("ToDo-Hub")
        .inner_size(1100.0, 760.0)
        .min_inner_size(360.0, 480.0)
        // Its cookies and cache stay with the data, also in a test folder.
        .data_directory(web_data)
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
    let mut tray = TrayIconBuilder::new()
        .tooltip("ToDo-Hub")
        .menu(&Menu::with_items(app, &[&open, &quit])?)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show(app),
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
    // Setting a cookie from the main thread would wait for itself.
    std::thread::spawn(move || {
        let opened = match inside {
            Some(inside) => {
                let cookie = Cookie::build((WINDOW_COOKIE, inside.key))
                    .domain("127.0.0.1")
                    .path("/")
                    .http_only(true)
                    .build();
                window
                    .set_cookie(cookie)
                    .and_then(|()| window.navigate(inside.origin))
            }
            None => window.eval(
                "document.body.textContent = 'ToDo-Hub cannot start. \
                 The file desktop.log in the data folder says why.';",
            ),
        };
        if let Err(error) = opened {
            tracing::error!(%error, "cannot open the window");
        }
    });
    Ok(())
}
