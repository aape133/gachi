//! The output callback: every peer's sound out of its jitter buffer, mixed, and out to
//! the device.

use super::*;

pub(super) struct PeerSlot {
    pub(super) id: PeerId,
    pub(super) rx: rtrb::Consumer<Frame>,
    pub(super) jitter: JitterBuffer,
    pub(super) handle: PeerHandle,
    /// the left and right gains in use (see `glide`)
    pub(super) gains: (f32, f32),
    /// what its packets carry now: 1 (mono) or 2 (a recording writes mono as mono)
    pub(super) channels: u8,
}

impl PeerSlot {
    /// Takes what came from the network since the last block, and reads one block of this
    /// peer's sound into `out` (interleaved stereo).
    pub(super) fn read(&mut self, now: u64, out: &mut [f32]) {
        while let Ok(f) = self.rx.pop() {
            self.channels = f.channels;
            self.jitter.push_at(f, f.at_us);
        }
        self.jitter.set_clock(now);
        let params = &self.handle.params;
        self.jitter
            .set_target_f(params.jitter_target.load(Relaxed) as f64 / 100.0);
        self.jitter.set_base_ratio(params.rate_ratio.load() as f64);
        self.jitter.read_stereo(out);
    }

    /// The buffer's figures, out to where the app reads them.
    pub(super) fn publish_stats(&self) {
        let st = self.jitter.stats();
        let s = &self.handle.stats;
        s.depth.store(st.depth, Relaxed);
        s.target.store(st.target, Relaxed);
        s.underruns.store(st.underruns, Relaxed);
        s.concealed.store(st.concealed, Relaxed);
        s.late.store(st.late, Relaxed);
        s.drift_ppm.store(st.drift_ppm, Relaxed);
        s.delivery_us.store(st.delivery_us, Relaxed);
    }

    /// Adds this peer's block (`sound`) to `mix` at its volume and pan, and shows its level.
    pub(super) fn mix_into(&mut self, mix: &mut [f32], sound: &[f32], any_solo: bool, step: f32) {
        let params = &self.handle.params;
        // constant-power pan, normalized so center = unity; muted (or not the solo) = 0
        let off = params.mute.load(Relaxed) || (any_solo && !params.solo.load(Relaxed));
        let gain = if off { 0.0 } else { params.gain.load() };
        let angle = (params.pan.load().clamp(-1.0, 1.0) + 1.0) * std::f32::consts::FRAC_PI_4;
        let gl = gain * angle.cos() * std::f32::consts::SQRT_2;
        let gr = gain * angle.sin() * std::f32::consts::SQRT_2;
        let (cl, cr) = (&mut self.gains.0, &mut self.gains.1);
        let frames_in = mix
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(sound.as_chunks::<2>().0);
        // the meter shows them as heard here, after the volume, mute, solo and pan (as a
        // DAW's channel meter does): levels are set against each other by looking. One
        // muted or turned all the way down shows nothing.
        let (mut peak_l, mut peak_r) = (0.0f32, 0.0f32);
        if settled(cl, gl) & settled(cr, gr) {
            if gl == 0.0 && gr == 0.0 {
                return;
            }
            for (m, s) in frames_in {
                let (l, r) = (s[0] * gl, s[1] * gr);
                m[0] += l;
                m[1] += r;
                peak_l = peak_l.max(l.abs());
                peak_r = peak_r.max(r.abs());
            }
        } else {
            for (m, s) in frames_in {
                let (l, r) = (s[0] * glide(cl, gl, step), s[1] * glide(cr, gr, step));
                m[0] += l;
                m[1] += r;
                peak_l = peak_l.max(l.abs());
                peak_r = peak_r.max(r.abs());
            }
        }
        // (one sending mono has a single bar, the left one: the louder side, so panning
        // them to the right does not empty it)
        if self.channels == 1 {
            peak_l = peak_l.max(peak_r);
            peak_r = peak_l;
        }
        self.handle.meter.update_stereo(&[peak_l, peak_r]);
    }
}

