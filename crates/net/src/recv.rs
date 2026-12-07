use crate::control::ControlChannel;
use crate::crypto::{Identity, PeerCrypto, ReplayWindow};
use crate::sock::Sock;
use crate::stats::{PeerNetStats, StreamTracker};
use crate::{now_us, Ctl, NetConfig, NetEvent, Routes};
use gachi_engine::Frame;
use gachi_proto::audio::{self, Packet, KEM_CT_LEN, MAX_INNER, MAX_KEM, MAX_SEALED, MAX_WIRE};
use gachi_proto::PeerId;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

/// One peer the audio thread sends to: as in [`crate::Routes`].
type Route = (PeerId, SocketAddr, Arc<PeerCrypto>, bool);

/// How long a replaced route list is kept before it is freed (see `old_routes`).
const OLD_ROUTES_KEEP: Duration = Duration::from_secs(1);

const PUNCH_EVERY: Duration = Duration::from_millis(20);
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
        IpAddr::V4(v4) if v4.is_private() || v4.is_loopback() || v4.is_link_local() => 0,
        IpAddr::V6(_) => 1,
        IpAddr::V4(_) => 2,
    }
}

/// Offset between the peer's clock and ours, from the fastest ping round trips (NTP-style).
#[derive(Default)]
struct ClockEstimate {
    best_rtt_us: Option<u64>,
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
    candidates: Vec<SocketAddr>,
    token: Option<u32>,
    /// the address that got through (punching); `None` until connected
    route: Option<SocketAddr>,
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
        } else if d < -1000 {
            // the sender restarted its stream: start over
            self.newest = Some(seq);
            self.bits = 1;
            true
        } else {
            true // too old to tell; let the jitter buffer decide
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
    net_check: Instant,
    /// a STUN server to ask for our new public address (resolved once at the start)
    stun_server: Option<SocketAddr>,
    /// a STUN question in flight: transaction id, when asked
    stun_pending: Option<([u8; 12], Instant)>,
    /// while a peer is silent: is it them or us? A STUN server is asked every
    /// `PROBE_EVERY`; `internet_at` is when anything last answered (it, or a peer)
    probe: Option<[u8; 12]>,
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
        stun_server: Option<SocketAddr>,
        public: Option<SocketAddr>,
    ) -> Self {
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
            last_lan: lan_now(),
            net_check: Instant::now(),
            // the server that told us our address (the same one answers the same way while
            // nothing changed), else one of the usual ones
            stun_server: stun_server.or_else(|| {
                crate::stun::DEFAULT_SERVERS
                    .iter()
                    .find_map(|s| crate::stun::resolve(s))
            }),
            public,
            moved: false,
            stun_pending: None,
            probe: None,
            last_probe: Instant::now(),
            internet_at: Instant::now(),
            repunch_all_until: None,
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

    fn handle_ctl(&mut self) {
        while let Ok(ctl) = self.ctl_rx.try_recv() {
            match ctl {
                Ctl::AddPeer { id, tx } => {
                    self.peers.insert(
                        id,
                        Peer {
                            tx,
                            candidates: Vec::new(),
                            token: None,
                            route: None,
                            punch_started: None,
                            last_punch: Instant::now(),
                            tracker: StreamTracker::new(self.cfg.sample_rate),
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
                        },
                    );
                    self.stats
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(id, PeerNetStats::default());
                }
                Ctl::SetRate { id, sample_rate } => {
                    if let Some(p) = self.peers.get_mut(&id) {
                        p.tracker.set_sample_rate(sample_rate);
                    }
                }
                Ctl::SetOutput { id, tx } => {
                    if let Some(p) = self.peers.get_mut(&id) {
                        p.tx = tx;
                    }
                }
                Ctl::Candidates {
                    id,
                    addrs,
                    token,
                    key,
                } => {
                    let mut rekeyed = false;
                    if let Some(p) = self.peers.get_mut(&id) {
                        if p.key != Some(key) {
                            rekeyed = p.route.is_some();
                            let pq = std::mem::take(&mut p.pq);
                            if let Some(old) = p.key.zip(p.keys.take()) {
                                // a new key for a known peer: keep the old one's counter too
                                retire(
                                    &mut self.retired,
                                    id,
                                    old.0,
                                    old.1,
                                    std::mem::take(&mut p.replay),
                                    pq,
                                );
                            }
                            p.replay = ReplayWindow::default();
                            // (also what says whether the peer's X25519 key is one)
                            let Some(classic) =
                                self.identity.session_with(self.cfg.my_id, id, &key)
                            else {
                                tracing::warn!(
                                    id,
                                    "peer sent an invalid public key; not connecting"
                                );
                                continue;
                            };
                            let classic = Arc::new(classic);
                            match self.retired.remove(&id) {
                                // the same peer, same key, back again: same keys, counter goes on
                                // (kept no longer than `RETIRED_KEEP`: the list is only
                                // gone through when someone else leaves)
                                Some((k, keys, replay, at, pq))
                                    if k == key && at.elapsed() < RETIRED_KEEP =>
                                {
                                    p.keys = Some(keys);
                                    p.replay = replay;
                                    p.pq = pq;
                                }
                                other => {
                                    if let Some(o) = other {
                                        self.retired.insert(id, o);
                                    }
                                    // (only in tests: we do as a version before 0.11, which
                                    // seals with these from the start)
                                    if self.identity.kem_key().is_none() {
                                        tracing::info!(
                                            id,
                                            cipher = classic.cipher().label(),
                                            "audio encryption"
                                        );
                                        p.keys = Some(classic.clone());
                                    }
                                }
                            }
                            p.classic = Some(classic);
                            p.stats.hybrid = p.keys.as_ref().is_some_and(|k| k.hybrid());
                            p.key = Some(key);
                        }
                        let changed = p.candidates != addrs;
                        p.candidates = addrs;
                        p.token = Some(token);
                        p.failed = false;
                        if p.route.is_none() {
                            p.punch_started = Some(Instant::now());
                        } else if changed {
                            // the peer's network changed: reach it at its new addresses
                            // (a moment after the PC started there is no such instant)
                            let now = Instant::now();
                            p.last_heard = Some(now.checked_sub(REPUNCH_AFTER).unwrap_or(now));
                        }
                    }
                    // (the audio thread no longer seals for it with the keys before)
                    if rekeyed {
                        self.publish_routes();
                    }
                }
                Ctl::SendControl { id, data } => {
                    if let Some(p) = self.peers.get_mut(&id) {
                        if !p.control.queue(data) {
                            tracing::warn!(
                                id,
                                "too many unacknowledged room messages; dropping one"
                            );
                        }
                    }
                }
                Ctl::SetRedundancy { id, on } => {
                    if let Some(p) = self.peers.get_mut(&id) {
                        if p.redundant != on {
                            p.redundant = on;
                            tracing::info!(
                                id,
                                on,
                                "sending this peer every packet twice (lossy link)"
                            );
                            self.publish_routes();
                        }
                    }
                }
                Ctl::RemovePeer(id) => {
                    if let Some(p) = self.peers.remove(&id) {
                        if let (Some(key), Some(keys)) = (p.key, p.keys) {
                            retire(&mut self.retired, id, key, keys, p.replay, p.pq);
                        }
                    }
                    self.stats
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&id);
                    self.publish_routes();
                }
                Ctl::Goodbye => {
                    // tell everyone we are leaving on purpose (twice, in case one is lost)
                    let mut out = [0u8; 8];
                    let n = audio::encode_bye(&mut out, self.cfg.my_id);
                    for _ in 0..2 {
                        for (&id, p) in &self.peers {
                            if let Some(route) = p.route {
                                self.send_to_peer(route, id, &out[..n]);
                            }
                        }
                    }
                    self.done = true;
                    return;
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

    fn timers(&mut self, now: Instant) {
        let me = self.cfg.my_id;
        let mut out = [0u8; 32];

        // someone is silent: them, or us? Ask a STUN server meanwhile
        let silent = self
            .peers
            .values()
            .any(|p| p.route.is_some() && p.last_heard.is_some_and(|h| now - h > PROBE_AFTER));
        if let (true, Some(server)) = (
            silent && now - self.last_probe >= PROBE_EVERY,
            self.stun_server,
        ) {
            let txid: [u8; 12] = rand::random();
            let _ = self.socket.send_to(&crate::stun::request(&txid), server);
            self.probe = Some(txid);
            self.last_probe = now;
        }
        // (no server to ask: we cannot tell, and say "online" as before)
        let online = self.stun_server.is_none() || now - self.internet_at < OFFLINE_AFTER;

        for (&id, p) in self.peers.iter_mut() {
            // room messages: (re)send what is due. Not to a peer gone silent: they wait
            // (none is given up on, see `ControlChannel::send_due`) and go once it is heard
            // again, in order
            let heard = p.last_heard.is_some_and(|h| now - h < REPUNCH_AFTER);
            if let (Some(route), Some(keys), false, true) =
                (p.route, p.keys.as_ref(), p.control.idle(), heard)
            {
                let mut buf = [0u8; MAX_INNER];
                p.control.send_due(now, |seq, data| {
                    let n = audio::encode_control(&mut buf, me, seq, data);
                    send_sealed(&self.socket, &self.cfg, keys, route, &buf[..n]);
                });
            }

            // silent for too long: gone without saying bye (crash, network loss)
            if let (Some(heard), false) = (p.last_heard, p.lost_reported) {
                if now - heard > self.cfg.peer_timeout {
                    p.lost_reported = true;
                    // (our address moved: as good as offline for this peer)
                    let online = online && !self.moved;
                    tracing::warn!(id, online, moved = self.moved, "peer went silent");
                    let _ = self.events.send(NetEvent::PeerLost { id, online });
                }
            }

            // the ML-KEM offer, ours to make to a lower id (see `Pq`): until its first
            // packet opens with the keys made from the answer, and again while it is silent
            // (it may have forgotten them). Not to a peer on an older version.
            if let (Some(route), Some(key), true) = (p.route, self.identity.kem_key(), me > id) {
                let x25519_only = p.keys.as_ref().is_some_and(|k| !k.hybrid());
                let silent = p.last_heard.is_some_and(|h| now - h > REPUNCH_AFTER);
                if !x25519_only && (!p.pq.confirmed || silent) {
                    let since = *p.pq.offering_since.get_or_insert(now);
                    let every = if !p.pq.confirmed && now - since < KEM_FAST_FOR {
                        KEM_EVERY
                    } else {
                        KEM_SLOW_EVERY
                    };
                    if p.pq.last_offer.is_none_or(|t| now - t >= every) {
                        // (for whoever reads the log: a path, and no answer to the offer.
                        // The offer is the one packet that large; a path that drops it?)
                        if p.keys.is_none() && every == KEM_SLOW_EVERY && !p.pq.stall_said {
                            p.pq.stall_said = true;
                            tracing::warn!(
                                id,
                                "no answer to the ML-KEM offer yet: no keys with this peer"
                            );
                        }
                        p.pq.last_offer = Some(now);
                        let mut offer = [0u8; MAX_KEM];
                        let n = audio::encode_kem(&mut offer, false, me, self.my_token, key);
                        let _ = self.socket.send_to(&offer[..n], route);
                    }
                }
            }

            // just connected over a roundabout path (hairpin through the router, NAT'd IPv4):
            // keep knocking on its more direct addresses for a moment
            if let (Some(route), Some(at)) = (p.route, p.connected_at) {
                if now - at < UPGRADE_FOR && now - p.last_upgrade >= UPGRADE_EVERY {
                    let better: Vec<SocketAddr> = p
                        .candidates
                        .iter()
                        .copied()
                        .filter(|a| path_rank(*a) < path_rank(route))
                        .collect();
                    if !better.is_empty() {
                        p.last_upgrade = now;
                        let n = audio::encode_punch(&mut out, false, me, self.my_token);
                        for addr in better {
                            let _ = self.socket.send_to(&out[..n], addr);
                        }
                    }
                }
            }

            // connected but silent (an address changed somewhere, ours or theirs): punch
            // its addresses again; a punch that gets through moves the route there
            if p.route.is_some() {
                let silent = p.last_heard.is_some_and(|h| now - h > REPUNCH_AFTER);
                let ours_changed = self.repunch_all_until.is_some_and(|t| now < t);
                if (silent || ours_changed) && now - p.last_repunch >= REPUNCH_EVERY {
                    p.last_repunch = now;
                    let n = audio::encode_punch(&mut out, false, me, self.my_token);
                    for addr in p.candidates.iter().chain(p.route.as_ref()) {
                        let _ = self.socket.send_to(&out[..n], *addr);
                    }
                }
                continue;
            }
            let Some(started) = p.punch_started else {
                continue;
            };
            if p.failed {
                continue;
            }
            if now - started > self.cfg.punch_timeout {
                // no relay: these two networks cannot reach each other directly
                p.punch_started = None;
                p.failed = true;
                tracing::warn!(id, "hole punching failed");
                let _ = self.events.send(NetEvent::PunchFailed { id });
                continue;
            }
            if now - p.last_punch >= PUNCH_EVERY {
                p.last_punch = now;
                let n = audio::encode_punch(&mut out, false, me, self.my_token);
                for addr in &p.candidates {
                    let _ = self.socket.send_to(&out[..n], *addr);
                }
            }
        }
        self.check_network(now);
        if now - self.last_ping >= PING_EVERY {
            self.last_ping = now;
            self.ping_nonce = self.ping_nonce.wrapping_add(1);
            let n = audio::encode_ping(&mut out, me, self.ping_nonce, now_us());
            for (&id, p) in &self.peers {
                if let Some(route) = p.route {
                    self.send_to_peer(route, id, &out[..n]);
                }
            }
        }
    }

    /// Our own network changed (another Wi-Fi, a cable plugged in, a new IP): ask STUN for
    /// our new public address, tell the room our new addresses, and punch everyone again.
    fn check_network(&mut self, now: Instant) {
        // a STUN question that got no answer: announce what we know without it
        if let Some((_, asked)) = self.stun_pending {
            if now - asked > STUN_WAIT {
                self.stun_pending = None;
                self.announce_addresses(None);
            }
        }
        if now - self.net_check < NET_CHECK_EVERY {
            return;
        }
        self.net_check = now;
        let lan = lan_now();
        if lan.is_none() || lan == self.last_lan {
            return;
        }
        tracing::info!(old = %crate::logaddr::opt_ip(self.last_lan), new = %crate::logaddr::opt_ip(lan), "our network changed");
        self.last_lan = lan;
        self.repunch_all_until = Some(now + REPUNCH_FOR);
        match self.stun_server {
            Some(server) => {
                let txid: [u8; 12] = rand::random();
                let _ = self.socket.send_to(&crate::stun::request(&txid), server);
                self.stun_pending = Some((txid, now));
            }
            None => self.announce_addresses(None),
        }
    }

    /// Our addresses now (LAN, public from STUN if known, global IPv6) → the room.
    fn announce_addresses(&mut self, public: Option<SocketAddr>) {
        let port = self.socket.port();
        let mut addrs: Vec<SocketAddr> = self
            .last_lan
            .map(|ip| SocketAddr::new(ip, port))
            .into_iter()
            .collect();
        addrs.extend(
            crate::sock::other_ipv4s(self.last_lan)
                .into_iter()
                .map(|ip| SocketAddr::new(ip.into(), port)),
        );
        addrs.extend(public);
        if self.socket.is_dual_stack() {
            addrs.extend(crate::sock::global_ipv6().map(|ip| SocketAddr::new(ip.into(), port)));
        }
        addrs.dedup();
        tracing::info!(addrs = %crate::logaddr::list(&addrs), "announcing our new addresses");
        let _ = self.events.send(NetEvent::Candidates(addrs));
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
        p.route = Some(addr);
        // a path, and no keys yet (the ML-KEM exchange goes over it now): the app hears of
        // the peer once there are (`keys_made`), as nothing can be said to it before
        if p.keys.is_none() {
            return;
        }
        tracing::info!(id, addr = %crate::logaddr::Shown(addr), "peer connected");
        let _ = self.events.send(NetEvent::Connected { id, addr });
        self.publish_routes();
    }

    /// The peer's keys were just made or replaced (`had`: there were keys before): the
    /// audio thread gets them, and the app hears of the peer if this is what it waited for.
    fn keys_made(&mut self, id: PeerId, had: bool) {
        let Some(p) = self.peers.get(&id) else {
            return;
        };
        if let (Some(keys), Some(addr)) = (p.keys.as_ref(), p.route) {
            tracing::info!(
                id,
                cipher = keys.cipher().label(),
                key_exchange = if keys.hybrid() {
                    "X25519 + ML-KEM-768"
                } else {
                    "X25519"
                },
                "audio encryption"
            );
            if !had {
                tracing::info!(id, addr = %crate::logaddr::Shown(addr), "peer connected");
                let _ = self.events.send(NetEvent::Connected { id, addr });
            }
        }
        self.publish_routes();
    }

    /// An ML-KEM offer or answer (see `Pq`).
    fn on_kem(&mut self, packet: Packet<'_>, via: SocketAddr) {
        let me = self.cfg.my_id;
        let now = Instant::now();
        let (sender, token, offer, body) = match packet {
            Packet::KemOffer { sender, token, key } => (sender, token, true, key),
            Packet::KemAnswer { sender, token, ct } => (sender, token, false, ct),
            _ => return,
        };
        // (a version before 0.11 drops both; so do we when a test has us be one)
        if self.identity.kem_key().is_none() {
            return;
        }
        let Some(p) = self.peers.get_mut(&sender) else {
            return;
        };
        // from the peer the room named, and its part to send: the higher id offers
        if p.token != Some(token) || (sender > me) != offer {
            return;
        }
        let Some(key) = p.key else { return };
        // settled on X25519 alone: the peer is on an older version
        if p.keys.as_ref().is_some_and(|k| !k.hybrid()) {
            return;
        }
        if p.pq.last_kem.is_some_and(|t| now - t < KEM_MIN_GAP) {
            return;
        }
        let digest: [u8; 32] = Sha256::digest(body).into();
        let known = if offer {
            p.pq.answered.as_ref().is_some_and(|(h, _)| *h == digest)
        } else {
            p.pq.opened == Some(digest)
        };
        let had = p.keys.is_some();
        let mut made = None;
        if !known {
            // new keys only while the ones we have are not known to be the peer's too
            let silent = p.last_heard.is_some_and(|h| now - h > REPUNCH_AFTER);
            if had && p.pq.confirmed && !silent {
                return;
            }
            p.pq.last_kem = Some(now);
            if offer {
                let Some((ct, keys)) = self.identity.hybrid_to(me, sender, &key, body) else {
                    tracing::warn!(sender, "peer offered an invalid ML-KEM key");
                    return;
                };
                p.pq.answered = Some((digest, ct));
                made = Some(keys);
            } else {
                let Some(keys) = self.identity.hybrid_from(me, sender, &key, body) else {
                    return;
                };
                p.pq.opened = Some(digest);
                made = Some(keys);
            }
        } else if !offer {
            return; // the answer our keys are from, once more
        }
        p.pq.last_kem = Some(now);
        // the answer: to a new offer, and again to the one already answered (our answer
        // was lost, or the peer forgot its keys)
        if let (true, Some((_, ct))) = (offer, p.pq.answered.as_ref()) {
            let mut out = [0u8; MAX_KEM];
            let n = audio::encode_kem(&mut out, true, me, self.my_token, &ct[..]);
            let _ = self.socket.send_to(&out[..n], via);
        }
        let Some(keys) = made else { return };
        p.keys = Some(Arc::new(keys));
        // (the replay window stays: the peer's counters go on upward whatever the keys,
        // see `Identity::session_using`. Started over, it would take again what it took
        // before if these turn out to be the keys from before: the real answer once more,
        // after one that someone made up)
        p.pq.confirmed = false;
        p.stats.hybrid = true;
        self.keys_made(sender, had);
        // something sealed at once, so that the peer sees its keys are ours too
        let mut ping = [0u8; 32];
        self.ping_nonce = self.ping_nonce.wrapping_add(1);
        let n = audio::encode_ping(&mut ping, me, self.ping_nonce, now_us());
        self.send_to_peer(via, sender, &ping[..n]);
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

    fn on_datagram(&mut self, data: &[u8], from: SocketAddr, plain: &mut [u8], frame: &mut Frame) {
        // the answer to "are we online?" (asked while a peer is silent)
        if let (Some(txid), Some(server)) = (self.probe, self.stun_server) {
            if let (true, Some(seen)) = (from == server, crate::stun::parse_response(data, &txid)) {
                self.probe = None;
                self.internet_at = Instant::now();
                if self.public.is_some_and(|p| p != seen) {
                    tracing::warn!(
                        "our public address changed while peers went silent: the router moved us"
                    );
                    self.moved = true;
                    self.public = Some(seen);
                    self.announce_addresses(Some(seen));
                }
                return;
            }
        }
        // the answer to our "what is our public address now?" question
        if let (Some((txid, _)), Some(server)) = (self.stun_pending, self.stun_server) {
            if from == server {
                if let Some(public) = crate::stun::parse_response(data, &txid) {
                    self.stun_pending = None;
                    self.public = Some(public);
                    self.announce_addresses(Some(public));
                }
                return;
            }
        }
        let Ok(packet) = audio::decode(data) else {
            return;
        };
        let via = from;
        match packet {
            Packet::Sealed {
                sender,
                counter,
                aad,
                body,
            } => {
                let Some(p) = self.peers.get_mut(&sender) else {
                    return;
                };
                let opened = p
                    .keys
                    .as_ref()
                    .and_then(|k| k.open(counter, aad, body, plain));
                // keys not settled with this peer yet, and the packet opens with X25519's
                // alone: it is on a version before 0.11 (see `Pq`), and those are the keys
                let had = p.keys.is_some();
                let older = opened.is_none() && !(had && p.pq.confirmed);
                let opened = opened.or_else(|| {
                    older
                        .then(|| p.classic.as_ref()?.open(counter, aad, body, plain))
                        .flatten()
                });
                let Some(n) = opened else {
                    tracing::trace!(sender, "dropping packet that failed authentication");
                    return;
                };
                if older {
                    p.keys = p.classic.clone();
                    p.stats.hybrid = false;
                }
                if !p.replay.accept(counter) {
                    return; // duplicate or replayed
                }
                p.pq.confirmed = true;
                let Ok(inner) = audio::decode(&plain[..n]) else {
                    return;
                };
                let allowed = matches!(
                    inner,
                    Packet::Audio { .. }
                        | Packet::Ping { .. }
                        | Packet::Pong { .. }
                        | Packet::Control { .. }
                        | Packet::ControlAck { .. }
                        | Packet::Bye { .. }
                );
                if packet_sender(&inner) != Some(sender) || !allowed {
                    return;
                }
                let now = Instant::now();
                p.last_heard = Some(now);
                self.internet_at = now;
                if p.lost_reported && !matches!(inner, Packet::Bye { .. }) {
                    p.lost_reported = false;
                    self.moved = false;
                    let _ = self.events.send(NetEvent::PeerBack { id: sender });
                }
                // roaming: a packet only this peer could have sealed, and new (the replay
                // window passed it), came from another address: the peer moved (new IP,
                // NAT rebinding). Follow it, as WireGuard does.
                let moved =
                    p.route.is_some_and(|r| r != via) && !matches!(inner, Packet::Bye { .. });
                if moved {
                    tracing::info!(sender, from = %crate::logaddr::opt(p.route), to = %crate::logaddr::Shown(via), "peer moved to a new address");
                    self.set_route(sender, via);
                }
                if older {
                    self.keys_made(sender, had);
                }
                self.on_packet(inner, via, frame);
            }
            // the ML-KEM exchange is in the clear too (see `Pq`)
            Packet::KemOffer { .. } | Packet::KemAnswer { .. } => self.on_kem(packet, via),
            // hole punching stays in the clear (it only carries the signaling token)
            Packet::Punch { .. } | Packet::PunchAck { .. } => self.on_packet(packet, via, frame),
            // anything else unsealed (audio, pings, room messages) is not accepted
            _ => {}
        }
    }

    fn on_packet(&mut self, packet: Packet<'_>, via: SocketAddr, frame: &mut Frame) {
        let me = self.cfg.my_id;
        let mut out = [0u8; 32];
        match packet {
            Packet::Audio {
                sender,
                header,
                payload,
            } => {
                let Some(p) = self.peers.get_mut(&sender) else {
                    return;
                };
                if p.route != Some(via) {
                    return; // only accept audio from the confirmed route
                }
                if !p.seen.first_time(header.seq) {
                    return; // the second copy of a packet we already have
                }
                frame.seq = header.seq;
                frame.frames = header.frames;
                frame.channels = header.channels;
                // (when it came: the jitter buffer times the sender's deliveries by it)
                frame.at_us = gachi_engine::now_us();
                audio::decode_samples(&header, payload, &mut frame.data);
                if p.tx.push(*frame).is_err() {
                    tracing::trace!(sender, "peer ring full, dropping packet");
                }
                p.tracker.on_packet(header.seq, header.frames, &mut p.stats);
                p.stats.bits = (header.format.bytes() * 8) as u8;
                p.stats.channels = header.channels;
                p.stats.packet_frames = header.frames;
                // out to the app every few packets, if nobody is reading just now
                if p.stats.received % 8 == 0 {
                    if let Ok(mut shared) = self.stats.try_lock() {
                        if let Some(s) = shared.get_mut(&sender) {
                            s.clone_from(&p.stats);
                        }
                    }
                }
            }
            Packet::Punch { sender, token } => {
                let Some(p) = self.peers.get(&sender) else {
                    return;
                };
                if p.token != Some(token) {
                    return;
                }
                let may_route = punch_may_route(p, via);
                let n = audio::encode_punch(&mut out, true, me, self.my_token);
                let _ = self.socket.send_to(&out[..n], via);
                // their packet reached us from `via`, so that address works for sending back
                if may_route {
                    self.set_route(sender, via);
                }
            }
            Packet::PunchAck { sender, token } => {
                if self
                    .peers
                    .get(&sender)
                    .is_some_and(|p| p.token == Some(token) && punch_may_route(p, via))
                {
                    self.set_route(sender, via);
                }
            }
            Packet::Ping {
                sender,
                nonce,
                sent_us,
            } => {
                if self
                    .peers
                    .get(&sender)
                    .is_some_and(|p| p.route == Some(via))
                {
                    let n = audio::encode_pong(&mut out, me, nonce, sent_us, now_us());
                    self.send_to_peer(via, sender, &out[..n]);
                }
            }
            Packet::Pong {
                sender,
                sent_us,
                their_us,
                ..
            } => {
                let Some(p) = self.peers.get_mut(&sender) else {
                    return;
                };
                if p.route != Some(via) {
                    return;
                }
                let now = now_us();
                let rtt_us = now.saturating_sub(sent_us);
                let rtt = rtt_us as f32 / 1000.0;
                // clock offset (their clock − ours), trusting only near-fastest round trips:
                // a slow one was queued somewhere, so its midpoint is off
                let best = p.clock.best_rtt_us.map_or(rtt_us, |b| b.min(rtt_us));
                let offset = (rtt_us <= best + 1_000)
                    .then(|| their_us as i64 - (sent_us + rtt_us / 2) as i64);
                // let the best slowly age, so a route change can raise it again
                p.clock.best_rtt_us = Some(best + 20);
                let s = &mut p.stats;
                s.rtt_ms = Some(match s.rtt_ms {
                    Some(prev) => prev * 0.8 + rtt * 0.2,
                    None => rtt,
                });
                if offset.is_some() {
                    s.clock_offset_us = offset;
                }
                if let Ok(mut shared) = self.stats.try_lock() {
                    if let Some(out) = shared.get_mut(&sender) {
                        out.clone_from(&p.stats);
                    }
                }
            }
            Packet::Control {
                sender,
                seq,
                payload,
            } => {
                // always acknowledge (our earlier ack may have been lost)
                let n = audio::encode_control_ack(&mut out, me, seq);
                self.send_to_peer(via, sender, &out[..n]);
                let Some(p) = self.peers.get_mut(&sender) else {
                    return;
                };
                for data in p.control.on_data(seq, payload) {
                    let _ = self.events.send(NetEvent::Control { id: sender, data });
                }
            }
            Packet::ControlAck { sender, seq } => {
                if let Some(p) = self.peers.get_mut(&sender) {
                    p.control.on_ack(seq);
                }
            }
            Packet::Bye { sender } => {
                if let Some(p) = self.peers.get_mut(&sender) {
                    if !p.lost_reported {
                        p.lost_reported = true; // report the departure once
                        tracing::info!(sender, "peer left");
                        let _ = self.events.send(NetEvent::PeerLeft { id: sender });
                    }
                }
            }
            Packet::Sealed { .. } | Packet::KemOffer { .. } | Packet::KemAnswer { .. } => {}
        }
    }
}

/// Seals `plain` and sends it to `addr`.
fn send_sealed(socket: &Sock, cfg: &NetConfig, keys: &PeerCrypto, addr: SocketAddr, plain: &[u8]) {
    let mut out = [0u8; MAX_WIRE];
    let n = keys.seal(cfg.my_id, plain, &mut out);
    let _ = socket.send_to(&out[..n], addr);
}

fn packet_sender(p: &Packet<'_>) -> Option<PeerId> {
    // every packet kind carries its sender
    Some(match *p {
        Packet::Audio { sender, .. }
        | Packet::Ping { sender, .. }
        | Packet::Pong { sender, .. }
        | Packet::Punch { sender, .. }
        | Packet::PunchAck { sender, .. }
        | Packet::Control { sender, .. }
        | Packet::ControlAck { sender, .. }
        | Packet::Bye { sender }
        | Packet::KemOffer { sender, .. }
        | Packet::KemAnswer { sender, .. }
        | Packet::Sealed { sender, .. } => sender,
    })
}

/// Our LAN IPv4 toward the internet right now (no packet is sent).
/// Whether a punch packet (unencrypted, carries only the token the room knows) may set
/// this peer's route to `via`. Only while we have no working route: once the peer talks to
/// us sealed, only sealed packets move it (roaming). Otherwise anyone who saw the token
/// (on the path, or the connection server) could send punches and pull our audio away.
///
/// Also, right after connecting: a more direct path (`path_rank`) to one of the addresses the
/// room gave for this peer. That is no hijack: only the peer's own announced addresses.
fn punch_may_route(p: &Peer, via: SocketAddr) -> bool {
    match p.route {
        None => true,
        Some(r) if r == via => true,
        Some(r) if upgrades(p, r, via) => true,
        Some(_) => p.last_heard.is_none_or(|t| t.elapsed() > REPUNCH_AFTER),
    }
}

/// `via` is one of the peer's announced addresses, more direct than the route `r`, and we
/// are still looking for better paths (shortly after connecting).
fn upgrades(p: &Peer, r: SocketAddr, via: SocketAddr) -> bool {
    p.connected_at
        .is_some_and(|t| t.elapsed() < UPGRADE_FOR + Duration::from_secs(1))
        && p.candidates.contains(&via)
        && path_rank(via) < path_rank(r)
}

fn lan_now() -> Option<IpAddr> {
    crate::local_ip_toward("1.1.1.1:53".parse().expect("valid")).filter(|ip| ip.is_ipv4())
}

#[cfg(test)]
mod path_tests {
    use super::path_rank;

    #[test]
    fn the_most_direct_path_ranks_first() {
        let r = |s: &str| path_rank(s.parse().unwrap());
        assert_eq!(r("192.168.0.7:4000"), 0, "same home network");
        assert_eq!(r("192.168.0.14:4000"), 0);
        assert_eq!(r("10.0.0.2:4000"), 0);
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
}
