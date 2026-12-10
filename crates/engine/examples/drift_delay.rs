//! How steady the delay stays while the two sound cards' clocks differ: the jitter buffer's
//! drift control (a PI controller on the averaged fill, see `jitter.rs`), with the fill
//! counted in packets alone (as it was up to 0.8) and with the packets' arrival times
//! counted in (`JitterBuffer::push_at`), on a wired link and on a Wi-Fi-like one.
//!
//! cargo run -p gachi-engine --release --example drift_delay
//!
//! The sound sent is a ramp (each sample its own index), so every sample played tells when
//! it was captured: the delay is the time played minus the time captured. Per case, from
//! 30 s to 120 s: the delay's mean, how far it wanders (max - min) and its deviation; then
//! what the buffer had to do (underruns / concealed / scaled) and the correction at the
//! end (ppm).
//!
//! What it showed (December 2026), in packets alone: nothing runs dry, but where the
//! clocks differ a little (5-60 ppm, as sound cards do) the delay swings slowly by
//! 0.5-1.5 ms. The packets waiting are a coarse measure: the sender hands over a buffer at
//! a time, and as the clocks slide past each other the reads fall earlier or later in its
//! cycle, so the count steps by a delivery while the control holds it. (The dead band is
//! not the cause: at 0 the swing is the same.) With the arrival times: see the output.

use gachi_engine::{Frame, JitterBuffer};

const FS: f64 = 48_000.0;
const PF: usize = 32;
const SECONDS: f64 = 120.0;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545F4914F6CDD1D) >> 11) as f64 / (1u64 << 53) as f64
    }
    fn exp(&mut self, mean: f64) -> f64 {
        -mean * (1.0 - self.next()).ln()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Link {
    /// ~1 ms, a little more now and then
    Wired,
    /// 2 ms and a few more at random, the access point handing packets over in bunches
    /// every 2-5 ms, and a hold of 20-40 ms every few seconds
    Wifi,
}

struct Case {
    ppm: f64,
    /// the sender's ASIO buffer (its packets leave that many frames at a time), and ours
    block: usize,
    read: usize,
    target: f64,
    link: Link,
    /// the arrival times are told to the buffer
    timed: bool,
}

/// The delay (ms) of each 100 ms of playing, and the buffer's stats.
fn run(c: &Case) -> (Vec<f64>, gachi_engine::JitterStats) {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ ((c.ppm as i64 as u64) << 8) ^ c.block as u64);
    let fs_send = FS * (1.0 + c.ppm * 1e-6);
    let mut jb = JitterBuffer::new(4);
    jb.set_target_f(c.target);
    // packets on their way: (arrival time in s, seq)
    let mut flying: std::collections::VecDeque<(f64, u32)> = Default::default();
    let (mut seq, mut next_block) = (0u32, 0u64);
    let mut buf = vec![0f32; c.read * 2];
    let mut delays = Vec::new();
    let (mut acc, mut acc_n) = (0f64, 0u32);
    // Wi-Fi: when the access point next hands over, and until when it holds everything
    let (mut bunch, mut hold_until, mut next_hold) = (0f64, 0f64, 3.0f64);
    let mut last_arrival = 0f64;
    let reads = (SECONDS * FS / c.read as f64) as u64;
    for r in 0..reads {
        let now = r as f64 * c.read as f64 / FS;
        // the sender's callbacks up to now: each hands over `block` frames as packets, a
        // little late (the OS)
        loop {
            let at = (next_block + 1) as f64 * c.block as f64 / fs_send;
            if at > now {
                break;
            }
            let leaves = at + rng.next() * 0.0002;
            for _ in 0..c.block / PF {
                let mut arrives = match c.link {
                    Link::Wired => leaves + 0.001 + rng.exp(0.00015),
                    Link::Wifi => {
                        let t = leaves + 0.002 + rng.exp(0.0015);
                        if t >= next_hold {
                            hold_until = t + 0.02 + rng.next() * 0.02;
                            next_hold = t + 2.0 + rng.next() * 4.0;
                        }
                        while bunch < t {
                            bunch += 0.002 + rng.next() * 0.003;
                        }
                        bunch.max(hold_until)
                    }
                };
                // (in order, as one link delivers)
                arrives = arrives.max(last_arrival);
                last_arrival = arrives;
                flying.push_back((arrives, seq));
                seq += 1;
            }
            next_block += 1;
        }
        while flying.front().is_some_and(|&(t, _)| t <= now) {
            let (t, s) = flying.pop_front().unwrap();
            let mut f = Frame {
                seq: s,
                channels: 1,
                frames: PF as u16,
                ..Frame::EMPTY
            };
            for (k, v) in f.data[..PF].iter_mut().enumerate() {
                // (the ramp wraps every 2^20 frames, to stay exact in an f32)
                *v = ((s as usize * PF + k) % (1 << 20)) as f32 / (1 << 20) as f32;
            }
            if c.timed {
                jb.push_at(f, (t * 1e6) as u64 + 1);
            } else {
                jb.push(f);
            }
        }
        if c.timed {
            jb.set_clock((now * 1e6) as u64 + 1);
        }
        jb.read_stereo(&mut buf);
        // the delay of the read's middle frame: played now, captured when the sender's
        // clock stood at its index
        let k = c.read / 2;
        let v = buf[2 * k] as f64 * (1 << 20) as f64;
        let played = now + k as f64 / FS;
        // (not where the ramp wraps: frames from both sides of the step are mixed there)
        if v > 256.0 && v < (1 << 20) as f64 - 256.0 {
            // which lap of the ramp: the one that puts the delay nearest to nothing
            let lap = (1u64 << 20) as f64;
            let guess = played * fs_send;
            let idx = v + ((guess - v) / lap).round() * lap;
            let d = (played - idx / fs_send) * 1000.0;
            if (0.0..200.0).contains(&d) {
                acc += d;
                acc_n += 1;
            }
        }
        if (r + 1) % (FS as u64 / 10 / c.read as u64) == 0 {
            delays.push(if acc_n > 0 {
                acc / acc_n as f64
            } else {
                f64::NAN
            });
            (acc, acc_n) = (0.0, 0);
        }
    }
    (delays, jb.stats())
}

