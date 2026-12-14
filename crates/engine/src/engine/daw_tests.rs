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

/// The loudest sample of each packet sent.
struct Loudest(Arc<Mutex<Vec<f32>>>);
impl PacketSink for Loudest {
    fn send(&mut self, f: &Frame) {
        let n = f.frames as usize * f.channels as usize;
        let peak = f.data[..n].iter().fold(0f32, |m, s| m.max(s.abs()));
        self.0.lock().unwrap().push(peak);
    }
}

/// The mute button pressed while the device reopens (on the room's controls: there is no
/// engine yet) holds from the new engine's first packet: none of the sound gets out until
/// it is let go, and then all of it does.
#[test]
fn a_mute_set_before_the_engine_opens_holds_from_its_first_packet() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var(
        "GACHI_BRIDGE_NAME",
        format!("gachi-engine-test-mute-{}", std::process::id()),
    );
    let own = Arc::new(SelfParams::default());
    own.muted.store(true, Relaxed);
    let peaks = Arc::new(Mutex::new(Vec::new()));
    let _engine =
        Engine::start_shared(daw_config(), Box::new(Loudest(peaks.clone())), own.clone()).unwrap();
    let mut plugin = gachi_bridge::PluginEnd::open(&gachi_bridge::name(), 1).unwrap();
    plugin.set_format(48_000, 64);
    let mut blocks = |n: usize| {
        let (up, mut down) = ([0.5f32; 64 * 2], [0f32; 64 * 2]);
        for _ in 0..n {
            plugin.write_up(&up);
            thread::sleep(Duration::from_micros(1300));
            plugin.read_down(&mut down);
        }
        std::mem::take(&mut *peaks.lock().unwrap())
    };
    let muted = blocks(100);
    assert!(muted.len() >= 100, "{} packets while muted", muted.len());
    let first = muted.iter().position(|&p| p > 0.0);
    assert_eq!(first, None, "sound went out muted, from packet {first:?}");
    own.muted.store(false, Relaxed);
    let after = blocks(100);
    let loud = after.iter().filter(|&&p| (p - 0.5).abs() < 0.01).count();
    assert!(
        loud * 2 > after.len(),
        "let go: {loud} of {} packets",
        after.len()
    );
}

