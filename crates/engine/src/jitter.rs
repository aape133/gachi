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
//!   sample played and the new one is spread over `SMOOTH` samples (~0.3 ms), never louder
//!   than the sound on either side of the jump, and running dry fades out over the same
//!   time instead of cutting to zero. No added delay.
//! - **Time-scaling**: when the buffer holds more than it should (after a stall everything
//!   sent meanwhile lands at once; the target was cut) the extra is not dropped but played
//!   a little faster: one pitch period at a time is folded into the next (overlap-add), up
//!   to a quarter of the stretch, until the delay is back. When the target is raised a lot,
//!   periods are doubled the same way instead of stopping to refill. Only what is beyond
//!   60 ms is dropped outright.
//! - Runs dry → underrun → re-prime at half the target. What the sender sent during the
//!   stall then lands at once: playback starts from the newest `target` packets of it, so
//!   the delay does not stay up by the stall's length.
//! - Target changes: one of a millisecond or more is there at once, by folding or
//!   doubling periods for what the fill is off the new target; smaller ones are left to
//!   the drift control. Where periods cannot be folded or doubled (time-scaling off, a
//!   stream that has only just begun) a big raise re-primes (one short gap) and a big cut
//!   drops the extra packets at once (one smoothed splice) instead of draining them at
//!   1 ms per second.
//! - Off the target: a fill that has been a packet or more off for a while (our output
//!   stood still for a moment, or the sender's) is made up for the same way, within a
//!   second (see `OFF_TARGET_FRAMES`).
//! - **Clock drift**: the sender's sound card never runs at exactly our rate (typically
//!   ±20–200 ppm), so the buffer slowly fills or drains. A slow controller watches the
//!   average fill and reads slightly faster or slower (linear interpolation, at most
//!   ±1000 ppm ≈ ±1.7 cents), so the buffer stays at its target without skips or dropouts.
//!   What a target change or a refill leaves to be worked off is not learnt as a clock
//!   difference (see `HOLD_MAX`).
//!   Once it is there, the packets' starts are moved toward the front of our reads (see
//!   `PHASE_MARGIN`): the same margin, up to a packet less delay. Once only: a clock
//!   difference takes them round the reads from there, and that is left to the read rate.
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

