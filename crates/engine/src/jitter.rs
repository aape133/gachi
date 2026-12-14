//! Per-peer jitter buffer. Lives on the output audio thread: fixed capacity, no allocation.
//!
//! - Reorders packets by sequence number.
//! - Waits until `target` packets are buffered before playing (priming).
//! - **Concealment**: a missing packet, or a buffer that ran dry, is filled by continuing the
//!   sound: the pitch period of the last ~20 ms is found (normalized autocorrelation) and
//!   repeated, at full level for 10 ms, fading out by 60 ms. From 10 ms on the last two
//!   periods take turns, from 20 ms the last three (as ITU-T G.711 Appendix I): one period
//!   over and over for longer turned anything that is not a steady tone into one, a beep.
//!   When real sound comes back it is crossfaded in over 2 ms. (It used to repeat the last
//!   32-frame packet at half volume, a 1.5 kHz buzz, and fall silent when the buffer ran
//!   dry.)
//! - **No clicks**: wherever the sound does not continue on its own (a concealed packet, the
//!   real one after it, a skipped packet, starting after silence) the jump between the last
//!   sample played and the new one is spread over `SMOOTH` samples (~0.3 ms), and running
//!   dry fades out over the same time instead of cutting to zero. No added delay.
//! - **Time-scaling**: when the buffer holds more than it should (after a stall everything
//!   sent meanwhile lands at once; the target was cut) the extra is not dropped but played
//!   a little faster: one pitch period at a time is folded into the next (overlap-add), up
//!   to a quarter of the stretch, until the delay is back. When the target is raised a lot,
//!   periods are doubled the same way instead of stopping to refill. Only what is beyond
//!   60 ms is dropped outright.
//! - Runs dry → underrun → re-prime at half the target. What the sender sent during the
//!   stall then lands at once: playback starts from the newest `target` packets of it, so
//!   the delay does not stay up by the stall's length.
//! - Target changes: small ones are left to the drift control; a big raise re-primes (one
//!   short gap), a big cut drops the extra packets at once (one smoothed splice) instead
//!   of draining them at 1 ms per second.
//! - **Clock drift**: the sender's sound card never runs at exactly our rate (typically
//!   ±20–200 ppm), so the buffer slowly fills or drains. A slow controller watches the
//!   average fill and reads slightly faster or slower (linear interpolation, at most
//!   ±1000 ppm ≈ ±1.7 cents), so the buffer stays at its target without skips or dropouts.
//!   Once it is there, the packets' starts are moved toward the front of our reads (see
//!   `PHASE_MARGIN`): the same margin, up to a packet less delay.
//! - **Sample-rate conversion**: a peer running at another rate (e.g. 44.1 kHz into our
//!   48 kHz) is read at `base_ratio` = their rate / ours, on top of the drift correction.
//!   Reads between samples weigh the 24 frames around the position (a windowed sinc: see `TAPS`).

use crate::frame::Frame;

mod advance;
mod conceal;
mod read;
mod resample;
mod scale;

pub use resample::prepare_ratio;
use resample::*;

