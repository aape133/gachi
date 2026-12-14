//! Fits the room the automatic jitter target leaves above the measured spread
//! (app/src/session/tuning.rs `MARGIN_PACKETS`, `MARGIN_OUT`, `MARGIN_MS`): over the
//! buffers ASIO users run (32 to 256 frames, alike or not on the two ends), USB and
//! PCIe-like interfaces, the automatic packet size and a few chosen ones.
//!
//! cargo run -p gachi-engine --release --example margin_fit [-- seeds]
//! cargo run -p gachi-engine --release --example margin_fit -- check seeds a,b,c [a,b,c ...]
//!
//! The second plays the rules given (and the one in use) on that many fresh seeds, wired
//! and busy, and counts the gaps.
//!
//! What it showed (2026-12, 38 cases): the rule before, 1.6·packet + 0.25·output + 0.15
//! (fitted with `jitter_sim` when it fed the buffer without arrival times), stood 0.7 to
//! 3.3 ms above the need, 5.59 ms on average. 0.6·packet + 0.4·output + 0.25 stands 0.25 to
//! 2.3 ms above it, 5.02 ms on average (64/64: 1 ms less). Both played 24 × 60 s per case
//! with no gap, wired and busy; the median delay end to end came down 10.34 → 9.76 ms
//! wired, 18.29 → 17.68 ms busy. With 0.5 ms of safety the best rule (0.9·packet +
//! 0.4·output + 0.2) took 0.34 ms off the average instead of 0.57. Buffers of 256 need no
//! more than either rule gives here (`jitter_sim`, without arrival times, had them short).
//! In `policy_sim` (the app's balanced leaning, 24 seeds per link) the new rule left the
//! links that stall with as many breaks and as much time not real as before, at 0.3-0.4 ms
//! less delay.
//!
//! Model: as `usb_sim` (USB hands a buffer over at the next 1 ms tick; wired network with
//! rare spikes), with the two ends' buffers apart, and the jitter buffer fed as the app
//! feeds it: arrival times with each packet and the time of each read (`push_at`,
//! `set_clock`), so that its fill counts what the sender has captured since its last
//! delivery.
//!
//! Per case: the spread the app would measure (`everyday`, worst 30 s), and the smallest
//! target that plays every seed without a gap ("need"). A rule a·packet + b·output + c is
//! good when its target is at least need + `SAFETY` in every case; of those, the one with
//! the least delay over all cases wins. The rule in use and the winner are then played on
//! fresh seeds, and on a busier network (which the margin is not fitted to: there the
//! spread decides).

use gachi_engine::{auto_packet_frames, Frame, JitterBuffer};

const FS: f64 = 48_000.0;
const SECONDS: f64 = 60.0;
const USB_TICK: f64 = 1.0;
/// Room a rule must leave above the smallest clean target (ms), for what the model leaves
/// out.
const SAFETY: f64 = 0.25;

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
enum Bus {
    Usb,
    Even,
}

#[derive(Clone, Copy, PartialEq)]
enum Net {
    Wired,
    /// more jitter, a spike of 1-6 ms in 1% of packets
    Busy,
}

#[derive(Clone, Copy)]
struct Case {
    bus: Bus,
    net: Net,
    /// buffer frames of the sender and of us
    send: usize,
    play: usize,
    /// packet frames
    pkt: usize,
}

impl Case {
    fn pkt_ms(&self) -> f64 {
        self.pkt as f64 / FS * 1000.0
    }
    fn out_ms(&self) -> f64 {
        self.play as f64 / FS * 1000.0
    }
}

/// When the callback for buffer `k` runs: the buffer has filled at `(k+1)·buf` frames on
/// this machine's clock (`frame_ms` per frame); USB waits for the next tick.
fn callback_at(bus: Bus, k: u64, buf: usize, frame_ms: f64, phase: f64, os: f64) -> f64 {
    let filled = (k + 1) as f64 * buf as f64 * frame_ms;
    let t = match bus {
        Bus::Usb => phase + ((filled - phase) / USB_TICK).ceil() * USB_TICK,
        Bus::Even => filled,
    };
    t + os
}

struct Outcome {
    bad: u32,
    median: f64,
    spread: f64,
}

