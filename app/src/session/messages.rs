//! What the others send us (chat, status, room changes) and what the network reports.

use super::*;

/// Chat messages taken from one member in `CHAT_WINDOW`: more than anyone types, and an
/// end to a member's app filling everybody's chat (and screen) as fast as it can send.
pub(super) const CHAT_MAX: u8 = 20;

pub(super) const CHAT_WINDOW: Duration = Duration::from_secs(10);

impl Session {
    /// Sends a room message to one peer (reliable, encrypted, peer to peer).
    pub fn send_to(&self, id: PeerId, msg: &PeerMsg) {
        self.net.send_control(id, msg.to_bytes());
    }

    /// Sends a room message to everyone in the room.
    pub fn broadcast(&self, msg: &PeerMsg) {
        let bytes = msg.to_bytes();
        for &id in self.peers.keys() {
            self.net.send_control(id, bytes.clone());
        }
    }

    pub fn send_chat(&self, text: &str) {
        let text = clip_chat(text);
        if !text.is_empty() {
            self.broadcast(&PeerMsg::Chat { text });
        }
    }

    pub(super) fn on_peer_status(&mut self, app: &AppHandle, id: PeerId, mut audio: AudioInfo) {
        // only rates sound cards run at, and a delay that is a number (else: not known)
        if !(8_000..=384_000).contains(&audio.sample_rate) {
            audio.sample_rate = 0;
        }
        if !audio.input_ms.is_finite() || !(0.0..=1000.0).contains(&audio.input_ms) {
            audio.input_ms = 0.0;
        }
        if let Some(p) = self.peers.get_mut(&id) {
            let changed = p.info.audio.map(|a| a.sample_rate) != Some(audio.sample_rate);
            if changed && audio.sample_rate != 0 && audio.sample_rate != self.sample_rate {
                notice(
                    app,
                    gachi_lang::tr!(
                        "room.name_runs_theirs",
                        name = p.info.profile.name,
                        theirs = audio.sample_rate,
                        ours = self.sample_rate
                    ),
                );
            }
            p.info.audio = Some(audio);
        }
        self.apply_peer_rate(id);
        let _ = app.emit(
            "stats",
            json!({ "peers": self.views(), "localMs": self.local_ms() }),
        );
    }

    pub(super) fn on_peer_profile(&mut self, app: &AppHandle, id: PeerId, profile: Profile) {
        // the same limits as when it joined (a peer's later changes are not trusted more)
        let profile = clip_profile(profile);
        if let Some(p) = self.peers.get_mut(&id) {
            self.rec_names
                .lock()
                .unwrap()
                .insert(id, track_label(&profile));
            p.info.profile = profile;
        }
        let _ = app.emit("room", self.room_view());
    }

    /// A room message from a peer (see `gachi_proto::peer`).
    pub(super) fn on_peer_msg(&mut self, app: &AppHandle, from: PeerId, msg: PeerMsg) {
        match msg {
            PeerMsg::Chat { text } => self.on_chat(app, from, text),
            PeerMsg::Profile { profile } => self.on_peer_profile(app, from, profile),
            PeerMsg::Status { audio, safety } => self.on_status(app, from, audio, safety),
            PeerMsg::RoomState(state) => self.on_room_state(app, from, state),
            PeerMsg::Introduce { peer } => self.on_introduce(app, from, peer),
            PeerMsg::LinkReport { raw_loss } => self.on_link_report(from, raw_loss),
            PeerMsg::Gone { id } => self.on_gone(app, from, id),
            PeerMsg::Kick { id } => self.on_kick(app, from, id),
            PeerMsg::Candidates { addrs } => self.on_candidates(from, addrs),
            PeerMsg::MetronomeRequest {
                on,
                bpm,
                beats,
                count_in,
            } => {
                if self.is_host {
                    self.set_room_metronome(app, on, bpm, beats, count_in, from);
                }
            }
            PeerMsg::Metronome {
                on,
                bpm,
                beats,
                start_us,
                by,
                count_in,
            } => {
                // only the host runs the room metronome
                if from != self.host_id() {
                    return;
                }
                // the host's numbers, within what our own controls allow (a broken or hostile
                // host must not be able to stop our sound with a NaN tempo)
                let bpm = if bpm.is_finite() {
                    bpm.clamp(30.0, 300.0)
                } else {
                    120.0
                };
                let beats = beats.clamp(1, 12);
                self.last_tempo = (bpm, beats);
                self.metronome = on.then_some(Metro {
                    bpm,
                    beats,
                    start_us,
                    owner: from,
                    local_us: None,
                    count_in: count_in.min(MAX_COUNT_IN),
                });
                self.apply_metronome();
                self.emit_metronome(app, on, by);
            }
        }
    }

