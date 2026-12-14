use super::*;
use std::sync::atomic::AtomicUsize;

/// The bridge name travels in an environment variable (process-wide): one test at a time.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Count(Arc<AtomicUsize>);
impl PacketSink for Count {
    fn send(&mut self, _: &Frame) {
        self.0.fetch_add(1, Relaxed);
    }
}

/// The whole DAW-mode path in one process: a "plugin" hands blocks over the bridge, the
/// engine sends them as packets and hands back the mix of a peer.
#[test]
fn daw_mode_sends_the_plugins_sound_and_returns_the_mix() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var(
        "GACHI_BRIDGE_NAME",
        format!("gachi-engine-test-{}", std::process::id()),
    );
    let sent = Arc::new(AtomicUsize::new(0));
    let cfg = EngineConfig {
        host: HostChoice::Daw,
        input_device: None,
        output_device: None,
        sample_rate: 48_000,
        buffer_size: 64,
        packet_frames: 32,
        input: InputChannels::Mono(0),
        output: (0, 1),
    };
    let mut engine = Engine::start(cfg, Box::new(Count(sent.clone())))
        .expect("DAW mode starts without a plugin");
    assert!(engine.is_daw());
    assert_eq!(engine.plugin_connected(), Some(false));
    assert!(
        !engine.is_broken(&mut (0, 0)),
        "no plugin yet is not a broken device"
    );

    let mut plugin = gachi_bridge::PluginEnd::open(&gachi_bridge::name(), 1).unwrap();
    plugin.set_format(48_000, 64);
    let (mut peer_tx, peer) = engine.add_peer(2);
    peer.params.jitter_target.store(300, Relaxed); // 3 packets
    engine.self_params.monitor_gain.store(0.5);

    let up = [0.5f32; 64 * 2];
    let mut down = [0f32; 64 * 2];
    let (mut answered, mut heard) = (0, 0f32);
    for b in 0..400u32 {
        // the peer sends 64 frames per block too (two 32-frame packets)
        for k in 0..2 {
            let mut f = Frame {
                seq: b * 2 + k,
                channels: 1,
                frames: 32,
                ..Frame::EMPTY
            };
            f.data[..32].fill(0.25);
            let _ = peer_tx.push(f);
        }
        plugin.write_up(&up);
        let t = Instant::now();
        while plugin.down_available() < 64 && t.elapsed() < Duration::from_millis(20) {
            std::hint::spin_loop();
        }
        if plugin.read_down(&mut down) == 64 {
            answered += 1;
            heard = heard.max(down[0].abs());
        }
        thread::sleep(Duration::from_micros(1300));
    }
    assert!(
        answered >= 395,
        "mix came back for {answered} of 400 blocks"
    );
    assert!(
        sent.load(Relaxed) >= 790,
        "{} packets sent",
        sent.load(Relaxed)
    );
    assert!(
        (heard - 0.25).abs() < 0.01,
        "the peer is in the mix ({heard})"
    );
    assert_eq!(engine.plugin_connected(), Some(true));
    assert_eq!(
        plugin.own_gain(),
        0.5,
        "the app's own-sound level reached the plugin"
    );
    // the peer's meter shows them as heard here: after their volume and their mute
    let mut seq = 800u32;
    let mut shown = |set: &dyn Fn()| {
        set();
        let mut peak = [0f32; 2];
        for b in 0..80 {
            for _ in 0..2 {
                let mut f = Frame {
                    seq,
                    channels: 1,
                    frames: 32,
                    ..Frame::EMPTY
                };
                f.data[..32].fill(0.25);
                let _ = peer_tx.push(f);
                seq += 1;
            }
            plugin.write_up(&up);
            thread::sleep(Duration::from_micros(1300));
            plugin.read_down(&mut down);
            // (the first blocks: the volume still on its way there)
            peak = if b < 40 {
                peer.meter.take()
            } else {
                peer.meter.take().map(|v| v.max(peak[0]))
            };
        }
        peak[0]
    };
    let as_it_came = shown(&|| ());
    assert!(
        (as_it_came - 0.25).abs() < 0.01,
        "at 0 dB the meter shows what came ({as_it_came})"
    );
    let halved = shown(&|| peer.params.gain.store(0.5));
    assert!(
        (halved - 0.125).abs() < 0.01,
        "turned down 6 dB, the meter is 6 dB lower ({halved})"
    );
    let muted = shown(&|| peer.params.mute.store(true, Relaxed));
    assert_eq!(muted, 0.0, "muted, the meter shows nothing");
    peer.params.mute.store(false, Relaxed);
    peer.params.gain.store(1.0);
    // the app's monitor button, off: the plugin plays none of your own sound
    engine.self_params.own_on.store(false, Relaxed);
    for _ in 0..20 {
        plugin.write_up(&up);
        thread::sleep(Duration::from_micros(1300));
        plugin.read_down(&mut down);
    }
    assert_eq!(plugin.own_gain(), 0.0, "own sound switched off in the app");
    engine.self_params.own_on.store(true, Relaxed);
    assert_eq!(engine.real_buffers(), (64, 64), "the DAW's block size");
    assert_eq!(engine.driver_check(), DriverCheck::Same);
    plugin.set_format(44_100, 64);
    assert_eq!(
        engine.driver_check(),
        DriverCheck::Changed,
        "follows the DAW's sample rate"
    );
}

