//! Which of this PC's network adapters gachi connects through.
//!
//! The settings list the adapters there are (Ethernet, Wi-Fi, a VPN's, Tailscale's, a
//! virtual machine's), each with a box that is ticked as it comes. With every box ticked
//! nothing here is asked, and everything goes as it did before there was a list. An adapter
//! the user unticks is not used: its address is not told to the room, nothing is sent
//! toward an address the system would reach through it, and what comes from such an
//! address is not taken.
//!
//! Which adapter a packet leaves through is the system's choice (its routing table):
//! there is one socket, on every address. So for an address we ask the system which of
//! our own addresses it would send from (a UDP `connect`, which sends nothing), and look
//! whether that one belongs to an adapter turned off.
//!
//! When it does, and an adapter in use leads to that address as well, we send through
//! that one: the system is asked for its route there through each adapter in use, and
//! the socket is told the address to send from (see `sock::Sources`). A PC with a cable
//! and Wi-Fi to the same router reached nobody with the cable unticked: the system puts
//! the cable first for every address, and Wi-Fi, ticked, was never sent through.

use crate::sock::{Source, Sources};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;

/// One of this PC's network adapters, as the settings list it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adapter {
    /// what the system calls it ("Ethernet", "Wi-Fi", "Tailscale"): the settings keep the
    /// adapters turned off by this name
    pub name: String,
    /// the card, or the program it belongs to
    pub description: String,
    /// its number in the system: what the system is told to send through it
    pub index: u32,
    /// its addresses (those that reach past the link itself). None: it is up without one,
    /// as a VPN's adapter is while the VPN is off
    pub ips: Vec<IpAddr>,
    /// the way out to the internet leaves through it now
    pub internet: bool,
}

/// What kind of adapter it is, for the log (which writes no adapter's name): "wifi",
/// "virtual" (a VPN's, a virtual machine's), "bluetooth" or "wired".
pub fn kind_of(card: &Adapter) -> &'static str {
    let text = format!("{} {}", card.name, card.description).to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| text.contains(w));
    if has(&["wi-fi", "wifi", "wireless", "wlan", "802.11"]) {
        "wifi"
    } else if has(&[
        "vpn",
        "tailscale",
        "wireguard",
        "zerotier",
        "tap-",
        "tun",
        "hyper-v",
        "vethernet",
        "virtual",
        "vmware",
        "virtualbox",
        "loopback",
        "hamachi",
        "nordlynx",
        "warp",
    ]) {
        "virtual"
    } else if has(&["bluetooth"]) {
        "bluetooth"
    } else {
        "wired"
    }
}

/// The kinds of the adapters `names` (see [`kind_of`]), "gone" for one not there now:
/// "wifi,virtual".
pub fn kinds_of(names: &[String], cards: &[Adapter]) -> String {
    let kinds: Vec<&str> = names
        .iter()
        .map(|n| cards.iter().find(|c| &c.name == n).map_or("gone", kind_of))
        .collect();
    kinds.join(",")
}

/// The adapters that are connected, with the one the internet is reached through marked.
/// One without an address is among them (a VPN's adapter stays while the VPN is off): it
/// can be unticked before the VPN is turned on, and is not used once it is.
pub fn list() -> Vec<Adapter> {
    let out = [
        crate::lan_ip_now(),
        crate::sock::global_ipv6().map(IpAddr::V6),
    ];
    let mut cards = read();
    for c in &mut cards {
        c.internet = out.iter().flatten().any(|ip| c.ips.contains(ip));
    }
    cards
}

/// As [`list`], without asking which one the internet is reached through.
pub(crate) fn read() -> Vec<Adapter> {
    netdev::get_interfaces()
        .iter()
        .filter(|i| i.is_up() && !i.is_loopback())
        .map(|i| {
            listed(
                (i.friendly_name.clone()).unwrap_or_else(|| i.name.clone()),
                i.description.clone().unwrap_or_default(),
                i.index,
                (i.ipv4.iter().map(|n| IpAddr::V4(n.addr())))
                    .chain(i.ipv6.iter().map(|n| IpAddr::V6(n.addr()))),
            )
        })
        .collect()
}

/// An adapter that is up, with those of its addresses gachi could be reached at: none of
/// them when it has only the link's own.
fn listed(
    name: String,
    description: String,
    index: u32,
    ips: impl Iterator<Item = IpAddr>,
) -> Adapter {
    Adapter {
        name,
        description,
        index,
        ips: ips.filter(|ip| reaches_past_the_link(*ip)).collect(),
        internet: false,
    }
}

fn reaches_past_the_link(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => !(v4.is_loopback() || v4.is_link_local() || v4.is_unspecified()),
        // (fe80::/10: the link only)
        IpAddr::V6(v6) => {
            !(v6.is_loopback() || v6.is_unspecified() || v6.segments()[0] & 0xffc0 == 0xfe80)
        }
    }
}

/// The addresses of the adapters named in `off`.
pub(crate) fn addresses(cards: &[Adapter], off: &[String]) -> Vec<IpAddr> {
    cards
        .iter()
        .filter(|c| off.contains(&c.name))
        .flat_map(|c| c.ips.iter().copied())
        .collect()
}

/// The addresses of the adapters named in `off`, as they are now (none named: nothing is
/// read).
pub(crate) fn addresses_now(off: &[String]) -> Vec<IpAddr> {
    if off.is_empty() {
        return Vec::new();
    }
    addresses(&read(), off)
}

/// An adapter in use (not turned off), as [`Paths`] has it: one to send through where
/// the system would send through one turned off.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InUse {
    /// its number in the system
    pub index: u32,
    pub ips: Vec<IpAddr>,
}

