use super::*;

struct Nowhere;
impl PacketSink for Nowhere {
    fn send(&mut self, _: &Frame) {}
}

pub(super) fn shared() -> Shared {
    Shared {
        self_params: Arc::new(SelfParams::default()),
        self_meter: Arc::new(Meter::default()),
        master_meter: Arc::new(Meter::default()),
        input_meters: Arc::new(ChannelMeters::default()),
        metronome: Arc::new(MetronomeParams::default()),
        input_cb: Arc::new(CallbackStats::default()),
        output_cb: Arc::new(CallbackStats::default()),
        failed: Arc::new(AtomicU8::new(RUNNING)),
        origin: Instant::now(),
        fb_sent: rtrb::RingBuffer::new(4096).0,
        fb_played: rtrb::RingBuffer::new(4096).0,
    }
}

#[test]
fn automatic_packet_size_fits_the_block() {
    for (block, packet) in [
        (16, 16),
        (32, 32),
        (48, 48),
        (64, 64),
        (96, 48),
        (128, 64),
        (144, 48),
        (256, 64),
        (480, 60),
        (441, 63),
        (1024, 64),
    ] {
        assert_eq!(auto_packet_frames(block), packet, "block {block}");
    }
    // nothing fits: the biggest; tiny blocks: several to a packet
    assert_eq!(auto_packet_frames(127), 64);
    assert_eq!(auto_packet_frames(4), 8);
    assert_eq!(auto_packet_frames(0), 64);
}

/// The sizes of the packets sent, block by block.
struct Sizes(Arc<std::sync::Mutex<Vec<u16>>>);
impl PacketSink for Sizes {
    fn send(&mut self, f: &Frame) {
        self.0.lock().unwrap().push(f.frames);
    }
}

/// Automatic: every block leaves whole, in equal packets, whatever the device's block
/// is (not the buffer that was asked for), and a block size that changes is followed.
#[test]
fn automatic_packets_follow_the_real_block() {
    let cfg = EngineConfig {
        host: HostChoice::Asio,
        input_device: None,
        output_device: None,
        sample_rate: 48_000,
        buffer_size: 64, // asked for
        packet_frames: 0,
        input: InputChannels::Stereo(0, 1),
        output: (0, 1),
    };
    let sh = shared();
    let stats = sh.input_cb.clone();
    let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (_cmd_tx, cmd_rx) = rtrb::RingBuffer::new(8);
    let (garbage_tx, _garbage_rx) = rtrb::RingBuffer::new(8);
    let (mut input, _output) = processors(
        &cfg,
        Box::new(Sizes(sent.clone())),
        cmd_rx,
        garbage_tx,
        sh,
        (48_000, 2, 2, 64),
        true,
    );
    assert_eq!(
        stats.packet.load(Relaxed),
        64,
        "until the device shows its block: what fits the buffer asked for"
    );
    let mut run = |block: usize, blocks: usize| -> Vec<Vec<u16>> {
        let data = vec![0.1f32; block * 2];
        (0..blocks)
            .map(|_| {
                input.process(&data);
                std::mem::take(&mut *sent.lock().unwrap())
            })
            .collect()
    };
    // the device gives 96 (not the 64 asked for)
    let got = run(96, 40);
    assert!(
        got[10..].iter().all(|b| b == &[48, 48]),
        "96 → two of 48 per block: {:?}",
        &got[..12]
    );
    assert_eq!(stats.packet.load(Relaxed), 48);
    // nothing was lost over the change: every frame handed in was sent
    assert_eq!(
        got.iter().flatten().map(|&n| n as usize).sum::<usize>(),
        96 * 40
    );
    // the block becomes 144, then 32
    let got = run(144, 40);
    assert!(
        got[10..].iter().all(|b| b == &[48, 48, 48]),
        "{:?}",
        &got[..12]
    );
    let got = run(32, 40);
    assert!(got[10..].iter().all(|b| b == &[32]), "{:?}", &got[..12]);
    assert_eq!(stats.packet.load(Relaxed), 32);
    // a host that hands over blocks of all sizes: the packet size stays where it was
    for k in 0..60 {
        run(20 + (k * 7) % 40, 1);
    }
    assert_eq!(stats.packet.load(Relaxed), 32);
}

