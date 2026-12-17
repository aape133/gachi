//! UPnP IGD (or NAT-PMP when there is no UPnP): ask the home router to forward our UDP port, so peers can reach us directly even
//! behind NATs that defeat hole punching. Runs in the background; the session starts without
//! waiting for it and announces the extra address once the router says yes.
//!
//! The mapping is leased (renewed while the session lasts) and removed when it ends: by
//! the time the room is left, and by the room that made it (see [`RouterPort`]). A room
//! that moves to another network while it lasts has its port mapped there (see [`Lan`]).

use igd_next::{PortMappingProtocol, SearchOptions};
use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

const LEASE_SECS: u32 = 3600;
const RENEW_EVERY: Duration = Duration::from_secs(1500);
/// What this program's mappings are called on the router.
const NAME: &str = "gachi";
/// No more of a router's mappings than this are looked through (see [`sweep`]).
const SWEEP_MAX: u32 = 128;

/// How long the router is given to answer the search. Its search request says "answer within
/// 3 s" (MX: 3), and routers pick a moment in that span at random: waiting 1.5 s (as the
/// network check did) or 3 s (as a session did) missed a router that was there, now and
/// then: "the router cannot do it" on a router that can.
const SEARCH_WAIT: Duration = Duration::from_millis(3600);

/// The router found last (and when): asked first the next time, without searching.
static FOUND: Mutex<Option<(Instant, igd_next::Gateway)>> = Mutex::new(None);
const FOUND_FOR: Duration = Duration::from_secs(600);

