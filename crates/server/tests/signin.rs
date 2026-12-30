mod common;

use axum::http::{Request, StatusCode, header};
use common::{PASSWORD, Site};

#[tokio::test]
async fn first_login_needs_the_code_from_the_log() {
    let site = Site::new();
    let mut visitor = site.visitor();
    assert_eq!(visitor.get("/").await.location(), "/setup");
    let page = visitor.get("/setup").await;
    assert_eq!(page.status, StatusCode::OK);
    let code = site.code();
    assert!(!page.body.contains(&code), "the code is never on a page");
    assert!(page.body.contains("sample"));

    let fields = |code: &str, password: &str| [code.to_owned(), password.to_owned()];
    for (code, password, repeat, status) in [
        (
            "0000-0000-0000-0000",
            PASSWORD,
            PASSWORD,
            StatusCode::UNAUTHORIZED,
        ),
        (&code, "short", "short", StatusCode::UNPROCESSABLE_ENTITY),
        (
            &code,
            PASSWORD,
            "something else",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let [code, password] = fields(code, password);
        let answer = visitor
            .post(
                "/setup",
                &[("code", &code), ("password", &password), ("repeat", repeat)],
            )
            .await;
        assert_eq!(answer.status, status);
        assert!(visitor.cookie.is_empty());
    }

    let visitor = site.claimed().await;
    assert!(visitor.cookie.starts_with("todohub_session="));
    assert_eq!(site.visitor().get("/setup").await.location(), "/login");
}

#[tokio::test]
async fn first_login_is_refused_from_outside_the_local_network() {
    let site = Site::new();
    let mut visitor = site.visitor();
    visitor.peer = "203.0.113.9:40000";
    assert_eq!(visitor.get("/setup").await.status, StatusCode::FORBIDDEN);
    let code = site.code();
    let answer = visitor
        .post(
            "/setup",
            &[
                ("code", &code),
                ("password", PASSWORD),
                ("repeat", PASSWORD),
            ],
        )
        .await;
    assert_eq!(answer.status, StatusCode::FORBIDDEN);
    assert_eq!(site.visitor().get("/").await.location(), "/setup");
}

#[tokio::test]
async fn nothing_is_open_without_a_sign_in() {
    let site = Site::new();
    site.claimed().await;
    let mut visitor = site.visitor();
    for path in [
        "/",
        "/upcoming",
        "/lists",
        "/settings",
        "/tasks/x",
        "/tags/x",
    ] {
        let answer = visitor.get(path).await;
        assert_eq!(answer.location(), "/login", "{path}");
    }
    for path in ["/tasks", "/lists", "/tasks/x/done", "/settings/password"] {
        let answer = visitor.post(path, &[("text", "sneaky")]).await;
        assert_eq!(answer.location(), "/login", "{path}");
    }
}

#[tokio::test]
async fn a_write_from_another_site_is_refused() {
    let site = Site::new();
    let mut visitor = site.claimed().await;
    let request = Request::post("/tasks")
        .header(header::ORIGIN, "https://elsewhere.test")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    let answer = visitor.send(request, "text=sneaky".into()).await;
    assert_eq!(answer.status, StatusCode::FORBIDDEN);
    assert!(!visitor.get("/lists").await.body.contains("sneaky"));
}

#[tokio::test]
async fn sign_in_and_out() {
    let site = Site::new();
    site.claimed().await;
    let mut visitor = site.visitor();
    let wrong = visitor
        .post(
            "/login",
            &[("username", "sample"), ("password", "wrong words here")],
        )
        .await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    let unknown = visitor
        .post(
            "/login",
            &[("username", "nobody"), ("password", "wrong words here")],
        )
        .await;
    assert_eq!(unknown.status, StatusCode::UNAUTHORIZED);

    let right = visitor
        .post("/login", &[("username", "Sample"), ("password", PASSWORD)])
        .await;
    assert_eq!(right.location(), "/");
    assert_eq!(visitor.get("/").await.status, StatusCode::OK);

    let old = visitor.cookie.clone();
    visitor.post("/logout", &[]).await;
    visitor.cookie = old;
    assert_eq!(visitor.get("/").await.location(), "/login");
}

#[tokio::test]
async fn ten_wrong_passwords_block_that_address() {
    let site = Site::new();
    site.claimed().await;
    let mut visitor = site.visitor();
    let wrong = [("username", "sample"), ("password", "wrong words here")];
    for _ in 0..10 {
        assert_eq!(
            visitor.post("/login", &wrong).await.status,
            StatusCode::UNAUTHORIZED
        );
    }
    let right = [("username", "sample"), ("password", PASSWORD)];
    assert_eq!(
        visitor.post("/login", &right).await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    visitor.peer = "192.168.0.21:50000";
    assert_eq!(visitor.post("/login", &right).await.location(), "/");
}

#[tokio::test]
async fn a_new_password_ends_the_other_sessions() {
    let site = Site::new();
    let mut here = site.claimed().await;
    let mut there = site.visitor();
    there
        .post("/login", &[("username", "sample"), ("password", PASSWORD)])
        .await;

    let new = "other invented words";
    let wrong = here
        .post(
            "/settings/password",
            &[
                ("current", "not it, sorry"),
                ("password", new),
                ("repeat", new),
            ],
        )
        .await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    let answer = here
        .post(
            "/settings/password",
            &[("current", PASSWORD), ("password", new), ("repeat", new)],
        )
        .await;
    assert_eq!(answer.status, StatusCode::SEE_OTHER, "{}", answer.body);
    assert_eq!(here.get("/").await.status, StatusCode::OK);
    assert_eq!(there.get("/").await.location(), "/login");
}

#[tokio::test]
async fn reset_password_brings_the_setup_code_back() {
    let site = Site::new();
    let mut visitor = site.claimed().await;
    let first = site.code();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_todo-hub"))
        .arg("reset-password")
        .env("TODOHUB_DATA_DIR", site.folder.path())
        .env("AUTH_USERNAME", "sample")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    // The account name stays out of logs that keep what the command prints.
    assert!(!String::from_utf8_lossy(&output.stdout).contains("sample"));
    assert_eq!(visitor.get("/").await.location(), "/setup");
    assert_ne!(site.code(), first);
}

#[tokio::test]
async fn pages_carry_the_security_headers() {
    let site = Site::new();
    let mut visitor = site.claimed().await;
    let page = visitor.get("/").await;
    let header = |name: &str| page.headers[name].to_str().unwrap().to_owned();
    assert!(header("content-security-policy").starts_with("default-src 'self'"));
    assert_eq!(header("referrer-policy"), "same-origin");
    assert_eq!(header("x-content-type-options"), "nosniff");
    assert_eq!(header("cache-control"), "no-store");
}
