//! What the receive thread does by the clock. For each peer: room messages that are due,
//! silence, the ML-KEM offer, punching. For us: pings, and whether our own network changed.

use super::*;

impl Receiver {
    pub(super) fn timers(&mut self, now: Instant) {
        let online = self.ask_whether_online(now);
        let tick = Tick {
            socket: &self.socket,
            cfg: &self.cfg,
            events: &self.events,
            identity: &self.identity,
            my_token: self.my_token,
            now,
            online,
            moved: self.moved,
            ours_changed: self.repunch_all_until.is_some_and(|t| now < t),
        };
        for (&id, p) in self.peers.iter_mut() {
            tick.send_room_messages(p);
            tick.report_silence(id, p);
            tick.offer_kem(id, p);
            tick.knock_on_better_paths(p);
            if p.route.is_some() {
                tick.punch_again(p);
            } else {
                tick.punch(id, p);
            }
        }
        self.check_network(now);
        self.ping_everyone(now);
    }

    /// Someone is silent: them, or us? A STUN server is asked meanwhile: the one that told
    /// us our address, and the other one when the last question got no answer. A server
    /// that is down, or not reached from where we are, says nothing of our internet: with
    /// one alone to ask, its silence made a peer's silence ours ("offline"). Says whether we
    /// count as online.
    pub(super) fn ask_whether_online(&mut self, now: Instant) -> bool {
        let silent = self
            .peers
            .values()
            .any(|p| p.route.is_some() && p.last_heard.is_some_and(|h| now - h > PROBE_AFTER));
        // (a server the system reaches through a network adapter turned off is not asked:
        // as with none to ask)
        let servers = [
            self.stun_server.filter(|s| self.paths.allows(*s)),
            self.stun_spare.filter(|s| self.paths.allows(*s)),
        ];
        let answered = self.probe.is_none();
        let to = next_probe(servers, self.probe_to, answered);
        // (no answer from the one asked last: the other is asked sooner, before a second
        // silence would count against us)
        let wait = match (answered, to != self.probe_to) {
            (false, true) => STUN_WAIT,
            _ => PROBE_EVERY,
        };
        if let (true, Some(server)) = (silent && now - self.last_probe >= wait, to) {
            let txid: [u8; 12] = rand::random();
            let _ = self.socket.send_to(&crate::stun::request(&txid), server);
            self.probe = Some(txid);
            self.probe_to = Some(server);
            self.last_probe = now;
        }
        // (no server to ask: we cannot tell, and say "online" as before)
        servers == [None, None] || now - self.internet_at < OFFLINE_AFTER
    }

    pub(super) fn ping_everyone(&mut self, now: Instant) {
        if now - self.last_ping >= PING_EVERY {
            self.last_ping = now;
            self.ping_nonce = self.ping_nonce.wrapping_add(1);
            let mut out = [0u8; 32];
            let n = audio::encode_ping(&mut out, self.cfg.my_id, self.ping_nonce, now_us());
            for (&id, p) in &self.peers {
                if let Some(route) = p.route {
                    self.send_to_peer(route, id, &out[..n]);
                }
            }
        }
    }

    /// Our own network changed (another Wi-Fi, a cable plugged in, a new IP): ask STUN for
    /// our new public address, tell the room our new addresses, and punch everyone again.
    pub(super) fn check_network(&mut self, now: Instant) {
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
        let failed = self.send_failed.load(Ordering::Relaxed);
        if failed > self.send_failed_told {
            tracing::warn!(
                packets = failed - self.send_failed_told,
                "audio not sent: the system's queue toward the network was full (more sent than the link carries, or it stalled), or there was no network"
            );
            self.send_failed_told = failed;
        }
        let lan = crate::lan_ip_now();
        let changed = lan.is_some() && lan != self.last_lan;
        // the system's routes may not be what they were (a VPN came up): is every peer
        // still reached through an adapter in use?
        let mut around = false;
        if self.paths.any_off() {
            self.recheck_paths(changed);
            // (the system's way out turned off: the address of the adapter we go out
            // through in its place, which changes without the system's own doing so)
            let instead = self.lan_around();
            around = instead != self.lan_instead;
            self.lan_instead = instead;
            if around && !changed {
                tracing::info!(old_lan = %crate::logaddr::opt_ip(self.last_lan), from = %crate::logaddr::opt_ip(instead), "the adapter we go out through in place of the system's own changed");
                self.recheck_paths(true);
            }
        } else {
            self.lan_instead = None;
        }
        if !changed && !around {
            return;
        }
        if changed {
            tracing::info!(old = %crate::logaddr::opt_ip(self.last_lan), new = %crate::logaddr::opt_ip(lan), "our network changed");
            self.last_lan = lan;
        }
        self.want_router_port();
        self.repunch_all_until = Some(now + REPUNCH_FOR);
        self.ask_public_and_announce(now);
    }

