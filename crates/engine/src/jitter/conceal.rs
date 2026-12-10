//! Sound for a packet that did not come: the last pitch period of what was played,
//! repeated and faded.

use super::*;

impl JitterBuffer {
    /// Keeps a packet that is about to play (source frames) for concealment.
    pub(super) fn remember(&mut self, f: &Frame) {
        let ch = f.channels.max(1) as usize;
        for k in 0..f.frames as usize {
            let b = k * ch;
            self.hist[self.hist_w] = (f.data[b], f.data[b + (ch - 1).min(1)]);
            self.hist_w = (self.hist_w + 1) % HIST;
        }
        self.hist_n = (self.hist_n + f.frames as usize).min(HIST);
    }

    /// History frame `back` frames before the end (1 = the newest).
    pub(super) fn hist_at(&self, back: usize) -> (f32, f32) {
        self.hist[(self.hist_w + HIST - back) % HIST]
    }

    /// Enough real sound to continue, or a made-up stream that has not faded out yet.
    pub(super) fn plc_can_continue(&self) -> bool {
        if self.plc_on {
            self.plc_t < PLC_END
        } else {
            self.hist_n >= PITCH_MIN * 2
        }
    }

    /// The period (frames) the last stretch of sound repeats with: the lag with the highest
    /// normalized correlation, searched on every 4th lag and frame, then refined at full rate.
    pub(super) fn pitch(&mut self) -> usize {
        let max_lag = PITCH_MAX.min(self.hist_n.saturating_sub(PITCH_WIN / 4));
        if max_lag <= PITCH_MIN {
            return (self.hist_n / 2).max(1);
        }
        let win = PITCH_WIN.min(self.hist_n - max_lag);
        let n = win + max_lag;
        // mono, oldest first
        for i in 0..n {
            let (l, r) = self.hist_at(n - i);
            self.pitch_buf[i] = 0.5 * (l + r);
        }
        let x = &self.pitch_buf[..n];
        let corr = |lag: usize, step: usize| -> f32 {
            let (mut xy, mut xx, mut yy) = (0f32, 0f32, 0f32);
            let mut i = n - win;
            while i < n {
                let (a, b) = (x[i], x[i - lag]);
                xy += a * b;
                xx += a * a;
                yy += b * b;
                i += step;
            }
            if xx * yy <= 1e-12 {
                0.0
            } else {
                xy / (xx * yy).sqrt()
            }
        };
        let mut best = (PITCH_MIN, f32::MIN);
        let mut lag = PITCH_MIN;
        while lag <= max_lag {
            let c = corr(lag, 4);
            if c > best.1 {
                best = (lag, c);
            }
            lag += 4;
        }
        let (lo, hi) = (
            best.0.saturating_sub(4).max(PITCH_MIN),
            (best.0 + 4).min(max_lag),
        );
        let mut fine = (lo, f32::MIN);
        for lag in lo..=hi {
            let c = corr(lag, 1);
            if c > fine.1 {
                fine = (lag, c);
            }
        }
        // no period to speak of (noise, cymbals): repeat the longest stretch, which still
        // sounds like noise, rather than a short one, which buzzes at its repeat rate
        if fine.1 < NOT_PERIODIC {
            max_lag
        } else {
            fine.0
        }
    }

    /// Starts a made-up stream from the end of the history: the last periods before the
    /// gap are copied (the history fills with made-up sound from here on), as many whole
    /// periods as it holds, up to `PLC_PERIODS`.
    pub(super) fn plc_start(&mut self) {
        let p = self.pitch().clamp(1, PITCH_MAX);
        let periods = (self.hist_n.min(HIST) / p).clamp(1, PLC_PERIODS);
        let len = (p * periods).min(HIST);
        for k in 0..len {
            self.plc_tmpl[k] = self.hist_at(len - k);
        }
        self.plc_period = p;
        self.plc_len = len;
        self.plc_loop = p.min(len);
        self.plc_pos = 0;
        self.plc_t = 0;
        self.plc_on = true;
    }

    /// The next made-up frame: the last period repeated, then the last two, three (each
    /// time round, from `PLC_WIDEN` frames on, one period further back: it starts where a
    /// period starts, as the one repeated does); full level for `PLC_FULL`, then fading to
    /// silence at `PLC_END`.
    pub(super) fn plc_next(&mut self) -> (f32, f32) {
        let g = if self.plc_t < PLC_FULL {
            1.0
        } else if self.plc_t < PLC_END {
            1.0 - (self.plc_t - PLC_FULL) as f32 / (PLC_END - PLC_FULL) as f32
        } else {
            0.0
        };
        let (l, r) = self.plc_tmpl[self.plc_len - self.plc_loop + self.plc_pos];
        self.plc_pos += 1;
        self.plc_t = self.plc_t.saturating_add(1);
        if self.plc_pos >= self.plc_loop {
            self.plc_pos = 0;
            let periods = (1 + (self.plc_t / PLC_WIDEN) as usize).min(PLC_PERIODS);
            self.plc_loop = (self.plc_period * periods).min(self.plc_len);
        }
        (l * g, r * g)
    }

    /// Fills `cur` with `frames` made-up frames (stereo). They go into the history too: it
    /// holds what was played, without holes, so the next concealment continues the sound
    /// as heard.
    pub(super) fn plc_frame(&mut self, frames: usize) {
        let frames = frames.clamp(1, crate::frame::MAX_FRAME_SAMPLES / 2);
        let mut f = Frame {
            seq: 0,
            channels: 2,
            frames: frames as u16,
            ..Frame::EMPTY
        };
        for k in 0..frames {
            let (l, r) = self.plc_next();
            f.data[k * 2] = l;
            f.data[k * 2 + 1] = r;
        }
        self.remember(&f);
        self.cur.load(&f);
    }
}
