use crate::control::ControlChannel;
use crate::crypto::{Identity, PeerCrypto, ReplayWindow};
use crate::sock::Sock;
use crate::stats::{PeerNetStats, StreamTracker};
use crate::{now_us, Ctl, NetConfig, NetEvent, Routes};
use gachi_engine::Frame;
use gachi_proto::audio::{self, Packet, KEM_CT_LEN, MAX_INNER, MAX_KEM, MAX_SEALED, MAX_WIRE};
use gachi_proto::PeerId;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

mod kem;
mod packets;
mod requests;
mod timers;

/// One peer the audio thread sends to: as in [`crate::Routes`].
type Route = (PeerId, SocketAddr, Arc<PeerCrypto>, bool);

/// How long a replaced route list is kept before it is freed (see `old_routes`).
const OLD_ROUTES_KEEP: Duration = Duration::from_secs(1);

/// Not connected yet: the peer's addresses are punched this often,
const PUNCH_EVERY: Duration = Duration::from_millis(20);
/// and this often once that has gone on for `PUNCH_FAST_FOR`. Two networks that reach
/// each other do so in the first moments. To one that is not reached, a punch every 20 ms
/// to each of its addresses until the punch timeout was some four hundred packets per
/// address, where nobody listens. (New addresses for the peer start the fast punches
/// anew; and whoever starts later punches fast, and is answered at once.)
const PUNCH_SLOWLY_EVERY: Duration = Duration::from_millis(100);
const PUNCH_FAST_FOR: Duration = Duration::from_secs(1);
const PING_EVERY: Duration = Duration::from_millis(500);
/// A connected peer silent this long: punch again (its address or ours may have changed).
const REPUNCH_AFTER: Duration = Duration::from_secs(2);
const REPUNCH_EVERY: Duration = Duration::from_millis(100);
/// How often we look whether our own network changed (Wi-Fi ↔ wired, new IP).
const NET_CHECK_EVERY: Duration = Duration::from_secs(3);
/// After our network changed, punch everyone for this long.
const REPUNCH_FOR: Duration = Duration::from_secs(15);
/// A STUN answer we wait for no longer than this.
const STUN_WAIT: Duration = Duration::from_secs(1);
/// A connected peer silent this long: start asking a STUN server whether we are online.
const PROBE_AFTER: Duration = Duration::from_secs(3);
const PROBE_EVERY: Duration = Duration::from_secs(2);
/// Nothing at all heard for this long (no peer, no STUN answer): we are offline.
const OFFLINE_AFTER: Duration = Duration::from_secs(5);
/// After connecting, keep trying the peer's better addresses this long (see `path_rank`):
/// the first address that gets through is not always the shortest path.
const UPGRADE_FOR: Duration = Duration::from_secs(3);
const UPGRADE_EVERY: Duration = Duration::from_millis(100);
/// Of two players the one with the lower id leads: it says which way the two talk (see
/// `packets::roams`). A way that has brought it nothing for this long, while the other's
/// packets come from another of its addresses, it leaves for that one. Longer than a round
/// trip on any link worth playing over: the one who follows takes one to come over.
const ROAM_AFTER: Duration = Duration::from_millis(500);
/// The ML-KEM offer (see `Pq`) is sent again this often until the peer's first sealed
/// packet opens: for `KEM_FAST_FOR`, then (and to a peer gone silent) every
/// `KEM_SLOW_EVERY`. It is the largest packet there is (1192 bytes).
const KEM_EVERY: Duration = Duration::from_millis(100);
const KEM_FAST_FOR: Duration = Duration::from_secs(3);
const KEM_SLOW_EVERY: Duration = Duration::from_secs(1);
/// Offers and answers from one peer closer together than this are not looked at (each
/// costs an ML-KEM operation, some tens of microseconds).
const KEM_MIN_GAP: Duration = Duration::from_millis(10);
/// The timers (punching, pings, resending room messages, "who went silent") are looked at
/// this often. The loop turns once per packet received, and a full room sends 10,000 to 20,000 a
/// second: going through every peer's timers for each of them was most of what this thread
/// did between packets. The shortest of the timers is 20 ms.
const TIMERS_EVERY: Duration = Duration::from_millis(1);
/// With nothing to read, the loop waits this long for a datagram (it wakes at once when one
/// comes) before it looks at the timers and the app's requests again.
const IDLE_WAIT: Duration = Duration::from_millis(5);
/// How long the keys of a removed peer are kept (see `Receiver::retired`). A peer comes
/// back with the same key within moments (it is the same session of its app: a network
/// hiccup, a re-introduction); after a longer absence its app has rejoined with new keys.
/// Kept for good, they added ~110 bytes for everyone who ever left. (Short in tests, to
/// see the memory level off.)
const RETIRED_KEEP: Duration = if cfg!(test) {
    Duration::from_secs(5)
} else {
    Duration::from_secs(3600)
};

