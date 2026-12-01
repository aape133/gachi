//! An experiment: would sparse linear prediction conceal a gap better than repeating the
//! last pitch period (what the jitter buffer does)? Offline, on the sounds of
//! `plc_quality`, with nothing of the buffer around it: the sound up to a gap is all either
//! way gets, and what each makes of the gap is held against what was really there.
//!
//! cargo run -p gachi-engine --release --example plc_sparse
//!
//! - repeat: the lag (40..800 frames) at which the last 256 frames match themselves best;
//!   the period before the gap is played again, over and over.
//! - sparse LP (Severi & Rottondi, IEEE IS² 2025): the sound as a sum of a few of its own
//!   delayed copies, s[t] = Σ φᵢ·s[t − dᵢ]. The delays are picked one at a time, each where
//!   the part not yet explained correlates most with the sound (orthogonal matching
//!   pursuit, on the autocorrelation of the last 2048 frames), and the weights solved anew
//!   each time. Up to `K` delays, none under 40 frames.
//!
//! SNR over the gap, in dB: 0 = no better than silence. And how long fitting takes.
//!
//! What came of it (December 2026): not taken into the jitter buffer. With three delays it
//! is 1.5-2 dB better on chords and on two instruments at once, the same on one steady
//! note, and 0.5-3 dB worse where the pitch moves (vibrato, a voice, a melody): the
//! weights are fitted to the last 21 ms and the pitch has moved on. Fitting takes ~2.2 ms
//! here as written, more than a whole 64-frame callback (1.33 ms), against ~14 µs for the
//! period search. (Fitted on the plain autocorrelation of the history, as the paper
//! does with an FFT, it is cheap but far worse: delays near the history's length are
//! summed over less of it and come out too weak.)

const FS: f64 = 48_000.0;
const HIST: usize = 2048;
const LAG_MIN: usize = 40;
const LAG_MAX: usize = 800;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545F4914F6CDD1D) >> 11) as f64 / (1u64 << 53) as f64
    }
}

const KINDS: [&str; 8] = [
    "bass 110 Hz",
    "chord C-E-G",
    "vibrato 220 Hz",
    "noise",
    "voice, breathy",
    "chord, plucked",
    "two notes a fifth",
    "notes changing",
];

fn sound(kind: usize, len: usize) -> Vec<f32> {
    let mut noise = Rng(0x1234_5678_9ABC_DEF1);
    let saw = |f: f64, h: usize, t: f64| -> f64 {
        (1..=h)
            .map(|k| (std::f64::consts::TAU * f * k as f64 * t).sin() / k as f64)
            .sum::<f64>()
    };
    (0..len)
        .map(|n| {
            let t = n as f64 / FS;
            (match kind {
                0 => 0.3 * saw(110.0, 10, t),
                1 => 0.12 * (saw(261.63, 5, t) + saw(329.63, 5, t) + saw(392.0, 5, t)),
                2 => {
                    let phase = std::f64::consts::TAU
                        * (220.0 * t
                            - 220.0 * 0.01 / (std::f64::consts::TAU * 5.0)
                                * (std::f64::consts::TAU * 5.0 * t).cos());
                    0.3 * (1..=6)
                        .map(|k| (phase * k as f64).sin() / k as f64)
                        .sum::<f64>()
                }
                3 => 0.3 * (noise.next() * 2.0 - 1.0),
                4 => {
                    let wobble = 0.004
                        * ((std::f64::consts::TAU * 2.3 * t).sin()
                            + 0.6 * (std::f64::consts::TAU * 3.7 * t + 1.0).sin()
                            + 0.4 * (std::f64::consts::TAU * 7.9 * t + 2.0).sin());
                    let phase = std::f64::consts::TAU
                        * 196.0
                        * (t + wobble / (std::f64::consts::TAU * 2.3));
                    let tone: f64 = (1..=8)
                        .map(|k| (phase * k as f64).sin() * 0.8f64.powi(k))
                        .sum();
                    0.25 * tone + 0.03 * (noise.next() * 2.0 - 1.0)
                }
                // a chord struck every half second and dying away (a guitar, a piano)
                5 => {
                    let since = t % 0.5;
                    let env = (-since * 5.0).exp();
                    0.2 * env * (saw(196.0, 6, t) + saw(246.94, 6, t) + saw(293.66, 6, t))
                }
                // two instruments a fifth apart, neither a multiple of the other
                6 => 0.2 * (saw(146.83, 8, t) + saw(220.0, 6, t)),
                // a melody: a new note every 150 ms
                _ => {
                    let notes = [220.0, 246.94, 277.18, 329.63, 293.66, 246.94];
                    let i = (t / 0.15) as usize;
                    let since = t - i as f64 * 0.15;
                    let env = (1.0 - (-since * 400.0).exp()) * (-since * 4.0).exp();
                    0.35 * env * saw(notes[i % notes.len()], 7, t)
                }
            }) as f32
        })
        .collect()
}

