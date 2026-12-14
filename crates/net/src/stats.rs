use std::time::Instant;

/// Network stats for one peer, updated by the receive thread.
#[derive(Clone, Debug, Default)]
pub struct PeerNetStats {
    pub rtt_ms: Option<f32>,
    /// percent of packets missing over the last window (after late copies filled gaps)
    pub loss_pct: f32,
    /// percent that went missing on the way at first (before late copies filled them):
    /// what the sender needs to know to decide on sending copies
    pub raw_loss_pct: f32,
    /// the worst `raw_loss_pct` of the windows that closed over the last 2–4 s: what the
    /// sender is told every 2 s. With small packets a window lasts a third of a second, and
    /// the latest one alone left five in six of them out of every report
    pub raw_loss_recent_pct: f32,
    /// loss windows closed so far (each one updates the loss figures above): a report of
    /// the same window again is not a new loss. While nothing comes (the sender stopped
    /// sending; only room messages pass) the figures stand as the last packets left them
    pub loss_windows: u32,
    /// smoothed interarrival jitter (RFC 3550 style), ms
    pub jitter_ms: f32,
    /// how late the latest packets arrive compared to the earliest ones over the last
    /// few seconds, ms. A sender whose sound card hands over 10 ms at a time (WASAPI shared
    /// mode) sends bursts: its first packet of a burst is ~10 ms "late". The jitter buffer
    /// must hold that much, which the averaged `jitter_ms` badly underestimates.
    pub spread_ms: f32,
    /// the lateness worth covering: what the last 30 s showed, apart from bad moments that
    /// would cost more delay to cover than they are worth ([`buffer_level`] at
    /// [`WORTH_BALANCED`]). What the jitter buffer is sized for; a moment beyond it costs one
    /// short concealed gap instead of a bigger delay all the time. Lower than `spread_ms`,
    /// which one bad moment pushes up for seconds.
    pub spread_p_ms: f32,
    /// the worst lateness of each of the last seconds (up to 30, oldest first; stops left
    /// out): what [`buffer_level`] works from, for a caller with its own `worth`
    pub late_seconds: [f32; SLOTS],
    pub late_seconds_n: u8,
    /// enough of this stream (2 s) has been measured for `spread_p_ms` to mean something
    pub settled: bool,
    /// times the sender restarted its stream (new audio settings); measurements start over
    pub restarts: u32,
    /// the sender's packet length (ms; 0 until its first packet). The jitter buffer counts
    /// in the sender's packets, which need not be the size we send.
    pub packet_ms: f32,
    /// what the sender's packets carry, as its last one said: bits per sample, channels,
    /// frames per packet (0 until its first packet)
    pub bits: u8,
    pub channels: u8,
    pub packet_frames: u16,
    pub received: u64,
    pub lost: u64,
    /// the peer's clock minus ours (µs), from the fastest ping round trips
    pub clock_offset_us: Option<i64>,
    /// times the stream stopped altogether for a moment (see `OUTAGE_GAP_MS`): counted
    /// apart from the loss, which they would swamp (one 0.7 s stop read as 60% loss and
    /// sent every packet twice for a minute, which cannot help a stop)
    pub outages: u32,
    /// the latest stop: when, and how long (ms)
    pub last_outage: Option<(Instant, f32)>,
    /// the keys with this peer come from X25519 and ML-KEM together (false until they are
    /// made, and with a peer on a version before 0.11)
    pub hybrid: bool,
}

impl PeerNetStats {
    /// The measured seconds (see `late_seconds`).
    pub fn seconds(&self) -> &[f32] {
        &self.late_seconds[..(self.late_seconds_n as usize).min(SLOTS)]
    }
}

/// How far behind the newest packet one must be to start another numbering (the sender
/// restarted its stream), rather than be late.
pub(crate) const RESTART_BEHIND: i32 = 1000;
/// So far behind that no packet is that late: a new stream at once (a sender since 0.12
/// starts its next one a quarter of the way round behind).
pub(crate) const RESTART_FAR: i32 = 1 << 20;
/// Packets of a numbering between the two, one after another (a few lost between them
/// allowed) with none of the stream going on between them, that make it a new stream. One
/// late packet (from inside a stop, a copy held up somewhere) is not one: taken for one,
/// it was counted a restart (the timing measured anew) and the next packet a stop.
pub(crate) const RESTART_RUN: usize = 3;

