//! The ToDo-Hub web server.

use std::net::SocketAddr;
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use axum::Router;
use axum::routing::get;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// This computer only. The container opens the port to the network itself.
const DEFAULT_ADDRESS: &str = "127.0.0.1:20190";
const HEALTHCHECK_LIMIT: Duration = Duration::from_secs(3);

/// Builds every route the server answers.
pub fn router() -> Router {
    Router::new().route("/healthz", get(|| async { "ok" }))
}

/// The address to listen on, from `TODOHUB_ADDR`.
pub fn address_from_env() -> anyhow::Result<SocketAddr> {
    let text = match std::env::var("TODOHUB_ADDR") {
        Ok(text) => text,
        Err(std::env::VarError::NotPresent) => DEFAULT_ADDRESS.to_owned(),
        Err(error) => return Err(error).context("TODOHUB_ADDR is not readable"),
    };
    text.parse()
        .with_context(|| format!("TODOHUB_ADDR must look like {DEFAULT_ADDRESS}, not {text:?}"))
}

/// Asks the running server on this computer whether it is healthy.
pub async fn healthcheck(mut address: SocketAddr) -> anyhow::Result<()> {
    if address.ip().is_unspecified() {
        address.set_ip(match address {
            SocketAddr::V4(_) => std::net::Ipv4Addr::LOCALHOST.into(),
            SocketAddr::V6(_) => std::net::Ipv6Addr::LOCALHOST.into(),
        });
    }
    let Ok(result) = tokio::time::timeout(HEALTHCHECK_LIMIT, ask_health(address)).await else {
        bail!("no answer from {address} in time");
    };
    result
}

async fn ask_health(address: SocketAddr) -> anyhow::Result<()> {
    let mut stream = TcpStream::connect(address).await?;
    let request = format!("GET /healthz HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await?;
    ensure!(
        answer.starts_with("HTTP/1.1 200 "),
        "the server is not healthy"
    );
    Ok(())
}