/// Slots (packets). Targets go up to half of this: 128 packets ≈ 43 ms even with the
/// smallest (16-frame) packets, enough for a bad Wi-Fi link (~25 ms) with room to spare.
/// (A slot holds one frame of up to 1 KB: 256 KB per peer.)
const CAP: usize = 256;
/// How far behind what we play a packet must be to be a new stream's (its sender restarted
/// it: see `engine::input::first_seq`, which starts a quarter of the way round behind),
/// not a late one: the same as the network's duplicate window takes (`gachi-net`'s
/// `SeqWindow`). A packet 256 behind, 85 ms late at 16 frames, was taken for one before,
/// and everything waiting was thrown away for it.
const RESTART_BEHIND: i32 = 1000;
/// A sender up to 0.11 starts every new stream at 0: a packet among the first of the
/// numbering, more than the buffer behind what we play, is the start of its new stream
/// even nearer than `RESTART_BEHIND` (a stream that had lasted under a second or so).
const OLD_RESTART_SEQS: u32 = 64;
/// So far behind that no packet is that late (at 16 frames, 6 minutes): a new stream at
/// once. A sender since 0.12 starts its next stream a quarter of the way round behind.
const RESTART_FAR: i32 = 1 << 20;
/// Packets of a numbering far behind (but not `RESTART_FAR`) that must come one after
/// another, with none of the stream going on between them, before they are taken for a new
/// stream: one late packet (from inside a stop, a copy held up somewhere) is not one. Taken
/// for one, it threw everything waiting away.
const RESTART_CONFIRM: usize = 3;
/// The largest sample rate ratio read (either way): 192 kHz to 44.1 is 4.35.
pub const MAX_RATIO: f64 = 4.5;
/// Max read-rate correction (1000 ppm).
const MAX_CORRECTION: f64 = 0.001;
/// PI controller on the fill error (packets, beyond the dead band):
/// proportional part reacts, integral part learns the steady clock offset.
/// Critically damped (no overshoot) for any packet size: with n packets/s the loop is
/// e'' = -n²·KI·e - n·KP·e', ζ = KP / (2·√KI) = 1. The old KP 0.0002 / KI 1e-7 (ζ 0.3)
/// swung the correction between +600 and -300 ppm for a 60 ppm clock difference, the
/// delay with it (±1 ms, ~25 s period): see `examples/jitter_live.rs`.
const KP: f64 = 0.0004;
const KI: f64 = 0.000_000_04;
/// Fill error (packets) we tolerate before correcting: the averaged fill wobbles a little
/// with callback/packet timing.
const DEAD_BAND: f64 = 0.5;
/// …and with the arrival times counted in (see `JitterBuffer::push_at`): the fill is
/// smooth then, and little is left to tolerate.
const DEAD_BAND_TIMED: f64 = 0.2;
/// Arrivals this close together (µs) are one delivery (the packets of one of the sender's
/// buffers leave together); the smallest buffer, 16 frames, is 333 µs apart.
const SAME_DELIVERY_US: u64 = 150;
/// A gap this long (µs) is a stall, no cycle of the sender's: it is left out of what the
/// deliveries are like, and no more than this is ever counted as "captured since".
const STALL_US: u64 = 20_000;
/// Weight of one delivery in what the deliveries are like (200 of them: a quarter of a
/// second at 64 frames a buffer).
const ARRIVAL_ALPHA: f64 = 0.005;
/// Only integrate the fill error when the average is this close to target (packets). Wide
/// enough for the offset the proportional part alone leaves at a 300 ppm clock difference
/// (1.5 packets beyond the dead band), so the integral can take it over.
const INTEGRATE_WITHIN: f64 = 3.0;
/// A target change this big (frames: 3 ms at 48 kHz, whatever the packet size) is not
/// left to the drift control, which moves 1 ms per second: a raise re-primes (one short
/// gap), a cut drops the extra packets at once (one smoothed splice).
const BIG_CHANGE_FRAMES: u32 = 144;
/// Packet length assumed before the first packet tells.
const DEFAULT_PACKET_FRAMES: u32 = 32;
/// Samples a jump in the waveform is spread over (0.33 ms at 48 kHz).
const SMOOTH: u32 = 16;

/// Concealment: source frames of history kept (≈ 43 ms at 48 kHz).
const HIST: usize = 2048;
/// Pitch periods searched (frames): 1.2 kHz down to 60 Hz.
const PITCH_MIN: usize = 40;
const PITCH_MAX: usize = 800;
/// Frames compared when looking for the period.
const PITCH_WIN: usize = 256;
/// Best normalized correlation under this: the sound has no period (noise).
const NOT_PERIODIC: f32 = 0.3;
/// Made-up sound: full level this long, then fading, silent from `PLC_END` (frames:
/// 10 ms and 60 ms at 48 kHz).
const PLC_FULL: u32 = 480;
const PLC_END: u32 = 2880;
/// Made-up sound: from this many frames on, one more period of the past takes part in
/// the repetition (10 ms: two periods, 20 ms: three), up to `PLC_PERIODS`.
const PLC_WIDEN: u32 = 480;
const PLC_PERIODS: usize = 3;
/// Crossfade from made-up sound back into the real one (frames, 2 ms).
const XFADE: u32 = 96;