/// A chosen packet size is kept whatever the block.
#[test]
fn a_chosen_packet_size_is_kept() {
    let cfg = EngineConfig {
        host: HostChoice::Asio,
        input_device: None,
        output_device: None,
        sample_rate: 48_000,
        buffer_size: 96,
        packet_frames: 64,
        input: InputChannels::Stereo(0, 1),
        output: (0, 1),
    };
    let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (_cmd_tx, cmd_rx) = rtrb::RingBuffer::new(8);
    let (garbage_tx, _garbage_rx) = rtrb::RingBuffer::new(8);
    let (mut input, _output) = processors(
        &cfg,
        Box::new(Sizes(sent.clone())),
        cmd_rx,
        garbage_tx,
        shared(),
        (48_000, 2, 2, 96),
        true,
    );
    let data = vec![0.1f32; 96 * 2];
    for _ in 0..20 {
        input.process(&data);
    }
    assert!(sent.lock().unwrap().iter().all(|&n| n == 64));
}

/// Frames the software monitor adds on top of the device's own buffers: input and output
/// run in the same ASIO buffer switch (input first), so what comes in during a block can
/// go out in that same block (0 added).
/// (delay at the block's middle frame, smallest and largest delay over the last 100
/// blocks, frames that did not follow their predecessor, monitor jitter-buffer stats)
fn monitor_delay(
    block: usize,
    packet: u16,
    output_first: bool,
) -> (Option<i64>, i64, i64, usize, u64) {
    let cfg = EngineConfig {
        host: HostChoice::Asio,
        input_device: None,
        output_device: None,
        sample_rate: 48_000,
        buffer_size: block as u32,
        packet_frames: packet,
        input: InputChannels::Stereo(0, 1),
        output: (0, 1),
    };
    let sh = shared();
    let params = sh.self_params.clone();
    params.monitor.store(true, Relaxed);
    let (_cmd_tx, cmd_rx) = rtrb::RingBuffer::new(8);
    let (garbage_tx, _garbage_rx) = rtrb::RingBuffer::new(8);
    let (mut input, mut output) = processors(
        &cfg,
        Box::new(Nowhere),
        cmd_rx,
        garbage_tx,
        sh,
        (48_000, 2, 2, block as u32),
        true,
    );
    // each input sample carries its own frame number (small, so the limiter leaves it be)
    let code = |n: usize| 1e-6 * (n as f32 + 1.0);
    let mut inbuf = vec![0f32; block * 2];
    let mut out = vec![0f32; block * 2];
    let mut delay = None;
    let (mut lo, mut hi, mut breaks) = (i64::MAX, i64::MIN, 0usize);
    let mut prev: Option<i64> = None;
    for b in 0..400 {
        for k in 0..block {
            inbuf[k * 2] = code(b * block + k);
            inbuf[k * 2 + 1] = code(b * block + k);
        }
        if output_first {
            output.process(&mut out);
            input.process(&inbuf);
        } else {
            input.process(&inbuf);
            output.process(&mut out);
        }
        if b >= 300 {
            for k in 0..block {
                let v = out[k * 2];
                let n = (v / 1e-6).round() as i64 - 1;
                // the frame that came out at output position b·block + k
                let d = (b * block + k) as i64 - n;
                if v > 0.5e-6 && (v / 1e-6 - (v / 1e-6).round()).abs() < 0.01 {
                    lo = lo.min(d);
                    hi = hi.max(d);
                    if k == block / 2 {
                        delay = Some(d);
                    }
                }
                if prev.is_some_and(|p| n != p + 1) {
                    breaks += 1;
                }
                prev = Some(n);
            }
        }
    }
    (delay, lo, hi, breaks, output.monitor_missing)
}