/// How direct a path to `addr` is: 0 = on our network (private IPv4, loopback), 1 = IPv6
/// (no NAT on the way), 2 = a public IPv4 address (through the NATs; between two PCs in one
/// home it even goes out to the router and back, "hairpin").
fn path_rank(addr: SocketAddr) -> u8 {
    match addr.ip() {
        // (tests have this PC alone: its 127.100.x.x stands for an address out on the
        // internet, so that one way there can be more direct than another)
        IpAddr::V4(v4) if cfg!(test) && v4.octets()[..2] == [127, 100] => 2,
        IpAddr::V4(v4) if v4.is_private() || v4.is_loopback() || v4.is_link_local() => 0,
        IpAddr::V6(_) => 1,
        IpAddr::V4(_) => 2,
    }
}

/// Offset between the peer's clock and ours, from the fastest ping round trips (NTP-style).
#[derive(Default)]
struct ClockEstimate {
    /// the fastest round trip of this stretch of `CLOCK_WINDOW` answers, and of the one
    /// before, and the answers in this stretch
    now_min: Option<u64>,
    before_min: Option<u64>,
    seen: u32,
}

/// Answers to a stretch of the fastest round trips (8 s of pings): a slower path is taken
/// as the measure within 8-16 s of its start.
const CLOCK_WINDOW: u32 = 16;

impl ClockEstimate {
    /// Counts the round trip of an answer: whether its clock sample is worth taking, as
    /// one near the fastest of late (a slow one was queued somewhere, and its midpoint is
    /// off). It was the fastest ever, let slowly age (20 µs an answer): after a move to a
    /// slower path (5 → 25 ms) no sample was taken for 8 minutes, while the two clocks
    /// drifted apart (tens of ppm: ms a minute).
    fn take(&mut self, rtt_us: u64) -> bool {
        let now = self.now_min.map_or(rtt_us, |m| m.min(rtt_us));
        self.now_min = Some(now);
        let best = self.before_min.map_or(now, |b| b.min(now));
        self.seen += 1;
        if self.seen >= CLOCK_WINDOW {
            self.before_min = self.now_min.take();
            self.seen = 0;
        }
        rtt_us <= best + 1_000
    }
}