/// One search: `to` = where the question goes (the UPnP group, or the router itself),
/// `from` = our address on the network the router is on (so that on a PC with several
/// adapters, a VPN or a virtual one, the question leaves through the right one).
fn search_once(
    from: Option<IpAddr>,
    to: SocketAddr,
    timeout: Duration,
) -> Option<igd_next::Gateway> {
    let bind = SocketAddr::new(from.unwrap_or(IpAddr::from([0, 0, 0, 0])), 0);
    let start = Instant::now();
    // the library gives up at the first answer it cannot read (another device on the
    // network that answers the search its own way): ask again while there is time
    while let Some(left) = timeout
        .checked_sub(start.elapsed())
        .filter(|d| *d > Duration::from_millis(200))
    {
        // (the rest as the library has it: among them, since 0.17, that a router's
        // answer must name its own address for what it offers)
        let mut options = SearchOptions::default();
        options.bind_addr = bind;
        options.broadcast_address = to;
        options.timeout = Some(left);
        options.single_search_timeout = Some(left);
        match igd_next::search_gateway(options) {
            Ok(gw) => return Some(gw),
            Err(e) => {
                tracing::debug!(to = %crate::logaddr::Shown(to), from = %crate::logaddr::opt_ip(from), "UPnP search: {e}");
                if !worth_asking_again(&e) {
                    break;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}

/// Whether a failed search may go better if asked again within the wait: a device that
/// answered in a way the library could not read, or no answer yet. Not an address this PC
/// cannot send from or to (an adapter without a router, a VPN's): that fails the same way
/// every time, and asking ten times a second only filled the log.
fn worth_asking_again(e: &igd_next::SearchError) -> bool {
    use std::io::ErrorKind::*;
    match e {
        igd_next::SearchError::IoError(io) => !matches!(
            io.kind(),
            AddrNotAvailable
                | AddrInUse
                | InvalidInput
                | PermissionDenied
                | Unsupported
                | NetworkUnreachable
                | HostUnreachable
        ),
        _ => true,
    }
}

/// Finds the router's UPnP service. Asks three ways at once and takes the first answer:
/// the router itself (most answer a direct question at once), the UPnP group from our LAN
/// address, and the group from whichever adapter Windows picks (as before). A router found
/// in the last minutes is asked directly first (it answers "what is your address?" in
/// milliseconds), so the check gives the same answer every time.
fn search(lan_ip: Option<IpAddr>) -> Option<igd_next::Gateway> {
    let remembered = FOUND
        .lock()
        .ok()
        .and_then(|f| f.clone())
        .filter(|(at, _)| at.elapsed() < FOUND_FOR);
    if let Some((_, gw)) = remembered {
        if gw.get_external_ip().is_ok() {
            return Some(gw);
        }
    }
    // (tests never ask the network for a router: the one a test put there, or none)
    if cfg!(test) {
        return None;
    }
    let group: SocketAddr = "239.255.255.250:1900".parse().expect("valid");
    let router = crate::natpmp::gateway().map(|ip| SocketAddr::new(ip.into(), 1900));
    let (tx, rx) = std::sync::mpsc::channel();
    let mut asked = 0;
    for (from, to) in [(lan_ip, router), (lan_ip, Some(group)), (None, Some(group))] {
        let Some(to) = to else { continue };
        // (the same question twice is no use)
        if from.is_none() && lan_ip.is_none() && to == group && asked > 0 {
            continue;
        }
        asked += 1;
        let tx = tx.clone();
        let _ = std::thread::Builder::new()
            .name("gachi-upnp-search".into())
            .spawn(move || {
                let _ = tx.send(search_once(from, to, SEARCH_WAIT));
            });
    }
    drop(tx);
    let found = rx.iter().take(asked).flatten().next();
    if let (Some(gw), Ok(mut f)) = (&found, FOUND.lock()) {
        *f = Some((Instant::now(), gw.clone()));
    }
    found
}

/// What is above the router that forwards a port for us, by the address it has on the
/// outside: the internet, or one more network whose addresses are translated again on
/// their way out. A port opened on our router is then open to that network, not to the
/// internet: "opens automatically" was said of it all the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Above {
    /// a public address: nothing more in between that we know of
    Internet,
    /// a private address: another router has ours behind it (the provider's modem, often)
    Router,
    /// an address of the range carriers share among their customers (100.64.0.0/10)
    Carrier,
}

impl Above {
    pub fn of(outside: IpAddr) -> Self {
        match outside {
            IpAddr::V4(ip) if ip.is_private() => Above::Router,
            IpAddr::V4(ip) if ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64 => {
                Above::Carrier
            }
            _ => Above::Internet,
        }
    }
}

/// What the router answered when asked whether it forwards ports (see [`ask`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Answer {
    /// it forwards a port for us, by UPnP or NAT-PMP
    pub opens: bool,
    /// the address it has on the outside, if it said (see [`Above`])
    pub outside: Option<IpAddr>,
}

/// One thing a router said.
enum Said {
    Opens,
    Outside(IpAddr),
}

/// Once a router said that it forwards ports, its outside address is waited for this
/// long (one more request: a router slow to answer it does not hold up the check).
const OUTSIDE_WAIT: Duration = Duration::from_secs(2);

/// Can the router forward a port for us, by UPnP or NAT-PMP, and what address does it
/// have on the outside? (Asks only: changes nothing.) Both are asked at once; a router
/// that answers ends the wait. Neither is asked when our address on the router's network
/// is one of an adapter named in `off`: a room asks that router for nothing (see
/// `Net::start`).
pub fn ask(off: &[String]) -> Answer {
    let lan = crate::lan_ip_now();
    if !may_ask(lan, &crate::adapters::addresses_now(off)) {
        return Answer::default();
    }
    let (tx, rx) = mpsc::channel();
    let tx2 = tx.clone();
    let _ = std::thread::Builder::new()
        .name("gachi-upnp-check".into())
        .spawn(move || {
            if let Some(gw) = search(lan) {
                let _ = tx.send(Said::Opens);
                if let Ok(ip) = gw.get_external_ip() {
                    let _ = tx.send(Said::Outside(ip));
                }
            }
        });
    let _ = std::thread::Builder::new()
        .name("gachi-natpmp-check".into())
        .spawn(move || {
            let outside = crate::natpmp::gateway().and_then(|gw| {
                crate::natpmp::external_ip(SocketAddr::new(gw.into(), crate::natpmp::PORT))
            });
            if let Some(ip) = outside {
                let _ = tx2.send(Said::Opens);
                let _ = tx2.send(Said::Outside(ip.into()));
            }
        });
    hear(&rx, OUTSIDE_WAIT)
}

/// As [`ask`]: whether the router forwards a port for us.
pub fn available(off: &[String]) -> bool {
    ask(off).opens
}

/// What the routers asked said, put together: until one has said its outside address,
/// none has more to say, or `outside_wait` has passed since one said that it forwards
/// ports. (An address of none, as a router without a way out says: not one.)
fn hear(said: &mpsc::Receiver<Said>, outside_wait: Duration) -> Answer {
    let mut answer = Answer::default();
    let mut opens_since: Option<Instant> = None;
    loop {
        let next = match opens_since {
            None => said.recv().ok(),
            Some(at) => said
                .recv_timeout(outside_wait.saturating_sub(at.elapsed()))
                .ok(),
        };
        match next {
            Some(Said::Opens) => {
                answer.opens = true;
                opens_since.get_or_insert_with(Instant::now);
            }
            Some(Said::Outside(ip)) if !ip.is_unspecified() => {
                answer.outside = Some(ip);
                return answer;
            }
            Some(Said::Outside(_)) => {}
            None => return answer,
        }
    }
}

/// Whether the router on the network of our address `lan` may be asked: not through an
/// adapter turned off (`barred`: the addresses of those).
fn may_ask(lan: Option<IpAddr>, barred: &[IpAddr]) -> bool {
    lan.is_none_or(|ip| !barred.contains(&ip))
}

/// How the router was asked for a mapping.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Via {
    Upnp,
    NatPmp,
}

/// The mappings this program has on the router now, by how each was asked for and the port
/// it is known by there, each with the room that made it last (rooms are counted up, see
/// [`ROOMS`]). A room's mapping is taken out by the room's own thread once the room is
/// left; a room opened right after on the same port (the fixed port of the settings) may
/// have mapped that port again by then, and taking it out would leave the new room telling
/// an address the router no longer forwards, until the lease is renewed 25 minutes on. So
/// a mapping is made and taken out with this held (the router is asked meanwhile: two
/// rooms' requests reach it one after the other), and taken out only by the room that made
/// it last.
static HELD: Mutex<BTreeMap<(Via, u16), u64>> = Mutex::new(BTreeMap::new());
static ROOMS: AtomicU64 = AtomicU64::new(0);

/// Asks the router for a mapping (`add`: the port it is known by at the router, and what
/// else came of it) and notes it as `room`'s.
fn hold<T>(via: Via, room: u64, add: impl FnOnce() -> Option<(u16, T)>) -> Option<T> {
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    let (port, got) = add()?;
    held.insert((via, port), room);
    Some(got)
}

/// Takes `room`'s mapping out (`remove`), unless a room opened since has made it its own.
/// Says whether it was taken out.
fn let_go(via: Via, port: u16, room: u64, remove: impl FnOnce()) -> bool {
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    if held.get(&(via, port)) != Some(&room) {
        return false;
    }
    held.remove(&(via, port));
    remove();
    true
}

/// A router's "no" to a mapping.
enum No {
    /// it keeps mappings for ever or not at all (UPnP error 725)
    OnlyForEver,
    /// anything else, in the library's words
    Other(String),
}

impl No {
    /// In a line: an answer the library could not read is the whole of it.
    fn other(e: impl std::fmt::Display) -> Self {
        let said = e.to_string();
        No::Other(
            said.lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(120)
                .collect(),
        )
    }
}

impl From<igd_next::AddPortError> for No {
    fn from(e: igd_next::AddPortError) -> Self {
        match e {
            igd_next::AddPortError::OnlyPermanentLeasesSupported => No::OnlyForEver,
            e => No::other(e),
        }
    }
}

impl From<igd_next::AddAnyPortError> for No {
    fn from(e: igd_next::AddAnyPortError) -> Self {
        match e {
            igd_next::AddAnyPortError::OnlyPermanentLeasesSupported => No::OnlyForEver,
            e => No::other(e),
        }
    }
}

impl std::fmt::Display for No {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            No::OnlyForEver => f.write_str("it keeps mappings for ever only"),
            No::Other(said) => f.write_str(said),
        }
    }
}

