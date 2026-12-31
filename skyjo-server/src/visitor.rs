//! Whose request this is, for rate limits and room bans.

use std::convert::Infallible;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::HeaderMap;
use axum::http::request::Parts;

/// The visitor's address. An IPv6 one is cut to its /64 network, which one
/// household usually has to itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Visitor(pub IpAddr);

impl<S: Send + Sync> FromRequestParts<S> for Visitor {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Infallible> {
        let peer = ConnectInfo::<SocketAddr>::from_request_parts(parts, state)
            .await
            .map_or(Ipv6Addr::UNSPECIFIED.into(), |ConnectInfo(addr)| addr.ip());
        Ok(Self(visitor_ip(&parts.headers, peer)))
    }
}

/// Behind nginx every connection comes from the proxy, which puts the visitor's
/// address in `X-Real-IP`, replacing whatever the visitor sent. The proxy is on
/// a private network, so a public peer is a visitor and its header is ignored.
pub fn visitor_ip(headers: &HeaderMap, peer: IpAddr) -> IpAddr {
    let peer = peer.to_canonical();
    let mut named = headers.get_all("x-real-ip").iter();
    let ip = match (named.next(), named.next()) {
        (Some(value), None) if is_private(peer) => value
            .to_str()
            .ok()
            .and_then(|v| v.trim().parse::<IpAddr>().ok())
            .map_or(peer, |ip| ip.to_canonical()),
        _ => peer,
    };
    match ip {
        IpAddr::V6(v6) if !v6.is_loopback() => {
            IpAddr::V6(Ipv6Addr::from_bits(v6.to_bits() & !u128::from(u64::MAX)))
        }
        ip => ip,
    }
}

fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_loopback(),
        IpAddr::V6(ip) => ip.is_unique_local() || ip.is_loopback(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(peer: &str, named: &[&str]) -> String {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", "9.9.9.9".parse().unwrap());
        for value in named {
            headers.append("x-real-ip", value.parse().unwrap());
        }
        visitor_ip(&headers, peer.parse().unwrap()).to_string()
    }

    #[test]
    fn the_proxy_names_the_visitor() {
        assert_eq!(ip("172.18.0.4", &["203.0.113.9"]), "203.0.113.9");
        assert_eq!(ip("::ffff:172.18.0.4", &["203.0.113.9"]), "203.0.113.9");
        assert_eq!(ip("fd00::4", &["192.168.1.7"]), "192.168.1.7");
    }

    #[test]
    fn a_visitor_cannot_name_itself() {
        assert_eq!(ip("8.8.4.4", &["203.0.113.9"]), "8.8.4.4");
        assert_eq!(ip("2001:db8::1", &["203.0.113.9"]), "2001:db8::");
    }

    #[test]
    fn unclear_headers_are_ignored() {
        assert_eq!(ip("172.18.0.4", &[]), "172.18.0.4");
        assert_eq!(ip("172.18.0.4", &["nonsense"]), "172.18.0.4");
        assert_eq!(ip("172.18.0.4", &["1.1.1.1, 2.2.2.2"]), "172.18.0.4");
        assert_eq!(ip("172.18.0.4", &["1.1.1.1", "2.2.2.2"]), "172.18.0.4");
    }

    #[test]
    fn a_household_shares_one_ipv6_network() {
        assert_eq!(
            ip("172.18.0.4", &["2001:db8:1:2:3:4:5:6"]),
            "2001:db8:1:2::"
        );
        assert_eq!(ip("172.18.0.4", &["::ffff:203.0.113.9"]), "203.0.113.9");
        assert_eq!(ip("::1", &[]), "::1");
    }
}