/// Time-scaling works on this many frames at once (20 ms), joined from the packets that
/// follow; `SEG_MAX` is the room for them plus a doubled period.
const SCALE_FRAMES: usize = 960;
const SEG_MAX: usize = 2304;
/// Frames compared when looking for the period to fold or double.
const SCALE_WIN: usize = 128;
/// Most the buffer owes in frames to play faster (or slower) for; beyond it, packets are
/// dropped as before (60 ms at 48 kHz: over a second of catching up).
const MAX_DEBT: u32 = 2880;

/// Folding two periods into one fades the first out and the second in: a hit (a drum's
/// attack) that sits where the fade leaves little of its period comes out weak, or not at
/// all. A stretch with one there is left alone and the debt paid on a later one
/// (`onset_lost`), but not more than this many times in a row (a quarter of a second at
/// 20 ms a stretch): sound that is all hits must not keep the delay up for good.
const SCALE_WAITS: u8 = 12;
/// A hit: a block with this many times the energy of the blocks before it…
const ONSET_RATIO: f32 = 6.0;
/// …and more than this per frame (the two channels summed, squared: about -50 dBFS).
const ONSET_FLOOR: f32 = 1e-5;
/// …of which the fade keeps less than this share (0.75: 2.5 dB down).
const ONSET_KEPT: f32 = 0.75;

/// EMA weight per played packet (time constant ≈ 500 packets ≈ 0.3 s at 32 frames).
const FILL_ALPHA: f64 = 0.002;

/// Where in our reads the packets start. The fill counts packets: a packet that is here
/// for a read is as safe wherever in that read it starts, but each frame later is a frame
/// more of delay. Cutting the fill (playing faster) leaves the starts at the very end of
/// the reads: one frame past the step is enough to count a packet less (after joining,
/// 54 frames of 64 on average: 1.1 ms for nothing). So once the fill sits steady in its
/// band, packets that start a period or more (`PITCH_MIN`) past the front are moved
/// there at once, by folding a period away as when catching up: moving a start within its
/// read changes no count. To the front, but no closer than the interpolation looks ahead
/// (`HALF`, plus this margin), or a packet's last frames would want the next one a read
/// before it is needed. (Steering there by the read rate instead bent the pitch for
/// seconds and pulled against the drift control.)
const PHASE_MARGIN: f64 = 4.0;
/// Packets over which the earliest start in a read, and the mean fill, are taken.
const PHASE_WINDOW: u32 = 32;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct JitterStats {
    pub depth: u32,
    pub target: u32,
    pub underruns: u32,
    pub concealed: u32,
    pub late: u32,
    pub skipped: u32,
    /// pitch periods folded or doubled to change the delay without a gap
    pub scaled: u32,
    /// current read-rate correction in ppm (+ = reading faster: the sender's clock is fast)
    pub drift_ppm: i32,
    /// how often the sender's sound comes (µs between its deliveries, as they arrive: its
    /// buffer, or its packet when that is the longer); 0 until known. What the delay a
    /// listener hears depends on besides the fill: see `Session::view_of` in the app.
    pub delivery_us: u32,
}

/// The stereo frames being played: one packet, or several joined while time-scaling.
struct Seg {
    frames: usize,
    data: Box<[f32]>,
}

impl Seg {
    fn new() -> Self {
        Self {
            frames: 0,
            data: vec![0.0; SEG_MAX * 2].into_boxed_slice(),
        }
    }

    fn load(&mut self, f: &Frame) {
        self.frames = 0;
        self.append(f);
    }

    /// Adds a packet (mono doubled) if it fits.
    fn append(&mut self, f: &Frame) -> bool {
        let n = f.frames as usize;
        if self.frames + n > SEG_MAX {
            return false;
        }
        let ch = f.channels.max(1) as usize;
        for k in 0..n {
            let (b, o) = (k * ch, (self.frames + k) * 2);
            self.data[o] = f.data[b];
            self.data[o + 1] = f.data[b + (ch - 1).min(1)];
        }
        self.frames += n;
        true
    }
}