/// Any block and packet size: the block that came in goes out (it used to go through a
/// one-packet jitter buffer, which broke up at 48/32 and from 256/32 on: crackling).
#[test]
fn the_software_monitor_adds_nothing_beyond_the_device() {
    for (block, packet) in [
        (32, 32),
        (64, 32),
        (128, 32),
        (64, 16),
        (48, 32),
        (96, 32),
        (256, 32),
        (512, 32),
        (1024, 16),
        (2048, 32),
    ] {
        let (d, lo, hi, breaks, missing) = monitor_delay(block, packet, false);
        println!("monitor: block {block:>4}, packet {packet}: added {d:?} (range {lo}..{hi}), breaks {breaks}, missing {missing}");
        assert_eq!(
            (lo, hi, breaks),
            (0, 0, 0),
            "block {block}, packet {packet}"
        );
        assert_eq!(missing, 0, "block {block}");
    }
}

/// The monitor switched off and on in the middle of a sound: your own sound goes and comes
/// over a few ms. (It was cut from one sample to the next: a click, as loud as the sound
/// was at that moment.)
#[test]
fn the_software_monitor_is_switched_without_a_click() {
    let block = 64usize;
    let cfg = EngineConfig {
        host: HostChoice::Asio,
        input_device: None,
        output_device: None,
        sample_rate: 48_000,
        buffer_size: block as u32,
        packet_frames: 32,
        input: InputChannels::Stereo(0, 1),
        output: (0, 1),
    };
    let sh = shared();
    let params = sh.self_params.clone();
    params.monitor.store(true, Relaxed);
    let (_cmd_tx, cmd_rx) = rtrb::RingBuffer::new(8);
    let (garbage_tx, _garbage_rx) = rtrb::RingBuffer::new(8);
    let (mut input, mut output) = processors(
        &cfg,
        Box::new(Nowhere),
        cmd_rx,
        garbage_tx,
        sh,
        (48_000, 2, 2, block as u32),
        true,
    );
    // a held level: whatever moves in the output is the switch
    let inbuf = vec![0.5f32; block * 2];
    let mut out = vec![0f32; block * 2];
    let (mut prev, mut biggest) = (0.5f32, 0f32);
    for b in 0..300 {
        match b {
            100 => params.monitor.store(false, Relaxed),
            200 => params.monitor.store(true, Relaxed),
            _ => {}
        }
        input.process(&inbuf);
        output.process(&mut out);
        if b >= 10 {
            for f in out.as_chunks::<2>().0 {
                assert_eq!(f[0], f[1], "block {b}");
                biggest = biggest.max((f[0] - prev).abs());
                prev = f[0];
            }
        }
        // there or gone altogether, well before the next switch
        match b {
            99 | 299 => assert_eq!(out[block * 2 - 1], 0.5, "block {b}: on"),
            199 => assert_eq!(out[block * 2 - 1], 0.0, "block {b}: off"),
            _ => {}
        }
    }
    println!("biggest step from one sample to the next: {biggest}");
    assert!(biggest < 0.005, "a step of {biggest} (the sound is at 0.5)");
}