/// The DAW's buffer goes from 64 frames to 512 and back, at 48 kHz: what the delays are
/// worked out from (the jitter buffers' floor, the latency shown, the metronome's lead)
/// follows it to 512 and, once the stretch with the big blocks is behind (5-10 s of
/// frames), back to 64. (Blocks handed over as the plugin does, each waiting for its mix:
/// no faster than the engine takes them, and in seconds.)
#[test]
fn the_daws_buffer_going_back_down_is_followed() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var(
        "GACHI_BRIDGE_NAME",
        format!("gachi-engine-test-buffer-{}", std::process::id()),
    );
    let engine =
        Engine::start(daw_config(), Box::new(Count(Arc::new(AtomicUsize::new(0))))).unwrap();
    let mut plugin = gachi_bridge::PluginEnd::open(&gachi_bridge::name(), 1).unwrap();
    let mut run = |frames: usize, total: u32| {
        plugin.set_format(48_000, frames as u32);
        let (up, mut down) = (vec![0.1f32; frames * 2], vec![0f32; frames * 2]);
        let mut done = 0;
        while done < total {
            plugin.write_up(&up);
            let t = Instant::now();
            while plugin.down_available() < frames && t.elapsed() < Duration::from_millis(20) {
                std::hint::spin_loop();
            }
            plugin.read_down(&mut down);
            done += frames as u32;
        }
    };
    run(64, 48_000);
    assert_eq!(engine.real_buffers(), (64, 64));
    run(512, 48_000);
    assert_eq!(engine.real_buffers(), (512, 512), "the big blocks count");
    run(64, RECENT_FRAMES);
    assert_eq!(
        engine.real_buffers(),
        (512, 512),
        "a moment after: still counted"
    );
    run(64, RECENT_FRAMES);
    assert_eq!(
        engine.real_buffers(),
        (64, 64),
        "and then back to the small ones"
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
    let mut wav = hound::WavReader::open(&wavs[0]).unwrap();
    let frames = wav.duration() as usize;
    let channels = wav.spec().channels as usize;
    let samples: Vec<i16> = wav.samples::<i16>().map(Result::unwrap).collect();
    let sound = samples
        .chunks(channels)
        .filter(|f| f.iter().any(|&s| s != 0))
        .count();
    let _ = std::fs::remove_dir_all(&dir);
    // (10 or 11 blocks of 64: the recording may start a block late. The engine goes a while
    // after the last one, longer than a stop of the DAW takes: the file ends with that
    // silence, as when the recording is stopped there)
    assert!(
        (640..=704).contains(&sound) && sound % 64 == 0,
        "{sound} frames of sound"
    );
    assert!(frames >= sound, "{frames} frames");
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

/// What a recording takes, told apart by a sound of each one's own (ours 0.1, peer 2's
/// 0.2, peer 3's 0.4): the mix is everyone as heard here (at our faders: one muted here is
/// not in it) and our own sound as we send it, whether or not we hear it ourselves and
/// whether or not our own track is taken; muted, ours is in neither. A peer's own track
/// is theirs as it came, and only the tracks picked are files. (What the page says before
/// and as a recording starts: see `rec.mix_holds`.)
#[test]
fn the_mix_is_what_is_heard_here_and_our_sound_as_sent() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var(
        "GACHI_BRIDGE_NAME",
        format!("gachi-engine-test-mixed-{}", std::process::id()),
    );
    let mut engine =
        Engine::start(daw_config(), Box::new(Count(Arc::new(AtomicUsize::new(0))))).unwrap();
    let mut plugin = gachi_bridge::PluginEnd::open(&gachi_bridge::name(), 1).unwrap();
    plugin.set_format(48_000, 64);
    let (mut tx2, p2) = engine.add_peer(2);
    let (mut tx3, p3) = engine.add_peer(3);
    for p in [&p2, &p3] {
        p.params.jitter_target.store(300, Relaxed);
    }
    let names = Arc::new(Mutex::new(HashMap::from([
        (SELF_TRACK, "me".to_string()),
        (2, "two".to_string()),
        (3, "three".to_string()),
    ])));
    let (mut s2, mut s3) = (0u32, 0u32);
    let mut down = [0f32; 64 * 2];
    let mut blocks = |plugin: &mut gachi_bridge::PluginEnd, n: usize| {
        for _ in 0..n {
            peer_packets(&mut tx2, &mut s2, 2, 0.2);
            peer_packets(&mut tx3, &mut s3, 2, 0.4);
            plugin.write_up(&[0.1f32; 64 * 2]);
            thread::sleep(Duration::from_micros(1300));
            plugin.read_down(&mut down);
        }
    };
    let base = std::env::temp_dir().join(format!("gachi-engine-test-mixed-{}", std::process::id()));
    // each file's sound once it has settled (its second half), by whose it is
    let mut record = |engine: &mut Engine, plugin: &mut gachi_bridge::PluginEnd, case: &str| {
        blocks(plugin, 40);
        let opts = RecOptions {
            prefix: String::new(),
            format: crate::RecFormat::Wav { bits: 32 },
            mix: true,
        };
        engine
            .start_recording(base.join(case), opts, names.clone())
            .unwrap();
        blocks(plugin, 160);
        let r = engine.stop_recording().unwrap().unwrap();
        let mut got: Vec<(String, f32)> = r
            .files
            .iter()
            .map(|f| {
                let name = f.file_name().unwrap().to_string_lossy().to_string();
                let who = ["three", "two", "me"]
                    .into_iter()
                    .find(|w| name.contains(w))
                    .unwrap_or("mix");
                let left: Vec<f32> = hound::WavReader::open(f)
                    .unwrap()
                    .samples::<f32>()
                    .map(|s| s.unwrap())
                    .step_by(if who == "two" || who == "three" { 1 } else { 2 })
                    .collect();
                let mut late = left[left.len() / 2..].to_vec();
                late.sort_by(f32::total_cmp);
                (who.to_string(), late[late.len() / 2])
            })
            .collect();
        got.sort_by(|a, b| a.0.cmp(&b.0));
        got
    };
    let near = |got: &[(String, f32)], want: &[(&str, f32)], case: &str| {
        let ok = got.len() == want.len()
            && got
                .iter()
                .zip(want)
                .all(|((w, v), (ww, vv))| w == ww && (v - vv).abs() < 0.01);
        assert!(ok, "{case}: {got:?}, not {want:?}");
    };
    let own = engine.self_params.clone();
    let all = record(&mut engine, &mut plugin, "all");
    near(
        &all,
        &[("me", 0.1), ("mix", 0.7), ("three", 0.4), ("two", 0.2)],
        "all",
    );
    // our track not taken, and we do not hear ourselves: we are in the mix all the same
    own.rec.store(false, Relaxed);
    own.monitor.store(false, Relaxed);
    own.own_on.store(false, Relaxed);
    let ours_off = record(&mut engine, &mut plugin, "ours-off");
    near(
        &ours_off,
        &[("mix", 0.7), ("three", 0.4), ("two", 0.2)],
        "our track and monitor off",
    );
    // one muted here (their track is as it came), one not picked (in the mix still)
    own.rec.store(true, Relaxed);
    p3.params.mute.store(true, Relaxed);
    p2.params.rec.store(false, Relaxed);
    let muted_here = record(&mut engine, &mut plugin, "muted-here");
    near(
        &muted_here,
        &[("me", 0.1), ("mix", 0.3), ("three", 0.4)],
        "peer 3 muted here, peer 2 not picked",
    );
    // we are muted: our sound is in neither; our master fader is in the mix only
    p3.params.mute.store(false, Relaxed);
    p2.params.rec.store(true, Relaxed);
    own.muted.store(true, Relaxed);
    own.master.store(0.5);
    let we_muted = record(&mut engine, &mut plugin, "we-muted");
    near(
        &we_muted,
        &[("me", 0.0), ("mix", 0.3), ("three", 0.4), ("two", 0.2)],
        "we are muted, the master at half",
    );
    drop(plugin);
    let _ = std::fs::remove_dir_all(&base);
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

/// `n` blocks of the plugin, every sample `value`, about as a DAW at 64 frames hands them.
fn daw_blocks(plugin: &mut gachi_bridge::PluginEnd, n: usize, value: f32) {
    let mut down = [0f32; 64 * 2];
    for _ in 0..n {
        plugin.write_up(&[value; 64 * 2]);
        thread::sleep(Duration::from_micros(1300));
        plugin.read_down(&mut down);
    }
}

/// The DAW goes on 6 ms after a recording was ended in its stop (within the bridge's wait
/// for a block): the recording keeps its silence up to its end all the same, in our track
/// and the mix, and none of the sound after it. It lost the silence (704 frames of
/// 15,914), five times in five.
#[test]
fn a_recording_ended_in_a_stop_keeps_its_end_when_the_daw_goes_on_at_once() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var(
        "GACHI_BRIDGE_NAME",
        format!("gachi-engine-test-recgo-{}", std::process::id()),
    );
    let mut engine =
        Engine::start(daw_config(), Box::new(Count(Arc::new(AtomicUsize::new(0))))).unwrap();
    let mut plugin = gachi_bridge::PluginEnd::open(&gachi_bridge::name(), 1).unwrap();
    plugin.set_format(48_000, 64);
    let dir = std::env::temp_dir().join(format!("gachi-engine-test-recgo-{}", std::process::id()));
    daw_blocks(&mut plugin, 10, 0.1);
    let opts = RecOptions {
        prefix: "test".into(),
        format: crate::RecFormat::Wav { bits: 16 },
        mix: true,
    };
    engine
        .start_recording(dir.clone(), opts, Arc::new(Mutex::new(HashMap::new())))
        .expect("the plugin is there");
    daw_blocks(&mut plugin, 11, 0.1);
    // (the last block came about 1.3 ms before this)
    let t = Instant::now();
    thread::sleep(Duration::from_millis(315));
    let go_on = thread::spawn(move || {
        thread::sleep(Duration::from_millis(6));
        daw_blocks(&mut plugin, 50, 0.5);
        plugin
    });
    let ran = t.elapsed().as_secs_f64() + 0.0013;
    let r = engine.stop_recording().expect("recording").expect("saved");
    drop(go_on.join().unwrap());
    let want = 704.0 + ran * 48_000.0;
    assert_eq!(r.files.len(), 2, "our track and the mix");
    for f in &r.files {
        let mut w = hound::WavReader::open(f).unwrap();
        let frames = w.duration() as f64;
        assert!(
            (frames - want).abs() < 0.01 * 48_000.0,
            "{frames} frames, {want:.0} expected"
        );
        // (0.5 is the sound after the end)
        assert!(w
            .samples::<i16>()
            .all(|s| s.unwrap().unsigned_abs() < 9_000));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A recording started or ended while the DAW processes nothing takes the part of the stop
/// it ran for: none of the stop before it began (it had 0.4 s of it), all of it up to its
/// end (it lost the last 0.4 s). Its track and the mix alike.
#[test]
fn a_recording_in_a_stop_of_the_daw_takes_only_its_part() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var(
        "GACHI_BRIDGE_NAME",
        format!("gachi-engine-test-recpart-{}", std::process::id()),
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
    let dir =
        std::env::temp_dir().join(format!("gachi-engine-test-recpart-{}", std::process::id()));
    let record = |engine: &mut Engine, name: &str| {
        let opts = RecOptions {
            prefix: name.into(),
            format: crate::RecFormat::Wav { bits: 16 },
            mix: true,
        };
        engine
            .start_recording(dir.join(name), opts, Arc::new(Mutex::new(HashMap::new())))
            .expect("the plugin is there");
    };
    let lengths = |r: &RecordingResult| -> Vec<f64> {
        r.files
            .iter()
            .map(|f| hound::WavReader::open(f).unwrap().duration() as f64)
            .collect()
    };
    let near = |got: &[f64], want: f64, what: &str| {
        assert_eq!(got.len(), 2, "{what}: the track and the mix");
        for &frames in got {
            assert!(
                (frames - want).abs() < 0.02 * 48_000.0,
                "{what}: {frames} frames, {want:.0} expected"
            );
        }
    };

    // stopped 400 ms, then recording; the DAW goes on 200 ms after, 11 blocks
    blocks(&mut plugin, 10);
    thread::sleep(Duration::from_millis(400));
    record(&mut engine, "started");
    let t = Instant::now();
    thread::sleep(Duration::from_millis(200));
    let ran = t.elapsed().as_secs_f64();
    blocks(&mut plugin, 11);
    thread::sleep(Duration::from_millis(50));
    let r = engine.stop_recording().expect("recording").expect("saved");
    near(&lengths(&r), ran * 48_000.0 + 640.0, "started in the stop");

    // recording, 11 blocks, the DAW stops; ended 400 ms on
    blocks(&mut plugin, 10);
    record(&mut engine, "ended");
    blocks(&mut plugin, 11);
    let t = Instant::now();
    thread::sleep(Duration::from_millis(400));
    let ran = t.elapsed().as_secs_f64();
    let r = engine.stop_recording().expect("recording").expect("saved");
    near(&lengths(&r), 704.0 + ran * 48_000.0, "ended in the stop");

    // two recordings in one stop: the second has none of the first one's time
    blocks(&mut plugin, 10);
    thread::sleep(Duration::from_millis(100));
    record(&mut engine, "first");
    thread::sleep(Duration::from_millis(150));
    let _ = engine.stop_recording();
    thread::sleep(Duration::from_millis(50));
    record(&mut engine, "second");
    let t = Instant::now();
    thread::sleep(Duration::from_millis(200));
    let ran = t.elapsed().as_secs_f64();
    blocks(&mut plugin, 11);
    thread::sleep(Duration::from_millis(50));
    let r = engine.stop_recording().expect("recording").expect("saved");
    near(
        &lengths(&r),
        ran * 48_000.0 + 640.0,
        "the second in one stop",
    );
    drop(plugin);
    let _ = std::fs::remove_dir_all(&dir);
}