pub struct JitterBuffer {
    slots: Box<[Option<Frame>]>,
    next: Option<u32>,
    newest: u32,
    /// the target rounded up: priming and skip-ahead count whole packets
    target: u32,
    /// the exact target (fraction of a packet allowed): what the drift control steers to
    target_f: f64,
    primed: bool,
    /// packets to collect before playing (the target, or half of it after a dropout)
    prime_at: u32,
    cur: Seg,
    /// fractional read position inside `cur`, in frames
    cur_pos: f64,
    cur_valid: bool,
    last: Frame,
    stats: JitterStats,
    drift: bool,
    fill_avg: Option<f64>,
    /// the time of the read going on (µs; 0: not told) and of the newest delivery's
    /// arrival, on one clock: see `push_at`
    now_us: u64,
    arrived_us: u64,
    /// packets of the delivery arriving now
    delivery: u32,
    /// what the deliveries are like, averaged: the gap between two (µs), its square, and
    /// the packets in one (0: not known yet)
    gap_us: f64,
    gap_sq: f64,
    per_delivery: f64,
    integral: f64,
    ratio: f64,
    /// source rate / our rate (1.0 when both run at the same rate)
    base_ratio: f64,
    /// the last frames of the previous segment (left neighbours for interpolation)
    tail: [(f32, f32); TAIL],
    sinc: &'static [f32],
    /// the cutoff level of `sinc` (see `resample::LEVELS`)
    sinc_level: usize,
    /// the last sample we played (l, r)
    out_last: (f32, f32),
    /// the next packet does not continue the sound: smooth the jump into it
    seam: bool,
    /// offset being faded out (l, r) and samples left
    smooth: (f32, f32),
    smooth_left: u32,
    /// the packet playing now was made up (concealment)
    concealing: bool,
    /// smoothing on (always, except in tests of the packet logic with step signals)
    declick: bool,
    /// packets to drop at the next packet boundary (the target was cut a lot)
    trim: u32,
    /// priming again after running dry (not the first start)
    refill: bool,
    /// concealment: the last `HIST` source frames played (ring), write index, frames in it
    hist: Box<[(f32, f32)]>,
    hist_w: usize,
    hist_n: usize,
    /// the last periods before the gap (up to `PLC_PERIODS`, oldest first), the period
    /// (frames), frames in the copy, the stretch at its end repeated now (one period, then
    /// more: see `PLC_WIDEN`), position in that stretch, frames made so far
    plc_tmpl: Box<[(f32, f32)]>,
    plc_period: usize,
    plc_len: usize,
    plc_loop: usize,
    plc_pos: usize,
    plc_t: u32,
    /// a made-up stream is running (and can be continued or crossfaded out of)
    plc_on: bool,
    /// frames of real sound still to crossfade in from the made-up one
    xfade_left: u32,
    /// scratch for the pitch search (mono)
    pitch_buf: Box<[f32]>,
    /// pitch-based concealment on (else the old half-volume repeat and silence when dry)
    plc: bool,
    /// frames held beyond the target, to be played faster for (see `time_scale`), and
    /// frames short of a raised target, to be played slower for. Never both.
    remove_debt: u32,
    insert_debt: u32,
    /// stretches in a row left unfolded for a hit in them (see `SCALE_WAITS`)
    scale_waits: u8,
    /// time-scaling on (else the extra is dropped and a raise stops to refill, as before)
    scale: bool,
    /// where the packets start in our reads (frames; see `PHASE_MARGIN`): the earliest of
    /// the window going on, packets in it, and the earliest of the last whole window; the
    /// fill (the drift control's measure) summed over the window, its mean over the last
    /// whole one, and the fill of the packet just taken up
    phase_min: u32,
    phase_n: u32,
    phase_seen: Option<u32>,
    phase_fill_sum: f64,
    phase_fill: Option<f64>,
    last_fill: f64,
    /// packets of a numbering far behind ours, held until enough of it says it is a new
    /// stream (see `RESTART_CONFIRM`)
    pending: Box<[Frame]>,
    pending_n: usize,
}