/// The adapters not named in `off` that have an address.
pub(crate) fn in_use(cards: &[Adapter], off: &[String]) -> Vec<InUse> {
    cards
        .iter()
        .filter(|c| !off.contains(&c.name) && !c.ips.is_empty())
        .map(|c| InUse {
            index: c.index,
            ips: c.ips.clone(),
        })
        .collect()
}

/// An address on the internet, for asking the system which way out it takes (nothing is
/// sent there).
pub(crate) fn out_v4() -> SocketAddr {
    "1.1.1.1:53".parse().expect("valid")
}

/// As [`out_v4`], over IPv6.
pub(crate) fn out_v6() -> SocketAddr {
    "[2001:4860:4860::8888]:53".parse().expect("valid")
}

/// The IPv4 addresses of the adapters besides the one `main` is on: a second network card,
/// or a VPN both players are on (Tailscale, ZeroTier, Hamachi, a company VPN). Two people
/// whose routers do not let them through to each other can still meet there. Not those of
/// the adapters named in `off`.
pub(crate) fn others(cards: &[Adapter], main: Option<IpAddr>, off: &[String]) -> Vec<Ipv4Addr> {
    let mut out: Vec<Ipv4Addr> = Vec::new();
    for c in cards.iter().filter(|c| !off.contains(&c.name)) {
        for ip in &c.ips {
            if let IpAddr::V4(v4) = *ip {
                if Some(*ip) != main && !out.contains(&v4) {
                    out.push(v4);
                }
            }
        }
    }
    out.truncate(MAX_OTHER);
    out
}

/// At most this many extra adapter addresses are announced (peers knock on each).
pub const MAX_OTHER: usize = 2;

/// How the system is asked for a way around an adapter turned off (see
/// [`through_another`]).
type Around = dyn Fn(SocketAddr, &[InUse]) -> Option<Source> + Send + Sync;

/// How the system is asked: for real, or as a test has it.
struct System {
    /// the adapters there are now (see [`read`])
    cards: Arc<dyn Fn() -> Vec<Adapter> + Send + Sync>,
    /// which of our addresses it would send from toward an address
    source: Arc<dyn Fn(SocketAddr) -> Option<IpAddr> + Send + Sync>,
    /// through which of these adapters an address is reached as well, and from which of
    /// that one's addresses (see [`through_another`])
    other: Arc<Around>,
}

/// The adapters turned off, as the receive thread asks about them: for every address a
/// peer is to be reached at, or is heard from.
pub(crate) struct Paths {
    /// the names of the adapters turned off (as the settings have them)
    off: Vec<String>,
    /// their addresses, as last read (the receive thread does not read the adapters itself
    /// while audio comes in: it is handed them, see `Net::set_adapters_off`)
    ips: Vec<IpAddr>,
    /// the adapters in use, as last read
    on: Vec<InUse>,
    /// what the system answered lately: forgotten every few seconds, as its routes change
    /// (a VPN comes up)
    asked: Vec<(SocketAddr, bool)>,
    /// the addresses the system would reach through an adapter turned off, and an
    /// adapter in use leads to as well: with the address of ours to send from. Asked
    /// again with `asked`; kept meanwhile, as the socket has them (`out`)
    instead: Vec<(IpAddr, Source)>,
    /// the socket's list of these: what it reads at every send
    out: Arc<Sources>,
    system: System,
}

/// No more answers than this are kept (punches from many addresses: the list starts over).
const ASKED_MAX: usize = 64;

/// No more addresses than this are sent to through another adapter (the oldest goes).
const INSTEAD_MAX: usize = 64;

impl Paths {
    /// `out`: the list of the socket that sends (see [`Sources`]).
    pub fn new(off: &[String], cards: &[Adapter], out: Arc<Sources>) -> Self {
        Self {
            off: off.to_vec(),
            ips: addresses(cards, off),
            on: in_use(cards, off),
            asked: Vec::new(),
            instead: Vec::new(),
            out,
            system: System {
                cards: Arc::new(read),
                source: Arc::new(source_toward),
                other: Arc::new(through_another),
            },
        }
    }

    /// The adapters there are now. (Some milliseconds: for when our network changed, not
    /// for every look at the peers.)
    pub fn read(&self) -> Vec<Adapter> {
        (self.system.cards)()
    }

    /// The names of the adapters turned off.
    pub fn off(&self) -> &[String] {
        &self.off
    }

    /// Any adapter turned off has an address now (else every path is one we may use, and
    /// the system is not asked).
    pub fn any_off(&self) -> bool {
        !self.ips.is_empty()
    }

    /// Whether this address of ours may be told to the room: not one of an adapter turned
    /// off.
    pub fn tells(&self, ip: IpAddr) -> bool {
        !self.ips.contains(&ip)
    }

    /// Whether we may send to `to` and take what comes from it: the system would not reach
    /// it through an adapter turned off, or an adapter in use leads there as well (the
    /// socket then sends through that one). (No way there at all: nothing to keep from.)
    pub fn allows(&mut self, to: SocketAddr) -> bool {
        if self.ips.is_empty() {
            return true;
        }
        if let Some(&(_, ok)) = self.asked.iter().find(|(a, _)| *a == to) {
            return ok;
        }
        let (ok, moved) = self.decide(to);
        if moved {
            self.out.set(self.instead.clone());
        }
        if self.asked.len() >= ASKED_MAX {
            self.asked.clear();
        }
        self.asked.push((to, ok));
        ok
    }