    /// A chat line: shown, unless this person is sending more than a person types.
    fn on_chat(&mut self, app: &AppHandle, from: PeerId, text: String) {
        let Some(p) = self.peers.get_mut(&from) else {
            return;
        };
        if p.chats.0.elapsed() > CHAT_WINDOW {
            p.chats = (Instant::now(), 0);
        }
        p.chats.1 = p.chats.1.saturating_add(1);
        if p.chats.1 > CHAT_MAX {
            return;
        }
        let _ = app.emit(
            "chat",
            json!({ "from": from.to_string(), "text": clip_chat(&text) }),
        );
    }

    /// Its audio settings, and which safety code it shows.
    fn on_status(&mut self, app: &AppHandle, from: PeerId, audio: AudioInfo, safety: u8) {
        // (which safety code it shows: told with its first status)
        let told = self.peers.get(&from).map(|p| p.safety);
        if let Some(p) = self.peers.get_mut(&from) {
            p.safety = Some(safety);
        }
        self.on_peer_status(app, from, audio);
        if told != Some(Some(safety)) {
            let _ = app.emit("room", self.room_view());
        }
    }

    /// The room as the host has it now (name, code on or off, size, who is banned).
    fn on_room_state(&mut self, app: &AppHandle, from: PeerId, state: RoomState) {
        // only the host's word counts
        if from == self.host_id() {
            let was_open = self.room_state.open;
            self.room_state = clean_room_state(state, &self.room_state);
            // the room's own time (see `RoomState::age_ms`): ours from here on, also
            // to pass on if we become host
            if let Some(age) = self.room_state.age_ms.take() {
                let opened = now_ms().saturating_sub(age);
                if opened.abs_diff(self.started_at) > 1000 {
                    self.started_at = opened;
                }
            }
            if was_open != self.room_state.open {
                notice(
                    app,
                    if self.room_state.open {
                        gachi_lang::tr!("room.host_turned_room")
                    } else {
                        gachi_lang::tr!("room.host_turned_room_code")
                    },
                );
            }
            let _ = app.emit("room", self.room_view());
        }
    }

    /// The host tells us of a newcomer.
    fn on_introduce(&mut self, app: &AppHandle, from: PeerId, peer: PeerInfo) {
        if from == self.host_id() && peer.id != self.me {
            let id = peer.id;
            self.add_peer(peer);
            if let Some(v) = self.view_of(id) {
                let _ = app.emit("peer-joined", json!({ "peer": v, "silent": false }));
            }
            let _ = app.emit("room", self.room_view());
        }
    }

    /// The host tells us someone is gone.
    fn on_gone(&mut self, app: &AppHandle, from: PeerId, id: PeerId) {
        // (only the host's word, and only about someone we never got through to
        // either, or who went silent here too: one we hear from is plainly there)
        if from == self.host_id()
            && id != self.me
            && self
                .peers
                .get(&id)
                .is_some_and(|p| p.route.is_none() || p.lost_since.is_some())
        {
            self.peer_gone(app, id, false);
        }
    }

    /// The host puts someone out: us, or another.
    fn on_kick(&mut self, app: &AppHandle, from: PeerId, id: PeerId) {
        // only the host puts people out
        if from != self.host_id() {
            return;
        }
        if id == self.me {
            tracing::info!("put out of the room by the host");
            let _ = app.emit("kicked", json!({}));
        } else if let Some(p) = self.peers.get(&id) {
            notice(
                app,
                gachi_lang::tr!("room.host_removed_name", name = p.info.profile.name),
            );
            self.peer_gone(app, id, true);
        }
    }

    /// Someone has new addresses to be reached at.
    fn on_candidates(&mut self, from: PeerId, addrs: Vec<SocketAddr>) {
        // as many as when it joined, and of the same kind: we send a few packets to each
        let addrs = clip_candidates(addrs);
        if let Some(p) = self.peers.get(&from) {
            if let Some(key) = peer_key(&p.info) {
                let token = p.info.token;
                self.set_candidates(from, addrs, token, key);
            }
        }
    }

    /// Drains transport events. Returns true if anything changed.
    pub fn poll_net_events(&mut self, app: &AppHandle) -> bool {
        let mut changed = false;
        while let Some(ev) = self.net.try_event() {
            changed = true;
            match ev {
                NetEvent::Connected { id, addr } => self.on_connected(app, id, addr),
                NetEvent::PeerBack { id } => self.on_peer_back(app, id),
                NetEvent::Control { id, data } => match PeerMsg::from_bytes(&data) {
                    Some(msg) => self.on_peer_msg(app, id, msg),
                    None => tracing::warn!(id, "unreadable room message"),
                },
                NetEvent::PeerLeft { id } => self.peer_gone(app, id, true),
                NetEvent::PeerLost { id, online } => self.on_peer_lost(app, id, online),
                NetEvent::PunchFailed { id } => self.on_punch_failed(app, id),
                NetEvent::Candidates(addrs) => {
                    // e.g. the router opened a port for us: let everyone try the new address
                    self.my_candidates = addrs.clone();
                    self.broadcast(&PeerMsg::Candidates { addrs });
                }
            }
        }
        changed
    }