pub(super) struct OutputProcessor {
    pub(super) channels: usize,
    pub(super) cmd_rx: rtrb::Consumer<Cmd>,
    pub(super) garbage_tx: rtrb::Producer<Garbage>,
    pub(super) peers: Vec<Option<Box<PeerSlot>>>,
    pub(super) monitor_rx: rtrb::Consumer<f32>,
    /// own-sound frames the output wanted and the input had not given (startup; tests)
    pub(super) monitor_missing: u64,
    pub(super) params: Arc<SelfParams>,
    pub(super) meter: Arc<Meter>,
    pub(super) tone: ToneGen,
    pub(super) metro: Metronome,
    pub(super) metro_params: Arc<MetronomeParams>,
    pub(super) rec: Option<Box<RecTap>>,
    pub(super) limiter: crate::limiter::Limiter,
    /// the local-only sounds' own (metronome, test tone): see `Limiter::frame_over`
    pub(super) local_room: crate::limiter::Limiter,
    /// the recording's mix (see `MIX_TRACK`), and the limiter that keeps it within full scale
    pub(super) rec_mix: Vec<f32>,
    pub(super) rec_limiter: crate::limiter::Limiter,
    /// the master gain in use, and the per-sample step gains move by (see `glide`)
    pub(super) master: f32,
    pub(super) glide: f32,
    pub(super) mix: Vec<f32>,
    pub(super) scratch: Vec<f32>,
    pub(super) out_scratch: Vec<f32>,
    pub(super) cb: Arc<CallbackStats>,
    /// software monitoring may be mixed in (not in DAW mode)
    pub(super) local_monitor: bool,
    /// tap for the feedback check (the others' mix we play, 12 kHz mono)
    pub(super) fb: (crate::feedback::Decimator, rtrb::Producer<f32>),
}

impl OutputProcessor {
    /// The DAW stopped processing for a while and goes on (see `run_bridge`). What came
    /// from the others meanwhile waited in their rings: old sound now, which played on as if
    /// it were new (the start of the stop, a stop's length late). It goes, and their
    /// buffers start anew with what comes next. A recording keeps time: `missed` frames of
    /// silence (the writer fills the gap), so that its files match the clock and the time
    /// shown.
    pub(super) fn after_stall(&mut self, missed: u64) {
        for p in self.peers.iter_mut().flatten() {
            while p.rx.pop().is_ok() {}
            p.jitter.start_over();
        }
        if let Some(rec) = self.rec.as_mut() {
            rec.pos += missed;
        }
    }

    pub(super) fn apply_commands(&mut self) {
        while let Ok(cmd) = self.cmd_rx.pop() {
            match cmd {
                Cmd::AddPeer(slot) => match self.peers.iter_mut().find(|p| p.is_none()) {
                    Some(free) => *free = Some(slot),
                    None => {
                        let _ = self.garbage_tx.push(Garbage::Peer(slot));
                    }
                },
                Cmd::RemovePeer(id) => {
                    for p in self.peers.iter_mut() {
                        if p.as_ref().is_some_and(|s| s.id == id) {
                            if let Some(slot) = p.take() {
                                let _ = self.garbage_tx.push(Garbage::Peer(slot));
                            }
                        }
                    }
                }
                Cmd::StartRec(tap) => {
                    if let Some(old) = self.rec.replace(tap) {
                        let _ = self.garbage_tx.push(Garbage::Rec(old));
                    }
                }
                Cmd::StopRec => {
                    if let Some(mut tap) = self.rec.take() {
                        tap.flush_all();
                        let _ = self.garbage_tx.push(Garbage::Rec(tap));
                    }
                }
            }
        }
    }