/// Noise the way a player is noise to the check: different seeds never match.
fn noise(seed: &mut u64) -> f32 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    ((*seed >> 11) as f32 / (1u64 << 53) as f32 - 0.5) * 0.4
}

/// Runs DAW mode for `secs` with a peer playing noise and the plugin sending its own
/// noise, plus (if `loop_back`) the mix it got back, as a DAW routing gachi's output
/// into its input would. Returns whether the engine flagged feedback.
fn run_loop(name: &str, loop_back: bool, secs: f64) -> bool {
    std::env::set_var("GACHI_BRIDGE_NAME", name);
    let cfg = EngineConfig {
        host: HostChoice::Daw,
        input_device: None,
        output_device: None,
        sample_rate: 48_000,
        buffer_size: 64,
        packet_frames: 32,
        input: InputChannels::Stereo(0, 1),
        output: (0, 1),
    };
    let mut engine = Engine::start(cfg, Box::new(Count(Arc::new(AtomicUsize::new(0))))).unwrap();
    let mut plugin = gachi_bridge::PluginEnd::open(&gachi_bridge::name(), 1).unwrap();
    plugin.set_format(48_000, 64);
    let (mut peer_tx, peer) = engine.add_peer(2);
    peer.params.jitter_target.store(300, Relaxed);
    let (mut peer_seed, mut own_seed) = (0x1234_5678_9abc_def1u64, 0x0fed_cba9_8765_4321u64);
    let mut up = [0f32; 64 * 2];
    let mut down = [0f32; 64 * 2];
    let blocks = (secs * 48_000.0 / 64.0) as u32;
    for b in 0..blocks {
        for k in 0..2 {
            let mut f = Frame {
                seq: b * 2 + k,
                channels: 1,
                frames: 32,
                ..Frame::EMPTY
            };
            for s in &mut f.data[..32] {
                *s = noise(&mut peer_seed);
            }
            let _ = peer_tx.push(f);
        }
        for i in 0..64 {
            let own = noise(&mut own_seed) * 0.7;
            // the loop: what came back last block goes out again
            let back = if loop_back { down[i * 2] * 0.5 } else { 0.0 };
            up[i * 2] = own + back;
            up[i * 2 + 1] = own + back;
        }
        plugin.write_up(&up);
        let t = Instant::now();
        while plugin.down_available() < 64 && t.elapsed() < Duration::from_millis(20) {
            std::hint::spin_loop();
        }
        if plugin.read_down(&mut down) < 64 {
            down.fill(0.0);
        }
        thread::sleep(Duration::from_micros(1300));
    }
    engine.feedback()
}