fn run(c: Case, target: f64, seed: u64) -> Outcome {
    let mut rng = Rng(seed);
    let drift = 1.0 + 60e-6; // the sender's clock runs 60 ppm fast
    let s_frame = 1000.0 / FS / drift;
    let r_frame = 1000.0 / FS;
    let (s_phase, r_phase) = (rng.next() * USB_TICK, rng.next() * USB_TICK);
    let os = |rng: &mut Rng| rng.next() * 0.02;
    let net = |rng: &mut Rng| match c.net {
        Net::Wired => {
            let mut d = 0.08 + rng.exp(0.03);
            if rng.next() < 0.002 {
                d += 0.3 + rng.next() * 0.9;
            }
            d
        }
        Net::Busy => {
            let mut d = 0.3 + rng.exp(0.4);
            if rng.next() < 0.01 {
                d += 1.0 + rng.next() * 5.0;
            }
            d
        }
    };
    // (µs on the app's clock: never 0)
    let us = |ms: f64| (1e6 + ms * 1000.0) as u64;

    let mut jb = JitterBuffer::new(1);
    jb.set_target_f(target);
    let mut out = vec![0f32; c.play * 2];
    let mut flight: Vec<(f64, u32)> = Vec::new();
    let (mut sk, mut seq) = (0u64, 0u32);
    let mut next_send = callback_at(c.bus, 0, c.send, s_frame, s_phase, os(&mut rng));
    let mut lat: Vec<f64> = Vec::new();
    // what gachi-net measures: lateness vs the earliest transit, worst per second
    let (mut min_transit, mut slot_max, mut slot_start) = (f64::MAX, 0.0f64, 0.0f64);
    let mut seconds = Vec::new();

    let mut rk = 0u64;
    loop {
        let now = callback_at(c.bus, rk, c.play, r_frame, r_phase, os(&mut rng));
        if now > SECONDS * 1000.0 {
            break;
        }
        // the sender's callbacks up to now: every packet its buffer completes leaves
        while next_send <= now {
            let captured = (sk + 1) * c.send as u64;
            while (seq as u64 + 1) * c.pkt as u64 <= captured {
                flight.push((next_send + net(&mut rng), seq));
                seq += 1;
            }
            sk += 1;
            next_send = callback_at(c.bus, sk, c.send, s_frame, s_phase, os(&mut rng));
        }
        flight.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        let n = flight.iter().take_while(|p| p.0 <= now).count();
        for (arr, s) in flight.drain(..n) {
            let mut f = Frame {
                seq: s,
                channels: 1,
                frames: c.pkt as u16,
                ..Frame::EMPTY
            };
            for (i, v) in f.data[..c.pkt].iter_mut().enumerate() {
                *v = (s as usize * c.pkt + i) as f32;
            }
            jb.push_at(f, us(arr));
            let transit = arr - (s as f64 + 1.0) * c.pkt as f64 * s_frame;
            min_transit = min_transit.min(transit);
            slot_max = slot_max.max(transit - min_transit);
            if arr - slot_start >= 1000.0 {
                seconds.push(slot_max);
                slot_max = 0.0;
                slot_start = arr;
            }
        }
        jb.set_clock(us(now));
        jb.read_stereo(&mut out);
        // heard from (rk + 2) buffers on, by the device clock
        let heard_at = (rk + 2) as f64 * c.play as f64 * r_frame;
        let mut last = f64::MIN;
        for (j, ch) in out.as_chunks::<2>().0.iter().enumerate() {
            let v = ch[0] as f64;
            if v > 1000.0 && v > last && v.fract().abs() < 0.999 {
                last = v;
                lat.push(heard_at + j as f64 * r_frame - v * s_frame);
            }
        }
        rk += 1;
    }
    lat.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let st = jb.stats();
    Outcome {
        bad: st.underruns + st.concealed,
        median: lat.get(lat.len() / 2).copied().unwrap_or(f64::NAN),
        spread: seconds.windows(30).map(everyday).fold(0.0, f64::max),
    }
}