    /// `out` is interleaved with `self.channels` channels, at most CHUNK frames.
    /// Your own sound for this block (interleaved stereo, `dst.len()` samples): what the
    /// input callback handed over in this buffer switch. Input runs first, so this is the
    /// block that just came in (nothing added); if the output ran first it is the previous
    /// one (one block). If more than a block extra piled up (the output ran without the input
    /// for a while), the newest block is kept.
    /// (A free function of the fields it needs: the caller holds other buffers of `self`.)
    pub(super) fn take_own_sound(rx: &mut rtrb::Consumer<f32>, missing: &mut u64, dst: &mut [f32]) {
        let need = dst.len();
        let avail = rx.slots();
        if avail > 2 * need {
            if let Ok(c) = rx.read_chunk(avail - need) {
                c.commit_all();
            }
        }
        let n = rx.slots().min(need);
        if let Ok(c) = rx.read_chunk(n) {
            let (a, b) = c.as_slices();
            dst[..a.len()].copy_from_slice(a);
            dst[a.len()..n].copy_from_slice(b);
            c.commit_all();
        }
        dst[n..].fill(0.0);
        *missing += ((need - n) / 2) as u64;
    }

    pub(super) fn process(&mut self, out: &mut [f32]) {
        self.apply_commands();
        let frames = out.len() / self.channels;
        let mix = &mut self.mix[..frames * 2];
        let scratch = &mut self.scratch[..frames * 2];
        mix.fill(0.0);

        let step = self.glide;
        let any_solo = self
            .peers
            .iter()
            .flatten()
            .any(|p| p.handle.params.solo.load(Relaxed));
        // (one time for this callback's reads: see `JitterBuffer::push_at`)
        let now = crate::frame::now_us();
        for (slot, p) in self.peers.iter_mut().enumerate() {
            let Some(p) = p else { continue };
            p.read(now, scratch);
            // (only the tracks picked on the cards. One switched on while recording starts
            // there: the writer fills what came before with silence, as for a late joiner)
            if let (Some(rec), true) = (self.rec.as_mut(), p.handle.params.rec.load(Relaxed)) {
                rec.write(slot + 1, p.id, scratch, p.channels); // pre-fader, as received
            }
            p.publish_stats();
            p.mix_into(mix, scratch, any_solo, step);
        }

        // the others' mix as it leaves (before our own sound, master and metronome): what must
        // never come back in what we send
        for m in mix.as_chunks::<2>().0 {
            if let Some(v) = self.fb.0.push(m[0], m[1]) {
                let _ = self.fb.1.push(v);
            }
        }

        // your own input: always read (keeps it current and feeds the recording),
        // mixed in only if software monitoring is on
        Self::take_own_sound(&mut self.monitor_rx, &mut self.monitor_missing, scratch);
        if let Some(rec) = self.rec.as_mut() {
            record_ours(
                rec,
                &self.params,
                &mut self.rec_limiter,
                &mut self.rec_mix,
                mix,
                scratch,
            );
        }
        if self.local_monitor && self.params.monitor.load(Relaxed) {
            for (m, s) in mix.iter_mut().zip(scratch.iter()) {
                *m += *s;
            }
        }

        let master = self.params.master.load();
        if settled(&mut self.master, master) {
            mix.iter_mut().for_each(|s| *s *= master);
        } else {
            for m in mix.as_chunks_mut::<2>().0 {
                let g = glide(&mut self.master, master, step);
                m[0] *= g;
                m[1] *= g;
            }
        }
        self.meter.update_stereo(mix);
        // never past full scale: the driver would hard-clip (no delay added)
        self.limiter.process(mix);
        // local-only sounds: not recorded, not sent, not affected by the master fader. On
        // top of the limited mix, turned down themselves where it leaves no room (else every
        // click pulled the band down with it)
        scratch.fill(0.0);
        self.tone.add(&self.params.test_tone, scratch);
        self.metro.add(&self.metro_params, scratch);
        for (m, s) in mix
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(scratch.as_chunks::<2>().0)
        {
            let (l, r) = self.local_room.frame_over((m[0], m[1]), (s[0], s[1]));
            *m = [l, r];
        }

        let pair = crate::params::decode_output(self.params.output_pair.load(Relaxed));
        route_out(out, mix, self.channels, pair);
    }
}