/// Slots (packets). Targets go up to half of this: 512 packets, 43 ms even with the
/// shortest packets a sound card has (16 frames at 192 kHz), enough for a bad Wi-Fi link
/// (~25 ms) with room to spare. (A slot holds one frame of up to 1 KB: 1 MB per peer.)
///
/// It was 256: a target stopped at 21 ms with 16-frame packets at 96 kHz (or 32 at
/// 192 kHz), where the automatic one goes to 40; and a stop of the link for 256 packets
/// (85 ms at 16 frames) was taken for a new stream, all that the buffer knew of this one
/// forgotten. (Only 8-frame packets from 176.4 kHz on still fall short: 21 ms.)
const CAP: usize = 1024;
/// How far behind what we play a packet must be to be a new stream's (its sender restarted
/// it: see `engine::input::first_seq`, which starts a quarter of the way round behind),
/// not a late one: the same as the network's duplicate window takes (`gachi-net`'s
/// `SeqWindow`). A packet 256 behind, 85 ms late at 16 frames, was taken for one before,
/// and everything waiting was thrown away for it.
const RESTART_BEHIND: i32 = 1000;
/// A sender up to 0.11 starts every new stream at 0: a packet among the first of the
/// numbering, more than `OLD_RESTART_BEHIND` behind what we play, is the start of its new
/// stream even nearer than `RESTART_BEHIND` (a stream that had lasted under a second or
/// so).
const OLD_RESTART_SEQS: u32 = 64;
const OLD_RESTART_BEHIND: i32 = 256;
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
/// Where periods cannot be folded or doubled (time-scaling off, or a raise when the
/// stream has only just begun): a target change this big (frames: 3 ms at 48 kHz,
/// whatever the packet size) is not left to the drift control, which moves 1 ms per
/// second: a raise re-primes (one short gap), a cut drops the extra packets at once (one
/// smoothed splice).
const BIG_CHANGE_FRAMES: u32 = 144;
/// A target change of this much, or one that leaves the fill this far off (frames: 1 ms
/// at 48 kHz), is not left to the drift control: what the fill is off the new target is
/// owed, and paid by folding or doubling a period. (No less than a period can be: see
/// `PITCH_MIN`.)
const KNOWN_CHANGE_FRAMES: u32 = 48;
/// The fill, averaged, this far off its target (frames; never less than a packet, nor
/// than `OFF_TARGET_SHARE` of the target, which a link that jitters much swings by) is
/// not left to the drift control either, whatever put it there: our output standing
/// still for a moment, the sender's, the network's delay moving. What it is off is owed,
/// and paid by folding or doubling periods like a target change. (8 ms too much took
/// the read rate 8 to 10 s to take off, where 10 ms, far over, were gone in half a
/// second; a few packets too little, 10 to 16 s, the margin short all the while.)
///
/// The long average (`FILL_ALPHA`) says that the fill has been off for a while, not
/// for a burst; how far it is off by now, a shorter one (`RECENT_ALPHA`: 50 packets).
/// By the long one alone a third of it was taken at a time, a second apart, and where
/// the fill was back already, what was no longer there.
const OFF_TARGET_FRAMES: u32 = 64;
const OFF_TARGET_SHARE: f64 = 0.25;
const RECENT_ALPHA: f64 = 0.02;
/// After a change that leaves the read rate something to work off (a target change of
/// `KNOWN_CHANGE_FRAMES` or more, of which a part of a period is left; a refill; the
/// far-over rule) the integral learns nothing for `HOLD_MIN` packets at least (the fill's
/// average has to find the new level first), and then until the fill is within
/// `LEARN_WITHIN` packets of its band, `HOLD_MAX` packets at most (three time constants
/// of the proportional part, which works it off: 10 s at 64 frames). What is being
/// worked off is no clock difference. Learnt as one (100 to 270 ppm, where the clocks
/// were the same) it was played on once the fill was back, down to two thirds of a
/// packet under the target, nearly empty at a small one, for the 20 to 45 s it took to
/// unlearn.
const HOLD_MIN: u32 = 1500;
const HOLD_MAX: u32 = 7500;
const LEARN_WITHIN: f64 = 0.25;
/// Packet length assumed before the first packet tells.
const DEFAULT_PACKET_FRAMES: u32 = 32;
/// The lengths in frames here are times, given as they are at 48 kHz (and good for
/// 44.1): at a sender's rate, or ours, of twice that or more they are taken as many
/// times (`rate_k`: 2 at 88.2 and 96 kHz, 4 at 176.4 and 192), by `at_rate` and
/// `smooth_len`. This is the most, and what the buffers that hold such lengths are
/// made for.
///
/// Taken as they stand at every rate, a sender at 96 kHz was filled in for half as long
/// (30 ms of made-up sound, not 60), no period under 120 Hz was found for it (a bass
/// note, a low string: filled in with the wrong repeat, caught up with on the wrong
/// one), and its buffer owed 30 ms at most; at 192 kHz, half of that again.
const MAX_RATE_K: usize = 4;

/// How many times the lengths given at 48 kHz are taken at `hz` (see `MAX_RATE_K`).
fn rate_k(hz: f64) -> usize {
    ((hz / 48_000.0).round() as usize).clamp(1, MAX_RATE_K)
}

/// Samples of ours a jump in the waveform is spread over (0.33 ms at 48 kHz).
const SMOOTH: u32 = 16;

/// Concealment: source frames of history kept (≈ 43 ms; here and below, frames at
/// 48 kHz: see `MAX_RATE_K`).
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
///
/// Once: when the fill is first steady after the stream started, caught up with
/// something or had its target changed, not again while it only plays. With a clock
/// difference a packet is not as long as a read, and the starts go round the reads on
/// their own, once for each packet's length the clocks part by (every 7 s at 200 ppm
/// and 64 frames). Moved back to the front each time round, a sender whose clock was
/// fast had a period folded away every few seconds for as long as it played (8 times in
/// 80 s at 200 ppm, 4 at 60), and that did what the read rate is for: the read rate
/// learnt half the difference or less (107 of 200 ppm, 21 of 60), where a slow sender's
/// was learnt in full with nothing folded.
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
    /// the packets that wait, averaged as the drift control measures them (hundredths of a
    /// packet; 0: nothing is playing). The target says what should wait: this, what does
    /// (less while a raise is being played up to, more after a stop until it is caught up
    /// with).
    pub fill_centi: u32,
    /// how often the sender's sound comes (µs between its deliveries, as they arrive: its
    /// buffer, or its packet when that is the longer); 0 until known. What the delay a
    /// listener hears depends on besides the fill: see `Session::view_of` in the app.
    pub delivery_us: u32,
}

