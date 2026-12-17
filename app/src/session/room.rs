//! Who is in the room: letting people in, the host, kicking and banning, the code.

use super::*;

/// Addresses taken from one peer (LAN, other adapters, public, guessed ports, IPv6, the
/// port the router opened): we knock on each.
pub(super) const MAX_CANDIDATES: usize = 12;

/// The addresses someone says they are reached at, as we keep them and pass them on: those
/// a peer can be at (see `gachi_net::may_be_a_peer`), and no more than `MAX_CANDIDATES`.
pub(super) fn clip_candidates(addrs: Vec<SocketAddr>) -> Vec<SocketAddr> {
    (addrs.into_iter())
        .filter(|a| gachi_net::may_be_a_peer(*a))
        .take(MAX_CANDIDATES)
        .collect()
}

/// The code is turned off this long after it was opened: a room left on overnight does not
/// keep its code (and its place on the connection server) for ever. The room itself goes
/// on, and the host can turn the code on again.
pub(super) const CODE_OPEN_FOR: Duration = Duration::from_secs(12 * 3600);

/// A room's name as shown (and passed on): plain text, of a sensible length.
pub(super) const ROOM_NAME_MAX: usize = 40;

/// The longest room password (characters): what the password box when joining takes.
pub const PASSWORD_MAX: usize = 64;

/// The room state as it can be sent: one control packet at most (a message that does not
/// fit is not sent at all, and members would miss the key the next host needs). The
/// oldest bans go first; nothing else in it is long.
pub(super) fn fitting(mut state: RoomState) -> RoomState {
    while !state.banned.is_empty()
        && PeerMsg::RoomState(state.clone()).to_bytes().len()
            > gachi_proto::audio::MAX_CONTROL_PAYLOAD
    {
        state.banned.remove(0);
    }
    state
}

/// The number for a newcomer: `next` (the room's next unused one), or past everyone here,
/// whichever is higher; numbers are not reused, so a newcomer is never taken for someone
/// who was here before. After the last number (65 000 joins, or a `next` from a hostile
/// former host) the lowest free one: never a number someone here has, never an overflow.
pub(super) fn next_peer_id(next: PeerId, taken: &[PeerId]) -> PeerId {
    let start = taken
        .iter()
        .max()
        .map_or(2, |m| m.saturating_add(1))
        .max(next)
        .max(2);
    (start..u16::MAX)
        .chain(2..start)
        .find(|k| !taken.contains(k))
        .unwrap_or(start)
}

pub(super) fn clip_room_name(name: &str) -> String {
    let name: String = gachi_proto::peer::clean_text(name)
        .trim()
        .chars()
        .take(ROOM_NAME_MAX)
        .collect();
    if name.is_empty() {
        new_room_name()
    } else {
        name
    }
}

/// The host's key from the server did not read.
pub(super) fn host_key_bad() -> String {
    gachi_lang::tr!("room.hosts_key_not")
}

/// The connection server hung up mid-join.
pub(super) fn server_gone() -> String {
    gachi_lang::tr!("room.lost_connection_server")
}

/// A room without a name.
pub fn new_room_name() -> String {
    gachi_lang::tr!("room.default_name")
}

/// The room as the host says it is, within what a room can be. The host is a member like
/// any other (whoever has been in longest): its word decides, but a broken or hostile one
/// must not hand us a room of 255, a name that fills the screen, or a list without end
/// (we keep all of it, and run the room by it if we become host).
/// Two sets of addresses that are the same PC: the same address on a home network and the
/// same public address (or neither has one). A member that never got through and leaves
/// cannot say so (nothing reaches us from it): when it comes back in, this is how the host
/// knows the newcomer is the same PC and the old entry a ghost. Two PCs in different homes
/// can have the same home-network address, but not also the same public one; two PCs
/// behind one router have different home-network addresses.
pub(super) fn same_pc(a: &[SocketAddr], b: &[SocketAddr]) -> bool {
    let home = |x: &[SocketAddr]| -> Vec<std::net::Ipv4Addr> {
        x.iter()
            .filter_map(|a| match a.ip() {
                std::net::IpAddr::V4(ip) if ip.is_private() => Some(ip),
                _ => None,
            })
            .collect()
    };
    let public = |x: &[SocketAddr]| -> Option<std::net::IpAddr> {
        x.iter()
            .map(|a| a.ip())
            .find(|ip| !gachi_net::behind_router(*ip) && ip.is_ipv4())
    };
    let (ha, hb) = (home(a), home(b));
    ha.iter().any(|ip| hb.contains(ip)) && public(a) == public(b)
}

