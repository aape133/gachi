//! The ML-KEM exchange with a peer (see `Pq`), and what follows once its keys are made.

use super::*;

impl Receiver {
    /// The peer's keys were just made or replaced (`had`: there were keys before): the
    /// audio thread gets them, and the app hears of the peer if this is what it waited for.
    pub(super) fn keys_made(&mut self, id: PeerId, had: bool) {
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        // (its first keys: the way is listened on from here, nothing sealed came before)
        if !had && p.route.is_some() {
            p.route_heard = Some(Instant::now());
        }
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
    pub(super) fn on_kem(&mut self, packet: Packet<'_>, via: SocketAddr) {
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
        // (through a network adapter turned off: see `crate::adapters`)
        if !self.paths.allows(via) {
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
        let digest = crate::crypto::sha256(body);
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
}