/// A run of packets of a numbering far behind (see [`RESTART_RUN`]).
#[derive(Default)]
pub(crate) struct RestartRun {
    seqs: [u32; RESTART_RUN],
    n: usize,
}

impl RestartRun {
    /// Counts `seq` (far behind): whether the run is now long enough to be a new stream
    /// (and starts over); a repeat of one already counted is left out.
    pub(crate) fn note(&mut self, seq: u32) -> bool {
        if self.seen(seq) {
            return false;
        }
        let goes_on = self.n > 0 && (1..=4).contains(&seq.wrapping_sub(self.seqs[self.n - 1]));
        if !goes_on {
            self.n = 0;
        }
        self.seqs[self.n] = seq;
        self.n += 1;
        if self.n < RESTART_RUN {
            return false;
        }
        self.n = 0;
        true
    }

    /// Whether `seq` is one of the run counted so far (a copy of it).
    pub(crate) fn seen(&self, seq: u32) -> bool {
        self.seqs[..self.n].contains(&seq)
    }

    /// The packets of the run that made a new stream (just after `note` said so).
    pub(crate) fn seqs(&self) -> [u32; RESTART_RUN] {
        self.seqs
    }

    /// A packet of the stream going on: what was counted came late.
    pub(crate) fn clear(&mut self) {
        self.n = 0;
    }
}

/// Tracks sequence gaps and arrival jitter for one peer's audio stream.
pub(crate) struct StreamTracker {
    packet_ms: f64,
    sample_rate: f64,
    highest: Option<u32>,
    /// packets from the first one to `highest`, counted on past the top of the numbers
    /// (a stream may start anywhere: the timing reads the packet's place from it)
    highest_n: i64,
    /// packets of a numbering far behind, until there are enough of it for a new stream
    restart: RestartRun,
    window_recv: u32,
    window_lost: u32,
    /// gaps filled later (by a late packet or its copy) in this window
    window_filled: u32,
    /// worst raw loss of the windows closed in the current and previous span, and when the
    /// current span began
    loss_span_now: f32,
    loss_span_prev: f32,
    loss_span_start: f64,
    last_transit: Option<f64>,
    /// earliest transit seen (slowly forgotten, so clock drift and route changes pass)
    min_transit: Option<f64>,
    /// worst lateness in the current and previous window
    spread_now: f64,
    spread_prev: f64,
    window_start: f64,
    /// worst lateness per second over the last 30 s (a ring, oldest first from `ring_pos`)
    ring: [f32; SLOTS],
    ring_pos: usize,
    ring_filled: usize,
    slot_start: f64,
    slot_max: f64,
    /// the least late packet of the current second (see `REBASE_MS`)
    slot_min: f64,
    /// `everyday()` as of the last closed second
    everyday: Option<f32>,
    /// the sequence numbers of the latest stop (a late packet inside it filled nothing that
    /// was counted)
    outage_seqs: Option<(u32, u32)>,
    t0: Instant,
}

const SLOT_MS: f64 = 1000.0;
/// Packets missing in a row for this long (ms) are a stop of the stream (a link dropping
/// for a moment), not loss: copies sent 2 packets later cannot fill it, and the loss figure
/// is about the scattered kind they can.
const OUTAGE_GAP_MS: f64 = 40.0;
/// A second whose packets came this late (ms) was a stop too: no jitter buffer covers it
/// (they hold at most 40 ms), so it does not size the buffer either.
const OUTAGE_LATE_MS: f64 = 200.0;
/// A whole second in which even the earliest packet was this late (ms) is no jitter: the
/// stream's timing moved. The sender paused and went on with the next sequence number (a DAW
/// stopped calling the plugin for a moment, or the app skipped a backlog), or the route got
/// longer. Lateness is measured from there on, at once; the slow leak of the minimum would
/// take minutes (after a 0.3 s pause in DAW mode the buffer sat at its 40 ms limit for 3 min).
const REBASE_MS: f64 = 3.0;
/// 30 s of seconds
pub const SLOTS: usize = 30;
/// What one bad moment per 30 s is worth in delay (ms), for [`buffer_level`]: the buffer
/// grows to cover a kind of lateness only if that costs less delay, all the time, than the
/// moments it removes are worth. A moment is a run of neighbouring late seconds (a hiccup
/// comes as a few stalls within a second or two, and counts once); each one left costs a
/// short concealed gap. Fitted with `crates/engine/examples/policy_sim.rs`: at 4 a link
/// with stalls every few seconds is covered about as before, one that stalls now and then
/// is not, and stalls no buffer could cover no longer make it bigger (Wi-Fi with 40-120 ms
/// stalls: 95% of the time under 18 ms instead of 43, as many gaps). 2 is faster and
/// leaves more gaps to concealment, 8 steadier and slower.
pub const WORTH_BALANCED: f32 = 4.0;
pub const WORTH_FAST: f32 = 2.0;
pub const WORTH_STEADY: f32 = 8.0;
/// Lateness beyond this (ms) no jitter buffer covers (the automatic target stops there):
/// it costs its gap whatever the level, so it does not pull the level up.
pub const MAX_COVER_MS: f32 = 40.0;
/// A bad moment lasts at most this many seconds; a longer run counts as several.
const MOMENT_SECONDS: usize = 3;
/// This many late seconds in a row, up to now, is no hiccup: the link got worse.
const WORSE_AFTER_SECONDS: usize = 4;
/// A history shorter than this (seconds) is weighed as if it were this long (a single
/// hiccup in the first seconds is not "one every two seconds").
const WEIGH_AT_LEAST: usize = 10;

