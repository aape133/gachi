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
        s.fill_centi.store(st.fill_centi, Relaxed);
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
    /// DAW mode: where on the clock the recording's timeline stands (see [`RecClock`])
    pub(super) rec_clock: RecClock,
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
    /// how much of your own sound is mixed in: 1 with the monitor on, 0 with it off, and on
    /// its way from one to the other for a few ms after the switch (see `glide`)
    pub(super) monitor_level: f32,
    /// tap for the feedback check (the others' mix we play, 12 kHz mono)
    pub(super) fb: (crate::feedback::Decimator, rtrb::Producer<f32>),
}

/// DAW mode: the moment on the clock a recording's timeline stands at, so that a stop of
/// the DAW (no block for a while: see `run_bridge`) gives the recording the part of the
/// stop it ran for, once. It was the whole time from the block before the stop to the one
/// after: a recording started in the stop took the time before it too (400 ms of it, in a
/// stop of 600), and one ended in it lost the silence up to its end.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct RecClock(Option<Instant>);

impl RecClock {
    /// A block was processed at `now`: the timeline (the recording's, or the next one's) is
    /// there.
    pub(super) fn block(&mut self, now: Instant) {
        self.0 = Some(now);
    }

    /// A recording starts at `at` while the DAW is stopped: its timeline begins there.
    pub(super) fn started_while_stopped(&mut self, at: Instant) {
        self.0 = Some(self.0.map_or(at, |c| c.max(at)));
    }

    /// The DAW goes on at `now` with a block of `frames`: the silence the recording takes
    /// before it.
    pub(super) fn resumed(&self, now: Instant, frames: u64, rate: u32) -> u64 {
        frames_between(self.0.unwrap_or(now), now, rate).saturating_sub(frames)
    }

    /// A recording ends at `at` while the DAW is stopped: the silence it takes at its end.
    pub(super) fn ended_while_stopped(&self, at: Instant, rate: u32) -> u64 {
        self.0.map_or(0, |c| frames_between(c, at, rate))
    }
}

/// DAW mode, between blocks (see `OutputProcessor::apply_commands_between`).
#[derive(Clone, Copy, Debug)]
pub(super) struct Between {
    /// when the last block came
    pub(super) last: Instant,
    /// how long without one is a stop of the DAW
    pub(super) stall: Duration,
    pub(super) rate: u32,
}

fn frames_between(from: Instant, to: Instant, rate: u32) -> u64 {
    (to.saturating_duration_since(from).as_secs_f64() * rate as f64).round() as u64
}

impl OutputProcessor {
    /// The DAW stopped processing for a while and goes on at `now`, with a block of
    /// `frames` (see `run_bridge`). What came from the others meanwhile waited in their
    /// rings: old sound now, which played on as if it were new (the start of the stop, a
    /// stop's length late). It goes, and their buffers start anew with what comes next. A
    /// recording keeps time: silence for the part of the stop it ran for (the writer fills
    /// the gap), so that its files match the clock and the time shown.
    pub(super) fn after_stall(&mut self, now: Instant, frames: u64, rate: u32) {
        for p in self.peers.iter_mut().flatten() {
            while p.rx.pop().is_ok() {}
            p.jitter.start_over();
        }
        if let Some(rec) = self.rec.as_mut() {
            rec.pos += self.rec_clock.resumed(now, frames, rate);
        }
    }

    /// DAW mode: a block of `frames` came at `now`, the one before it at `last` (see
    /// `run_bridge`). After a stop of the DAW (none for longer than `stall`), what was asked
    /// for in the stop happens first, as of when it was asked for, and then the stop is made
    /// up for ([`Self::after_stall`]): a recording ended in the stop keeps the silence up to
    /// its end, one started in it takes none of the stop before it, as when the DAW goes on
    /// later. Done in the block, as before, they were taken for a running DAW's whenever the
    /// DAW went on within the bridge's wait for a block (50 ms): a recording ended 315 ms
    /// into a stop kept 704 frames of its 15,824. `true` after a stop.
    pub(super) fn block_after(
        &mut self,
        last: Instant,
        now: Instant,
        frames: u64,
        rate: u32,
        stall: Duration,
    ) -> bool {
        if now.saturating_duration_since(last) <= stall {
            return false;
        }
        self.apply_commands_between(Some(Between { last, stall, rate }));
        self.after_stall(now, frames, rate);
        true
    }