impl JitterBuffer {
    pub fn new(target: u32) -> Self {
        let mut jb = Self {
            slots: vec![None; CAP].into_boxed_slice(),
            next: None,
            newest: 0,
            target: 1,
            target_f: 1.0,
            primed: false,
            prime_at: 1,
            cur: Seg::new(),
            cur_pos: 0.0,
            cur_valid: false,
            last: Frame::EMPTY,
            stats: JitterStats::default(),
            drift: true,
            fill_avg: None,
            now_us: 0,
            arrived_us: 0,
            delivery: 0,
            gap_us: 0.0,
            gap_sq: 0.0,
            per_delivery: 0.0,
            integral: 0.0,
            ratio: 1.0,
            base_ratio: 1.0,
            tail: [(0.0, 0.0); TAIL],
            sinc: sinc_table(),
            sinc_level: LEVELS,
            out_last: (0.0, 0.0),
            seam: false,
            smooth: (0.0, 0.0),
            smooth_left: 0,
            concealing: false,
            declick: true,
            trim: 0,
            refill: false,
            hist: vec![(0.0, 0.0); HIST].into_boxed_slice(),
            hist_w: 0,
            hist_n: 0,
            plc_tmpl: vec![(0.0, 0.0); HIST].into_boxed_slice(),
            plc_period: PITCH_MIN,
            plc_len: PITCH_MIN,
            plc_loop: PITCH_MIN,
            plc_pos: 0,
            plc_t: 0,
            plc_on: false,
            xfade_left: 0,
            pitch_buf: vec![0.0; PITCH_WIN + PITCH_MAX].into_boxed_slice(),
            plc: true,
            remove_debt: 0,
            insert_debt: 0,
            scale_waits: 0,
            scale: true,
            phase_min: u32::MAX,
            phase_n: 0,
            phase_seen: None,
            phase_fill_sum: 0.0,
            phase_fill: None,
            last_fill: 0.0,
            pending: vec![Frame::EMPTY; RESTART_CONFIRM].into_boxed_slice(),
            pending_n: 0,
        };
        jb.set_target(target);
        jb
    }

    pub fn set_target(&mut self, packets: u32) {
        self.set_target_f(packets as f64);
    }

    /// The target in packets, fractions allowed (e.g. 4.4): the average fill is steered
    /// there, so the delay can sit between two whole packets.
    pub fn set_target_f(&mut self, packets: f64) {
        let packets = if packets.is_finite() {
            packets.clamp(1.0, (CAP / 2) as f64)
        } else {
            1.0
        };
        let new = packets.ceil() as u32;
        let old_f = self.target_f;
        self.target_f = packets;
        if new == self.target && (packets - old_f).abs() < 0.5 {
            return; // a small nudge: the drift control follows by itself
        }
        let pf = if self.last.frames > 0 {
            self.last.frames as u32
        } else {
            DEFAULT_PACKET_FRAMES
        };
        let big = BIG_CHANGE_FRAMES.div_ceil(pf);
        let grow = new.saturating_sub(self.target);
        // what the buffer holds beyond the new target, on average (whole packets)
        let excess = self.fill_avg.map_or(0.0, |a| a - packets).floor().max(0.0) as u32;
        self.target = new;
        self.prime_at = new;
        // the fill average now measures against another target: start it over (the learned
        // clock drift in `integral` stays)
        self.fill_avg = None;
        self.trim = 0;
        // a much bigger target means the network got worse: wait once for the buffer to
        // fill (one short gap) instead of crawling there at -1000 ppm for seconds while
        // still running dry
        if grow >= big && self.primed {
            if self.scaling() && self.hist_n >= PITCH_MAX {
                // play slower until the buffer has grown by that much
                self.owe(-((grow * pf) as i64));
            } else {
                self.primed = false;
            }
        }
        // much smaller (the network is better again, or the first measurement is in): drop
        // the extra delay at once rather than over many seconds
        if excess >= big && self.primed {
            self.trim = excess;
        }
    }

    /// Pitch-based concealment (on by default); off = the old half-volume repeat of the last
    /// packet, and silence when the buffer runs dry. For comparisons.
    pub fn set_concealment(&mut self, pitch: bool) {
        self.plc = pitch;
    }

    /// Time-scaling (on by default); off = packets over the target are dropped and a big
    /// raise stops to refill. For comparisons.
    pub fn set_time_scaling(&mut self, on: bool) {
        self.scale = on;
    }

    /// Turn drift correction off for streams on our own clock (local monitoring).
    pub fn set_drift_correction(&mut self, on: bool) {
        self.drift = on;
        if !on {
            self.ratio = 1.0;
            self.integral = 0.0;
            self.fill_avg = None;
        }
    }

