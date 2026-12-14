//! Reading between two samples: a windowed sinc over the frames around the position.

/// Frames weighed for one resampled frame (half before the read position, half after).
/// 4 (a cubic) lost 0.5 dB at 10 kHz and 2.5 dB at 15 kHz when the position fell between
/// two samples, and nothing when on one: with the clocks a few ppm apart the position
/// slides, so the highs wobbled once a second or so. See `examples/quality.rs`.
pub(super) const TAPS: usize = 24;
pub(super) const HALF: usize = TAPS / 2;
pub(super) const TAIL: usize = HALF - 1;
/// Positions between two samples the weights are tabulated for (and blended between).
const PHASES: usize = 256;
const KAISER_BETA: f64 = 8.0;

/// A sender at a higher rate than ours (96 kHz to our 48) has sound above the top we can
/// play, which read as it is folds back down into what we hear. Its frames are weighed with
/// a lower cutoff then: our top, in steps of 1/`LEVELS` of the sender's (down to what the
/// largest rate ratio read needs, `MAX_RATIO`).
pub(super) const LEVELS: usize = 32;

/// The weights for each cutoff level, made when first asked for; `LEVELS` (the full band)
/// is the one for a sender at our rate or below.
static TABLES: [std::sync::OnceLock<Box<[f32]>>; LEVELS + 1] =
    [const { std::sync::OnceLock::new() }; LEVELS + 1];

/// The cutoff level for a sender at `ratio` times our rate.
pub(super) fn level_for(ratio: f64) -> usize {
    if ratio.is_nan() || ratio <= 1.0 {
        return LEVELS;
    }
    // (a hair of leeway: a clock a few ppm fast is still the full band)
    let lowest = (LEVELS as f64 / super::MAX_RATIO).floor() as usize;
    ((LEVELS as f64 / ratio + 0.01).floor() as usize).clamp(lowest, LEVELS)
}

/// The full-band weights (made on first use).
pub(super) fn sinc_table() -> &'static [f32] {
    table(LEVELS)
}

/// The weights for `level`, if they were made (they are made off the audio thread: see
/// [`prepare_ratio`]).
pub(super) fn ready_table(level: usize) -> Option<&'static [f32]> {
    TABLES[level].get().map(|t| &**t)
}

/// Makes the weights a sender at `ratio` times our rate is read with. Call before that
/// ratio reaches the audio thread, which only takes weights already made.
pub fn prepare_ratio(ratio: f64) {
    table(level_for(ratio));
}

/// Row `p` (of `PHASES + 1`) of a level's weights is for a read position `p / PHASES` past
/// a sample.
fn table(level: usize) -> &'static [f32] {
    let cutoff = level as f64 / LEVELS as f64;
    TABLES[level].get_or_init(|| {
        // modified Bessel function I0 (for the Kaiser window)
        let i0 = |x: f64| {
            let (mut sum, mut term, mut k) = (1.0f64, 1.0f64, 1.0f64);
            while term > 1e-12 * sum {
                term *= (x / (2.0 * k)).powi(2);
                sum += term;
                k += 1.0;
            }
            sum
        };
        let mut t = vec![0f32; (PHASES + 1) * TAPS];
        for p in 0..=PHASES {
            let frac = p as f64 / PHASES as f64;
            let mut row = [0f64; TAPS];
            for (j, w) in row.iter_mut().enumerate() {
                let d = j as f64 - (HALF as f64 - 1.0) - frac;
                let x = (d / HALF as f64).clamp(-1.0, 1.0);
                let window = i0(KAISER_BETA * (1.0 - x * x).sqrt()) / i0(KAISER_BETA);
                let x = std::f64::consts::PI * d * cutoff;
                let sinc = if x.abs() < 1e-9 { 1.0 } else { x.sin() / x };
                *w = sinc * window;
            }
            // a steady level stays what it is
            let sum: f64 = row.iter().sum();
            for (j, w) in row.iter().enumerate() {
                t[p * TAPS + j] = (w / sum) as f32;
            }
        }
        t.into_boxed_slice()
    })
}

/// The frame at `frac` in [0, 1) past `taps[HALF - 1]`.
#[inline]
pub(super) fn interpolate(table: &[f32], taps: &[(f32, f32); TAPS], frac: f32) -> (f32, f32) {
    let pos = frac * PHASES as f32;
    let p = (pos as usize).min(PHASES - 1);
    let w = pos - p as f32;
    let (a, b) = table[p * TAPS..(p + 2) * TAPS].split_at(TAPS);
    let (mut l, mut r) = (0f32, 0f32);
    for j in 0..TAPS {
        let c = a[j] + (b[j] - a[j]) * w;
        l += taps[j].0 * c;
        r += taps[j].1 * c;
    }
    (l, r)
}