/// Lateness is the max over 2–4 s (two windows), so one burst pattern keeps it up.
const SPREAD_WINDOW_MS: f64 = 2000.0;
/// The loss told to the sender is the worst window over 2–4 s (two spans): reports go
/// every 2 s, and so every window is in one.
const LOSS_SPAN_MS: f64 = 2000.0;

/// The longest one lost packet stays in `raw_loss_recent_pct`, and so in the reports to its
/// sender: two spans, each ended by the first window to end after its 2 s (a window of 500
/// packets is 0.73 s at most: 64 frames, the most the app sends in one, at 44.1 kHz). Two
/// reports further apart than this are of two losses.
pub const LOSS_TOLD_FOR: std::time::Duration = std::time::Duration::from_millis(5_500);
/// The earliest transit drifts up this much per second (sound-card clocks differ by
/// ≤ 0.2 ms/s; route changes are rarer), so an old minimum does not stick forever.
const MIN_TRANSIT_LEAK_PER_MS: f64 = 0.001;
/// Until this many seconds were seen, use the plain worst case.
const MIN_SLOTS: usize = 2;

impl StreamTracker {
    /// `sample_rate` = the sender's rate (packet durations are frames / their rate).
    pub fn new(sample_rate: u32) -> Self {
        Self {
            packet_ms: 0.0,
            sample_rate: sample_rate as f64,
            highest: None,
            highest_n: 0,
            restart: RestartRun::default(),
            window_recv: 0,
            window_lost: 0,
            window_filled: 0,
            loss_span_now: 0.0,
            loss_span_prev: 0.0,
            loss_span_start: 0.0,
            last_transit: None,
            min_transit: None,
            spread_now: 0.0,
            spread_prev: 0.0,
            window_start: 0.0,
            ring: [0.0; SLOTS],
            ring_pos: 0,
            ring_filled: 0,
            slot_start: 0.0,
            slot_max: 0.0,
            slot_min: f64::MAX,
            everyday: None,
            outage_seqs: None,
            t0: Instant::now(),
        }
    }

    /// Closes the current second into the ring. A second with a stop in it stays out.
    fn close_slot(&mut self) {
        if self.slot_min != f64::MAX && self.slot_min > REBASE_MS {
            if let Some(m) = self.min_transit.as_mut() {
                *m += self.slot_min;
            }
        }
        self.slot_min = f64::MAX;
        if self.slot_max > OUTAGE_LATE_MS {
            self.slot_max = 0.0;
            return;
        }
        self.ring[self.ring_pos] = self.slot_max as f32;
        self.ring_pos = (self.ring_pos + 1) % SLOTS;
        self.ring_filled = (self.ring_filled + 1).min(SLOTS);
        self.slot_max = 0.0;
        self.everyday = buffer_level(&self.seconds(), WORTH_BALANCED);
    }

    /// The measured seconds, oldest first.
    fn seconds(&self) -> Vec<f32> {
        let start = (self.ring_pos + SLOTS - self.ring_filled) % SLOTS;
        (0..self.ring_filled)
            .map(|k| self.ring[(start + k) % SLOTS])
            .collect()
    }

