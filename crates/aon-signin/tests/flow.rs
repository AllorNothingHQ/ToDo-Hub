//! Runs the single sign-on client over real HTTP against a small fake provider on loopback.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aon_signin::{Clock, OidcError, SSO_MAX_ANSWER, SSO_REFRESH, Sso, SsoConfig, SsoOutcome, pkce_challenge, unix_now};
use data_encoding::BASE64URL_NOPAD;
use http::{HeaderMap, HeaderValue};
use serde_json::json;

#[derive(Default)]
struct State {
    mode: &'static str,
    secret: String,
    discoveries: usize,
    elsewhere: usize,
    grants: HashMap<String, HashMap<String, String>>,
}

struct Provider {
    url: String,
    state: Arc<Mutex<State>>,
}

fn form(text: &str) -> HashMap<String, String> {
    form_urlencoded::parse(text.as_bytes()).into_owned().collect()
}

impl Provider {
    fn new(secret: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State { secret: secret.into(), ..State::default() }));
        let (base, shared) = (url.clone(), state.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (base, shared) = (base.clone(), shared.clone());
                std::thread::spawn(move || answer(stream, &base, &shared));
            }
        });
        Self { url, state }
    }

    fn sso(&self) -> Sso {
        let config = SsoConfig {
            issuer: self.url.clone(),
            client_id: "app".into(),
            client_secret: "test-secret".into(),
            redirect_url: "http://app.test/auth/oidc/callback".into(),
            ..SsoConfig::default()
        };
        Sso::new(config).unwrap().unwrap().with_cookie("app_oidc")
    }

    /// Plays the browser at the provider and returns the query of the callback.
    fn authorize(&self, url: &str) -> String {
        let request = form(url.strip_prefix(&format!("{}/authorize?", self.url)).unwrap());
        assert_eq!((&*request["client_id"], &*request["response_type"]), ("app", "code"));
        let mut state = self.state.lock().unwrap();
        let code = format!("code-{}", state.grants.len());
        let query = format!("code={code}&state={}", request["state"]);
        state.grants.insert(code, request);
        query
    }
}

fn answer(mut stream: TcpStream, base: &str, state: &Mutex<State>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let (mut first, mut length, mut content_type) = (String::new(), 0, String::new());
    reader.read_line(&mut first).unwrap();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let Some((name, value)) = line.trim().split_once(": ") else { break };
        match name.to_ascii_lowercase().as_str() {
            "content-length" => length = value.parse().unwrap(),
            "content-type" => content_type = value.to_owned(),
            _ => {}
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let doc = json!({"issuer": base, "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token")})
    .to_string();
    let mut state = state.lock().unwrap();
    let path = first.split(' ').nth(1).unwrap_or_default();
    let (status, extra, text) = match path {
        "/.well-known/openid-configuration" => {
            state.discoveries += 1;
            match state.mode {
                "redirect" => ("302 Found", "Location: /elsewhere\r\n", doc),
                "at the limit" => ("200 OK", "", format!("{}{doc}", " ".repeat(SSO_MAX_ANSWER - doc.len()))),
                "too long" => ("200 OK", "", format!("{}{doc}", " ".repeat(SSO_MAX_ANSWER + 1 - doc.len()))),
                _ => ("200 OK", "", doc),
            }
        }
        "/token" => {
            assert_eq!(content_type, "application/x-www-form-urlencoded");
            let sent = form(std::str::from_utf8(&body).unwrap());
            let grant = state.grants.get(&sent["code"]);
            let good = grant.is_some_and(|g| {
                sent["grant_type"] == "authorization_code"
                    && sent["client_id"] == g["client_id"]
                    && sent["redirect_uri"] == g["redirect_uri"]
                    && sent.get("client_secret") == Some(&state.secret)
                    && pkce_challenge(&sent["code_verifier"]) == g["code_challenge"]
            });
            match grant {
                Some(_) if good && state.mode == "no id_token" => {
                    ("200 OK", "", json!({"access_token": "at"}).to_string())
                }
                Some(g) if good => {
                    let now = unix_now();
                    let claims = json!({"iss": base, "aud": "app", "sub": "user-1", "nonce": g["nonce"],
                        "iat": now, "exp": now + 300});
                    let part = |v: serde_json::Value| BASE64URL_NOPAD.encode(v.to_string().as_bytes());
                    let token = format!("{}.{}.c2ln", part(json!({"alg": "RS256"})), part(claims));
                    ("200 OK", "", json!({"id_token": token}).to_string())
                }
                _ => ("400 Bad Request", "", json!({"error": "invalid_grant"}).to_string()),
            }
        }
        _ => {
            state.elsewhere += 1;
            ("200 OK", "", doc)
        }
    };
    drop(state);
    let _ =
        write!(stream, "HTTP/1.1 {status}\r\n{extra}Connection: close\r\nContent-Length: {}\r\n\r\n{text}", text.len());
}

