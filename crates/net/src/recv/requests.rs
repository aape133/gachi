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
                Ctl::Adapters { off, ips, on } => self.set_adapters(off, ips, on),
                Ctl::RouterPort { lan, public } => self.router_port_mapped(lan, public),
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
        // (whatever it says: we send only where one PC can be)
        let addrs: Vec<SocketAddr> = (addrs.into_iter())
            .filter(|a| crate::may_be_a_peer(*a))
            .collect();
        let changed = p.offered != addrs;
        p.candidates = self.paths.allowed(&addrs);
        p.offered = addrs;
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

    /// The network adapters turned off in the settings, and their addresses now (see
    /// `crate::adapters`): the same as before, or changed (in the settings, or one of them
    /// came up or went). Changed: the peers' paths are looked at again, and with another
    /// list of adapters, the room is told which of our addresses are left.
    pub(super) fn set_adapters(
        &mut self,
        off: Vec<String>,
        ips: Vec<IpAddr>,
        on: Vec<crate::adapters::InUse>,
    ) {
        let other_list = self.paths.off() != off;
        if !self.paths.set(off, ips, on) {
            return;
        }
        tracing::info!(
            off = self.paths.off().len(),
            here = self.paths.any_off(),
            "network adapters turned off"
        );
        self.recheck_paths(true);
        self.want_router_port();
        if other_list {
            self.ask_public_and_announce(Instant::now());
        }
    }

    /// The router maps our port, asked while our address on its network was `lan`: the
    /// room is told the public address it leads from, with the ones it has. Not one asked
    /// for on a network we have left since: that leads to an address no longer ours.
    pub(super) fn router_port_mapped(&mut self, lan: IpAddr, public: SocketAddr) {
        if self.router_lan.get() != Some(lan) {
            return;
        }
        self.router = Some(public);
        if !self.told.contains(&public) {
            self.told.push(public);
            let _ = self.events.send(NetEvent::Candidates(self.told.clone()));
        }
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

#[cfg(test)]
mod candidate_tests {
    use super::super::router_tests::receiver;
    use super::*;

    /// Of the addresses a peer says it is at, we knock where one PC can be and nowhere
    /// else. (All of them were knocked at: a member could have the room send to the
    /// devices on each member's own network that listen to a multicast address.)
    #[test]
    fn a_peer_is_looked_for_only_where_one_pc_can_be() {
        let (mut r, _lan, _events) = receiver(&[]);
        let (tx, _rx) = rtrb::RingBuffer::new(8);
        r.add_peer(2, tx);
        let at = |s: &str| -> SocketAddr { s.parse().unwrap() };
        let real = [
            at("203.0.113.9:40000"),
            at("192.168.0.20:40000"),
            at("100.72.1.20:40000"),
            at("127.0.0.1:40000"),
            at("[2001:db8::9]:40000"),
            at("[fd00::9]:40000"),
        ];
        let not_one = [
            at("239.255.255.250:1900"),
            at("224.0.0.251:5353"),
            at("255.255.255.255:40000"),
            at("0.0.0.0:40000"),
            at("203.0.113.9:0"),
            at("[ff02::1]:40000"),
            at("[ff02::fb]:5353"),
            at("[::]:40000"),
            at("[::ffff:224.0.0.251]:5353"),
            at("[::ffff:255.255.255.255]:40000"),
        ];
        for a in real {
            assert!(crate::may_be_a_peer(a), "{a}");
        }
        for a in not_one {
            assert!(!crate::may_be_a_peer(a), "{a}");
        }
        // told in between each other, as a member would hide them
        let told: Vec<SocketAddr> = (not_one.iter().zip(real.iter().cycle()))
            .flat_map(|(n, r)| [*n, *r])
            .collect();
        let other = Identity::generate();
        let key = crate::crypto::PeerKey {
            public: other.public,
            aes: true,
        };
        r.set_candidates(2, told, 7, key);
        let p = &r.peers[&2];
        assert!(!p.candidates.is_empty());
        for a in &p.candidates {
            assert!(real.contains(a), "knocking at {a}");
        }
        for a in &p.offered {
            assert!(real.contains(a), "kept {a}");
        }
    }
}
