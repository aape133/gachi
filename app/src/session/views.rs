//! What the UI is shown: each person's row, the room, the meters; and the stats log.

use super::*;

impl Session {
    pub fn apply_self(&self, ui: &SelfUi) {
        set_self_params(&self.own, ui);
    }

    pub fn apply_peer(p: &PeerEntry) {
        let Some(h) = &p.handle else { return };
        let params = &h.params;
        params.gain.store(db_to_gain(p.ui.volume_db));
        params.pan.store(p.ui.pan / 100.0);
        params.mute.store(p.ui.mute, Ordering::Relaxed);
        params.solo.store(p.ui.solo, Ordering::Relaxed);
        params.rec.store(p.ui.rec, Ordering::Relaxed);
    }

    /// Every 2 s: the figures, taken for the log's summary (see `statlog`); with `full`
    /// (the full log) written as well: our audio as the driver really runs it, and per peer
    /// what the latency display is made of (to check the numbers against reality).
    pub(super) fn take_stats(&mut self, full: bool) {
        let now = Instant::now();
        if let Some(e) = &self.engine {
            // how long our callbacks take against the time one buffer lasts, and how evenly
            // the driver calls them (µs, these 2 s)
            let (li, lo) = (e.input_cb.load.take(), e.output_cb.load.take());
            let frames = e.output_cb.range().map_or(self.buffer_size, |(_, max)| max);
            let budget_us = frames as f64 * 1e6 / e.info.sample_rate.max(1) as f64;
            let worst = |a: f32, b: f32| a.max(b);
            self.stat_log.add_self(statlog::SelfSample {
                p99_us: worst(li.p99_us, lo.p99_us),
                max_us: worst(li.max_us, lo.max_us),
                budget_us: budget_us as f32,
            });
            if full {
                let fmt =
                    |r: Option<(u32, u32)>| r.map_or("-".to_string(), |(a, b)| format!("{a}..{b}"));
                let show = |w: gachi_engine::LoadWindow| {
                    format!(
                        "{:.0}/{:.0}/{:.0}/{:.0} gap {:.0}..{:.0}",
                        w.p50_us, w.p99_us, w.p999_us, w.max_us, w.gap_min_us, w.gap_max_us
                    )
                };
                tracing::info!(
                    target: "gachi::stats",
                    "self rate={} buf_reported={:?} buf_used={} cb_frames={}/{} load_us(p50/p99/p99.9/max) in={} out={} budget={budget_us:.0} calls={}/{} peers={}",
                    e.info.sample_rate,
                    e.info.buffer_size,
                    self.buffer_size,
                    fmt(e.input_cb.range()),
                    fmt(e.output_cb.range()),
                    show(li),
                    show(lo),
                    li.count,
                    lo.count,
                    self.peers.len()
                );
            }
        }
        let ids: Vec<PeerId> = self.peers.keys().copied().collect();
        self.stat_log.forget(|id| ids.contains(&id));
        for id in ids {
            let Some(p) = self.peers.get(&id) else {
                continue;
            };
            let Some(v) = self.view_of(id) else { continue };
            let st = self.net.stats(id).unwrap_or_default();
            let jb = p.handle.as_ref().map(|h| {
                use std::sync::atomic::Ordering::Relaxed;
                (
                    h.stats.depth.load(Relaxed),
                    h.stats.target.load(Relaxed),
                    h.stats.underruns.load(Relaxed),
                    h.stats.concealed.load(Relaxed),
                    h.stats.late.load(Relaxed),
                    h.stats.drift_ppm.load(Relaxed),
                    h.stats.fill_centi.load(Relaxed) as f32 / 100.0,
                )
            });
            let route = p.route.map_or("-", |a| gachi_net::logaddr::kind(a.ip()));
            let sample = statlog::PeerSample {
                total_ms: v.total,
                rtt_ms: st.rtt_ms,
                spread_ms: st.spread_ms,
                loss_pct: st.loss_pct,
                underruns: jb.map_or(0, |j| j.2),
                concealed: jb.map_or(0, |j| j.3),
                late: jb.map_or(0, |j| j.4),
                route,
                lost: p.lost,
            };
            // (once without the full log: when there is a route and a round trip, what the
            // connection is made of)
            let detail =
                full || (st.rtt_ms.is_some() && p.route.is_some() && self.stat_log.first_look(id));
            if detail {
                let b = &v.breakdown;
                tracing::info!(
                    target: "gachi::stats",
                    "peer id={id} route={} lost={} link={} their_in_ms={:?} their_rate={:?} rtt={:.2} jitter={:.2} spread={:.2} spread_p={:.2} loss={:.1}% raw_loss={:.1}% copies={} \
                     target={} (auto {}) jb(depth,target,underruns,concealed,late,drift_ppm,fill)={:?} \
                     shown total={:.1} in={:.1} net={:.2} jit={:.1} out={:.1}",
                    gachi_net::logaddr::opt(p.route),
                    p.lost,
                    v.conn.link,
                    p.info.audio.map(|a| a.input_ms),
                    p.info.audio.map(|a| a.sample_rate),
                    st.rtt_ms.unwrap_or(-1.0),
                    st.jitter_ms,
                    st.spread_ms,
                    st.spread_p_ms,
                    st.loss_pct,
                    st.raw_loss_pct,
                    p.copies_since.is_some(),
                    v.packets,
                    v.auto_packets,
                    jb,
                    v.total,
                    b.in_buf,
                    b.net,
                    b.jitter,
                    b.out_buf
                );
            }
            for told in self.stat_log.add_peer(id, sample, now) {
                match told {
                    statlog::Told::Trouble {
                        id,
                        underruns,
                        concealed,
                        loss_pct,
                    } => tracing::info!(
                        target: "gachi::summary",
                        "peer id={id} heard: dropouts={underruns} concealed={concealed} loss={loss_pct:.1}% rtt={:.1} spread={:.1} delay={:.1}",
                        st.rtt_ms.unwrap_or(-1.0),
                        st.spread_ms,
                        v.total
                    ),
                    statlog::Told::Route { id, was, now } => tracing::info!(
                        target: "gachi::summary",
                        "peer id={id} route now {now} (was {was})"
                    ),
                }
            }
        }
        if self.stat_log.due(now) {
            for line in self.stat_log.summary(now) {
                tracing::info!(target: "gachi::summary", "{line}");
            }
        }
    }

