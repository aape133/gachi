//! Catching up without dropping sound: a stretch of what is buffered is played with
//! one pitch period folded away.

use super::*;

impl JitterBuffer {
    /// Time-scaling is on (with the concealment; the packet-logic tests run without).
    pub(super) fn scaling(&self) -> bool {
        self.declick && self.plc && self.scale
    }

    pub(super) fn packet_frames(&self) -> u32 {
        if self.last.frames > 0 {
            self.last.frames as u32
        } else {
            DEFAULT_PACKET_FRAMES
        }
    }

    /// Books `frames` to play faster for (positive: the buffer holds that much too much) or
    /// slower for (negative). The two cancel. Returns the frames beyond `MAX_DEBT`, which
    /// the caller drops outright.
    pub(super) fn owe(&mut self, frames: i64) -> u32 {
        let net = self.remove_debt as i64 - self.insert_debt as i64 + frames;
        let over = (net - MAX_DEBT as i64).max(0);
        let net = net.clamp(-(MAX_DEBT as i64), MAX_DEBT as i64);
        self.remove_debt = net.max(0) as u32;
        self.insert_debt = (-net).max(0) as u32;
        over as u32
    }

    /// Books `packets` too many: as a debt to play faster for, dropping only what is beyond
    /// `MAX_DEBT`. Returns the packets to drop now.
    pub(super) fn owe_packets(&mut self, packets: u32) -> u32 {
        if !self.scaling() {
            return packets;
        }
        let pf = self.packet_frames();
        self.owe((packets * pf) as i64).div_ceil(pf)
    }

    /// Pays some of a debt on the segment about to play: joins the packets that follow (they
    /// are here already; taking them early changes no timing), finds the period the sound
    /// repeats with, and folds two periods into one (faster) or plays one twice (slower),
    /// crossfading over the whole period. At most a quarter of the stretch per call.
    pub(super) fn time_scale(&mut self) {
        let removing = self.remove_debt >= PITCH_MIN as u32;
        if !removing && self.insert_debt < PITCH_MIN as u32 {
            return;
        }
        while self.cur.frames < if removing { SCALE_FRAMES } else { PITCH_MAX } {
            let Some(next) = self.next else { break };
            let Some(f) = self.slots[Self::idx(next)] else {
                break;
            };
            if !self.cur.append(&f) {
                break;
            }
            self.slots[Self::idx(next)] = None;
            self.next = Some(next.wrapping_add(1));
            self.remember(&f);
            self.last = f;
        }
        let len = self.cur.frames;
        if !removing {
            // slower: little is buffered (that is why), so the period comes from what was
            // just played. H is the period before this segment, C the segment's start:
            // insert a period that starts as C would and ends as H did, then C follows
            let lag = self.pitch().min(self.insert_debt as usize);
            if lag < PITCH_MIN || lag > len || len + lag > SEG_MAX || self.hist_n < len + lag {
                return;
            }
            let d = &mut self.cur.data;
            d.copy_within(0..2 * len, 2 * lag);
            for i in 0..lag {
                let w = (i + 1) as f32 / (lag + 1) as f32;
                // (the history holds this segment too: the period before it is further back)
                let h = self.hist[(self.hist_w + HIST - (len + lag - i)) % HIST];
                d[2 * i] = d[2 * (lag + i)] * (1.0 - w) + h.0 * w;
                d[2 * i + 1] = d[2 * (lag + i) + 1] * (1.0 - w) + h.1 * w;
            }
            self.cur.frames += lag;
            self.insert_debt -= lag as u32;
            self.stats.scaled += 1;
            return;
        }
        let win = SCALE_WIN.min(len / 4);
        let max_lag = (len / 4).min(self.remove_debt as usize).min(PITCH_MAX);
        if win < 32 || max_lag < PITCH_MIN {
            return;
        }
        let d = &mut self.cur.data;
        let lag = best_lag(d, win, max_lag);
        // (a hit in there that the fade would take down: not this stretch)
        if self.scale_waits < SCALE_WAITS && onset_lost(d, lag) {
            self.scale_waits += 1;
            return;
        }
        self.scale_waits = 0;
        // A B → one period that starts as A and ends as B
        for i in 0..lag {
            let w = (i + 1) as f32 / (lag + 1) as f32;
            for c in 0..2 {
                d[2 * i + c] = d[2 * i + c] * (1.0 - w) + d[2 * (i + lag) + c] * w;
            }
        }
        d.copy_within(4 * lag..2 * len, 2 * lag);
        self.cur.frames -= lag;
        self.remove_debt -= lag as u32;
        self.stats.scaled += 1;
    }