/// The two audio callbacks never touch the allocator: with three others in the room,
/// packets lost (concealment), a stall and its burst (catching up by playing faster),
/// targets moved up and down (stretching), a muted and a soloed peer.
#[test]
fn the_audio_callbacks_do_not_allocate() {
    let cfg = EngineConfig {
        host: HostChoice::Asio,
        input_device: None,
        output_device: None,
        sample_rate: 48_000,
        buffer_size: 64,
        packet_frames: 32,
        input: InputChannels::Stereo(0, 1),
        output: (0, 1),
    };
    let sh = shared();
    sh.self_params.monitor.store(true, Relaxed);
    let (mut cmd_tx, cmd_rx) = rtrb::RingBuffer::new(8);
    let (garbage_tx, _garbage_rx) = rtrb::RingBuffer::new(8);
    let (mut input, mut output) = processors(
        &cfg,
        Box::new(Nowhere),
        cmd_rx,
        garbage_tx,
        sh,
        (48_000, 2, 2, 64),
        true,
    );
    let mut peers = Vec::new();
    for id in 1..=3u16 {
        let (tx, rx) = rtrb::RingBuffer::<Frame>::new(PEER_RING);
        let handle = PeerHandle {
            params: Arc::new(PeerParams::default()),
            meter: Arc::new(Meter::default()),
            stats: Arc::new(SharedJitterStats::default()),
        };
        let slot = Box::new(PeerSlot {
            id,
            rx,
            jitter: JitterBuffer::new(3),
            handle: handle.clone(),
            gains: (f32::NAN, f32::NAN),
            channels: 2,
        });
        assert!(cmd_tx.push(Cmd::AddPeer(slot)).is_ok());
        peers.push((tx, handle));
    }
    let tone = |seq: u32| {
        let mut f = Frame {
            seq,
            channels: 2,
            frames: 32,
            ..Frame::EMPTY
        };
        for k in 0..32 {
            let v = 0.3
                * (std::f32::consts::TAU * 220.0 * (seq as usize * 32 + k) as f32 / 48_000.0).sin();
            f.data[k * 2] = v;
            f.data[k * 2 + 1] = v;
        }
        f
    };
    let inbuf = vec![0.1f32; 64 * 2];
    let mut out = vec![0f32; 64 * 2];
    // warm up outside the guard (the peers are taken in, buffers primed)
    let mut seq = 0u32;
    let mut held: Vec<u32> = Vec::with_capacity(256);
    let mut block = |b: u32,
                     input: &mut InputProcessor,
                     output: &mut OutputProcessor,
                     peers: &mut Vec<(rtrb::Producer<Frame>, PeerHandle)>,
                     held: &mut Vec<u32>| {
        for _ in 0..2 {
            let stalled = (600..630).contains(&(b % 1000)); // 40 ms of nothing, then all at once
            let lost = seq % 97 == 5;
            if stalled {
                held.push(seq);
            } else {
                for s in held.drain(..) {
                    for (tx, _) in peers.iter_mut() {
                        let _ = tx.push(tone(s));
                    }
                }
                if !lost {
                    for (tx, _) in peers.iter_mut() {
                        let _ = tx.push(tone(seq));
                    }
                }
            }
            seq += 1;
        }
        // targets move, a peer is muted, another soloed for a while
        let target = match (b / 400) % 3 {
            0 => 300,
            1 => 1500,
            _ => 500,
        };
        for (_, h) in peers.iter() {
            h.params.jitter_target.store(target, Relaxed);
        }
        peers[0].1.params.mute.store((b / 700) % 2 == 1, Relaxed);
        peers[1].1.params.solo.store((b / 900) % 2 == 1, Relaxed);
        input.process(&inbuf);
        output.process(&mut out);
    };
    for b in 0..100 {
        block(b, &mut input, &mut output, &mut peers, &mut held);
    }
    let calls = crate::alloc_guard::count(|| {
        for b in 100..4100 {
            block(b, &mut input, &mut output, &mut peers, &mut held);
        }
    });
    let st = peers[0].1.stats.clone();
    assert!(
        st.concealed.load(Relaxed) > 0 && st.underruns.load(Relaxed) > 0,
        "the test must exercise concealment and dry-outs"
    );
    assert_eq!(
        calls, 0,
        "the audio callbacks asked the allocator {calls} times"
    );
    // (the guard does count: one Vec is an allocation and a free)
    assert!(crate::alloc_guard::count(|| drop(std::hint::black_box(vec![1u8; 100]))) >= 2);
}

/// Frames as the network would carry them: kept to be handed to a peer's slot.
struct Wire(Arc<std::sync::Mutex<Vec<Frame>>>);
impl PacketSink for Wire {
    fn send(&mut self, f: &Frame) {
        self.0.lock().unwrap().push(*f);
    }
}