/// Where the ML-KEM exchange with one peer stands (see `crypto`). Two peers of the
/// versions from 0.11 on seal nothing for each other until it is done: the one with the
/// higher id offers its ML-KEM key over the path punching found, the other answers with
/// a ciphertext, and both make their keys from that and X25519 together.
///
/// A peer on an older version knows nothing of it and seals with the X25519 keys from the
/// start (`Peer::classic`). Its first packet that opens with those says so, and we take
/// them too. We never seal with them before that, and a peer from 0.11 on never does at
/// all, so nobody on the path can make two such peers fall back to X25519 alone: it would
/// take a packet sealed with keys only the two of them can make.
///
/// Nothing about the exchange is kept anywhere else, so one side can lose it (it forgot
/// the peer and met it again) while the other goes on. The rules below bring the two
/// back to the same keys: an offer for the key already answered gets the same answer
/// again, and a peer that is silent may bring new keys.
#[derive(Default)]
struct Pq {
    /// a packet from the peer has opened with `Peer::keys`: they are the same on both
    /// sides. Until then (and while the peer is silent) an offer or an answer may still
    /// replace them: one that someone on the path made up gives keys that open nothing,
    /// and the real one must be able to follow it.
    confirmed: bool,
    /// lower id: the offered key we encapsulated to (its hash), and our answer to it
    answered: Option<([u8; 32], Box<[u8; KEM_CT_LEN]>)>,
    /// higher id: the answer our keys were made from (its hash)
    opened: Option<[u8; 32]>,
    /// higher id: when we first offered, and last
    offering_since: Option<Instant>,
    last_offer: Option<Instant>,
    /// when an offer or an answer from the peer was last looked at (`KEM_MIN_GAP`)
    last_kem: Option<Instant>,
    /// higher id: the log has been told that no answer comes
    stall_said: bool,
}

struct Peer {
    tx: rtrb::Producer<Frame>,
    /// the addresses the room named for it
    offered: Vec<SocketAddr>,
    /// those of them we punch: all, but for the ones the system would reach through a
    /// network adapter turned off (see `crate::adapters`)
    candidates: Vec<SocketAddr>,
    token: Option<u32>,
    /// the address that got through (punching); `None` until connected
    route: Option<SocketAddr>,
    /// when the route last brought a sealed packet (or was taken, or got its keys): what
    /// tells the one who leads that its way went quiet (see `ROAM_AFTER`)
    route_heard: Option<Instant>,
    punch_started: Option<Instant>,
    last_punch: Instant,
    tracker: StreamTracker,
    /// this peer's figures, owned by this thread; copied out to the shared map whenever
    /// its lock is free (the app reads there). The receive thread never waits on that lock:
    /// a reader preempted while holding it would hold up every packet.
    stats: PeerNetStats,
    failed: bool,
    /// the keys we seal and open with; `None` until the ML-KEM exchange is done, or the
    /// peer has shown itself to be on an older version (see `Pq`)
    keys: Option<Arc<PeerCrypto>>,
    /// the keys from X25519 alone, as a peer on a version before 0.11 uses them
    classic: Option<Arc<PeerCrypto>>,
    pq: Pq,
    key: Option<crate::crypto::PeerKey>,
    replay: ReplayWindow,
    control: ControlChannel,
    clock: ClockEstimate,
    /// last authenticated packet from this peer
    last_heard: Option<Instant>,
    lost_reported: bool,
    /// last punch sent while trying to find the peer again
    last_repunch: Instant,
    /// we send this peer each packet twice (it reported loss)
    redundant: bool,
    /// audio sequence numbers seen lately (drops the second copy of a packet)
    seen: SeqWindow,
    /// when the first route was found: better addresses are tried for `UPGRADE_FOR` after
    connected_at: Option<Instant>,
    last_upgrade: Instant,
}

/// Which of the last 64 sequence numbers arrived.
#[derive(Default)]
struct SeqWindow {
    newest: Option<u32>,
    bits: u64,
    /// packets of a numbering far behind, until there are enough of it for a new stream
    /// (see `stats::RESTART_RUN`)
    restart: crate::stats::RestartRun,
}

