//! The shared cases of `cases.json`. Every group has a test here. A group whose feature is off shows as
//! "ignored" in the output, never as passed: run the tests with `--all-features`.

use std::collections::HashMap;
use std::fmt::Debug;
use std::path::Path;

use http::{HeaderMap, HeaderName, HeaderValue, Method};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::*;

/// Every group of `cases.json` with its number of cases. A new group or case must be added here too, so
/// none is skipped without notice.
const GROUPS: [(&str, usize); 28] = [
    ("hash_verify", 17),
    ("password_policy", 4),
    ("setup_code_normalize", 3),
    ("client", 25),
    ("origin", 8),
    ("write", 35),
    ("setup", 6),
    ("totp_rfc6238", 18),
    ("totp_verify", 16),
    ("totp_uri", 2),
    ("backup_code", 9),
    ("second_step", 7),
    ("pkce", 1),
    ("oidc_flow", 17),
    ("id_token", 46),
    ("oidc_endpoint", 15),
    ("oidc_discovery", 10),
    ("subject_key", 3),
    ("hash_verify_bounded", 9),
    ("machine", 16),
    ("id_token_from", 9),
    ("sso_second_step", 4),
    ("oidc_link", 6),
    ("limiter", 15),
    ("limiter_attempt", 14),
    ("seal", 21),
    ("sso_config", 16),
    ("sso_client", 28),
];

const NOW: i64 = 1_800_000_000;

fn all_cases() -> Map<String, Value> {
    // In an app's copy cases.json is in testdata/. In the aon-signin repo it is in conformance/.
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read(here.join("testdata/cases.json"))
        .or_else(|_| std::fs::read(here.join("../conformance/cases.json")))
        .expect("copy cases.json into testdata/");
    serde_json::from_slice(&text).expect("cases.json")
}

/// Runs every case of a group. A field this file does not know is an error, so it cannot be overlooked.
fn each<T: DeserializeOwned>(group: &str, mut run: impl FnMut(&str, T)) {
    let want = GROUPS.iter().find(|g| g.0 == group).expect("add the group to GROUPS").1;
    let cases = all_cases().remove(group).unwrap_or_else(|| panic!("cases.json has no group {group}"));
    let cases = cases.as_array().expect("a list").clone();
    let mut done = 0;
    for (i, mut case) in cases.into_iter().enumerate() {
        let fields = case.as_object_mut().expect("an object");
        fields.remove("rule").expect("every case names its rule");
        let label = format!("{group} case {i} {}", fields.get("name").unwrap_or(&Value::Null));
        run(&label, serde_json::from_value(case).unwrap_or_else(|e| panic!("{label}: {e}")));
        done += 1;
    }
    assert_eq!(done, want, "{group}: number of cases");
}

/// `group!(name, "feature", { body })`: a test, or an ignored test while the feature is off.
macro_rules! group {
    ($name:ident, $feature:literal, $body:block) => {
        #[cfg(feature = $feature)]
        #[test]
        fn $name() $body

        #[cfg(not(feature = $feature))]
        #[test]
        #[ignore = concat!("needs the feature ", $feature)]
        fn $name() {}
    };
}

#[test]
fn every_group_is_known_and_complete() {
    let cases = all_cases();
    let mut found: Vec<(&str, usize)> =
        cases.iter().filter_map(|(k, v)| v.as_array().map(|list| (k.as_str(), list.len()))).collect();
    let mut want: Vec<_> = GROUPS.to_vec();
    found.sort_unstable();
    want.sort_unstable();
    assert_eq!(found, want);
    let source = include_str!("conformance.rs");
    for (group, _) in want {
        assert!(source.contains(&format!("each(\"{group}\", ")), "{group} has no test");
    }
}

fn same<T: PartialEq + Debug>(label: &str, got: T, want: T) {
    assert_eq!(got, want, "{label}");
}

fn headers<'a>(list: impl IntoIterator<Item = (&'a str, &'a str)>) -> HeaderMap {
    let name = |n: &str| HeaderName::try_from(n).unwrap();
    list.into_iter().map(|(k, v)| (name(k), HeaderValue::from_str(v).unwrap())).collect()
}