/// On a router that keeps mappings for ever: takes out those a gachi on this PC left
/// there without leaving its room (a crash, the power out). Nothing ends them otherwise;
/// one asked for with a lease runs out by itself. Ours: by the name, and to our address
/// on the router's network (one gachi runs on a PC). Not those of the rooms there are now
/// (`HELD`), and no other program's or PC's.
fn sweep(gw: &igd_next::Gateway, lan_ip: IpAddr, room: &Room) {
    let held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    let ours = lan_ip.to_string();
    let mut left_behind = Vec::new();
    for at in 0..SWEEP_MAX {
        if room.left() {
            return;
        }
        // (the end of the list, or a router that does not show it)
        let Ok(e) = gw.get_generic_port_mapping_entry(at) else {
            break;
        };
        if e.protocol == PortMappingProtocol::UDP
            && e.port_mapping_description == NAME
            && e.internal_client == ours
            && !held.contains_key(&(Via::Upnp, e.external_port))
        {
            left_behind.push(e.external_port);
        }
    }
    for port in &left_behind {
        let _ = gw.remove_port(PortMappingProtocol::UDP, *port);
    }
    if !left_behind.is_empty() {
        tracing::info!(
            ports = ?left_behind,
            "UPnP port mappings left on the router by a gachi that never left its room: removed"
        );
    }
}

/// Our address on the network of the router the port is mapped on, as the room has it
/// now: its receive thread sets it (it looks at our network every few seconds), the
/// mapping's thread reads it at every look. `None`: no router is to be asked (no network,
/// a public address on the PC itself, or the adapter there turned off in the settings).
#[derive(Default)]
pub struct Lan(AtomicU64);

impl Lan {
    pub fn set(&self, ip: Option<IpAddr>) {
        let v = match ip {
            Some(IpAddr::V4(v4)) => (1 << 32) | u64::from(u32::from(v4)),
            _ => 0,
        };
        self.0.store(v, Ordering::SeqCst);
    }

    pub fn get(&self) -> Option<IpAddr> {
        let v = self.0.load(Ordering::SeqCst);
        (v != 0).then(|| IpAddr::from((v as u32).to_be_bytes()))
    }
}

/// How long a router is given to take a connection before it counts as not there.
const THERE_WAIT: Duration = Duration::from_secs(1);

/// Our address on the network is another: is the router that mapped our port still the
/// one at its address? It is when it takes a connection at once and says the public
/// address it said then. Two home networks often have their routers at the same address:
/// a delete sent there after moving from one to the other would take out a port that
/// another PC has on the network we are on now. And one that is no longer reached is not
/// waited for (a request to it gives up after ten seconds).
fn same_router(gw: &igd_next::Gateway, public: IpAddr) -> bool {
    std::net::TcpStream::connect_timeout(&gw.addr, THERE_WAIT).is_ok()
        && gw.get_external_ip().is_ok_and(|ip| ip == public)
}

/// The router remembered (see `FOUND`) is not where it was: not asked first the next time.
fn forget(gw: &igd_next::Gateway) {
    let mut found = FOUND.lock().unwrap_or_else(|e| e.into_inner());
    if found
        .as_ref()
        .is_some_and(|(_, known)| known.addr == gw.addr)
    {
        *found = None;
    }
}

/// How often a mapping's thread looks whether its lease is due (and, were its wake lost,
/// whether the room was left).
const LOOK_EVERY: Duration = Duration::from_millis(500);

/// What a mapping's thread knows of its room.
struct Room {
    id: u64,
    stop: Arc<AtomicBool>,
    /// the router has a mapping of this room's (see [`RouterPort::close`])
    mapped: Arc<AtomicBool>,
}

impl Room {
    fn left(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// Until the next look, or until the room is left (woken by [`RouterPort::close`]).
    fn wait(&self) {
        std::thread::park_timeout(LOOK_EVERY);
    }
}

/// A room's port on the router: asked for on a thread of its own (the room starts without
/// waiting for it), kept while the room lasts, and taken out when the room is left.
pub struct RouterPort {
    stop: Arc<AtomicBool>,
    mapped: Arc<AtomicBool>,
    thread: std::thread::Thread,
    /// ends when the thread has
    done: mpsc::Receiver<()>,
}

impl RouterPort {
    /// How long leaving waits for the router to take the mapping out. A router answers in
    /// milliseconds; one that does not (switched off, the cable out) does not hold up a
    /// room being left, or the app being closed, for longer than this: the thread goes on
    /// asking, and a mapping it does not get to runs out with its lease.
    const CLOSE_WAIT: Duration = Duration::from_millis(1000);