impl SeqWindow {
    /// Marks `seq` as seen; false if it already was (a duplicate).
    fn first_time(&mut self, seq: u32) -> bool {
        let Some(newest) = self.newest else {
            self.newest = Some(seq);
            self.bits = 1;
            return true;
        };
        let d = seq.wrapping_sub(newest) as i32;
        if d >= -crate::stats::RESTART_BEHIND {
            self.restart.clear();
        }
        if d > 0 {
            self.bits = if d >= 64 { 0 } else { self.bits << d };
            self.bits |= 1;
            self.newest = Some(seq);
            true
        } else if d > -64 {
            let bit = 1u64 << (-d);
            let fresh = self.bits & bit == 0;
            self.bits |= bit;
            fresh
        } else if d < -crate::stats::RESTART_FAR {
            // the sender restarted its stream: start over
            self.newest = Some(seq);
            self.bits = 1;
            true
        } else if d < -crate::stats::RESTART_BEHIND {
            // far behind: a new stream once enough of it has come (its packets counted so
            // far are marked seen), one late packet passes on as it is
            if self.restart.seen(seq) {
                return false;
            }
            if self.restart.note(seq) {
                self.newest = Some(seq);
                self.bits = self
                    .restart
                    .seqs()
                    .iter()
                    .map(|&s| seq.wrapping_sub(s))
                    .filter(|&back| back < 64)
                    .fold(0, |b, back| b | 1 << back);
            }
            true
        } else {
            true // too old to tell; let the jitter buffer decide
        }
    }
}

impl Peer {
    fn new(tx: rtrb::Producer<Frame>, sample_rate: u32) -> Self {
        Self {
            tx,
            offered: Vec::new(),
            candidates: Vec::new(),
            token: None,
            route: None,
            route_heard: None,
            punch_started: None,
            last_punch: Instant::now(),
            tracker: StreamTracker::new(sample_rate),
            stats: PeerNetStats::default(),
            failed: false,
            keys: None,
            classic: None,
            pq: Pq::default(),
            key: None,
            replay: ReplayWindow::default(),
            control: ControlChannel::default(),
            clock: ClockEstimate::default(),
            last_heard: None,
            lost_reported: false,
            last_repunch: Instant::now(),
            redundant: false,
            seen: SeqWindow::default(),
            connected_at: None,
            last_upgrade: Instant::now(),
        }
    }
}

pub(crate) struct Receiver {
    socket: Arc<Sock>,
    cfg: NetConfig,
    my_token: u32,
    identity: Arc<Identity>,
    routes: Routes,
    /// route lists replaced lately, let go of here a second later: the audio thread may
    /// still be reading one, and must never be the one that frees it (a free there can
    /// wait on the allocator's lock; a list also holds a departed peer's cipher state)
    old_routes: std::collections::VecDeque<(Instant, Arc<Vec<Route>>)>,
    stats: Arc<Mutex<HashMap<PeerId, PeerNetStats>>>,
    ctl_rx: mpsc::Receiver<Ctl>,
    events: mpsc::Sender<NetEvent>,
    stop: Arc<AtomicBool>,
    peers: HashMap<PeerId, Peer>,
    last_ping: Instant,
    ping_nonce: u32,
    /// set by `Ctl::Goodbye`: we said bye, leave the loop
    done: bool,
    /// when the timers were last looked at (see `TIMERS_EVERY`)
    timers_at: Option<Instant>,
    /// our network as last seen (local IPv4 toward the internet)
    last_lan: Option<IpAddr>,
    /// our address on the network of the adapter we go out through in place of the
    /// system's own, that one being turned off (see `lan_around`), as last seen
    lan_instead: Option<IpAddr>,
    /// our addresses as the room was told last (as gathered, at the start)
    told: Vec<SocketAddr>,
    /// where the router's mapping of our port is to lead: our address on its network
    /// (the mapping's thread reads it, see `timers::want_router_port`)
    router_lan: Arc<crate::upnp::Lan>,
    /// our address as the router maps our port there now, one of those the room is told
    router: Option<SocketAddr>,
    net_check: Instant,
    /// a STUN server to ask for our new public address (resolved once at the start)
    stun_server: Option<SocketAddr>,
    /// a STUN question in flight: transaction id, when asked
    stun_pending: Option<([u8; 12], Instant)>,
    /// another STUN server, elsewhere: asked whether we are online when that one does not
    /// answer (see `timers::ask_whether_online`)
    stun_spare: Option<SocketAddr>,
    /// while a peer is silent: is it them or us? A STUN server is asked every
    /// `PROBE_EVERY`; `internet_at` is when anything last answered (it, or a peer)
    probe: Option<[u8; 12]>,
    /// the server the last such question went to
    probe_to: Option<SocketAddr>,
    last_probe: Instant,
    internet_at: Instant,
    /// our public address as last learned (a STUN answer that differs: see `moved`)
    public: Option<SocketAddr>,
    /// our router gave us another public address while peers went silent (it restarted, or
    /// a carrier NAT moved us): the silence is ours, though our internet works. Peers whose
    /// router lets in only what answers what they sent cannot reach us at the new one, nor
    /// we them: we report them lost as if offline, so the app comes back in through the room
    /// (see `NetEvent::PeerLost`). Cleared when one of them is heard again.
    moved: bool,
    /// after our network changed: punch every peer until then
    repunch_all_until: Option<Instant>,
    /// our audio packets the system would not take (counted by the senders), and how many
    /// of them the log has been told of (see `timers::check_network`)
    send_failed: Arc<AtomicU64>,
    send_failed_told: u64,
    /// the network adapters turned off in the settings: nothing is sent toward, or taken
    /// from, an address the system reaches through one (see `crate::adapters`)
    paths: crate::adapters::Paths,
    /// keys of removed peers. If one comes back with the same key, its keys (and their
    /// send counter) are taken up again, and its replay window with them: the packets it
    /// sent before are not taken a second time. (Keys derived anew do not reuse a nonce
    /// either: their counter starts where no earlier one has been, see
    /// `Identity::session_using`.)
    /// (and when it was removed: kept for `RETIRED_KEEP`; and where the ML-KEM exchange
    /// stood, so that the peer's offer for the same key gets the same answer again)
    retired: HashMap<PeerId, Retired>,
}

