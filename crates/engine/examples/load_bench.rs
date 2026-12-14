//! How long the engine's audio processing takes with 1, 4 and 7 others in the room, at the
//! DAW's (or driver's) block sizes: the cost side of "can the buffer go lower?".
//!
//! Runs DAW mode in-process: a stand-in plugin hands blocks over the bridge at the real block
//! rate and times the answer; the others' packets arrive as they would from the network
//! thread. The input side's network send is not in here (a counting sink): see gachi-net's
//! `send_cost` example for that part.
//!
//! cargo run -p gachi-engine --release --example load_bench [seconds per case] [--stress] [--send | --send=copies] [--matrix]
//!
//! --send: the sink takes as long as sending to the room really does (see `send_time`).
//!
//! --matrix: rooms of 2, 4, 8 and 16, blocks of 16, 64 and 128 (packets as the app picks
//! them for the block), each link once and doubled (copies), sends timed as real ones: the
//! processing times, the upload that room needs at PCM16 and PCM24, and, each on its own,
//! what went wrong: the mix back later than the plugin waits for it (it plays the block
//! without it), short of a block when read (the mix a block late), the packets the others'
//! queues had no room for, and the times one of their buffers ran dry. Each over the time
//! measured and the blocks in it (the warm-up, the first tenth, is left out of all of them).
//!
//! --stress: 7 others, with the CPU kept busy (normal or audio priority threads), and how
//! often the mix comes back later than the plugin waits for it.

#[cfg(not(windows))]
fn main() {
    eprintln!("Windows only (DAW mode)");
}

#[cfg(windows)]
fn main() {
    imp::main();
}

#[cfg(windows)]
mod imp {
    use gachi_bridge::PluginEnd;
    use gachi_engine::{
        auto_packet_frames, CallbackLoad, Engine, EngineConfig, Frame, HostChoice, InputChannels,
        LoadWindow, PacketSink,
    };
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    const RATE: u32 = 48_000;
    const PACKET: usize = 32;

    /// Counts the packets; with `--send`, takes as long over each as sending it to the
    /// room does (about 5.5 µs a peer, doubled links 9.5: gachi-net's `send_cost`).
    struct Count(Arc<AtomicUsize>, Duration);
    impl PacketSink for Count {
        fn send(&mut self, _: &Frame) {
            self.0.fetch_add(1, Relaxed);
            let t = Instant::now();
            while t.elapsed() < self.1 {
                std::hint::spin_loop();
            }
        }
    }

    /// `--send`: the time a real send takes, per peer and packet; `--send=copies`: with
    /// every link doubled.
    fn send_time(peers: usize) -> Duration {
        let per_peer = match std::env::args()
            .find(|a| a.starts_with("--send"))
            .as_deref()
        {
            None => 0.0,
            Some("--send=copies") => 9.5,
            Some(_) => 5.5,
        };
        Duration::from_secs_f64(per_peer * peers as f64 * 1e-6)
    }

    fn show(w: &LoadWindow) -> String {
        format!(
            "{:>5.0} {:>5.0} {:>6.0} {:>6.0}",
            w.p50_us, w.p99_us, w.p999_us, w.max_us
        )
    }