/// The oldest a room can say it is (30 days; anything older is not believed).
pub(super) const ROOM_AGE_MAX_MS: u64 = 30 * 24 * 3600 * 1000;

pub(super) fn clean_room_state(mut state: RoomState, ours: &RoomState) -> RoomState {
    state.age_ms = state.age_ms.filter(|a| *a <= ROOM_AGE_MAX_MS);
    state.name = clip_room_name(&state.name);
    state.max_peers = state.max_peers.clamp(2, gachi_proto::signal::ROOM_MAX);
    state.code = gachi_proto::code::normalize(&state.code).unwrap_or_else(|| ours.code.clone());
    state.host_key = state
        .host_key
        .filter(|k| k.len() == 32 && k.bytes().all(|b| b.is_ascii_hexdigit()));
    state.password = state.password.filter(|p| p.len() <= 256);
    let over = state.banned.len().saturating_sub(MAX_BANNED);
    state.banned.drain(..over);
    state
}

/// A peer silent this long (after the net layer's 10 s "lost") is treated as gone: their
/// app probably crashed. Short enough that a new host still takes over the room code (the
/// connection server keeps it 30 s), long enough to ride out a Wi-Fi hiccup.
pub(super) const GONE_AFTER: Duration = Duration::from_secs(10);

/// A member we never got through to in this long is taken off our list: let in, then their
/// app died before the first packet (they stayed in the room for good, since "went silent"
/// needs a connection to go silent on), or the two networks cannot reach each other (then
/// there was nothing to hear from them anyway). Well past the punch timeout (8 s) and the
/// addresses a router's port mapping adds a few seconds later.
pub(super) const NEVER_CAME: Duration = Duration::from_secs(30);

/// Which request for the room code's connection an answer belongs to (see
/// `Session::ask_gate`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GateTicket {
    pub(super) session: u64,
    pub(super) ask: u64,
}

/// See `Session::wants_gate`: the room (`session`), the requests made (`asks`) and whether
/// we are its host.
pub(super) fn gate_wanted(t: GateTicket, session: u64, asks: u64, host: bool) -> bool {
    t.session == session && t.ask == asks && host
}

/// A newcomer we have not got through to in this long has given up on the room itself (its
/// join fails when it reaches nobody: 8.5 s, from 0.12.2 on): its seat is no longer told to
/// the connection server as taken (see [`seated`]).
pub(super) const GAVE_UP: Duration = Duration::from_secs(10);

/// One whose seat is kept for it by us but not in the connection server's count: a
/// newcomer we never got through to in `GAVE_UP`, or a member gone silent. Either may be the
/// same PC coming back in (its join gave up; its connection dropped), which is to find its
/// seat; anyone else is still turned away by our own count until that entry is gone
/// (`NEVER_CAME`, `GONE_AFTER`).
fn seat_freed(p: &PeerEntry) -> bool {
    (p.route.is_none() && p.added.elapsed() > GAVE_UP) || p.lost_since.is_some()
}

/// Of `peers`, those whose seat the connection server counts (see [`seat_freed`]).
pub(super) fn seated(peers: &BTreeMap<PeerId, PeerEntry>) -> usize {
    peers.values().filter(|p| !seat_freed(p)).count()
}

/// Of `peers`, the entries the PC at `candidates` left behind: never got through to us, or
/// gone silent. Coming back in, it takes their place (and seat). Known by its addresses
/// (see [`same_pc`]), or by the token it had in the room (`back`, see `JoinRequest::back`):
/// a PC whose line changed (Wi-Fi to cable, another router) comes back from other
/// addresses, and its old entry, kept for a while, filled its own seat.
pub(super) fn ghosts_of(
    peers: &BTreeMap<PeerId, PeerEntry>,
    candidates: &[SocketAddr],
    back: Option<u32>,
) -> Vec<PeerId> {
    peers
        .iter()
        .filter(|(_, p)| {
            (p.route.is_none() || p.lost_since.is_some())
                && (same_pc(&p.info.candidates, candidates) || back == Some(p.info.token))
        })
        .map(|(&id, _)| id)
        .collect()
}

/// Leaving: close the room code at once (nobody is left to take it over), or leave it to
/// the server's grace period so the next host can.
pub(super) fn leaving_closes_code(is_host: bool, others: usize) -> bool {
    is_host && others == 0
}

/// A member put out stays connected this long, so that the message reaches them.
pub(super) const KICK_LINGER: Duration = Duration::from_millis(700);