/// Mirror of `everyday` in crates/net/src/stats.rs.
fn everyday(seconds: &[f64]) -> f64 {
    // the cost rule (gachi-net `buffer_level` at WORTH_BALANCED = 4)
    let moments = |level: f64| {
        let (mut m, mut run) = (0usize, 0usize);
        for &s in seconds.iter().chain([0.0].iter()) {
            if s > level {
                run += 1;
            } else if run > 0 {
                m += run.div_ceil(3);
                run = 0;
            }
        }
        m
    };
    let per_30s = 30.0 / seconds.len().max(10) as f64;
    let cost = |l: f64| l + 4.0 * moments(l) as f64 * per_30s;
    let mut level = seconds.iter().fold(f64::MAX, |m, &s| m.min(s)).min(40.0);
    for &l in seconds.iter().filter(|&&l| l <= 40.0) {
        if cost(l) < cost(level) {
            level = l;
        }
    }
    let lately = if seconds.len() >= 4 {
        seconds
            .iter()
            .rev()
            .take(4)
            .fold(f64::MAX, |m, &s| m.min(s))
            .min(40.0)
    } else {
        0.0
    };
    level.max(lately)
}

/// A margin rule: a·packet + b·output + c (ms).
#[derive(Clone, Copy, Debug)]
struct Rule {
    a: f64,
    b: f64,
    c: f64,
}

impl Rule {
    /// The app's target in packets (app/src/session/tuning.rs `auto_target_ms` and
    /// `to_packets`; wired: no jitter term).
    fn target(&self, spread: f64, c: &Case) -> f64 {
        let (pm, out) = (c.pkt_ms(), c.out_ms());
        let want = (spread + self.a * pm + self.b * out + self.c)
            .max(out + pm)
            .clamp(pm, 40f64.max(out + 4.0 * pm));
        ((want / pm * 4.0).ceil() / 4.0).clamp(1.0, 128.0)
    }
}

fn seeds(n: usize, from: u64) -> Vec<u64> {
    let mut g = Rng(from);
    (0..n)
        .map(|_| (g.next() * u64::MAX as f64) as u64 | 1)
        .collect()
}

/// The cases: buffers alike and not, the automatic packet size and some chosen ones.
fn cases() -> Vec<Case> {
    let auto = |b: usize| auto_packet_frames(b);
    let mut cases = Vec::new();
    for bus in [Bus::Usb, Bus::Even] {
        for b in [32, 48, 64, 96, 128, 192, 256] {
            cases.push((bus, b, b, auto(b)));
        }
        for (s, p) in [
            (64, 32),
            (32, 64),
            (64, 128),
            (128, 64),
            (128, 256),
            (256, 128),
            (256, 64),
            (64, 256),
        ] {
            cases.push((bus, s, p, auto(s)));
        }
        for (b, pkt) in [(64, 32), (64, 16), (32, 16), (128, 32)] {
            cases.push((bus, b, b, pkt));
        }
    }
    cases
        .into_iter()
        .map(|(bus, send, play, pkt)| Case {
            bus,
            net: Net::Wired,
            send,
            play,
            pkt,
        })
        .collect()
}