    /// A direct path to this person is found.
    fn on_connected(&mut self, app: &AppHandle, id: PeerId, addr: SocketAddr) {
        if let Some(p) = self.peers.get_mut(&id) {
            p.route = Some(addr);
        }
        // someone put out before, back from an address it did not own up to
        if self.is_host && self.is_banned(addr.ip()) {
            tracing::info!(id, "connected from a banned address: put out again");
            let _ = self.kick(app, id);
        }
        // the host brings a newcomer's metronome in step
        if let (true, Some(m)) = (self.is_host, self.metronome) {
            self.send_to(id, &self.metro_msg(&m, true, self.me));
        }
        self.tell_of_a_shared_port(app, id);
    }

    /// Someone behind our router is on the port we are on (the fixed port, at the same
    /// number on both PCs): one of the two is then hard to reach for people elsewhere.
    /// Said once in a room; nothing said it before.
    fn tell_of_a_shared_port(&mut self, app: &AppHandle, id: PeerId) {
        let Some(p) = self.peers.get(&id).filter(|_| !self.same_port_told) else {
            return;
        };
        let (mine, theirs) = (&self.my_candidates, &p.info.candidates);
        if let Some(port) = crate::diagnose::shared_port_behind_one_router(mine, theirs) {
            self.same_port_told = true;
            tracing::warn!(id, port, "someone behind our router uses the port we use");
            let name = &p.info.profile.name;
            notice(
                app,
                gachi_lang::tr!("room.same_port_one_router", name, port),
            );
        }
    }

    /// Someone who had gone silent is heard again.
    fn on_peer_back(&mut self, app: &AppHandle, id: PeerId) {
        if let Some(p) = self.peers.get_mut(&id) {
            if p.lost {
                p.lost = false;
                p.lost_since = None;
                p.lost_offline = false;
                notice(
                    app,
                    gachi_lang::tr!("room.name_connected_again", name = p.info.profile.name),
                );
            }
        }
        // back in the room: a host whose code connection dropped meanwhile reopens it
        if std::mem::take(&mut self.cut_off)
            && self.is_host
            && self.room_state.open
            && self.gate.is_none()
        {
            tauri::async_runtime::spawn(gate::take_over(app.clone(), self.id, None));
        }
    }

    /// Someone went silent (`online`: our own network is still up).
    fn on_peer_lost(&mut self, app: &AppHandle, id: PeerId, online: bool) {
        // keep them for a while: a network hiccup often heals (see `drop_silent_peers`)
        if let Some(p) = self.peers.get_mut(&id) {
            if !p.lost {
                p.lost = true;
                p.lost_since = Some(Instant::now());
                p.lost_offline = !online;
                if online {
                    notice(
                        app,
                        gachi_lang::tr!("room.lost_connection_name", name = p.info.profile.name),
                    );
                }
            }
        }
        let silent: Vec<(Instant, bool)> = self
            .peers
            .values()
            .filter_map(|p| Some((p.lost_since?, p.lost_offline)))
            .collect();
        if !self.cut_off && is_cut_off(self.peers.len(), &silent) {
            self.cut_off = true;
            tracing::warn!("everyone went silent at once: our own connection dropped");
            // (the internet itself may be fine: the router may have moved us)
            notice(app, gachi_lang::tr!("room.connection_dropped_waiting"));
        }
    }

    /// No direct path to this person: says why, from what both sides know.
    fn on_punch_failed(&mut self, app: &AppHandle, id: PeerId) {
        if let Some(text) = self.why_no_path(id) {
            notice(app, text);
        }
    }

    /// Why there is no direct path to this person, from what both sides know of their
    /// networks, and what helps.
    pub(super) fn why_no_path(&self, id: PeerId) -> Option<String> {
        let p = self.peers.get(&id)?;
        let me = crate::diagnose::Side::new(
            Some(crate::diagnose::nat_kind(self.net.mapping, self.net.public)),
            &self.my_candidates,
        );
        let them = crate::diagnose::Side::new(p.info.nat, &p.info.candidates);
        tracing::info!(id, mine = ?me.nat, theirs = ?them.nat, off = self.adapters_off.len(), "no direct path");
        let why = crate::diagnose::no_direct_path(&me, &them, &p.info.profile.name);
        // (a way there may be: through an adapter the settings leave out)
        Some(if self.adapters_off.is_empty() {
            why
        } else {
            format!("{why} {}", gachi_lang::tr!("direct.adapters_off"))
        })
    }
}