/// The stereo frames being played: one packet, or several joined while time-scaling.
struct Seg {
    frames: usize,
    /// the frames it takes at the sender's rate (`SEG_MAX` at 48 kHz)
    cap: usize,
    data: Box<[f32]>,
}

impl Seg {
    fn new() -> Self {
        Self {
            frames: 0,
            cap: SEG_MAX,
            data: vec![0.0; SEG_MAX * MAX_RATE_K * 2].into_boxed_slice(),
        }
    }

    fn load(&mut self, f: &Frame) {
        self.frames = 0;
        self.append(f);
    }

    /// Adds a packet (mono doubled) if it fits.
    fn append(&mut self, f: &Frame) -> bool {
        let n = f.frames as usize;
        if self.frames + n > self.cap {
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
    /// the fill as the drift control measures it (with what is owed, and what is on its
    /// way), averaged over `FILL_ALPHA`'s time and over `RECENT_ALPHA`'s
    fill_avg: Option<f64>,
    fill_recent: Option<f64>,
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
    /// packets for which the integral learns nothing at most (see `HOLD_MAX`)
    hold: u32,
    /// where the stream was when `start_over` was told (the next packet may go on from it)
    left_at: Option<u32>,
    ratio: f64,
    /// source rate / our rate (1.0 when both run at the same rate)
    base_ratio: f64,
    /// our rate (Hz; 48 kHz unless told), and how many times the lengths given at 48 kHz
    /// are taken at the sender's rate and at ours (see `MAX_RATE_K`)
    out_rate: f64,
    k: usize,
    out_k: u32,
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
    /// the sample the jump being spread started from (see `read::eased`)
    smooth_from: (f32, f32),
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
    /// the starts were moved to the front since the stream last started, caught up with
    /// something or had its target changed (see `PHASE_MARGIN`)
    phase_done: bool,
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
            fill_recent: None,
            now_us: 0,
            arrived_us: 0,
            delivery: 0,
            gap_us: 0.0,
            gap_sq: 0.0,
            per_delivery: 0.0,
            integral: 0.0,
            hold: 0,
            left_at: None,
            ratio: 1.0,
            base_ratio: 1.0,
            out_rate: 48_000.0,
            k: 1,
            out_k: 1,
            tail: [(0.0, 0.0); TAIL],
            sinc: sinc_table(),
            sinc_level: LEVELS,
            out_last: (0.0, 0.0),
            seam: false,
            smooth: (0.0, 0.0),
            smooth_left: 0,
            smooth_from: (0.0, 0.0),
            concealing: false,
            declick: true,
            trim: 0,
            refill: false,
            hist: vec![(0.0, 0.0); HIST * MAX_RATE_K].into_boxed_slice(),
            hist_w: 0,
            hist_n: 0,
            plc_tmpl: vec![(0.0, 0.0); HIST * MAX_RATE_K].into_boxed_slice(),
            plc_period: PITCH_MIN,
            plc_len: PITCH_MIN,
            plc_loop: PITCH_MIN,
            plc_pos: 0,
            plc_t: 0,
            plc_on: false,
            xfade_left: 0,
            pitch_buf: vec![0.0; (PITCH_WIN + PITCH_MAX) * MAX_RATE_K].into_boxed_slice(),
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
            phase_done: false,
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
        if packets == old_f {
            return; // (the engine tells it at every read)
        }
        self.target_f = packets;
        self.phase_done = false;
        let pf = self.packet_frames();
        // a change first takes back what an earlier one the other way still owes. What is
        // owed is counted into the fill: a raise not yet paid, left standing when the
        // target came down again, read as sound held too much, and the control played
        // faster for it until the buffer was empty
        let moved = ((packets - old_f) * pf as f64).round() as i64;
        let back = if moved < 0 {
            (-moved).min(self.insert_debt as i64)
        } else {
            -moved.min(self.remove_debt as i64)
        };
        self.owe_known(back);
        let big = self.at_rate32(BIG_CHANGE_FRAMES).div_ceil(pf);
        let grow = new.saturating_sub(self.target);
        // what the buffer holds beyond the new target, on average (whole packets)
        let excess = self.fill_avg.map_or(0.0, |a| a - packets).floor().max(0.0) as u32;
        self.target = new;
        self.prime_at = new;
        self.trim = 0;
        if !self.primed {
            self.forget_fill();
            return;
        }
        // The fill's average stays (with the learned clock drift in `integral`): it is of
        // the fill, whatever the target, and against the new target it says at once how
        // far off the fill is. (Started over at each change, it hid that for a second: of
        // small changes a second apart, as the app comes down, none was ever seen to
        // have added up, and all of it was left to the read rate.)
        let off = self
            .fill_avg
            .map_or(-moved, |a| ((a - packets) * pf as f64) as i64);
        let known = self.at_rate32(KNOWN_CHANGE_FRAMES) as i64;
        if moved.abs() < known && off.abs() < known {
            return; // a small nudge: the drift control follows by itself
        }
        // (what is worked off from here on is no clock difference to learn)
        self.hold = HOLD_MAX;
        if self.scaling() {
            // A change of a millisecond or more, or one that leaves the fill that far off
            // (small ones add up): what the fill is off the new target, by its average,
            // is owed, and paid at once by folding or doubling a period. (Left to the read
            // rate, a packet more took a second for its first half and a quarter of a
            // minute for the rest: near its band the control hardly pulls.) By the
            // average, not by the change: a cut must never take more than is there. Too
            // little can only be made up for from what was played: with not enough of
            // that yet, see below.
            if off.abs() < self.at_rate(PITCH_MIN) as i64 {
                return;
            }
            if off > 0 || self.hist_n >= self.at_rate(PITCH_MAX) {
                self.owe_known(off);
                return;
            }
        }
        // a much bigger target means the network got worse, and nothing can be doubled
        // (time-scaling off, or the stream has only just begun): wait once for the buffer
        // to fill (one short gap) instead of crawling there at -1000 ppm for seconds
        // while still running dry
        if grow >= big {
            self.primed = false;
            self.forget_fill();
        }
        // much smaller (the network is better again, or the first measurement is in),
        // with time-scaling off: drop the extra delay at once rather than over many seconds
        if excess >= big && !self.scaling() {
            self.trim = excess;
        }
    }

    /// `owe`, where the fill's averages are known to move with it: what is owed is
    /// counted into the fill at once, and they are of that.
    fn owe_known(&mut self, frames: i64) {
        let had = self.remove_debt as i64 - self.insert_debt as i64;
        self.owe(frames);
        let got = self.remove_debt as i64 - self.insert_debt as i64 - had;
        self.fill_moved(-(got as f64) / self.packet_frames() as f64);
    }

    /// The fill is known to be `by` packets more from here on.
    fn fill_moved(&mut self, by: f64) {
        self.fill_avg = self.fill_avg.map(|a| a + by);
        self.fill_recent = self.fill_recent.map(|a| a + by);
    }

    /// What the fill was on average says nothing of what it is from here on.
    fn forget_fill(&mut self) {
        self.fill_avg = None;
        self.fill_recent = None;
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
            self.forget_fill();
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
            self.follow_rate();
        }
    }