type Retired = (
    crate::crypto::PeerKey,
    Arc<PeerCrypto>,
    ReplayWindow,
    Instant,
    Pq,
);

/// Keeps a removed peer's keys (see `Receiver::retired`), and forgets the ones kept long enough.
fn retire(
    retired: &mut HashMap<PeerId, Retired>,
    id: PeerId,
    key: crate::crypto::PeerKey,
    keys: Arc<PeerCrypto>,
    replay: ReplayWindow,
    pq: Pq,
) {
    let now = Instant::now();
    retired.retain(|_, e| now - e.3 < RETIRED_KEEP);
    retired.insert(id, (key, keys, replay, now, pq));
}

impl Receiver {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        socket: Arc<Sock>,
        cfg: NetConfig,
        my_token: u32,
        identity: Arc<Identity>,
        routes: Routes,
        stats: Arc<Mutex<HashMap<PeerId, PeerNetStats>>>,
        ctl_rx: mpsc::Receiver<Ctl>,
        events: mpsc::Sender<NetEvent>,
        stop: Arc<AtomicBool>,
        [stun_server, stun_spare]: [Option<SocketAddr>; 2],
        public: Option<SocketAddr>,
        send_failed: Arc<AtomicU64>,
        mut paths: crate::adapters::Paths,
        told: Vec<SocketAddr>,
        router_lan: Arc<crate::upnp::Lan>,
    ) -> Self {
        let last_lan = crate::lan_ip_now();
        // (as `lan_around` has it, and as the room was told when the addresses were
        // gathered)
        let lan_instead = match last_lan {
            Some(ip) if paths.tells(ip) => None,
            _ => (paths.instead(crate::adapters::out_v4())).filter(|ip| ip.is_ipv4()),
        };
        Self {
            socket,
            cfg,
            my_token,
            identity,
            routes,
            stats,
            ctl_rx,
            events,
            stop,
            peers: HashMap::new(),
            retired: HashMap::new(),
            old_routes: std::collections::VecDeque::new(),
            last_ping: Instant::now(),
            ping_nonce: 0,
            done: false,
            timers_at: None,
            last_lan,
            lan_instead,
            told,
            router_lan,
            router: None,
            net_check: Instant::now(),
            // the server that told us our address (the same one answers the same way while
            // nothing changed), else one of the usual ones
            stun_server: stun_server.or_else(|| {
                crate::stun::DEFAULT_SERVERS
                    .iter()
                    .find_map(|s| crate::stun::resolve(s))
            }),
            stun_spare,
            public,
            moved: false,
            stun_pending: None,
            probe: None,
            probe_to: None,
            last_probe: Instant::now(),
            internet_at: Instant::now(),
            repunch_all_until: None,
            send_failed,
            send_failed_told: 0,
            paths,
        }
    }

    pub fn run(mut self) {
        let mut buf = [0u8; 2048];
        let mut plain = [0u8; MAX_SEALED];
        let mut frame = Frame::EMPTY;
        // the last read found nothing: wait for a datagram before reading again (the socket
        // does not wait: see `Sock::set_nonblocking`)
        let mut idle = false;
        while !self.done && !self.stop.load(Ordering::Relaxed) {
            self.handle_ctl();
            if self.done {
                break;
            }
            let now = Instant::now();
            if self.timers_at.is_none_or(|t| now - t >= TIMERS_EVERY) {
                self.timers_at = Some(now);
                self.timers(now);
                self.let_go_of_old_routes(now);
            }
            if idle && !self.socket.wait_readable(IDLE_WAIT) {
                continue;
            }
            match self.socket.recv_from(&mut buf) {
                Ok((n, from)) => {
                    idle = false;
                    self.on_datagram(&buf[..n], from, &mut plain, &mut frame);
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    idle = true
                }
                // Windows reports ICMP "port unreachable" from an earlier send as ConnectionReset
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
                Err(e) => {
                    tracing::warn!("udp recv: {e}");
                    // (an error that stays must not make this loop spin)
                    idle = true;
                }
            }
        }
    }

    /// Seals an inner packet (ping, pong, control, bye) for a peer and sends it to `addr`.
    fn send_to_peer(&self, addr: SocketAddr, dest: PeerId, plain: &[u8]) {
        let Some(keys) = self.peers.get(&dest).and_then(|p| p.keys.as_ref()) else {
            return;
        };
        send_sealed(&self.socket, &self.cfg, keys, addr, plain);
    }

    fn set_route(&mut self, id: PeerId, addr: SocketAddr) {
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        if p.route == Some(addr) {
            return;
        }
        if p.route.is_none() {
            p.connected_at = Some(Instant::now());
            // silence counts from here: a peer we got through to and then never heard from
            // (the path broke at once) would otherwise never be reported silent
            p.last_heard.get_or_insert(Instant::now());
        }
        // another path: its round trips are its own (the clock is measured on it afresh)
        if p.route.is_some() {
            p.clock = ClockEstimate::default();
        }
        p.route = Some(addr);
        p.route_heard = Some(Instant::now());
        // a path, and no keys yet (the ML-KEM exchange goes over it now): the app hears of
        // the peer once there are (`keys_made`), as nothing can be said to it before
        if p.keys.is_none() {
            return;
        }
        tracing::info!(id, addr = %crate::logaddr::Shown(addr), "peer connected");
        let _ = self.events.send(NetEvent::Connected { id, addr });
        self.publish_routes();
    }

    fn publish_routes(&mut self) {
        // never send to a peer we have no keys for
        let routes: Vec<_> = self
            .peers
            .iter()
            .filter_map(|(&id, p)| Some((id, p.route?, p.keys.clone()?, p.redundant)))
            .collect();
        let old = self.routes.swap(Arc::new(routes));
        self.old_routes.push_back((Instant::now(), old));
        self.let_go_of_old_routes(Instant::now());
    }

    /// The replaced route lists the audio thread is surely done with (it reads one for the
    /// length of one send, µs), freed here.
    fn let_go_of_old_routes(&mut self, now: Instant) {
        while self
            .old_routes
            .front()
            .is_some_and(|(t, _)| now - *t >= OLD_ROUTES_KEEP)
        {
            self.old_routes.pop_front();
        }
    }
}