    /// Where the router's mapping of our port is to lead now: our address on its
    /// network, unless that is a public one (no router) or one of an adapter turned off
    /// (nothing is asked of its router). Another than before: the mapping's thread takes
    /// the old one out and asks the router there now (see `upnp::RouterPort`), and what
    /// was mapped is not ours to tell any more. A room that changed networks used to keep
    /// its port on the router it had left, and had none on the new one.
    pub(super) fn want_router_port(&mut self) {
        let want = self
            .last_lan
            .filter(|ip| self.paths.tells(*ip) && crate::behind_router(*ip));
        if self.router_lan.get() != want {
            self.router_lan.set(want);
            self.router = None;
        }
    }

    /// Our address on the network of the adapter we go out through in place of the
    /// system's own, that one being turned off (see `crate::adapters`). `None`: we go out
    /// as the system has it, or not at all.
    pub(super) fn lan_around(&mut self) -> Option<IpAddr> {
        if self.last_lan.is_some_and(|ip| self.paths.tells(ip)) {
            return None;
        }
        (self.paths.instead(crate::adapters::out_v4())).filter(|ip| ip.is_ipv4())
    }

    /// Our addresses may not be what the room was told: asks a STUN server for the public
    /// one, and tells the room when it answers (or does not: see `STUN_WAIT`). With no
    /// server to ask, or only through a network adapter turned off: told at once, without
    /// a public one.
    pub(super) fn ask_public_and_announce(&mut self, now: Instant) {
        match self.stun_server.filter(|s| self.paths.allows(*s)) {
            Some(server) => {
                let txid: [u8; 12] = rand::random();
                let _ = self.socket.send_to(&crate::stun::request(&txid), server);
                self.stun_pending = Some((txid, now));
            }
            None => self.announce_addresses(None),
        }
    }

    /// The adapters turned off, or the system's routes, may not be what they were (see
    /// `crate::adapters`). A peer whose path now leaves through an adapter turned off is no
    /// longer talked to there: it is looked for at its other addresses, like one not
    /// connected yet (and goes silent, and is reported so, if there is none). With `all`,
    /// the addresses every peer is punched at are picked afresh as well.
    pub(super) fn recheck_paths(&mut self, all: bool) {
        self.paths.forget();
        let now = Instant::now();
        let mut gone = false;
        for (&id, p) in self.peers.iter_mut() {
            let barred = p.route.is_some_and(|r| !self.paths.allows(r));
            if all || barred {
                let may = self.paths.allowed(&p.offered);
                // (not connected, and other addresses to try than before: from the start)
                if p.route.is_none() && p.token.is_some() && may != p.candidates {
                    p.punch_started = Some(now);
                    p.failed = false;
                }
                p.candidates = may;
            }
            if barred {
                tracing::info!(
                    id,
                    "the path to this peer leaves through a network adapter turned off: looking for another"
                );
                p.route = None;
                p.route_heard = None;
                p.connected_at = None;
                // (another path, when one is found: its round trips are its own)
                p.clock = ClockEstimate::default();
                p.punch_started = Some(now);
                p.failed = false;
                gone = true;
            }
        }
        if gone {
            self.publish_routes();
        }
    }

