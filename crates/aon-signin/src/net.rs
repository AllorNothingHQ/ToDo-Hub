use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use http::{HeaderMap, Method, header, request::Parts};

/// The headers that only a trusted proxy may set (S-NET-2).
pub const FORWARDING_HEADERS: [&str; 5] =
    ["forwarded", "x-forwarded-for", "x-real-ip", "cf-connecting-ip", "true-client-ip"];

/// The headers whose presence means that a proxy may have forwarded the request (S-NET-7).
pub const MACHINE_HEADERS: [&str; 8] = [
    "forwarded",
    "x-forwarded-for",
    "x-real-ip",
    "cf-connecting-ip",
    "true-client-ip",
    "x-forwarded-host",
    "x-forwarded-proto",
    "via",
];

/// What the rules read from a request.
#[derive(Clone)]
pub struct RequestInfo<'a> {
    /// The request method.
    pub method: &'a Method,
    /// The host the client asked for, with its port if it has one.
    pub host: &'a str,
    /// The address of the connection's peer: an IP address, or "address:port". Never an address from a
    /// header. An app that does not know it passes "": such a request is never local.
    pub peer: String,
    /// The request headers.
    pub headers: &'a HeaderMap,
    /// Whether this server itself ended the TLS connection. Behind a proxy it is false.
    pub tls: bool,
}

impl fmt::Debug for RequestInfo<'_> {
    /// Without the headers: they hold the session cookie.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RequestInfo")
            .field("method", &self.method)
            .field("host", &self.host)
            .field("peer", &self.peer)
            .field("tls", &self.tls)
            .finish_non_exhaustive()
    }
}

impl<'a> RequestInfo<'a> {
    /// Reads a request without TLS. In axum `peer` comes from `ConnectInfo<SocketAddr>`.
    #[must_use]
    pub fn new(parts: &'a Parts, peer: SocketAddr) -> Self {
        // HTTP/2 puts the host in the address and may send no Host header.
        let host = match parts.uri.authority() {
            Some(authority) => authority.as_str().rsplit('@').next().unwrap_or_default(),
            None => parts.headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or_default(),
        };
        let peer = peer.ip().to_string();
        Self { method: &parts.method, host, peer, headers: &parts.headers, tls: false }
    }

    /// The first value of a header, "" if it is missing. Bytes that are not text become U+FFFD, so such a
    /// header still counts as present and matches nothing.
    pub(crate) fn header(&self, name: &str) -> String {
        self.headers.get(name).map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned()).unwrap_or_default()
    }

    fn forwarded(&self) -> bool {
        FORWARDING_HEADERS.iter().any(|name| self.headers.get_all(*name).iter().any(|v| !v.is_empty()))
    }

    fn peer_ip(&self) -> Option<IpAddr> {
        let peer = self.peer.as_str();
        parse_ip(peer).or_else(|| {
            let (host, port) = peer.rsplit_once(':')?;
            let bare = host.strip_prefix('[').and_then(|h| h.strip_suffix(']'));
            let v4 = bare.is_none();
            let ip = parse_ip(bare.unwrap_or(host)).filter(|ip| !v4 || ip.is_ipv4())?;
            port.bytes().all(|b| b.is_ascii_digit()).then_some(ip)
        })
    }
}

/// Reads an address. An IPv4-mapped one is the IPv4 address (S-NET-5), and a zone ("%eth0") is dropped.
fn parse_ip(text: &str) -> Option<IpAddr> {
    let text = match text.split_once('%') {
        Some((ip, zone)) if ip.contains(':') && !zone.is_empty() => ip,
        _ => text,
    };
    text.parse::<IpAddr>().ok().map(|ip| ip.to_canonical())
}

/// Loopback, private (RFC 1918, RFC 4193) or link-local (S-NET-4).
fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
    }
}

/// A network: its first address and the length of its prefix.
#[derive(Clone, Copy, Debug)]
enum Network {
    V4(u32, u32),
    V6(u128, u32),
}

fn mask4(bits: u32) -> u32 {
    u32::MAX.checked_shl(32 - bits).unwrap_or(0)
}

fn mask6(bits: u32) -> u128 {
    u128::MAX.checked_shl(128 - bits).unwrap_or(0)
}

impl Network {
    fn parse(text: &str) -> Option<Self> {
        let Some((ip, bits)) = text.split_once('/') else {
            return Some(match parse_ip(text)? {
                IpAddr::V4(ip) => Self::V4(ip.into(), 32),
                IpAddr::V6(ip) => Self::V6(ip.into(), 128),
            });
        };
        let bits = Some(bits).filter(|b| b.bytes().all(|c| c.is_ascii_digit()))?.parse().ok()?;
        match ip.parse().ok()? {
            IpAddr::V4(ip) => (bits <= 32).then(|| Self::V4(u32::from(ip) & mask4(bits), bits)),
            IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
                Some(ip) if (96..=128).contains(&bits) => Some(Self::V4(u32::from(ip) & mask4(bits - 96), bits - 96)),
                _ => (bits <= 128).then(|| Self::V6(u128::from(ip) & mask6(bits), bits)),
            },
        }
    }

    fn contains(self, ip: IpAddr) -> bool {
        match (self, ip) {
            (Self::V4(net, bits), IpAddr::V4(ip)) => Ipv4Addr::to_bits(ip) & mask4(bits) == net,
            (Self::V6(net, bits), IpAddr::V6(ip)) => Ipv6Addr::to_bits(ip) & mask6(bits) == net,
            _ => false,
        }
    }
}