    /// The address of ours that we send from toward `to` through another adapter than
    /// the system's own, that one being turned off (see [`allows`](Self::allows)). `None`:
    /// sent as the system has it, or not at all.
    pub fn instead(&mut self, to: SocketAddr) -> Option<IpAddr> {
        self.allows(to);
        (self.instead.iter().find(|(at, _)| *at == to.ip())).map(|(_, from)| from.ip)
    }

    /// Asks the system about `to`: whether it may be sent to, and (kept in `instead`)
    /// from where, if not as the system has it. Second: `instead` is not what it was.
    fn decide(&mut self, to: SocketAddr) -> (bool, bool) {
        let barred = (self.system.source)(to).is_some_and(|from| self.ips.contains(&from));
        let other = (barred.then(|| (self.system.other)(to, &self.on))).flatten();
        let had = self.instead.iter().position(|(at, _)| *at == to.ip());
        let moved = match (had, other) {
            (Some(i), Some(from)) if self.instead[i].1 == from => false,
            (Some(i), Some(from)) => {
                self.instead[i].1 = from;
                true
            }
            (Some(i), None) => {
                self.instead.remove(i);
                true
            }
            (None, Some(from)) => {
                if self.instead.len() >= INSTEAD_MAX {
                    self.instead.remove(0);
                }
                self.instead.push((to.ip(), from));
                true
            }
            (None, None) => false,
        };
        (!barred || other.is_some(), moved)
    }

    /// Every address sent to through another adapter is asked about again: the adapters
    /// are not what they were. (The socket keeps what it had until all are asked: nothing
    /// leaves through an adapter turned off in between.)
    fn decide_again(&mut self) {
        let was = std::mem::take(&mut self.instead);
        if !self.ips.is_empty() {
            for (at, _) in &was {
                // (the port is none of a route's business)
                self.decide(SocketAddr::new(*at, 9));
            }
        }
        if self.instead != was {
            self.out.set(self.instead.clone());
        }
    }

    /// Those of `addrs` we may use (see [`allows`](Self::allows)), in their order.
    pub fn allowed(&mut self, addrs: &[SocketAddr]) -> Vec<SocketAddr> {
        addrs.iter().copied().filter(|a| self.allows(*a)).collect()
    }

    /// The system is asked afresh from here on.
    pub fn forget(&mut self) {
        self.asked.clear();
    }

    /// The adapters turned off and their addresses now, and the ones in use. `true`: they
    /// are not what they were.
    pub fn set(&mut self, off: Vec<String>, ips: Vec<IpAddr>, on: Vec<InUse>) -> bool {
        let changed = self.off != off || self.ips != ips || self.on != on;
        if changed {
            self.off = off;
            self.ips = ips;
            self.on = on;
            self.asked.clear();
            self.decide_again();
        }
        changed
    }

    /// As [`set`](Self::set), for the same adapters turned off, as `cards` were just read.
    pub fn set_cards(&mut self, cards: &[Adapter]) -> bool {
        let off = self.off.clone();
        let (ips, on) = (addresses(cards, &off), in_use(cards, &off));
        self.set(off, ips, on)
    }

    /// Tests: a PC with the adapters `cards`, whose system sends from `source`'s address.
    #[cfg(test)]
    pub fn asking(
        off: &[&str],
        cards: Vec<Adapter>,
        source: impl Fn(SocketAddr) -> Option<IpAddr> + Send + Sync + 'static,
    ) -> Self {
        let off: Vec<String> = off.iter().map(|s| s.to_string()).collect();
        Self {
            ips: addresses(&cards, &off),
            on: in_use(&cards, &off),
            off,
            asked: Vec::new(),
            instead: Vec::new(),
            out: Arc::default(),
            system: System {
                cards: Arc::new(move || cards.clone()),
                source: Arc::new(source),
                // (as a PC on which no other adapter leads anywhere)
                other: Arc::new(|_, _| None),
            },
        }
    }

    /// Tests: with the system answering `other` for the way through another adapter.
    #[cfg(test)]
    pub fn reaching(
        mut self,
        other: impl Fn(SocketAddr, &[InUse]) -> Option<Source> + Send + Sync + 'static,
    ) -> Self {
        self.system.other = Arc::new(other);
        self
    }

    /// Tests: telling `out` (a socket's list) where to send from.
    #[cfg(test)]
    pub fn telling(mut self, out: Arc<Sources>) -> Self {
        self.out = out;
        self
    }
}

/// Our address toward the internet through an adapter in use, for a PC with the adapters
/// named in `off` turned off: the one the system sends from, or, that one's adapter
/// being turned off, the address of another one that leads out as well (see [`Paths`]).
/// `None`: no way out through an adapter in use. (Reads the adapters: some milliseconds.)
pub fn way_out(off: &[String]) -> Option<IpAddr> {
    let system = source_toward(out_v4());
    if off.is_empty() {
        return system;
    }
    let mut paths = Paths::new(off, &read(), Arc::default());
    (system.filter(|ip| paths.tells(*ip))).or_else(|| paths.instead(out_v4()))
}

/// The name of the adapter gachi goes out to the internet through in place of the
/// system's own, that one being named in `off` (see [`Paths`]). `None`: the system's own
/// is in use, or no other leads out. `cards`: as [`list`] has them.
pub fn way_out_instead(cards: &[Adapter], off: &[String]) -> Option<String> {
    if !cards.iter().any(|c| c.internet && off.contains(&c.name)) {
        return None;
    }
    let from = Paths::new(off, cards, Arc::default()).instead(out_v4())?;
    (cards.iter().find(|c| c.ips.contains(&from))).map(|c| c.name.clone())
}