    /// Maps `port` on the router of the network we are on at `lan`, and again when that
    /// is another address. `on_mapped` is called on the mapping's thread for each mapping
    /// made, with our address there and the public one. `None`: no thread to be had.
    pub fn open(
        lan: Arc<Lan>,
        port: u16,
        stop: Arc<AtomicBool>,
        on_mapped: impl FnMut(IpAddr, SocketAddr) + Send + 'static,
    ) -> Option<Self> {
        let room = Room {
            id: ROOMS.fetch_add(1, Ordering::Relaxed),
            stop: stop.clone(),
            mapped: Arc::default(),
        };
        let mapped = room.mapped.clone();
        let (done_tx, done) = mpsc::channel::<()>();
        let handle = std::thread::Builder::new()
            .name("gachi-upnp".into())
            .spawn(move || {
                // (let go of as this thread ends, whichever way it ends)
                let _done = done_tx;
                run(&lan, port, &room, on_mapped);
            })
            .ok()?;
        Some(Self {
            stop,
            mapped,
            thread: handle.thread().clone(),
            done,
        })
    }

    /// The room is left: the thread is woken to take the mapping out now (it used to get
    /// to it at its next look, up to half a second on), and that is waited for. The port
    /// is closed on the router by the time the room is gone: a room opened right after
    /// maps it anew, and an app that ends right after leaves nothing behind (a thread
    /// still asleep as the app ended never took the mapping out, and the port stayed open
    /// on the router until the lease ran out, up to an hour).
    pub fn close(self) {
        self.stop.store(true, Ordering::SeqCst);
        self.thread.unpark();
        // (not mapped, or not yet: nothing to wait for. One being asked for this moment is
        // taken out by its thread as soon as the router has answered)
        if self.mapped.load(Ordering::SeqCst) {
            let _ = self.done.recv_timeout(Self::CLOSE_WAIT);
        }
    }
}

/// Keeps `port` mapped on the router of the network the room is on, while the room lasts:
/// the one it started on, and another when the room moves there (`lan` then says another
/// address; the port used to stay mapped on the router left behind, and the room had none
/// on the new one). Calls `on_mapped` for each mapping made, with our address there and
/// the public one.
fn run(lan: &Lan, port: u16, room: &Room, mut on_mapped: impl FnMut(IpAddr, SocketAddr)) {
    while !room.left() {
        let Some(ours) = lan.get() else {
            // (no router to ask now: there may be one later)
            room.wait();
            continue;
        };
        map_on(ours, lan, port, room, &mut on_mapped);
        // (no router there that maps ports, or the room is left: until we are elsewhere)
        while !room.left() && lan.get() == Some(ours) {
            room.wait();
        }
    }
}

/// Maps `ours:port` on the router of the network we are on at `ours`. Calls `on_mapped`
/// once, then keeps the lease alive until the room is left or we are no longer there, and
/// takes the mapping out.
fn map_on(
    ours: IpAddr,
    lan: &Lan,
    port: u16,
    room: &Room,
    on_mapped: &mut impl FnMut(IpAddr, SocketAddr),
) {
    // (in the room, and at the address the mapping leads to)
    let here = || !room.left() && lan.get() == Some(ours);
    let Some(gw) = search(Some(ours)) else {
        tracing::info!("no UPnP router found; trying NAT-PMP");
        natpmp_on(ours, lan, port, room, on_mapped);
        return;
    };
    // (left, or somewhere else, while the router was looked for: nothing to map)
    if !here() {
        return;
    }
    let local = SocketAddr::new(ours, port);
    // How long the mapping is asked for: an hour, renewed while the room lasts. For ever
    // (0) from a router that says it keeps mappings no other way (UPnP error 725): a room
    // used to get no port on such a router, and the log did not say why. One kept for
    // ever is taken out as the room is left like any other; what a gachi that never got
    // to leave left there, the next room takes out (see `sweep`).
    let lease = std::cell::Cell::new(LEASE_SECS);
    let add = |ext: Option<u16>, lease: u32| -> Result<u16, No> {
        match ext {
            Some(p) => gw
                .add_port(PortMappingProtocol::UDP, p, local, lease, NAME)
                .map(|_| p)
                .map_err(No::from),
            None => gw
                .add_any_port(PortMappingProtocol::UDP, local, lease, NAME)
                .map_err(No::from),
        }
    };
    let map = |ext: Option<u16>| -> Option<u16> {
        hold(Via::Upnp, room.id, || {
            let mut got = add(ext, lease.get());
            if matches!(got, Err(No::OnlyForEver)) && lease.get() != 0 {
                tracing::info!(
                    "the UPnP router keeps port mappings for ever only: asking for one that way"
                );
                lease.set(0);
                got = add(ext, 0);
            }
            match got {
                Ok(p) => Some((p, p)),
                Err(no) => {
                    tracing::info!(port = ?ext, "the UPnP router would not map the port: {no}");
                    None
                }
            }
        })
    };
    let unmap = |ext_port: u16| {
        let ours = let_go(Via::Upnp, ext_port, room.id, || {
            let _ = gw.remove_port(PortMappingProtocol::UDP, ext_port);
        });
        if ours {
            tracing::info!("UPnP port mapping removed");
        } else {
            tracing::info!("UPnP port mapping left in place: a room opened since has it");
        }
    };
    // same port outside as inside if we can, else whatever the router gives us
    let Some(ext_port) = map(Some(port)).or_else(|| map(None)) else {
        tracing::info!("UPnP router refused the port mapping");
        return;
    };
    room.mapped.store(true, Ordering::SeqCst);
    let Ok(ext_ip) = gw.get_external_ip() else {
        unmap(ext_port);
        room.mapped.store(false, Ordering::SeqCst);
        return;
    };
    let public = SocketAddr::new(ext_ip, ext_port);
    tracing::info!(public = %crate::logaddr::Shown(public), for_ever = lease.get() == 0, "UPnP port mapped");
    if Above::of(ext_ip) != Above::Internet {
        tracing::warn!(above = ?Above::of(ext_ip), "the router's outside address is not a public one: the port is open to the network above it only");
    }
    on_mapped(ours, public);
    if lease.get() == 0 {
        sweep(&gw, ours, room);
    }

    let mut renewed = Instant::now();
    while here() {
        room.wait();
        // (a room left is not renewed: its mapping is on its way out)
        if here() && renewed.elapsed() >= RENEW_EVERY {
            renewed = Instant::now();
            if map(Some(ext_port)).is_none() {
                tracing::warn!("could not renew the UPnP mapping");
            }
        }
    }
    if room.left() || same_router(&gw, ext_ip) {
        unmap(ext_port);
    } else {
        // (not for us to take out any more: see `same_router`)
        let_go(Via::Upnp, ext_port, room.id, || {});
        forget(&gw);
        tracing::info!(
            "our network changed and the router that mapped the port is not the one there now: its mapping is left to run out"
        );
    }
    room.mapped.store(false, Ordering::SeqCst);
}

/// The same with NAT-PMP (routers without UPnP): map, renew at half the lease, delete at the end.
fn natpmp_on(
    ours: IpAddr,
    lan: &Lan,
    port: u16,
    room: &Room,
    on_mapped: &mut impl FnMut(IpAddr, SocketAddr),
) {
    use crate::natpmp;
    let here = || !room.left() && lan.get() == Some(ours);
    // (tests never ask this PC's real router)
    let gateway = (!cfg!(test)).then(natpmp::gateway).flatten();
    let Some(router) = gateway.map(|gw| SocketAddr::new(gw.into(), natpmp::PORT)) else {
        return;
    };
    if !here() {
        return;
    }
    // (known at the router by our own port: that is what a delete names)
    let mapped = hold(Via::NatPmp, room.id, || {
        natpmp::map(router, port).map(|m| (port, m))
    });
    let Some((public, lease)) = mapped else {
        tracing::info!("no NAT-PMP router either");
        return;
    };
    room.mapped.store(true, Ordering::SeqCst);
    tracing::info!(public = %crate::logaddr::Shown(public.into()), lease, "NAT-PMP port mapped");
    on_mapped(ours, public.into());
    let renew_every = Duration::from_secs((lease / 2).max(30) as u64);
    let mut renewed = Instant::now();
    while here() {
        room.wait();
        if here() && renewed.elapsed() >= renew_every {
            renewed = Instant::now();
            let again = hold(Via::NatPmp, room.id, || {
                natpmp::map_udp(router, port, natpmp::LIFETIME_SECS).map(|m| (port, m))
            });
            if again.is_none() {
                tracing::warn!("could not renew the NAT-PMP mapping");
            }
        }
    }
    // (also after our network changed: a NAT-PMP router deletes only what the PC asking
    // has mapped itself, so another one at the same address loses nothing by it; one that
    // is not there is asked for under two seconds)
    let removed = let_go(Via::NatPmp, port, room.id, || {
        let _ = natpmp::map_udp(router, port, 0);
    });
    if removed {
        tracing::info!("NAT-PMP port mapping removed");
    } else {
        tracing::info!("NAT-PMP port mapping left in place: a room opened since has it");
    }
    room.mapped.store(false, Ordering::SeqCst);
}

#[cfg(test)]
mod search_tests {
    use super::*;

