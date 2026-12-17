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

/// The frame at `frac` in [0, 1) past frame `HALF - 1` of `frames` (`TAPS` of them,
/// interleaved stereo).
#[inline]
pub(super) fn interpolate(table: &[f32], frames: &[f32; TAPS * 2], frac: f32) -> (f32, f32) {
    let pos = frac * PHASES as f32;
    let p = (pos as usize).min(PHASES - 1);
    let w = pos - p as f32;
    let (a, b) = table[p * TAPS..(p + 2) * TAPS].split_at(TAPS);
    weigh(a, b, w, frames)
}

/// `frames` weighed: each by its weight, `w` of the way from the one in `a` to the one in
/// `b` (two rows of a table), and added up.
///
/// This sum, for every frame played of everyone in the room, is most of what the output
/// callback takes. Four frames at a time here, into four sums a side that are added at the
/// end, with the processor's own four-at-a-time instructions (SSE: every x86-64 one has
/// them). Added one after another into a single sum, as they were, the compiler may not
/// reorder them (the rounding would differ) and worked each weight and each product out
/// by itself; of [`weigh_plain`] it made such instructions for the sums only, two at a
/// time. A read of 64 frames between samples: 1.6 µs before, 1.1 µs so. The result differs
/// from the single sum's in the last bit or two (some 130 dB under the sound).
#[cfg(all(target_arch = "x86_64", target_feature = "sse"))]
#[inline]
fn weigh(a: &[f32], b: &[f32], w: f32, frames: &[f32; TAPS * 2]) -> (f32, f32) {
    // SAFETY: this is built for processors that have SSE (the `cfg` above), which is all
    // `weigh_sse` asks for.
    unsafe { weigh_sse(a, b, w, frames) }
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse"))]
#[target_feature(enable = "sse")]
#[inline]
fn weigh_sse(a: &[f32], b: &[f32], w: f32, frames: &[f32; TAPS * 2]) -> (f32, f32) {
    use std::arch::x86_64::*;
    /// Four `f32` side by side, in one read. (Put together from the four by name, the
    /// compiler read them in three pieces and shuffled them into place.)
    #[target_feature(enable = "sse")]
    #[inline]
    fn four(x: &[f32; 4]) -> __m128 {
        // SAFETY: `x` is four `f32` to read, and this read asks for no alignment.
        unsafe { _mm_loadu_ps(x.as_ptr()) }
    }
    let w = _mm_set1_ps(w);
    let (mut first, mut second) = (_mm_setzero_ps(), _mm_setzero_ps());
    for ((a, b), f) in a
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.as_chunks::<4>().0)
        .zip(frames.as_chunks::<8>().0)
    {
        let (a, b) = (four(a), four(b));
        let c = _mm_add_ps(a, _mm_mul_ps(_mm_sub_ps(b, a), w));
        // (a frame's two sides have its weight)
        let [f0, f1] = f.as_chunks::<4>().0 else {
            continue;
        };
        first = _mm_add_ps(first, _mm_mul_ps(four(f0), _mm_unpacklo_ps(c, c)));
        second = _mm_add_ps(second, _mm_mul_ps(four(f1), _mm_unpackhi_ps(c, c)));
    }
    // (left, right, left, right) twice over: into one left and one right
    let s = _mm_add_ps(first, second);
    let s = _mm_add_ps(s, _mm_movehl_ps(s, s));
    (_mm_cvtss_f32(s), _mm_cvtss_f32(_mm_shuffle_ps::<1>(s, s)))
}

#[cfg(not(all(target_arch = "x86_64", target_feature = "sse")))]
use weigh_plain as weigh;

/// [`weigh`] for every processor, summed in the same order.
#[cfg(any(test, not(all(target_arch = "x86_64", target_feature = "sse"))))]
#[inline]
pub(super) fn weigh_plain(a: &[f32], b: &[f32], w: f32, frames: &[f32; TAPS * 2]) -> (f32, f32) {
    let mut sum = [0f32; 8];
    for ((a, b), f) in a
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.as_chunks::<4>().0)
        .zip(frames.as_chunks::<8>().0)
    {
        for k in 0..4 {
            let c = a[k] + (b[k] - a[k]) * w;
            sum[k * 2] += f[k * 2] * c;
            sum[k * 2 + 1] += f[k * 2 + 1] * c;
        }
    }
    (
        (sum[0] + sum[4]) + (sum[2] + sum[6]),
        (sum[1] + sum[5]) + (sum[3] + sum[7]),
    )
}

// (four frames at a time: no frame left over)
const _: () = assert!(TAPS.is_multiple_of(4));

#[cfg(test)]
mod tests {
    use super::*;

    /// The sum made four frames at a time is the plain one, bit for bit: at every row of
    /// the table, anywhere between two rows, for frames of every size and sign.
    #[test]
    fn four_at_a_time_weighs_as_one_by_one() {
        let mut rng = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        let table = sinc_table();
        let mut frames = [0f32; TAPS * 2];
        for n in 0..50_000usize {
            let size = [1e-6f32, 1e-3, 0.5, 1.0, 4.0][n % 5];
            for f in &mut frames {
                *f = ((next() % 2_000_001) as f32 / 1e6 - 1.0) * size;
            }
            let p = n % PHASES;
            let w = (next() % 1_000_000) as f32 / 1e6;
            let (a, b) = table[p * TAPS..(p + 2) * TAPS].split_at(TAPS);
            let (l, r) = weigh(a, b, w, &frames);
            let (pl, pr) = weigh_plain(a, b, w, &frames);
            assert_eq!(
                (l.to_bits(), r.to_bits()),
                (pl.to_bits(), pr.to_bits()),
                "row {p}, {w} of the way to the next: {l} {r}, plain {pl} {pr}"
            );
        }
    }

    /// A steady level is read as it is wherever the read falls between two samples, and a
    /// read on a sample is that sample (the weights are those of the row).
    #[test]
    fn a_steady_level_stays_what_it_is() {
        let table = sinc_table();
        let mut steady = [0f32; TAPS * 2];
        for f in steady.as_chunks_mut::<2>().0 {
            *f = [0.5, -0.25];
        }
        let mut one = [0f32; TAPS * 2];
        one[TAIL * 2] = 0.7;
        one[TAIL * 2 + 1] = -0.3;
        for k in 0..1000 {
            let frac = k as f32 / 1000.0;
            let (l, r) = interpolate(table, &steady, frac);
            assert!(
                (l - 0.5).abs() < 2e-6 && (r + 0.25).abs() < 2e-6,
                "{frac}: {l} {r}"
            );
        }
        let (l, r) = interpolate(table, &one, 0.0);
        assert!((l - 0.7).abs() < 1e-6 && (r + 0.3).abs() < 1e-6, "{l} {r}");
    }
}