    pub fn view_of(&self, id: PeerId) -> Option<PeerView> {
        let p = self.peers.get(&id)?;
        let st = self.net.stats(id).unwrap_or_default();
        let pm = self.peer_packet_ms(&st);
        let auto = to_packets(p.auto_ms, pm);
        let packets = self.packets_for(p, pm);
        let frame_ms = |n: u32| n as f32 / self.sample_rate as f32 * 1000.0;
        let (my_in, my_out) = self.device_latency();
        let out_cb_ms = self.real_buffers().1 as f32 / self.sample_rate as f32 * 1000.0;
        // How long their sound waits here is not the target alone. Our output takes a block
        // at once, and the sound read into it plays on through it: on average half our block
        // more. Their sound came a delivery at once (their block), its last part captured
        // last: on average half their block less. With blocks alike the two cancel; theirs
        // at 64 and ours at 256 showed 2 ms less than the delay (`examples/shown_delay.rs`).
        // Their block as their packets arrive; their packet until that is known.
        let delivery_us = p
            .handle
            .as_ref()
            .map_or(0, |h| h.stats.delivery_us.load(Ordering::Relaxed));
        let theirs_ms = if delivery_us > 0 {
            delivery_us as f32 / 1000.0
        } else {
            pm
        };
        let blocks_ms = (out_cb_ms - theirs_ms) / 2.0;
        let waiting = p.waiting.unwrap_or(packets);
        let breakdown = Breakdown {
            // their input once they've told us, else assume it matches ours. A packet leaves
            // when it is full: with packets longer than their callbacks, the first sound in
            // one waits the whole packet
            in_buf: p
                .info
                .audio
                .map(|a| a.input_ms)
                .unwrap_or_else(|| frame_ms(my_in))
                .max(pm),
            net: st.rtt_ms.map(|r| r / 2.0).unwrap_or(0.0),
            // (of what waits, where that is not the target: see `shown_waiting`)
            jitter: (waiting * pm + blocks_ms).max(0.0),
            out_buf: frame_ms(my_out),
        };
        // the buffer a wired link would need, for the Wi-Fi tip (wired links measured
        // ~1.5 ms of spread in our tests), counted as the jitter part is: with what waits
        // now off the target by as much there (the tip is of the two targets)
        let wired = to_packets(auto_target_ms(WIRED_SPREAD_MS, 0.0, pm, out_cb_ms), pm);
        let jitter_if_wired = ((wired + waiting - packets) * pm + blocks_ms).max(0.0);
        Some(PeerView {
            id: id.to_string(),
            name: p.info.profile.name.clone(),
            instrument: p.info.profile.instrument.clone(),
            // the colour they picked (older versions: one made from the id)
            hue: p
                .info
                .profile
                .color
                .and_then(|c| gachi_proto::signal::COLOR_HUES.get(c as usize))
                .map_or((id as u32 * 67) % 360, |h| *h as u32),
            is_host: p.info.is_host,
            connected: p.route.is_some() && !p.lost,
            conn: ConnView {
                kind: "p2p",
                ipv6: p.route.is_some_and(|a| a.is_ipv6()),
                link: link::label(p.info.audio.map(|a| a.link).unwrap_or_default()),
                encrypted: p.info.key.is_some() && p.route.is_some(),
                cipher: Cipher::pick(gachi_net::crypto::aes_offered(), p.info.aes).label(),
                pq: st.hybrid,
            },
            stream: crate::view::StreamView {
                bits: st.bits,
                channels: st.channels,
                sample_rate: p.info.audio.map_or(0, |a| a.sample_rate),
                packet_frames: st.packet_frames,
                daw: p.info.audio.is_some_and(|a| a.daw),
            },
            copies: p.copies_since.is_some(),
            loss: st.loss_pct,
            outage_ms: st
                .last_outage
                .filter(|(at, _)| at.elapsed() < Duration::from_secs(30))
                .map_or(0.0, |(_, ms)| ms),
            jitter_ms: st.jitter_ms,
            packets,
            auto_packets: auto,
            jitter_auto: p.ui.jitter_auto,
            volume: p.ui.volume_db,
            pan: p.ui.pan,
            mute: p.ui.mute,
            solo: p.ui.solo,
            rec: p.ui.rec,
            total: breakdown.total(),
            rtt: st.rtt_ms.unwrap_or(0.0),
            // the figures are estimates until the round trip and 2 s of the stream are measured
            measured: st.rtt_ms.is_some() && p.settled,
            jitter_if_wired,
            jitter_target_ms: packets * pm,
            jitter_mode: self.jitter_mode_of(p),
            rate_far: super::tuning::rates_too_far(
                p.info.audio.map_or(0, |a| a.sample_rate),
                self.sample_rate,
            ),
            our_rate: self.sample_rate,
            breakdown,
        })
    }