/// Addresses kept on a room's list of people put out.
pub(super) const MAX_BANNED: usize = 24;

/// What an address is banned as: itself (IPv4) or its /64 (IPv6: one home has a whole /64).
/// `None` for addresses that are not one person's on the internet (a LAN address like
/// 192.168.0.5 is used in every home: banning it would lock out everybody).
pub(super) fn ban_key(ip: std::net::IpAddr) -> Option<std::net::IpAddr> {
    use std::net::{IpAddr, Ipv6Addr};
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            let shared = v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || (a == 100 && (64..128).contains(&b));
            (!shared).then_some(ip)
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            ((s[0] & 0xe000) == 0x2000)
                .then(|| IpAddr::V6(Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0)))
        }
    }
}

/// Did everyone go silent because *our* connection dropped? `silent`: for each silent peer,
/// when it went silent and whether our own internet was down then. Yes when all of the
/// `peers` are silent and either our internet was seen down, or two or more went silent
/// together (within `TOGETHER`): people do not crash in step.
pub(super) fn is_cut_off(peers: usize, silent: &[(Instant, bool)]) -> bool {
    const TOGETHER: Duration = Duration::from_secs(3);
    if peers == 0 || silent.len() < peers {
        return false;
    }
    let first = silent.iter().map(|s| s.0).min();
    let last = silent.iter().map(|s| s.0).max();
    let together = peers >= 2 && first.zip(last).is_some_and(|(a, b)| b - a < TOGETHER);
    together || silent.iter().any(|s| s.1)
}

/// Names and instruments from others: trimmed, at most 12 characters, never empty.
pub(super) fn clip_profile(p: Profile) -> Profile {
    let clean = |t: &str| -> String {
        gachi_proto::peer::clean_text(t)
            .trim()
            .chars()
            .take(12)
            .collect()
    };
    let (name, instrument) = (clean(&p.name), clean(&p.instrument));
    let color = p
        .color
        .filter(|c| (*c as usize) < gachi_proto::signal::COLOR_HUES.len());
    Profile {
        name: if name.is_empty() {
            gachi_lang::tr!("room.guest")
        } else {
            name
        },
        instrument,
        color,
    }
}

/// Wrong-password joins the host takes per window before it refuses all for a while: the
/// guard against guessing from many addresses. One caller is kept out by the connection
/// server after 5 wrong in 10 minutes (it alone sees who asks: a wrong password cannot be
/// opened here); at 5 here, one guesser locked everybody out of the room.
pub(super) const BAD_TRIES_MAX: usize = 30;

pub(super) const BAD_TRIES_WINDOW: Duration = Duration::from_secs(60);

/// A newcomer's sealed request, opened with the host's join key and, in a room with a
/// password (`locked`), the password's keys (`pw`; `None`: not made yet). The request and
/// the key to seal the answer with, or why not.
pub(super) fn open_join(
    join_key: &gachi_net::joinseal::JoinKey,
    sj: &SealedJoin,
    locked: bool,
    pw: Option<&gachi_net::joinseal::PasswordKeys>,
) -> Result<(JoinRequest, gachi_net::joinseal::OneKey), NotOpened> {
    let no = |kind, message| NotOpened {
        kind,
        message,
        wrong_try: false,
    };
    if locked && !sj.pw {
        return Err(no(ErrorKind::PasswordRequired, "비밀번호가 있는 방이에요."));
    }
    let (Some(eph), Some(sealed)) = (
        gachi_proto::key_from_hex(&sj.eph),
        gachi_proto::from_hex(&sj.sealed),
    ) else {
        return Err(no(ErrorKind::BadRequest, "잘못된 요청이에요."));
    };
    let pw = if locked { pw } else { None };
    if locked && pw.is_none() {
        return Err(no(
            ErrorKind::Timeout,
            "방장이 아직 준비 중이에요. 다시 시도해 주세요.",
        ));
    }
    use gachi_net::joinseal::Unopened;
    let (plain, answer_key) = match join_key.open(&eph, pw.map(|k| &k.now), &sealed) {
        Ok(opened) => opened,
        // the request we let in (or refused) before, handed to us once more: no newcomer
        // sends one twice. It gets no second answer (see `JoinKey::open`), and no second
        // seat; nor is it a wrong try
        Err(Unopened::Again) => {
            tracing::warn!("join refused: the same request came a second time");
            return Err(no(ErrorKind::BadRequest, "잘못된 요청이에요."));
        }
        Err(Unopened::Wrong) => {
            // the right password, stretched the way the versions up to 0.8 did: not let in
            // (that key is the weaker one), and told why. Not a wrong try either (nor is
            // such a request that comes a second time).
            let old_way = || join_key.open(&eph, pw.map(|k| &k.before), &sealed);
            if locked && !matches!(old_way(), Err(Unopened::Wrong)) {
                tracing::info!(
                    "join refused: the newcomer's version stretches passwords the old way"
                );
                return Err(no(
                    ErrorKind::BadRequest,
                    "앱을 최신 버전으로 업데이트해 주세요.",
                ));
            }
            if locked {
                return Err(NotOpened {
                    kind: ErrorKind::WrongPassword,
                    message: "비밀번호가 맞지 않아요.",
                    wrong_try: true,
                });
            }
            return Err(no(ErrorKind::BadRequest, "잘못된 요청이에요."));
        }
    };
    let join = serde_json::from_slice::<JoinRequest>(&plain)
        .map_err(|_| no(ErrorKind::BadRequest, "잘못된 요청이에요."))?;
    Ok((join, answer_key))
}

