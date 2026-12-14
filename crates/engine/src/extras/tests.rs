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
    let (mut tap, rec) = Recorder::start_with(
        dir.clone(),
        float(""),
        48_000,
        names,
        3,
        Limits {
            part_frames: 1000,
            held_max: HELD_MAX,
        },
    )
    .unwrap();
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

/// A block of `track` at `pos`, all `v`.
fn rec_block(track: PeerId, pos: u64, v: f32, channels: u8) -> RecBlock {
    RecBlock {
        track,
        pos,
        frames: BLOCK as u16,
        channels,
        data: [v; BLOCK * 2],
    }
}

/// Puts `b` on the ring, waiting while it is full (no block lost: a recording's past).
fn push_waiting(tap: &mut RecTap, mut b: RecBlock) {
    loop {
        match tap.tx.push(b) {
            Ok(()) => return,
            Err(rtrb::PushError::Full(back)) => {
                b = back;
                thread::sleep(Duration::from_micros(200));
            }
        }
    }
}

/// Tracks that join ten minutes in wait alone for their silence: the others' blocks go
/// on to the disk meanwhile (they waited too, and a room's worth of them piled up), and
/// every file starts where it should.
#[test]
fn late_tracks_wait_alone_for_their_silence() {
    let dir = std::env::temp_dir().join(format!("gachi-rec-wait-alone-{}", std::process::id()));
    let joining = [101, 102, 103];
    let names = Arc::new(Mutex::new(HashMap::new()));
    let opts = RecOptions {
        prefix: String::new(),
        format: RecFormat::Wav { bits: 16 },
        mix: false,
    };
    let rate = 8000;
    let (mut tap, rec) = Recorder::start(dir.clone(), opts, rate, names, 4).unwrap();
    // ten minutes of our own sound
    let late = rate as u64 * 600;
    while tap.pos < late {
        let b = rec_block(SELF_TRACK, tap.pos, 0.25, 1);
        push_waiting(&mut tap, b);
        tap.pos += BLOCK as u64;
    }
    // (written by now: what follows fits in the ring, however slow the disk)
    while tap.tx.slots() < RING_BLOCKS {
        thread::sleep(Duration::from_millis(1));
    }
    // three join at once (ten minutes of silence each), then ours goes on alone
    for i in 0..311 {
        let ours = [0.25f32; BLOCK * 2];
        tap.write(0, SELF_TRACK, &ours, 1);
        if i < 11 {
            for (slot, &track) in joining.iter().enumerate() {
                tap.write(slot + 1, track, &[0.5; BLOCK * 2], 1);
            }
        }
        tap.pos += BLOCK as u64;
    }
    tap.flush_all();
    drop(tap);
    let r = rec.finish().unwrap();
    let read = |f: &PathBuf, at: u32| {
        let mut w = hound::WavReader::open(f).unwrap();
        w.seek(at).unwrap();
        w.samples::<i32>().next().unwrap().unwrap()
    };
    let lengths: Vec<u32> = r
        .files
        .iter()
        .map(|f| hound::WavReader::open(f).unwrap().duration())
        .collect();
    let sounds: Vec<[i32; 2]> = r
        .files
        .iter()
        .map(|f| [read(f, late as u32 - 1), read(f, late as u32)])
        .collect();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        r.held_most <= joining.len() * 11,
        "{} blocks waited: ours did too",
        r.held_most
    );
    assert_eq!(r.dropped_blocks, 0);
    assert_eq!(r.files.len(), 4);
    let end = (late + 311 * BLOCK as u64) as u32;
    assert!(lengths.iter().all(|&n| n == end), "{lengths:?}");
    // (16 bit, with its dither: up to a step either way, then rounded)
    let near = |s: i32, v: f32| (s as f32 - v * 32767.0).abs() < 1.5;
    assert!(
        near(sounds[0][0], 0.25) && near(sounds[0][1], 0.25),
        "ours: {:?}",
        sounds[0]
    );
    for s in &sounds[1..] {
        assert!(s[0] == 0 && near(s[1], 0.5), "a late one: {s:?}");
    }
}