/// Through which of the adapters `on` the system reaches `to` as well, were it to send
/// through that one alone, and from which of its addresses (see [`closest`] for which of
/// several, and which not at all). Reads the system's routes; sends nothing.
#[cfg(windows)]
fn through_another(to: SocketAddr, on: &[InUse]) -> Option<Source> {
    // (the system's own route there: through the adapter turned off)
    let (own, _, _) = route_through(0, to)?;
    let ways = on.iter().filter_map(|card| {
        let (close, cost, ip) = route_through(card.index, to)?;
        // (an address of that adapter's as we have them: one that reaches past the link)
        let index = card.index;
        (card.ips.contains(&ip)).then_some((close, cost, Source { ip, index }))
    });
    closest(own, if to.is_ipv4() { WIDE_V4 } else { WIDE_V6 }, ways)
}

/// A route no closer than this is a way out to everywhere: the plain one (`/0`), and the
/// two halves a VPN that takes everything puts before it (`/1`).
const WIDE_V4: u8 = 1;

/// As [`WIDE_V4`], for IPv6: all the addresses in use on the internet are one eighth
/// (`2000::/3`), which some VPNs route in place of everything.
const WIDE_V6: u8 = 3;

/// The adapter to go around through, of those that lead to an address: for each, how
/// close its route there is (the length of the network's prefix), the route's cost, and
/// the address to send from. `own`: how close the system's own route is, through the
/// adapter turned off.
///
/// A route less close than the system's own is no way around. The address is on the
/// network of the adapter turned off (a VPN's range, the network of a cable to another
/// router), and a way out to everywhere leads past it: what we sent would be lost, while
/// what the other side sent still came in through the adapter turned off. Unless the
/// system's own route is a way out to everywhere as well (no closer than `wide`): then
/// any other way out leads there too. Of those left: the closest, then the cheapest.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn closest(own: u8, wide: u8, ways: impl Iterator<Item = (u8, u64, Source)>) -> Option<Source> {
    ways.filter(|(close, _, _)| *close >= own || own <= wide)
        .max_by_key(|(close, cost, _)| (*close, std::cmp::Reverse(*cost)))
        .map(|(_, _, from)| from)
}

/// The system's route to `to` through the adapter numbered `index` alone (0: through
/// whichever it would take): how close it is, what it costs, and the address of ours it
/// would send from. `None`: no route there through that adapter.
#[cfg(windows)]
fn route_through(index: u32, to: SocketAddr) -> Option<(u8, u64, IpAddr)> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{GetBestRoute2, MIB_IPFORWARD_ROW2};
    use windows_sys::Win32::Networking::WinSock::{
        AF_INET, AF_INET6, IN6_ADDR, IN6_ADDR_0, IN_ADDR, IN_ADDR_0, SOCKADDR_IN, SOCKADDR_IN6,
        SOCKADDR_IN6_0, SOCKADDR_INET,
    };
    let mut dest = SOCKADDR_INET::default();
    let family = match to {
        SocketAddr::V4(a) => {
            dest.Ipv4 = SOCKADDR_IN {
                sin_family: AF_INET,
                sin_port: 0,
                sin_addr: IN_ADDR {
                    S_un: IN_ADDR_0 {
                        S_addr: u32::from_ne_bytes(a.ip().octets()),
                    },
                },
                sin_zero: [0; 8],
            };
            AF_INET
        }
        SocketAddr::V6(a) => {
            dest.Ipv6 = SOCKADDR_IN6 {
                sin6_family: AF_INET6,
                sin6_port: 0,
                sin6_flowinfo: 0,
                sin6_addr: IN6_ADDR {
                    u: IN6_ADDR_0 {
                        Byte: a.ip().octets(),
                    },
                },
                Anonymous: SOCKADDR_IN6_0 {
                    sin6_scope_id: a.scope_id(),
                },
            };
            AF_INET6
        }
    };
    let mut route = MIB_IPFORWARD_ROW2::default();
    let mut from = SOCKADDR_INET::default();
    // SAFETY: the pointers are to values of ours, valid for the call; the adapter is named
    // by its number (the other way of naming it is left out: null), and so is the address
    // to send from, which the system picks
    let found = unsafe {
        GetBestRoute2(
            std::ptr::null(),
            index,
            std::ptr::null(),
            &dest,
            0,
            &mut route,
            &mut from,
        )
    };
    if found != 0 {
        return None;
    }
    // SAFETY: the family says which of the two the system filled in
    let ip: IpAddr = unsafe {
        match from.si_family {
            AF_INET => Ipv4Addr::from(from.Ipv4.sin_addr.S_un.S_addr.to_ne_bytes()).into(),
            AF_INET6 => std::net::Ipv6Addr::from(from.Ipv6.sin6_addr.u.Byte).into(),
            _ => return None,
        }
    };
    let cost = route.Metric as u64 + interface_metric(family, route.InterfaceIndex) as u64;
    Some((route.DestinationPrefix.PrefixLength, cost, ip))
}

/// (Elsewhere the system's routes are left as they are.)
#[cfg(not(windows))]
fn through_another(_to: SocketAddr, _on: &[InUse]) -> Option<Source> {
    None
}

/// What the system adds to the cost of every route through an adapter (the lower, the
/// sooner it is used).
#[cfg(windows)]
fn interface_metric(family: u16, index: u32) -> u32 {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetIpInterfaceEntry, InitializeIpInterfaceEntry, MIB_IPINTERFACE_ROW,
    };
    let mut row = MIB_IPINTERFACE_ROW::default();
    // SAFETY: a row of ours, valid for both calls
    unsafe {
        InitializeIpInterfaceEntry(&mut row);
        row.Family = family;
        row.InterfaceIndex = index;
        match GetIpInterfaceEntry(&mut row) {
            0 => row.Metric,
            _ => u32::MAX / 2,
        }
    }
}

