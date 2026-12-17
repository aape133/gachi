//! The port the router maps for the room, from the receive thread's side: which address of
//! ours the mapping is to lead to, and what the room is told of it. (The mapping's own
//! thread: see `upnp::router_tests`.)

use super::*;
use crate::adapters::{Adapter, Paths};
use crate::upnp::Lan;
use arc_swap::ArcSwap;
use gachi_proto::audio::SampleFormat;

fn at(s: &str) -> SocketAddr {
    s.parse().unwrap()
}

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

const HOME: &str = "192.168.0.7";

/// A receive thread (not run) of a PC at `HOME` on its router's network, with a mesh VPN's
/// adapter beside it, in a room that was told `told`. With it: where the mapping is to
/// lead, as the mapping's thread reads it, and what the app hears.
pub(super) fn receiver(told: &[SocketAddr]) -> (Receiver, Arc<Lan>, mpsc::Receiver<NetEvent>) {
    let card = |name: &str, addr: &str| Adapter {
        name: name.into(),
        description: String::new(),
        index: 0,
        ips: vec![ip(addr)],
        internet: false,
    };
    let cards = vec![card("Home", HOME), card("Mesh", "100.72.1.9")];
    let cfg = NetConfig {
        my_id: 1,
        sample_rate: 48_000,
        packet_frames: 32,
        format: SampleFormat::Pcm24,
        punch_timeout: NetConfig::DEFAULT_PUNCH_TIMEOUT,
        upnp: true,
        peer_timeout: NetConfig::DEFAULT_PEER_TIMEOUT,
    };
    let (_ctl, ctl_rx) = mpsc::channel();
    let (events, events_rx) = mpsc::channel();
    let lan = Arc::new(Lan::default());
    lan.set(Some(ip(HOME)));
    let mut r = Receiver::new(
        Arc::new(Sock::bind().unwrap()),
        cfg,
        7,
        Arc::new(Identity::generate()),
        Arc::new(ArcSwap::from_pointee(Vec::new())),
        Arc::new(Mutex::new(HashMap::new())),
        ctl_rx,
        events,
        Arc::new(AtomicBool::new(false)),
        // (given, so that none is looked up; nothing answers there)
        [Some(at("127.0.0.1:9")), None],
        None,
        Default::default(),
        Paths::asking(&[], cards, |_| None),
        told.to_vec(),
        lan.clone(),
    );
    r.last_lan = Some(ip(HOME));
    (r, lan, events_rx)
}

/// The addresses the app was told to tell the room, if it was.
fn told(events: &mpsc::Receiver<NetEvent>) -> Option<Vec<SocketAddr>> {
    match events.try_recv() {
        Ok(NetEvent::Candidates(addrs)) => Some(addrs),
        Ok(_) => panic!("another event"),
        Err(_) => None,
    }
}

/// The port the router mapped is told with the addresses the room has, and stays among
/// them when they are told anew. (It was in the first list only: after our public address
/// changed, or an adapter was unticked, the room no longer had it.)
#[test]
fn the_port_the_router_mapped_is_told_with_the_rest_and_stays() {
    let start = [at("192.168.0.7:40000"), at("203.0.113.5:61022")];
    let (mut r, _lan, events) = receiver(&start);
    let mapped = at("203.0.113.5:40000");
    // asked for on a network we are not on: leads to an address that is not ours
    r.router_port_mapped(ip("192.168.1.9"), mapped);
    assert_eq!(told(&events), None);
    r.router_port_mapped(ip(HOME), mapped);
    assert_eq!(told(&events), Some(vec![start[0], start[1], mapped]));
    // (the same once more: nothing new to tell)
    r.router_port_mapped(ip(HOME), mapped);
    assert_eq!(told(&events), None);

    // our public address is another: the room is told our addresses anew
    let public = at("203.0.113.6:61022");
    r.announce_addresses(Some(public));
    let anew = told(&events).expect("told anew");
    assert!(anew.contains(&public) && !anew.contains(&start[1]));
    assert!(anew.contains(&mapped), "the mapped port was left out");
}

/// Our network is another: the mapping is to lead to our address there, and the one made
/// on the network left is no longer told, nor taken when it comes late.
#[test]
fn a_port_mapped_on_a_network_left_is_not_told() {
    let (mut r, lan, events) = receiver(&[at("192.168.0.7:40000")]);
    let (old, new) = (at("203.0.113.5:40000"), at("198.51.100.4:40000"));
    r.router_port_mapped(ip(HOME), old);
    assert!(told(&events).is_some_and(|t| t.contains(&old)));

    // (as `check_network` does when it finds another address)
    let elsewhere = ip("192.168.43.20");
    r.last_lan = Some(elsewhere);
    r.want_router_port();
    assert_eq!(lan.get(), Some(elsewhere), "the port is not mapped there");
    r.announce_addresses(None);
    assert!(told(&events).is_some_and(|t| !t.contains(&old)));
    r.router_port_mapped(ip(HOME), old);
    assert_eq!(
        told(&events),
        None,
        "a mapping on the network left was told"
    );
    r.router_port_mapped(elsewhere, new);
    assert!(told(&events).is_some_and(|t| t.contains(&new) && !t.contains(&old)));
}

/// No router is asked from a public address on the PC itself, or through an adapter turned
/// off in the settings while the room lasts; it is again once there is one to ask.
#[test]
fn no_router_is_asked_without_one_or_through_an_adapter_turned_off() {
    let (mut r, lan, _events) = receiver(&[]);
    r.last_lan = Some(ip("203.0.113.5"));
    r.want_router_port();
    assert_eq!(lan.get(), None, "a public address: no router");
    r.last_lan = Some(ip(HOME));
    r.want_router_port();
    assert_eq!(lan.get(), Some(ip(HOME)));

    r.router_port_mapped(ip(HOME), at("203.0.113.5:40000"));
    r.set_adapters(vec!["Home".into()], vec![ip(HOME)], Vec::new());
    assert_eq!(lan.get(), None, "asked through an adapter turned off");
    assert_eq!(r.router, None);
    r.set_adapters(Vec::new(), Vec::new(), Vec::new());
    assert_eq!(lan.get(), Some(ip(HOME)));
}
