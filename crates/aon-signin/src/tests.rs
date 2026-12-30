//! Unit tests that the shared cases cannot express.

use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use http::{HeaderMap, HeaderValue, Method};

use crate::*;

/// A setup code whose announced codes are captured, as an app's tests do it (S-SETUP-8).
pub(crate) fn captured() -> (SetupCode, Arc<Mutex<Vec<String>>>) {
    let shown = Arc::new(Mutex::new(Vec::new()));
    let copy = shown.clone();
    (SetupCode::new(move |code| copy.lock().unwrap().push(code.to_owned())), shown)
}

#[cfg(feature = "oidc")]
pub(crate) fn id_token(header: Option<&serde_json::Value>, claims: &serde_json::Value) -> String {
    let part = |v: &serde_json::Value| data_encoding::BASE64URL_NOPAD.encode(v.to_string().as_bytes());
    let usual = serde_json::json!({"alg": "RS256", "kid": "main", "typ": "JWT"});
    format!("{}.{}.c2ln", part(header.unwrap_or(&usual)), part(claims))
}

fn request<'a>(method: &'a Method, peer: &str, headers: &'a HeaderMap) -> RequestInfo<'a> {
    RequestInfo { method, host: "app.local", peer: peer.to_owned(), headers, tls: false }
}

fn map(list: &[(&'static str, &'static str)]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (k, v) in list {
        headers.append(*k, HeaderValue::from_static(v));
    }
    headers
}

// --- passwords -------------------------------------------------------------------------------

#[test]
fn hash_round_trip() {
    let hash = hash_password("a long enough password");
    assert!(hash.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"), "{hash}");
    assert_eq!(verify("a long enough password", &hash), Verified { ok: true, needs_rehash: false });
    assert_eq!(verify("a long enough passwore", &hash), Verified::default());
    assert_ne!(hash, hash_password("a long enough password"), "the salt must be random");
    verify_dummy("x");
}

#[test]
fn weaker_argon2id_asks_for_a_new_hash() {
    let salt = [7; 16];
    let params = argon2::Params::new(64, 1, 1, Some(32)).unwrap();
    let mut key = [0; 32];
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password_into(b"pw", &salt, &mut key)
        .unwrap();
    let b64 = data_encoding::BASE64_NOPAD;
    let hash = format!("$argon2id$v=19$m=64,t=1,p=1${}${}", b64.encode(&salt), b64.encode(&key));
    assert_eq!(verify("pw", &hash), Verified { ok: true, needs_rehash: true });
}

#[test]
fn broken_hashes_are_a_wrong_password() {
    let salt_key = "AAAAAAAAAAAAAAAAAAAAAA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    for hash in [
        "$argon2id$".to_owned(),
        format!("$argon2id$v=16$m=19456,t=2,p=1${salt_key}"),
        format!("$argon2id$v=19$m=0,t=2,p=1${salt_key}"),
        format!("$argon2id$v=19$m=19456,t=0,p=1${salt_key}"),
        format!("$argon2id$v=19$m=19456,t=2,p=0${salt_key}"),
        format!("$argon2id$v=19$m=+19456,t=2,p=1${salt_key}"),
        format!("$argon2id$v=19$m=99999999999,t=2,p=1${salt_key}"),
        format!("$argon2id$v=19$m=19456,t=2${salt_key}"),
        format!("$argon2id$v=19$m=19456,t=2,p=1,x=1${salt_key}"),
        format!("$argon2id$v=19$m=19456,t=2,p=1${salt_key}$"),
        "$argon2id$v=19$m=19456,t=2,p=1$AAAAAAAAAAAAAAAAAAAAAA$".to_owned(),
        format!("$scrypt$ln=0,r=8,p=1${salt_key}"),
        format!("$scrypt$ln=31,r=8,p=1${salt_key}"),
        format!("$scrypt$ln=4,r=0,p=1${salt_key}"),
        format!("$scrypt$ln=4,r=65536,p=65536${salt_key}"),
        "$scrypt$ln=4,r=8,p=1$AAAA$".to_owned(),
        format!("$pbkdf2-sha256$0${salt_key}"),
        format!("$pbkdf2-sha256$10000001${salt_key}"),
        "$pbkdf2-sha256$1$AAAA$".to_owned(),
        "$pbkdf2-sha256$1$A\u{e9}$AAAA".to_owned(),
        "$2b$12$tooshort".to_owned(),
        "$2b$99$2q/cEjUjhBtcID8SW2ZrSuQ3DoLOEoqjlWxlTHYCRiQftTg34S0Qm".to_owned(),
    ] {
        assert_eq!(verify("", &hash), Verified::default(), "{hash}");
        let max = ArgonCost { memory: 19456, time: 2, threads: 1 };
        assert_eq!(verify_bounded("", &hash, max), Verified::default(), "{hash}");
    }
}

