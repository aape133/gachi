//! The input callback: your sound, from the device into packets (and into your own
//! monitor).

use super::*;

pub(super) struct InputProcessor {
    pub(super) channels: usize,
    pub(super) map: InputChannels,
    pub(super) map_code: u64,
    /// the input gain in use, and the per-sample step it moves by (see `glide`)
    pub(super) gain: f32,
    pub(super) glide: f32,
    pub(super) packet_frames: usize,
    /// the packet size follows the block
    pub(super) auto: bool,
    /// the packet size to go on with, from the next packet that starts
    pub(super) want: usize,
    /// (frames, how many in a row) of the blocks as they come
    pub(super) block: (usize, u32),
    pub(super) acc: Frame,
    pub(super) acc_pos: usize,
    /// channels the packet under way is being filled as (1 or 2)
    pub(super) acc_ch: usize,
    pub(super) seq: u32,
    pub(super) sink: Box<dyn PacketSink>,
    pub(super) monitor_tx: rtrb::Producer<f32>,
    pub(super) params: Arc<SelfParams>,
    pub(super) meter: Arc<Meter>,
    pub(super) input_meters: Arc<ChannelMeters>,
    pub(super) scratch: Vec<f32>,
    pub(super) cb: Arc<CallbackStats>,
    /// tap for the feedback check (what we send, 12 kHz mono)
    pub(super) fb: (crate::feedback::Decimator, rtrb::Producer<f32>),
    /// keeps what is sent within full scale (see `process`)
    pub(super) limiter: crate::limiter::Limiter,
}

/// Blocks of one size in a row before the automatic packet size goes by it.
pub(super) const AUTO_STEADY_BLOCKS: u32 = 4;

/// The packet number the last stream would have sent next (see [`first_seq`]). (So that
/// the first stream of the app starts at 0.)
static NEXT_SEQ: AtomicU32 = AtomicU32::new(1 << 30);

/// The first packet number of a new stream: a quarter of the way round behind where the
/// one before got to. Every receiver takes a number more than 1000 behind the newest it
/// had for a new stream and starts over with it; a nearer one is a late packet or a copy,
/// and goes. Started at 0 every time, a stream opened within a second or so of the one
/// before (two quick changes of buffer or device, a driver that resets twice) began behind
/// where that short one had got to: everyone dropped its first packets as old ones, for as
/// long as the short one had lasted.
pub(super) fn first_seq() -> u32 {
    far_behind(NEXT_SEQ.load(Relaxed))
}

/// A packet number a quarter of the way round behind `next` (see [`first_seq`]).
pub(super) fn far_behind(next: u32) -> u32 {
    next.wrapping_sub(1 << 30)
}

impl InputProcessor {
    /// At the start of a block: go on with the packet size wanted. What is left of the
    /// last packet goes out short, once, so that from here on packets end where blocks end
    /// (carried over, that rest would ride along for good: every packet that much late).
    ///
    /// The same when the input turns mono or stereo with a packet under way: what is in it
    /// was laid out the other way (going on in it sent one packet of scrambled sound).
    #[inline]
    pub(super) fn follow(&mut self, out_ch: usize) {
        let widened = self.acc_pos > 0 && self.acc_ch != out_ch;
        if self.packet_frames == self.want && !widened {
            self.acc_ch = out_ch;
            return;
        }
        if self.acc_pos > 0 {
            self.acc.seq = self.seq;
            self.acc.frames = self.acc_pos as u16;
            self.acc.channels = self.acc_ch as u8;
            self.sink.send(&self.acc);
            self.next_seq();
            self.acc_pos = 0;
        }
        self.acc_ch = out_ch;
        self.packet_frames = self.want;
        self.cb.packet.store(self.want as u32, Relaxed);
    }

    /// On to the next packet number (kept for the next stream too: see [`first_seq`]).
    #[inline]
    fn next_seq(&mut self) {
        self.seq = self.seq.wrapping_add(1);
        NEXT_SEQ.store(self.seq, Relaxed);
    }

