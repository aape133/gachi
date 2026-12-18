//! Addresses as they appear in log files. People send their logs to others to diagnose a
//! problem, and a log tells of the others in a room too: no address is written, of ours
//! or of anyone's. What diagnosis needs stays: the kind of address (which says the kind of
//! route), the port, and whether two lines speak of the same address.
//!
//! `public#3fa1:40000`: the kind, a tag for the address, the port.
//!
//! - kinds: `lan` (a private network: 10/8, 172.16/12, 192.168/16), `link-local`
//!   (169.254/16: a card that got no address from a router), `shared` (100.64/10: what
//!   carriers share among customers, and VPNs such as Tailscale), `public`; for IPv6 `v6`,
//!   `v6-ula` (fc00::/7, private) and `v6-link-local`. Loopback and "unspecified" are
//!   written as they are: they say nothing about anyone.
//! - the tag: four hex digits from a keyed hash, the key made new at each start. The same
//!   address has the same tag throughout one log; from the tag the address cannot be found
//!   again, and the next launch tags it otherwise.

use std::collections::hash_map::RandomState;
use std::fmt;
use std::hash::BuildHasher;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::OnceLock;

/// An address for the log (see the module notes).
pub struct Shown(pub SocketAddr);

impl fmt::Display for Shown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ip = ShownIp(self.0.ip()).to_string();
        // (an IPv6 address written as it is, loopback: in brackets, as usual)
        if ip.contains(':') {
            write!(f, "[{ip}]:{}", self.0.port())
        } else {
            write!(f, "{ip}:{}", self.0.port())
        }
    }
}

/// An IP address (no port) for the log, the same way.
pub struct ShownIp(pub IpAddr);

impl fmt::Display for ShownIp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ip = match self.0 {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(self.0, IpAddr::V4),
            ip => ip,
        };
        if ip.is_loopback() || ip.is_unspecified() {
            return write!(f, "{ip}");
        }
        write!(f, "{}#{:04x}", kind(ip), tag(ip))
    }
}

/// What kind of address it is (see the module notes).
pub fn kind(ip: IpAddr) -> &'static str {
    match ip {
        IpAddr::V4(ip) => kind_v4(ip),
        IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
            Some(v4) => kind_v4(v4),
            None => kind_v6(ip),
        },
    }
}

fn kind_v4(ip: Ipv4Addr) -> &'static str {
    let [a, b, ..] = ip.octets();
    if ip.is_loopback() {
        "loopback"
    } else if ip.is_private() {
        "lan"
    } else if ip.is_link_local() {
        "link-local"
    } else if a == 100 && (64..128).contains(&b) {
        "shared"
    } else if ip.is_unspecified() || ip.is_broadcast() || ip.is_multicast() || ip.is_documentation()
    {
        "special"
    } else {
        "public"
    }
}

fn kind_v6(ip: Ipv6Addr) -> &'static str {
    let first = ip.segments()[0];
    if ip.is_loopback() {
        "loopback"
    } else if ip.is_unicast_link_local() {
        "v6-link-local"
    } else if first & 0xfe00 == 0xfc00 {
        "v6-ula"
    } else if ip.is_unspecified() || ip.is_multicast() {
        "v6-special"
    } else {
        "v6"
    }
}

/// The address's tag in this launch's log.
fn tag(ip: IpAddr) -> u16 {
    static KEY: OnceLock<RandomState> = OnceLock::new();
    KEY.get_or_init(RandomState::new).hash_one(ip) as u16
}

/// `-` when there is none.
pub fn opt(addr: Option<SocketAddr>) -> String {
    addr.map_or_else(|| "-".into(), |a| Shown(a).to_string())
}

/// `-` when there is none.
pub fn opt_ip(ip: Option<IpAddr>) -> String {
    ip.map_or_else(|| "-".into(), |a| ShownIp(a).to_string())
}

pub fn list(addrs: &[SocketAddr]) -> String {
    let parts: Vec<String> = addrs.iter().map(|a| Shown(*a).to_string()).collect();
    format!("[{}]", parts.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(a: &str) -> String {
        Shown(a.parse().unwrap()).to_string()
    }

    /// "public#3fa1:40000" → ("public", "3fa1", "40000")
    fn parts(shown: &str) -> (String, String, String) {
        let (kind, rest) = shown.split_once('#').unwrap();
        let (tag, port) = rest.split_once(':').unwrap();
        (kind.into(), tag.into(), port.into())
    }

    #[test]
    fn no_address_is_written_only_its_kind_and_port() {
        for (addr, kind, port) in [
            ("192.168.0.7:40000", "lan", "40000"),
            ("10.1.2.3:5", "lan", "5"),
            ("172.20.0.1:5", "lan", "5"),
            ("169.254.10.20:7", "link-local", "7"),
            ("100.101.102.103:41641", "shared", "41641"),
            ("203.0.113.77:40000", "special", "40000"),
            ("8.8.8.8:53", "public", "53"),
            ("[::ffff:8.8.4.4]:1", "public", "1"),
            ("[2001:4860::1]:40000", "v6", "40000"),
            ("[fd12:3456::1]:2", "v6-ula", "2"),
            ("[fe80::1]:2", "v6-link-local", "2"),
        ] {
            let shown = s(addr);
            let (k, tag, p) = parts(&shown);
            assert_eq!((k.as_str(), p.as_str()), (kind, port), "{addr} → {shown}");
            assert_eq!(tag.len(), 4, "{shown}");
            // nothing of the address itself
            let ip = addr.parse::<SocketAddr>().unwrap().ip();
            assert!(!shown.contains(&ip.to_string()), "{addr} → {shown}");
            if let IpAddr::V4(v4) = ip {
                let [a, b, ..] = v4.octets();
                assert!(!shown.contains(&format!("{a}.{b}")), "{addr} → {shown}");
            }
        }
        assert_eq!(s("127.0.0.1:9"), "127.0.0.1:9");
        assert_eq!(s("[::1]:9"), "[::1]:9");
        assert_eq!(opt(None), "-");
        assert_eq!(opt_ip(None), "-");
    }

    #[test]
    fn the_same_address_has_the_same_tag() {
        let a = s("8.8.8.8:40000");
        let b = s("8.8.8.8:51000");
        let c = s("[::ffff:8.8.8.8]:1");
        assert_eq!(parts(&a).1, parts(&b).1);
        assert_eq!(parts(&a).1, parts(&c).1);
        assert_eq!(
            opt_ip(Some("8.8.8.8".parse().unwrap())),
            a.rsplit_once(':').unwrap().0
        );
        // others (almost always) differ: of 50 addresses, nearly all tags are distinct
        let tags: std::collections::HashSet<String> = (1..=50)
            .map(|i| parts(&s(&format!("8.8.8.{i}:1"))).1)
            .collect();
        assert!(tags.len() >= 48, "{}", tags.len());
        assert_eq!(
            list(&[
                "127.0.0.1:5".parse().unwrap(),
                "127.0.0.1:6".parse().unwrap()
            ]),
            "[127.0.0.1:5, 127.0.0.1:6]"
        );
    }
}