    /// Blends the start of a real packet with the made-up stream it takes over from.
    pub(super) fn crossfade_in(&mut self, f: &mut Frame) {
        let ch = f.channels.max(1) as usize;
        for k in 0..f.frames as usize {
            if self.xfade_left == 0 {
                break;
            }
            let w = (XFADE - self.xfade_left + 1) as f32 / (XFADE + 1) as f32;
            let (sl, sr) = self.plc_next();
            let b = k * ch;
            f.data[b] = f.data[b] * w + sl * (1.0 - w);
            if ch > 1 {
                f.data[b + 1] = f.data[b + 1] * w + sr * (1.0 - w);
            }
            self.xfade_left -= 1;
        }
        if self.xfade_left == 0 {
            self.plc_on = false;
        }
    }
}

/// Whether folding the first two `lag` frames of `d` (stereo) into one would fade down a
/// hit: see `SCALE_WAITS`. The first period is kept in full at its start and not at all at
/// its end, the second the other way round.
pub(super) fn onset_lost(d: &[f32], lag: usize) -> bool {
    const BLOCKS: usize = 8;
    let n = 2 * lag / BLOCKS;
    if n == 0 {
        return false;
    }
    let mut before = 0f32;
    for b in 0..BLOCKS {
        let e: f32 = (b * n..(b + 1) * n)
            .map(|i| {
                let v = d[2 * i] + d[2 * i + 1];
                v * v
            })
            .sum();
        if b > 0 {
            // where the block lies, in periods (0..2), and what the fade keeps of it there
            let at = (b as f32 + 0.5) * n as f32 / lag as f32;
            let kept = (at - 1.0).abs();
            let loud = e > ONSET_RATIO * before / b as f32 && e > ONSET_FLOOR * n as f32;
            if loud && kept < ONSET_KEPT {
                return true;
            }
        }
        before += e;
    }
    false
}

/// How well the first `win` frames of `d` (interleaved stereo) match the ones `lag` frames
/// on (1: the same shape).
fn self_match(d: &[f32], win: usize, lag: usize) -> f32 {
    let (mut xy, mut xx, mut yy) = (0f32, 0f32, 0f32);
    for k in 0..win {
        let a = d[2 * k] + d[2 * k + 1];
        let b = d[2 * (k + lag)] + d[2 * (k + lag) + 1];
        xy += a * b;
        xx += a * a;
        yy += b * b;
    }
    if xx * yy <= 1e-12 {
        0.0
    } else {
        xy / (xx * yy).sqrt()
    }
}

/// The lag (`PITCH_MIN` to `max_lag` frames) at which the start of the segment `d` best
/// matches itself: every second one is tried, then the two beside the best.
fn best_lag(d: &[f32], win: usize, max_lag: usize) -> usize {
    let mut best = (max_lag, f32::MIN);
    let mut lag = PITCH_MIN;
    while lag <= max_lag {
        let c = self_match(d, win, lag);
        if c > best.1 {
            best = (lag, c);
        }
        lag += 2;
    }
    for lag in [
        best.0.saturating_sub(1).max(PITCH_MIN),
        (best.0 + 1).min(max_lag),
    ] {
        let c = self_match(d, win, lag);
        if c > best.1 {
            best = (lag, c);
        }
    }
    best.0
}