    /// The router of a network we are on through an adapter turned off is not asked.
    /// A router whose outside address is not a public one has more above it: another
    /// router, or a carrier's shared addresses.
    #[test]
    fn what_is_above_the_router_is_read_from_its_outside_address() {
        let of = |ip: &str| Above::of(ip.parse().unwrap());
        assert_eq!(of("203.0.113.7"), Above::Internet);
        assert_eq!(of("192.168.0.5"), Above::Router);
        assert_eq!(of("10.44.1.2"), Above::Router);
        assert_eq!(of("172.16.9.9"), Above::Router);
        assert_eq!(of("100.64.0.1"), Above::Carrier);
        assert_eq!(of("100.127.255.254"), Above::Carrier);
        // (next to the shared range, not in it)
        assert_eq!(of("100.128.0.1"), Above::Internet);
        assert_eq!(of("100.63.255.255"), Above::Internet);
        assert_eq!(of("2001:db8::1"), Above::Internet);
    }

    /// What the two ways of asking the router said is put together: the first outside
    /// address ends the wait, a router that only says it forwards ports is not waited
    /// for long, and no answer is no router.
    #[test]
    fn the_routers_answers_are_put_together() {
        let wait = Duration::from_millis(200);
        let outside: IpAddr = "192.168.0.5".parse().unwrap();
        let said = |all: Vec<Said>| {
            let (tx, rx) = mpsc::channel();
            for s in all {
                tx.send(s).unwrap();
            }
            (tx, rx)
        };
        // nobody answered (both askers gone)
        let (tx, rx) = said(vec![]);
        drop(tx);
        assert_eq!(hear(&rx, wait), Answer::default());
        // forwards ports, and says where it is: not waited for the other asker, who is
        // still at it (`tx` is kept)
        let (_tx, rx) = said(vec![Said::Opens, Said::Outside(outside)]);
        let start = Instant::now();
        let both = Answer {
            opens: true,
            outside: Some(outside),
        };
        assert_eq!(hear(&rx, wait), both);
        assert!(start.elapsed() < wait);
        // forwards ports, and the address never comes: taken as it is after the wait
        let (_tx, rx) = said(vec![Said::Opens]);
        let start = Instant::now();
        let opens = Answer {
            opens: true,
            outside: None,
        };
        assert_eq!(hear(&rx, wait), opens);
        assert!(start.elapsed() >= wait && start.elapsed() < wait * 5);
        // a router without a way out says an address of none: not one
        let (tx, rx) = said(vec![Said::Opens, Said::Outside("0.0.0.0".parse().unwrap())]);
        drop(tx);
        assert_eq!(hear(&rx, wait), opens);
    }

