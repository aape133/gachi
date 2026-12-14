//! Whether the latency a strip shows for a person is the delay their sound really has, for
//! buffer sizes alike and unlike on the two ends.
//!
//! cargo run -p gachi-engine --release --example shown_delay
//!
//! The sender's sound is a ramp (each sample its own index). Its ASIO input hands over a
//! block when the block is full plus the driver's safety offset (what the driver reports
//! as its input latency); the packets of the block leave then, cross a wired link, and wait
//! in the jitter buffer; our output callback reads a block and the driver plays its first
//! frame our output latency later. A frame's real delay is when it is played minus when it
//! was captured. What the strip shows is the app's sum (`Session::view_of`): their input
//! latency + half the round trip + the jitter target × the packet + our output latency;
//! since December 2026 plus half our block less half theirs (as their deliveries arrive).
//! "before" is the sum without that.

use gachi_engine::{Frame, JitterBuffer};

const FS: f64 = 48_000.0;
const SECONDS: f64 = 60.0;
/// the drivers' safety offsets (frames), as a USB interface reports them
const SAFETY_IN: f64 = 30.0;
const SAFETY_OUT: f64 = 40.0;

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

/// The app's automatic target (`auto_target_ms` and `to_packets` in app/src/session/tuning.rs)
/// for a wired link's spread, plus the sender's bursts (a block's packets leave together:
/// the last is a block late against the first).
fn auto_target(packet_ms: f64, out_ms: f64, burst_ms: f64) -> f64 {
    let spread = 1.5 + burst_ms;
    let by_spread = spread + 0.6 * packet_ms + 0.4 * out_ms + 0.25;
    let ms = by_spread
        .max(out_ms + packet_ms)
        .clamp(packet_ms, 40f64.max(out_ms + 4.0 * packet_ms));
    ((ms / packet_ms * 4.0).ceil() / 4.0).clamp(1.0, 128.0)
}

/// The app's packet size for a block (`auto_packet_frames`, for the sizes used here).
fn packet_for(block: usize) -> usize {
    if block <= 64 {
        block
    } else {
        64
    }
}

/// (mean real delay, its 1st and 99th percentile, shown before, shown now, underruns), ms.
fn run(send_block: usize, read: usize, ppm: f64, seed: u64) -> (f64, f64, f64, f64, f64, u32) {
    let pf = packet_for(send_block);
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ seed);
    let fs_send = FS * (1.0 + ppm * 1e-6);
    let packet_ms = pf as f64 / FS * 1000.0;
    let in_ms = (send_block as f64 + SAFETY_IN) / FS * 1000.0;
    let out_ms = (read as f64 + SAFETY_OUT) / FS * 1000.0;
    let burst_ms = (send_block - pf) as f64 / FS * 1000.0;
    let target = auto_target(packet_ms, read as f64 / FS * 1000.0, burst_ms);
    let mut jb = JitterBuffer::new(4);
    jb.set_target_f(target);
    let mut flying: std::collections::VecDeque<(f64, u32)> = Default::default();
    let (mut seq, mut next_block, mut last_arrival) = (0u32, 0u64, 0f64);
    let mut buf = vec![0f32; read * 2];
    let (mut sum_one_way, mut n_one_way) = (0f64, 0u64);
    let mut delays = Vec::new();
    let reads = (SECONDS * FS / read as f64) as u64;
    // (our callbacks fall anywhere in the sender's cycle: each seed another place)
    let t0 = rng.next() * read.max(send_block) as f64 / FS;
    for r in 0..reads {
        let now = t0 + r as f64 * read as f64 / FS;
        loop {
            // block `next_block` is full at its end, and handed over a safety offset later
            let full = (next_block + 1) as f64 * send_block as f64 / fs_send;
            let leaves = full + SAFETY_IN / fs_send + rng.next() * 0.0001;
            if leaves > now {
                break;
            }
            // (a block's packets leave one after another and travel together)
            let block_way = 0.001 + rng.exp(0.00015);
            for i in 0..send_block / pf {
                let one_way = block_way + i as f64 * 0.000_01;
                sum_one_way += one_way;
                n_one_way += 1;
                let arrives = (leaves + one_way).max(last_arrival);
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
                frames: pf as u16,
                ..Frame::EMPTY
            };
            for (k, v) in f.data[..pf].iter_mut().enumerate() {
                *v = ((s as usize * pf + k) % (1 << 20)) as f32 / (1 << 20) as f32;
            }
            jb.push_at(f, (t * 1e6) as u64 + 1);
        }
        jb.set_clock((now * 1e6) as u64 + 1);
        jb.read_stereo(&mut buf);
        if now < 10.0 {
            continue;
        }
        for k in [0, read / 2, read - 1] {
            let v = buf[2 * k] as f64 * (1 << 20) as f64;
            // played: the block's first frame our output latency after the callback
            let played = now + out_ms / 1000.0 + k as f64 / FS;
            if v > 256.0 && v < (1 << 20) as f64 - 256.0 {
                let lap = (1u64 << 20) as f64;
                let guess = played * fs_send;
                let idx = v + ((guess - v) / lap).round() * lap;
                let d = (played - idx / fs_send) * 1000.0;
                if (0.0..200.0).contains(&d) {
                    delays.push(d);
                }
            }
        }
    }
    let before = in_ms.max(packet_ms)
        + sum_one_way / n_one_way as f64 * 1000.0
        + target * packet_ms
        + out_ms;
    // (their deliveries as the buffer measured them, as the app reads them)
    let delivery_ms = jb.stats().delivery_us as f64 / 1000.0;
    let theirs_ms = if delivery_ms > 0.0 {
        delivery_ms
    } else {
        packet_ms
    };
    let jitter = (target * packet_ms + (read as f64 / FS * 1000.0 - theirs_ms) / 2.0).max(0.0);
    let now_shown = before - target * packet_ms + jitter;
    delays.sort_by(f64::total_cmp);
    let mean = delays.iter().sum::<f64>() / delays.len() as f64;
    let (lo, hi) = (delays[delays.len() / 100], delays[delays.len() * 99 / 100]);
    (mean, lo, hi, before, now_shown, jb.stats().underruns)
}

fn main() {
    println!(
        "{:<30} {:>9} {:>17} {:>9} {:>6} {:>9} {:>6} {:>4}",
        "their block / my block / ppm", "real", "(1%..99%)", "before", "off", "shown", "off", "dry"
    );
    for (send, read) in [
        (32, 32),
        (64, 64),
        (128, 128),
        (256, 256),
        (64, 128),
        (64, 256),
        (128, 64),
        (256, 64),
        (32, 128),
    ] {
        for ppm in [0.0, 30.0] {
            let mut acc = (0.0, f64::MAX, 0.0f64, 0.0, 0.0, 0u32);
            let seeds = 8;
            for s in 0..seeds {
                let (m, lo, hi, before, shown, dry) = run(send, read, ppm, s * 7919 + send as u64);
                acc.0 += m / seeds as f64;
                acc.1 = acc.1.min(lo);
                acc.2 = acc.2.max(hi);
                acc.3 = before;
                acc.4 += shown / seeds as f64;
                acc.5 += dry;
            }
            println!(
                "{:<30} {:>6.2} ms {:>6.2}..{:>6.2} ms {:>6.2} ms {:>+6.2} {:>6.2} ms {:>+6.2} {:>4}",
                format!("{send} / {read} / {ppm:+.0}"),
                acc.0,
                acc.1,
                acc.2,
                acc.3,
                acc.3 - acc.0,
                acc.4,
                acc.4 - acc.0,
                acc.5
            );
        }
    }
}