    pub fn views(&self) -> Vec<PeerView> {
        self.peers
            .keys()
            .filter_map(|&id| self.view_of(id))
            .collect()
    }

    /// Which session this is (see [`RoomView::session`]).
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn room_view(&self) -> RoomView {
        RoomView {
            session: self.id,
            code: self.room_state.code.clone(),
            name: self.room_state.name.clone(),
            max_peers: self.room_state.max_peers,
            max_cap: self.room_cap(),
            open: self.room_state.open,
            is_host: self.is_host,
            started_at: self.started_at,
            peers: self.views(),
            invite_url: crate::deeplink::invite_url(&self.server, &self.room_state.code),
            safety_code: self.safety_code(),
            safety_behind: self.safety_behind(),
        }
    }

    pub fn levels(&self) -> serde_json::Value {
        let peers: serde_json::Map<String, serde_json::Value> = self
            .peers
            .iter()
            .map(|(id, p)| {
                (
                    id.to_string(),
                    json!(p.handle.as_ref().map_or([0.0; 2], |h| h.meter.take())),
                )
            })
            .collect();
        let (me, master, inputs) = match &self.engine {
            Some(e) => (
                e.self_meter.take(),
                e.master_meter.take(),
                e.input_meters.take(e.info.input_channels as usize),
            ),
            None => ([0.0; 2], [0.0; 2], Vec::new()),
        };
        json!({ "self": me, "master": master, "peers": peers, "inputs": inputs })
    }
}

/// Our own sound's controls from what the UI has (the room's, on its engine and on one
/// still opening: see `Session::own`).
pub(super) fn set_self_params(p: &gachi_engine::SelfParams, ui: &SelfUi) {
    p.input_gain.store(ui.input_gain());
    p.muted.store(ui.muted, Ordering::Relaxed);
    p.monitor.store(ui.monitor, Ordering::Relaxed);
    p.monitor_gain.store(db_to_gain(ui.monitor_db));
    p.own_on.store(ui.own, Ordering::Relaxed);
    p.rec.store(ui.rec, Ordering::Relaxed);
    p.master.store(db_to_gain(ui.master_db));
}