/// Seals `plain` and sends it to `addr`.
fn send_sealed(socket: &Sock, cfg: &NetConfig, keys: &PeerCrypto, addr: SocketAddr, plain: &[u8]) {
    let mut out = [0u8; MAX_WIRE];
    let n = keys.seal(cfg.my_id, plain, &mut out);
    let _ = socket.send_to(&out[..n], addr);
}

#[cfg(test)]
mod cost;
#[cfg(test)]
mod router_tests;

#[cfg(test)]
mod path_tests {
    use super::path_rank;

    #[test]
    fn the_most_direct_path_ranks_first() {
        let r = |s: &str| path_rank(s.parse().unwrap());
        assert_eq!(r("192.168.0.7:4000"), 0, "same home network");
        assert_eq!(r("192.168.0.14:4000"), 0);
        assert_eq!(r("10.0.0.2:4000"), 0);
        assert_eq!(r("127.0.0.1:4000"), 0);
        assert_eq!(r("127.100.0.1:4000"), 2, "in tests: as if on the internet");
        assert_eq!(r("[2001:db8::1]:4000"), 1, "IPv6: no NAT");
        assert_eq!(
            r("203.0.113.5:4000"),
            2,
            "public IPv4: through the NATs (hairpin at home)"
        );
        assert!(
            r("192.168.0.14:4000") < r("[2001:db8::1]:4000")
                && r("[2001:db8::1]:4000") < r("203.0.113.5:4000")
        );
    }
}