    fn reset_timing(&mut self) {
        self.last_transit = None;
        self.min_transit = None;
        self.spread_now = 0.0;
        self.spread_prev = 0.0;
        self.ring_pos = 0;
        self.ring_filled = 0;
        self.slot_max = 0.0;
        self.slot_min = f64::MAX;
        self.everyday = None;
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        if sample_rate > 0 && sample_rate as f64 != self.sample_rate {
            self.sample_rate = sample_rate as f64;
            self.reset_timing();
        }
    }

    pub fn on_packet(&mut self, seq: u32, frames: u16, stats: &mut PeerNetStats) {
        // transit = arrival - send time (send time reconstructed from seq); only differences matter
        let arrival = self.t0.elapsed().as_secs_f64() * 1000.0;
        self.on_packet_at(seq, frames, arrival, stats);
    }

    /// [`Self::on_packet`] for a packet that arrived at `arrival` (ms on our clock).
    fn on_packet_at(&mut self, seq: u32, frames: u16, arrival: f64, stats: &mut PeerNetStats) {
        let packet_ms = frames as f64 / self.sample_rate * 1000.0;
        if packet_ms != self.packet_ms {
            self.packet_ms = packet_ms;
            self.reset_timing(); // the sender changed packet size: start over
        }
        stats.packet_ms = self.packet_ms as f32;
        stats.received += 1;
        self.window_recv += 1;
        // (where in the stream: from the newest so far, as the numbers wrap)
        let d = self.highest.map_or(0, |h| seq.wrapping_sub(h) as i32);
        let n = self.highest_n + d as i64;
        if d >= -RESTART_BEHIND {
            self.restart.clear();
        }
        match self.highest {
            None => self.highest = Some(seq),
            Some(h) => {
                if d > 0 {
                    let gap = (d - 1) as u32;
                    if gap as f64 * packet_ms >= OUTAGE_GAP_MS {
                        // the stream stopped for a moment: a stop, not loss
                        stats.outages += 1;
                        stats.last_outage = Some((Instant::now(), (gap as f64 * packet_ms) as f32));
                        self.outage_seqs = Some((h.wrapping_add(1), seq.wrapping_sub(1)));
                    } else if gap < 1000 {
                        self.window_lost += gap;
                        stats.lost += gap as u64;
                    }
                    self.highest = Some(seq);
                    self.highest_n = n;
                } else if d < -RESTART_BEHIND {
                    if d >= -RESTART_FAR && !self.restart.note(seq) {
                        // one packet far behind, so far: too late to be lateness worth
                        // covering, nor a new stream yet
                        return;
                    }
                    // the sender restarted its stream (new audio settings): numbering
                    // starts over, and so do the timing measurements
                    self.highest = Some(seq);
                    self.highest_n = n;
                    self.reset_timing();
                    stats.restarts += 1;
                } else if self
                    .outage_seqs
                    .is_some_and(|(a, b)| seq.wrapping_sub(a) <= b.wrapping_sub(a))
                {
                    // a late packet from inside a stop: nothing was counted for it
                } else if self.window_lost > 0 {
                    // a late packet filled a gap we already counted
                    self.window_lost -= 1;
                    self.window_filled += 1;
                    stats.lost = stats.lost.saturating_sub(1);
                }
            }
        }

        self.on_arrival(n, arrival, stats);
    }

