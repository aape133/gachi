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
}

/// Blocks of one size in a row before the automatic packet size goes by it.
pub(super) const AUTO_STEADY_BLOCKS: u32 = 4;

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
            self.seq = self.seq.wrapping_add(1);
            self.acc_pos = 0;
        }
        self.acc_ch = out_ch;
        self.packet_frames = self.want;
        self.cb.packet.store(self.want as u32, Relaxed);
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
            let l = (frame[a] + center) * gain;
            let r = (frame[b] + center) * gain;
            peak_l = peak_l.max(l.abs());
            peak_r = peak_r.max(r.abs());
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
                self.seq = self.seq.wrapping_add(1);
                self.acc_pos = 0;
            }
        }
        self.meter.update_stereo(&[peak_l, peak_r]);
        for (c, &p) in ch_peaks[..metered].iter().enumerate() {
            self.input_meters.update(c, p);
        }
    }
}