#[test]
fn the_others_routed_back_into_the_plugin_are_noticed() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let base = format!("gachi-engine-fb-{}", std::process::id());
    assert!(
        !run_loop(&format!("{base}-clean"), false, 4.0),
        "no loop: no warning"
    );
    assert!(
        run_loop(&format!("{base}-loop"), true, 4.0),
        "the others' mix came back: warned"
    );
}

fn daw_config() -> EngineConfig {
    EngineConfig {
        host: HostChoice::Daw,
        input_device: None,
        output_device: None,
        sample_rate: 48_000,
        buffer_size: 64,
        packet_frames: 32,
        input: InputChannels::Stereo(0, 1),
        output: (0, 1),
    }
}

/// The app's thread woke late and read eight of the DAW's blocks at once, now and then: the
/// block size is still the DAW's (it sizes the jitter buffers' floor and the metronome's lead).
#[test]
fn a_backlog_is_not_taken_for_the_block_size() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var(
        "GACHI_BRIDGE_NAME",
        format!("gachi-engine-test-backlog-{}", std::process::id()),
    );
    let engine =
        Engine::start(daw_config(), Box::new(Count(Arc::new(AtomicUsize::new(0))))).unwrap();
    let mut plugin = gachi_bridge::PluginEnd::open(&gachi_bridge::name(), 1).unwrap();
    plugin.set_format(48_000, 64);
    let mut down = vec![0f32; 512 * 2];
    for round in 0..24 {
        let frames = if round % 4 == 3 { 512 } else { 64 };
        plugin.write_up(&vec![0.1f32; frames * 2]);
        thread::sleep(Duration::from_millis(4));
        plugin.read_down(&mut down);
    }
    assert_eq!(engine.real_buffers(), (64, 64));
}

/// The engine let go with a recording still going (the window closed, the app started
/// again): its last part, under a block of the file's, is in the file as when it is stopped.
/// (Lost, the file held a whole number of 256-frame blocks: 512 of 704 frames.)
#[test]
fn a_recording_keeps_its_end_when_the_engine_goes() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var(
        "GACHI_BRIDGE_NAME",
        format!("gachi-engine-test-recend-{}", std::process::id()),
    );
    let mut engine =
        Engine::start(daw_config(), Box::new(Count(Arc::new(AtomicUsize::new(0))))).unwrap();
    let dir = std::env::temp_dir().join(format!("gachi-engine-test-recend-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut plugin = gachi_bridge::PluginEnd::open(&gachi_bridge::name(), 1).unwrap();
    plugin.set_format(48_000, 64);
    let mut down = [0f32; 64 * 2];
    let mut blocks = |plugin: &mut gachi_bridge::PluginEnd, n: usize| {
        for _ in 0..n {
            plugin.write_up(&[0.1f32; 64 * 2]);
            thread::sleep(Duration::from_millis(2));
            plugin.read_down(&mut down);
        }
    };
    blocks(&mut plugin, 10);
    let opts = RecOptions {
        prefix: "test".into(),
        format: crate::RecFormat::Wav { bits: 16 },
        mix: false,
    };
    engine
        .start_recording(dir.clone(), opts, Arc::new(Mutex::new(HashMap::new())))
        .expect("the plugin is there");
    blocks(&mut plugin, 11);
    thread::sleep(Duration::from_millis(100));
    drop(engine);
    drop(plugin);
    let mut wavs = Vec::new();
    let mut dirs = vec![dir.clone()];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let path = e.path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|x| x == "wav") {
                wavs.push(path);
            }
        }
    }
    assert_eq!(wavs.len(), 1, "{wavs:?}");
    let frames = hound::WavReader::open(&wavs[0]).unwrap().duration();
    let _ = std::fs::remove_dir_all(&dir);
    // (10 or 11 blocks of 64: the recording may start a block late)
    assert!(
        (640..=704).contains(&frames) && frames % 64 == 0,
        "{frames} frames"
    );
}