/// Least-squares fit of `x` to a sine at `w` rad/sample: (amplitude, signal/error dB).
fn fit_tone(x: &[f64], w: f64) -> (f64, f64) {
    let (mut ss, mut cc, mut sc, mut xs, mut xc) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (k, &v) in x.iter().enumerate() {
        let (s, c) = (w * k as f64).sin_cos();
        ss += s * s;
        cc += c * c;
        sc += s * c;
        xs += v * s;
        xc += v * c;
    }
    let det = ss * cc - sc * sc;
    let (a, b) = ((xs * cc - xc * sc) / det, (xc * ss - xs * sc) / det);
    let (mut sig, mut err) = (0.0, 0.0);
    for (k, &v) in x.iter().enumerate() {
        let (s, c) = (w * k as f64).sin_cos();
        let m = a * s + b * c;
        sig += m * m;
        err += (v - m) * (v - m);
    }
    (
        (a * a + b * b).sqrt(),
        10.0 * (sig / err.max(1e-300)).log10(),
    )
}

/// One PC plays a tone into its input; the packets go through the wire format (16 or 24
/// bit) into another PC's peer slot, which mixes it out. Returns (level change dB,
/// signal/error dB, left−right difference) of what that PC's speakers get.
fn through_the_room(
    level_db: f64,
    freq: f64,
    format: gachi_proto::audio::SampleFormat,
    peers: usize,
) -> (f64, f64, f64) {
    use gachi_proto::audio::{decode, decode_samples, encode_audio, Packet, MAX_PACKET};
    let cfg = EngineConfig {
        host: HostChoice::Asio,
        input_device: None,
        output_device: None,
        sample_rate: 48_000,
        buffer_size: 64,
        packet_frames: 32,
        input: InputChannels::Stereo(0, 1),
        output: (0, 1),
    };
    let wire = Arc::new(std::sync::Mutex::new(Vec::new()));
    // the player
    let (_c1, cmd_rx) = rtrb::RingBuffer::new(8);
    let (g1, _g1) = rtrb::RingBuffer::new(8);
    let (mut player, _) = processors(
        &cfg,
        Box::new(Wire(wire.clone())),
        cmd_rx,
        g1,
        shared(),
        (48_000, 2, 2, 64),
        true,
    );
    // the listener, with `peers` others in the room playing the same
    let (mut cmd_tx, cmd_rx) = rtrb::RingBuffer::new(8);
    let (g2, _g2) = rtrb::RingBuffer::new(8);
    let (_, mut listener) = processors(
        &cfg,
        Box::new(Nowhere),
        cmd_rx,
        g2,
        shared(),
        (48_000, 2, 2, 64),
        true,
    );
    let mut rings = Vec::new();
    for id in 1..=peers as u16 {
        let (tx, rx) = rtrb::RingBuffer::<Frame>::new(PEER_RING);
        let handle = PeerHandle {
            params: Arc::new(PeerParams::default()),
            meter: Arc::new(Meter::default()),
            stats: Arc::new(SharedJitterStats::default()),
        };
        let slot = Box::new(PeerSlot {
            id,
            rx,
            jitter: JitterBuffer::new(3),
            handle,
            gains: (f32::NAN, f32::NAN),
            channels: 2,
        });
        assert!(cmd_tx.push(Cmd::AddPeer(slot)).is_ok());
        rings.push(tx);
    }
    let amp = 10f64.powf(level_db / 20.0);
    let w = std::f64::consts::TAU * freq / 48_000.0;
    let (mut inbuf, mut out) = (vec![0f32; 64 * 2], vec![0f32; 64 * 2]);
    let (mut left, mut right) = (Vec::new(), Vec::new());
    let mut packet = [0u8; MAX_PACKET];
    let blocks = 1500; // 2 s
    for b in 0..blocks {
        for k in 0..64 {
            let v = (amp * (w * (b * 64 + k) as f64).sin()) as f32;
            inbuf[k * 2] = v;
            inbuf[k * 2 + 1] = v;
        }
        player.process(&inbuf);
        for f in wire.lock().unwrap().drain(..) {
            let n = encode_audio(&mut packet, 1, f.seq, f.channels, format, f.samples());
            let Ok(Packet::Audio {
                header, payload, ..
            }) = decode(&packet[..n])
            else {
                panic!("not audio")
            };
            let mut g = Frame {
                seq: header.seq,
                channels: header.channels,
                frames: header.frames,
                ..Frame::EMPTY
            };
            decode_samples(&header, payload, &mut g.data);
            for tx in rings.iter_mut() {
                assert!(tx.push(g).is_ok());
            }
        }
        listener.process(&mut out);
        if b >= blocks - 750 {
            left.extend(out.chunks(2).map(|s| s[0] as f64));
            right.extend(out.chunks(2).map(|s| s[1] as f64));
        }
    }
    let (a, snr) = fit_tone(&left, w);
    let lr = left
        .iter()
        .zip(&right)
        .map(|(l, r)| (l - r).abs())
        .fold(0.0, f64::max);
    (20.0 * (a / amp).log10(), snr, lr)
}