/// Past the most blocks that may wait, those that come are lost, and counted as the ones
/// the disk did not take (said with the recording); the rest is written in its place.
#[test]
fn blocks_past_the_most_that_wait_are_lost_and_counted() {
    let dir = std::env::temp_dir().join(format!("gachi-rec-held-max-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = Files {
        dir: &dir,
        prefix: "",
        format: RecFormat::Wav { bits: 16 },
        sample_rate: 8000,
        part_frames: 1 << 40,
    };
    let (names, dropped, said) = (
        Mutex::new(HashMap::new()),
        AtomicU64::new(0),
        Mutex::new(None),
    );
    let mut w = Writer::new(&f, 10, &names, &dropped, &said);
    // a minute in: one track's first 51 blocks, while its silence is not written yet
    let late = 8000 * 60;
    for i in 0..51 {
        w.take(rec_block(7, late + i * BLOCK as u64, 0.5, 1));
    }
    assert_eq!((w.held, dropped.load(Relaxed)), (10, 41));
    while w.fill_step() {}
    assert_eq!((w.held, w.end), (0, late + 10 * BLOCK as u64));
    let (files, err) = finish_tracks(&f, w.tracks, w.order, w.end, w.err);
    assert!(err.is_none());
    let n = hound::WavReader::open(&files[0]).unwrap().duration();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(n as u64, late + 10 * BLOCK as u64);
}

/// What [`late_join`] saw.
struct LateJoin {
    /// writing out the hour before (not measured)
    before: Duration,
    held_most: usize,
    dropped: u64,
    /// from the stop to the files written
    finish: Duration,
    lengths: Vec<u64>,
    /// the process's own memory (see [`process_memory`]): when they join, the most while
    /// their blocks wait, and once the files are written
    memory: [Option<usize>; 3],
}

/// This process's memory of its own (private bytes), for the measurements.
#[cfg(windows)]
fn process_memory() -> Option<usize> {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    // SAFETY: the counters are this function's own, of the size said
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    (ok != 0).then_some(c.PagefileUsage)
}

#[cfg(not(windows))]
fn process_memory() -> Option<usize> {
    None
}

/// A recording `late_s` seconds long so far, of `existing` tracks, that `joining` more join
/// at once; then `after_s` seconds as the audio thread hands them over, in real time.
fn late_join(
    format: RecFormat,
    existing: usize,
    joining: usize,
    late_s: u64,
    after_s: u64,
) -> LateJoin {
    let dir = std::env::var_os("GACHI_REC_BENCH_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(format!("gachi-rec-late-join-{}", std::process::id()));
    let tracks: Vec<PeerId> = (0..existing as PeerId)
        .chain((0..joining as PeerId).map(|i| 100 + i))
        .collect();
    let names = Arc::new(Mutex::new(
        tracks.iter().map(|&t| (t, format!("t{t}"))).collect(),
    ));
    let opts = RecOptions {
        prefix: String::new(),
        format,
        mix: false,
    };
    let (mut tap, rec) = Recorder::start(dir.clone(), opts, 48_000, names, tracks.len()).unwrap();
    // sound that does not pack small: a tone under a little noise
    let mut seed = 1u32;
    let mut block = [0f32; BLOCK * 2];
    let mut sound = |at: u64| {
        for (i, s) in block.chunks_mut(2).enumerate() {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let v = ((at + i as u64) as f32 * 0.05).sin() * 0.3 + (seed >> 9) as f32 * 1e-9;
            s.fill(v);
        }
        block
    };
    // the hour before, as fast as it is written
    let t = Instant::now();
    let late = 48_000 * late_s;
    while tap.pos < late {
        let data = sound(tap.pos);
        for &track in &tracks[..existing] {
            let b = RecBlock {
                track,
                pos: tap.pos,
                frames: BLOCK as u16,
                channels: 2,
                data,
            };
            push_waiting(&mut tap, b);
        }
        tap.pos += BLOCK as u64;
    }
    while tap.tx.slots() < RING_BLOCKS {
        thread::sleep(Duration::from_millis(1));
    }
    let before = t.elapsed();
    let joined = process_memory();
    let mut most = joined;
    // then everyone, in real time
    let t = Instant::now();
    let blocks = after_s * 48_000 / BLOCK as u64;
    for i in 0..blocks {
        let due = Duration::from_secs_f64(i as f64 * BLOCK as f64 / 48_000.0);
        if let Some(wait) = due.checked_sub(t.elapsed()) {
            thread::sleep(wait);
        }
        // (a quarter of a second apart)
        if i % 47 == 0 {
            most = most.max(process_memory());
        }
        let data = sound(tap.pos);
        for (slot, &track) in tracks.iter().enumerate() {
            tap.write(slot, track, &data, 2);
        }
        tap.pos += BLOCK as u64;
    }
    tap.flush_all();
    drop(tap);
    let t = Instant::now();
    let r = rec.finish().unwrap();
    let finish = t.elapsed();
    let memory = [joined, most, process_memory()];
    let lengths = r
        .files
        .iter()
        .map(|f| match format {
            RecFormat::Wav { .. } => hound::WavReader::open(f).unwrap().duration() as u64,
            RecFormat::Flac { .. } => {
                // STREAMINFO: 36 bits of length, after the rate, channels and bits
                let mut head = [0u8; 26];
                std::io::Read::read_exact(&mut std::fs::File::open(f).unwrap(), &mut head).unwrap();
                ((head[21] as u64 & 0x0f) << 32)
                    | u32::from_be_bytes([head[22], head[23], head[24], head[25]]) as u64
            }
        })
        .collect();
    // a joining track: silence up to where it joined, its sound from there
    if let RecFormat::Wav { .. } = format {
        let late_file = r
            .files
            .iter()
            .find(|f| f.to_string_lossy().contains("t100"))
            .unwrap();
        let mut w = hound::WavReader::open(late_file).unwrap();
        w.seek(late as u32 - 1).unwrap();
        let s: Vec<i32> = w.samples::<i32>().take(4).map(|s| s.unwrap()).collect();
        assert_eq!(&s[..2], &[0, 0], "silence before it joined");
        assert_ne!(s[2], 0, "its sound from where it joined");
    }
    let _ = std::fs::remove_dir_all(&dir);
    LateJoin {
        before,
        held_most: r.held_most,
        dropped: r.dropped_blocks,
        finish,
        lengths,
        memory,
    }
}

/// Past the most blocks that may wait (see [`HELD_MAX`]), the blocks that come are lost:
/// as many as are counted (the number the user is told with the recording), silence in
/// their place, and every file still as long as the others.
#[test]
fn blocks_past_the_waiting_cap_are_lost_and_counted() {
    let dir = std::env::temp_dir().join(format!("gachi-rec-held-cap-{}", std::process::id()));
    let names = Arc::new(Mutex::new(HashMap::from([
        (SELF_TRACK, "me".to_string()),
        (7, "late".to_string()),
    ])));
    // a track that joins 5 s in sends 300 blocks; 100 may wait for its silence
    const LATE: u64 = 1000 * BLOCK as u64;
    const SENT: usize = 300;
    const HELD: usize = 100;
    let block = |track, pos| RecBlock {
        track,
        pos,
        frames: BLOCK as u16,
        channels: 2,
        data: [0.5; BLOCK * 2],
    };
    // all of it in the ring before the writer looks: the late track's blocks all come
    // while its silence is still to be written
    let (mut tx, rx) = rtrb::RingBuffer::new(4096);
    let (mut pos, mut sent) = (0, 0);
    while sent < SENT {
        tx.push(block(SELF_TRACK, pos)).unwrap();
        if pos >= LATE {
            tx.push(block(7, pos)).unwrap();
            sent += 1;
        }
        pos += BLOCK as u64;
    }
    drop(tx);
    let format = RecFormat::Wav { bits: 32 };
    let limits = Limits {
        part_frames: format.part_frames(),
        held_max: HELD,
    };
    let said = Arc::new(Mutex::new(None));
    // (made by `Recorder::start`, which this goes past)
    std::fs::create_dir_all(&dir).unwrap();
    let r = write_loop(
        rx,
        dir.clone(),
        float(""),
        48_000,
        names,
        Arc::new(AtomicU64::new(0)),
        said.clone(),
        limits,
    )
    .unwrap();
    assert_eq!(r.held_most, HELD);
    assert_eq!(
        r.dropped_blocks,
        (SENT - HELD) as u64,
        "every block lost is counted"
    );
    assert!(said.lock().unwrap().is_none(), "not a failed recording");
    // which blocks of each file sound
    let sounding = |name: &str| -> Vec<usize> {
        let s: Vec<f32> = hound::WavReader::open(dir.join(name))
            .unwrap()
            .samples::<f32>()
            .map(Result::unwrap)
            .collect();
        assert_eq!(s.len() as u64, pos * 2, "{name}: as long as the recording");
        s.chunks(BLOCK * 2)
            .enumerate()
            .filter(|(_, b)| b.iter().all(|&v| v == 0.5))
            .map(|(i, _)| i)
            .collect()
    };
    let (me, late) = (sounding("00 me.wav"), sounding("01 late.wav"));
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(me, (0..(pos / BLOCK as u64) as usize).collect::<Vec<_>>());
    let joined = (LATE / BLOCK as u64) as usize;
    assert_eq!(
        late,
        (joined..joined + HELD).collect::<Vec<_>>(),
        "silent before it joined, its sound for the blocks that waited, silence where the \
         lost ones were"
    );
    assert_eq!(SENT - late.len(), r.dropped_blocks as usize);
}

/// Tracks that join an hour into a recording, several at once:
/// `cargo test -p gachi-engine --release --no-default-features late_joiners_an_hour_in -- --ignored --nocapture`
/// (`GACHI_REC_BENCH_DIR`: where the files go for the while; some GB)
#[test]
#[ignore = "a measurement: writes gigabytes"]
fn late_joiners_an_hour_in() {
    let runs = [
        ("WAV 16", RecFormat::Wav { bits: 16 }, 2, 4),
        ("FLAC 16", RecFormat::Flac { bits: 16 }, 2, 4),
        ("FLAC 16", RecFormat::Flac { bits: 16 }, 2, 14),
    ];
    for (what, format, existing, joining) in runs {
        let m = late_join(format, existing, joining, 3600, 40);
        let block = std::mem::size_of::<RecBlock>();
        let mb = |m: Option<usize>| m.map_or("?".into(), |b| format!("{:.0}", b as f64 / 1e6));
        println!(
            "{what}: {existing} tracks for an hour ({:.1} s to write), then {joining} join: \
             at most {} blocks held ({:.1} MB), {} lost, {:.2} s from the stop to the files; \
             the process {} MB when they join, at most {} MB while they wait, {} MB after",
            m.before.as_secs_f64(),
            m.held_most,
            (m.held_most * block) as f64 / 1e6,
            m.dropped,
            m.finish.as_secs_f64(),
            mb(m.memory[0]),
            mb(m.memory[1]),
            mb(m.memory[2]),
        );
        let want = 48_000 * 3640;
        assert!(m.lengths.iter().all(|&n| n == want), "{:?}", m.lengths);
        assert_eq!(m.dropped, 0);
    }
}
