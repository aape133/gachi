//! After the buffer runs dry: what happens when the sound sent meanwhile is lost, against
//! when it is only late (held up, then all of it at once). How long the real sound is away,
//! how high the delay goes, and how the buffer settles back (fill, delay, drift control).
//!
//! cargo run -p gachi-engine --release --example refill_after_dry
//!
//! Sender and listener at 64 frames, packets of 64, a wired link (1 ms + a little), the
//! clocks alike; at 5 s nothing arrives for 30 ms. Per row: the fill (packets waiting,
//! averaged over 100 ms), the delay of the sound (ms, from the ramp it carries) and the
//! drift control's correction.

use gachi_engine::{Frame, JitterBuffer};

const FS: f64 = 48_000.0;
const PF: usize = 64;
const TARGET: f64 = 3.25;
const GAP: (f64, f64) = (5.0, 5.03);
const LAP: f64 = (1u64 << 20) as f64;

struct Row {
    t: f64,
    fill: f64,
    delay: f64,
    dry: u32,
    ppm: i32,
    /// frame of the read at which a packet starts, and the time from a packet's (mean)
    /// arrival to the read that first plays it (ms)
    phase: f64,
    margin: f64,
}

/// `lost`: the packets of the gap never come; else they come together at its end. No gap
/// when `gap` is false.
fn run(lost: bool, offset: f64, secs: f64, gap: bool) -> (f64, f64, Vec<Row>) {
    let mut x = 0x2545F4914F6CDD1Du64;
    let mut rnd = move || {
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        (x.wrapping_mul(0x2545F4914F6CDD1D) >> 11) as f64 / (1u64 << 53) as f64
    };
    let mut jb = JitterBuffer::new(4);
    jb.set_target_f(TARGET);
    let mut flying: Vec<(f64, u32)> = Vec::new();
    let mut seq = 0u32;
    let mut buf = vec![0f32; PF * 2];
    let mut rows = Vec::new();
    // where the gap's sound starts (ramp position), and when it is heard again
    let mut gap_first = u64::MAX;
    let mut back = f64::NAN;
    let mut worst = 0f64;
    let (mut fill, mut delay, mut n, mut nd) = (0f64, 0f64, 0u32, 0u32);
    let (mut phase, mut margin) = (0f64, 0f64);
    for r in 0..(secs * FS / PF as f64) as u64 {
        let now = r as f64 * PF as f64 / FS;
        loop {
            let leaves = (seq as f64 + 1.0) * PF as f64 / FS + offset;
            if leaves > now {
                break;
            }
            let mut arrives = leaves + 0.001 - 0.00015 * (1.0 - rnd()).ln();
            if gap && (GAP.0..GAP.1).contains(&leaves) {
                gap_first = gap_first.min(seq as u64 * PF as u64);
                if lost {
                    seq += 1;
                    continue;
                }
                arrives = arrives.max(GAP.1 + 0.001);
            }
            flying.push((arrives, seq));
            seq += 1;
        }
        let mut ready: Vec<(f64, u32)> = Vec::new();
        flying.retain(|&a| {
            let due = a.0 <= now;
            if due {
                ready.push(a);
            }
            !due
        });
        ready.sort_by_key(|&(_, s)| s);
        for (t, s) in ready {
            let mut f = Frame {
                seq: s,
                channels: 1,
                frames: PF as u16,
                ..Frame::EMPTY
            };
            for (k, v) in f.data[..PF].iter_mut().enumerate() {
                *v = ((s as usize * PF + k) % (1 << 20)) as f32 / LAP as f32;
            }
            jb.push_at(f, (t * 1e6) as u64 + 1);
        }
        jb.set_clock((now * 1e6) as u64 + 1);
        jb.read_stereo(&mut buf);
        let st = jb.stats();
        fill += st.depth as f64;
        n += 1;
        // real sound: the ramp goes on frame by frame through the whole read (made-up
        // sound repeats a stretch of it)
        let v0 = buf[0] as f64 * LAP;
        // the sound from the gap on is heard again (made-up sound repeats what came before)
        if back.is_nan() && now > GAP.0 && v0 > 256.0 {
            let idx = v0 + ((now * FS - v0) / LAP).round() * LAP;
            if idx as u64 >= gap_first {
                back = now;
            }
        }
        let step = (buf[2 * (PF - 1)] - buf[0]) as f64 * LAP;
        if (step - (PF - 1) as f64).abs() < 0.5 && v0 > 256.0 && v0 < LAP - 256.0 {
            let played = now;
            let idx = v0 + ((played * FS - v0) / LAP).round() * LAP;
            let d = (played - idx / FS) * 1000.0;
            if (0.0..200.0).contains(&d) {
                delay += d;
                nd += 1;
                let into = idx as u64 % PF as u64; // frame 0 is this far into its packet
                let phi = (PF as u64 - into) % PF as u64;
                phase += phi as f64;
                // the packet starting in this read (at `phi`): when it arrives on average
                let s = idx as u64 / PF as u64 + u64::from(into > 0);
                let arrives = (s as f64 + 1.0) * PF as f64 / FS + offset + 0.00115;
                margin += (now - arrives) * 1000.0;
                if now > 4.0 {
                    worst = worst.max(d);
                }
            }
        }
        if (r + 1) % 75 == 0 {
            rows.push(Row {
                t: (r + 1) as f64 * PF as f64 / FS,
                fill: fill / n as f64,
                delay: if nd > 0 { delay / nd as f64 } else { f64::NAN },
                dry: st.underruns,
                ppm: st.drift_ppm,
                phase: phase / nd.max(1) as f64,
                margin: margin / nd.max(1) as f64,
            });
            (fill, delay, n, nd) = (0.0, 0.0, 0, 0);
            (phase, margin) = (0.0, 0.0);
        }
    }
    // (how long after the link came back)
    let away = (back - GAP.1) * 1000.0;
    (away, worst, rows)
}

