//! One block: handed to the app over the bridge, and the room's mix back.

use super::*;
use std::ptr;
use std::slice;
use std::time::Instant;

/// What only the audio thread touches: preallocated buffers and the stream format.
pub(crate) struct Audio {
    pub(crate) sample_rate: u32,
    /// blocks in a row the app's answer did not come in time: then we stop waiting for it
    /// (the app is gone or stuck) until it answers in time again
    pub(crate) missed: u32,
    /// the level your own sound went out at in the last block
    pub(crate) own: f32,
    pub(crate) up: Vec<f32>,
    pub(crate) down: Vec<f32>,
}

/// Sends `a.up[..n * 2]` (the block, already copied in) and leaves the app's mix in
/// `a.down[..n * 2]` (silence for what did not come back in time).
pub(crate) fn exchange(a: &mut Audio, end: &mut Bridge, n: usize) {
    // every block, not only on a change: the bridge may be a new one (the app restarted
    // and started on a fresh region) that has never heard it. Two stores into the line
    // the heartbeat already writes.
    end.set_format(a.sample_rate, n as u32);
    // what is waiting already was mixed for an earlier block (the app answered late once):
    // this block's mix comes after it. Waiting only for "a block's worth" took that old
    // mix for this one, and from then on every block played the mix of the block before:
    // a block of delay for good, from a single late answer
    let stale = end.down_available();
    let want = stale + n;
    // 1. send (before anything of the others is added: it never goes back to them)
    let t = Instant::now();
    end.write_up(&a.up[..n * 2]);
    // 2. the app answers within microseconds: wait for it, a little. An app that keeps
    // missing (gone, stuck, or slower than the wait) is not waited for on every block (the
    // wait is a quarter of the block, spent on the DAW's audio thread), but on every 8th:
    // after a stall of a few blocks it is quick again, and back in step within 8 blocks
    let wait = a.missed < 2 || a.missed.is_multiple_of(8);
    let budget = if wait {
        Duration::from_secs_f64(n as f64 / a.sample_rate.max(1) as f64 / 4.0).min(MAX_WAIT)
    } else {
        Duration::ZERO
    };
    while end.down_available() < want && t.elapsed() < budget && end.app_alive() {
        std::hint::spin_loop();
    }
    a.missed = if end.down_available() >= want {
        0
    } else {
        a.missed.saturating_add(1)
    };
    // 3. the newest block's worth: what is older goes (play current sound, not old). If
    // this block's mix is not back, that is the last one's: a block late beats silence
    let mut extra = end.down_available().saturating_sub(n);
    while extra > 0 {
        let k = extra.min(n);
        if end.read_down(&mut a.down[..k * 2]) == 0 {
            break;
        }
        extra -= k;
    }
    let got = end.read_down(&mut a.down[..n * 2]);
    a.down[got * 2..n * 2].fill(0.0);
    // what came back goes into the DAW's mix: nothing that is not a number (one would
    // spoil the DAW's mix bus until it is restarted), nothing far over full scale. The
    // app's mix is limited and never is either; the shared region is anyone's on this
    // desktop to write
    for x in &mut a.down[..got * 2] {
        *x = if x.is_finite() {
            x.clamp(-4.0, 4.0)
        } else {
            0.0
        };
    }
}

/// One block's buffers as the host handed them over. Raw pointers only: the host may
/// process in place (input and output the same memory), so no input slice may live while
/// the output is written.
pub(crate) struct Block {
    /// frames in the block
    pub(crate) n: usize,
    /// channels in (1 or 2)
    ic: usize,
    /// the input's left and right (the same one for a mono input)
    li: *const f32,
    ri: *const f32,
    /// the output's left, and its right if it has one
    lo: *mut f32,
    ro: Option<*mut f32>,
}

impl Block {
    /// The buffers of this block, if there is anything to do with them (`None`: no frames,
    /// no channel, or a pointer the host left null).
    ///
    /// # Safety
    /// As [`Core::process`].
    pub(crate) unsafe fn of(
        inputs: *const *const f32,
        in_channels: i32,
        outputs: *const *mut f32,
        out_channels: i32,
        frames: i32,
    ) -> Option<Self> {
        let n = frames.max(0) as usize;
        if n == 0 || inputs.is_null() || outputs.is_null() {
            return None;
        }
        // a mono track hands over one channel (whatever arrangement was agreed): take what
        // is there. Leaving the output unwritten would play whatever was in the buffer.
        let (ic, oc) = (
            in_channels.clamp(0, 2) as usize,
            out_channels.clamp(0, 2) as usize,
        );
        if ic == 0 || oc == 0 {
            return None;
        }
        let in_ch = slice::from_raw_parts(inputs, ic);
        let out_ch = slice::from_raw_parts(outputs, oc);
        if in_ch.iter().any(|p| p.is_null()) || out_ch.iter().any(|p| p.is_null()) {
            return None;
        }
        Some(Self {
            n,
            ic,
            li: in_ch[0],
            ri: in_ch[ic - 1],
            lo: out_ch[0],
            ro: (oc == 2).then(|| out_ch[1]),
        })
    }

    /// The input to the output as it is (a mono output gets both sides, halved).
    pub(crate) unsafe fn pass(&self) {
        let (n, li, ri, lo) = (self.n, self.li, self.ri, self.lo);
        match self.ro {
            Some(ro) => {
                // (the right first: with a mono input processed in place, writing the
                // left would not change what the right is copied from, either way)
                ptr::copy(ri, ro, n);
                ptr::copy(li, lo, n);
            }
            None if self.ic == 2 => {
                for k in 0..n {
                    *lo.add(k) = (*li.add(k) + *ri.add(k)) * 0.5;
                }
            }
            None => ptr::copy(li, lo, n),
        }
    }

    /// The input into `up` (interleaved stereo): what goes to the app.
    pub(crate) unsafe fn read_into(&self, up: &mut [f32]) {
        for k in 0..self.n {
            up[k * 2] = *self.li.add(k);
            up[k * 2 + 1] = *self.ri.add(k);
        }
    }

    /// The output: your own sound (`up`) at a level that moves from `from` to `own` over
    /// the block, and the others' (`down`) on top.
    pub(crate) unsafe fn write_mix(&self, up: &[f32], down: &[f32], from: f32, own: f32) {
        let (n, lo) = (self.n, self.lo);
        let step = (own - from) / n as f32;
        match self.ro {
            Some(ro) => {
                for k in 0..n {
                    let g = from + step * (k + 1) as f32;
                    *lo.add(k) = up[k * 2] * g + down[k * 2];
                    *ro.add(k) = up[k * 2 + 1] * g + down[k * 2 + 1];
                }
            }
            // a mono output: both sides of your sound and of the others, halved
            None => {
                for k in 0..n {
                    let g = from + step * (k + 1) as f32;
                    *lo.add(k) =
                        ((up[k * 2] + up[k * 2 + 1]) * g + down[k * 2] + down[k * 2 + 1]) * 0.5;
                }
            }
        }
    }
}