impl Session {
    pub fn add_peer(&mut self, mut info: PeerInfo) {
        if info.id == self.me || self.peers.contains_key(&info.id) {
            return;
        }
        // members come by the host's word (the welcome, `Introduce`). No room is bigger than
        // this, whatever the host says: every member costs a mixer slot, and packets sent to
        // each of its addresses, which a hostile host could point anywhere
        if self.peers.len() + 1 >= gachi_proto::signal::ROOM_MAX as usize {
            tracing::warn!(id = info.id, "the room is full: member not added");
            return;
        }
        // (the same limits as for someone we let in ourselves)
        info.profile = clip_profile(info.profile);
        info.candidates = clip_candidates(info.candidates);
        let handle = self.engine.as_mut().map(|e| {
            let (tx, handle) = e.add_peer(info.id);
            self.net.add_peer(info.id, tx);
            handle
        });
        if handle.is_none() {
            // no engine right now: still connect, audio gets attached on restart
            let (tx, _) = rtrb::RingBuffer::new(1);
            self.net.add_peer(info.id, tx);
        }
        if let (false, Some(key)) = (info.candidates.is_empty(), peer_key(&info)) {
            self.net
                .set_candidates(info.id, info.candidates.clone(), info.token, key);
        }
        self.rec_names
            .lock()
            .unwrap()
            .insert(info.id, track_label(&info.profile));
        let id = info.id;
        let now = Instant::now();
        self.peers.insert(
            id,
            PeerEntry {
                info,
                safety: None,
                handle,
                ui: PeerUi::default(),
                route: None,
                added: now,
                lost: false,
                lost_since: None,
                lost_offline: false,
                auto_ms: START_MS,
                raised_at: now,
                lowered_at: now,
                waiting: None,
                settled: false,
                restarts_seen: 0,
                copies_since: None,
                copies_before: 0.0,
                copies_worse: 0,
                copies_blocked: None,
                copies_hold: COPIES_HOLD,
                reported_loss: 0,
                last_loss: None,
                clean_since: None,
                chats: (now, 0),
            },
        );
        self.apply_peer_rate(id);
        // its buffer's target, before any of its sound comes: the engine's own (3 packets)
        // stood until the next round of targets (half a second), far under the start
        // value for small packets
        self.update_jitter_targets();
        // (until it tells its rate: taken to run at ours, the device's real one, not the
        // one in the settings the network side was started with)
        if self.peers.get(&id).is_some_and(|p| p.info.audio.is_none()) {
            self.net.set_peer_rate(id, self.sample_rate);
        }
        // introduce ourselves (queued until the link is up)
        self.send_to(
            id,
            &PeerMsg::Status {
                audio: self.my_audio(),
                safety: gachi_net::crypto::SAFETY_VERSION,
            },
        );
    }

    /// The host: the member with the lowest id (the earliest to join).
    pub fn host_id(&self) -> PeerId {
        self.peers
            .keys()
            .copied()
            .chain([self.me])
            .min()
            .unwrap_or(self.me)
    }

