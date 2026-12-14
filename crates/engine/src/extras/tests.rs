use super::*;

/// 32 bit float WAV (what the files are read back as here).
fn float(prefix: &str) -> RecOptions {
    RecOptions {
        prefix: prefix.into(),
        format: RecFormat::Wav { bits: 32 },
        mix: false,
    }
}

#[test]
fn recording_writes_aligned_tracks() {
    let dir = std::env::temp_dir().join(format!("gachi-rec-test-{}", std::process::id()));
    let names = Arc::new(Mutex::new(HashMap::from([
        (SELF_TRACK, "나".to_string()),
        (7, "민지/기타".to_string()),
    ])));
    let (mut tap, rec) =
        Recorder::start(dir.clone(), float("합주 0903 - "), 48_000, names, 3).unwrap();
    let block = [0.5f32; 128]; // 64 frames
    for i in 0..100 {
        tap.write(0, SELF_TRACK, &block, 2);
        if i >= 50 {
            tap.write(1, 7, &block, 2); // joins halfway
        }
        tap.pos += 64;
    }
    tap.flush_all();
    drop(tap);
    let r = rec.finish().unwrap();
    assert_eq!(r.files.len(), 2);
    let name = |i: usize| {
        r.files[i]
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string()
    };
    assert_eq!(
        (name(0), name(1)),
        (
            "합주 0903 - 00 나.wav".to_string(),
            "합주 0903 - 01 민지_기타.wav".to_string()
        )
    );
    for f in &r.files {
        let reader = hound::WavReader::open(f).unwrap();
        assert_eq!(reader.duration(), 6400, "{f:?} padded to the same length");
    }
    let late: Vec<f32> = hound::WavReader::open(&r.files[1])
        .unwrap()
        .samples::<f32>()
        .map(|s| s.unwrap())
        .collect();
    assert_eq!(late[0], 0.0, "silence before the peer joined");
    assert_eq!(late[50 * 64 * 2], 0.5);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn metronome_clicks_on_the_beat() {
    let p = MetronomeParams::default();
    p.bpm.store(300.0); // 200 ms beats
    p.start_us.store(10_000); // beat 0 at 10 ms
    p.on.store(true, Relaxed);
    let mut m = Metronome::new(48_000, Instant::now());
    let mut onsets = Vec::new();
    let mut quiet = u32::MAX; // samples since the last non-silent one
    let mut frame = 0u64;
    for _ in 0..(48_000 * 2 / 256) {
        let mut mix = [0.0f32; 512];
        // callbacks arrive with up to ±0.5 ms of timing jitter; the sample clock smooths it out
        let now = frame as f64 * 1e6 / 48_000.0
            + if frame.is_multiple_of(3) {
                500.0
            } else {
                -400.0
            };
        m.add_at(&p, &mut mix, now);
        for f in mix.as_chunks::<2>().0 {
            if f[0] != 0.0 {
                if quiet > 100 {
                    onsets.push(frame);
                }
                quiet = 0;
            } else {
                quiet = quiet.saturating_add(1);
            }
            frame += 1;
        }
    }
    assert_eq!(onsets.len(), 10, "10 clicks in 2 s at 300 BPM: {onsets:?}");
    for (i, &f) in onsets.iter().enumerate() {
        let want = (10_000.0 + i as f64 * 200_000.0) * 0.048;
        assert!(
            (f as f64 - want).abs() < 48.0,
            "click {i} at frame {f}, want {want} (within 1 ms)"
        );
    }
}

#[test]
fn clicks_leave_as_early_as_the_output_is_late() {
    // the first click's frame in a block stream, for an output latency (µs)
    let first = |latency_us: u32| {
        let p = MetronomeParams::default();
        p.bpm.store(120.0);
        p.start_us.store(100_000); // beat 0 at 100 ms
        p.out_latency_us.store(latency_us, Relaxed);
        p.on.store(true, Relaxed);
        let mut m = Metronome::new(48_000, Instant::now());
        for b in 0..200u64 {
            let mut mix = [0.0f32; 128];
            m.add_at(&p, &mut mix, (b * 64) as f64 * 1e6 / 48_000.0);
            if let Some(k) = mix.as_chunks::<2>().0.iter().position(|f| f[0] != 0.0) {
                return b * 64 + k as u64;
            }
        }
        panic!("no click");
    };
    // (a click starts at phase 0: its first sound is the sample after the beat)
    let on_beat = first(0);
    assert!(
        (4800..=4801).contains(&on_beat),
        "on the beat itself with no output latency: {on_beat}"
    );
    // 64 frames of buffer and the driver's own: ~3 ms, played 144 frames sooner
    assert_eq!(on_beat - first(3000), 144);
}

#[test]
fn test_tone_plays_for_the_requested_length() {
    let mut t = ToneGen::new(48_000);
    let left = AtomicU32::new(1000);
    let mut total = 0;
    for _ in 0..10 {
        let mut mix = [0.0f32; 256];
        t.add(&left, &mut mix);
        total += mix
            .as_chunks::<2>()
            .0
            .iter()
            .filter(|f| f[0] != 0.0)
            .count();
    }
    assert_eq!(left.load(Relaxed), 0);
    assert!((990..=1000).contains(&total), "{total}");
}

/// A long recording goes on in new files (a WAV holds 4 GB at most), every track at the
/// same places, and a track that joins late starts in the part it joined in.
#[test]
fn a_long_recording_goes_on_in_parts_that_line_up() {
    let dir = std::env::temp_dir().join(format!("gachi-rec-parts-{}", std::process::id()));
    let names = Arc::new(Mutex::new(HashMap::from([
        (SELF_TRACK, "me".to_string()),
        (7, "late".to_string()),
    ])));
    // parts of 1000 frames; blocks of 64 do not end where the parts do
    let (mut tap, rec) =
        Recorder::start_parts(dir.clone(), float(""), 48_000, names, 3, 1000).unwrap();
    let block = [0.5f32; 128];
    for i in 0..40 {
        tap.write(0, SELF_TRACK, &block, 2);
        if i >= 20 {
            tap.write(1, 7, &block, 2); // joins at frame 1280: in the second part
        }
        tap.pos += 64;
    }
    tap.flush_all();
    drop(tap);
    let r = rec.finish().unwrap();
    let len = |name: &str| {
        hound::WavReader::open(dir.join(name))
            .map(|w| w.duration())
            .unwrap_or(u32::MAX)
    };
    // 2560 frames: two whole parts and 560 of the third
    assert_eq!(
        (len("00 me.wav"), len("00 me - 2.wav"), len("00 me - 3.wav")),
        (1000, 1000, 560)
    );
    assert_eq!(
        (len("01 late - 2.wav"), len("01 late - 3.wav")),
        (1000, 560)
    );
    assert!(
        !dir.join("01 late.wav").exists(),
        "no file of silence for the part before it joined"
    );
    assert_eq!(r.files.len(), 5);
    let late: Vec<f32> = hound::WavReader::open(dir.join("01 late - 2.wav"))
        .unwrap()
        .samples::<f32>()
        .map(|s| s.unwrap())
        .collect();
    assert_eq!(
        (late[279 * 2], late[280 * 2]),
        (0.0, 0.5),
        "its sound starts at frame 1280 of the timeline"
    );
    let me: Vec<f32> = hound::WavReader::open(dir.join("00 me - 2.wav"))
        .unwrap()
        .samples::<f32>()
        .map(|s| s.unwrap())
        .collect();
    assert!(
        me.iter().all(|&s| s == 0.5),
        "nothing missing where a block is split between two files"
    );
    std::fs::remove_dir_all(dir).ok();
}

/// A track sent as mono is a mono file; the mix has a name instead of a number; and a
/// mono track that turns stereo goes on in a stereo file that lines up with the rest.
#[test]
fn mono_tracks_are_mono_files_and_the_mix_has_its_name() {
    // file names are made on the recorder's thread: the whole process speaks Korean here
    // (no engine test asks for another language)
    gachi_lang::choose("ko-KR");
    let dir = std::env::temp_dir().join(format!("gachi-rec-mono-{}", std::process::id()));
    let names = Arc::new(Mutex::new(HashMap::from([
        (SELF_TRACK, "me".to_string()),
        (7, "gt".to_string()),
    ])));
    let opts = RecOptions {
        prefix: "r - ".into(),
        format: RecFormat::Wav { bits: 16 },
        mix: true,
    };
    let (mut tap, rec) = Recorder::start(dir.clone(), opts, 48_000, names, 4).unwrap();
    assert!(tap.mix);
    let block = [0.25f32; 128]; // 64 frames
    for i in 0..40 {
        tap.write(0, SELF_TRACK, &block, 1);
        tap.write(1, 7, &block, if i < 10 { 1 } else { 2 }); // turns stereo at frame 640
        tap.write(3, MIX_TRACK, &block, 2);
        tap.pos += 64;
    }
    tap.flush_all();
    drop(tap);
    let r = rec.finish().unwrap();
    assert!(rec_error_free(&r));
    let spec = |name: &str| {
        let w = hound::WavReader::open(dir.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
        (w.spec().channels, w.spec().bits_per_sample, w.duration())
    };
    assert_eq!(spec("r - 00 me.wav"), (1, 16, 2560), "mono, as it was sent");
    assert_eq!(
        spec("r - 믹스.wav"),
        (2, 16, 2560),
        "the mix: stereo, no number"
    );
    // the guitar: 640 frames of mono (the file ends where it turned stereo); then a
    // stereo file of the whole length whose sound starts at frame 640
    assert_eq!(spec("r - 01 gt.wav"), (1, 16, 640));
    assert_eq!(spec("r - 01 gt (스테레오).wav"), (2, 16, 2560));
    let wide: Vec<i16> = hound::WavReader::open(dir.join("r - 01 gt (스테레오).wav"))
        .unwrap()
        .samples::<i16>()
        .map(|s| s.unwrap())
        .collect();
    assert!(
        wide[..640 * 2].iter().all(|&s| s == 0),
        "silence before it turned stereo"
    );
    assert!(
        wide[640 * 2..].iter().all(|&s| (s - 8192).abs() <= 2),
        "its sound from there on"
    );
    assert_eq!(r.files.len(), 4);
    std::fs::remove_dir_all(dir).ok();
}

fn rec_error_free(r: &RecordingResult) -> bool {
    r.dropped_blocks == 0 && !r.files.is_empty()
}

/// Writing that fails is said at once, not when the recording is stopped.
#[test]
fn a_write_that_fails_is_said_at_once() {
    // a folder where the first file should be: it cannot be created
    let dir = std::env::temp_dir().join(format!("gachi-rec-fail-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("x - 00 me.wav")).unwrap();
    let names = Arc::new(Mutex::new(HashMap::from([(SELF_TRACK, "me".to_string())])));
    let (mut tap, rec) = Recorder::start(dir.clone(), float("x - "), 48_000, names, 2).unwrap();
    assert_eq!(rec.error(), None);
    let block = [0.25f32; 512];
    tap.write(0, SELF_TRACK, &block, 2);
    let t = Instant::now();
    while rec.error().is_none() && t.elapsed() < Duration::from_secs(5) {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        rec.error().is_some(),
        "the writer said nothing while the recording went on"
    );
    drop(tap);
    assert!(rec.finish().is_err());
    std::fs::remove_dir_all(dir).ok();
}

/// The bars counted in click higher than the bars that follow, beat for beat in step.
#[test]
fn the_count_in_clicks_higher_then_the_bars_begin() {
    let p = MetronomeParams::default();
    p.bpm.store(300.0); // 200 ms beats
    p.start_us.store(0);
    p.beats_per_bar.store(2, Relaxed);
    p.count_in.store(2, Relaxed); // one bar of two beats
    p.on.store(true, Relaxed);
    let mut m = Metronome::new(48_000, Instant::now());
    let mut out = Vec::new();
    for i in 0..(48_000 / 256) {
        let mut mix = [0.0f32; 512];
        m.add_at(&p, &mut mix, i as f64 * 256.0 * 1e6 / 48_000.0);
        out.extend(mix.as_chunks::<2>().0.iter().map(|f| f[0]));
    }
    // the pitch of the click at each beat: times the sound crosses zero going up, in
    // its first 10 ms
    let pitch = |beat: usize| {
        let at = beat * 9600;
        let c = out[at..at + 480]
            .windows(2)
            .filter(|w| w[0] <= 0.0 && w[1] > 0.0)
            .count();
        c as f32 * 100.0
    };
    let near = |hz: f32, want: f32| (hz - want).abs() <= 150.0;
    let got: Vec<f32> = (0..4).map(pitch).collect();
    assert!(
        near(got[0], 2640.0) && near(got[1], 1980.0),
        "the bar counted in: {got:?}"
    );
    assert!(
        near(got[2], 1760.0) && near(got[3], 1320.0),
        "bar 1 and on: {got:?}"
    );
}

/// A track that joins far into a long recording gets that much silence first (seconds of
/// writing): what the audio thread hands over meanwhile is not lost.
#[test]
fn a_late_track_loses_nobody_blocks_while_its_silence_is_written() {
    let dir = std::env::temp_dir().join(format!("gachi-rec-late-{}", std::process::id()));
    let names = Arc::new(Mutex::new(HashMap::from([
        (SELF_TRACK, "me".to_string()),
        (7, "late".to_string()),
    ])));
    let opts = RecOptions {
        prefix: String::new(),
        format: crate::RecFormat::Flac { bits: 16 },
        mix: false,
    };
    let (mut tap, rec) = Recorder::start(dir.clone(), opts, 48_000, names, 3).unwrap();
    // 10 minutes in: the first block of a track that joins now (10 min of silence before
    // it), then more blocks than the ring holds, 40,000 a second (twelve times a full
    // room) while that silence is written
    let block = [0.25f32; 512];
    tap.pos = 48_000 * 600;
    tap.write(1, 7, &block, 2);
    let t = Instant::now();
    for i in 0..RING_BLOCKS + 1000 {
        while t.elapsed().as_secs_f64() * 40_000.0 < i as f64 {
            std::hint::spin_loop();
        }
        tap.write(0, SELF_TRACK, &block, 2);
        tap.pos += 256;
    }
    tap.flush_all();
    drop(tap);
    let r = rec.finish().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        r.dropped_blocks, 0,
        "blocks lost while the silence was written"
    );
}
