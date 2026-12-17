use std::sync::atomic::{AtomicU32, Ordering};

/// Stereo peak meter. The audio thread folds in peaks with `fetch_max`
/// (f32 bit patterns order correctly for non-negative values); the UI `take()`s
/// the peak since its last read.
///
/// A peak over full scale is told as it is. Someone turned up, the mix before the limiter
/// and my own sound before its limiter all go over it, the meters' scale goes on to +6 dB
/// for that, and the figure over a meter says how far over it was. (They were told as full
/// scale: no bar went past 0 dB and no figure past 0.0, however far over the sound was.)
#[derive(Default)]
pub struct Meter {
    l: AtomicU32,
    r: AtomicU32,
}

impl Meter {
    pub fn update_stereo(&self, interleaved: &[f32]) {
        let (mut l, mut r) = (0f32, 0f32);
        for c in interleaved.as_chunks::<2>().0 {
            l = l.max(c[0].abs());
            r = r.max(c[1].abs());
        }
        // NaN/inf would pin the meter at the top: skip them
        if l.is_finite() {
            self.l.fetch_max(l.to_bits(), Ordering::Relaxed);
        }
        if r.is_finite() {
            self.r.fetch_max(r.to_bits(), Ordering::Relaxed);
        }
    }

    pub fn take(&self) -> [f32; 2] {
        [
            f32::from_bits(self.l.swap(0, Ordering::Relaxed)),
            f32::from_bits(self.r.swap(0, Ordering::Relaxed)),
        ]
    }
}

/// Max input channels we meter individually: more than the biggest interfaces have (64 on
/// a MADI or Dante card, near 200 on the largest). It was 32, and the settings offered no
/// more inputs than that: on an interface with 56, the inputs from the 33rd on (its digital
/// and virtual ones) could be neither seen nor chosen.
pub const MAX_INPUT_METERS: usize = 256;

/// Peak per device input channel, so the settings screen can show which channels carry
/// signal (e.g. where an interface's loopback lands). Same fetch_max/take scheme as [`Meter`].
pub struct ChannelMeters {
    peaks: [AtomicU32; MAX_INPUT_METERS],
}

impl Default for ChannelMeters {
    fn default() -> Self {
        Self {
            peaks: std::array::from_fn(|_| AtomicU32::new(0)),
        }
    }
}

impl ChannelMeters {
    pub fn update(&self, channel: usize, peak: f32) {
        if let (Some(p), true) = (self.peaks.get(channel), peak.is_finite()) {
            p.fetch_max(peak.abs().to_bits(), Ordering::Relaxed);
        }
    }

    /// Peaks of the first `n` channels since the last call (allocates: not for the audio thread).
    pub fn take(&self, n: usize) -> Vec<f32> {
        self.peaks[..n.min(MAX_INPUT_METERS)]
            .iter()
            .map(|p| f32::from_bits(p.swap(0, Ordering::Relaxed)).min(1.0))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A level over full scale is told as it is, each side its own, and once.
    #[test]
    fn a_level_over_full_scale_is_told_as_it_is() {
        let m = Meter::default();
        m.update_stereo(&[0.5, -1.6, -0.2, 0.3]);
        m.update_stereo(&[0.1, 0.1]);
        assert_eq!(m.take(), [0.5, 1.6]);
        // taken: the next reading starts from nothing
        assert_eq!(m.take(), [0.0, 0.0]);
        // what is no level at all leaves the meter where it was
        m.update_stereo(&[0.25, 0.25]);
        m.update_stereo(&[f32::NAN, f32::INFINITY]);
        assert_eq!(m.take(), [0.25, 0.25]);
    }

    /// An interface with many inputs: each has its own level, the last ones too, as many as
    /// are asked for; an input past the last we meter is left out and breaks nothing.
    #[test]
    fn every_input_of_a_big_interface_has_its_level() {
        let m = ChannelMeters::default();
        m.update(0, 0.5);
        m.update(55, 0.25);
        m.update(MAX_INPUT_METERS - 1, 2.0);
        m.update(MAX_INPUT_METERS, 0.9);
        m.update(usize::MAX, 0.9);
        let got = m.take(56);
        assert_eq!(got.len(), 56);
        assert_eq!((got[0], got[55]), (0.5, 0.25));
        assert!(got[1..55].iter().all(|&v| v == 0.0));
        // (more asked for than there are: as many as there are; over full scale reads as full)
        let all = m.take(1000);
        assert_eq!(all.len(), MAX_INPUT_METERS);
        assert_eq!(all[MAX_INPUT_METERS - 1], 1.0);
        // taken: the next reading starts from nothing
        assert!(all[..MAX_INPUT_METERS - 1].iter().all(|&v| v == 0.0));
    }
}