/// What one player sends reaches the others as it was played: level kept, nothing added
/// beyond the wire format's own rounding (16 bit: dither noise ~ -91 dBFS; 24 bit: far
/// below), both sides alike. Several playing loud at once: the limiter keeps the sum
/// under full scale without distortion.
#[test]
fn the_room_hears_what_was_played() {
    use gachi_proto::audio::SampleFormat::{Pcm16, Pcm24};
    for (format, name) in [(Pcm16, "16 bit"), (Pcm24, "24 bit")] {
        for level in [-6.0, -20.0, -40.0] {
            for freq in [100.0, 1000.0, 10_000.0] {
                let (gain, snr, lr) = through_the_room(level, freq, format, 1);
                println!("{name}: {level:>5} dBFS {freq:>6} Hz -> level {gain:+.3} dB, signal/error {snr:5.1} dB, L-R {lr:.1e}");
                assert!(
                    gain.abs() < 0.05,
                    "{name} {level} dB {freq} Hz: level moved {gain:+.3} dB"
                );
                // (16 bit: each side gets its own dither, a step or two apart)
                let lr_max = if format == Pcm16 { 3.0 / 32768.0 } else { 1e-6 };
                assert!(lr < lr_max, "{name}: left and right differ by {lr:.1e}");
                // (16 bit: the dither's noise floor sets it, ~ 91 dB below full scale)
                let floor = if format == Pcm16 {
                    85.0 + level
                } else {
                    100.0f64.min(120.0 + level)
                };
                assert!(
                    snr > floor,
                    "{name} {level} dB {freq} Hz: signal/error {snr:.1} dB (wanted > {floor:.0})"
                );
            }
        }
    }
    // three playing a loud tone together: 3 × -6 dBFS sums over full scale
    let (gain, snr, _) = through_the_room(-6.0, 1000.0, Pcm24, 3);
    let peak = 20.0 * (3.0f64 * 10f64.powf(-6.0 / 20.0)).log10();
    println!(
        "3 × -6 dBFS: sum {peak:+.1} dBFS -> {:+.2} dBFS out, signal/error {snr:.1} dB",
        gain - 6.0
    );
    assert!(
        snr > 60.0,
        "the limiter distorted a steady sum: {snr:.1} dB"
    );
}

/// A host that runs the output before the input: one block late, still unbroken.
#[test]
fn the_software_monitor_survives_output_first() {
    for block in [32, 64, 256] {
        let (_, lo, hi, breaks, missing) = monitor_delay(block, 32, true);
        assert_eq!(
            (lo, hi, breaks),
            (block as i64, block as i64, 0),
            "block {block}"
        );
        assert_eq!(missing, block as u64, "only the very first block is empty");
    }
}

/// The loudest sample sent, and how many were sent.
struct Loudest(Arc<std::sync::Mutex<(f32, usize)>>);
impl PacketSink for Loudest {
    fn send(&mut self, f: &Frame) {
        let mut m = self.0.lock().unwrap();
        for s in f.samples() {
            m.0 = m.0.max(s.abs());
        }
        m.1 += f.samples().len();
    }
}