    /// Sender's sample rate / ours, within [`MAX_RATIO`] either way. A sender faster than
    /// us is read through a lower cutoff, once [`prepare_ratio`] made its weights (until
    /// then, and with no such call, through the full band).
    pub fn set_base_ratio(&mut self, r: f64) {
        if r.is_finite() {
            self.base_ratio = r.clamp(1.0 / MAX_RATIO, MAX_RATIO);
            let level = level_for(self.base_ratio);
            if level != self.sinc_level {
                if let Some(t) = ready_table(level) {
                    self.sinc = t;
                    self.sinc_level = level;
                }
            }
        }
    }

    pub fn stats(&self) -> JitterStats {
        let drift_ppm = ((self.ratio - 1.0) * 1e6).round() as i32;
        JitterStats {
            depth: self.buffered(),
            target: self.target,
            drift_ppm,
            delivery_us: self.gap_us.round() as u32,
            ..self.stats
        }
    }

    fn idx(seq: u32) -> usize {
        seq as usize % CAP
    }

    /// Sequence positions between the play head and the newest packet (some may be missing).
    fn buffered(&self) -> u32 {
        match self.next {
            Some(n) => {
                let d = self.newest.wrapping_sub(n) as i32;
                if d < 0 {
                    0
                } else {
                    d as u32 + 1
                }
            }
            None => 0,
        }
    }

    /// Forgets what is buffered: the next packet starts the stream anew, primed as at
    /// the start (the sound before it is old: see `OutputProcessor::after_stall`).
    pub fn start_over(&mut self) {
        if let Some(next) = self.next {
            self.reset_to(next);
        }
        self.next = None;
    }

    fn reset_to(&mut self, seq: u32) {
        self.slots.iter_mut().for_each(|s| *s = None);
        self.next = Some(seq);
        self.newest = seq;
        self.primed = false;
        self.prime_at = self.target;
        self.refill = false;
        self.trim = 0;
        self.fill_avg = None;
        self.integral = 0.0;
        self.ratio = 1.0;
        self.remove_debt = 0;
        self.insert_debt = 0;
        // a new stream: nothing of the old one to continue
        self.hist_n = 0;
        self.plc_on = false;
        self.xfade_left = 0;
        self.forget_phase();
    }

    /// Called once per played packet: steer the read rate so the average fill sits at target.
    fn update_drift(&mut self, buffered: u32) {
        if !self.drift {
            return;
        }
        // (a debt too small to fold a period for is left to this control: under a ms)
        if self.remove_debt < PITCH_MIN as u32 {
            self.remove_debt = 0;
        }
        if self.insert_debt < PITCH_MIN as u32 {
            self.insert_debt = 0;
        }
        let pf = self.packet_frames() as f64;
        let ahead = self.ahead();
        let band = if ahead != 0.0 {
            DEAD_BAND_TIMED
        } else {
            DEAD_BAND
        };
        let fill =
            buffered as f64 - self.remove_debt as f64 / pf + self.insert_debt as f64 / pf + ahead;
        // start from the target so the priming burst does not kick the controller
        let avg = self.fill_avg.unwrap_or(self.target_f);
        let avg = avg + (fill - avg) * FILL_ALPHA;
        self.fill_avg = Some(avg);
        let err = avg - self.target_f;
        let beyond = if err > band {
            err - band
        } else if err < -band {
            err + band
        } else {
            0.0
        };
        self.last_fill = fill;
        // the integral learns the clock difference only near the target; far from it (a
        // burst, a target change) it would wind up and push the pitch for seconds
        // nor while the correction is already at its limit (it would only wind up)
        let saturated = (beyond * KP + self.integral).abs() >= MAX_CORRECTION;
        if err.abs() < INTEGRATE_WITHIN && !saturated {
            self.integral = (self.integral + beyond * KI).clamp(-MAX_CORRECTION, MAX_CORRECTION);
        }
        self.ratio = 1.0 + (beyond * KP + self.integral).clamp(-MAX_CORRECTION, MAX_CORRECTION);
        // steady in the band (the last window's packets too, not only the long average: a
        // fill stepping between two counts either side of it is left alone, its starts sit
        // at the step): packets that start a period or more past the front of the reads
        // are moved there (see `PHASE_MARGIN`)
        let steady = beyond == 0.0
            && self.remove_debt == 0
            && self.insert_debt == 0
            && self.scaling()
            && self
                .phase_fill
                .is_some_and(|f| (f - self.target_f).abs() <= band);
        if let (true, Some(at)) = (steady, self.phase_seen) {
            let step = self.ratio * self.base_ratio;
            let goal = (HALF as f64 / step).ceil() + PHASE_MARGIN;
            // (in source frames; the window starts over once it is paid)
            let over = (at as f64 - goal) * step;
            if over >= PITCH_MIN as f64 {
                self.owe(over as i64);
                self.phase_seen = None;
            }
        }
    }