    /// Recomputes who is host after someone joined or left; tells the UI if it changed.
    pub(super) fn refresh_host(&mut self, app: &AppHandle) {
        let host = self.host_id();
        let was_host_id = self
            .peers
            .iter()
            .find(|(_, p)| p.info.is_host)
            .map(|(&id, _)| id)
            .or(self.is_host.then_some(self.me));
        for (&id, p) in self.peers.iter_mut() {
            p.info.is_host = id == host;
        }
        self.is_host = host == self.me;
        if was_host_id != Some(host) {
            let text = if self.is_host {
                gachi_lang::tr!("room.youre_host_now")
            } else {
                let name = self
                    .peers
                    .get(&host)
                    .map(|p| p.info.profile.name.clone())
                    .unwrap_or_default();
                gachi_lang::tr!("room.name_host_now", name)
            };
            notice(app, text);
            // keep the code reachable: the new host takes it over with the room's key
            if self.is_host && self.room_state.open && self.gate.is_none() {
                tauri::async_runtime::spawn(gate::take_over(app.clone(), self.id, None));
            }
            // a new host keeps the metronome going on its own clock
            if self.is_host {
                if let Some(m) = self.metronome {
                    if let Some(local) = self.metro_local_us(&m) {
                        let (start, count_in) =
                            super::metronome::bars_from_zero(local, m.bpm, m.beats, m.count_in);
                        let m = Metro {
                            start_us: start,
                            owner: self.me,
                            local_us: Some(start as i64),
                            count_in,
                            ..m
                        };
                        self.metronome = Some(m);
                        self.broadcast(&self.metro_msg(&m, true, self.me));
                    }
                }
            }
            let _ = app.emit("room", self.room_view());
        }
    }

    /// A peer left (goodbye) or the server said so. `rekey`: give the code a new host key
    /// (see `rekey`; false for a member put out, whose key was changed when it was).
    pub(super) fn peer_gone(&mut self, app: &AppHandle, id: PeerId, rekey: bool) {
        if let Some(p) = self.remove_peer(id) {
            let _ = app.emit(
                "peer-left",
                json!({ "id": id.to_string(), "name": p.info.profile.name }),
            );
            self.refresh_host(app);
            self.send_capacity();
            if rekey {
                self.rekey();
            }
            let _ = app.emit("room", self.room_view());
        }
    }

    /// Host holding the code: ask the server for a new host key (the answer, `Rekeyed`, is
    /// shared with the room). Every member has the key, to take the code over when the
    /// host leaves; one who has left (or was put out) must not keep that power over the
    /// code. A host that has just become host has no connection yet: it takes the code
    /// over with the key as it is (nothing to do here).
    pub(super) fn rekey(&self) {
        if let (true, Some(g)) = (self.is_host, &self.gate) {
            g.send(ToWorker::Rekey);
        }
    }

    /// An address someone was put out from (see `ban_key`)?
    pub(super) fn is_banned(&self, ip: std::net::IpAddr) -> bool {
        ban_key(ip).is_some_and(|k| self.room_state.banned.contains(&k))
    }

    /// Host: puts a member out of the room and keeps them out. Everyone is told to drop
    /// them (so they are out even if their app ignores it); their public addresses go on the
    /// room's list, and nobody is let in from there again. They can still be seen leaving a
    /// moment later: the message has to reach them first.
    pub fn kick(&mut self, app: &AppHandle, id: PeerId) -> Result<(), String> {
        if !self.is_host {
            return Err(gachi_lang::tr!("room.only_host_remove"));
        }
        let Some(p) = self.peers.get(&id) else {
            return Err(gachi_lang::tr!("room.already_left"));
        };
        let name = p.info.profile.name.clone();
        let addrs: Vec<std::net::IpAddr> = p
            .info
            .candidates
            .iter()
            .map(|a| a.ip())
            .chain(p.route.map(|a| a.ip()))
            .collect();
        for key in addrs.into_iter().filter_map(ban_key) {
            if !self.room_state.banned.contains(&key) {
                self.room_state.banned.push(key);
            }
        }
        // (the latest: a list that grew without end would not fit a room message)
        let over = self.room_state.banned.len().saturating_sub(MAX_BANNED);
        self.room_state.banned.drain(..over);
        self.broadcast(&PeerMsg::Kick { id });
        let first = !self.kicked.iter().any(|(k, _)| *k == id);
        if first {
            self.kicked.push((id, Instant::now()));
        }
        // the code's host key: every member has it (the next host takes the code over with
        // it), the one put out too, who could then take the code away from this room and
        // answer its newcomers. The server gives the code a new key (`Rekeyed` tells the
        // room, not the one put out); with the code off, the next opening gets a new one
        match &self.gate {
            Some(_) => self.rekey(),
            None => self.room_state.host_key = None,
        }
        self.broadcast_room_state();
        if first {
            notice(app, gachi_lang::tr!("room.removed_name_cant", name));
        }
        Ok(())
    }

