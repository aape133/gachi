//! Per-person tuning as the link changes: jitter buffer targets and repeated packets.

use super::*;

/// The peer reports this much loss of our audio (percent): start sending it copies.
pub(super) const COPIES_ON_LOSS: f32 = 0.3;

/// Copies stay on at least this long, and stop after this long of clean reports.
pub(super) const COPIES_HOLD: Duration = Duration::from_secs(60);

/// A little loss (under `COPIES_ON_LOSS`) reported twice within this: copies too. A Wi-Fi
/// link loses a packet or two every minute or so, never much at once: over an hour one
/// such link reported loss 50 times, 0.2% each time, and the copies never came on. (A
/// wired link reported loss twice in that hour, ten minutes apart: it stays on single
/// packets.)
pub(super) const COPIES_REPEAT_WITHIN: Duration = Duration::from_secs(120);

/// …and at least this long after the last one: reports come every 2 s and each is of the
/// last couple of seconds, so two or three in a row can be the same lost packet told
/// again. It is told for up to `gachi_net::LOSS_TOLD_FOR` (5.5 s): at 5 s, a report that
/// came late (the room busy for a moment) could take one loss for a loss that repeats,
/// and keep the copies on for 5 minutes.
pub(super) const COPIES_REPEAT_APART: Duration = Duration::from_secs(6);
const _: () = assert!(COPIES_REPEAT_APART.as_millis() > gachi_net::LOSS_TOLD_FOR.as_millis());

/// Copies that came on for a little loss that repeats stay on until this long of clean
/// reports: such a link's losses come minutes apart, and at a minute the copies went off
/// and on eleven times in the hour (and were off for most of the losses).
pub(super) const COPIES_HOLD_REPEATED: Duration = Duration::from_secs(300);

/// A report under this (percent) counts as clean.
pub(super) const COPIES_CLEAN_LOSS: f32 = 0.05;

/// With copies on, this many reports in a row (2 s each) clearly worse than before them:
/// the copies are the problem (the link is full, and twice the packets overfill it).
pub(super) const COPIES_WORSE_REPORTS: u8 = 3;

/// Then no copies for this long.
pub(super) const COPIES_BACKOFF: Duration = Duration::from_secs(300);

/// Whether a report of `raw_loss` (percent) calls for copies, and if so how long clean
/// reports must last before they go off again. `last_loss_ago`: how long ago the peer last
/// reported a little loss.
pub(super) fn copies_wanted(raw_loss: f32, last_loss_ago: Option<Duration>) -> Option<Duration> {
    if raw_loss >= COPIES_ON_LOSS {
        Some(COPIES_HOLD)
    } else if raw_loss >= COPIES_CLEAN_LOSS
        && last_loss_ago
            .is_some_and(|ago| (COPIES_REPEAT_APART..=COPIES_REPEAT_WITHIN).contains(&ago))
    {
        Some(COPIES_HOLD_REPEATED)
    } else {
        None
    }
}

/// What sets a peer's jitter target: "peer" (manual on its card), "room" (manual for
/// everyone, in the settings), "auto" (measured). Each peer's card follows the room's
/// setting until set by hand; with manual for everyone the card said "auto" all the same.
pub(super) fn jitter_mode(card_follows: bool, room: Option<u32>) -> &'static str {
    match (card_follows, room) {
        (false, _) => "peer",
        (true, Some(_)) => "room",
        (true, None) => "auto",
    }
}

/// Whether a peer at `theirs` Hz is further from our `ours` than the jitter buffer reads
/// (`gachi_engine::MAX_RATIO`, either way): it plays off pitch then.
pub(super) fn rates_too_far(theirs: u32, ours: u32) -> bool {
    if theirs == 0 || ours == 0 {
        return false;
    }
    let r = theirs as f64 / ours as f64;
    !(1.0 / gachi_engine::MAX_RATIO..=gachi_engine::MAX_RATIO).contains(&r)
}

/// The loss to report to a peer: its figure, if measured anew since the last report
/// (`reported`: the windows told of). While its audio stopped and only room messages came,
/// the last figure went out every 2 s as a fresh one: each one a loss that repeats, which
/// switched the copies on (or kept them on) for 5 minutes, with nothing lost.
pub(super) fn fresh_loss(st: &gachi_net::PeerNetStats, reported: &mut u32) -> Option<f32> {
    if st.loss_windows == *reported {
        return None;
    }
    *reported = st.loss_windows;
    Some(st.raw_loss_recent_pct)
}

