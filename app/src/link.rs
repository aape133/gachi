//! Wired vs Wi-Fi: the kind of network card our traffic leaves through. Wi-Fi adds jitter,
//! so the UI warns about it and Windows is asked to keep the card on our channel (see
//! `gachi_net::wifi`). Looked at on entering a room and again while in it (a cable pulled,
//! a dongle plugged in).

use gachi_proto::signal::Link;
use netdev::prelude::InterfaceType as T;
use std::net::IpAddr;

/// What kind of link we are on now: the card the way out to the internet leaves through
/// (to the room's server and the others). Under a VPN or another adapter that is no card
/// of its own, the cards beneath it that have a way out: all Wi-Fi is Wi-Fi, all cable is
/// wired. Needs no answer from anywhere (nothing is sent), so it works without STUN too.
/// `off`: the adapters unticked in the settings. With the card the system goes out through
/// among them, the one gachi goes out through in its place (see `gachi_net::adapters`).
pub fn detect(off: &[String]) -> Link {
    let ip = gachi_net::lan_ip_in_use(off).or_else(gachi_net::lan_ip_now);
    let cards: Vec<Card> = netdev::get_interfaces().iter().map(Card::of).collect();
    kind(ip, &cards)
}

/// What [`detect`] needs of a network interface.
struct Card {
    /// `Unknown`: no card of its own (a VPN's, a virtual machine's, loopback)
    kind: Link,
    ips: Vec<IpAddr>,
    /// up, with a gateway: traffic can leave through it
    way_out: bool,
}

impl Card {
    fn of(i: &netdev::Interface) -> Self {
        Self {
            kind: card_kind(i.if_type),
            ips: (i.ipv4.iter().map(|n| IpAddr::V4(n.addr())))
                .chain(i.ipv6.iter().map(|n| IpAddr::V6(n.addr())))
                .collect(),
            way_out: i.oper_state == netdev::prelude::OperState::Up && i.gateway.is_some(),
        }
    }
}

fn card_kind(t: T) -> Link {
    match t {
        T::Wireless80211 | T::PeerToPeerWireless => Link::Wifi,
        // PPPoE (the PC dials the ISP itself, plugged into the modem) runs over a cable
        T::Ethernet
        | T::FastEthernetT
        | T::FastEthernetFx
        | T::GigabitEthernet
        | T::Ethernet3Megabit
        | T::Ppp => Link::Wired,
        _ => Link::Unknown,
    }
}

/// The link of the card that owns `ip` (the address our traffic leaves from), else of the
/// cards with a way out, if they are all of one kind.
fn kind(ip: Option<IpAddr>, cards: &[Card]) -> Link {
    let owner = ip
        .filter(|ip| !ip.is_loopback())
        .and_then(|ip| cards.iter().find(|c| c.ips.contains(&ip)));
    if let Some(c) = owner.filter(|c| c.kind != Link::Unknown) {
        return c.kind;
    }
    let mut under = cards
        .iter()
        .filter(|c| c.way_out && c.kind != Link::Unknown)
        .map(|c| c.kind);
    match under.next() {
        Some(k) if under.all(|o| o == k) => k,
        _ => Link::Unknown,
    }
}

pub fn label(link: Link) -> &'static str {
    match link {
        Link::Wired => "wired",
        Link::Wifi => "wifi",
        Link::Unknown => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(kind: Link, ip: &str, way_out: bool) -> Card {
        Card {
            kind,
            ips: vec![ip.parse().unwrap()],
            way_out,
        }
    }

    #[test]
    fn detects_without_panicking() {
        // UDP connect sends nothing; this only asks the OS which interface it would use
        let t = std::time::Instant::now();
        let link = detect(&[]);
        println!("link = {} ({:?})", label(link), t.elapsed());
    }

    /// The card the traffic leaves from decides, whatever else is plugged in.
    #[test]
    fn the_card_the_way_out_leaves_from() {
        let cards = [
            card(Link::Wired, "192.168.0.5", true),
            card(Link::Wifi, "192.168.0.9", true),
            card(Link::Unknown, "172.20.0.1", false),
        ];
        let at = |ip: &str| kind(Some(ip.parse().unwrap()), &cards);
        assert_eq!(at("192.168.0.5"), Link::Wired);
        assert_eq!(at("192.168.0.9"), Link::Wifi);
    }

    /// Under a VPN (its adapter is no card): the card beneath it. Two kinds with a way out
    /// (a laptop on cable and Wi-Fi both): which one the VPN rides on cannot be told.
    #[test]
    fn under_a_vpn_the_card_beneath() {
        let vpn = card(Link::Unknown, "10.64.0.2", true);
        let wifi = card(Link::Wifi, "192.168.0.9", true);
        let vm = card(Link::Wired, "172.20.0.1", false);
        let ip = Some("10.64.0.2".parse().unwrap());
        assert_eq!(kind(ip, &[vpn, wifi, vm]), Link::Wifi);
        let both = [
            card(Link::Unknown, "10.64.0.2", true),
            card(Link::Wifi, "192.168.0.9", true),
            card(Link::Wired, "192.168.0.5", true),
        ];
        assert_eq!(kind(ip, &both), Link::Unknown);
    }

    /// No route found (or loopback): the cards with a way out still tell.
    #[test]
    fn without_a_route_the_cards_with_a_way_out() {
        let cards = [
            card(Link::Wifi, "192.168.0.9", true),
            card(Link::Wired, "192.168.56.1", false),
        ];
        assert_eq!(kind(None, &cards), Link::Wifi);
        assert_eq!(kind(Some("127.0.0.1".parse().unwrap()), &cards), Link::Wifi);
        assert_eq!(kind(None, &[]), Link::Unknown);
    }
}