#[test]
fn a_very_long_password_costs_nothing() {
    let hash = hash_password(&"x".repeat(1025));
    assert!(!verify(&"x".repeat(1025), &hash).ok);
}

// --- setup code ------------------------------------------------------------------------------

#[test]
fn setup_code() {
    let (setup, shown) = captured();
    assert!(!setup.active());
    setup.ensure();
    setup.ensure();
    let first = shown.lock().unwrap()[0].clone();
    assert_eq!(shown.lock().unwrap().len(), 1);
    assert!(first.len() == 19 && first.matches('-').count() == 3, "{first}");
    assert!(first.replace('-', "").chars().all(|c| "0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(c)), "{first}");
    for _ in 0..MAX_SETUP_TRIES - 1 {
        assert!(!setup.check("0000-0000-0000-000X"));
    }
    assert_eq!(shown.lock().unwrap().len(), 1, "renewed too early");
    assert!(setup.check(&first.to_lowercase()));
    assert!(!setup.active() && !setup.check(&first), "code used twice");
    setup.ensure();
    let second = shown.lock().unwrap()[1].clone();
    for _ in 0..MAX_SETUP_TRIES {
        assert!(!setup.check("nope"));
    }
    assert_eq!(shown.lock().unwrap().len(), 3);
    assert!(!setup.check(&second), "the old code still works");
}

#[test]
fn setup_claim_busy_failed_and_panic() {
    let (setup, shown) = captured();
    setup.ensure();
    let code = shown.lock().unwrap()[0].clone();
    let (inside, entered) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    std::thread::scope(|s| {
        let first = s.spawn(|| {
            setup.claim(&code, move || {
                inside.send(()).unwrap();
                wait.recv().unwrap();
                Err("save failed")
            })
        });
        entered.recv().unwrap();
        assert!(setup.active(), "a reserved code is still waiting");
        assert_eq!(setup.claim(&code, || Ok::<_, ()>(())), Err(ClaimError::Busy));
        assert!(!setup.check(&code));
        release.send(()).unwrap();
        assert_eq!(first.join().unwrap(), Err(ClaimError::Failed("save failed")));
    });
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        setup.claim(&code, || -> Result<(), ()> { panic!("boom") })
    }));
    assert!(panicked.is_err());
    drop(setup.reserve(&code).unwrap()); // an async handler that was cancelled
    assert_eq!(setup.claim(&code, || Ok::<_, ()>(())), Ok(()));
    assert_eq!(shown.lock().unwrap().len(), 1, "busy or failed claims counted as wrong tries");
}

#[test]
fn many_claims_with_one_code_give_one_success() {
    let (setup, shown) = captured();
    setup.ensure();
    let code = shown.lock().unwrap()[0].clone();
    let won = std::thread::scope(|s| {
        let all: Vec<_> = (0..20).map(|_| s.spawn(|| setup.claim(&code, || Ok::<_, ()>(())).is_ok())).collect();
        all.into_iter().filter(|_| true).map(|t| t.join().unwrap()).filter(|ok| *ok).count()
    });
    assert_eq!(won, 1);
}

// --- sessions and cross-site writes ----------------------------------------------------------