/// Loss (percent) with copies on that is clearly worse than the loss before them: more
/// than double, and at least 2 points more.
pub(super) fn copies_hurt(before: f32, now: f32) -> bool {
    now >= before * 2.0 && now >= before + 2.0
}

/// New peers start with this jitter target (ms) until 2 s of their stream are measured;
/// then it goes straight to what the stream needs.
pub(super) const START_MS: f32 = 10.7;

/// The automatic target comes down only after this long without needing more…
pub(super) const HOLD_DOWN: Duration = Duration::from_secs(5);

/// …then halfway toward what is needed, every this often (a few steps to settle).
pub(super) const STEP_DOWN: Duration = Duration::from_secs(1);

/// Room on top of the measured spread: `MARGIN_PACKETS` of the sender's packets, plus
/// `MARGIN_OUT` of our output buffer, plus `MARGIN_MS`. A whole packet must arrive before
/// it can play, so bigger packets need more room; a bigger output buffer takes more at
/// once.
///
/// Fitted with `crates/engine/examples/margin_fit.rs`, the jitter buffer fed as here (with
/// arrival times): over ASIO buffers of 32 to 256 frames, alike or not on the two ends,
/// USB and PCIe-like interfaces, the automatic packet size and chosen ones, the rule with
/// the least delay that stays 0.25 ms above the smallest target playing 6 × 60 s without
/// a gap in every case. Played 24 × 60 s more per case, wired and on a busier network: no
/// gap. Before: 1.6 packets + 0.25 output + 0.15 ms, fitted when the buffer was fed
/// without arrival times; 0.6 ms more delay on average, 1 ms at 64/64.
pub(super) const MARGIN_PACKETS: f32 = 0.6;

pub(super) const MARGIN_OUT: f32 = 0.4;

pub(super) const MARGIN_MS: f32 = 0.25;

/// Over Wi-Fi: keep Windows from scanning for other networks while we play (see
/// `gachi_net::wifi`).
pub(super) fn quiet_wifi(link: Link) -> Option<gachi_net::wifi::QuietWifi> {
    if link != Link::Wifi {
        return None;
    }
    let q = gachi_net::wifi::QuietWifi::start();
    match &q {
        Some(q) => tracing::info!(
            cards = q.cards,
            "Wi-Fi: background scan off, streaming mode on while in the room"
        ),
        None => tracing::info!("Wi-Fi: could not turn the background scan off"),
    }
    q
}

impl Session {
    /// The network adapters unticked in the settings changed, in the room: a path that
    /// leaves through one is given up at once, and the person looked for on the others
    /// (see `gachi_net::adapters`). (Asks Windows for its network cards: a few ms.)
    pub fn set_adapters_off(&mut self, off: Vec<String>) {
        self.net.set_adapters_off(&off);
        self.adapters_off = off;
    }

    /// While any adapter is turned off: its addresses as they are now, every 2 s (a VPN
    /// started in the room has one from then on).
    pub(super) fn refresh_adapters_off(&self) {
        if !self.adapters_off.is_empty() {
            self.net.set_adapters_off(&self.adapters_off);
        }
    }

    /// Our link again (a cable pulled, Wi-Fi joined, a dongle plugged in): a change seen on
    /// two looks in a row (not a moment's blink while a card roams) is told to the room, and
    /// Wi-Fi quieted or let go with it. Over Wi-Fi, cards connected since are quieted too.
    pub(super) fn recheck_link(&mut self) {
        let now = crate::link::detect(&self.adapters_off);
        if now == self.link {
            self.link_seen = None;
            match self.quiet_wifi.as_mut() {
                Some(q) => {
                    let n = q.refresh();
                    if n > 0 {
                        tracing::info!(
                            cards = n,
                            "Wi-Fi: quieted again (a card came back or joined)"
                        );
                    }
                }
                // (none could be quieted before: a card may be there now. Said once it is)
                None if now == Link::Wifi => {
                    self.quiet_wifi = gachi_net::wifi::QuietWifi::start();
                    if let Some(q) = &self.quiet_wifi {
                        tracing::info!(
                            cards = q.cards,
                            "Wi-Fi: background scan off, streaming mode on"
                        );
                    }
                }
                None => {}
            }
            return;
        }
        if !link_changes(&mut self.link_seen, now) {
            return;
        }
        tracing::info!(
            was = crate::link::label(self.link),
            now = crate::link::label(now),
            "our link changed"
        );
        self.link = now;
        // (Windows' settings back before any are made anew)
        self.quiet_wifi = None;
        self.quiet_wifi = quiet_wifi(now);
        self.announce_status();
    }
}

