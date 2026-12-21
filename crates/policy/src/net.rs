//! IP address classes for the `web_fetch` SSRF ask rule (SEC-G3-009).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// `true` only for the loopback IP literals `127.0.0.1` and `::1` (used to
/// validate local webhook listener binds; mapped/other loopback forms are
/// rejected to keep the bind strictly on the loopback interface).
#[must_use]
pub fn is_loopback_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4 == Ipv4Addr::LOCALHOST,
        IpAddr::V6(v6) => v6 == Ipv6Addr::LOCALHOST,
    }
}

/// GitHub hosts the trigger poller is allowed to talk to (via the host-owned
/// `gh` CLI only).
#[must_use]
pub fn is_github_host(host: &str) -> bool {
    matches!(
        host.trim().to_ascii_lowercase().as_str(),
        "github.com" | "api.github.com"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpClass {
    Public,
    Loopback,
    Private,
    LinkLocal,
    /// Non-public space that is neither private nor link-local: CGNAT,
    /// unspecified, multicast, broadcast or reserved. Ask for all of these.
    Other(&'static str),
}

#[must_use]
pub fn classify_ip(address: IpAddr) -> IpClass {
    match address {
        IpAddr::V4(v4) => classify_v4(v4),
        IpAddr::V6(v6) => {
            // ::ffff:a.b.c.d shares the IPv4 reachability rules.
            if let Some(v4) = v6.to_ipv4_mapped() {
                return classify_v4(v4);
            }
            let segments = v6.segments();
            if v6.is_loopback() {
                return IpClass::Loopback;
            }
            if v6.is_unspecified() {
                return IpClass::Other("unspecified");
            }
            if segments[0] & 0xfe00 == 0xfc00 {
                return IpClass::Private;
            }
            if segments[0] & 0xffc0 == 0xfe80 {
                return IpClass::LinkLocal;
            }
            if segments[0] & 0xff00 == 0xff00 {
                return IpClass::Other("multicast");
            }
            IpClass::Public
        }
    }
}

fn classify_v4(address: Ipv4Addr) -> IpClass {
    let octets = address.octets();
    if address.is_loopback() {
        return IpClass::Loopback;
    }
    if octets[0] == 10
        || (octets[0] == 172 && (16..=31).contains(&octets[1]))
        || (octets[0] == 192 && octets[1] == 168)
    {
        return IpClass::Private;
    }
    if octets[0] == 169 && octets[1] == 254 {
        return IpClass::LinkLocal;
    }
    if octets[0] == 100 && (64..=127).contains(&octets[1]) {
        return IpClass::Other("cgnat");
    }
    if octets[0] == 0 {
        return IpClass::Other("unspecified");
    }
    if (224..=239).contains(&octets[0]) {
        return IpClass::Other("multicast");
    }
    if address == Ipv4Addr::BROADCAST {
        return IpClass::Other("broadcast");
    }
    if octets[0] >= 240 {
        return IpClass::Other("reserved");
    }
    IpClass::Public
}

#[cfg(test)]
mod tests {
    use super::*;

    fn class(address: &str) -> IpClass {
        classify_ip(address.parse().expect("test address"))
    }

    #[test]
    fn ipv4_classes_cover_the_ask_ranges() {
        let table = [
            ("8.8.8.8", IpClass::Public),
            ("1.1.1.1", IpClass::Public),
            ("127.0.0.1", IpClass::Loopback),
            ("127.255.255.254", IpClass::Loopback),
            ("10.0.0.1", IpClass::Private),
            ("10.255.255.255", IpClass::Private),
            ("172.16.0.1", IpClass::Private),
            ("172.31.255.255", IpClass::Private),
            ("172.32.0.1", IpClass::Public),
            ("192.168.1.10", IpClass::Private),
            ("169.254.1.1", IpClass::LinkLocal),
            ("100.64.0.1", IpClass::Other("cgnat")),
            ("100.127.255.255", IpClass::Other("cgnat")),
            ("100.128.0.1", IpClass::Public),
            ("0.0.0.0", IpClass::Other("unspecified")),
            ("0.1.2.3", IpClass::Other("unspecified")),
            ("224.0.0.1", IpClass::Other("multicast")),
            ("239.255.255.255", IpClass::Other("multicast")),
            ("255.255.255.255", IpClass::Other("broadcast")),
            ("240.0.0.1", IpClass::Other("reserved")),
        ];
        for (address, expected) in table {
            assert_eq!(class(address), expected, "{address}");
        }
    }

    #[test]
    fn trigger_network_predicates_allow_only_loopback_literals_and_github_hosts() {
        assert!(is_loopback_address("127.0.0.1".parse().unwrap()));
        assert!(is_loopback_address("::1".parse().unwrap()));
        for bad in [
            "127.0.0.2",
            "0.0.0.0",
            "::",
            "::ffff:127.0.0.1",
            "192.168.1.1",
            "8.8.8.8",
        ] {
            assert!(
                !is_loopback_address(bad.parse().unwrap()),
                "{bad} must not be a valid webhook bind"
            );
        }
        assert!(is_github_host("github.com"));
        assert!(is_github_host("API.GitHub.com"));
        for bad in [
            "example.com",
            "github.com.evil",
            "raw.githubusercontent.com",
            "",
        ] {
            assert!(!is_github_host(bad), "{bad}");
        }
    }

    #[test]
    fn ipv6_classes_include_mapped_ipv4() {
        let table = [
            ("2001:4860:4860::8888", IpClass::Public),
            ("::1", IpClass::Loopback),
            ("::", IpClass::Other("unspecified")),
            ("fc00::1", IpClass::Private),
            ("fd12:3456::1", IpClass::Private),
            ("fe80::1", IpClass::LinkLocal),
            ("febf::1", IpClass::LinkLocal),
            ("ff02::1", IpClass::Other("multicast")),
            ("::ffff:127.0.0.1", IpClass::Loopback),
            ("::ffff:192.168.1.1", IpClass::Private),
            ("::ffff:8.8.8.8", IpClass::Public),
        ];
        for (address, expected) in table {
            assert_eq!(class(address), expected, "{address}");
        }
    }
}