#[test]
fn tokens_and_cookies() {
    let (a, b) = (new_token(""), new_token("hh_"));
    assert_eq!(a.len(), 43);
    assert!(b.starts_with("hh_") && b[3..] != a);
    assert_eq!(hash_token("abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    let cookie = session_cookie("s", "tok", true, SESSION_MAX_AGE);
    assert_eq!(cookie, "s=tok; Path=/; Max-Age=2592000; HttpOnly; Secure; SameSite=Lax");
    assert!(cookie.is_sensitive());
    let gone = session_cookie("s", "tok", false, Duration::ZERO);
    assert_eq!(gone, "s=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax");
    let odd = session_cookie("s", "a;\r\nb\u{e9}", false, SESSION_MAX_AGE);
    assert_eq!(odd, "s=ab; Path=/; Max-Age=2592000; HttpOnly; SameSite=Lax");
}

#[test]
fn cookies_are_read_from_every_header_line() {
    let headers = map(&[("cookie", "a=1; ss=no"), ("cookie", "s=yes; s=second")]);
    assert_eq!(read_cookie(&headers, "s"), Some("yes"));
    assert_eq!(read_cookie(&headers, "S"), None);
    assert_eq!(read_cookie(&HeaderMap::new(), "s"), None);
}

#[test]
fn write_from_forms_and_scripts() {
    let p = Proxies::default();
    let form = ("content-type", "application/x-www-form-urlencoded");
    let same = ("origin", "http://app.local");
    let ok = |list: &[(&'static str, &'static str)]| {
        p.check_write(&request(&Method::POST, "192.168.1.5:1", &map(list)), &[], &[])
    };
    assert!(!ok(&[form]));
    assert!(ok(&[form, same]));
    assert!(!ok(&[form, same, ("sec-fetch-site", "cross-site")]));
    assert!(ok(&[("content-type", "application/json; charset=utf-8")]));
    assert!(!ok(&[("content-type", "application/json-seq2"), ("origin", "http://app.local@evil.example")]));
    assert!(!ok(&[("content-type", "application/json"), ("origin", "http://evil.example/app.local")]));
    assert!(!ok(&[("content-type", "application/json"), ("origin", "app.local")]));
}

#[test]
fn undecodable_headers_count_as_present() {
    let p = Proxies::default();
    for name in ["origin", "sec-fetch-site"] {
        let mut headers = map(&[("content-type", "application/json")]);
        headers.insert(name, HeaderValue::from_bytes(b"\xff").unwrap());
        assert!(!p.check_write(&request(&Method::POST, "127.0.0.1:1", &headers), &[], &[]), "{name}");
    }
    let mut headers = HeaderMap::new();
    headers.insert("cf-connecting-ip", HeaderValue::from_bytes(b"\xff").unwrap());
    let r = request(&Method::GET, "127.0.0.1:1", &headers);
    assert!(!p.client(&r).local && !is_machine(&r));
}

#[test]
fn the_null_origin_cannot_be_allowed() {
    let headers = map(&[("origin", "null")]);
    let allowed = ["null".to_owned()];
    assert!(!Proxies::default().check_origin(&request(&Method::POST, "10.0.0.1", &headers), &allowed));
}

#[test]
fn an_empty_host_matches_nothing() {
    let headers = map(&[("origin", "http://")]);
    let mut r = request(&Method::POST, "127.0.0.1:1", &headers);
    r.host = "";
    assert!(!Proxies::default().check_write(&r, &[], &[]));
}

// --- addresses -------------------------------------------------------------------------------

#[test]
fn request_info_from_http_parts() {
    let peer = "[::ffff:192.168.1.5]:99".parse().unwrap();
    let info = |uri: &str, host: Option<&str>| {
        let mut b = http::Request::builder().uri(uri);
        if let Some(host) = host {
            b = b.header("host", host);
        }
        let (parts, ()) = b.body(()).unwrap().into_parts();
        let r = RequestInfo::new(&parts, peer);
        (r.host.to_owned(), Proxies::default().client(&r).address)
    };
    assert_eq!(info("/x", Some("app.local:80")), ("app.local:80".into(), "192.168.1.5".into()));
    assert_eq!(info("https://h2.local/x", None).0, "h2.local"); // HTTP/2 sends no Host header
    assert_eq!(info("/x", None).0, "");
}

#[test]
fn every_forwarded_for_line_is_read() {
    // A proxy may add its own line under one that the client sent.
    let (p, _) = Proxies::parse("10.0.0.2");
    let headers = map(&[("x-forwarded-for", "192.168.1.5"), ("x-forwarded-for", "203.0.113.9")]);
    let got = p.client(&request(&Method::GET, "10.0.0.2:1", &headers));
    assert_eq!((got.address.as_str(), got.local), ("203.0.113.9", false));
}

#[test]
fn proxy_list() {
    let (p, bad) = Proxies::parse(
        " 172.18.0.9/16, 10.0.0.2 ,, fd00::/8,::ffff:192.0.2.0/120, x, 1.2.3.4/33, 1.2.3.4/+8, ::1/129, 1.2.3.4/",
    );
    assert_eq!(bad, ["x", "1.2.3.4/33", "1.2.3.4/+8", "::1/129", "1.2.3.4/"]);
    for (ip, want) in [
        ("172.18.255.1", true),
        ("172.19.0.1", false),
        ("10.0.0.2", true),
        ("::ffff:10.0.0.2", true),
        ("10.0.0.3", false),
        ("fd12::1", true),
        ("fe80::1", false),
        ("192.0.2.77", true),
        ("not-an-ip", false),
        ("", false),
    ] {
        assert_eq!(p.trusted(ip), want, "{ip}");
    }
    assert!(Proxies::parse("0.0.0.0/0").0.trusted("8.8.8.8"));
    assert!(!Proxies::parse("0.0.0.0/0").0.trusted("::1"));
    assert!(Proxies::parse("::/0").0.trusted("::1"));
    assert!(!Proxies::default().trusted("127.0.0.1"));
}

#[test]
fn link_local_with_a_zone() {
    let r = request(&Method::GET, "[fe80::1%3]:80", http_empty());
    let got = Proxies::default().client(&r);
    assert_eq!((got.address.as_str(), got.local), ("fe80::1", true));
}

fn http_empty() -> &'static HeaderMap {
    static EMPTY: std::sync::LazyLock<HeaderMap> = std::sync::LazyLock::new(HeaderMap::new);
    &EMPTY
}

#[test]
fn https_and_proxy_user() {
    let (p, _) = Proxies::parse("10.0.0.2");
    let headers = map(&[("x-forwarded-proto", "https"), ("remote-user", " aon0829 ")]);
    let far = request(&Method::GET, "10.0.0.9:1", &headers);
    assert!(!p.is_https(&far) && p.proxy_user(&far, "Remote-User").is_none(), "untrusted peer believed");
    let near = request(&Method::GET, "10.0.0.2:1", &headers);
    assert!(p.is_https(&near));
    assert_eq!(p.proxy_user(&near, "Remote-User"), Some("aon0829"));
    assert_eq!(p.proxy_user(&near, ""), None, "off without the setting");
    let two = map(&[("remote-user", "admin"), ("remote-user", "guest")]);
    assert_eq!(p.proxy_user(&request(&Method::GET, "10.0.0.2:1", &two), "Remote-User"), None, "two names");
    let mut tls = far;
    tls.tls = true;
    assert!(p.is_https(&tls));
}

// --- limiter ---------------------------------------------------------------------------------

#[test]
fn limiter_options() {
    let clock = Clock::manual(0);
    let options = LimiterOptions { max: 3, window: Duration::from_secs(60), ..LimiterOptions::default() };
    let l = Limiter::with(options, clock.clone());
    let key = limit_key("1.2.3.4", "AON0829");
    assert_eq!(key, limit_key("1.2.3.4", "aon0829"));
    for _ in 0..3 {
        assert!(!l.blocked(&key));
        l.fail(&key);
    }
    assert!(l.blocked(&key));
    clock.advance(Duration::from_secs(61));
    assert!(!l.blocked(&key), "the window did not end");
    l.fail(&key);
    l.success(&key);
    assert!(!l.blocked(&key));
}

/// Every request passes or fails the check before the first one finishes its password hash (S-RATE-5).
#[test]
fn a_burst_gets_no_more_guesses_than_the_limit() {
    const REQUESTS: usize = 100;
    let burst = |name: fn(usize) -> String| {
        let (limiter, all_checked) = (&Limiter::new(), &std::sync::Barrier::new(REQUESTS));
        std::thread::scope(|s| {
            let request = move |i| {
                let attempt = limiter.attempt(&limit_key("203.0.113.9", &name(i)));
                all_checked.wait(); // the hash: nobody has an answer before all have asked
                attempt.is_some()
            };
            let threads: Vec<_> = (0..REQUESTS).map(|i| s.spawn(move || request(i))).collect();
            threads.into_iter().map(|t| t.join().unwrap()).filter(|allowed| *allowed).count()
        })
    };
    assert_eq!(burst(|_| "aon0829".to_owned()), 10);
    assert_eq!(burst(|i| format!("user{i}")), 50);
}

#[test]
fn a_dropped_attempt_stays_counted() {
    let l = Limiter::new();
    for _ in 0..10 {
        drop(l.attempt("a|x"));
    }
    assert!(l.attempt("a|x").is_none());
}

#[test]
fn limiter_key_without_an_address() {
    let l = Limiter::new();
    for i in 0..200 {
        l.fail(&format!("own key {i}"));
    }
    assert!(!l.blocked("own key 1") && !l.blocked("other"));
}

#[test]
fn limiter_forgets_old_keys() {
    let clock = Clock::manual(0);
    let l = Limiter::with(LimiterOptions::default(), clock.clone());
    for i in 0..10_000 {
        l.fail(&limit_key(&format!("a{i}"), "x"));
    }
    clock.advance(Duration::from_secs(901));
    l.fail(&limit_key("b", "x"));
    assert_eq!(l.len(), 1);
}

#[test]
fn a_window_of_zero_is_the_default() {
    let l = Limiter::with(LimiterOptions { window: Duration::ZERO, ..LimiterOptions::default() }, Clock::manual(0));
    (0..10).for_each(|_| l.fail("a|x"));
    assert_eq!(l.window(), Duration::from_secs(15 * 60));
    assert!(l.blocked("a|x"));
}

#[test]
fn a_broken_cookie_does_not_hide_the_others() {
    let mut headers = HeaderMap::new();
    headers.append("cookie", HeaderValue::from_bytes(b"other=\xff; s=good; bad=\xe9").unwrap());
    assert_eq!(read_cookie(&headers, "s"), Some("good"));
    assert_eq!(read_cookie(&headers, "bad"), None);
}

#[test]
fn request_debug_has_no_cookie() {
    let headers = map(&[("cookie", "s=the-token"), ("authorization", "Bearer the-token")]);
    assert!(!format!("{:?}", request(&Method::GET, "10.0.0.1", &headers)).contains("the-token"));
}

// --- optional parts --------------------------------------------------------------------------

#[cfg(feature = "second-step")]
mod second_step {
    use super::*;

    #[test]
    fn totp_round_trip() {
        let secret = new_totp_secret();
        assert_eq!(secret.len(), 32);
        assert_ne!(secret, new_totp_secret());
        let now = unix_now();
        let code = totp_code(&secret, now).unwrap();
        let step = totp_verify(&secret, &code, 0, now).expect("own code refused");
        assert_eq!(step, totp_step(now));
        assert_eq!(totp_verify(&secret, &code, step, now), None, "replay accepted");
        assert_eq!(totp_code("not base32!", now), None);
        assert_eq!(totp_code("", now), None);
        assert_eq!(totp_verify(&secret, &code, 0, -100), None);
    }

    #[test]
    fn backup_codes() {
        let set = new_backup_codes();
        assert_eq!((set.codes.len(), set.hashes.len()), (BACKUP_CODE_COUNT, BACKUP_CODE_COUNT));
        for (i, code) in set.codes.iter().enumerate() {
            assert_eq!((code.len(), &hash_backup_code(code)), (19, &set.hashes[i]));
            assert!(!set.codes[..i].contains(code));
        }
        let rest = use_backup_code(&set.codes[3].to_lowercase(), &set.hashes).unwrap();
        assert_eq!(rest.len(), BACKUP_CODE_COUNT - 1);
        assert_eq!(use_backup_code(&set.codes[3], &rest), None, "used twice");
    }

    #[test]
    fn busy_cancelled_and_full() {
        let options = SecondStepOptions { max: 2, ..SecondStepOptions::default() };
        let pending = SecondStep::with(options, Clock::system());
        let token = pending.begin("aon0829").unwrap();
        let running = pending.begin_check(&token).unwrap();
        assert_eq!(running.user(), "aon0829");
        assert!(matches!(pending.check(&token, |_| Ok::<_, ()>(true)), Err(CheckError::Busy)));
        drop(running); // cancelled: not a wrong try
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = pending.check(&token, |_| -> Result<bool, ()> { panic!("boom") });
        }));
        assert!(panicked.is_err());
        assert!(matches!(pending.check(&token, |_| Ok::<_, ()>(true)), Ok(Checked::Right { .. })));
        let a = pending.begin("a").unwrap();
        pending.begin("b").unwrap();
        assert_eq!(pending.begin("c"), Err(PendingFull));
        pending.end(&a);
        assert_eq!(pending.peek(&a), None);
        pending.begin("c").unwrap();
    }

    #[test]
    fn one_token_makes_one_session() {
        let pending = SecondStep::new();
        let token = pending.begin("aon0829").unwrap();
        let won = std::thread::scope(|s| {
            let all: Vec<_> = (0..20)
                .map(|_| s.spawn(|| matches!(pending.check(&token, |_| Ok::<_, ()>(true)), Ok(Checked::Right { .. }))))
                .collect();
            all.into_iter().map(|t| t.join().unwrap()).filter(|ok| *ok).count()
        });
        assert_eq!(won, 1);
    }
}