    /// Packet `n` of the stream (see `highest_n`) arrived at `arrival`.
    fn on_arrival(&mut self, n: i64, arrival: f64, stats: &mut PeerNetStats) {
        let transit = arrival - n as f64 * self.packet_ms;
        // lateness against the earliest transit (which leaks upward over time)
        let min = self.min_transit.map_or(transit, |m| transit.min(m));
        self.min_transit = Some(min);
        let late = transit - min;
        if arrival - self.window_start >= SPREAD_WINDOW_MS {
            // new window; leak the minimum by the time passed
            if let Some(m) = self.min_transit.as_mut() {
                *m += (arrival - self.window_start) * MIN_TRANSIT_LEAK_PER_MS;
            }
            self.spread_prev = self.spread_now;
            self.spread_now = 0.0;
            self.window_start = arrival;
        }
        self.spread_now = self.spread_now.max(late);
        stats.spread_ms = self.spread_now.max(self.spread_prev) as f32;
        if arrival - self.slot_start >= SLOT_MS {
            if self.slot_start > 0.0 {
                self.close_slot();
                let seconds = self.seconds();
                stats.late_seconds[..seconds.len()].copy_from_slice(&seconds);
                stats.late_seconds_n = seconds.len() as u8;
            }
            self.slot_start = arrival;
        }
        if late > OUTAGE_LATE_MS && self.slot_max <= OUTAGE_LATE_MS {
            // the stream came back after a stop (held somewhere, then delivered at once)
            stats.outages += 1;
            stats.last_outage = Some((Instant::now(), late as f32));
        }
        self.slot_max = self.slot_max.max(late);
        self.slot_min = self.slot_min.min(late);
        stats.spread_p_ms = self.everyday.unwrap_or(stats.spread_ms);
        stats.settled = self.ring_filled >= MIN_SLOTS;
        if let Some(prev) = self.last_transit {
            let d = (transit - prev).abs();
            stats.jitter_ms += ((d - stats.jitter_ms as f64) / 16.0) as f32;
        }
        self.last_transit = Some(transit);

        let total = self.window_recv + self.window_lost;
        if total >= 500 {
            stats.loss_pct = self.window_lost as f32 * 100.0 / total as f32;
            stats.raw_loss_pct =
                (self.window_lost + self.window_filled) as f32 * 100.0 / total as f32;
            stats.loss_windows = stats.loss_windows.wrapping_add(1);
            if arrival - self.loss_span_start >= 2.0 * LOSS_SPAN_MS {
                // (back after a stop: the span before it is not recent)
                self.loss_span_now = 0.0;
            }
            if arrival - self.loss_span_start >= LOSS_SPAN_MS {
                self.loss_span_prev = self.loss_span_now;
                self.loss_span_now = 0.0;
                self.loss_span_start = arrival;
            }
            self.loss_span_now = self.loss_span_now.max(stats.raw_loss_pct);
            stats.raw_loss_recent_pct = self.loss_span_now.max(self.loss_span_prev);
            self.window_recv = 0;
            self.window_lost = 0;
            self.window_filled = 0;
        }
    }
}

/// The lateness (ms) worth covering with the jitter buffer, from the worst lateness of each
/// of the last seconds (oldest first). Covering a level costs that much delay, all the
/// time; every bad moment left beyond it (a run of later seconds) costs `worth_ms`, counted
/// per 30 s. The cheapest level wins. `None` until `MIN_SLOTS` seconds are in.
///
/// It used to be "the lowest level at most 3 moments in 30 s go beyond", which sized the
/// buffer for the fourth moment whatever it cost: a link with a 100 ms stall now and then
/// sat at the 40 ms limit, which covers none of them.
pub fn buffer_level(seconds: &[f32], worth_ms: f32) -> Option<f32> {
    if seconds.len() < MIN_SLOTS {
        return None;
    }
    // bad moments above `level`: runs of seconds later than it, one per started
    // `MOMENT_SECONDS` (a longer run is not a hiccup but a bad stretch, and counts more)
    let moments = |level: f32| {
        let mut moments = 0;
        let mut run = 0usize;
        for &s in seconds.iter().chain([0.0].iter()) {
            if s > level {
                run += 1;
            } else if run > 0 {
                moments += run.div_ceil(MOMENT_SECONDS);
                run = 0;
            }
        }
        moments
    };
    let per_30s = SLOTS as f32 / seconds.len().max(WEIGH_AT_LEAST) as f32;
    let cost = |level: f32| level + worth_ms * moments(level) as f32 * per_30s;
    // the levels that make a difference: each second's own lateness (covering exactly it),
    // as far as a buffer can go
    // (what every second shows is no moment but the link's floor: always covered)
    let floor = seconds
        .iter()
        .fold(f32::MAX, |m, &s| m.min(s))
        .min(MAX_COVER_MS);
    let mut best = (floor, cost(floor));
    for &l in seconds.iter().filter(|&&l| l <= MAX_COVER_MS) {
        let c = cost(l);
        if c < best.1 || (c == best.1 && l < best.0) {
            best = (l, c);
        }
    }
    // the link just got worse and stays so: follow it now, not once enough moments add up
    let recent = seconds.iter().rev().take(WORSE_AFTER_SECONDS);
    let lately = if seconds.len() >= WORSE_AFTER_SECONDS {
        recent.fold(f32::MAX, |m, &s| m.min(s)).min(MAX_COVER_MS)
    } else {
        0.0
    };
    Some(best.0.max(lately))
}

#[cfg(test)]
mod tests;