/// Repeats the last period: the lag where the end of `h` matches itself best.
fn repeat(h: &[f32], out: &mut [f32]) {
    const WIN: usize = 256;
    let n = h.len();
    let mut best = (LAG_MIN, f32::MIN);
    for lag in LAG_MIN..=LAG_MAX {
        let (mut xy, mut xx, mut yy) = (0f32, 0f32, 0f32);
        for k in 0..WIN {
            let (a, b) = (h[n - WIN + k], h[n - WIN + k - lag]);
            xy += a * b;
            xx += a * a;
            yy += b * b;
        }
        let c = if xx * yy <= 1e-12 {
            0.0
        } else {
            xy / (xx * yy).sqrt()
        };
        if c > best.1 {
            best = (lag, c);
        }
    }
    for (i, o) in out.iter_mut().enumerate() {
        *o = h[n - best.0 + i % best.0];
    }
}

/// The sparse model of `h`: delays and weights. Fitted on the last `WIN` frames against
/// their own past (every product taken over the same frames, whatever the delay: summed
/// over what is left of the history instead, long delays came out weaker than they are).
#[allow(clippy::needless_range_loop)]
fn fit(h: &[f32], k_max: usize) -> Vec<(usize, f64)> {
    const WIN: usize = 1024;
    let n = h.len();
    let x = |t: usize, d: usize| h[n - WIN + t - d] as f64;
    // the sound against itself at each delay, and each delayed copy's own strength
    let r0: f64 = (0..WIN).map(|t| x(t, 0) * x(t, 0)).sum();
    if r0 < 1e-9 {
        return Vec::new();
    }
    let target: Vec<f64> = (0..=LAG_MAX)
        .map(|d| (0..WIN).map(|t| x(t, 0) * x(t, d)).sum())
        .collect();
    let own: Vec<f64> = (0..=LAG_MAX)
        .map(|d| (0..WIN).map(|t| x(t, d) * x(t, d)).sum())
        .collect();
    let ridge = 1e-4 * r0;
    let mut lags: Vec<usize> = Vec::new();
    let mut phi: Vec<f64> = Vec::new();
    // each picked delay's copy against every delay's copy
    let mut cross: Vec<Vec<f64>> = Vec::new();
    for _ in 0..k_max {
        let mut best = (0usize, 0f64);
        for d in LAG_MIN..=LAG_MAX {
            if lags.iter().any(|&l| l.abs_diff(d) < 3) {
                continue;
            }
            let rho = target[d] - phi.iter().zip(&cross).map(|(p, c)| p * c[d]).sum::<f64>();
            let score = rho / (own[d] + ridge).sqrt();
            if score > best.1 {
                best = (d, score);
            }
        }
        // (nothing more to gain: under 5% of the sound's own strength)
        if best.0 == 0 || best.1 < 0.05 * r0.sqrt() {
            break;
        }
        let d = best.0;
        cross.push(
            (0..=LAG_MAX)
                .map(|e| (0..WIN).map(|t| x(t, d) * x(t, e)).sum())
                .collect(),
        );
        lags.push(d);
        // the weights of all the delays so far, solved together (Gaussian elimination)
        let k = lags.len();
        let mut m = vec![vec![0f64; k + 1]; k];
        for i in 0..k {
            for j in 0..k {
                m[i][j] = cross[i][lags[j]] + if i == j { ridge } else { 0.0 };
            }
            m[i][k] = target[lags[i]];
        }
        for c in 0..k {
            let p = (c..k)
                .max_by(|&a, &b| m[a][c].abs().total_cmp(&m[b][c].abs()))
                .unwrap();
            m.swap(c, p);
            for row in 0..k {
                if row != c && m[c][c].abs() > 1e-12 {
                    let f = m[row][c] / m[c][c];
                    for col in c..=k {
                        m[row][col] -= f * m[c][col];
                    }
                }
            }
        }
        phi = (0..k).map(|i| m[i][k] / m[i][i]).collect();
    }
    // kept from growing on its own: the weights together no more than 1.5
    let sum: f64 = phi.iter().map(|p| p.abs()).sum();
    if sum > 1.5 {
        phi.iter_mut().for_each(|p| *p *= 1.5 / sum);
    }
    lags.into_iter().zip(phi).collect()
}