    /// Peers silent for too long are treated as gone (their app probably crashed). Returns
    /// true if anyone was removed.
    pub fn drop_silent_peers(&mut self, app: &AppHandle) -> bool {
        // members put out: gone once the message has had time to reach them
        let due: Vec<PeerId> = self
            .kicked
            .iter()
            .filter(|(_, t)| t.elapsed() > KICK_LINGER)
            .map(|(id, _)| *id)
            .collect();
        if !due.is_empty() {
            self.kicked.retain(|(id, _)| !due.contains(id));
            for id in due {
                self.peer_gone(app, id, false);
            }
            return true;
        }
        // it is we who dropped out: the others are still there, playing. Taking them for
        // gone made us "host" of an empty room, and as host we took the room's code away
        // from the real one. Instead: come back in through the code, as anyone would.
        if self.cut_off {
            let waited = self
                .peers
                .values()
                .any(|p| p.lost_since.is_some_and(|t| t.elapsed() > GONE_AFTER));
            if waited && !self.rejoin_asked {
                self.rejoin_asked = true;
                tracing::warn!("still cut off: asking the UI to join the room again");
                // (its code now, which may not be the one we came in by)
                super::start::remember_seat(app, &self.room_state.code, self.net.token);
                let _ = app.emit(
                    "room-lost",
                    json!({ "code": self.room_state.code, "password": self.room_state.password }),
                );
            }
            return false;
        }
        let gone: Vec<(PeerId, String)> = self
            .peers
            .iter()
            .filter(|(_, p)| p.lost_since.is_some_and(|t| t.elapsed() > GONE_AFTER))
            .map(|(&id, p)| (id, p.info.profile.name.clone()))
            .collect();
        for (id, name) in &gone {
            notice(app, gachi_lang::tr!("room.name_didnt_respond", name));
            self.peer_gone(app, *id, true);
        }
        let never: Vec<(PeerId, String)> = self
            .peers
            .iter()
            .filter(|(_, p)| p.route.is_none() && p.added.elapsed() > NEVER_CAME)
            .map(|(&id, p)| (id, p.info.profile.name.clone()))
            .collect();
        for (id, name) in &never {
            tracing::warn!(id, "never connected: taken off the list");
            notice(app, gachi_lang::tr!("room.couldnt_connect_name", name));
            self.peer_gone(app, *id, true);
        }
        // a newcomer that gave up on reaching us, or a member gone silent: their seats as the
        // connection server counts them (so that the same PC is let through to us again)
        if self.is_host && self.gate.is_some() && self.seated_count() != self.told_seats {
            self.send_capacity();
        }
        !gone.is_empty() || !never.is_empty()
    }

    /// Host: the code has been on for `CODE_OPEN_FOR`: turn it off (as the switch in the room
    /// panel does) and say so. true if it was.
    pub fn close_old_code(&mut self, app: &AppHandle) -> bool {
        if !self.is_host
            || !self.room_state.open
            || !self.code_since.is_some_and(|t| t.elapsed() > CODE_OPEN_FOR)
        {
            return false;
        }
        self.code_since = None;
        if let Some(g) = self.gate.take() {
            g.send(ToWorker::Close); // forget the code right away
        }
        self.room_state.open = false;
        // (see `configure`: the next opening gets a new key)
        self.room_state.host_key = None;
        self.broadcast_room_state();
        let _ = app.emit("room", self.room_view());
        tracing::info!("the code was on for 12 hours: turned off");
        notice(app, gachi_lang::tr!("room.room_code_12"));
        true
    }

    /// People in the room, us included.
    pub fn member_count(&self) -> u8 {
        (self.peers.len() + 1).min(u8::MAX as usize) as u8
    }

    /// A new request for the code's connection (opening it, again or with a new code, or
    /// turning it off): an answer to one made before it is not taken (see `gate::install`).
    pub fn ask_gate(&mut self) -> GateTicket {
        self.gate_asks += 1;
        GateTicket {
            session: self.id,
            ask: self.gate_asks,
        }
    }

    /// Whether the answer to `t` is still wanted: the same room, no request made since, and
    /// we its host.
    pub fn wants_gate(&self, t: GateTicket) -> bool {
        gate_wanted(t, self.id, self.gate_asks, self.is_host && !self.cut_off)
    }

    /// People in the room, us included, as the connection server is to count them: not a
    /// seat that the same PC coming back is to find (see [`seat_freed`]).
    pub fn seated_count(&self) -> u8 {
        (seated(&self.peers) + 1).min(u8::MAX as usize) as u8
    }