    pub(super) fn process(&mut self, data: &[f32]) {
        // a new channel choice takes effect at once, without reopening the device
        let code = self.params.input_map.load(Relaxed);
        if code != self.map_code {
            if let Some(m) = InputChannels::decode(code) {
                self.map = m;
            }
            self.map_code = code;
        }
        let target = if self.params.muted.load(Relaxed) {
            0.0
        } else {
            self.params.input_gain.load()
        };
        let steady = settled(&mut self.gain, target);
        let ch = self.channels;
        if self.auto {
            // the block the device (or the DAW) really hands over: the buffer asked for is
            // not always the one given, and a DAW changes it as it likes. One that holds
            // for a few blocks counts; a host that varies it block by block keeps what it had
            let n = data.len() / ch;
            self.block = if n == self.block.0 {
                (n, self.block.1.saturating_add(1))
            } else {
                (n, 1)
            };
            if self.block.1 == AUTO_STEADY_BLOCKS {
                self.want = auto_packet_frames(n).min(MAX_FRAMES);
            }
        }
        let at = |i: usize| i.min(ch - 1);
        // (channels sent, left source, right source, centered mono source, its gain)
        let (out_ch, a, b, m, mg) = match self.map {
            InputChannels::Mono(i) => (1, at(i), at(i), 0, 0.0),
            InputChannels::Stereo(i, j) => (2, at(i), at(j), 0, 0.0),
            // mic panned center at equal power, pair at unity on top
            InputChannels::Mix { mono, pair: (i, j) } => {
                (2, at(i), at(j), at(mono), std::f32::consts::FRAC_1_SQRT_2)
            }
        };
        self.follow(out_ch);
        let (mut peak_l, mut peak_r) = (0f32, 0f32);
        let metered = ch.min(MAX_INPUT_METERS);
        let mut ch_peaks = [0f32; MAX_INPUT_METERS];

        for frame in data.chunks_exact(ch) {
            for (p, s) in ch_peaks[..metered].iter_mut().zip(frame) {
                *p = p.max(s.abs());
            }
            let center = frame[m] * mg;
            let gain = if steady {
                target
            } else {
                glide(&mut self.gain, target, self.glide)
            };
            let (l, r) = ((frame[a] + center) * gain, (frame[b] + center) * gain);
            // (the meter reads it before the limiter: one that keeps reaching the top is
            // turned up too far)
            peak_l = peak_l.max(l.abs());
            peak_r = peak_r.max(r.abs());
            // never past full scale on the way out: the gain knob turned up, or a mic and a
            // pair added up, went over it, and the packet cut every crest off flat (harsh in
            // everyone's ears). The output's limiter, with no delay; what is sent, heard
            // back and recorded as our own track is this.
            let (l, r) = self.limiter.frame(l, r);
            if let Some(v) = self.fb.0.push(l, r) {
                let _ = self.fb.1.push(v);
            }
            // to the output side for monitoring and recording, as it comes
            let _ = self.monitor_tx.push(l);
            let _ = self.monitor_tx.push(r);
            if out_ch == 1 {
                self.acc.data[self.acc_pos] = l;
            } else {
                self.acc.data[self.acc_pos * 2] = l;
                self.acc.data[self.acc_pos * 2 + 1] = r;
            }
            self.acc_pos += 1;
            if self.acc_pos == self.packet_frames {
                self.acc.seq = self.seq;
                self.acc.frames = self.packet_frames as u16;
                self.acc.channels = out_ch as u8;
                self.sink.send(&self.acc);
                self.next_seq();
                self.acc_pos = 0;
            }
        }
        self.meter.update_stereo(&[peak_l, peak_r]);
        for (c, &p) in ch_peaks[..metered].iter().enumerate() {
            self.input_meters.update(c, p);
        }
    }
}
