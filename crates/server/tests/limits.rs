//! Slow and stalled connections over real sockets, with limits short enough to wait for.

use std::net::SocketAddr;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::routing::{get, post};
use todo_hub_server::{Limits, serve_router};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{sleep, timeout};

const SHORT: Duration = Duration::from_millis(400);
/// Longer than any limit in these tests.
const PATIENCE: Duration = Duration::from_secs(10);
const LARGE: usize = 32 * 1024 * 1024;

fn limits() -> Limits {
    Limits {
        headers: SHORT,
        body: SHORT,
        stalled_write: SHORT,
        connections: 4,
        own_computer: 0,
    }
}

/// In pieces, as a socket takes them: one write of everything at once is buffered whole.
fn large() -> Body {
    let piece = Bytes::from(vec![b'x'; 64 * 1024]);
    Body::from_stream(futures_util::stream::iter(
        std::iter::repeat_n(piece, LARGE / (64 * 1024)).map(Ok::<_, std::io::Error>),
    ))
}

async fn start(limits: Limits) -> SocketAddr {
    let router = Router::new()
        .route("/", get(|| async { "here" }))
        .route(
            "/slow",
            get(|| async {
                sleep(SHORT * 3).await;
                "done"
            }),
        )
        .route(
            "/body",
            post(|body: Bytes| async move { body.len().to_string() }),
        )
        .route("/large", get(|| async { large() }));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(serve_router(
        listener,
        router,
        limits,
        std::future::pending(),
    ));
    address
}

/// Everything until the server closes the connection.
async fn until_closed(stream: &mut TcpStream) -> String {
    let mut answer = Vec::new();
    let _ = timeout(PATIENCE, stream.read_to_end(&mut answer))
        .await
        .expect("the server never closed the connection");
    String::from_utf8_lossy(&answer).into_owned()
}

async fn ask(address: SocketAddr, path: &str) -> String {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    until_closed(&mut stream).await
}

/// Sends a byte now and then and says when the server has had enough.
async fn drip(stream: &mut TcpStream, byte: u8) -> bool {
    for _ in 0..100 {
        if stream.write_all(&[byte]).await.is_err() {
            return true;
        }
        let mut one = [0; 512];
        if let Ok(read) = timeout(SHORT / 4, stream.read(&mut one)).await {
            return !matches!(read, Ok(n) if n > 0) || one.starts_with(b"HTTP/1.1 4");
        }
    }
    false
}

#[tokio::test]
async fn headers_that_drip_in_are_cut_off() {
    let address = start(limits()).await;
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(b"GET / HTTP/1.1\r\nX-Slow: ")
        .await
        .unwrap();
    assert!(drip(&mut stream, b'a').await);
}

#[tokio::test]
async fn a_body_that_drips_in_is_cut_off() {
    let address = start(limits()).await;
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(b"POST /body HTTP/1.1\r\nHost: x\r\nContent-Length: 1000\r\n\r\n")
        .await
        .unwrap();
    assert!(drip(&mut stream, b'a').await);
}

#[tokio::test]
async fn an_idle_kept_connection_is_closed() {
    let address = start(limits()).await;
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n")
        .await
        .unwrap();
    assert!(until_closed(&mut stream).await.ends_with("here"));
}

#[tokio::test]
async fn a_slow_answer_and_a_large_one_arrive_whole() {
    let address = start(limits()).await;
    // Longer than every limit: working on an answer is not a stall.
    assert!(ask(address, "/slow").await.ends_with("done"));
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(b"GET /large HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    // A reader that pauses, as a slow computer does, but goes on.
    let mut got = 0;
    let mut piece = vec![0; 1024 * 1024];
    loop {
        let read = timeout(PATIENCE, stream.read(&mut piece))
            .await
            .unwrap()
            .unwrap();
        if read == 0 {
            break;
        }
        got += read;
        sleep(Duration::from_millis(20)).await;
    }
    assert!(got > LARGE, "got {got}");
}

#[tokio::test]
async fn an_answer_nobody_reads_is_given_up() {
    let address = start(limits()).await;
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(b"GET /large HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    sleep(SHORT * 6).await;
    let mut answer = Vec::new();
    let _ = timeout(PATIENCE, stream.read_to_end(&mut answer))
        .await
        .unwrap();
    assert!(answer.len() < LARGE, "got {}", answer.len());
}

#[tokio::test]
async fn no_more_connections_than_allowed_and_room_again_afterwards() {
    let address = start(Limits {
        headers: PATIENCE / 2,
        connections: 2,
        ..limits()
    })
    .await;
    let first = TcpStream::connect(address).await.unwrap();
    let second = TcpStream::connect(address).await.unwrap();
    sleep(Duration::from_millis(100)).await;
    assert_eq!(ask(address, "/").await, "");
    drop((first, second));
    sleep(Duration::from_millis(200)).await;
    assert!(ask(address, "/").await.ends_with("here"));
}

#[tokio::test]
async fn this_computer_keeps_room_of_its_own() {
    // The container's health check must get through when the network has taken every place.
    let address = start(Limits {
        headers: PATIENCE / 2,
        connections: 1,
        own_computer: 1,
        ..limits()
    })
    .await;
    let _first = TcpStream::connect(address).await.unwrap();
    sleep(Duration::from_millis(100)).await;
    assert!(ask(address, "/").await.ends_with("here"));
}
