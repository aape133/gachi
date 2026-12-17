//! The next packet to play: the one that came, or what stands in for one that did
//! not, and the buffer kept near its target on the way.

use super::*;

impl JitterBuffer {
    pub(super) fn advance(&mut self) -> bool {
        loop {
            let Some(mut next) = self.next else {
                return false;
            };
            let mut buffered = self.buffered();
            if !self.primed {
                // after running dry, the packets lost meanwhile (missing ahead of what came
                // after them): their time has passed, made-up sound stood in for it, and
                // playing them now would only add their length to the delay (30 ms lost:
                // the real sound back 38 ms after the link, not 6, the delay up to 35 ms)
                let lost = if self.refill {
                    self.missing_ahead(next, buffered)
                } else {
                    0
                };
                if buffered - lost < self.prime_at {
                    return false;
                }
                if lost > 0 {
                    for _ in 0..lost {
                        self.slots[Self::idx(next)] = None;
                        next = next.wrapping_add(1);
                    }
                    self.next = Some(next);
                    buffered -= lost;
                    self.stats.concealed += lost;
                }
                self.start_playing(&mut next, &mut buffered);
            }
            if buffered == 0 {
                self.ran_dry();
                return false;
            }
            if self.trim > 0 {
                self.trim_to_target(&mut next, &mut buffered);
            }
            self.update_drift(buffered);
            self.next = Some(next.wrapping_add(1));
            let slot = self.slots[Self::idx(next)].take();
            // far over the target (counting what is already being caught up with)
            let held = buffered.saturating_sub(self.remove_debt / self.packet_frames());
            if held > self.target * 2 + 2 {
                // (with that owed the fill is at its target, by what waits this moment:
                // its average, of before, says nothing of it)
                self.forget_fill();
                self.hold = HOLD_MAX;
                if self.owe_packets(held - self.target) > 0 {
                    self.stats.skipped += 1;
                    self.seam = true;
                    continue; // drop this packet to reduce latency
                }
            }
            match slot {
                Some(mut f) => self.play_packet(&mut f),
                None if self.last.frames == 0 => {
                    // nothing played yet to stand in for it (the stream starts with a gap)
                    self.stats.concealed += 1;
                    continue;
                }
                None => self.stand_in_for_lost(),
            }
            self.cur_valid = true;
            return true;
        }
    }

    /// Enough is buffered to start playing (again). `next`: the packet to play first;
    /// `buffered`: how many wait.
    pub(super) fn start_playing(&mut self, next: &mut u32, buffered: &mut u32) {
        self.primed = true;
        self.prime_at = self.target;
        // after a stall, all that was sent meanwhile lands at once: start from the
        // newest `target` packets. Playing all of it held the delay up by the
        // stall's length (2× the target after skip-ahead), draining for ~10 s
        if std::mem::take(&mut self.refill) {
            if self.scaling() {
                // (what can be caught up with by playing faster is kept.) Down to where the
                // drift control held the fill before (its average then, anywhere in its
                // band), by its own measure (the arrivals counted in), not to the target's
                // whole packets: from there it took off another packet or two at +300-500
                // ppm, for seconds, and learnt that as a clock difference (the fill then a
                // packet under for ten seconds more)
                let pf = self.packet_frames();
                let t = self.target_f;
                let held = self
                    .fill_avg
                    .map_or(t, |a| a.clamp(t - DEAD_BAND, t + DEAD_BAND));
                let over = (*buffered as f64 + self.ahead() - held) * pf as f64;
                let least = self.at_rate(PITCH_MIN) as f64;
                if over >= least {
                    let drop = self.owe(over as i64).div_ceil(pf);
                    self.drop_oldest(next, buffered, drop);
                } else if over <= -least && self.hist_n >= self.at_rate(PITCH_MAX) {
                    // started again on less (half the target, after packets were lost):
                    // played slower back up to it, as for a raised target, not left to the
                    // drift control (a packet short of the margin for 4 s at 64 frames,
                    // just when the link is likeliest to fail again)
                    self.owe(over as i64);
                }
            } else if *buffered > self.target {
                let drop = *buffered - self.target;
                self.drop_oldest(next, buffered, drop);
            }
        }
        // the fill average from before the gap means nothing now, nor where the packets
        // started in the reads; and what is left to work off is no clock difference
        self.forget_fill();
        self.hold = HOLD_MAX;
        self.forget_phase();
        self.phase_done = false;
    }

