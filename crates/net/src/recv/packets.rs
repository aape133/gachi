//! What arrives on the socket: a STUN server's answers, sealed packets (opened and
//! checked), and each kind of packet.

use super::*;

impl Receiver {
    pub(super) fn on_datagram(
        &mut self,
        data: &[u8],
        from: SocketAddr,
        plain: &mut [u8],
        frame: &mut Frame,
    ) {
        if self.on_stun_answer(data, from) {
            return;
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
                if let Some(inner) = self.open_sealed(sender, counter, aad, body, via, plain) {
                    self.on_packet(inner, via, frame);
                }
            }
            // the ML-KEM exchange is in the clear too (see `Pq`)
            Packet::KemOffer { .. } | Packet::KemAnswer { .. } => self.on_kem(packet, via),
            // hole punching stays in the clear (it only carries the signaling token)
            Packet::Punch { .. } | Packet::PunchAck { .. } => self.on_packet(packet, via, frame),
            // anything else unsealed (audio, pings, room messages) is not accepted
            _ => {}
        }
    }

    /// A STUN server's answer to a question of ours, if `data` is one (`true`: nothing more
    /// is to be done with it).
    pub(super) fn on_stun_answer(&mut self, data: &[u8], from: SocketAddr) -> bool {
        // the answer to "are we online?" (asked while a peer is silent)
        if let (Some(txid), Some(server)) = (self.probe, self.probe_to) {
            if let (true, Some(seen)) = (from == server, crate::stun::parse_response(data, &txid)) {
                self.probe = None;
                self.internet_at = Instant::now();
                // (only the server that told us our address can say that it is another
                // now: a router may show us to each server at a different one, see
                // `stun::Mapping`)
                if Some(from) == self.stun_server && self.public.is_some_and(|p| p != seen) {
                    tracing::warn!(
                        "our public address changed while peers went silent: the router moved us"
                    );
                    self.moved = true;
                    self.public = Some(seen);
                    self.announce_addresses(Some(seen));
                }
                return true;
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
                return true;
            }
        }
        false
    }

    /// Opens a sealed packet from `sender` into `plain` and checks it: it opens with the
    /// peer's keys, is new (no copy, no replay), and is of a kind that goes sealed, from the
    /// one who sealed it. The peer has then been heard from, at `via`. Gives what was inside.
    pub(super) fn open_sealed<'p>(
        &mut self,
        sender: PeerId,
        counter: u64,
        aad: &[u8],
        body: &[u8],
        via: SocketAddr,
        plain: &'p mut [u8],
    ) -> Option<Packet<'p>> {
        let p = self.peers.get_mut(&sender)?;
        let had = p.keys.is_some();
        let Some((n, older)) = open(p, counter, aad, body, plain) else {
            tracing::trace!(sender, "dropping packet that failed authentication");
            return None;
        };
        // from another address than the one we talk to this peer at: taken only if the way
        // there does not leave through a network adapter turned off (see `crate::adapters`)
        if p.route != Some(via) && !self.paths.allows(via) {
            return None;
        }
        if older {
            p.keys = p.classic.clone();
            p.stats.hybrid = false;
        }
        if !p.replay.accept(counter) {
            return None; // duplicate or replayed
        }
        let newest = p.replay.newest(counter);
        p.pq.confirmed = true;
        let plain: &'p [u8] = plain;
        let inner = audio::decode(&plain[..n]).ok()?;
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
            return None;
        }
        let now = Instant::now();
        p.last_heard = Some(now);
        self.internet_at = now;
        if p.route == Some(via) {
            p.route_heard = Some(now);
        }
        if p.lost_reported && !matches!(inner, Packet::Bye { .. }) {
            p.lost_reported = false;
            self.moved = false;
            let _ = self.events.send(NetEvent::PeerBack { id: sender });
        }
        // roaming: a packet only this peer could have sealed, the newest there is from
        // it, came from another address than the one we talk to it at. Who goes after
        // whom is settled between the two (see `roams`): with two ways between two
        // players, each going after the other had the routes trade places with every
        // packet, for as long as both played.
        let moved = !matches!(inner, Packet::Bye { .. })
            && p.route.is_some_and(|r| r != via)
            && newest
            && roams(p, self.cfg.my_id < sender, via, now);
        if moved {
            tracing::info!(sender, from = %crate::logaddr::opt(p.route), to = %crate::logaddr::Shown(via), "peer moved to a new address");
            self.set_route(sender, via);
        }
        if older {
            self.keys_made(sender, had);
        }
        Some(inner)
    }

    pub(super) fn on_packet(&mut self, packet: Packet<'_>, via: SocketAddr, frame: &mut Frame) {
        match packet {
            Packet::Audio {
                sender,
                header,
                payload,
            } => self.on_audio(sender, header, payload, via, frame),
            Packet::Punch { sender, token } => self.on_punch(sender, token, via),
            Packet::PunchAck { sender, token } => self.on_punch_ack(sender, token, via),
            Packet::Ping {
                sender,
                nonce,
                sent_us,
            } => self.on_ping(sender, nonce, sent_us, via),
            Packet::Pong {
                sender,
                sent_us,
                their_us,
                ..
            } => self.on_pong(sender, sent_us, their_us, via),
            Packet::Control {
                sender,
                seq,
                payload,
            } => self.on_control(sender, seq, payload, via),
            Packet::ControlAck { sender, seq } => {
                if let Some(p) = self.peers.get_mut(&sender) {
                    p.control.on_ack(seq);
                }
            }
            Packet::Bye { sender } => self.on_bye(sender),
            Packet::Sealed { .. } | Packet::KemOffer { .. } | Packet::KemAnswer { .. } => {}
        }
    }

    /// A packet of a peer's sound: decoded, and pushed to the peer's ring for the mixer.
    pub(super) fn on_audio(
        &mut self,
        sender: PeerId,
        header: audio::AudioHeader,
        payload: &[u8],
        via: SocketAddr,
        frame: &mut Frame,
    ) {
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

    pub(super) fn on_punch(&mut self, sender: PeerId, token: u32, via: SocketAddr) {
        let Some(p) = self.peers.get(&sender) else {
            return;
        };
        if p.token != Some(token) {
            return;
        }
        // through a network adapter turned off (see `crate::adapters`): not answered
        // either, so that the peer does not take this for a way to us
        if !self.paths.allows(via) {
            return;
        }
        let may_route = punch_may_route(p, via, self.cfg.my_id < sender, false);
        let mut out = [0u8; 32];
        let n = audio::encode_punch(&mut out, true, self.cfg.my_id, self.my_token);
        let _ = self.socket.send_to(&out[..n], via);
        // their packet reached us from `via`, so that address works for sending back
        if may_route {
            self.set_route(sender, via);
        }
    }

    pub(super) fn on_punch_ack(&mut self, sender: PeerId, token: u32, via: SocketAddr) {
        if self.peers.get(&sender).is_some_and(|p| {
            p.token == Some(token) && punch_may_route(p, via, self.cfg.my_id < sender, true)
        }) && self.paths.allows(via)
        {
            self.set_route(sender, via);
        }
    }

    pub(super) fn on_ping(&mut self, sender: PeerId, nonce: u32, sent_us: u64, via: SocketAddr) {
        if self
            .peers
            .get(&sender)
            .is_some_and(|p| p.route == Some(via))
        {
            let mut out = [0u8; 32];
            let n = audio::encode_pong(&mut out, self.cfg.my_id, nonce, sent_us, now_us());
            self.send_to_peer(via, sender, &out[..n]);
        }
    }

    /// The answer to a ping of ours: the round trip, and how far the peer's clock is from ours.
    pub(super) fn on_pong(&mut self, sender: PeerId, sent_us: u64, their_us: u64, via: SocketAddr) {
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
        let offset = p
            .clock
            .take(rtt_us)
            .then(|| their_us as i64 - (sent_us + rtt_us / 2) as i64);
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

    /// A room message from a peer (or a part of one).
    pub(super) fn on_control(&mut self, sender: PeerId, seq: u32, payload: &[u8], via: SocketAddr) {
        // always acknowledge (our earlier ack may have been lost)
        let mut out = [0u8; 32];
        let n = audio::encode_control_ack(&mut out, self.cfg.my_id, seq);
        self.send_to_peer(via, sender, &out[..n]);
        let Some(p) = self.peers.get_mut(&sender) else {
            return;
        };
        for data in p.control.on_data(seq, payload) {
            let _ = self.events.send(NetEvent::Control { id: sender, data });
        }
    }

    pub(super) fn on_bye(&mut self, sender: PeerId) {
        if let Some(p) = self.peers.get_mut(&sender) {
            if !p.lost_reported {
                p.lost_reported = true; // report the departure once
                tracing::info!(sender, "peer left");
                let _ = self.events.send(NetEvent::PeerLeft { id: sender });
            }
        }
    }
}

/// Opens a sealed packet with the peer's keys: how long what was inside is, and whether it
/// was the older keys that opened it. Those are tried while the keys are not settled with
/// this peer: a packet that opens with X25519's alone comes from a version before 0.11
/// (see `Pq`), and those are the keys then.
fn open(
    p: &Peer,
    counter: u64,
    aad: &[u8],
    body: &[u8],
    plain: &mut [u8],
) -> Option<(usize, bool)> {
    let opened = p
        .keys
        .as_ref()
        .and_then(|k| k.open(counter, aad, body, plain));
    let older = opened.is_none() && !(p.keys.is_some() && p.pq.confirmed);
    let opened = opened.or_else(|| {
        older
            .then(|| p.classic.as_ref()?.open(counter, aad, body, plain))
            .flatten()
    });
    Some((opened?, older))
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

/// Whether a punch packet (unencrypted, carries only the token the room knows) may set
/// this peer's route to `via`. Only while we have no working route: once the peer talks to
/// us sealed, only sealed packets move it (roaming). Otherwise anyone who saw the token
/// (on the path, or the connection server) could send punches and pull our audio away.
///
/// Also, right after connecting: a more direct path (`path_rank`) to one of the addresses the
/// room gave for this peer. That is no hijack: only the peer's own announced addresses.
/// It is taken by the one of the two who leads (`lead`: ours is the lower id), and on the
/// peer's answer to a knock of ours (`ack`): the answer says that the way carries both
/// directions, which a knock of the peer's own does not. The one who follows goes after it
/// with the first sealed packet from there (see `roams`). Each used to take it for itself,
/// and on a knock too: one that had moved alone sent its sound where it may not arrive,
/// and was brought back by the other's next packet, again and again.
fn punch_may_route(p: &Peer, via: SocketAddr, lead: bool, ack: bool) -> bool {
    match p.route {
        None => true,
        Some(r) if r == via => true,
        Some(r) if lead && ack && upgrades(p, r, via) => true,
        Some(_) => p.last_heard.is_none_or(|t| t.elapsed() > REPUNCH_AFTER),
    }
}

/// Whether the route to this peer moves to `via`, where its newest sealed packet came from
/// (another address than the route).
///
/// The one who follows (ours is the higher id) goes where the one who leads sends from, at
/// once. The one who leads keeps its way while that brings anything: the other comes over
/// within a round trip. It leaves it for an address the room never named for this peer
/// (that is no second way: the peer has moved, to another network or another port on its
/// router), and for any other once its own way has brought nothing for `ROAM_AFTER`.
fn roams(p: &Peer, lead: bool, via: SocketAddr, now: Instant) -> bool {
    !lead
        || !p.offered.contains(&via)
        || p.route_heard
            .is_none_or(|t| now.saturating_duration_since(t) > ROAM_AFTER)
}

/// `via` is one of the peer's announced addresses, more direct than the route `r`, and we
/// are still looking for better paths (shortly after connecting).
fn upgrades(p: &Peer, r: SocketAddr, via: SocketAddr) -> bool {
    p.connected_at
        .is_some_and(|t| t.elapsed() < UPGRADE_FOR + Duration::from_secs(1))
        && p.candidates.contains(&via)
        && path_rank(via) < path_rank(r)
}