    /// Our sample rate (48 kHz unless told). With the sender's rate over ours
    /// (`set_base_ratio`) it says the sender's, which the lengths in frames go by (see
    /// `MAX_RATE_K`).
    pub fn set_output_rate(&mut self, hz: u32) {
        if hz == 0 || hz as f64 == self.out_rate {
            return;
        }
        self.out_rate = hz as f64;
        self.out_k = rate_k(self.out_rate) as u32;
        // (a jump being spread just now: its length was the other rate's)
        self.smooth_left = 0;
        self.follow_rate();
    }

    /// The lengths in frames follow the sender's rate.
    fn follow_rate(&mut self) {
        let k = rate_k(self.base_ratio * self.out_rate);
        if k == self.k {
            return;
        }
        self.k = k;
        self.cur.cap = SEG_MAX * k;
        // what was kept and counted at the other rate's lengths: the sound played so far
        // (its history is as long as this rate's now), made-up sound and its fade, what
        // is owed
        self.hist_n = 0;
        self.hist_w = 0;
        self.plc_on = false;
        self.xfade_left = 0;
        self.remove_debt = 0;
        self.insert_debt = 0;
        self.forget_phase();
        self.phase_done = false;
    }

    /// `frames` at 48 kHz, as frames at the sender's rate (see `MAX_RATE_K`).
    fn at_rate(&self, frames: usize) -> usize {
        frames * self.k
    }

