//! What the app asks of the receive thread (`Ctl`): a peer added or removed, what the room
//! says of a peer (its addresses, its token, its key), goodbye.

use super::*;

impl Receiver {
    pub(super) fn handle_ctl(&mut self) {
        while let Ok(ctl) = self.ctl_rx.try_recv() {
            match ctl {
                Ctl::AddPeer { id, tx } => self.add_peer(id, tx),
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
                } => self.set_candidates(id, addrs, token, key),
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
                Ctl::SetRedundancy { id, on } => self.set_redundancy(id, on),
                Ctl::RemovePeer(id) => self.remove_peer(id),
                Ctl::Goodbye => {
                    self.say_bye();
                    self.done = true;
                    return;
                }
            }
        }
    }

    pub(super) fn add_peer(&mut self, id: PeerId, tx: rtrb::Producer<Frame>) {
        self.peers.insert(id, Peer::new(tx, self.cfg.sample_rate));
        self.stats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, PeerNetStats::default());
    }

    /// What the room says of a peer: the addresses it can be reached at, its token and its
    /// public key.
    pub(super) fn set_candidates(
        &mut self,
        id: PeerId,
        addrs: Vec<SocketAddr>,
        token: u32,
        key: crate::crypto::PeerKey,
    ) {
        let Some(p) = self.peers.get(&id) else {
            return;
        };
        let new_key = p.key != Some(key);
        let rekeyed = new_key && p.route.is_some();
        if new_key && !self.take_key(id, key) {
            return;
        }
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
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
        // (the audio thread no longer seals for it with the keys before)
        if rekeyed {
            self.publish_routes();
        }
    }

    /// A key for this peer that is not the one we had (its first, or another): the keys
    /// for talking to it are made, or taken up again (see `retired`). `false`: the key is
    /// not a valid one, and the peer is left without keys.
    pub(super) fn take_key(&mut self, id: PeerId, key: crate::crypto::PeerKey) -> bool {
        let Some(p) = self.peers.get_mut(&id) else {
            return false;
        };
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
        let Some(classic) = self.identity.session_with(self.cfg.my_id, id, &key) else {
            tracing::warn!(id, "peer sent an invalid public key; not connecting");
            return false;
        };
        let classic = Arc::new(classic);
        match self.retired.remove(&id) {
            // the same peer, same key, back again: same keys, counter goes on
            // (kept no longer than `RETIRED_KEEP`: the list is only
            // gone through when someone else leaves)
            Some((k, keys, replay, at, pq)) if k == key && at.elapsed() < RETIRED_KEEP => {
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
                    tracing::info!(id, cipher = classic.cipher().label(), "audio encryption");
                    p.keys = Some(classic.clone());
                }
            }
        }
        p.classic = Some(classic);
        p.stats.hybrid = p.keys.as_ref().is_some_and(|k| k.hybrid());
        p.key = Some(key);
        true
    }

    pub(super) fn set_redundancy(&mut self, id: PeerId, on: bool) {
        if let Some(p) = self.peers.get_mut(&id) {
            if p.redundant != on {
                p.redundant = on;
                tracing::info!(id, on, "sending this peer every packet twice (lossy link)");
                self.publish_routes();
            }
        }
    }

    pub(super) fn remove_peer(&mut self, id: PeerId) {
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

    /// Tells everyone we are leaving on purpose (twice, in case one is lost).
    pub(super) fn say_bye(&self) {
        let mut out = [0u8; 8];
        let n = audio::encode_bye(&mut out, self.cfg.my_id);
        for _ in 0..2 {
            for (&id, p) in &self.peers {
                if let Some(route) = p.route {
                    self.send_to_peer(route, id, &out[..n]);
                }
            }
        }
    }
}