    #[test]
    fn the_router_behind_an_adapter_turned_off_is_not_asked() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let (home, mesh) = (ip("192.168.0.7"), ip("100.72.1.9"));
        assert!(may_ask(Some(home), &[]));
        assert!(
            may_ask(Some(home), &[mesh]),
            "another adapter is the one off"
        );
        assert!(!may_ask(Some(home), &[mesh, home]));
        // (on no network: as before, the search finds nothing by itself)
        assert!(may_ask(None, &[home]));
    }

    /// An address that cannot be used is not asked again; an answer that could not be read is.
    #[test]
    fn hopeless_searches_are_not_repeated() {
        use igd_next::SearchError;
        use std::io::{Error, ErrorKind};
        assert!(!worth_asking_again(&SearchError::IoError(Error::from(
            ErrorKind::AddrNotAvailable
        ))));
        assert!(worth_asking_again(&SearchError::IoError(Error::from(
            ErrorKind::TimedOut
        ))));
        assert!(worth_asking_again(&SearchError::InvalidResponse));
        // the search for an address no PC can send to ends at once
        let t = Instant::now();
        assert!(search_once(
            Some(IpAddr::from([127, 0, 0, 1])),
            "0.0.0.0:1900".parse().unwrap(),
            Duration::from_secs(3)
        )
        .is_none());
        assert!(
            t.elapsed() < Duration::from_secs(1),
            "asked again for {:?}",
            t.elapsed()
        );
    }
}

#[cfg(test)]
mod router_tests {
    use super::*;
    use std::collections::{BTreeSet, HashMap};
    use std::io::{Read, Write};
    use std::net::TcpListener;

    const SERVICE: &str = "urn:schemas-upnp-org:service:WANIPConnection:1";

    /// What the stand-in router has: the UDP ports mapped now (and for each, the address
    /// it leads to and the name it was asked under), what was asked of it, in order, how
    /// long it takes to answer a delete, and whether it keeps mappings for ever or not at
    /// all (UPnP error 725 to a mapping asked for with a lease).
    #[derive(Default)]
    struct Router {
        mapped: BTreeSet<u16>,
        kept: BTreeMap<u16, (String, String)>,
        asked: Vec<(&'static str, u16)>,
        slow_delete: Duration,
        for_ever_only: bool,
        /// the public address it says it has, if not the usual one
        public: Option<&'static str>,
    }

    fn text(body: &str, name: &str) -> Option<String> {
        let (open, close) = (format!("<{name}>"), format!("</{name}>"));
        let from = body.find(&open)? + open.len();
        let to = from + body[from..].find(&close)?;
        Some(body[from..to].trim().to_string())
    }

    fn number(body: &str, name: &str) -> Option<u16> {
        let (open, close) = (format!("<{name}>"), format!("</{name}>"));
        let from = body.find(&open)? + open.len();
        let to = from + body[from..].find(&close)?;
        body[from..to].trim().parse().ok()
    }