/// One block into the recording: our own sound (`own`, as the input handed it over), and
/// everyone together as heard here (`mix`: the others at their faders), made in `rec_mix`.
pub(super) fn record_ours(
    rec: &mut RecTap,
    params: &SelfParams,
    limiter: &mut crate::limiter::Limiter,
    rec_mix: &mut [f32],
    mix: &[f32],
    own: &[f32],
) {
    let frames = mix.len() / 2;
    if params.rec.load(Relaxed) {
        let mono =
            InputChannels::decode(params.input_map.load(Relaxed)).is_some_and(|m| m.is_mono());
        rec.write(0, SELF_TRACK, own, if mono { 1 } else { 2 });
    }
    if rec.mix {
        // everyone together, as heard here: the others at their faders, our own
        // sound (whether or not we monitor it), the master fader; no metronome, no
        // test tone. Kept within full scale by a limiter of its own (the files may
        // be 16 bit)
        let master = params.master.load();
        let out = &mut rec_mix[..frames * 2];
        for ((o, m), s) in out.iter_mut().zip(mix.iter()).zip(own.iter()) {
            *o = (*m + *s) * master;
        }
        limiter.process(out);
        rec.write(MAX_PEERS + 1, MIX_TRACK, out, 2);
    }
    rec.pos += frames as u64;
}

/// The stereo `mix` onto the device's `ch` interleaved outputs: on the two of `pair` (left,
/// right), silence on the others. A pair the device does not have (or one output named
/// twice) is its first two; a device with one output gets both sides, halved.
pub(super) fn route_out(out: &mut [f32], mix: &[f32], ch: usize, pair: (usize, usize)) {
    let (a, b) = if pair.0 < ch && pair.1 < ch && pair.0 != pair.1 {
        pair
    } else {
        (0, 1)
    };
    for (o, m) in out.chunks_exact_mut(ch).zip(mix.as_chunks::<2>().0) {
        if ch == 1 {
            o[0] = (m[0] + m[1]) * 0.5;
        } else {
            o.fill(0.0);
            o[a] = m[0];
            o[b] = m[1];
        }
    }
}

#[cfg(test)]
mod output_route_tests {
    use super::route_out;

    #[test]
    fn the_mix_goes_to_the_pair_picked_and_nowhere_else() {
        let mix = [0.5, -0.25, 0.1, 0.2];
        let mut out = [9.0f32; 12]; // (six outputs, two frames, with something left in them)
        route_out(&mut out, &mix, 6, (2, 3));
        assert_eq!(
            out,
            [0.0, 0.0, 0.5, -0.25, 0.0, 0.0, 0.0, 0.0, 0.1, 0.2, 0.0, 0.0]
        );
        // the sides the other way round, if asked so
        route_out(&mut out, &mix, 6, (5, 4));
        assert_eq!(out[..6], [0.0, 0.0, 0.0, 0.0, -0.25, 0.5]);
    }

    #[test]
    fn a_pair_the_device_lacks_is_its_first_two() {
        let mix = [0.5, -0.25];
        for pair in [(2, 3), (1, 2), (0, 0), (7, 0)] {
            let mut out = [9.0f32; 2];
            route_out(&mut out, &mix, 2, pair);
            assert_eq!(out, [0.5, -0.25], "{pair:?}");
        }
        // one output: both sides, halved
        let mut out = [9.0f32; 1];
        route_out(&mut out, &mix, 1, (2, 3));
        assert_eq!(out, [0.125]);
    }

    #[test]
    fn a_pair_survives_its_packing() {
        use crate::params::{decode_output, encode_output};
        for pair in [(0, 1), (2, 3), (30, 31), (5, 4)] {
            assert_eq!(decode_output(encode_output(pair)), pair);
        }
    }
}