/// Whether a link other than ours, `now`, is taken: when the look before saw it too
/// (`seen` keeps what a look saw that differed from ours).
pub(super) fn link_changes(seen: &mut Option<Link>, now: Link) -> bool {
    let twice = *seen == Some(now);
    *seen = (!twice).then_some(now);
    twice
}

/// The arrival spread a wired link showed in our tests (ms): what the Wi-Fi tip compares with.
pub(super) const WIRED_SPREAD_MS: f32 = 1.5;

/// Most the automatic jitter buffer grows to (ms). A bad Wi-Fi link needs ~25 ms.
pub(super) const MAX_AUTO_MS: f32 = 40.0;

/// Most the jitter buffer holds as a target (packets; half its slots). 128 before: with
/// 16-frame packets at 96 kHz the automatic target stopped at 21 ms of its 40.
pub(crate) const MAX_TARGET_PACKETS: f32 = 512.0;

/// The settings' leaning as what a bad moment per 30 s is worth in delay (ms).
pub(super) fn jitter_worth(settings: &Settings) -> f32 {
    match settings.jitter_style.as_str() {
        "fast" => gachi_net::WORTH_FAST,
        "steady" => gachi_net::WORTH_STEADY,
        _ => gachi_net::WORTH_BALANCED,
    }
}

/// See `Session::auto_ms`: spread and jitter of the stream, the sender's packet length and
/// our output buffer, all in ms.
pub(super) fn auto_target_ms(spread_ms: f32, jitter_ms: f32, packet_ms: f32, out_ms: f32) -> f32 {
    let by_spread = spread_ms + MARGIN_PACKETS * packet_ms + MARGIN_OUT * out_ms + MARGIN_MS;
    let by_jitter = jitter_ms * 2.5;
    let by_output = out_ms + packet_ms;
    let max = MAX_AUTO_MS.max(out_ms + 4.0 * packet_ms);
    by_spread
        .max(by_jitter)
        .max(by_output)
        .clamp(packet_ms, max)
}

/// A target in ms as packets of `packet_ms` (quarter packets, rounded up: never less).
pub(super) fn to_packets(ms: f32, packet_ms: f32) -> f32 {
    ((ms / packet_ms * 4.0).ceil() / 4.0).clamp(1.0, MAX_TARGET_PACKETS)
}

/// The delay shown counts the target as what waits in a peer's jitter buffer, while what
/// waits there is within this of it (packets): closer than that the buffer's own measure
/// does not tell, and the figure would only wander. Further off (a raise still being
/// played up to, the buffer filling again after a stop, a stop being caught up with) the
/// figure is of what waits, until that is back within `SHOWN_BACK` of the target.
pub(super) const SHOWN_OFF: f32 = 0.5;
pub(super) const SHOWN_BACK: f32 = 0.25;

/// The packets the delay shown counts as waiting when it is not the target's: the
/// buffer's own average (`fill_centi`: hundredths of a packet, 0 while nothing plays), in
/// quarter packets. `was`: what it was the last time round (see `SHOWN_OFF`). The figure
/// was the target's always: a target of 16 ms showed as 16 ms of delay while 3 waited.
pub(super) fn shown_waiting(was: Option<f32>, target: f32, fill_centi: u32) -> Option<f32> {
    if fill_centi == 0 {
        return None;
    }
    let fill = fill_centi as f32 / 100.0;
    let limit = if was.is_some() { SHOWN_BACK } else { SHOWN_OFF };
    ((fill - target).abs() >= limit).then(|| (fill * 4.0).round() / 4.0)
}

/// The held automatic jitter target: follows `want` up at once (the network got worse:
/// don't let it run dry), down only after `HOLD_DOWN` without needing more, halfway per
/// `STEP_DOWN`. Following every measurement window directly made the target (and the
/// pitch correction chasing it) swing.
pub(super) fn hold_auto(p: &mut PeerEntry, want: f32, now: Instant) {
    if want >= p.auto_ms {
        p.auto_ms = want;
        p.raised_at = now;
    } else if now.duration_since(p.raised_at) >= HOLD_DOWN
        && now.duration_since(p.lowered_at) >= STEP_DOWN
    {
        // halfway down each step (21 → 4 ms in about 5 s once the hold is over); the last
        // quarter millisecond goes at once
        let next = want + (p.auto_ms - want) / 2.0;
        p.auto_ms = if next - want < 0.25 { want } else { next };
        p.lowered_at = now;
    }
}