    /// A router on this PC that speaks enough UPnP for a port mapping (add, delete, "what
    /// is your address?"), one request after the other, and the gateway the library would
    /// have found for it.
    fn fake_router() -> (igd_next::Gateway, Arc<Mutex<Router>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(Mutex::new(Router::default()));
        let router = state.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                // one request: its head, then as much body as the head says
                let (mut req, mut buf) = (Vec::new(), [0u8; 2048]);
                let mut head_end = None;
                while head_end.is_none() {
                    match s.read(&mut buf) {
                        Ok(n) if n > 0 => req.extend_from_slice(&buf[..n]),
                        _ => break,
                    }
                    head_end = (req.windows(4))
                        .position(|w| w == b"\r\n\r\n")
                        .map(|at| at + 4);
                }
                let Some(head_end) = head_end else { continue };
                let head = String::from_utf8_lossy(&req[..head_end]).into_owned();
                let len = head
                    .lines()
                    .find_map(|l| {
                        let l = l.to_ascii_lowercase();
                        l.strip_prefix("content-length:").map(str::to_owned)
                    })
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                while req.len() < head_end + len {
                    match s.read(&mut buf) {
                        Ok(n) if n > 0 => req.extend_from_slice(&buf[..n]),
                        _ => break,
                    }
                }
                let body = String::from_utf8_lossy(&req[head_end..]).into_owned();
                let port = number(&body, "NewExternalPort").unwrap_or(0);
                let actions = [
                    "AddPortMapping",
                    "DeletePortMapping",
                    "GetExternalIPAddress",
                    "GetGenericPortMappingEntry",
                ];
                let Some(action) =
                    (actions.into_iter()).find(|a| head.contains(&format!("#{a}\"")))
                else {
                    continue;
                };
                let mut answer = String::new();
                // (a "no": the UPnP error's number and name)
                let mut no: Option<(u16, &str)> = None;
                match action {
                    "AddPortMapping" => {
                        let mut r = router.lock().unwrap();
                        let lease = number(&body, "NewLeaseDuration").unwrap_or(0);
                        if r.for_ever_only && lease != 0 {
                            r.asked.push(("refused", port));
                            no = Some((725, "OnlyPermanentLeasesSupported"));
                        } else {
                            let to = text(&body, "NewInternalClient").unwrap_or_default();
                            let name = text(&body, "NewPortMappingDescription").unwrap_or_default();
                            r.mapped.insert(port);
                            r.kept.insert(port, (to, name));
                            r.asked.push(("add", port));
                        }
                    }
                    "DeletePortMapping" => {
                        let slow = router.lock().unwrap().slow_delete;
                        std::thread::sleep(slow);
                        let mut r = router.lock().unwrap();
                        r.mapped.remove(&port);
                        r.kept.remove(&port);
                        r.asked.push(("remove", port));
                    }
                    "GetGenericPortMappingEntry" => {
                        let r = router.lock().unwrap();
                        let at = number(&body, "NewPortMappingIndex").unwrap_or(0) as usize;
                        match r.kept.iter().nth(at) {
                            Some((ext, (to, name))) => answer.push_str(&format!(
                                "<NewRemoteHost></NewRemoteHost>\
                                 <NewExternalPort>{ext}</NewExternalPort>\
                                 <NewProtocol>UDP</NewProtocol>\
                                 <NewInternalPort>{ext}</NewInternalPort>\
                                 <NewInternalClient>{to}</NewInternalClient>\
                                 <NewEnabled>1</NewEnabled>\
                                 <NewPortMappingDescription>{name}</NewPortMappingDescription>\
                                 <NewLeaseDuration>0</NewLeaseDuration>"
                            )),
                            None => no = Some((713, "SpecifiedArrayIndexInvalid")),
                        }
                    }
                    _ => {
                        let public = router.lock().unwrap().public.unwrap_or("203.0.113.7");
                        answer.push_str(&format!(
                            "<NewExternalIPAddress>{public}</NewExternalIPAddress>"
                        ))
                    }
                }
                let (status, inner) = match no {
                    None => (
                        "200 OK",
                        format!(
                            "<u:{action}Response xmlns:u=\"{SERVICE}\">{answer}\
                             </u:{action}Response>"
                        ),
                    ),
                    Some((code, name)) => (
                        "500 Internal Server Error",
                        format!(
                            "<s:Fault><faultcode>s:Client</faultcode>\
                             <faultstring>UPnPError</faultstring><detail>\
                             <UPnPError xmlns=\"urn:schemas-upnp-org:control-1-0\">\
                             <errorCode>{code}</errorCode>\
                             <errorDescription>{name}</errorDescription>\
                             </UPnPError></detail></s:Fault>"
                        ),
                    ),
                };
                let xml = format!(
                    "<?xml version=\"1.0\"?><s:Envelope \
                     xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\"><s:Body>\
                     {inner}</s:Body></s:Envelope>"
                );
                let _ = write!(
                    s,
                    "HTTP/1.1 {status}\r\nContent-Type: text/xml\r\nContent-Length: {}\r\n\
                     Connection: close\r\n\r\n{xml}",
                    xml.len()
                );
            }
        });
        let args = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let gateway = igd_next::Gateway {
            addr,
            root_url: "/".into(),
            control_url: "/ctl".into(),
            control_schema_url: "/schema".into(),
            control_schema: HashMap::from([
                (
                    "AddPortMapping".to_string(),
                    args(&[
                        "NewRemoteHost",
                        "NewExternalPort",
                        "NewProtocol",
                        "NewInternalPort",
                        "NewInternalClient",
                        "NewEnabled",
                        "NewPortMappingDescription",
                        "NewLeaseDuration",
                    ]),
                ),
                (
                    "DeletePortMapping".to_string(),
                    args(&["NewRemoteHost", "NewExternalPort", "NewProtocol"]),
                ),
                ("GetExternalIPAddress".to_string(), vec![]),
            ]),
            service_type: SERVICE.into(),
        };
        (gateway, state)
    }

    /// A room's port on the router, from the room's side: open while the room lasts, closed
    /// by the time it is left, and closed by nobody but the room it is of. (One test: the
    /// router found is one for the whole program.)
    #[test]
    fn the_router_port_is_closed_with_its_room_and_by_no_other() {
        let (gw, router) = fake_router();
        *FOUND.lock().unwrap() = Some((Instant::now(), gw));
        let lan = IpAddr::from([127, 0, 0, 1]);
        let at = |ip: IpAddr| {
            let lan = Arc::new(Lan::default());
            lan.set(Some(ip));
            lan
        };
        let port = 24_620; // (the fixed port's default: every room on the same one)
        let has = || router.lock().unwrap().mapped.contains(&port);
        let told = |rx: mpsc::Receiver<SocketAddr>| {
            let public = (rx.recv_timeout(Duration::from_secs(5))).expect("the router maps it");
            assert_eq!(public, "203.0.113.7:24620".parse().unwrap());
        };
        let open = || {
            let (tx, rx) = mpsc::channel();
            let stop = Arc::new(AtomicBool::new(false));
            let room = RouterPort::open(at(lan), port, stop, move |_, p| {
                let _ = tx.send(p);
            })
            .expect("a thread");
            told(rx);
            room
        };

        // 1. open while the room lasts; closed by the time leaving returns, which is at
        // once: the thread is woken, not waited for until its next look
        let a = open();
        assert!(has());
        let leaving = Instant::now();
        a.close();
        let took = leaving.elapsed();
        assert!(
            !has(),
            "the port is open on the router after the room was left"
        );
        assert!(took < Duration::from_millis(400), "leaving took {took:?}");
        assert_eq!(
            router.lock().unwrap().asked,
            [("add", port), ("remove", port)]
        );
        println!("left: the port closed on the router in {took:.1?}");

        // 2. left and entered again at once, over and over: the room there has its port
        for _ in 0..5 {
            let room = open();
            assert!(has());
            room.close();
            assert!(!has());
        }

        // 3. a room whose thread gets to the removing late (as it did before, at its next
        // look): the room opened meanwhile has mapped the port again, and keeps it
        let stop = Arc::new(AtomicBool::new(false));
        let old = Room {
            id: ROOMS.fetch_add(1, Ordering::Relaxed),
            stop: stop.clone(),
            mapped: Arc::default(),
        };
        let (tx, rx) = mpsc::channel();
        let old_thread = std::thread::spawn(move || {
            run(&at(lan), port, &old, move |_, p| {
                let _ = tx.send(p);
            })
        });
        told(rx);
        stop.store(true, Ordering::SeqCst); // (left, and not woken)
        let next = open();
        old_thread.join().unwrap(); // (the old room's thread has had its look)
        assert!(
            has(),
            "the room left took the next room's port off the router"
        );
        next.close();
        assert!(!has());

        // 4. a router slow to answer the delete does not hold up leaving for longer than
        // `CLOSE_WAIT`; the room opened right after waits its turn at the router, and has
        // its port
        router.lock().unwrap().slow_delete = Duration::from_millis(1500);
        let slow = open();
        let leaving = Instant::now();
        slow.close();
        let took = leaving.elapsed();
        assert!(took >= RouterPort::CLOSE_WAIT, "{took:?}");
        assert!(
            took < RouterPort::CLOSE_WAIT + Duration::from_millis(400),
            "{took:?}"
        );
        router.lock().unwrap().slow_delete = Duration::ZERO;
        let next = open();
        assert!(
            has(),
            "the slow removal took the next room's port off the router"
        );
        next.close();
        assert!(!has());

        // 5. the same from a room's network: its port is open on the router while the
        // room lasts, told as one more address of ours, and closed by the time the
        // room is let go
        let mut g = crate::Gathered::gather(&[]).unwrap();
        g.lan_ip = Some(IpAddr::from([192, 168, 0, 2])); // (a PC behind a router)
        let its = g.socket.port();
        let net = crate::Net::start(
            g,
            crate::NetConfig {
                my_id: 1,
                sample_rate: 48_000,
                packet_frames: 32,
                format: gachi_proto::audio::SampleFormat::Pcm24,
                punch_timeout: crate::NetConfig::DEFAULT_PUNCH_TIMEOUT,
                upnp: true,
                peer_timeout: crate::NetConfig::DEFAULT_PEER_TIMEOUT,
            },
        )
        .unwrap();
        let public = SocketAddr::new(IpAddr::from([203, 0, 113, 7]), its);
        let waiting = Instant::now();
        loop {
            match net.try_event() {
                Some(crate::NetEvent::Candidates(c)) if c.contains(&public) => break,
                _ if waiting.elapsed() > Duration::from_secs(5) => panic!("never told"),
                _ => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        assert!(router.lock().unwrap().mapped.contains(&its));
        drop(net);
        assert!(
            !router.lock().unwrap().mapped.contains(&its),
            "the port is open on the router after the room was let go"
        );

        // 6. a router that keeps mappings for ever or not at all (UPnP error 725, to one
        // asked for with a lease): asked again that way, the room has its port, and the
        // port is closed by the time the room is left
        {
            let mut r = router.lock().unwrap();
            r.for_ever_only = true;
            r.asked.clear();
        }
        let room = open();
        assert!(has(), "no port on a router that keeps mappings for ever");
        assert_eq!(
            router.lock().unwrap().asked,
            [("refused", port), ("add", port)]
        );
        room.close();
        assert!(!has(), "a mapping kept for ever was left on the router");

        // 7. on such a router, what a gachi that never got to leave its room left there
        // (a crash, the power out) is taken out by the next room: its own on this PC,
        // and nothing of another program's or another PC's
        {
            let mut r = router.lock().unwrap();
            for (ext, to, name) in [
                (40_001, "127.0.0.1", "gachi"),
                (40_002, "127.0.0.1", "another program"),
                (40_003, "192.168.0.9", "gachi"),
            ] {
                r.mapped.insert(ext);
                r.kept.insert(ext, (to.to_string(), name.to_string()));
            }
        }
        let room = open();
        let waiting = Instant::now();
        while router.lock().unwrap().mapped.contains(&40_001) {
            assert!(
                waiting.elapsed() < Duration::from_secs(5),
                "left on the router"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let there: Vec<u16> = router.lock().unwrap().mapped.iter().copied().collect();
        assert_eq!(there, [port, 40_002, 40_003]);
        room.close();
        assert!(!has());

        // 8. our address on the network is another while the room lasts (the same router
        // gave us a new one): the mapping to the address that was ours is taken out, the
        // port is mapped to the new one, and the room hears of it again
        router.lock().unwrap().for_ever_only = false;
        let until = |what: &str, done: &dyn Fn() -> bool| {
            let waiting = Instant::now();
            while !done() {
                assert!(waiting.elapsed() < Duration::from_secs(5), "{what}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let public: SocketAddr = "203.0.113.7:24620".parse().unwrap();
        let (ours, moved) = (at(lan), IpAddr::from([127, 0, 0, 2]));
        let (tx, rx) = mpsc::channel();
        let room = RouterPort::open(ours.clone(), port, Arc::default(), move |to, public| {
            let _ = tx.send((to, public));
        })
        .expect("a thread");
        let heard = || rx.recv_timeout(Duration::from_secs(5)).expect("mapped");
        assert_eq!(heard(), (lan, public));
        router.lock().unwrap().asked.clear();
        ours.set(Some(moved));
        assert_eq!(heard(), (moved, public));
        assert_eq!(
            router.lock().unwrap().asked,
            [("remove", port), ("add", port)]
        );
        assert_eq!(router.lock().unwrap().kept[&port].0, "127.0.0.2");

        // 9. no router to ask any more (the adapter there was turned off in the settings):
        // the port is closed; and mapped again once there is one
        ours.set(None);
        until("open with no router to ask", &|| !has());
        ours.set(Some(lan));
        assert_eq!(heard(), (lan, public));
        assert!(has());

        // 10. the router now at the old one's address is another (it says another public
        // address: another home network, its router at the same address): nothing is
        // deleted there, and it is looked for afresh (a test finds none)
        {
            let mut r = router.lock().unwrap();
            r.asked.clear();
            r.public = Some("203.0.113.9");
        }
        ours.set(Some(moved));
        until("the router left behind is still remembered", &|| {
            FOUND.lock().unwrap().is_none()
        });
        assert_eq!(router.lock().unwrap().asked, []);
        room.close();
    }
}