fn round_trip(sso: &Sso, provider: &Provider, account: Option<&str>) -> Result<SsoOutcome, OidcError> {
    let begun = match account {
        None => sso.begin(false),
        Some(account) => sso.begin_link(account, false),
    }
    .unwrap();
    let cookie = begun.cookie.to_str().unwrap().split(';').next().unwrap();
    assert!(cookie.starts_with("app_oidc="));
    let headers: HeaderMap = [(http::header::COOKIE, HeaderValue::from_str(cookie).unwrap())].into_iter().collect();
    sso.finish(&provider.authorize(&begun.url), &headers, false).result
}

#[test]
fn sign_in_and_link() {
    let provider = Provider::new("test-secret");
    let sso = provider.sso();
    let key = format!("{}|user-1", provider.url);
    match round_trip(&sso, &provider, None).unwrap() {
        SsoOutcome::SignIn(claims) => assert_eq!(claims.key(), key),
        SsoOutcome::Link { .. } => panic!("a sign-in became a link"),
    }
    match round_trip(&sso, &provider, Some("aon0829")).unwrap() {
        SsoOutcome::Link { account, claims } => assert_eq!((account.as_str(), claims.key()), ("aon0829", key)),
        SsoOutcome::SignIn(_) => panic!("a link became a sign-in"),
    }
    provider.state.lock().unwrap().mode = "no id_token";
    assert_eq!(round_trip(&sso, &provider, None).unwrap_err().kind(), "id_token");
    provider.state.lock().unwrap().mode = "";
    provider.state.lock().unwrap().secret = "changed".into();
    assert_eq!(round_trip(&sso, &provider, None).unwrap_err().kind(), "token");
}

#[test]
fn redirects_long_answers_and_shared_discovery() {
    let provider = Provider::new("test-secret");
    let clock = Clock::manual(unix_now());
    let sso = provider.sso().with_clock(clock.clone());
    for mode in ["redirect", "too long"] {
        provider.state.lock().unwrap().mode = mode;
        assert_eq!(sso.discover().unwrap_err().kind(), "discovery", "{mode}");
    }
    provider.state.lock().unwrap().mode = "at the limit";
    for round in 3..5 {
        std::thread::scope(|s| {
            for _ in 0..30 {
                s.spawn(|| sso.begin(false).unwrap());
            }
        });
        let state = provider.state.lock().unwrap();
        assert_eq!((state.discoveries, state.elsewhere), (round, 0));
        clock.advance(SSO_REFRESH);
    }
}

#[test]
fn a_silent_provider_is_given_up() {
    // It accepts the connection and never answers. The client must stop by itself.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let config = SsoConfig {
        issuer: format!("http://{}", listener.local_addr().unwrap()),
        client_id: "app".into(),
        redirect_url: "http://app.test/cb".into(),
        ..SsoConfig::default()
    };
    let sso = Sso::new(config).unwrap().unwrap();
    let started = std::time::Instant::now();
    assert_eq!(sso.discover().unwrap_err().kind(), "discovery");
    let took = started.elapsed();
    assert!(took >= Duration::from_secs(14) && took < Duration::from_secs(20), "{took:?}");
}

#[test]
fn a_provider_on_this_machine_is_never_asked_through_a_proxy() {
    // The proxy settings are environment variables, so the sign-in runs again in a process of its own.
    let done = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "sign_in_and_link"])
        .envs([("HTTP_PROXY", "http://127.0.0.1:9"), ("ALL_PROXY", "http://127.0.0.1:9")])
        .envs([("http_proxy", "http://127.0.0.1:9"), ("NO_PROXY", ""), ("no_proxy", "")])
        .output()
        .unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stdout));
}