/// No recording before the plugin is there (it would record nothing, its timer running);
/// one under way stops even after the plugin went away (the DAW closed).
#[test]
fn a_recording_waits_for_the_plugin_and_stops_without_it() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var(
        "GACHI_BRIDGE_NAME",
        format!("gachi-engine-test-rec-{}", std::process::id()),
    );
    let mut engine =
        Engine::start(daw_config(), Box::new(Count(Arc::new(AtomicUsize::new(0))))).unwrap();
    let dir = std::env::temp_dir().join(format!("gachi-engine-test-rec-{}", std::process::id()));
    let opts = || RecOptions {
        prefix: "test".into(),
        format: crate::RecFormat::Wav { bits: 16 },
        mix: false,
    };
    let names = Arc::new(Mutex::new(HashMap::new()));
    assert!(
        engine
            .start_recording(dir.clone(), opts(), names.clone())
            .is_err(),
        "no plugin yet: refused"
    );
    let mut plugin = gachi_bridge::PluginEnd::open(&gachi_bridge::name(), 1).unwrap();
    plugin.set_format(48_000, 64);
    let mut down = [0f32; 64 * 2];
    let mut blocks = |plugin: &mut gachi_bridge::PluginEnd, n: usize| {
        for _ in 0..n {
            plugin.write_up(&[0.1f32; 64 * 2]);
            thread::sleep(Duration::from_millis(2));
            plugin.read_down(&mut down);
        }
    };
    blocks(&mut plugin, 10);
    engine
        .start_recording(dir.clone(), opts(), names)
        .expect("the plugin is there");
    blocks(&mut plugin, 50);
    drop(plugin);
    thread::sleep(Duration::from_millis(100));
    let stopped = engine.stop_recording();
    assert!(
        stopped.as_ref().is_some_and(|r| r.is_ok()),
        "stopped without the plugin: {:?}",
        stopped.map(|r| r.err())
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A plugin at another rate than the engine waits at (44.1 kHz, the app at 48): nothing of
/// it is sent before the engine runs at its rate.
#[test]
fn a_plugin_at_another_rate_is_not_sent_before_the_engine_follows() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var(
        "GACHI_BRIDGE_NAME",
        format!("gachi-engine-test-rate-{}", std::process::id()),
    );
    let sent = Arc::new(AtomicUsize::new(0));
    let engine = Engine::start(daw_config(), Box::new(Count(sent.clone()))).unwrap();
    assert_eq!(engine.info.sample_rate, 48_000, "no plugin yet: 48 kHz");
    let mut plugin = gachi_bridge::PluginEnd::open(&gachi_bridge::name(), 1).unwrap();
    plugin.set_format(44_100, 64);
    let mut down = [0f32; 64 * 2];
    for _ in 0..50 {
        plugin.write_up(&[0.2f32; 64 * 2]);
        thread::sleep(Duration::from_millis(2));
        plugin.read_down(&mut down);
    }
    assert_eq!(sent.load(Relaxed), 0, "sent at the wrong rate");
    assert_eq!(engine.driver_check(), DriverCheck::Changed);
}

/// One peer's packets (mono, `value` throughout), `n` of 32 frames from `seq` on.
fn peer_packets(tx: &mut rtrb::Producer<Frame>, seq: &mut u32, n: u32, value: f32) {
    for _ in 0..n {
        let mut f = Frame {
            seq: *seq,
            channels: 1,
            frames: 32,
            ..Frame::EMPTY
        };
        f.data[..32].fill(value);
        let _ = tx.push(f);
        *seq += 1;
    }
}

/// The DAW stops processing for a while (the transport, a dialog, a plugin scan) while
/// the others play on: what came in meanwhile is old when it starts again, and is not
/// played then; the others are heard as they are now.
#[test]
fn old_sound_is_not_played_when_the_daw_goes_on() {
    for (stop_ms, packets) in [(600, 900), (150, 225)] {
        stall_and_go_on(stop_ms, packets);
    }
}