    /// Host: tell the connection server how full we are (it turns newcomers away when full).
    pub(super) fn send_capacity(&mut self) {
        let members = self.seated_count();
        if let Some(g) = &self.gate {
            g.send(ToWorker::Capacity {
                max_peers: self.room_state.max_peers,
                members,
            });
            self.told_seats = members;
        }
    }

    /// Host: share the room state (members need it to take over as host).
    /// Not to members just put out (they are still here for a moment, see `KICK_LINGER`):
    /// the state holds the code's host key.
    pub fn broadcast_room_state(&self) {
        if self.is_host {
            let mut state = self.room_state.clone();
            // (how long the room has been open: see `RoomState::age_ms`)
            state.age_ms = Some(now_ms().saturating_sub(self.started_at));
            let bytes = PeerMsg::RoomState(fitting(state)).to_bytes();
            for &id in self
                .peers
                .keys()
                .filter(|id| !self.kicked.iter().any(|(k, _)| k == *id))
            {
                self.net.send_control(id, bytes.clone());
            }
            self.sync_lobby();
        }
    }

    /// Host with the code on: tells the connection server whether (and how) to show the
    /// room to people on the same network.
    pub fn sync_lobby(&self) {
        let (true, Some(gate)) = (self.is_host, &self.gate) else {
            return;
        };
        let lobby = self.show_nearby.then(|| gachi_proto::signal::Lobby {
            name: self.room_state.name.clone(),
            host: self.my_profile.name.clone(),
            lan: lan_prefix(),
            gw: gachi_net::router_key(),
            locked: self.room_state.password.is_some(),
        });
        gate.send(gachi_proto::signal::ToWorker::Lobby { lobby });
    }

    /// What a newcomer needs to know about us.
    pub(super) fn my_info(&self) -> PeerInfo {
        PeerInfo {
            id: self.me,
            profile: self.my_profile.clone(),
            is_host: self.is_host,
            candidates: self.my_candidates.clone(),
            token: self.net.token,
            key: Some(self.net.public_key),
            aes: gachi_net::crypto::aes_offered(),
            audio: Some(self.my_audio()),
            seats: gachi_proto::signal::ROOM_MAX,
            nat: Some(crate::diagnose::nat_kind(self.net.mapping, self.net.public)),
        }
    }

    /// The biggest this room can be made: what every member's version can take part in
    /// (versions up to 0.1.2 mix 8 others at most).
    pub fn room_cap(&self) -> u8 {
        self.peers
            .values()
            .map(|p| gachi_proto::signal::seats_of(p.info.seats))
            .min()
            .unwrap_or(gachi_proto::signal::ROOM_MAX)
            .min(gachi_proto::signal::ROOM_MAX)
    }

    /// Host: a sealed join request (passed on by the connection server). Opens it with our
    /// join key and the room password's key (`pw`: `joinseal::PasswordKeys` of this room),
    /// admits the newcomer, and seals the answer for it alone.
    pub fn admit_sealed(
        &mut self,
        app: &AppHandle,
        sj: &SealedJoin,
        pw: Option<&gachi_net::joinseal::PasswordKeys>,
    ) -> Admission {
        let reject = |kind, message: &str| Admission::Reject {
            kind,
            message: message.into(),
        };
        if !self.is_host || !self.room_state.open {
            return reject(ErrorKind::NotFound, "방을 찾을 수 없어요.");
        }
        // (as the connection server counts: a seat kept for one who may be this newcomer
        // coming back is looked at once the request is open, below)
        if self.seated_count() >= self.room_state.max_peers {
            return reject(ErrorKind::Full, "방이 가득 찼어요.");
        }
        let locked = self.room_state.password.is_some();
        if locked && !sj.pw {
            return reject(ErrorKind::PasswordRequired, "비밀번호가 있는 방이에요.");
        }
        let now = Instant::now();
        self.bad_tries.retain(|t| now - *t < BAD_TRIES_WINDOW);
        if self.bad_tries.len() >= BAD_TRIES_MAX {
            return reject(
                ErrorKind::RateLimited,
                "비밀번호가 여러 번 틀렸어요. 1분 뒤에 다시 시도해 주세요.",
            );
        }
        let (join, answer_key) = match open_join(&crate::gate::JOIN_KEY, sj, locked, pw) {
            Ok(opened) => opened,
            Err(no) => {
                if no.wrong_try {
                    self.bad_tries.push(now);
                    tracing::info!(tries = self.bad_tries.len(), "join with a wrong password");
                }
                return reject(no.kind, no.message);
            }
        };
        // a room opened for more than an older version can mix: it would hear only some
        if self.room_state.max_peers > gachi_proto::signal::seats_of(join.seats) {
            tracing::info!(
                room = self.room_state.max_peers,
                "join refused: the newcomer's version is too old for a room this big"
            );
            return reject(ErrorKind::Full, "이 방은 8명보다 크게 열려 있어서 gachi 새 버전이 필요해요. 업데이트한 뒤 다시 들어와 주세요.");
        }
        if join.candidates.iter().any(|a| self.is_banned(a.ip())) {
            tracing::info!("join refused: put out of this room before");
            return reject(ErrorKind::NotFound, "이 방에는 들어갈 수 없어요.");
        }
        // everyone here counts, but what this same PC left behind: its seat is its own again
        // (a join that reached nobody and gave up, a connection that dropped). Anyone else
        // waits for that seat to be let go
        let left_behind = ghosts_of(&self.peers, &join.candidates, join.back).len();
        if self.member_count() as usize - left_behind >= self.room_state.max_peers as usize {
            return reject(ErrorKind::Full, "방이 가득 찼어요.");
        }
        let welcome = self.admit(app, join);
        let sealed = answer_key.seal(&serde_json::to_vec(&welcome).expect("Welcome serializes"));
        Admission::Accept {
            welcome: SealedWelcome {
                sealed: gachi_proto::to_hex(&sealed),
            },
        }
    }