#[cfg(feature = "oidc")]
mod oidc {
    use super::*;

    fn config() -> OidcConfig {
        OidcConfig {
            issuer: "https://idp.example/".into(),
            client_id: "c".into(),
            redirect_url: "https://app.example/cb".into(),
            authorization_endpoint: "https://idp.example/auth?x=1".into(),
            ..OidcConfig::default()
        }
    }

    #[test]
    fn pending_cap() {
        let clock = Clock::manual(0);
        let oidc = Oidc::with(OidcConfig { max_pending: 2, ..config() }, clock.clone());
        assert!(oidc.start().unwrap().url.starts_with("https://idp.example/auth?x=1&response_type=code&"));
        oidc.start().unwrap();
        assert_eq!(oidc.start().unwrap_err().kind(), "full");
        clock.advance(OIDC_STATE_TTL);
        oidc.start().unwrap();
    }

    #[test]
    fn checks_with_its_own_settings() {
        let oidc = Oidc::with(config(), Clock::manual(1000));
        let start = oidc.start().unwrap();
        let query: std::collections::HashMap<String, String> =
            form_urlencoded::parse(start.url.split_once('?').unwrap().1.as_bytes()).into_owned().collect();
        let back = oidc.callback(&format!("state={}&code=x%2By", query["state"]), &start.binding).unwrap();
        assert_eq!(back.code, "x+y");
        let claims = serde_json::json!({"iss": "https://idp.example", "aud": "c", "sub": "s1",
            "exp": 2000, "iat": 990, "nonce": query["nonce"]});
        assert_eq!(oidc.check_id_token(&id_token(None, &claims), &back).unwrap().key(), "https://idp.example|s1");
    }