fn stall_and_go_on(stop_ms: u64, packets: u32) {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var(
        "GACHI_BRIDGE_NAME",
        format!("gachi-engine-test-stall-{}", std::process::id()),
    );
    let mut engine =
        Engine::start(daw_config(), Box::new(Count(Arc::new(AtomicUsize::new(0))))).unwrap();
    let mut plugin = gachi_bridge::PluginEnd::open(&gachi_bridge::name(), 1).unwrap();
    plugin.set_format(48_000, 64);
    let (mut peer_tx, peer) = engine.add_peer(2);
    peer.params.jitter_target.store(300, Relaxed);
    engine.self_params.monitor_gain.store(0.0);
    let mut seq = 0;
    let mut down = [0f32; 64 * 2];
    let mut block = |plugin: &mut gachi_bridge::PluginEnd,
                     tx: &mut rtrb::Producer<Frame>,
                     seq: &mut u32,
                     value: f32| {
        peer_packets(tx, seq, 2, value);
        plugin.write_up(&[0.0f32; 64 * 2]);
        let t = Instant::now();
        while plugin.down_available() < 64 && t.elapsed() < Duration::from_millis(20) {
            std::hint::spin_loop();
        }
        down.fill(0.0);
        plugin.read_down(&mut down);
        thread::sleep(Duration::from_micros(1300));
        down.iter().fold(0f32, |m, x| m.max(x.abs()))
    };
    let mut before = 0f32;
    for _ in 0..300 {
        before = before.max(block(&mut plugin, &mut peer_tx, &mut seq, 0.25));
    }
    assert!(before > 0.1, "the peer is heard: {before}");
    // the DAW stops for 600 ms; the peer goes on (2 packets every 1.33 ms)
    thread::sleep(Duration::from_millis(stop_ms));
    peer_packets(&mut peer_tx, &mut seq, packets, 0.6);
    let mut after = 0f32;
    for _ in 0..300 {
        after = after.max(block(&mut plugin, &mut peer_tx, &mut seq, 0.1));
    }
    assert!(
        after < before,
        "{stop_ms} ms stop: old sound played on: {after} (the peer at 0.25 was {before})"
    );
    drop(engine);
}

/// A recording goes on through a stop of the DAW: silence where nothing came, so that the
/// files keep time with the clock (and the time shown).
#[test]
fn a_recording_keeps_time_through_a_stop_of_the_daw() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var(
        "GACHI_BRIDGE_NAME",
        format!("gachi-engine-test-recstall-{}", std::process::id()),
    );
    let mut engine =
        Engine::start(daw_config(), Box::new(Count(Arc::new(AtomicUsize::new(0))))).unwrap();
    let mut plugin = gachi_bridge::PluginEnd::open(&gachi_bridge::name(), 1).unwrap();
    plugin.set_format(48_000, 64);
    let mut down = [0f32; 64 * 2];
    let mut blocks = |plugin: &mut gachi_bridge::PluginEnd, n: usize| {
        for _ in 0..n {
            plugin.write_up(&[0.1f32; 64 * 2]);
            thread::sleep(Duration::from_micros(1300));
            plugin.read_down(&mut down);
        }
    };
    blocks(&mut plugin, 10);
    let dir =
        std::env::temp_dir().join(format!("gachi-engine-test-recstall-{}", std::process::id()));
    let opts = RecOptions {
        prefix: "test".into(),
        format: crate::RecFormat::Wav { bits: 16 },
        mix: false,
    };
    engine
        .start_recording(dir.clone(), opts, Arc::new(Mutex::new(HashMap::new())))
        .expect("the plugin is there");
    blocks(&mut plugin, 100);
    let t = Instant::now();
    thread::sleep(Duration::from_millis(600));
    let gap = t.elapsed().as_secs_f64();
    blocks(&mut plugin, 100);
    thread::sleep(Duration::from_millis(50));
    let r = engine.stop_recording().expect("recording").expect("saved");
    drop(plugin);
    let frames = hound::WavReader::open(&r.files[0]).unwrap().duration() as f64;
    let _ = std::fs::remove_dir_all(&dir);
    // 200 blocks of 64 (give or take the one the recording started in) and the stop
    let want = 200.0 * 64.0 + gap * 48_000.0;
    assert!(
        (frames - want).abs() < 0.03 * 48_000.0,
        "{frames} frames, {want:.0} expected"
    );
}