    /// A packet was taken up `at` frames into the read going on (see `PHASE_MARGIN`).
    fn note_phase(&mut self, at: usize) {
        // (catching up joins packets into stretches of their own length)
        if self.remove_debt > 0 || self.insert_debt > 0 {
            self.forget_phase();
            return;
        }
        self.phase_min = self.phase_min.min(at as u32);
        self.phase_fill_sum += self.last_fill;
        self.phase_n += 1;
        if self.phase_n >= PHASE_WINDOW {
            self.phase_seen = Some(self.phase_min);
            self.phase_fill = Some(self.phase_fill_sum / self.phase_n as f64);
            self.phase_min = u32::MAX;
            self.phase_fill_sum = 0.0;
            self.phase_n = 0;
        }
    }

    fn forget_phase(&mut self) {
        self.phase_min = u32::MAX;
        self.phase_n = 0;
        self.phase_seen = None;
        self.phase_fill_sum = 0.0;
        self.phase_fill = None;
    }

    /// Frame `k` (l, r) of the packet after `cur`, if it is already here (for interpolation).
    /// Frame `k` of what follows the segment being played (in the packets waiting), if it
    /// is here.
    fn peek_next(&self, mut k: usize) -> Option<(f32, f32)> {
        let mut seq = self.next?;
        loop {
            let f = self.slots[Self::idx(seq)].as_ref()?;
            if f.seq != seq || f.frames == 0 {
                return None;
            }
            if k < f.frames as usize {
                let ch = f.channels as usize;
                return Some(if ch == 1 {
                    (f.data[k], f.data[k])
                } else {
                    (f.data[k * 2], f.data[k * 2 + 1])
                });
            }
            k -= f.frames as usize;
            seq = seq.wrapping_add(1);
        }
    }

    /// The time of the read that follows (µs, never 0), on the clock the arrivals are told
    /// on: see [`JitterBuffer::push_at`].
    pub fn set_clock(&mut self, now_us: u64) {
        self.now_us = now_us;
    }

    /// [`JitterBuffer::push`], with when the packet arrived (µs, on the clock of
    /// [`JitterBuffer::set_clock`]; 0: not known).
    ///
    /// What it is for: the packets waiting are a coarse measure of the delay. A sender
    /// hands over a whole buffer at a time, so between two deliveries it has captured
    /// sound that is not here yet, more with every moment; counted in packets, the fill
    /// reads the same all the while. As the two clocks slide past each other our reads
    /// fall earlier or later in the sender's cycle, the count steps by a delivery, and the
    /// drift control, holding the count, let the real delay swing by as much: 0.5-1.5 ms,
    /// slowly, at the 5-60 ppm sound cards differ by (`examples/drift_delay.rs`). With
    /// the arrival times, what the sender has captured since its last delivery is counted
    /// into the fill (see `ahead`), which is smooth then; the swing comes down to a third.
    /// (After Adriaensen, "Controlling adaptive resampling", 2012.)
    pub fn push_at(&mut self, f: Frame, at_us: u64) {
        let newer = self.next.is_none() || (f.seq.wrapping_sub(self.newest) as i32) > 0;
        // (a copy of a packet, or one that comes late, tells nothing of the sender's cycle)
        if at_us != 0 && newer {
            let gap = at_us.saturating_sub(self.arrived_us);
            if self.arrived_us == 0 {
                self.arrived_us = at_us;
                self.delivery = 1;
            } else if gap <= SAME_DELIVERY_US {
                self.delivery += 1;
            } else {
                // a new delivery: the one before is complete
                if gap < STALL_US {
                    let (g, n) = (gap as f64, self.delivery.max(1) as f64);
                    if self.gap_us == 0.0 {
                        (self.gap_us, self.gap_sq, self.per_delivery) = (g, g * g, n);
                    } else {
                        self.gap_us += (g - self.gap_us) * ARRIVAL_ALPHA;
                        self.gap_sq += (g * g - self.gap_sq) * ARRIVAL_ALPHA;
                        self.per_delivery += (n - self.per_delivery) * ARRIVAL_ALPHA;
                    }
                }
                self.arrived_us = at_us;
                self.delivery = 1;
            }
        }
        self.push(f);
    }