    #[test]
    fn odd_endpoints() {
        for url in [
            "https:/idp.example/a",
            "https:idp.example",
            "https:\\\\idp.example",
            " https://idp.example",
            "https://idp.example/a b",
            "http://127.1/",
            "http://2130706433/",
            "http://localhost\\@evil.example/",
            "http://localhost@evil.example/",
            "https://@idp.example/",
            "https://:443/",
            "http://[::2]/",
            "//idp.example/",
        ] {
            assert!(check_endpoint(url).is_err(), "{url}");
        }
        assert!(check_endpoint("http://LOCALHOST/").is_ok());
        assert!(check_endpoint("http://[::ffff:127.0.0.1]/").is_ok());
    }

    #[test]
    fn debug_output_has_no_secret() {
        let oidc = Oidc::new(config());
        let start = oidc.start().unwrap();
        assert!(!format!("{start:?}").contains(&start.binding));
        let state = start.url.split_once("&state=").unwrap().1.split('&').next().unwrap().to_owned();
        assert!(!format!("{start:?} {oidc:?}").contains(&state));
        let back = oidc.callback(&format!("state={state}&code=the-code"), &start.binding).unwrap();
        let shown = format!("{back:?}");
        assert!(![&back.code, &back.verifier, &back.nonce].iter().any(|s| shown.contains(s.as_str())));
    }
}