/// Which of our addresses the system would send from toward `to` (UDP `connect` sends
/// nothing; it only has the system pick the way and the address).
fn source_toward(to: SocketAddr) -> Option<IpAddr> {
    let any: SocketAddr = match to {
        SocketAddr::V4(_) => (crate::sock::any_v4(), 0).into(),
        SocketAddr::V6(_) => (crate::sock::any_v6(), 0).into(),
    };
    let probe = UdpSocket::bind(any).ok()?;
    probe.connect(to).ok()?;
    let ip = probe.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then_some(ip)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn at(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    fn card(name: &str, ips: &[&str]) -> Adapter {
        Adapter {
            name: name.into(),
            description: String::new(),
            index: 0,
            ips: ips.iter().map(|s| ip(s)).collect(),
            internet: false,
        }
    }

    #[test]
    fn the_log_gets_an_adapters_kind_not_its_name() {
        let with = |name: &str, description: &str| Adapter {
            description: description.into(),
            ..card(name, &[])
        };
        let cards = [
            with("Wi-Fi", "Some 802.11ax Wireless Card"),
            with("Ethernet", "Some Gigabit Ethernet Controller"),
            with("Tailscale", "Tailscale Tunnel"),
            with("vEthernet (WSL)", "Hyper-V Virtual Ethernet Adapter"),
            with(
                "Bluetooth Network Connection",
                "Bluetooth Device (Personal Area Network)",
            ),
        ];
        let kinds: Vec<&str> = cards.iter().map(kind_of).collect();
        assert_eq!(kinds, ["wifi", "wired", "virtual", "virtual", "bluetooth"]);
        let off = ["Tailscale".to_string(), "Ethernet".into(), "Gone".into()];
        assert_eq!(kinds_of(&off, &cards), "virtual,wired,gone");
    }

    /// A PC with a cable and Wi-Fi to the same router, and a VPN mesh: the adapters 10,
    /// 11 and 12.
    fn two_to_one_router() -> Vec<Adapter> {
        let mut cards = vec![
            card("Ethernet", &["192.168.0.5"]),
            card("Wi-Fi", &["192.168.0.6"]),
            card("Mesh", &["100.90.1.2"]),
        ];
        for (i, c) in cards.iter_mut().enumerate() {
            c.index = 10 + i as u32;
        }
        cards
    }

    const WIFI: Source = Source {
        ip: IpAddr::V4(Ipv4Addr::new(192, 168, 0, 6)),
        index: 11,
    };

    /// The ways around on that PC (see `closest`): through Wi-Fi to everywhere but the
    /// mesh's range, through the mesh to its own range.
    fn other_ways(to: SocketAddr, on: &[InUse]) -> Option<Source> {
        let mesh = matches!(to.ip(), IpAddr::V4(v4) if v4.octets()[0] == 100);
        on.iter().find_map(|card| match card.index {
            12 if mesh => Some(Source {
                ip: ip("100.90.1.2"),
                index: 12,
            }),
            11 if !mesh => Some(WIFI),
            _ => None,
        })
    }

    /// The system sends through the cable first, for the router's network and for the
    /// internet. With the cable turned off and Wi-Fi in use, both are sent to through
    /// Wi-Fi, from its address: nothing was sent at all. What the system reaches through
    /// an adapter in use is left to it.
    #[test]
    fn the_way_turned_off_is_gone_around_through_an_adapter_in_use() {
        let out = Arc::new(Sources::default());
        let mut p = Paths::asking(&["Ethernet"], two_to_one_router(), routes)
            .reaching(other_ways)
            .telling(out.clone());
        let (lan, far, mesh) = (
            at("192.168.0.9:4000"),
            at("203.0.113.7:4000"),
            at("100.80.3.4:4000"),
        );
        assert!(p.allows(lan) && p.allows(far) && p.allows(mesh));
        assert_eq!(out.toward(lan.ip()), Some(WIFI));
        assert_eq!(out.toward(far.ip()), Some(WIFI));
        assert_eq!(
            out.toward(mesh.ip()),
            None,
            "the system's own way is in use"
        );
        assert_eq!(p.instead(far), Some(WIFI.ip));
        assert_eq!(p.instead(mesh), None);
        // Wi-Fi turned off too: nothing leads there, and the socket is told so at once
        let cards = two_to_one_router();
        let set = |p: &mut Paths, off: &[&str]| {
            let off = names(off);
            p.set(off.clone(), addresses(&cards, &off), in_use(&cards, &off))
        };
        assert!(set(&mut p, &["Ethernet", "Wi-Fi"]));
        assert_eq!(out.toward(lan.ip()), None);
        assert_eq!(out.toward(far.ip()), None);
        assert!(!p.allows(lan) && !p.allows(far) && p.allows(mesh));
        // the mesh alone turned off: the cable and Wi-Fi as the system has them
        assert!(set(&mut p, &["Ethernet"]));
        assert!(p.allows(far));
        assert_eq!(out.toward(far.ip()), Some(WIFI));
        assert!(set(&mut p, &["Mesh"]));
        assert!(p.allows(lan) && p.allows(far) && !p.allows(mesh));
        assert_eq!(
            out.toward(far.ip()),
            None,
            "sent through Wi-Fi with the cable in use"
        );
        assert_eq!(out.toward(lan.ip()), None);
    }

    /// Which adapter is a way around: one whose route there is as close as the system's
    /// own, through the adapter turned off. A VPN's own range, or the network of a cable to
    /// another router, is not reached by a way out to everywhere: we sent there and were
    /// not heard, while the other side still was.
    #[test]
    fn a_way_out_to_everywhere_is_no_way_around_to_a_network_of_its_own() {
        let from = |last, index| Source {
            ip: Ipv4Addr::new(192, 168, 0, last).into(),
            index,
        };
        let (wifi, phone, mesh) = (from(6, 11), from(7, 13), from(8, 12));
        let pick = |own, ways: &[(u8, u64, Source)]| closest(own, WIDE_V4, ways.iter().copied());
        // the router's network, both on it: the other one there
        assert_eq!(pick(24, &[(24, 291, wifi)]), Some(wifi));
        // the internet: the cheapest other way out
        assert_eq!(pick(0, &[(0, 35, wifi), (0, 60, phone)]), Some(wifi));
        assert_eq!(pick(0, &[(0, 75, wifi), (0, 60, phone)]), Some(phone));
        // a VPN's range (the mesh turned off), or a cable to another router: Wi-Fi's way
        // out does not lead there
        assert_eq!(pick(32, &[(0, 35, wifi)]), None);
        assert_eq!(pick(10, &[(0, 35, wifi)]), None);
        assert_eq!(pick(24, &[(0, 35, wifi)]), None);
        // a VPN that takes everything, turned off: its halves are a way out like any
        assert_eq!(pick(1, &[(0, 35, wifi)]), Some(wifi));
        assert_eq!(closest(3, WIDE_V6, [(0, 35, wifi)].into_iter()), Some(wifi));
        assert_eq!(closest(48, WIDE_V6, [(0, 35, wifi)].into_iter()), None);
        // the closest first, whatever it costs
        assert_eq!(pick(0, &[(0, 5, wifi), (24, 900, mesh)]), Some(mesh));
        assert_eq!(pick(24, &[]), None);
    }

    /// The adapter sent through instead got another address (Wi-Fi joined another
    /// network): every address sent to from the old one is asked about again, when the
    /// adapters are read, and not before the system's answers are asked for again.
    #[test]
    fn an_adapter_gone_around_through_that_moved_is_asked_about_again() {
        let now = Arc::new(std::sync::Mutex::new(WIFI));
        let out = Arc::new(Sources::default());
        let wifi = now.clone();
        let mut p = Paths::asking(&["Ethernet"], two_to_one_router(), routes)
            .reaching(move |_, on| {
                (on.iter().any(|c| c.index == 11)).then(|| *wifi.lock().unwrap())
            })
            .telling(out.clone());
        let (lan, far) = (at("192.168.0.9:4000"), at("203.0.113.7:4000"));
        assert!(p.allows(lan) && p.allows(far));
        assert_eq!(out.toward(far.ip()), Some(WIFI));
        // the same adapters, read again: nothing to do
        assert!(!p.set_cards(&two_to_one_router()));
        // Wi-Fi on another network
        let moved = Source {
            ip: ip("172.20.10.4"),
            index: 11,
        };
        *now.lock().unwrap() = moved;
        p.forget();
        assert_eq!(out.toward(far.ip()), Some(WIFI), "nothing asked yet");
        assert!(p.allows(far));
        assert_eq!(out.toward(far.ip()), Some(moved));
        assert_eq!(out.toward(lan.ip()), Some(WIFI), "not asked about since");
        let mut cards = two_to_one_router();
        cards[1].ips = vec![moved.ip];
        assert!(p.set_cards(&cards));
        assert_eq!(out.toward(lan.ip()), Some(moved));
        assert_eq!(out.toward(far.ip()), Some(moved));
        // more addresses than are kept: the oldest go, no more are kept
        for last in 0..(INSTEAD_MAX as u8 + 9) {
            p.allows(SocketAddr::new(
                Ipv4Addr::new(203, 0, 113, last).into(),
                4000,
            ));
        }
        assert_eq!(p.instead.len(), INSTEAD_MAX);
        assert_eq!(out.toward(lan.ip()), None);
        assert_eq!(out.toward(ip("203.0.113.70")), Some(moved));
    }

    /// A home PC: a cable to the router, and a VPN mesh on top.
    fn home() -> Vec<Adapter> {
        vec![
            card("Ethernet", &["192.168.0.5", "2001:db8::5"]),
            card("Mesh", &["100.90.1.2", "fd7a::2"]),
            card("Virtual switch", &["172.20.0.1"]),
        ]
    }

    /// The system's routes on that PC: the mesh's range through the mesh, the rest through
    /// the cable.
    fn routes(to: SocketAddr) -> Option<IpAddr> {
        Some(match to.ip() {
            IpAddr::V4(v4) if v4.octets()[0] == 100 => ip("100.90.1.2"),
            IpAddr::V4(v4) if v4.octets()[0] == 172 => ip("172.20.0.1"),
            IpAddr::V4(_) => ip("192.168.0.5"),
            IpAddr::V6(_) => ip("2001:db8::5"),
        })
    }

    fn names(off: &[&str]) -> Vec<String> {
        off.iter().map(|s| s.to_string()).collect()
    }

    fn paths(off: &[&str]) -> Paths {
        Paths::asking(off, home(), routes)
    }

    /// With every box ticked the system is never asked, and every address may be used: as
    /// before there was a list.
    #[test]
    fn nothing_turned_off_asks_nothing() {
        let mut p = Paths::asking(&[], home(), |_| panic!("the system was asked"));
        assert!(!p.any_off());
        for a in ["192.168.0.9:4000", "100.80.3.4:4000", "[2001:db8::9]:4000"] {
            assert!(p.allows(at(a)));
        }
        assert!(p.tells(ip("100.90.1.2")));
        // an adapter turned off that is not there now (the VPN is not running): the same
        let cable = vec![card("Ethernet", &["192.168.0.5"])];
        let mut p = Paths::asking(&["Mesh"], cable, |_| panic!("the system was asked"));
        assert!(!p.any_off() && p.allows(at("100.80.3.4:4000")));
        assert_eq!(p.read().len(), 1);
    }

    /// The mesh turned off: nothing toward its range, its address not told; the home
    /// network and the internet as they were.
    #[test]
    fn an_adapter_turned_off_is_not_used() {
        let mut p = paths(&["Mesh"]);
        assert!(p.any_off());
        assert!(!p.allows(at("100.80.3.4:4000")), "the peer's mesh address");
        assert!(p.allows(at("192.168.0.9:4000")), "same router");
        assert!(p.allows(at("203.0.113.5:4000")), "over the internet");
        assert!(p.allows(at("[2001:db8::9]:4000")));
        assert!(!p.tells(ip("100.90.1.2")) && !p.tells(ip("fd7a::2")));
        assert!(p.tells(ip("192.168.0.5")));
        let all = [
            at("192.168.0.9:4000"),
            at("100.80.3.4:4000"),
            at("203.0.113.5:4000"),
        ];
        assert_eq!(p.allowed(&all), [all[0], all[2]], "in the order given");
    }

    /// The adapter the internet is reached through turned off: only what the others reach.
    #[test]
    fn the_way_out_turned_off_leaves_the_others() {
        let mut p = paths(&["Ethernet"]);
        assert!(!p.allows(at("192.168.0.9:4000")));
        assert!(!p.allows(at("203.0.113.5:4000")));
        assert!(!p.allows(at("[2001:db8::9]:4000")));
        assert!(p.allows(at("100.80.3.4:4000")), "the mesh is still on");
    }

    /// Where the system has no way to an address, there is nothing to keep from.
    #[test]
    fn no_way_there_is_not_refused() {
        let mut p = Paths::asking(&["Mesh"], home(), |_| None);
        assert!(p.allows(at("[2001:db8::9]:4000")));
    }

    /// The system is asked once per address, until the answers are forgotten or the
    /// adapters change (its routes may have).
    #[test]
    fn answers_are_kept_until_forgotten() {
        static ASKED: AtomicUsize = AtomicUsize::new(0);
        let mut p = Paths::asking(&["Mesh"], home(), |to| {
            ASKED.fetch_add(1, Ordering::Relaxed);
            routes(to)
        });
        let asked = || ASKED.load(Ordering::Relaxed);
        for _ in 0..50 {
            assert!(!p.allows(at("100.80.3.4:4000")));
            assert!(p.allows(at("192.168.0.9:4000")));
        }
        assert_eq!(asked(), 2);
        p.forget();
        assert!(!p.allows(at("100.80.3.4:4000")));
        assert_eq!(asked(), 3);
        // the same adapters again: nothing changed, the answers stay
        let mesh = names(&["Mesh"]);
        assert!(!p.set(
            mesh.clone(),
            addresses(&home(), &mesh),
            in_use(&home(), &mesh)
        ));
        assert!(!p.set_cards(&home()), "the same adapters, read again");
        assert!(!p.allows(at("100.80.3.4:4000")));
        assert_eq!(asked(), 3);
        // the mesh came back with another address: asked afresh
        let mut back = home();
        back[1].ips = vec![ip("100.90.7.7")];
        assert!(p.set_cards(&back));
        assert_eq!(p.off(), names(&["Mesh"]));
        assert!(p.allows(at("100.80.3.4:4000")), "sent from the old address");
        assert_eq!(asked(), 4);
        // punches from more addresses than are kept: the list starts over, no more
        for port in 0..(ASKED_MAX as u16 * 3) {
            p.allows(SocketAddr::new(ip("203.0.113.5"), 1000 + port));
        }
        assert!(p.asked.len() <= ASKED_MAX);
    }

    /// The addresses we tell besides the main one: not the main adapter's, not those of
    /// adapters turned off, and no more than `MAX_OTHER`.
    #[test]
    fn other_adapters_addresses() {
        let v4 = |s: &str| s.parse::<Ipv4Addr>().unwrap();
        let main = Some(ip("192.168.0.5"));
        assert_eq!(
            others(&home(), main, &[]),
            [v4("100.90.1.2"), v4("172.20.0.1")]
        );
        assert_eq!(others(&home(), main, &names(&["Mesh"])), [v4("172.20.0.1")]);
        // the main adapter turned off: its address is not one of "the others" either
        assert_eq!(
            others(&home(), main, &names(&["Ethernet"])),
            [v4("100.90.1.2"), v4("172.20.0.1")]
        );
        let mut many = home();
        many.push(card("Second card", &["10.0.0.7"]));
        assert_eq!(others(&many, main, &[]).len(), MAX_OTHER);
        // (turned off ones do not take the places of the ones in use)
        assert_eq!(
            others(&many, main, &names(&["Mesh", "Virtual switch"])),
            [v4("10.0.0.7")]
        );
        assert_eq!(
            addresses(&home(), &names(&["Mesh", "Gone"])),
            [ip("100.90.1.2"), ip("fd7a::2")]
        );
    }

    /// This PC's adapters, read for real: each has a name and an address. Prints how long
    /// A VPN's adapter stays while the VPN is off, with the link's own addresses only. It
    /// is listed, with no address of ours on it: unticked now, there is nothing to bar yet.
    #[test]
    fn an_adapter_without_an_address_is_listed() {
        let name = || "Mesh".to_string();
        let off = listed(
            name(),
            "Mesh Tunnel".into(),
            7,
            [ip("169.254.83.107"), ip("fe80::1")].into_iter(),
        );
        assert_eq!(off.name, "Mesh");
        assert!(off.ips.is_empty());
        assert!(addresses(std::slice::from_ref(&off), &[name()]).is_empty());
        // the VPN is turned on: the same adapter, now with the addresses to bar
        let on = listed(
            name(),
            "Mesh Tunnel".into(),
            7,
            [
                ip("169.254.83.107"),
                ip("100.90.1.2"),
                ip("fe80::1"),
                ip("fd7a:115c:a1e0::2"),
            ]
            .into_iter(),
        );
        let its = [ip("100.90.1.2"), ip("fd7a:115c:a1e0::2")];
        assert_eq!(on.ips, its);
        // (in use: an adapter to send through only once it has an address)
        assert!(in_use(&[off], &[]).is_empty());
        assert_eq!(in_use(std::slice::from_ref(&on), &[])[0].index, 7);
        assert!(in_use(std::slice::from_ref(&on), &[name()]).is_empty());
        assert_eq!(addresses(&[on], &[name()]), its);
    }

    /// the look and one question to the system take (the look is not made on the receive
    /// thread while audio comes in; the question is).
    #[test]
    fn reads_this_pcs_adapters() {
        let t = std::time::Instant::now();
        let cards = list();
        let look = t.elapsed();
        for c in &cards {
            assert!(!c.name.is_empty());
        }
        let t = std::time::Instant::now();
        let n = 200;
        for i in 0..n {
            let _ = source_toward(SocketAddr::new(ip("203.0.113.5"), 4000 + i));
        }
        let ask = t.elapsed() / n as u32;
        println!(
            "{} adapters ({} toward the internet, {} without an address), read in {look:?}; one question {ask:?}",
            cards.len(),
            cards.iter().filter(|c| c.internet).count(),
            cards.iter().filter(|c| c.ips.is_empty()).count()
        );
    }

    /// By hand, on a PC with two adapters that lead to the same place (a cable and Wi-Fi
    /// to one router): that a datagram goes out through the adapter the socket is told,
    /// and not through the one the system puts first. Sends 200 small datagrams twice to
    /// the router and twice to an address nothing is at (192.0.2.1), from a socket as the
    /// app opens it, and reads how many each adapter sent. Windows may ask whether the
    /// test program may use the network: the answer does not matter, nothing is listened
    /// for. (Run once: see `Sock::send_from` for what it showed.)
    /// `GACHI_TEST_ALL_ADDRESSES=1 cargo test -p gachi-net --lib -- --ignored --exact adapters::tests::goes_out_through_the_adapter_it_is_told --nocapture`
    #[cfg(windows)]
    #[test]
    #[ignore = "by hand: sends from a socket on every address, through this PC's adapters"]
    fn goes_out_through_the_adapter_it_is_told() {
        use windows_sys::Win32::NetworkManagement::IpHelper::{GetIfEntry2, MIB_IF_ROW2};
        if crate::sock::this_pc_only() {
            println!("not run: set GACHI_TEST_ALL_ADDRESSES=1");
            return;
        }
        const N: u64 = 200;
        let sent_by = |index: u32| {
            let mut row = MIB_IF_ROW2 {
                InterfaceIndex: index,
                ..Default::default()
            };
            // SAFETY: a row of ours, valid for the call
            assert_eq!(unsafe { GetIfEntry2(&mut row) }, 0);
            row.OutUcastPkts
        };
        let cards = read();
        let socket = crate::sock::Sock::bind().unwrap();
        let router = crate::natpmp::gateway().map(|ip| SocketAddr::new(ip.into(), 9));
        let mut looked = 0;
        for to in [router, Some(at("192.0.2.1:9"))].into_iter().flatten() {
            let Some(own) = source_toward(to) else {
                println!("no way there at all");
                continue;
            };
            let Some(first) = cards.iter().find(|c| c.ips.contains(&own)) else {
                continue;
            };
            let others = in_use(&cards, std::slice::from_ref(&first.name));
            let Some(other) = through_another(to, &others) else {
                println!("no other adapter leads where the system's first one does");
                continue;
            };
            let round = |told: bool| {
                (socket.sources()).set(if told {
                    vec![(to.ip(), other)]
                } else {
                    Vec::new()
                });
                let before = (sent_by(first.index), sent_by(other.index));
                for _ in 0..N {
                    socket.send_to(&[0u8; 16], to).unwrap();
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                std::thread::sleep(std::time::Duration::from_millis(700));
                let after = (sent_by(first.index), sent_by(other.index));
                (after.0 - before.0, after.1 - before.1)
            };
            let (as_system, as_told) = (round(false), round(true));
            println!(
                "of {N} datagrams, by the system's first adapter / by the other one: {as_system:?} as the system has it, {as_told:?} told the other one ({} route)",
                if Some(to) == router { "the router's network" } else { "the way out" },
            );
            assert!(as_system.0 >= N * 9 / 10 && as_system.1 < N / 2);
            assert!(as_told.1 >= N * 9 / 10, "not sent through the adapter told");
            looked += 1;
        }
        println!("looked at {looked} of 2 routes");
    }
}