    /// Our addresses now (LAN, public from STUN if known, global IPv6) → the room.
    pub(super) fn announce_addresses(&mut self, public: Option<SocketAddr>) {
        let port = self.socket.port();
        // (one look at the adapters: the other ones' addresses, and those of the ones
        // turned off as they are now)
        let cards = self.paths.read();
        if self.paths.set_cards(&cards) {
            self.recheck_paths(true);
        }
        self.want_router_port();
        // (the system's own address on the network, or the one of the adapter we go out
        // through in its place)
        self.lan_instead = self.lan_around();
        let lan = (self.last_lan.filter(|ip| self.paths.tells(*ip))).or(self.lan_instead);
        let mut addrs: Vec<SocketAddr> = lan
            .map(|ip| SocketAddr::new(ip, port))
            .into_iter()
            .collect();
        addrs.extend(
            crate::adapters::others(&cards, lan.or(self.last_lan), self.paths.off())
                .into_iter()
                .map(|ip| SocketAddr::new(ip.into(), port)),
        );
        addrs.extend(public);
        if self.socket.is_dual_stack() {
            addrs.extend(
                crate::global_ipv6_in_use(&mut self.paths)
                    .map(|ip| SocketAddr::new(ip.into(), port)),
            );
        }
        addrs.dedup();
        // (the port the router maps for us: told with the others for as long as it leads
        // to us. It used to be left out of every list after the first)
        if let Some(mapped) = self.router.filter(|m| !addrs.contains(m)) {
            addrs.push(mapped);
        }
        tracing::info!(addrs = %crate::logaddr::list(&addrs), "announcing our new addresses");
        self.told.clone_from(&addrs);
        let _ = self.events.send(NetEvent::Candidates(addrs));
    }
}

/// How often a peer not connected yet is punched, once that has been `tried` for so long.
fn punch_every(tried: Duration) -> Duration {
    if tried < PUNCH_FAST_FOR {
        PUNCH_EVERY
    } else {
        PUNCH_SLOWLY_EVERY
    }
}

/// Which of the STUN `servers` is asked next whether we are online: the one asked `last`
/// if it answered, else the other one (and the same again when there is no other).
fn next_probe(
    servers: [Option<SocketAddr>; 2],
    last: Option<SocketAddr>,
    answered: bool,
) -> Option<SocketAddr> {
    let mut all = servers.into_iter().flatten();
    match last.filter(|l| servers.contains(&Some(*l))) {
        Some(last) if answered => Some(last),
        Some(last) => all.find(|s| *s != last).or(Some(last)),
        None => all.next(),
    }
}

/// What the timers of one peer need of the receiver, for one look at them (at `now`).
struct Tick<'a> {
    socket: &'a Sock,
    cfg: &'a NetConfig,
    events: &'a mpsc::Sender<NetEvent>,
    identity: &'a Identity,
    my_token: u32,
    now: Instant,
    /// see `Receiver::ask_whether_online`
    online: bool,
    /// see `Receiver::moved`
    moved: bool,
    /// our own network changed a moment ago (see `Receiver::repunch_all_until`)
    ours_changed: bool,
}

