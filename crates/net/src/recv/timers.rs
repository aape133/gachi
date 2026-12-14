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

    /// Someone is silent: them, or us? A STUN server is asked meanwhile. Says whether we
    /// count as online.
    pub(super) fn ask_whether_online(&mut self, now: Instant) -> bool {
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
        self.stun_server.is_none() || now - self.internet_at < OFFLINE_AFTER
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
    pub(super) fn announce_addresses(&mut self, public: Option<SocketAddr>) {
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
        if now - p.last_punch >= PUNCH_EVERY {
            p.last_punch = now;
            let mut out = [0u8; 32];
            let n = audio::encode_punch(&mut out, false, me, self.my_token);
            for addr in &p.candidates {
                let _ = self.socket.send_to(&out[..n], *addr);
            }
        }
    }
}