    /// Packets' worth of sound the sender has captured since its last delivery arrived,
    /// against what that is on average (so that the fill, with it, means what the count of
    /// packets means on average). 0 while the arrivals are not known.
    fn ahead(&self) -> f64 {
        if self.now_us == 0 || self.arrived_us == 0 || self.gap_us <= 0.0 {
            return 0.0;
        }
        // (a link that has stopped is not the sender's cycle: no more than three gaps)
        let since = (self.now_us.saturating_sub(self.arrived_us).min(STALL_US) as f64)
            .min(3.0 * self.gap_us);
        // (the time since the last arrival, seen at any moment, averages E[g²] / 2E[g]:
        // half a gap when they are all alike, more when they are not)
        let usual = self.gap_sq / (2.0 * self.gap_us);
        (since - usual) * self.per_delivery / self.gap_us
    }

    pub fn push(&mut self, f: Frame) {
        let Some(next) = self.next else {
            self.reset_to(f.seq);
            self.slots[Self::idx(f.seq)] = Some(f);
            return;
        };
        let d = f.seq.wrapping_sub(next) as i32;
        if d < -RESTART_BEHIND || (d < -(CAP as i32) && f.seq < OLD_RESTART_SEQS) {
            // far behind anything we could still play: the sender restarted its stream
            // (changed its audio settings → sequence numbers start over), or one packet came
            // very late. Follow a new stream instead of dropping everything it sends from
            // now on as "late"; leave the stream going on for one late packet
            if d < -RESTART_FAR {
                self.pending_n = 0;
                self.reset_to(f.seq);
                self.slots[Self::idx(f.seq)] = Some(f);
            } else {
                self.hold_restart(f);
            }
            return;
        }
        // (the stream goes on: what was held of a numbering behind it came late)
        if self.pending_n > 0 {
            self.stats.late += self.pending_n as u32;
            self.pending_n = 0;
        }
        if d < 0 {
            self.stats.late += 1;
            return;
        }
        if d as usize >= CAP {
            // sender restarted or a very long gap: start over from here
            self.reset_to(f.seq);
        } else if (f.seq.wrapping_sub(self.newest) as i32) > 0 {
            self.newest = f.seq;
        }
        self.slots[Self::idx(f.seq)] = Some(f);
    }

    /// A packet of a numbering far behind ours: held, and once `RESTART_CONFIRM` of it have
    /// come one after another (a few lost between them allowed), the new stream is played
    /// from the first of them.
    fn hold_restart(&mut self, f: Frame) {
        let goes_on = self.pending_n > 0
            && (1..=4).contains(&f.seq.wrapping_sub(self.pending[self.pending_n - 1].seq));
        if !goes_on {
            // (another numbering, or a packet out of the run: what was held came late)
            self.stats.late += self.pending_n as u32;
            self.pending_n = 0;
        }
        self.pending[self.pending_n] = f;
        self.pending_n += 1;
        if self.pending_n < RESTART_CONFIRM {
            return;
        }
        let n = std::mem::take(&mut self.pending_n);
        self.reset_to(self.pending[0].seq);
        for k in 0..n {
            let p = self.pending[k];
            if (p.seq.wrapping_sub(self.newest) as i32) > 0 {
                self.newest = p.seq;
            }
            self.slots[Self::idx(p.seq)] = Some(p);
        }
    }
}

#[cfg(test)]
mod tests;