    /// Noise, so nothing in the chain can take a shortcut on silence.
    fn noise(seed: &mut u64) -> f32 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        ((*seed >> 11) as f32 / (1u64 << 53) as f32 - 0.5) * 0.4
    }

    /// What a case measured beyond the times it prints, after the warm-up.
    struct Outcome {
        /// how long was measured (s), and the blocks in it
        secs: f64,
        blocks: u64,
        /// packets we sent a second (to each other member)
        sent_per_s: f64,
        /// blocks whose mix came back later than the plugin waits for it (it plays them
        /// without: see `wait` in `case_with`)
        over_wait: u64,
        /// blocks the plugin read short of a whole block (not there within the block's time)
        short: u64,
        /// the others' packets their queues had no room for
        dropped: u64,
        /// times one of the others' buffers ran dry
        dry: u64,
        /// the processing times (in, out, round trip)
        times: [LoadWindow; 3],
    }

    fn case(name: &str, peers: usize, block: usize, secs: f64) {
        case_with(name, peers, block, PACKET, send_time(peers), secs);
    }

    /// One case: `peers` others, the DAW's `block`, the others' packets of `packet` frames,
    /// each of our packets taking `send` to go out to the room.
    fn case_with(
        name: &str,
        peers: usize,
        block: usize,
        packet: usize,
        send: Duration,
        secs: f64,
    ) -> Outcome {
        std::env::set_var("GACHI_BRIDGE_NAME", name);
        let cfg = EngineConfig {
            host: HostChoice::Daw,
            input_device: None,
            output_device: None,
            sample_rate: RATE,
            buffer_size: block as u32,
            packet_frames: packet as u16,
            input: InputChannels::Stereo(0, 1),
            output: (0, 1),
        };
        let sent = Arc::new(AtomicUsize::new(0));
        let mut engine = Engine::start(cfg, Box::new(Count(sent.clone(), send))).expect("engine");
        let mut plugin = PluginEnd::open(name, 1).expect("bridge");
        plugin.set_format(RATE, block as u32);
        let (mut txs, handles): (Vec<_>, Vec<_>) = (0..peers)
            .map(|i| {
                let (tx, h) = engine.add_peer(10 + i as u16);
                h.params.jitter_target.store(300, Relaxed);
                (tx, h)
            })
            .unzip();
        let dry = || -> u64 {
            handles
                .iter()
                .map(|h| h.stats.underruns.load(Relaxed) as u64)
                .sum()
        };
        let (mut dropped, mut dry_before, mut sent_before) = (0u64, 0u64, 0usize);

        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut up = vec![0f32; block * 2];
        let mut down = vec![0f32; block * 2];
        let round = CallbackLoad::default();
        let period = Duration::from_secs_f64(block as f64 / RATE as f64);
        let blocks = (secs / period.as_secs_f64()) as u64;
        // the first tenth warms up: left out of every figure
        let warm = blocks / 10;
        let (mut seq, mut acc, mut short) = (0u32, 0usize, 0u64);
        // what the plugin waits for the mix before playing the block without it (crates/plugin-core:
        // a quarter of the block, at most 300 µs): longer and the mix comes a block late
        let wait = (period / 4).min(Duration::from_micros(300));
        let mut over_wait = 0u64;
        let start = Instant::now();
        let mut warmed = start;
        for b in 0..blocks {
            // the network thread: packets arrive at the rate they are played
            acc += block;
            while acc >= packet {
                acc -= packet;
                for tx in &mut txs {
                    let mut f = Frame {
                        seq,
                        channels: 2,
                        frames: packet as u16,
                        ..Frame::EMPTY
                    };
                    for s in &mut f.data[..packet * 2] {
                        *s = noise(&mut seed);
                    }
                    if tx.push(f).is_err() {
                        dropped += 1;
                    }
                }
                seq += 1;
            }
            for s in &mut up {
                *s = noise(&mut seed);
            }
            // the plugin: hand the block over and wait for the mix, as the DAW thread does
            let t = round.begin();
            let t0 = Instant::now();
            plugin.write_up(&up);
            let deadline = Instant::now() + period;
            while plugin.down_available() < block && Instant::now() < deadline {
                std::hint::spin_loop();
            }
            round.end(t);
            if b > warm && t0.elapsed() > wait {
                over_wait += 1;
            }
            if plugin.read_down(&mut down) < block && b > warm {
                short += 1;
            }
            // the next block at the DAW's pace
            let next = start + period * (b as u32 + 1);
            while Instant::now() < next {
                std::hint::spin_loop();
            }
            if b == warm {
                // drop the warm-up from every window
                round.take();
                engine.input_cb.load.take();
                engine.output_cb.load.take();
                dry_before = dry();
                sent_before = sent.load(Relaxed);
                dropped = 0;
                warmed = Instant::now();
            }
        }
        // the blocks after the warm-up, and their time (the wait below is not in it: no
        // block is handed over then, and the sends counted meanwhile are of the last ones)
        let measured = warmed.elapsed().as_secs_f64();
        let measured_blocks = blocks - warm - 1;
        // (the buffers publish their figures a moment after)
        std::thread::sleep(Duration::from_millis(50));
        let (r, i, o) = (
            round.take(),
            engine.input_cb.load.take(),
            engine.output_cb.load.take(),
        );
        let budget = period.as_secs_f64() * 1e6;
        let ran_dry = dry() - dry_before;
        println!(
            "{peers:>2} others  block {block:>3} ({budget:>4.0} µs) | in {} | out {} | round trip {} | {measured:.2} s, {measured_blocks} blocks: past the plugin's wait ({:.0} µs) {over_wait}, read short {short}, queue full {dropped}, ran dry {ran_dry}",
            show(&i),
            show(&o),
            show(&r),
            wait.as_secs_f64() * 1e6,
        );
        assert!(sent.load(Relaxed) > 0);
        let out = Outcome {
            secs: measured,
            blocks: measured_blocks,
            sent_per_s: (sent.load(Relaxed) - sent_before) as f64 / measured,
            over_wait,
            short,
            dropped,
            dry: ran_dry,
            times: [i, o, r],
        };
        drop(engine);
        out
    }

    /// `--matrix`: see the top of the file.
    fn matrix(secs: f64) {
        let name = format!("gachi-load-bench-{}", std::process::id());
        let mut rows = Vec::new();
        for people in [2usize, 4, 8, 16] {
            for block in [16usize, 64, 128] {
                for copies in [false, true] {
                    let others = people - 1;
                    let packet = auto_packet_frames(block);
                    let per_peer = if copies { 9.5 } else { 5.5 };
                    let send = Duration::from_secs_f64(per_peer * others as f64 * 1e-6);
                    let o = case_with(
                        &format!("{name}-m-{people}-{block}-{copies}"),
                        others,
                        block,
                        packet,
                        send,
                        secs,
                    );
                    rows.push((people, block, packet, copies, o));
                }
            }
        }
        println!();
        println!("people block packet copies | upload Mbps PCM16 PCM24 | in p99.9/max µs | out p99.9/max µs | round trip p99.9/max µs | measured s  blocks | wait µs past it | read short | queue full | ran dry");
        for (people, block, packet, copies, o) in rows {
            // what goes on the wire for each of our packets, to each other member: the
            // audio (stereo) + its header (12) + encryption (28) + IP/UDP (28)
            let mbps = |bytes: usize| {
                let wire = (packet * 2 * bytes + 68) as f64 * 8.0;
                o.sent_per_s * wire * (people - 1) as f64 * if copies { 2.0 } else { 1.0 } / 1e6
            };
            let [i, out, r] = &o.times;
            let wait = (block as f64 / RATE as f64 / 4.0 * 1e6).min(300.0);
            println!(
                "{people:>6} {block:>5} {packet:>6} {:>6} | {:>17.1} {:>5.1} | {:>6.0} / {:>5.0} | {:>7.0} / {:>5.0} | {:>13.0} / {:>5.0} | {:>10.2} {:>7} | {:>7.0} {:>7} | {:>10} | {:>10} | {:>7}",
                if copies { "yes" } else { "no" },
                mbps(2),
                mbps(3),
                i.p999_us,
                i.max_us,
                out.p999_us,
                out.max_us,
                r.p999_us,
                r.max_us,
                o.secs,
                o.blocks,
                wait,
                o.over_wait,
                o.short,
                o.dropped,
                o.dry,
            );
        }
    }

    /// Busy threads walking a big buffer (cache and memory traffic as well as CPU), at
    /// normal priority, or at the "Pro Audio" priority the DAW's own audio threads have.
    fn load(
        threads: usize,
        audio: bool,
        stop: Arc<std::sync::atomic::AtomicBool>,
    ) -> Vec<std::thread::JoinHandle<()>> {
        (0..threads)
            .map(|i| {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    if audio {
                        gachi_bridge::pro_audio();
                    }
                    let mut buf = vec![i as u64; 4 << 20]; // 32 MB each
                    let mut k = i;
                    while !stop.load(Relaxed) {
                        for _ in 0..4096 {
                            k = (k
                                .wrapping_mul(6364136223846793005)
                                .wrapping_add(1442695040888963407)
                                >> 33)
                                % buf.len();
                            buf[k] = buf[k].wrapping_mul(31).wrapping_add(7);
                        }
                    }
                    std::hint::black_box(&buf);
                })
            })
            .collect()
    }

    pub fn main() {
        let secs: f64 = std::env::args()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(5.0);
        if std::env::args().any(|a| a == "--matrix") {
            gachi_bridge::pro_audio();
            matrix(secs);
            return;
        }
        if std::env::args().any(|a| a == "--stress") {
            // 7 others, under no load, every logical CPU busy at normal priority, and half of
            // them busy at audio priority (a DAW with heavy plugins)
            gachi_bridge::pro_audio();
            let cpus = std::thread::available_parallelism().map_or(8, |n| n.get());
            let name = format!("gachi-load-bench-{}", std::process::id());
            for (label, n, audio) in [
                ("no load", 0, false),
                ("all CPUs busy, normal priority", cpus, false),
                ("half the CPUs busy, audio priority", cpus / 2, true),
                ("all CPUs busy, audio priority", cpus, true),
            ] {
                println!("== {label} ({n} threads)");
                let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let threads = load(n, audio, stop.clone());
                std::thread::sleep(Duration::from_millis(300));
                for block in [32, 64, 128] {
                    case(
                        &format!("{name}-{label}-{block}")
                            .replace(' ', "-")
                            .replace(',', ""),
                        7,
                        block,
                        secs,
                    );
                }
                stop.store(true, Relaxed);
                threads.into_iter().for_each(|t| t.join().unwrap());
            }
            return;
        }
        gachi_bridge::pro_audio();
        println!("µs, p50 p99 p99.9 max (engine's own processing; round trip = plugin hands over → mix back)");
        let name = format!("gachi-load-bench-{}", std::process::id());
        for block in [32, 64, 128] {
            for peers in [1, 4, 7, 11, 15] {
                case(&format!("{name}-{block}-{peers}"), peers, block, secs);
            }
        }
    }
}