fn main() {
    let arg = std::env::args().nth(1);
    if let Some(offset) = arg.as_deref().and_then(|a| a.parse::<f64>().ok()) {
        // one sender offset (ms), no gap: how the start of the packets in the reads moves
        println!(
            "{:>6} {:>5} {:>8} {:>5} {:>5} {:>6}",
            "t (s)", "fill", "delay", "ppm", "phase", "margin"
        );
        for r in run(false, offset / 1000.0, 30.0, false).2.iter().step_by(5) {
            println!(
                "{:>6.1} {:>5.2} {:>5.2} ms {:>+5} {:>5.0} {:>6.2}",
                r.t, r.fill, r.delay, r.ppm, r.phase, r.margin
            );
        }
        return;
    }
    if arg.as_deref() == Some("phase") {
        // the same link, the sender's packets a fraction of a packet later each time: where
        // the packets start in the reads, and the delay with it (after 20 s, no gap)
        println!("send offset (ms)  delay from capture  phase (frames)  margin (ms)");
        let mut sum = 0.0;
        for k in 0..16 {
            let offset = 0.0002 + k as f64 / 16.0 * PF as f64 / FS;
            let (_, _, rows) = run(false, offset, 20.0, false);
            let last = &rows[rows.len() - 10..];
            let avg = |f: fn(&Row) -> f64| last.iter().map(f).sum::<f64>() / last.len() as f64;
            let (d, ph, m) = (avg(|r| r.delay), avg(|r| r.phase), avg(|r| r.margin));
            sum += ph;
            println!(
                "{:>12.3} {:>15.2} ms {:>12.0} {:>12.2}",
                offset * 1000.0,
                d,
                ph,
                m
            );
        }
        println!(
            "mean phase: {:.0} frames ({:.2} ms)",
            sum / 16.0,
            sum / 16.0 / FS * 1000.0
        );
        return;
    }
    println!(
        "target {TARGET} packets ({:.2} ms); at 5 s, 30 ms of packets lost / late",
        TARGET * PF as f64 / FS * 1000.0
    );
    let (lost, late) = (
        run(true, 0.0006, 40.0, true),
        run(false, 0.0006, 40.0, true),
    );
    println!(
        "sound from the gap on heard again, after the link is back: lost {:.1} ms, late {:.1} ms\nworst delay after: lost {:.1} ms, late {:.1} ms",
        lost.0, late.0, lost.1, late.1
    );
    println!(
        "{:>6} | {:>5} {:>8} {:>3} {:>5} {:>5} {:>6} | {:>5} {:>8} {:>3} {:>5} {:>5} {:>6}",
        "t (s)",
        "fill",
        "delay",
        "dry",
        "ppm",
        "phase",
        "margin",
        "fill",
        "delay",
        "dry",
        "ppm",
        "phase",
        "margin"
    );
    for (a, b) in lost.2.iter().zip(&late.2) {
        let tenth = (a.t * 10.0).round() as u32;
        let show = (48..=50).contains(&tenth)
            || (51..=56).contains(&tenth)
            || (tenth <= 100 && tenth.is_multiple_of(10))
            || tenth.is_multiple_of(50);
        if show {
            println!(
                "{:>6.1} | {:>5.2} {:>5.2} ms {:>3} {:>+5} {:>5.0} {:>6.2} | {:>5.2} {:>5.2} ms {:>3} {:>+5} {:>5.0} {:>6.2}",
                a.t, a.fill, a.delay, a.dry, a.ppm, a.phase, a.margin, b.fill, b.delay, b.dry,
                b.ppm, b.phase, b.margin
            );
        }
    }
}
