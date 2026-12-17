//! Sound for a packet that did not come: the last pitch period of what was played,
//! repeated and faded.

use super::*;

impl JitterBuffer {
    /// Keeps a packet that is about to play (source frames) for concealment.
    pub(super) fn remember(&mut self, f: &Frame) {
        let ch = f.channels.max(1) as usize;
        let len = self.hist_len();
        for k in 0..f.frames as usize {
            let b = k * ch;
            self.hist[self.hist_w] = (f.data[b], f.data[b + (ch - 1).min(1)]);
            self.hist_w = (self.hist_w + 1) % len;
        }
        self.hist_n = (self.hist_n + f.frames as usize).min(len);
    }

    /// History frame `back` frames before the end (1 = the newest).
    pub(super) fn hist_at(&self, back: usize) -> (f32, f32) {
        let len = self.hist_len();
        self.hist[(self.hist_w + len - back) % len]
    }

    /// Enough real sound to continue, or a made-up stream that has not faded out yet.
    pub(super) fn plc_can_continue(&self) -> bool {
        if self.plc_on {
            self.plc_t < self.at_rate32(PLC_END)
        } else {
            self.hist_n >= self.at_rate(PITCH_MIN) * 2
        }
    }

    /// The period (frames) the last stretch of sound repeats with: the lag with the highest
    /// normalized correlation, searched on every 4th lag and frame, then refined at full rate.
    /// (At a sender's rate of `k` times 48 kHz the lags are `k` times as long, and every
    /// `k`th frame is as much of the wave as every one was: the search costs the same.)
    pub(super) fn pitch(&mut self) -> usize {
        let k = self.k;
        let (least, most, compared) = (PITCH_MIN * k, PITCH_MAX * k, PITCH_WIN * k);
        let max_lag = most.min(self.hist_n.saturating_sub(compared / 4));
        if max_lag <= least {
            return (self.hist_n / 2).max(1);
        }
        let win = compared.min(self.hist_n - max_lag);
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
        let mut best = (least, f32::MIN);
        let mut lag = least;
        while lag <= max_lag {
            let c = corr(lag, 4 * k);
            if c > best.1 {
                best = (lag, c);
            }
            lag += 4 * k;
        }
        let (lo, hi) = (
            best.0.saturating_sub(4 * k).max(least),
            (best.0 + 4 * k).min(max_lag),
        );
        let mut fine = (lo, f32::MIN);
        for lag in lo..=hi {
            let c = corr(lag, k);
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
        let p = self.pitch().clamp(1, self.at_rate(PITCH_MAX));
        let periods = (self.hist_n.min(self.hist_len()) / p).clamp(1, PLC_PERIODS);
        let len = (p * periods).min(self.hist_len());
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
        let g = self.plc_gain(self.plc_t);
        let (l, r) = self.plc_tmpl[self.plc_len - self.plc_loop + self.plc_pos];
        self.plc_pos += 1;
        self.plc_t = self.plc_t.saturating_add(1);
        if self.plc_pos >= self.plc_loop {
            self.plc_pos = 0;
            self.plc_loop = self.plc_loop_at(self.plc_t);
        }
        (l * g, r * g)
    }

    /// The stretch at the end of the copy that is repeated `t` frames in (see `PLC_WIDEN`).
    fn plc_loop_at(&self, t: u32) -> usize {
        let periods = (1 + (t / self.at_rate32(PLC_WIDEN)) as usize).min(PLC_PERIODS);
        (self.plc_period * periods).min(self.plc_len)
    }

    /// The made-up frame `k` after the one `plc_next` gives next (0: that one), with
    /// nothing moved on.
    pub(super) fn plc_peek(&self, k: usize) -> (f32, f32) {
        let (mut pos, mut stretch, mut t) = (self.plc_pos, self.plc_loop, self.plc_t);
        for _ in 0..k {
            pos += 1;
            t = t.saturating_add(1);
            if pos >= stretch {
                pos = 0;
                stretch = self.plc_loop_at(t);
            }
        }
        let (l, r) = self.plc_tmpl[self.plc_len - stretch + pos];
        let g = self.plc_gain(t);
        (l * g, r * g)
    }

    /// The level of made-up sound `t` frames in: full for `PLC_FULL`, then fading to
    /// silence at `PLC_END`.
    fn plc_gain(&self, t: u32) -> f32 {
        let (full, end) = (self.at_rate32(PLC_FULL), self.at_rate32(PLC_END));
        if t < full {
            1.0
        } else if t < end {
            1.0 - (t - full) as f32 / (end - full) as f32
        } else {
            0.0
        }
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