/// A gain turned up past what the input can take, or a mic and a pair added up: what is
/// sent stays under full scale (was cut off flat in the packet), and a sound at a sane
/// level goes out exactly as it came.
#[test]
fn what_is_sent_never_passes_full_scale() {
    let send = |input: InputChannels, gain: f32, amp: f32| -> f32 {
        let cfg = EngineConfig {
            host: HostChoice::Asio,
            input_device: None,
            output_device: None,
            sample_rate: 48_000,
            buffer_size: 64,
            packet_frames: 0,
            input,
            output: (0, 1),
        };
        let sh = shared();
        sh.self_params.input_gain.store(gain);
        let got = Arc::new(std::sync::Mutex::new((0f32, 0usize)));
        let (_cmd_tx, cmd_rx) = rtrb::RingBuffer::new(8);
        let (garbage_tx, _garbage_rx) = rtrb::RingBuffer::new(8);
        let (mut input, _output) = processors(
            &cfg,
            Box::new(Loudest(got.clone())),
            cmd_rx,
            garbage_tx,
            sh,
            (48_000, 3, 2, 64),
            true,
        );
        let mut n = 0usize;
        for _ in 0..750 {
            let block: Vec<f32> = (0..64)
                .flat_map(|_| {
                    let s = amp * (std::f32::consts::TAU * 220.0 * n as f32 / 48_000.0).sin();
                    n += 1;
                    [s, s, s]
                })
                .collect();
            input.process(&block);
        }
        let (peak, count) = *got.lock().unwrap();
        assert!(count > 0, "something was sent");
        peak
    };
    let ceiling = crate::limiter::CEILING;
    // +12 dB on a sound at 0.8
    let p = send(InputChannels::Stereo(0, 1), 4.0, 0.8);
    assert!(p <= ceiling + 1e-6, "turned up: {p}");
    // the mic in the middle and the pair on top, all three near the top
    let p = send(
        InputChannels::Mix {
            mono: 0,
            pair: (1, 2),
        },
        1.0,
        0.9,
    );
    assert!(p <= ceiling + 1e-6, "mic and pair: {p}");
    // a sane level: as it came (the limiter does nothing)
    let p = send(InputChannels::Stereo(0, 1), 1.0, 0.5);
    assert!((p - 0.5).abs() < 1e-3, "untouched: {p}");
}

/// A new stream's packet numbers start far behind where the last one got to, however
/// short that one was (reopened twice within a second): the receiver plays the new one at
/// once. (From 0 every time, the new one's first packets were dropped as late ones for as
/// long as the short one had lasted.)
#[test]
fn a_new_stream_is_heard_at_once_however_short_the_last() {
    let packet = |seq: u32, v: f32| {
        let mut f = Frame {
            seq,
            channels: 1,
            frames: 64,
            ..Frame::EMPTY
        };
        f.data[..64].fill(v);
        f
    };
    for n in [1u32, 30, 200, 900, 5000] {
        for start in [0u32, far_behind(0), 1 << 31, u32::MAX - 50] {
            let mut jb = JitterBuffer::new(2);
            let mut out = [0f32; 128];
            for k in 0..n {
                jb.push(packet(start.wrapping_add(k), 0.2));
                jb.read_stereo(&mut out);
            }
            let late = jb.stats().late;
            let next = far_behind(start.wrapping_add(n));
            assert!((next.wrapping_sub(start.wrapping_add(n)) as i32) < -1000);
            let mut heard = 0;
            for k in 0..20 {
                jb.push(packet(next.wrapping_add(k), 0.5));
                jb.read_stereo(&mut out);
                heard += out.iter().any(|s| (s - 0.5).abs() < 0.01) as u32;
            }
            assert_eq!(
                jb.stats().late,
                late,
                "{n} from {start}: the new one taken as late"
            );
            assert!(
                heard >= 15,
                "{n} from {start}: heard in {heard} reads of 20"
            );
        }
    }
}