    /// Packets missing from `next` on, up to the first one here (of the `buffered` there).
    fn missing_ahead(&self, next: u32, buffered: u32) -> u32 {
        let mut n = 0;
        while n < buffered {
            let seq = next.wrapping_add(n);
            if matches!(&self.slots[Self::idx(seq)], Some(f) if f.seq == seq) {
                break;
            }
            n += 1;
        }
        n
    }

    /// Drops the `drop` oldest packets that wait (no more than wait: the refill's measure
    /// counts in the sound not here yet, which a burst can make large).
    pub(super) fn drop_oldest(&mut self, next: &mut u32, buffered: &mut u32, drop: u32) {
        let drop = drop.min(*buffered);
        for _ in 0..drop {
            self.slots[Self::idx(*next)] = None;
            *next = next.wrapping_add(1);
        }
        self.next = Some(*next);
        self.stats.skipped += drop;
        *buffered -= drop;
    }

    /// Nothing is left to play.
    pub(super) fn ran_dry(&mut self) {
        self.primed = false;
        // a late burst, not a broken stream: start again at half the buffer (a short
        // gap); time-scaling refills to the target (see `start_playing`)
        self.prime_at = (self.target / 2).max(1);
        self.refill = true;
        self.stats.underruns += 1;
        // (where between two samples the reads are stays: the made-up sound that keeps
        // going is read on from there. Set back to a whole sample, the wave had a kink
        // at the start of it)
        self.remove_debt = 0;
        self.insert_debt = 0;
    }

    /// The target was cut: drops the oldest packets over it (never into the target: a
    /// burst pattern may have the buffer low just now).
    pub(super) fn trim_to_target(&mut self, next: &mut u32, buffered: &mut u32) {
        let over = self.trim.min(buffered.saturating_sub(self.target));
        let drop = self.owe_packets(over);
        self.drop_oldest(next, buffered, drop);
        self.trim = 0;
        // (owed or dropped, the fill is that much less from here on, and its average,
        // which the cut was measured by, with it)
        self.fill_moved(-(over as f64));
        if drop > 0 {
            self.seam = true;
        }
    }

    /// The packet due is here: it becomes the segment to play.
    #[inline]
    pub(super) fn play_packet(&mut self, f: &mut Frame) {
        if self.declick && self.plc && self.concealing && self.plc_on {
            // back to real sound: crossfade out of the made-up one
            self.xfade_left = self.at_rate32(XFADE);
        } else {
            self.seam |= self.concealing;
        }
        self.concealing = false;
        if self.xfade_left > 0 {
            self.crossfade_in(f);
        }
        if self.declick && self.plc {
            self.remember(f);
        }
        self.cur.load(f);
        self.last = *f;
        if self.scaling() && self.xfade_left == 0 {
            self.time_scale();
        }
    }

    /// The packet due is not here (lost, or late), and something has played before:
    /// made-up sound stands in for it, or the last packet again at half the level.
    pub(super) fn stand_in_for_lost(&mut self) {
        if self.declick && self.plc && self.plc_can_continue() {
            self.stats.concealed += 1;
            if !(self.concealing && self.plc_on) {
                // the made-up sound starts here (a run of losses continues it)
                self.plc_start();
                self.seam = true;
            }
            self.concealing = true;
            self.plc_frame(self.last.frames as usize);
        } else {
            self.stats.concealed += 1;
            self.seam = true;
            self.concealing = true;
            self.last.data.iter_mut().for_each(|s| *s *= 0.5);
            let half = self.last;
            self.cur.load(&half);
        }
    }
}
