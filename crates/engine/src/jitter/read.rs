//! What the output callback asks for: the next frames of this peer, at our clock's
//! pace (`read_stereo`).

use super::*;

/// The frames a read near one end of a segment weighs, in one row (interleaved stereo):
/// some of the segment's own, and those of the segment before or of what follows. `ROW`
/// frames take every read near one end.
pub(super) const ROW: usize = TAPS - 1 + HALF;
pub(super) type Row = [f32; ROW * 2];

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
        let frames = self.cur.frames;
        let step = self.ratio * self.base_ratio;
        let sinc = self.sinc;
        // (on a sample, that sample: unless the highs must come out, as from a sender at
        // twice our rate, read on every other sample)
        let as_it_is = self.sinc_level == LEVELS;
        // the frames around the segment's start and around its end (see `Row`): put
        // together at the first read near that end
        let (mut start, mut end): (Option<Row>, Option<Row>) = (None, None);
        while o + 1 < out.len() {
            let i = self.cur_pos as usize;
            if i >= frames {
                break;
            }
            let frac = (self.cur_pos - i as f64) as f32;
            let here = (self.cur.data[i * 2], self.cur.data[i * 2 + 1]);
            let (mut l, mut r) = if frac == 0.0 && as_it_is {
                here
            } else {
                // the frames around the read position, weighted by a windowed sinc: all of
                // them in this segment, or some in the previous one or in what follows
                let taps = if i >= TAIL && i + HALF < frames {
                    taps_from(&self.cur.data, i - TAIL)
                } else if i < TAIL {
                    // (the row starts `TAIL` frames before the segment)
                    let row = start.get_or_insert_with(|| self.row(frames, -(TAIL as isize)));
                    taps_from(row, i)
                } else {
                    // (the row ends `HALF` frames after the segment)
                    let from = frames as isize - (TAPS as isize - 1);
                    let row = end.get_or_insert_with(|| self.row(frames, from));
                    taps_from(row, i + HALF - frames)
                };
                taps.map_or(here, |t| interpolate(sinc, t, frac))
            };
            if self.seam && self.declick {
                // spread the jump from what we played last into this packet
                self.seam = false;
                self.smooth = (self.out_last.0 - l, self.out_last.1 - r);
                self.smooth_from = self.out_last;
                self.smooth_left = self.smooth_len();
            }
            if self.smooth_left > 0 {
                let w = self.smooth_left as f32 / (self.smooth_len() + 1) as f32;
                l = eased(l, self.smooth.0 * w, self.smooth_from.0);
                r = eased(r, self.smooth.1 * w, self.smooth_from.1);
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

    /// `ROW` frames in a row, of which `from` is the place of the first in the segment in
    /// hand (of `frames`): under 0, the last frames of the segment before; past its end,
    /// the first of what follows (see [`Row`]).
    ///
    /// Made once for a call of `play_segment`: nothing it is made from changes in one (the
    /// packets come in before the read, and what plays after the segment is told from them
    /// and from where the made-up sound stands). Each read near an end of the segment
    /// looked its neighbours up one by one before, up to 12 of them in the packets waiting:
    /// with packets of 32 frames that is 23 reads of every 32, with packets of 16 all of
    /// them, and a fifth to a quarter of what a read between samples took.
    pub(super) fn row(&self, frames: usize, from: isize) -> Row {
        let seg = &self.cur.data[..frames * 2];
        // (what follows is not here yet, or cannot be told: the segment's last frame goes on)
        let last = seg
            .as_chunks::<2>()
            .0
            .last()
            .map_or((0.0, 0.0), |f| (f[0], f[1]));
        let mut row = [0f32; ROW * 2];
        for (j, d) in row.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let k = from + j as isize;
            let (l, r) = if k < 0 {
                self.tail[(TAIL as isize + k).max(0) as usize]
            } else if (k as usize) < frames {
                (seg[k as usize * 2], seg[k as usize * 2 + 1])
            } else if (k as usize) < frames + HALF {
                self.after_segment(k as usize - frames).unwrap_or(last)
            } else {
                // (further than any read reaches)
                last
            };
            *d = [l, r];
        }
        row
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
        let len = self.smooth_len() as usize;
        for (k, f) in rest.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let w = len.saturating_sub(k + 1) as f32 / len as f32;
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

/// The `TAPS` frames of `row` (interleaved stereo) from its frame `first` on.
#[inline]
fn taps_from(row: &[f32], first: usize) -> Option<&[f32; TAPS * 2]> {
    row.get(first * 2..)?.first_chunk()
}

/// `new` with `offset` on it (what is left of a jump being spread), kept within the level
/// on either side of the jump: `from`, the sample the jump started from, and `new` itself.
///
/// In a sound full of highs the last sample played and the first new one can be a whole
/// swing apart. That much on top of the new sound came out louder than the sound itself
/// where a packet was lost: a cymbal-like sound 2 to 3 dB over its own level, a bare high
/// note up to 8 dB. From a peer near full scale it had the output's limiter turn everyone
/// down for a moment. Where the sum stays within the two levels (a sound that goes on
/// more or less where it was) it is as before.
#[inline]
pub(super) fn eased(new: f32, offset: f32, from: f32) -> f32 {
    let top = from.abs().max(new.abs());
    (new + offset).min(top).max(-top)
}