/// The rule in use (app/src/session/tuning.rs).
const NOW: Rule = Rule {
    a: 0.6,
    b: 0.4,
    c: 0.25,
};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "check") {
        let n = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(24);
        let mut rules = vec![NOW];
        for r in &args[2..] {
            let v: Vec<f64> = r.split(',').filter_map(|x| x.parse().ok()).collect();
            rules.push(Rule {
                a: v[0],
                b: v[1],
                c: v[2],
            });
        }
        check(&cases(), &rules, &seeds(n, 0x8CB9_2BA7_2F3D_8DD7));
        return;
    }
    let n: usize = args.first().and_then(|s| s.parse().ok()).unwrap_or(6);
    let fit_seeds = seeds(n, 0x9E37_79B9_7F4A_7C15);
    let fresh = seeds(n, 0xD1B5_4A32_D192_ED03);
    let cases = cases();

    // per case: the spread measured and the smallest clean target (ms)
    let mut found = Vec::new();
    for c in &cases {
        let pm = c.pkt_ms();
        let spread = fit_seeds
            .iter()
            .map(|&s| run(*c, 64.0, s).spread)
            .fold(0.0, f64::max);
        let clean = |t: f64| fit_seeds.iter().all(|&s| run(*c, t, s).bad == 0);
        let mut t = ((((spread - 1.5) / pm).max(0.5)) * 4.0).floor() / 4.0;
        // (clean where the search starts: further down first)
        while t > 0.5 && clean(t) && clean(t - 0.25) {
            t -= 0.25;
        }
        let need = loop {
            if t >= 128.0 || clean(t) {
                break t * pm;
            }
            t += 0.25;
        };
        found.push((*c, spread, need));
    }

    let now = NOW;
    // the rule with the least delay that leaves SAFETY above every need
    let mut best: Option<(f64, Rule)> = None;
    for ai in 0..=20 {
        for bi in 0..=20 {
            for ci in 0..=16 {
                let r = Rule {
                    a: ai as f64 * 0.1,
                    b: bi as f64 * 0.05,
                    c: ci as f64 * 0.05,
                };
                let mut sum = 0.0;
                let ok = found.iter().all(|(c, spread, need)| {
                    let ms = r.target(*spread, c) * c.pkt_ms();
                    sum += ms;
                    ms >= need + SAFETY
                });
                if ok && best.is_none_or(|(s, _)| sum < s - 1e-9) {
                    best = Some((sum, r));
                }
            }
        }
    }
    let Some((_, new)) = best else {
        println!("no rule leaves {SAFETY} ms everywhere");
        return;
    };
    println!(
        "{} seeds × {SECONDS:.0} s; rule now {now:?}, best {new:?} (safety {SAFETY} ms)",
        n
    );
    println!("bus   send play pkt | spread  need | now: ms  over | new: ms  over");
    let (mut sum_now, mut sum_new) = (0.0, 0.0);
    for (c, spread, need) in &found {
        let pm = c.pkt_ms();
        let (tn, tb) = (now.target(*spread, c) * pm, new.target(*spread, c) * pm);
        sum_now += tn;
        sum_new += tb;
        println!(
            "{:<5} {:>4} {:>4} {:>3} | {spread:>5.2} {need:>5.2} | {tn:>7.2} {:>5.2} | {tb:>7.2} {:>5.2}",
            if c.bus == Bus::Usb { "USB" } else { "even" },
            c.send,
            c.play,
            c.pkt,
            tn - need,
            tb - need,
        );
    }
    println!(
        "mean target: now {:.2} ms, new {:.2} ms",
        sum_now / found.len() as f64,
        sum_new / found.len() as f64
    );

    // both rules played on fresh seeds, wired and busy (the spread measured there)
    let cases: Vec<Case> = found.iter().map(|f| f.0).collect();
    check(&cases, &[now, new], &fresh);
}

/// Each rule played on every case and seed, wired and busy: gaps, and the median delay.
fn check(cases: &[Case], rules: &[Rule], seeds: &[u64]) {
    for net in [Net::Wired, Net::Busy] {
        let mut bad = vec![0u32; rules.len()];
        let mut med = vec![0.0f64; rules.len()];
        let mut gaps: Vec<Vec<String>> = vec![Vec::new(); rules.len()];
        for c in cases {
            let c = Case { net, ..*c };
            let spread = seeds
                .iter()
                .map(|&s| run(c, 64.0, s).spread)
                .fold(0.0, f64::max);
            for (k, r) in rules.iter().enumerate() {
                let t = r.target(spread, &c);
                let mut b = 0;
                for &s in seeds {
                    let o = run(c, t, s);
                    b += o.bad;
                    med[k] += o.median / (seeds.len() * cases.len()) as f64;
                }
                bad[k] += b;
                if b > 0 {
                    gaps[k].push(format!(
                        "{}/{}/{}{}: {b}",
                        c.send,
                        c.play,
                        c.pkt,
                        if c.bus == Bus::Usb { " USB" } else { "" }
                    ));
                }
            }
        }
        println!(
            "{} ({} seeds × {SECONDS:.0} s per case):",
            if net == Net::Wired { "wired" } else { "busy" },
            seeds.len()
        );
        for (k, r) in rules.iter().enumerate() {
            println!(
                "  {:.2}·packet + {:.2}·output + {:.2}: gaps {}, median delay {:.2} ms {}",
                r.a,
                r.b,
                r.c,
                bad[k],
                med[k],
                gaps[k].join(", ")
            );
        }
    }
}