impl Tick<'_> {
    /// Room messages: (re)sends what is due. Not to a peer gone silent: they wait (none is
    /// given up on, see `ControlChannel::send_due`) and go once it is heard again, in order.
    fn send_room_messages(&self, p: &mut Peer) {
        let (me, now) = (self.cfg.my_id, self.now);
        let heard = p.last_heard.is_some_and(|h| now - h < REPUNCH_AFTER);
        if let (Some(route), Some(keys), false, true) =
            (p.route, p.keys.as_ref(), p.control.idle(), heard)
        {
            let mut buf = [0u8; MAX_INNER];
            p.control.send_due(now, |seq, data| {
                let n = audio::encode_control(&mut buf, me, seq, data);
                send_sealed(self.socket, self.cfg, keys, route, &buf[..n]);
            });
        }
    }

    /// Silent for too long: gone without saying bye (crash, network loss).
    fn report_silence(&self, id: PeerId, p: &mut Peer) {
        let now = self.now;
        if let (Some(heard), false) = (p.last_heard, p.lost_reported) {
            if now - heard > self.cfg.peer_timeout {
                p.lost_reported = true;
                // (our address moved: as good as offline for this peer)
                let online = self.online && !self.moved;
                tracing::warn!(id, online, moved = self.moved, "peer went silent");
                let _ = self.events.send(NetEvent::PeerLost { id, online });
            }
        }
    }

    /// The ML-KEM offer, ours to make to a lower id (see `Pq`): until its first packet
    /// opens with the keys made from the answer, and again while it is silent (it may have
    /// forgotten them). Not to a peer on an older version.
    fn offer_kem(&self, id: PeerId, p: &mut Peer) {
        let (me, now) = (self.cfg.my_id, self.now);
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
    }

    /// Just connected over a roundabout path (hairpin through the router, NAT'd IPv4):
    /// keeps knocking on the peer's more direct addresses for a moment.
    fn knock_on_better_paths(&self, p: &mut Peer) {
        let (me, now) = (self.cfg.my_id, self.now);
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
                    let mut out = [0u8; 32];
                    let n = audio::encode_punch(&mut out, false, me, self.my_token);
                    for addr in better {
                        let _ = self.socket.send_to(&out[..n], addr);
                    }
                }
            }
        }
    }

    /// Connected but silent (an address changed somewhere, ours or theirs): punches the
    /// peer's addresses again; a punch that gets through moves the route there.
    fn punch_again(&self, p: &mut Peer) {
        let (me, now) = (self.cfg.my_id, self.now);
        let silent = p.last_heard.is_some_and(|h| now - h > REPUNCH_AFTER);
        if (silent || self.ours_changed) && now - p.last_repunch >= REPUNCH_EVERY {
            p.last_repunch = now;
            let mut out = [0u8; 32];
            let n = audio::encode_punch(&mut out, false, me, self.my_token);
            for addr in p.candidates.iter().chain(p.route.as_ref()) {
                let _ = self.socket.send_to(&out[..n], *addr);
            }
        }
    }

    /// Not connected yet: punches toward the peer's addresses, until the time for it is up.
    fn punch(&self, id: PeerId, p: &mut Peer) {
        let (me, now) = (self.cfg.my_id, self.now);
        let Some(started) = p.punch_started else {
            return;
        };
        if p.failed {
            return;
        }
        if now - started > self.cfg.punch_timeout {
            // no relay: these two networks cannot reach each other directly
            p.punch_started = None;
            p.failed = true;
            tracing::warn!(id, "hole punching failed");
            let _ = self.events.send(NetEvent::PunchFailed { id });
            return;
        }
        if now - p.last_punch >= punch_every(now - started) {
            p.last_punch = now;
            let mut out = [0u8; 32];
            let n = audio::encode_punch(&mut out, false, me, self.my_token);
            for addr in &p.candidates {
                let _ = self.socket.send_to(&out[..n], *addr);
            }
        }
    }
}

#[cfg(test)]
mod probe_tests {
    use super::*;

    #[test]
    fn the_other_stun_server_is_asked_when_one_is_silent() {
        let at = |s: &str| s.parse::<SocketAddr>().ok();
        let (first, other) = (at("203.0.113.1:3478"), at("198.51.100.1:19302"));
        let both = [first, other];
        assert_eq!(next_probe(both, None, true), first, "the one that told us");
        assert_eq!(
            next_probe(both, first, true),
            first,
            "it answers: asked again"
        );
        assert_eq!(
            next_probe(both, first, false),
            other,
            "silent: the other one"
        );
        assert_eq!(
            next_probe(both, other, true),
            other,
            "kept while it answers"
        );
        assert_eq!(next_probe(both, other, false), first, "and back");
        // one server alone: asked again whatever it does; none: nobody to ask
        assert_eq!(next_probe([first, None], first, false), first);
        assert_eq!(
            next_probe([None, other], first, true),
            other,
            "the first not allowed"
        );
        assert_eq!(next_probe([None, None], first, false), None);
    }
}
