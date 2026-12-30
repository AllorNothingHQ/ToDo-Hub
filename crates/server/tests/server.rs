use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

const BIN: &str = env!("CARGO_BIN_EXE_todo-hub");

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_address() -> SocketAddr {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
}

fn healthcheck(address: SocketAddr) -> bool {
    Command::new(BIN)
        .arg("healthcheck")
        .env("TODOHUB_ADDR", address.to_string())
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
}

#[tokio::test]
async fn healthz_answers_ok() {
    let answer = todo_hub_server::router()
        .oneshot(Request::get("/healthz").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    let body = answer.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&body[..], b"ok");
}

#[tokio::test]
async fn unknown_page_is_not_found() {
    let answer = todo_hub_server::router()
        .oneshot(Request::get("/nothing-here").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(answer.status(), StatusCode::NOT_FOUND);
}

#[test]
fn healthcheck_follows_the_running_server() {
    let address = free_address();
    assert!(!healthcheck(address), "no server runs yet");

    let _server = Server(
        Command::new(BIN)
            .env("TODOHUB_ADDR", address.to_string())
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let start = Instant::now();
    while !healthcheck(address) {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "server never became healthy"
        );
        std::thread::sleep(Duration::from_millis(100));
    }

    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .write_all(b"GET /healthz HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
}

#[test]
fn a_bad_address_stops_the_server_with_a_clear_message() {
    let output = Command::new(BIN)
        .env("TODOHUB_ADDR", "not an address")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("TODOHUB_ADDR"));
}