impl Session {
    /// Resample a peer whose sample rate differs from ours (known from its status).
    pub fn apply_peer_rate(&self, id: PeerId) {
        let Some(p) = self.peers.get(&id) else { return };
        let Some(audio) = p.info.audio else { return };
        if audio.sample_rate == 0 {
            return;
        }
        self.net.set_peer_rate(id, audio.sample_rate);
        if let Some(h) = &p.handle {
            h.params
                .set_rate_ratio(audio.sample_rate as f32 / self.sample_rate as f32);
        }
    }

    /// Jitter mode/size: no restart needed.
    pub fn apply_jitter_settings(&mut self, settings: &Settings) {
        self.global_jitter = (settings.jitter_mode == "manual").then_some(settings.jitter_packets);
        self.jitter_worth = jitter_worth(settings);
        self.update_jitter_targets();
    }

    /// Frames per packet we send: what the engine uses now (automatic follows the device's
    /// block), else the setting.
    pub fn my_packet_frames(&self) -> u32 {
        match self.engine.as_ref().map(|e| e.packet_frames()) {
            Some(n) if n > 0 => n,
            _ if self.packet_frames > 0 => self.packet_frames as u32,
            _ => gachi_engine::auto_packet_frames(self.buffer_size as usize) as u32,
        }
    }

    pub(super) fn packet_ms(&self) -> f32 {
        self.my_packet_frames() as f32 / self.sample_rate as f32 * 1000.0
    }

    /// The length of this peer's packets (ms): what its jitter buffer counts in. Ours until
    /// its first packet tells.
    pub(super) fn peer_packet_ms(&self, st: &gachi_net::PeerNetStats) -> f32 {
        if st.packet_ms > 0.0 {
            st.packet_ms
        } else {
            self.packet_ms()
        }
    }

    /// Jitter buffer size (ms) from what the stream shows: the spread its packets arrive
    /// with, plus a margin that grows with its packet size and our output buffer (see
    /// `MARGIN_PACKETS`). Never less than one output callback plus a packet, nor less than
    /// the averaged jitter suggests.
    pub(super) fn auto_ms(&self, st: &gachi_net::PeerNetStats) -> f32 {
        let out_ms = self.real_buffers().1 as f32 / self.sample_rate as f32 * 1000.0;
        // the lateness worth covering, at this session's leaning (until 2 s are measured:
        // the plain worst case)
        let spread =
            gachi_net::buffer_level(st.seconds(), self.jitter_worth).unwrap_or(st.spread_ms);
        auto_target_ms(spread, st.jitter_ms, self.peer_packet_ms(st), out_ms)
    }