fn main() {
    println!(
        "{:<34} | {:^44} | {:^44}",
        "case", "fill in packets alone", "with the arrival times"
    );
    // (the targets the app's automatic rule asks for on such links: see `jitter_sim`)
    let setups = [
        (Link::Wired, 64usize, 64usize, 5.5),
        (Link::Wired, 128, 64, 7.0),
        (Link::Wired, 64, 128, 6.0),
        (Link::Wired, 32, 64, 4.5),
        (Link::Wired, 256, 128, 14.0),
        (Link::Wifi, 64, 64, 60.0),
        (Link::Wifi, 128, 64, 62.0),
    ];
    let (mut worst, mut dry) = ([0f64; 2], [0u32; 2]);
    let (mut dev, mut dev_wifi, mut cases) = ([0f64; 2], [0f64; 2], [0u32; 2]);
    for (link, block, read, target) in setups {
        for ppm in [0.0, 5.0, 20.0, 60.0, -60.0, 200.0, -200.0, 500.0] {
            let mut cols = Vec::new();
            for (i, timed) in [false, true].into_iter().enumerate() {
                let c = Case {
                    ppm,
                    block,
                    read,
                    target,
                    link,
                    timed,
                };
                let (d, st) = run(&c);
                let steady: Vec<f64> = d[300..].iter().copied().filter(|v| v.is_finite()).collect();
                let mean = steady.iter().sum::<f64>() / steady.len() as f64;
                // (how far it wanders: between the 1st and the 99th of a hundred, so that
                // one odd tenth of a second is not the measure)
                let mut sorted = steady.clone();
                sorted.sort_by(f64::total_cmp);
                let (lo, hi) = (sorted[sorted.len() / 100], sorted[sorted.len() * 99 / 100]);
                let std = (steady.iter().map(|v| (v - mean).powi(2)).sum::<f64>()
                    / steady.len() as f64)
                    .sqrt();
                if link == Link::Wired {
                    worst[i] = worst[i].max(hi - lo);
                    dev[i] += std;
                    cases[0] += 1;
                } else {
                    dev_wifi[i] += std;
                    cases[1] += 1;
                }
                dry[i] += st.underruns;
                cols.push(format!(
                    "{:>6.2} ms {:>5.2} ms {:>5.3} ms  {}/{}/{}/{:+}",
                    mean,
                    hi - lo,
                    std,
                    st.underruns,
                    st.concealed,
                    st.scaled,
                    st.drift_ppm
                ));
            }
            println!(
                "{:<34} | {:<44} | {:<44}",
                format!(
                    "{} send {block} play {read} {ppm:+.0} ppm",
                    if link == Link::Wired {
                        "wired"
                    } else {
                        "Wi-Fi"
                    }
                ),
                cols[0],
                cols[1]
            );
        }
    }
    println!(
        "\nwired: the delay wanders {:.2} ms at most in packets alone, {:.2} ms with the arrival times",
        worst[0], worst[1]
    );
    println!(
        "its deviation on average: wired {:.3} ms and {:.3} ms, Wi-Fi {:.3} ms and {:.3} ms",
        dev[0] * 2.0 / cases[0] as f64,
        dev[1] * 2.0 / cases[0] as f64,
        dev_wifi[0] * 2.0 / cases[1] as f64,
        dev_wifi[1] * 2.0 / cases[1] as f64
    );
    println!("underruns in all: {} and {}", dry[0], dry[1]);
}
