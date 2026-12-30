//! Which server addresses a PC accepts.

use std::net::IpAddr;

use http::Uri;

const NOT_AN_ADDRESS: &str =
    "Enter the server's address like http://my-server.local:20190 or https://todo.example.org.";
const NEEDS_HTTPS: &str =
    "Plain http is only for your own network. Use an https address for this server.";

/// The address without a trailing slash. Plain `http` only on the person's own network, because
/// the device token travels with every request.
pub fn server_address(typed: &str) -> Result<String, &'static str> {
    let uri: Uri = typed.parse().map_err(|_| NOT_AN_ADDRESS)?;
    let scheme = uri.scheme_str().ok_or(NOT_AN_ADDRESS)?;
    let authority = uri.authority().ok_or(NOT_AN_ADDRESS)?;
    let bare = matches!(uri.path(), "" | "/") && uri.query().is_none();
    if !bare || authority.as_str().contains('@') || !matches!(scheme, "http" | "https") {
        return Err(NOT_AN_ADDRESS);
    }
    if scheme == "http" && !own_network(authority.host()) {
        return Err(NEEDS_HTTPS);
    }
    Ok(format!("{scheme}://{authority}"))
}

fn own_network(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = host.parse::<IpAddr>() {
        return match ip.to_canonical() {
            IpAddr::V4(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
            IpAddr::V6(ip) => {
                ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local()
            }
        };
    }
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let last = host.rsplit('.').next().unwrap_or_default();
    if host.contains('.') {
        return matches!(last, "local" | "lan") || host.ends_with(".home.arpa");
    }
    // A name without a dot is on the local network, but "3405803781" and "0xCB007105" are
    // other ways to write a public address.
    host.starts_with(|c: char| c.is_ascii_alphabetic())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_is_for_the_own_network_and_https_for_anywhere() {
        for good in [
            "http://localhost:20190",
            "http://127.0.0.1:20190/",
            "http://192.168.0.5",
            "http://10.1.2.3:80",
            "http://[::1]:20190",
            "http://[fd00::5]",
            "http://box:20190",
            "http://box.local:20190",
            "http://box.home.arpa",
            "https://todo.example.org",
        ] {
            assert!(server_address(good).is_ok(), "{good}");
        }
        for bad in ["http://box.local.example.org", "http://[2001:db8::1]", ""] {
            assert!(server_address(bad).is_err(), "{bad}");
        }
        assert_eq!(
            server_address("http://box.local:20190/").unwrap(),
            "http://box.local:20190"
        );
    }
}