fn pairs(map: &Map<String, Value>) -> HeaderMap {
    headers(map.iter().map(|(k, v)| (k.as_str(), v.as_str().unwrap())))
}

fn with_port(peer: &str) -> String {
    if peer == "not-an-ip" {
        peer.to_owned()
    } else if peer.contains(':') {
        format!("[{peer}]:12345")
    } else {
        format!("{peer}:12345")
    }
}

// --- the core --------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HashCase {
    password: String,
    hash: String,
    ok: bool,
    needs_rehash: Option<bool>,
}

#[test]
fn hash_verify() {
    each("hash_verify", |at, c: HashCase| {
        let got = verify(&c.password, &c.hash);
        same(at, got.ok, c.ok);
        if let Some(want) = c.needs_rehash {
            same(at, got.needs_rehash, want);
        }
    });
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BoundedCase {
    #[allow(dead_code)]
    name: String,
    password: String,
    hash: String,
    max: MaxCost,
    ok: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MaxCost {
    memory: u32,
    time: u32,
    threads: u32,
}

#[test]
fn hash_verify_bounded() {
    each("hash_verify_bounded", |at, c: BoundedCase| {
        let max = ArgonCost { memory: c.max.memory, time: c.max.time, threads: c.max.threads };
        same(at, verify_bounded(&c.password, &c.hash, max).ok, c.ok);
    });
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicyCase {
    #[serde(default)]
    password: String,
    password_repeat: Option<(String, usize)>,
    ok: bool,
}

#[test]
fn password_policy() {
    each("password_policy", |at, c: PolicyCase| {
        let password = c.password_repeat.map_or(c.password, |(text, times)| text.repeat(times));
        same(at, check_policy(&password).is_ok(), c.ok);
    });
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NormalizeCase {
    r#in: String,
    out: String,
}

#[test]
fn setup_code_normalize() {
    each("setup_code_normalize", |at, c: NormalizeCase| same(at, normalize_code(&c.r#in), c.out));
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientCase {
    #[allow(dead_code)]
    name: String,
    peer: String,
    headers: Map<String, Value>,
    trusted: Vec<String>,
    client: String,
    local: bool,
}

#[test]
fn client() {
    each("client", |at, c: ClientCase| {
        let (proxies, bad) = Proxies::parse(&c.trusted.join(","));
        assert!(bad.is_empty(), "{at}: {bad:?}");
        let headers = pairs(&c.headers);
        for peer in [with_port(&c.peer), c.peer.clone()] {
            let r = RequestInfo { method: &Method::GET, host: "app", peer, headers: &headers, tls: false };
            let got = proxies.client(&r);
            same(at, (got.address.as_str(), got.local), (c.client.as_str(), c.local));
        }
    });
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MachineCase {
    #[allow(dead_code)]
    name: String,
    peer: String,
    headers: Map<String, Value>,
    machine: bool,
}

#[test]
fn machine() {
    each("machine", |at, c: MachineCase| {
        let headers = pairs(&c.headers);
        let peer = with_port(&c.peer);
        let r = RequestInfo { method: &Method::GET, host: "app", peer, headers: &headers, tls: false };
        same(at, is_machine(&r), c.machine);
    });
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, default)]
#[derive(Default)]
struct WriteCase {
    #[allow(dead_code)]
    name: String,
    method: String,
    host: String,
    origin: String,
    sec_fetch_site: String,
    content_type: String,
    x_aon_request: String,
    forwarded_host: String,
    peer_trusted: bool,
    allowed: Vec<String>,
    extra_headers: Vec<String>,
    extra: Map<String, Value>,
    ok: bool,
}

impl WriteCase {
    fn run(&self, check: impl Fn(&Proxies, &RequestInfo<'_>) -> bool) -> bool {
        let mut map = headers(
            [
                ("origin", self.origin.as_str()),
                ("sec-fetch-site", &self.sec_fetch_site),
                ("content-type", &self.content_type),
                ("x-aon-request", &self.x_aon_request),
                ("x-forwarded-host", &self.forwarded_host),
            ]
            .into_iter()
            .filter(|(_, v)| !v.is_empty()),
        );
        map.extend(pairs(&self.extra));
        let method: Method = self.method.parse().unwrap();
        let (peer, trusted) =
            if self.peer_trusted { ("172.18.0.2:5555", "172.18.0.2") } else { ("203.0.113.50:5555", "") };
        let peer = peer.to_owned();
        let r = RequestInfo { method: &method, host: &self.host, peer, headers: &map, tls: false };
        check(&Proxies::parse(trusted).0, &r)
    }
}

#[test]
fn origin() {
    each("origin", |at, c: WriteCase| same(at, c.run(|p, r| p.check_origin(r, &c.allowed)), c.ok));
}

#[test]
fn write() {
    each("write", |at, c: WriteCase| {
        let scripts: Vec<&str> = c.extra_headers.iter().map(String::as_str).collect();
        same(at, c.run(|p, r| p.check_write(r, &c.allowed, &scripts)), c.ok);
    });
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetupCase {
    name: String,
    start: bool,
    steps: Vec<SetupStep>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetupStep {
    op: String,
    #[serde(default)]
    code: String,
    r#fn: Option<String>,
    want: Option<String>,
    active: Option<bool>,
    announced: Option<usize>,
}

#[test]
fn setup() {
    each("setup", |_, c: SetupCase| {
        let (setup, shown) = crate::tests::captured();
        if c.start {
            setup.ensure();
        }
        for (i, st) in c.steps.iter().enumerate() {
            let at = format!("{} step {i}", c.name);
            let codes = shown.lock().unwrap().clone();
            let input = match st.code.as_str() {
                "last" => codes.last().unwrap().clone(),
                "last_lower" => codes.last().unwrap().to_lowercase(),
                "first" => codes[0].clone(),
                "wrong" | "" => "0000-0000-0000-0000".to_owned(),
                other => panic!("{at}: unknown code {other}"),
            };
            let got = match st.op.as_str() {
                "ensure" => {
                    setup.ensure();
                    None
                }
                "check" => Some(if setup.check(&input) { "ok" } else { "wrong" }),
                "use" => Some(
                    match setup.claim(&input, || match st.r#fn.as_deref() {
                        Some("ok") => Ok(()),
                        Some("error") => Err("failed"),
                        other => panic!("{at}: unknown fn {other:?}"),
                    }) {
                        Ok(()) => "ok",
                        Err(ClaimError::Wrong) => "wrong",
                        Err(ClaimError::Busy) => "busy",
                        Err(ClaimError::Failed(_)) => "error",
                    },
                ),
                other => panic!("{at}: unknown op {other}"),
            };
            if let Some(want) = &st.want {
                same(&at, got, Some(want.as_str()));
            }
            if let Some(want) = st.active {
                same(&at, setup.active(), want);
            }
            if let Some(want) = st.announced {
                same(&at, shown.lock().unwrap().len(), want);
            }
        }
    });
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LimiterCase {
    name: String,
    max_per_client: Option<i64>,
    steps: Vec<LimitStep>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
struct LimitStep {
    op: String,
    client: String,
    name: String,
    prefix: String,
    id: String,
    times: u32,
    count: u32,
    seconds: u64,
    want: bool,
    steps: Vec<LimitStep>,
}

fn limit_steps<'a>(
    at: &str,
    limiter: &'a Limiter,
    clock: &Clock,
    attempts: &mut HashMap<String, Attempt<'a>>,
    steps: &[LimitStep],
) {
    for (i, st) in steps.iter().enumerate() {
        let at = format!("{at} step {i}");
        let key = limit_key(&st.client, &st.name);
        match st.op.as_str() {
            "fail" => (0..st.times).for_each(|_| limiter.fail(&key)),
            "spray" => {
                for n in 0..st.count {
                    let key = limit_key(&st.client, &format!("{}{n}", st.prefix));
                    (0..st.times).for_each(|_| limiter.fail(&key));
                }
            }
            "attempt" => {
                for _ in 0..st.times {
                    let attempt = limiter.attempt(&key);
                    same(&at, attempt.is_some(), st.want);
                    attempts.extend(attempt.filter(|_| !st.id.is_empty()).map(|a| (st.id.clone(), a)));
                }
            }
            "attempt_spray" => {
                for n in 0..st.count {
                    let key = limit_key(&st.client, &format!("{}{n}", st.prefix));
                    (0..st.times).for_each(|_| same(&at, limiter.attempt(&key).is_some(), st.want));
                }
            }
            // A second time does not compile in Rust, so the case that tries it finds nothing here.
            "give_back" => {
                if let Some(attempt) = attempts.remove(&st.id) {
                    attempt.give_back();
                }
            }
            "success" => limiter.success(&key),
            "advance" => clock.advance(std::time::Duration::from_secs(st.seconds)),
            "repeat" => (0..st.times).for_each(|_| limit_steps(&at, limiter, clock, attempts, &st.steps)),
            "blocked" => same(&at, limiter.blocked(&key), st.want),
            other => panic!("{at}: unknown op {other}"),
        }
    }
}

fn limiter_case(c: &LimiterCase) {
    let clock = Clock::manual(NOW);
    let mut options = LimiterOptions::default();
    match c.max_per_client {
        None | Some(0) => {}
        Some(n) => options.max_per_client = u32::try_from(n).ok(),
    }
    let limiter = Limiter::with(options, clock.clone());
    limit_steps(&c.name, &limiter, &clock, &mut HashMap::new(), &c.steps);
}

#[test]
fn limiter() {
    each("limiter", |_, c: LimiterCase| limiter_case(&c));
}

#[test]
fn limiter_attempt() {
    each("limiter_attempt", |_, c: LimiterCase| limiter_case(&c));
}

// --- second step -----------------------------------------------------------------------------

group!(totp_rfc6238, "second-step", {
    use hmac::Hmac;
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Case {
        time: u64,
        alg: String,
        key_ascii: String,
        digits: usize,
        code: String,
    }
    each("totp_rfc6238", |at, c: Case| {
        let (key, counter) = (c.key_ascii.as_bytes(), c.time / 30);
        let got = match c.alg.as_str() {
            "SHA1" => totp::hotp::<Hmac<sha1::Sha1>>(key, counter, c.digits),
            "SHA256" => totp::hotp::<Hmac<sha2::Sha256>>(key, counter, c.digits),
            "SHA512" => totp::hotp::<Hmac<sha2::Sha512>>(key, counter, c.digits),
            other => panic!("{at}: unknown algorithm {other}"),
        };
        same(at, got, c.code);
    });
});

group!(totp_verify, "second-step", {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Case {
        #[allow(dead_code)]
        name: String,
        secret: String,
        now: i64,
        code: String,
        last_step: i64,
        ok: bool,
        step: Option<i64>,
    }
    each("totp_verify", |at, c: Case| {
        let got = crate::totp_verify(&c.secret, &c.code, c.last_step, c.now);
        same(at, got, if c.ok { Some(c.step.unwrap()) } else { None });
    });
});

group!(totp_uri, "second-step", {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Case {
        issuer: String,
        account: String,
        secret: String,
        uri: String,
    }
    each("totp_uri", |at, c: Case| same(at, crate::totp_uri(&c.issuer, &c.account, &c.secret), c.uri));
});

group!(backup_code, "second-step", {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Case {
        #[allow(dead_code)]
        name: String,
        input: String,
        hash: Option<String>,
        hashes: Option<Vec<String>>,
        ok: Option<bool>,
        left: Option<Vec<String>>,
    }
    each("backup_code", |at, c: Case| {
        if let Some(want) = c.hash {
            return same(at, hash_backup_code(&c.input), want);
        }
        let hashes = c.hashes.unwrap();
        let rest = use_backup_code(&c.input, &hashes);
        same(at, rest.is_some(), c.ok.unwrap());
        same(at, rest.unwrap_or(hashes), c.left.unwrap());
    });
});

group!(second_step, "second-step", {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Case {
        name: String,
        steps: Vec<Step>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Step {
        op: String,
        user: Option<String>,
        token: Option<String>,
        r#fn: Option<String>,
        want: Option<String>,
        #[serde(default)]
        seconds: u64,
    }
    each("second_step", |_, c: Case| {
        let clock = Clock::manual(NOW);
        let pending = SecondStep::with(SecondStepOptions::default(), clock.clone());
        let mut tokens: Vec<String> = Vec::new();
        for (i, st) in c.steps.iter().enumerate() {
            let at = format!("{} step {i}", c.name);
            match st.op.as_str() {
                "begin" => tokens.push(pending.begin(st.user.as_deref().unwrap()).unwrap()),
                "advance" => clock.advance(std::time::Duration::from_secs(st.seconds)),
                "peek" => {
                    let user = pending.peek(tokens.last().unwrap()).unwrap_or_default();
                    same(&at, Some(user), st.user.clone());
                }
                "check" => {
                    let token = match st.token.as_deref() {
                        Some("last") => tokens.last().unwrap().as_str(),
                        Some("first") => &tokens[0],
                        _ => "unknown-token",
                    };
                    let mut asked = None;
                    let got = pending.check(token, |user| {
                        asked = Some(user.to_owned());
                        match st.r#fn.as_deref() {
                            Some("ok") => Ok(true),
                            Some("wrong") => Ok(false),
                            Some("error") => Err("failed"),
                            other => panic!("{at}: unknown fn {other:?}"),
                        }
                    });
                    let (word, user) = match got {
                        Ok(Checked::Right { user }) => ("ok", Some(user)),
                        Ok(Checked::Wrong { user }) => ("wrong", Some(user)),
                        Err(CheckError::Ended) => ("ended", None),
                        Err(CheckError::Busy) => ("busy", None),
                        Err(CheckError::Failed(_)) => ("error", asked),
                    };
                    same(&at, Some(word), st.want.as_deref());
                    if st.user.is_some() {
                        same(&at, user, st.user.clone());
                    }
                }
                other => panic!("{at}: unknown op {other}"),
            }
        }
    });
});

// --- single sign-on --------------------------------------------------------------------------

#[cfg(feature = "oidc")]
fn word<T>(result: &Result<T, OidcError>) -> &str {
    result.as_ref().err().map_or("ok", OidcError::kind)
}

#[cfg(feature = "oidc")]
fn query_of(url: &str) -> std::collections::HashMap<String, String> {
    form_urlencoded::parse(url.split_once('?').unwrap().1.as_bytes()).into_owned().collect()
}

#[cfg(feature = "oidc")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FlowCase {
    name: String,
    config: FlowConfig,
    steps: Vec<FlowStep>,
}

#[cfg(feature = "oidc")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FlowConfig {
    issuer: String,
    client_id: String,
    redirect_url: String,
    authorization_endpoint: String,
    #[serde(default)]
    scopes: Vec<String>,
}

#[cfg(feature = "oidc")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FlowStep {
    op: String,
    want: Option<String>,
    url_prefix: Option<String>,
    #[serde(default)]
    params: std::collections::HashMap<String, String>,
    account: Option<String>,
    state: Option<String>,
    binding: Option<String>,
    code: Option<String>,
    error: Option<String>,
    link: Option<String>,
    #[serde(default)]
    seconds: u64,
}

/// `oidc_flow` and `oidc_link` have the same form.
#[cfg(feature = "oidc")]
fn flow(c: &FlowCase) {
    let clock = Clock::manual(NOW);
    let oidc = Oidc::with(
        OidcConfig {
            issuer: c.config.issuer.clone(),
            client_id: c.config.client_id.clone(),
            redirect_url: c.config.redirect_url.clone(),
            authorization_endpoint: c.config.authorization_endpoint.clone(),
            scopes: c.config.scopes.clone(),
            ..OidcConfig::default()
        },
        clock.clone(),
    );
    let (mut states, mut bindings, mut challenges) = (Vec::new(), Vec::new(), Vec::new());
    for (i, st) in c.steps.iter().enumerate() {
        let at = format!("{} step {i}", c.name);
        match st.op.as_str() {
            "advance" => clock.advance(std::time::Duration::from_secs(st.seconds)),
            "start" | "start_link" => {
                let started = if st.op == "start" {
                    oidc.start()
                } else {
                    oidc.start_link(st.account.as_deref().unwrap_or_default())
                };
                same(&at, Some(word(&started)), st.want.as_deref());
                let Ok(started) = started else { continue };
                if let Some(prefix) = &st.url_prefix {
                    assert!(started.url.starts_with(prefix), "{at}: {}", started.url);
                }
                let query = query_of(&started.url);
                for (k, v) in &st.params {
                    same(&at, query.get(k), Some(v));
                }
                assert!(query["state"].len() >= 22 && query["nonce"].len() >= 22 && started.binding.len() >= 43);
                assert_eq!(query["code_challenge_method"], "S256", "{at}");
                states.push(query["state"].clone());
                challenges.push(query["code_challenge"].clone());
                bindings.push(started.binding);
            }
            "callback" => {
                let pick = |which: Option<&str>, list: &[String]| match which {
                    Some("last") => list.last().unwrap().clone(),
                    Some("first") => list[0].clone(),
                    None | Some("none") => String::new(),
                    Some(_) => new_token(""),
                };
                let mut query = form_urlencoded::Serializer::new(String::new());
                for (k, v) in [
                    ("state", pick(st.state.as_deref(), &states)),
                    ("code", st.code.clone().unwrap_or_default()),
                    ("error", st.error.clone().unwrap_or_default()),
                ] {
                    if !v.is_empty() {
                        query.append_pair(k, &v);
                    }
                }
                let back = oidc.callback(&query.finish(), &pick(st.binding.as_deref(), &bindings));
                same(&at, Some(word(&back)), st.want.as_deref());
                let Ok(back) = back else { continue };
                let index = if st.state.as_deref() == Some("first") { 0 } else { states.len() - 1 };
                same(&at, pkce_challenge(&back.verifier), challenges[index].clone());
                same(&at, Some(&back.code), st.code.as_ref());
                if let Some(link) = &st.link {
                    same(&at, back.link.as_deref().unwrap_or_default(), link);
                }
                let form: std::collections::HashMap<String, String> =
                    form_urlencoded::parse(oidc.token_form(&back).as_bytes()).into_owned().collect();
                let want = [
                    ("grant_type", "authorization_code"),
                    ("code", &back.code),
                    ("redirect_uri", &c.config.redirect_url),
                    ("client_id", &c.config.client_id),
                    ("code_verifier", &back.verifier),
                ];
                same(&at, form, want.map(|(k, v)| (k.to_owned(), v.to_owned())).into());
            }
            other => panic!("{at}: unknown op {other}"),
        }
    }
}

group!(oidc_flow, "oidc", { each("oidc_flow", |_, c: FlowCase| flow(&c)) });
group!(oidc_link, "oidc", { each("oidc_link", |_, c: FlowCase| flow(&c)) });

group!(pkce, "oidc", {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Case {
        #[allow(dead_code)]
        name: String,
        verifier: String,
        challenge: String,
    }
    each("pkce", |at, c: Case| same(at, pkce_challenge(&c.verifier), c.challenge));
});

group!(id_token, "oidc", {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Case {
        #[allow(dead_code)]
        name: String,
        issuer: String,
        client_id: String,
        nonce: String,
        now: i64,
        claims: Option<Value>,
        header: Option<Value>,
        token: Option<String>,
        ok: bool,
        sub: Option<String>,
        error: Option<String>,
    }
    each("id_token", |at, c: Case| {
        let token = match &c.claims {
            Some(claims) => crate::tests::id_token(c.header.as_ref(), claims),
            None => c.token.unwrap(),
        };
        let got = check_id_token(&token, &c.issuer, &c.client_id, &c.nonce, c.now);
        same(at, word(&got), if c.ok { "ok" } else { c.error.as_deref().unwrap() });
        if let Ok(claims) = got {
            same(at, Some(claims.subject), c.sub);
        }
    });
});

group!(oidc_endpoint, "oidc", {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Case {
        url: String,
        ok: bool,
    }
    each("oidc_endpoint", |at, c: Case| {
        same(&format!("{at} {}", c.url), check_endpoint(&c.url).is_ok(), c.ok);
    });
});

group!(oidc_discovery, "oidc", {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Case {
        #[allow(dead_code)]
        name: String,
        issuer: String,
        doc: Value,
        ok: bool,
    }
    each("oidc_discovery", |at, c: Case| {
        same(at, word(&check_discovery(&c.issuer, &c.doc)), if c.ok { "ok" } else { "discovery" });
    });
});

group!(subject_key, "oidc", {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Case {
        issuer: String,
        sub: String,
        key: String,
    }
    each("subject_key", |at, c: Case| same(at, crate::subject_key(&c.issuer, &c.sub), c.key));
});

group!(id_token_from, "oidc", {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Case {
        #[allow(dead_code)]
        name: String,
        answer: Value,
        ok: bool,
        id_token: Option<String>,
    }
    each("id_token_from", |at, c: Case| {
        let got = crate::id_token_from(&c.answer);
        same(at, word(&got), if c.ok { "ok" } else { "id_token" });
        same(at, got.ok(), c.id_token);
    });
});

group!(sso_second_step, "oidc", {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Case {
        #[allow(dead_code)]
        name: String,
        admin: bool,
        provider_two_factor: bool,
        second_step: bool,
    }
    each("sso_second_step", |at, c: Case| {
        same(at, sso_needs_second_step(c.admin, c.provider_two_factor), c.second_step);
    });
});

group!(seal, "seal", {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Case {
        #[allow(dead_code)]
        name: String,
        key: String,
        account: String,
        nonce: Option<String>,
        text: Option<String>,
        sealed: String,
        ok: bool,
    }
    let hex = |s: &str| data_encoding::HEXLOWER.decode(s.as_bytes()).unwrap();
    each("seal", |at, c: Case| {
        let sealer = Sealer::from_key(&hex(&c.key)).unwrap();
        let got = sealer.open(&c.sealed, &c.account);
        same(at, got.ok(), c.ok.then(|| c.text.clone().unwrap()));
        if let Some(nonce) = c.nonce {
            let nonce = hex(&nonce).try_into().unwrap();
            same(at, sealer.seal_with(nonce, &c.text.unwrap(), &c.account).ok(), Some(c.sealed));
        }
    });
});

group!(sso_config, "sso", {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Case {
        #[allow(dead_code)]
        name: String,
        env: std::collections::HashMap<String, String>,
        on: bool,
        problem: bool,
        provider_two_factor: Option<bool>,
        scopes: Option<Vec<String>>,
    }
    each("sso_config", |at, c: Case| {
        let got = Sso::new(SsoConfig::from_lookup(|k| c.env.get(k).cloned()));
        same(at, (matches!(got, Ok(Some(_))), got.is_err()), (c.on, c.problem));
        if let Ok(Some(sso)) = got {
            same(at, Some(sso.config().provider_two_factor), c.provider_two_factor);
            let start = sso.oidc().start_at("https://idp.example/a", None).unwrap();
            let scopes = query_of(&start.url)["scope"].split(' ').map(str::to_owned).collect();
            same(at, Some(scopes), c.scopes);
        }
    });
});

group!(sso_client, "sso", {
    use std::collections::{HashMap, VecDeque};
    use std::sync::{Arc, Mutex};

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Case {
        name: String,
        env: HashMap<String, String>,
        steps: Vec<Step>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Step {
        op: String,
        account: Option<String>,
        want: Option<String>,
        state: Option<String>,
        binding: Option<String>,
        code: Option<String>,
        error: Option<String>,
        link: Option<String>,
        key: Option<String>,
        authorization_endpoint: Option<String>,
        #[serde(default)]
        seconds: u64,
        #[serde(default)]
        http: VecDeque<Exchange>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Exchange {
        method: String,
        url: String,
        form: Option<HashMap<String, String>>,
        status: Option<u16>,
        #[allow(dead_code)] // a client that never follows a redirect never reads it
        location: Option<String>,
        json: Option<Value>,
        text: Option<String>,
        claims: Option<Map<String, Value>>,
        #[serde(default)]
        fail: bool,
    }

    /// Answers the provider requests of one step and checks each one.
    #[derive(Default)]
    struct Script {
        at: String,
        want: VecDeque<Exchange>,
        challenge: String,
        nonce: String,
    }
    struct Scripted(Arc<Mutex<Script>>);
    impl Transport for Scripted {
        fn send(&self, request: &ProviderRequest) -> Result<ProviderAnswer, String> {
            let mut script = self.0.lock().unwrap();
            let at = script.at.clone();
            let x = script.want.pop_front().unwrap_or_else(|| panic!("{at}: unexpected request {}", request.url));
            same(&at, (request.method.as_str(), &request.url), (x.method.as_str(), &x.url));
            let form = request.form.as_ref().map(|f| {
                let mut form: HashMap<String, String> = form_urlencoded::parse(f.as_bytes()).into_owned().collect();
                let verifier = form.remove("code_verifier").unwrap();
                same(&at, &pkce_challenge(&verifier), &script.challenge);
                form
            });
            same(&at, form, x.form);
            if x.fail {
                return Err("connection refused".to_owned());
            }
            let body = if let Some(text) = x.text {
                text
            } else if let Some(mut claims) = x.claims {
                claims.entry("nonce").or_insert_with(|| script.nonce.clone().into());
                let token = crate::tests::id_token(None, &claims.into());
                serde_json::json!({"access_token": "at", "id_token": token}).to_string()
            } else {
                x.json.unwrap().to_string()
            };
            Ok(ProviderAnswer { status: x.status.unwrap(), body: body.into_bytes() })
        }
    }

    each("sso_client", |_, c: Case| {
        let clock = Clock::manual(NOW);
        let script = Arc::new(Mutex::new(Script::default()));
        let sso = Sso::new(SsoConfig::from_lookup(|k| c.env.get(k).cloned()))
            .unwrap()
            .unwrap()
            .with_transport(Scripted(script.clone()))
            .with_clock(clock.clone());
        let (mut state, mut binding) = (String::new(), String::new());
        for (i, st) in c.steps.into_iter().enumerate() {
            let at = format!("{} step {i}", c.name);
            (script.lock().unwrap().at, script.lock().unwrap().want) = (at.clone(), st.http);
            match st.op.as_str() {
                "advance" => clock.advance(std::time::Duration::from_secs(st.seconds)),
                "begin" => {
                    let account = st.account.filter(|a| !a.is_empty());
                    let begun = match &account {
                        None => sso.begin(true),
                        Some(account) => sso.begin_link(account, true),
                    };
                    same(&at, Some(word(&begun)), st.want.as_deref());
                    if let Ok(begun) = begun {
                        if let Some(endpoint) = st.authorization_endpoint {
                            assert!(begun.url.starts_with(&format!("{endpoint}?")), "{at}: {}", begun.url);
                        }
                        let query = query_of(&begun.url);
                        state = query["state"].clone();
                        let mut script = script.lock().unwrap();
                        (script.nonce, script.challenge) = (query["nonce"].clone(), query["code_challenge"].clone());
                        let cookie = begun.cookie.to_str().unwrap();
                        let (pair, rest) = cookie.split_once("; ").unwrap();
                        same(&at, rest, "Path=/; Max-Age=600; HttpOnly; Secure; SameSite=Lax");
                        binding = pair.strip_prefix("aon_oidc=").unwrap().to_owned();
                    }
                }
                "finish" => {
                    let mut query = form_urlencoded::Serializer::new(String::new());
                    let sent = match st.state.as_deref() {
                        Some("last") => &state,
                        other => other.unwrap_or_default(),
                    };
                    query.append_pair("state", sent).append_pair("code", st.code.as_deref().unwrap_or_default());
                    if let Some(error) = &st.error {
                        query.append_pair("error", error);
                    }
                    let cookie = match st.binding.as_deref() {
                        Some("last") => format!("a=b; aon_oidc={binding}"),
                        Some("none") | None => "a=b".to_owned(),
                        Some(other) => format!("aon_oidc={other}"),
                    };
                    let done = sso.finish(&query.finish(), &headers([("cookie", cookie.as_str())]), true);
                    same(
                        &at,
                        done.clear_cookie.to_str().unwrap(),
                        "aon_oidc=; Path=/; Max-Age=0; HttpOnly; Secure; SameSite=Lax",
                    );
                    same(&at, Some(word(&done.result)), st.want.as_deref());
                    if let Ok(outcome) = done.result {
                        let (link, claims) = match outcome {
                            SsoOutcome::SignIn(claims) => (String::new(), claims),
                            SsoOutcome::Link { account, claims } => (account, claims),
                        };
                        same(&at, link, st.link.unwrap_or_default());
                        same(&at, Some(claims.key()), st.key);
                    }
                }
                other => panic!("{at}: unknown op {other}"),
            }
            assert!(script.lock().unwrap().want.is_empty(), "{at}: an expected request was not made");
        }
    });
});
