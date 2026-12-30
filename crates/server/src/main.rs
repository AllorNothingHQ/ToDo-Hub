use std::net::SocketAddr;

use anyhow::{Context, bail};
use todo_hub_server::{App, Config};
use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let address = todo_hub_server::address_from_env()?;
    match std::env::args().nth(1).as_deref() {
        None => {}
        Some("healthcheck") => return todo_hub_server::healthcheck(address).await,
        Some("reset-password") => {
            return todo_hub_server::reset_password(&Config::from_env()?);
        }
        Some(other) => {
            bail!("unknown command {other:?}; the commands are healthcheck and reset-password")
        }
    }

    tracing_subscriber::fmt().init();
    let app = App::open(Config::from_env()?, |code| {
        tracing::info!("First login: setup code {code}");
    })?;
    app.start_calendar_fetching();
    let listener = TcpListener::bind(address)
        .await
        .with_context(|| format!("cannot listen on {address}"))?;
    tracing::info!(%address, version = env!("CARGO_PKG_VERSION"), "ToDo-Hub is running");
    let service = todo_hub_server::router(app).into_make_service_with_connect_info::<SocketAddr>();
    axum::serve(listener, service)
        .with_graceful_shutdown(stop_signal())
        .await?;
    Ok(())
}

/// Waits for Ctrl+C, or for the stop signal Docker sends.
async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = terminate.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