    fn at_rate32(&self, frames: u32) -> u32 {
        frames * self.k as u32
    }

    /// The history's length at the sender's rate.
    fn hist_len(&self) -> usize {
        HIST * self.k
    }

    /// `SMOOTH` at our rate.
    fn smooth_len(&self) -> u32 {
        SMOOTH * self.out_k
    }

    pub fn stats(&self) -> JitterStats {
        let drift_ppm = ((self.ratio - 1.0) * 1e6).round() as i32;
        // (the average counts what is owed as paid: here it is what waits now)
        let owed =
            (self.remove_debt as f64 - self.insert_debt as f64) / self.packet_frames() as f64;
        let fill_centi = match self.fill_avg {
            Some(a) if self.primed => (((a + owed) * 100.0).round() as u32).max(1),
            _ => 0,
        };
        JitterStats {
            depth: self.buffered(),
            target: self.target,
            drift_ppm,
            fill_centi,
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
            self.go_on_at(next);
            self.left_at = Some(next);
        }
        self.next = None;
    }

    /// The stream that was playing goes on at `seq`, with nothing of what waited (a gap
    /// longer than the buffer holds, or our own output stood still that long): started as
    /// a new one is, but the two clocks are the same two, and what was learnt of their
    /// difference stays. (Forgotten, it was learnt again from nothing over the next ten
    /// or twenty seconds, the fill off its target by what the difference asks meanwhile.)
    fn go_on_at(&mut self, seq: u32) {
        let learnt = self.integral;
        self.reset_to(seq);
        self.integral = learnt;
        self.ratio = 1.0 + learnt;
    }

    fn reset_to(&mut self, seq: u32) {
        self.slots.iter_mut().for_each(|s| *s = None);
        self.next = Some(seq);
        self.newest = seq;
        self.primed = false;
        self.prime_at = self.target;
        self.refill = false;
        self.trim = 0;
        self.forget_fill();
        self.integral = 0.0;
        self.hold = 0;
        self.ratio = 1.0;
        self.remove_debt = 0;
        self.insert_debt = 0;
        // a new stream: nothing of the old one to continue
        self.hist_n = 0;
        self.plc_on = false;
        self.xfade_left = 0;
        self.forget_phase();
        self.phase_done = false;
    }

