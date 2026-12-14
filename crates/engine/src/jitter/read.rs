//! What the output callback asks for: the next frames of this peer, at our clock's
//! pace (`read_stereo`).

use super::*;

impl JitterBuffer {
    /// Fills `out` with interleaved stereo. Mono packets are duplicated to both channels.
    pub fn read_stereo(&mut self, out: &mut [f32]) {
        let mut o = 0;
        while o + 1 < out.len() {
            if self.cur_valid {
                o = self.play_segment(out, o);
                continue;
            }
            if self.advance() {
                self.note_phase(o / 2);
                continue;
            }
            // ran dry: keep the sound going (for up to 60 ms) while the buffer refills
            if self.declick && self.plc && self.plc_can_continue() {
                self.conceal_dry();
                continue;
            }
            self.fade_out(&mut out[o..]);
            return;
        }
    }

    /// Plays the segment in hand into `out` from sample `o` on, at the read ratio, until
    /// `out` is full or the segment ends. Says how far `out` is filled.
    pub(super) fn play_segment(&mut self, out: &mut [f32], mut o: usize) -> usize {
        let ch = 2usize;
        let frames = self.cur.frames;
        let step = self.ratio * self.base_ratio;
        while o + 1 < out.len() {
            let i = self.cur_pos as usize;
            if i >= frames {
                break;
            }
            let frac = (self.cur_pos - i as f64) as f32;
            let (l, r) = {
                let at = |k: usize| {
                    let b = k * ch;
                    (self.cur.data[b], self.cur.data[b + (ch - 1).min(1)])
                };
                // (on a sample, that sample: unless the highs must come out, as from a sender
                // at twice our rate, read on every other sample)
                if frac == 0.0 && self.sinc_level == LEVELS {
                    at(i)
                } else {
                    // the frames around the read position, weighted by a windowed sinc
                    let first = i as isize - (HALF as isize - 1);
                    let mut taps = [(0f32, 0f32); TAPS];
                    if first >= 0 && i + HALF < frames {
                        let d = &self.cur.data[first as usize * 2..(first as usize + TAPS) * 2];
                        for (t, f) in taps.iter_mut().zip(d.as_chunks::<2>().0) {
                            *t = (f[0], f[1]);
                        }
                    } else {
                        // neighbours may sit in the previous segment or the next packets
                        for (j, t) in taps.iter_mut().enumerate() {
                            let k = first + j as isize;
                            *t = if k < 0 {
                                self.tail[(TAIL as isize + k).max(0) as usize]
                            } else if (k as usize) < frames {
                                at(k as usize)
                            } else {
                                self.peek_next(k as usize - frames)
                                    .unwrap_or_else(|| at(frames - 1))
                            };
                        }
                    }
                    interpolate(self.sinc, &taps, frac)
                }
            };
            let (mut l, mut r) = (l, r);
            if self.seam && self.declick {
                // spread the jump from what we played last into this packet
                self.seam = false;
                self.smooth = (self.out_last.0 - l, self.out_last.1 - r);
                self.smooth_left = SMOOTH;
            }
            if self.smooth_left > 0 {
                let w = self.smooth_left as f32 / (SMOOTH + 1) as f32;
                l += self.smooth.0 * w;
                r += self.smooth.1 * w;
                self.smooth_left -= 1;
            }
            out[o] = l;
            out[o + 1] = r;
            self.out_last = (l, r);
            o += 2;
            self.cur_pos += step;
        }
        if self.cur_pos as usize >= frames {
            self.end_segment(frames);
        }
        o
    }

    /// The segment (of `frames`) has been played to its end: its last frames are kept for
    /// reads between the samples of the next one, which is now wanted.
    pub(super) fn end_segment(&mut self, frames: usize) {
        // (a segment shorter than the tail: the older frames stay, moved up)
        let keep = frames.min(TAIL);
        self.tail.copy_within(keep.., 0);
        for (t, f) in self.tail[TAIL - keep..].iter_mut().zip(
            self.cur.data[(frames - keep) * 2..frames * 2]
                .as_chunks::<2>()
                .0,
        ) {
            *t = (f[0], f[1]);
        }
        self.cur_pos -= frames as f64; // carry the fraction into the next packet
        self.cur_valid = false;
    }

    /// The buffer ran dry and the sound can be kept going: the next segment is made up.
    pub(super) fn conceal_dry(&mut self) {
        if !self.plc_on {
            self.plc_start();
            self.seam = true;
        }
        let frames = if self.last.frames > 0 {
            self.last.frames as usize
        } else {
            DEFAULT_PACKET_FRAMES as usize
        };
        self.plc_frame(frames);
        self.concealing = true;
        self.cur_valid = true;
    }

    /// Nothing to play: fades out from where the sound was, then silence, to the end of
    /// `rest`.
    pub(super) fn fade_out(&mut self, rest: &mut [f32]) {
        let (l0, r0) = if self.declick {
            self.out_last
        } else {
            (0.0, 0.0)
        };
        for (k, f) in rest.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let w = (SMOOTH as usize).saturating_sub(k + 1) as f32 / SMOOTH as f32;
            *f = [l0 * w, r0 * w];
        }
        if let Some(&[l, r]) = rest.as_chunks::<2>().0.last() {
            self.out_last = (l, r);
        }
        self.smooth_left = 0;
        // whatever plays next starts from here
        self.seam = true;
    }
}