#[cfg(test)]
mod seq_tests {
    use super::SeqWindow;

    #[test]
    fn second_copies_are_recognised() {
        let mut w = SeqWindow::default();
        for s in 100..110 {
            assert!(w.first_time(s));
        }
        assert!(!w.first_time(108), "copy of a recent packet");
        assert!(w.first_time(110));
        // a lost packet filled by its late copy counts once
        assert!(w.first_time(112));
        assert!(w.first_time(111), "the gap is filled");
        assert!(!w.first_time(111));
        // a restarted stream
        assert!(w.first_time(3));
        assert!(w.first_time(4));
    }

    /// One packet far behind does not move the window back: the copies of what follows
    /// are still known. An old sender's new stream (from 0) is followed after three, its
    /// copies known then too.
    #[test]
    fn one_late_packet_does_not_start_over() {
        let mut w = SeqWindow::default();
        for s in 5_000..5_010 {
            assert!(w.first_time(s));
        }
        assert!(
            w.first_time(3_000),
            "passed on: the jitter buffer leaves it"
        );
        assert!(!w.first_time(5_009), "a copy, still known");
        assert!(w.first_time(5_010));
        for s in 0..3 {
            assert!(w.first_time(s));
            assert!(!w.first_time(s), "a copy of {s}");
        }
        assert!(w.first_time(3));
        assert!(!w.first_time(1), "a copy of the new stream");
    }
}

#[cfg(test)]
mod clock_tests {
    use super::{ClockEstimate, CLOCK_WINDOW};

    /// The round trip moves from 5 ms to 25 ms and stays: clock samples are taken again
    /// within two stretches, not minutes later; a single slow one among fast ones is not.
    #[test]
    fn a_slower_path_is_measured_again_soon() {
        let mut c = ClockEstimate::default();
        for _ in 0..100 {
            assert!(c.take(5_000));
        }
        assert!(!c.take(9_000), "one slow answer among fast ones");
        let mut first = None;
        for i in 0..200u32 {
            if c.take(25_000) && first.is_none() {
                first = Some(i);
            }
        }
        let first = first.expect("taken again");
        assert!(first <= 2 * CLOCK_WINDOW, "after {first} answers");
    }
}