    pub(super) fn apply_commands(&mut self) {
        self.apply_commands_between(None);
    }

    /// DAW mode, while no block comes (see `run_bridge`): a recording started now begins at
    /// the moment it was asked for, and one ended when the DAW had stopped (no block for
    /// longer than a stop takes, by the moment it was asked for) ends there, with the
    /// silence since its last block (see [`RecClock`]).
    pub(super) fn apply_commands_between(&mut self, between: Option<Between>) {
        let in_stop =
            |at: Instant| between.filter(|b| at.saturating_duration_since(b.last) > b.stall);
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
                    if between.is_some() {
                        self.rec_clock.started_while_stopped(tap.started);
                    }
                    if let Some(old) = self.rec.replace(tap) {
                        let _ = self.garbage_tx.push(Garbage::Rec(old));
                    }
                }
                Cmd::StopRec(at) => {
                    if let Some(mut tap) = self.rec.take() {
                        tap.flush_all();
                        if let Some(b) = in_stop(at) {
                            let silence = self.rec_clock.ended_while_stopped(at, b.rate);
                            if silence > 0 {
                                tap.pos += silence;
                                tap.end_at(tap.pos);
                            }
                        }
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
        // (switched, it comes and goes like every other level: cut in or out in the middle
        // of a note it was a click)
        let heard = self.local_monitor && self.params.monitor.load(Relaxed);
        let level = if heard { 1.0 } else { 0.0 };
        if settled(&mut self.monitor_level, level) {
            if heard {
                for (m, s) in mix.iter_mut().zip(scratch.iter()) {
                    *m += *s;
                }
            }
        } else {
            for (m, s) in mix
                .as_chunks_mut::<2>()
                .0
                .iter_mut()
                .zip(scratch.as_chunks::<2>().0)
            {
                let g = glide(&mut self.monitor_level, level, step);
                m[0] += s[0] * g;
                m[1] += s[1] * g;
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

/// The recording's part of a stop of the DAW, on a clock set by hand (48 kHz).
#[cfg(test)]
mod rec_clock_tests {
    use super::RecClock;
    use std::time::{Duration, Instant};

    const RATE: u32 = 48_000;
    const BLOCK: u64 = 64;

    fn ms(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    /// Stopped 400 ms, then a recording; the DAW goes on 200 ms after: 200 ms of silence
    /// up to the end of the first block, none of the 400 before.
    #[test]
    fn started_in_a_stop_takes_the_stop_from_its_start() {
        let t0 = Instant::now();
        let mut c = RecClock::default();
        c.block(t0);
        c.started_while_stopped(ms(t0, 400));
        assert_eq!(c.resumed(ms(t0, 600), BLOCK, RATE) + BLOCK, 9_600);
    }

    /// Recording, then the DAW stops; the recording is ended 400 ms on: it ends with them.
    #[test]
    fn ended_in_a_stop_takes_the_stop_up_to_its_end() {
        let t0 = Instant::now();
        let mut c = RecClock::default();
        c.block(t0);
        assert_eq!(c.ended_while_stopped(ms(t0, 400), RATE), 19_200);
    }

    /// Recording through a stop of 400 ms: all of it, as before.
    #[test]
    fn through_a_stop_takes_all_of_it() {
        let t0 = Instant::now();
        let mut c = RecClock::default();
        c.block(t0);
        assert_eq!(c.resumed(ms(t0, 400), BLOCK, RATE) + BLOCK, 19_200);
    }

    /// Two recordings in one stop: the second takes none of the first one's time.
    #[test]
    fn a_second_recording_in_the_stop_takes_none_of_the_first() {
        let t0 = Instant::now();
        let mut c = RecClock::default();
        c.block(t0);
        c.started_while_stopped(ms(t0, 100));
        assert_eq!(c.ended_while_stopped(ms(t0, 250), RATE), 7_200);
        c.started_while_stopped(ms(t0, 300));
        assert_eq!(c.resumed(ms(t0, 500), BLOCK, RATE) + BLOCK, 9_600);
    }
}
