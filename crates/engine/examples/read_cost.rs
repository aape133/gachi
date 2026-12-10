//! What reading one peer's sound out of its jitter buffer costs the output callback: per
//! 64-frame read, for each packet size, with the clocks the same (frames copied as they
//! are) and a little apart (every frame interpolated: what a real peer always is).
//!
//! cargo run -p gachi-engine --release --example read_cost
//!
//! `load_bench` times the whole callback with peers on this PC's own clock, which is the
//! cheap case; this is the other one.
//!
//! The clock here ticks every 100 ns, so the median moves in steps of that. The mean (of
//! all but the slowest 1% of reads) tells two builds apart to a few ns.

use gachi_engine::{Frame, JitterBuffer};
use std::time::Instant;

const READ: usize = 64;

/// ns per 64-frame read (mean of all but the slowest 1%, p50, p99, max) over `reads` of them.
fn run(pf: usize, stereo: bool, ratio: f64, reads: usize) -> (f64, u64, u64, u64) {
    let mut jb = JitterBuffer::new(8);
    jb.set_drift_correction(false);
    // (the read rate a clock difference gives, held steady here)
    jb.set_base_ratio(ratio);
    let mut seq = 0u32;
    let mut push = |jb: &mut JitterBuffer| {
        let mut f = Frame {
            seq,
            channels: if stereo { 2 } else { 1 },
            frames: pf as u16,
            ..Frame::EMPTY
        };
        let ch = f.channels as usize;
        for (k, v) in f.data[..pf * ch].iter_mut().enumerate() {
            *v = (((seq as usize * pf * ch + k) * 2654435761) % 2000) as f32 / 1000.0 - 1.0;
        }
        jb.push(f);
        seq += 1;
    };
    for _ in 0..12 {
        push(&mut jb);
    }
    let mut buf = [0f32; READ * 2];
    let mut times = Vec::with_capacity(reads);
    let mut owed = 0f64;
    for _ in 0..reads {
        // as many packets in as the read takes out
        owed += READ as f64 * ratio / pf as f64;
        while owed >= 1.0 {
            push(&mut jb);
            owed -= 1.0;
        }
        let t = Instant::now();
        jb.read_stereo(&mut buf);
        times.push(t.elapsed().as_nanos() as u64);
        std::hint::black_box(&buf);
    }
    times.sort_unstable();
    let kept = &times[..times.len() * 99 / 100];
    (
        kept.iter().sum::<u64>() as f64 / kept.len() as f64,
        times[times.len() / 2],
        times[times.len() * 99 / 100],
        times[times.len() - 1],
    )
}

fn main() {
    println!("one peer, one 64-frame read, ns: mean / p50 / p99 / max");
    println!(
        "{:<22} {:>30} {:>30}",
        "packets", "clocks the same", "60 ppm apart"
    );
    for (pf, stereo) in [
        (16, true),
        (32, true),
        (64, true),
        (128, true),
        (32, false),
        (64, false),
    ] {
        let same = run(pf, stereo, 1.0, 200_000);
        let apart = run(pf, stereo, 1.000_06, 200_000);
        println!(
            "{:<22} {:>8.0} /{:>6} /{:>6} /{:>6} {:>8.0} /{:>6} /{:>6} /{:>6}",
            format!("{pf} frames, {}", if stereo { "stereo" } else { "mono" }),
            same.0,
            same.1,
            same.2,
            same.3,
            apart.0,
            apart.1,
            apart.2,
            apart.3
        );
    }
    println!("(a 64-frame callback is 1,333,000 ns; with 15 others it reads 15 of these)");
}