    /// Host: lets an (opened, checked) newcomer in: gives it an id and the member list, and
    /// introduces it to everyone.
    pub(super) fn admit(&mut self, app: &AppHandle, join: JoinRequest) -> Welcome {
        // the same PC back again while its old entry never got through to us, or went silent
        // (it could not tell us it left; or its app came back in after losing the room):
        // that entry is a ghost. It goes first, for everyone, so that the newcomer is not
        // told of itself as someone already here, nor shown twice
        for id in ghosts_of(&self.peers, &join.candidates, join.back) {
            tracing::info!(
                id,
                "the same PC came back in: its old entry (never connected, or silent) goes"
            );
            self.broadcast(&PeerMsg::Gone { id });
            self.peer_gone(app, id, true);
        }
        let taken: Vec<PeerId> = self.peers.keys().copied().chain([self.me]).collect();
        let id = next_peer_id(self.room_state.next_id, &taken);
        self.room_state.next_id = id.saturating_add(1);
        let newcomer = PeerInfo {
            id,
            profile: clip_profile(join.profile),
            is_host: false,
            candidates: clip_candidates(join.candidates),
            token: join.token,
            key: Some(join.key),
            aes: join.aes,
            audio: None,
            seats: join.seats,
            nat: join.nat,
        };
        // everyone already here (us first), for the newcomer to connect to
        let mut peers = vec![self.my_info()];
        peers.extend(self.peers.values().map(|p| PeerInfo {
            is_host: false,
            ..p.info.clone()
        }));
        let welcome = Welcome {
            you: id,
            room: RoomInfo {
                code: self.room_state.code.clone(),
                name: self.room_state.name.clone(),
                max_peers: self.room_state.max_peers,
                has_password: self.room_state.password.is_some(),
            },
            peers,
            kem: true,
        };
        // introduce the newcomer to the room, then add them ourselves
        self.broadcast(&PeerMsg::Introduce {
            peer: newcomer.clone(),
        });
        self.add_peer(newcomer);
        self.broadcast_room_state(); // next_id moved; the newcomer gets the state too
        self.send_capacity();
        if let Some(v) = self.view_of(id) {
            let _ = app.emit("peer-joined", json!({ "peer": v, "silent": false }));
        }
        let _ = app.emit("room", self.room_view());
        welcome
    }

    pub fn set_candidates(&mut self, id: PeerId, addrs: Vec<SocketAddr>, token: u32, key: PeerKey) {
        if let Some(p) = self.peers.get_mut(&id) {
            p.info.candidates = addrs.clone();
            p.info.token = token;
            p.info.key = Some(key.public);
            p.info.aes = key.aes;
            self.net.set_candidates(id, addrs, token, key);
        }
    }

    pub fn remove_peer(&mut self, id: PeerId) -> Option<PeerEntry> {
        self.net.remove_peer(id);
        if let Some(e) = self.engine.as_mut() {
            e.remove_peer(id);
        }
        self.peers.remove(&id)
    }

    pub fn all_connected(&self) -> bool {
        self.peers.values().all(|p| p.route.is_some())
    }
}