    /// Which of them sets this peer's target (see [`jitter_mode`]).
    pub(super) fn jitter_mode_of(&self, p: &PeerEntry) -> &'static str {
        jitter_mode(p.ui.jitter_auto, self.global_jitter)
    }

    /// The target in this peer's packets: manual per peer, else room-wide manual, else auto.
    pub(super) fn packets_for(&self, p: &PeerEntry, packet_ms: f32) -> f32 {
        if !p.ui.jitter_auto {
            p.ui.jitter_packets as f32
        } else {
            self.global_jitter
                .map_or_else(|| to_packets(p.auto_ms, packet_ms), |g| g as f32)
        }
    }

    /// Pushes each peer's jitter target into the mixer (auto mode follows measured jitter).
    pub fn update_jitter_targets(&mut self) {
        let now = Instant::now();
        let ids: Vec<PeerId> = self.peers.keys().copied().collect();
        for id in ids {
            let st = self.net.stats(id).unwrap_or_default();
            let want = self.auto_ms(&st);
            let pm = self.peer_packet_ms(&st);
            let Some(p) = self.peers.get_mut(&id) else {
                continue;
            };
            if st.restarts != p.restarts_seen {
                // they changed their audio (another device or buffer): measure afresh
                p.restarts_seen = st.restarts;
                p.settled = false;
            }
            if st.settled && !p.settled {
                // first 2 s of this stream measured: go straight to what it needs (the
                // safe start value would otherwise take a while to come down)
                p.settled = true;
                p.auto_ms = want;
                p.raised_at = now;
                p.lowered_at = now;
            } else if p.settled {
                hold_auto(p, want, now);
            } else if want > p.auto_ms {
                p.auto_ms = want; // still measuring: only ever more
            }
            let Some(p) = self.peers.get(&id) else {
                continue;
            };
            let packets = self.packets_for(p, pm);
            let mut fill = 0;
            if let Some(h) = &p.handle {
                // hundredths of a packet (the jitter buffer steers to fractions)
                h.params
                    .jitter_target
                    .store((packets * 100.0).round() as u32, Ordering::Relaxed);
                fill = h.stats.fill_centi.load(Ordering::Relaxed);
            }
            if let Some(p) = self.peers.get_mut(&id) {
                p.waiting = shown_waiting(p.waiting, packets, fill);
            }
        }
    }

    /// Every ~2 s: tell each peer how much of its audio goes missing on the way to us,
    /// when that has been measured anew since the last report (see `fresh_loss`).
    pub(super) fn send_link_reports(&mut self) {
        let ids: Vec<PeerId> = self.peers.keys().copied().collect();
        for id in ids {
            let Some(st) = self.net.stats(id) else {
                continue;
            };
            let Some(p) = self.peers.get_mut(&id) else {
                continue;
            };
            if p.route.is_none() || p.lost {
                continue;
            }
            if let Some(raw_loss) = fresh_loss(&st, &mut p.reported_loss) {
                self.send_to(id, &PeerMsg::LinkReport { raw_loss });
            }
        }
    }

    /// A peer says our audio gets lost on the way: send it every packet twice (a little
    /// later, so a short burst of loss does not take both). Off again after a clean minute.
    pub(super) fn on_link_report(&mut self, from: PeerId, raw_loss: f32) {
        let now = Instant::now();
        let Some(p) = self.peers.get_mut(&from) else {
            return;
        };
        if !raw_loss.is_finite() {
            return;
        }
        // (a little loss, to be told from one that repeats: see `COPIES_REPEAT_WITHIN`)
        let wanted = copies_wanted(raw_loss, p.last_loss.map(|t| now - t));
        // (the report right after one of a loss may be of that same loss: it does not move
        // the time the loss is counted from)
        if raw_loss >= COPIES_CLEAN_LOSS
            && p.last_loss.is_none_or(|t| now - t >= COPIES_REPEAT_APART)
        {
            p.last_loss = Some(now);
        }
        match (p.copies_since, wanted) {
            (None, Some(hold)) if p.copies_blocked.is_none_or(|until| now >= until) => {
                p.copies_since = Some(now);
                p.copies_hold = hold;
                p.clean_since = None;
                p.copies_before = raw_loss;
                p.copies_worse = 0;
                p.copies_blocked = None;
                tracing::info!(
                    peer = from,
                    raw_loss,
                    repeated = hold == COPIES_HOLD_REPEATED,
                    "lossy link: sending every packet twice"
                );
                self.net.set_redundancy(from, true);
            }
            (Some(since), _) => {
                // loss that got much worse with the copies: a full link, which twice the
                // packets only fill further. Back to single packets, and stay there a while
                p.copies_worse = if copies_hurt(p.copies_before, raw_loss) {
                    p.copies_worse + 1
                } else {
                    0
                };
                if p.copies_worse >= COPIES_WORSE_REPORTS {
                    p.copies_since = None;
                    p.clean_since = None;
                    p.copies_worse = 0;
                    p.copies_blocked = Some(now + COPIES_BACKOFF);
                    tracing::info!(
                        peer = from,
                        before = p.copies_before,
                        raw_loss,
                        "copies made the loss worse: single packets"
                    );
                    self.net.set_redundancy(from, false);
                } else if raw_loss >= COPIES_CLEAN_LOSS {
                    p.clean_since = None;
                } else {
                    let clean = *p.clean_since.get_or_insert(now);
                    if now - clean >= p.copies_hold && now - since >= p.copies_hold {
                        p.copies_since = None;
                        p.clean_since = None;
                        tracing::info!(peer = from, "link clean again: single packets");
                        self.net.set_redundancy(from, false);
                    }
                }
            }
            (None, _) => {}
        }
    }
}