fn predict(h: &[f32], model: &[(usize, f64)], out: &mut [f32]) {
    let n = h.len();
    for i in 0..out.len() {
        let mut v = 0f64;
        for &(d, p) in model {
            let s = if i >= d { out[i - d] } else { h[n + i - d] };
            v += p * s as f64;
        }
        out[i] = v as f32;
    }
}

fn main() {
    let gaps = [32usize, 64, 240, 720, 1920];
    for k_max in [1usize, 3] {
        println!("\nSNR over the gap (dB), repeat / sparse LP with up to {k_max} delays:");
        print!("{:<20}", "sound");
        for g in gaps {
            print!(" {:>15}", format!("{:.1} ms", g as f64 / 48.0));
        }
        println!();
        for (kind, name) in KINDS.iter().enumerate() {
            let s = sound(kind, 48_000 * 8);
            print!("{name:<20}");
            for g in gaps {
                let mut rng = Rng(0xC0FF_EE00 + kind as u64 * 31 + g as u64);
                let (mut sig, mut e_rep, mut e_lp) = (0f64, 0f64, 0f64);
                let (mut a, mut b) = (vec![0f32; g], vec![0f32; g]);
                for _ in 0..300 {
                    let at = HIST + (rng.next() * (s.len() - HIST - g) as f64) as usize;
                    let h = &s[at - HIST..at];
                    repeat(h, &mut a);
                    predict(h, &fit(h, k_max), &mut b);
                    for i in 0..g {
                        let o = s[at + i] as f64;
                        sig += o * o;
                        e_rep += (a[i] as f64 - o).powi(2);
                        e_lp += (b[i] as f64 - o).powi(2);
                    }
                }
                let db = |e: f64| 10.0 * (sig / e.max(1e-12)).log10();
                print!(" {:>6.1} / {:>6.1}", db(e_rep), db(e_lp));
            }
            println!();
        }
    }
    // what fitting costs (it would run on the audio thread, in the read that finds the gap)
    let s = sound(1, 48_000);
    let mut worst = 0f64;
    let mut total = 0f64;
    for i in 0..200 {
        let h = &s[i * 100..i * 100 + HIST];
        let t = std::time::Instant::now();
        let m = fit(h, 3);
        let us = t.elapsed().as_secs_f64() * 1e6;
        std::hint::black_box(m);
        worst = worst.max(us);
        total += us;
    }
    println!(
        "\nfitting (2048 frames, delays up to 800, 3 of them): {:.0} µs on average, worst {:.0} µs",
        total / 200.0,
        worst
    );
    println!("(one 64-frame callback is 1333 µs; the search for a period it does now: ~14 µs)");
}
