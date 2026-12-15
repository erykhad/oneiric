//! The local-only request policy for every HTTP surface oneiric serves:
//! `oneiricd`'s WebSocket and the desktop app's dev automation server.
//!
//! Binding to 127.0.0.1 does not keep web pages out: browsers let any site
//! send requests and open WebSockets to loopback, and DNS rebinding arrives
//! with a foreign `Host`. So a request is accepted only if it carries no
//! `Origin` header (every browser request that could reach us sends one) and
//! its `Host` names a loopback address. Real clients (the desktop app, tests,
//! agents' HTTP clients) send neither.

use std::net::IpAddr;

use http::{HeaderMap, header};

/// Accept only requests a local, non-browser client would make.
pub fn check_local_request(headers: &HeaderMap) -> Result<(), &'static str> {
    if headers.contains_key(header::ORIGIN) {
        return Err("requests from browser origins are refused");
    }
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .ok_or("missing Host header")?;
    if is_loopback_host(host) {
        Ok(())
    } else {
        Err("Host must be a loopback address")
    }
}

/// True for `localhost`, `127.x.x.x` and `[::1]`, with or without a port.
pub fn is_loopback_host(host: &str) -> bool {
    let name = if let Some(rest) = host.strip_prefix('[') {
        rest.split_once(']').map_or(rest, |(inside, _)| inside)
    } else {
        match host.rsplit_once(':') {
            Some((name, port)) if port.chars().all(|c| c.is_ascii_digit()) => name,
            _ => host,
        }
    };
    name.eq_ignore_ascii_case("localhost")
        || name.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;

    fn headers(pairs: &[(header::HeaderName, &'static str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(name, value)| (name.clone(), HeaderValue::from_static(value)))
            .collect()
    }

    #[test]
    fn loopback_hosts_are_recognised() {
        for host in [
            "localhost",
            "LOCALHOST:7878",
            "127.0.0.1",
            "127.0.0.1:7878",
            "[::1]:7878",
            "[::1]",
        ] {
            assert!(is_loopback_host(host), "{host} should be loopback");
        }
        for host in [
            "evil.example",
            "evil.example:7878",
            "192.168.1.5:7878",
            "localhost.evil.example",
            "[2001:db8::1]:80",
            "",
        ] {
            assert!(!is_loopback_host(host), "{host} should not be loopback");
        }
    }

    #[test]
    fn only_origin_free_loopback_requests_pass() {
        assert!(check_local_request(&headers(&[(header::HOST, "127.0.0.1:7879")])).is_ok());
        assert!(check_local_request(&headers(&[(header::HOST, "localhost")])).is_ok());
        assert!(check_local_request(&headers(&[])).is_err());
        assert!(check_local_request(&headers(&[(header::HOST, "evil.example:7879")])).is_err());
        assert!(
            check_local_request(&headers(&[
                (header::HOST, "127.0.0.1:7879"),
                (header::ORIGIN, "http://127.0.0.1:7879"),
            ]))
            .is_err(),
            "even a loopback Origin is a browser"
        );
    }
}