#[cfg(feature = "seal")]
mod seal {
    use super::*;
    use std::path::{Path, PathBuf};

    /// A new folder for one test, removed at its end.
    struct Folder(PathBuf);
    impl Folder {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("aon-signin-{}", new_token("")));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn key_file() {
        let dir = Folder::new();
        assert_eq!(key_path("", &dir.0, None), dir.0.join("signin.key"));
        assert_eq!(key_path(" /keys/k ", &dir.0, Some("totp.key")), Path::new("/keys/k"));
        let path = key_path("", &dir.0.join("sub"), Some("totp.key"));
        let sealer = Sealer::from_file(&path).unwrap();
        assert!(sealer.created());
        assert_eq!(std::fs::metadata(&path).unwrap().len(), KEY_LEN as u64);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let sealed = sealer.seal("secret", "user:1").unwrap();
        assert_ne!(sealed, sealer.seal("secret", "user:1").unwrap(), "the nonce must be random");
        assert_eq!(sealer.seal("secret", ""), Err(SealError::NoAccount));
        let again = Sealer::from_file(&path).unwrap();
        assert!(!again.created());
        assert_eq!(again.open(&sealed, "user:1").unwrap(), "secret");
        for n in [0, 31, 33] {
            let bad = dir.0.join("bad.key");
            std::fs::write(&bad, vec![0; n]).unwrap();
            assert!(Sealer::from_file(&bad).is_err(), "{n} bytes");
            assert_eq!(std::fs::metadata(&bad).unwrap().len(), n as u64, "a damaged key file was replaced");
        }
        assert!(Sealer::from_key(&[0; 16]).is_err());
    }