    /// Called once per played packet: steer the read rate so the average fill sits at target.
    fn update_drift(&mut self, buffered: u32) {
        if !self.drift {
            return;
        }
        // (a debt too small to fold a period for is left to this control: under a ms)
        let least = self.at_rate(PITCH_MIN) as u32;
        if self.remove_debt < least {
            self.remove_debt = 0;
        }
        if self.insert_debt < least {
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
        let recent = self.fill_recent.unwrap_or(self.target_f);
        let recent = recent + (fill - recent) * RECENT_ALPHA;
        self.fill_recent = Some(recent);
        // far off the target for a while, with nothing owed: what it is off by now is
        // owed from here on (see `OFF_TARGET_FRAMES`). (Too little is made up for by
        // doubling periods of what was played: not before there is enough of that.)
        if self.scaling() && self.remove_debt == 0 && self.insert_debt == 0 {
            let limit = (self.at_rate32(OFF_TARGET_FRAMES) as f64 / pf)
                .max(1.0)
                .max(self.target_f * OFF_TARGET_SHARE);
            if (avg - self.target_f).abs() >= limit {
                self.fill_avg = Some(recent);
                let off = ((recent - self.target_f) * pf) as i64;
                let least = least as i64;
                if off >= least || (off <= -least && self.hist_n >= self.at_rate(PITCH_MAX)) {
                    self.owe_known(off);
                }
            }
        }
        let avg = self.fill_avg.unwrap_or(self.target_f);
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
        // nor from what a change left to be worked off (see `HOLD_MAX`)
        if self.hold > 0 {
            self.hold -= 1;
            if beyond.abs() <= LEARN_WITHIN && self.hold <= HOLD_MAX - HOLD_MIN {
                self.hold = 0;
            }
        }
        if err.abs() < INTEGRATE_WITHIN && !saturated && self.hold == 0 {
            self.integral = (self.integral + beyond * KI).clamp(-MAX_CORRECTION, MAX_CORRECTION);
        }
        self.ratio = 1.0 + (beyond * KP + self.integral).clamp(-MAX_CORRECTION, MAX_CORRECTION);
        // steady in the band (the last window's packets too, not only the long average: a
        // fill stepping between two counts either side of it is left alone, its starts sit
        // at the step): packets that start a period or more past the front of the reads
        // are moved there (see `PHASE_MARGIN`)
        let steady = beyond == 0.0
            && !self.phase_done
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
            if over >= self.at_rate(PITCH_MIN) as f64 {
                self.owe(over as i64);
                self.phase_seen = None;
            }
            // (looked at: from here on they are left where the two clocks take them)
            self.phase_done = true;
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

    /// Frame `k` of what plays after the segment in hand, as it will be played, if that can
    /// be told: the packets waiting, or, out of made-up sound, what `crossfade_in` will
    /// make of them.
    ///
    /// A read between two samples at the end of a segment weighs the first frames of what
    /// follows. After made-up sound those were taken from the real packet as it came,
    /// though it is played faded in from the made-up stream: the sample between the last
    /// made-up one and the first real one came out as nearly all the packet's own first,
    /// a tick each time real sound came back (the wave bent 35 times as sharply there as
    /// anywhere else in it). And with no packet there, the last sample was held where the
    /// made-up stream goes on.
    fn after_segment(&self, k: usize) -> Option<(f32, f32)> {
        let real = self.peek_next(k);
        if !(self.declick && self.plc && self.plc_on) {
            return real;
        }
        // frames of the fade still to come when the next packet starts: all of it out of
        // made-up sound, the rest of it while real sound is already being faded in
        let xfade = self.at_rate32(XFADE) as usize;
        let left = if self.concealing {
            xfade
        } else {
            self.xfade_left as usize
        };
        if !self.concealing && left == 0 {
            return real;
        }
        match real {
            Some(r) if k >= left => Some(r),
            Some(r) => {
                let w = (xfade - left + k + 1) as f32 / (xfade + 1) as f32;
                let m = self.plc_peek(k);
                Some((r.0 * w + m.0 * (1.0 - w), r.1 * w + m.1 * (1.0 - w)))
            }
            // (the made-up stream goes on only out of made-up sound: after real sound a
            // new one starts, smoothed into)
            None if self.concealing => Some(self.plc_peek(k)),
            None => None,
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
            // (after `start_over`: the stream that was playing, if it goes on from there)
            let ahead = |was: u32| (0..RESTART_FAR).contains(&(f.seq.wrapping_sub(was) as i32));
            if self.left_at.take().is_some_and(ahead) {
                self.go_on_at(f.seq);
            } else {
                self.reset_to(f.seq);
            }
            self.slots[Self::idx(f.seq)] = Some(f);
            return;
        };
        let d = f.seq.wrapping_sub(next) as i32;
        if d < -RESTART_BEHIND || (d < -OLD_RESTART_BEHIND && f.seq < OLD_RESTART_SEQS) {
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
            // more than the buffer holds ahead: start over from here. After a very long
            // gap the stream is the one that was playing; a numbering further on than any
            // gap is another's
            if d < RESTART_FAR {
                self.go_on_at(f.seq);
            } else {
                self.reset_to(f.seq);
            }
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