/// The `TRUSTED_PROXIES` list (S-NET-1). The default trusts nobody.
#[derive(Clone, Debug, Default)]
pub struct Proxies(Vec<Network>);

/// The answer of [`Proxies::client`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Client {
    /// The client address, for the limiter key and the log.
    pub address: String,
    /// Whether the request is local (S-NET-4, S-NET-6).
    pub local: bool,
}

impl Proxies {
    /// Reads a comma list of IP addresses and networks, for example "172.18.0.0/16, 10.0.0.2". The second
    /// result holds the entries that cannot be read, so the app can log them.
    #[must_use]
    pub fn parse(list: &str) -> (Self, Vec<String>) {
        let (mut networks, mut bad) = (Vec::new(), Vec::new());
        for entry in list.split(',').map(str::trim).filter(|e| !e.is_empty()) {
            match Network::parse(entry) {
                Some(network) => networks.push(network),
                None => bad.push(entry.to_owned()),
            }
        }
        (Self(networks), bad)
    }

    /// Whether `ip` is a trusted proxy.
    #[must_use]
    pub fn trusted(&self, ip: &str) -> bool {
        parse_ip(ip).is_some_and(|ip| self.trusts(ip))
    }

    fn trusts(&self, ip: IpAddr) -> bool {
        self.0.iter().any(|network| network.contains(ip))
    }

    pub(crate) fn trusted_peer(&self, r: &RequestInfo<'_>) -> bool {
        r.peer_ip().is_some_and(|ip| self.trusts(ip))
    }

    /// The client address and whether the request is local (S-NET-3, S-NET-4, S-NET-6).
    #[must_use]
    pub fn client(&self, r: &RequestInfo<'_>) -> Client {
        let Some(peer) = r.peer_ip() else { return Client { address: r.peer.clone(), local: false } };
        let answer = |ip: IpAddr, known: bool| Client { address: ip.to_string(), local: known && is_private(ip) };
        if !self.trusts(peer) {
            // Forwarded by something that is not trusted: never local.
            return answer(peer, !r.forwarded());
        }
        // A proxy may add its own X-Forwarded-For line below one from the client: all lines are one list.
        let lines: Vec<_> =
            r.headers.get_all("x-forwarded-for").iter().map(|v| String::from_utf8_lossy(v.as_bytes())).collect();
        let mut last = peer;
        for entry in lines.iter().flat_map(|line| line.split(',')).rev() {
            let Some(ip) = parse_ip(entry.trim()) else { break };
            last = ip;
            if !self.trusts(ip) {
                return answer(ip, true);
            }
        }
        // S-NET-6: the real client is unknown, unless this is the proxy's own request.
        answer(last, !r.forwarded())
    }

    /// Whether the request came over HTTPS (S-SESS-2): TLS on the connection, or `X-Forwarded-Proto` from a
    /// trusted proxy.
    #[must_use]
    pub fn is_https(&self, r: &RequestInfo<'_>) -> bool {
        r.tls || self.trusted_peer(r) && r.header("x-forwarded-proto").trim().eq_ignore_ascii_case("https")
    }

    /// The user name in the proxy sign-in header (S-PROXY-1). `header` is the setting `AUTH_PROXY_HEADER`:
    /// "" turns this off. The name counts only from a trusted peer that sends the header exactly once. The
    /// app still checks that the user exists and is active, and `check_write` holds for such a request too.
    #[must_use]
    pub fn proxy_user<'a>(&self, r: &RequestInfo<'a>, header: &str) -> Option<&'a str> {
        if header.is_empty() || !self.trusted_peer(r) {
            return None;
        }
        let mut values = r.headers.get_all(header).iter();
        let only = values.next().filter(|_| values.next().is_none())?;
        std::str::from_utf8(only.as_bytes()).ok().map(str::trim).filter(|name| !name.is_empty())
    }
}

/// Whether the request comes from this machine (S-NET-7): a loopback peer and none of [`MACHINE_HEADERS`],
/// whatever `TRUSTED_PROXIES` says. Use this, never `local`, for "this machine may skip the sign-in".
#[must_use]
pub fn is_machine(r: &RequestInfo<'_>) -> bool {
    r.peer_ip().is_some_and(|ip| ip.is_loopback()) && !MACHINE_HEADERS.iter().any(|name| r.headers.contains_key(*name))
}