    #[test]
    fn many_starts_make_one_key_file() {
        let dir = Folder::new();
        let path = dir.0.join("signin.key");
        let all: Vec<Sealer> = std::thread::scope(|s| {
            let all: Vec<_> = (0..20).map(|_| s.spawn(|| Sealer::from_file(&path).unwrap())).collect();
            all.into_iter().map(|t| t.join().unwrap()).collect()
        });
        assert_eq!(all.iter().filter(|s| s.created()).count(), 1);
        let sealed = all[0].seal("x", "user:1").unwrap();
        assert!(all.iter().all(|s| s.open(&sealed, "user:1").as_deref() == Ok("x")));
    }
}

#[cfg(feature = "sso")]
mod sso {
    use super::*;
    use std::sync::Barrier;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn config() -> SsoConfig {
        SsoConfig {
            issuer: "https://idp.test".into(),
            client_id: "app".into(),
            client_secret: "do-not-print".into(),
            redirect_url: "https://app.test/cb".into(),
            ..SsoConfig::default()
        }
    }

    #[test]
    fn config_hides_the_secret() {
        let sso = Sso::new(config()).unwrap().unwrap();
        assert!(!format!("{:?} {:#?} {sso:?}", config(), config()).contains("do-not-print"));
    }

    struct Fails {
        calls: AtomicUsize,
        waiting: Barrier,
    }
    impl Transport for Arc<Fails> {
        fn send(&self, _: &ProviderRequest) -> Result<ProviderAnswer, String> {
            if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                self.waiting.wait(); // fail only when all are waiting
                std::thread::sleep(Duration::from_millis(500));
            }
            Err("connection refused".into())
        }
    }

    #[test]
    fn waiting_starts_share_one_failure() {
        let fails = Arc::new(Fails { calls: AtomicUsize::new(0), waiting: Barrier::new(20) });
        let sso = Sso::new(config()).unwrap().unwrap().with_transport(fails.clone());
        std::thread::scope(|s| {
            // One thread is inside the transport, the other 19 meet it there and then ask too.
            s.spawn(|| assert_eq!(sso.discover().unwrap_err().kind(), "discovery"));
            while fails.calls.load(Ordering::SeqCst) == 0 {
                std::thread::yield_now();
            }
            for _ in 0..19 {
                s.spawn(|| {
                    fails.waiting.wait();
                    assert_eq!(sso.discover().unwrap_err().kind(), "discovery");
                });
            }
        });
        assert_eq!(fails.calls.load(Ordering::SeqCst), 1);
        assert!(sso.discover().is_err());
        assert_eq!(fails.calls.load(Ordering::SeqCst), 2, "without a document every new start tries again");
    }
}
