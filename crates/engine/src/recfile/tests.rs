use super::*;

fn sine(frames: usize, rate: u32, hz: f32, channels: usize) -> Vec<f32> {
    (0..frames)
        .flat_map(|i| {
            std::iter::repeat_n(
                0.5 * (std::f32::consts::TAU * hz * i as f32 / rate as f32).sin(),
                channels,
            )
        })
        .collect()
}

fn temp(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("gachi-recfile-{}-{name}", std::process::id()))
}

/// Files to try in players, one of each format, in the folder `GACHI_REC_SAMPLES` names:
/// `cargo test -p gachi-engine --no-default-features samples_for_players -- --ignored`
/// Four minutes of two tones, some noise and a silent stretch, in stereo.
#[test]
#[ignore = "writes files for trying in players"]
fn samples_for_players() {
    let Ok(dir) = std::env::var("GACHI_REC_SAMPLES") else {
        return;
    };
    let (rate, secs) = (48_000u32, 240usize);
    let mut seed = 12345u32;
    let mut noise = move || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0
    };
    let mut sound = Vec::with_capacity(rate as usize * secs * 2);
    for i in 0..rate as usize * secs {
        let t = i as f32 / rate as f32;
        let quiet = (60.0..75.0).contains(&t);
        let l = if quiet {
            0.0
        } else {
            0.4 * (t * 220.0 * std::f32::consts::TAU).sin() + 0.05 * noise()
        };
        let r = if quiet {
            0.0
        } else {
            0.3 * (t * 331.0 * std::f32::consts::TAU).sin() + 0.05 * noise()
        };
        sound.extend([l, r]);
    }
    for (name, format) in [
        ("wav16.wav", RecFormat::Wav { bits: 16 }),
        ("wav24.wav", RecFormat::Wav { bits: 24 }),
        ("wav32f.wav", RecFormat::Wav { bits: 32 }),
        ("flac16.flac", RecFormat::Flac { bits: 16 }),
        ("flac24.flac", RecFormat::Flac { bits: 24 }),
    ] {
        let mut sink =
            Sink::create(&std::path::Path::new(&dir).join(name), format, 2, rate).unwrap();
        // (in pieces, as the recording's writer hands them over)
        for piece in sound.chunks(480 * 2) {
            sink.write(piece).unwrap();
        }
        sink.finish().unwrap();
    }
}

#[test]
fn the_settings_words_give_a_format_that_exists() {
    assert_eq!(
        RecFormat::from_settings("wav", 16),
        RecFormat::Wav { bits: 16 }
    );
    assert_eq!(
        RecFormat::from_settings("wav", 32),
        RecFormat::Wav { bits: 32 }
    );
    assert_eq!(
        RecFormat::from_settings("flac", 32),
        RecFormat::Flac { bits: 24 },
        "FLAC has no float"
    );
    // (a format that is no longer there, like an "opus" saved by a build that had it)
    assert_eq!(RecFormat::from_settings("opus", 16), RecFormat::default());
    // 3.84 GB of stereo: 32 bit float as before, more frames with fewer bits
    assert_eq!(RecFormat::Wav { bits: 32 }.part_frames(), 480_000_000);
    assert_eq!(RecFormat::Wav { bits: 16 }.part_frames(), 960_000_000);
}

/// A recording cut off (the app went down): the FLAC file says how long it is up to
/// the last time its header was written, and reads back that far.
#[test]
fn a_flac_file_left_unfinished_tells_its_length() {
    let path = temp("cut.flac");
    let rate = 48_000u32;
    let sound = sine(rate as usize * 25, rate, 440.0, 2);
    let mut s = Sink::create(&path, RecFormat::Flac { bits: 16 }, 2, rate).unwrap();
    for part in sound.chunks(4800) {
        s.write(part).unwrap();
    }
    drop(s); // never finished
    let mut r = claxon::FlacReader::open(&path).unwrap();
    let told = r.streaminfo().samples.unwrap_or(0);
    assert!(
        told >= rate as u64 * 20 && told <= rate as u64 * 25,
        "the header tells {told} frames"
    );
    let read = r.samples().take_while(|s| s.is_ok()).count() as u64 / 2;
    assert!(read >= told, "{read} frames read of {told} told");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wav_in_three_depths_reads_back() {
    for (bits, tol) in [(16u8, 2.0 / 32768.0), (24, 1e-6), (32, 0.0)] {
        let path = temp(&format!("{bits}.wav"));
        let sound = sine(1000, 48_000, 440.0, 1);
        let mut s = Sink::create(&path, RecFormat::Wav { bits }, 1, 48_000).unwrap();
        s.write(&sound).unwrap();
        s.silence(24, 1).unwrap();
        s.finish().unwrap();
        let mut r = hound::WavReader::open(&path).unwrap();
        assert_eq!(
            (r.spec().channels, r.spec().bits_per_sample, r.duration()),
            (1, bits as u16, 1024)
        );
        let back: Vec<f32> = if bits == 32 {
            r.samples::<f32>().map(|s| s.unwrap()).collect()
        } else {
            let max = ((1i64 << (bits - 1)) - 1) as f32;
            r.samples::<i32>()
                .map(|s| s.unwrap() as f32 / max)
                .collect()
        };
        let worst = sound
            .iter()
            .zip(&back)
            .map(|(a, b)| (a - b).abs())
            .fold(0f32, f32::max);
        assert!(worst <= tol, "{bits} bit: off by {worst}");
        std::fs::remove_file(path).ok();
    }
}

#[test]
fn a_wav_cut_off_mid_recording_still_reads() {
    // 11 s of stereo at a low rate (quick), then the app "goes down": the writer is
    // never finished (no header written at the end, nothing more flushed)
    let path = temp("cut.wav");
    let rate = 1000;
    let mut s = Sink::create(&path, RecFormat::Wav { bits: 16 }, 2, rate).unwrap();
    for _ in 0..11 {
        s.write(&sine(rate as usize, rate, 50.0, 2)).unwrap();
    }
    std::mem::forget(s);
    let r = hound::WavReader::open(&path).unwrap();
    let secs = r.duration() / rate;
    assert!(
        secs >= WAV_HEADER_EVERY_S as u32,
        "reads as {secs} s: the header kept up within {WAV_HEADER_EVERY_S} s"
    );
    drop(r);
    std::fs::remove_file(path).ok();
}

/// What a recording does to the sound, measured on a tone read back from each format:
/// level kept, error no more than the format's own rounding (16 bit: the dither's
/// even hiss, ~ 91 dB below full scale; 24 bit and float: far below).
#[test]
fn recordings_keep_the_sound() {
    let (rate, hz, frames) = (48_000u32, 997.0f64, 48_000usize);
    let w = std::f64::consts::TAU * hz / rate as f64;
    for level in [-6.0f64, -40.0] {
        let amp = 10f64.powf(level / 20.0);
        let sound: Vec<f32> = (0..frames)
            .map(|k| (amp * (w * k as f64).sin()) as f32)
            .collect();
        for format in [
            RecFormat::Wav { bits: 16 },
            RecFormat::Wav { bits: 24 },
            RecFormat::Wav { bits: 32 },
            RecFormat::Flac { bits: 16 },
            RecFormat::Flac { bits: 24 },
        ] {
            let path = temp(&format!("q{level}.{}", format.ext()));
            let mut s = Sink::create(&path, format, 1, rate).unwrap();
            s.write(&sound).unwrap();
            s.finish().unwrap();
            let back: Vec<f64> = match format {
                RecFormat::Wav { bits: 32 } => hound::WavReader::open(&path)
                    .unwrap()
                    .samples::<f32>()
                    .map(|s| s.unwrap() as f64)
                    .collect(),
                RecFormat::Wav { bits } => {
                    let max = ((1i64 << (bits - 1)) - 1) as f64;
                    hound::WavReader::open(&path)
                        .unwrap()
                        .samples::<i32>()
                        .map(|s| s.unwrap() as f64 / max)
                        .collect()
                }
                RecFormat::Flac { bits } => {
                    let max = ((1i64 << (bits - 1)) - 1) as f64;
                    claxon::FlacReader::open(&path)
                        .unwrap()
                        .samples()
                        .map(|s| s.unwrap() as f64 / max)
                        .collect()
                }
            };
            std::fs::remove_file(&path).ok();
            assert_eq!(back.len(), frames);
            let (a, snr) = fit(&back, w);
            let gain = 20.0 * (a / amp).log10();
            println!("{format:?} at {level} dBFS: level {gain:+.4} dB, signal/error {snr:.1} dB");
            assert!(gain.abs() < 0.01, "{format:?}: level moved {gain:+.4} dB");
            let bits = match format {
                RecFormat::Wav { bits } | RecFormat::Flac { bits } => bits,
            };
            let wanted = match bits {
                16 => 85.0 + level,
                24 => 120.0 + level,
                _ => 130.0,
            };
            assert!(
                snr > wanted,
                "{format:?} at {level} dBFS: signal/error {snr:.1} dB (wanted > {wanted})"
            );
        }
    }
}

/// Two files written at once do not get the same hiss.
#[test]
fn each_file_gets_its_own_dither() {
    let (mut a, mut b) = (Dither::new(), Dither::new());
    let same = (0..1000).filter(|_| a.next() == b.next()).count();
    assert!(same < 10, "{same} of 1000 the same");
}

/// Least-squares fit of `x` to a sine at `w` rad/sample: (amplitude, signal/error dB).
fn fit(x: &[f64], w: f64) -> (f64, f64) {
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

/// FLAC is lossless: what a decoder gives back is the 24 bit samples we wrote, block
/// by block and with a last block that is not full.
/// The seek table: every place in it is where a block really starts, in order, the used
/// ones first, and a long file's places reach to its end.
#[test]
fn the_seek_table_points_at_blocks() {
    for (secs, bits) in [(3usize, 16u8), (130, 24)] {
        let path = temp(&format!("seek{secs}.flac"));
        let mut sink = Sink::create(&path, RecFormat::Flac { bits }, 2, 48_000).unwrap();
        let sound = sine(48_000, 48_000, 440.0, 2);
        for _ in 0..secs {
            sink.write(&sound).unwrap();
        }
        sink.finish().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(
            (bytes[4], bytes[42]),
            (0x00, 0x83),
            "the description, then the table as the last block"
        );
        let first_block = 46 + SEEK_POINTS * 18;
        let blocks = (secs * 48_000).div_ceil(FLAC_BLOCK);
        let step = blocks.div_ceil(SEEK_POINTS).max(1);
        let (mut used, mut unused_seen, mut last) = (0usize, false, None);
        for p in bytes[46..first_block].chunks(18) {
            let sample = u64::from_be_bytes(p[..8].try_into().unwrap());
            if sample == u64::MAX {
                unused_seen = true;
                continue;
            }
            assert!(!unused_seen, "used places come first");
            assert!(last.is_none_or(|l| sample > l), "in order");
            assert_eq!(sample as usize, used * step * FLAC_BLOCK);
            let at = first_block + u64::from_be_bytes(p[8..16].try_into().unwrap()) as usize;
            // (a block begins with its sync code; blocks of one size: 0xFFF8)
            assert_eq!(
                &bytes[at..at + 2],
                &[0xff, 0xf8],
                "a place that is not the start of a block"
            );
            last = Some(sample);
            used += 1;
        }
        assert_eq!(used, blocks.div_ceil(step));
        let mut reader = claxon::FlacReader::new(std::io::Cursor::new(bytes)).unwrap();
        assert_eq!(reader.samples().count(), secs * 48_000 * 2);
    }
}

/// Loud noise, the worst there is to compress: no block may come out bigger than its
/// samples stored as they are (a little for the block's own header), in either depth.
#[test]
fn a_flac_block_is_never_bigger_than_its_samples() {
    let mut seed = 99u32;
    let mut noise = move || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0
    };
    let sound: Vec<f32> = (0..48_000 * 2 * 4)
        .map(|i| 0.3 * (i as f32 * 0.01).sin() + 0.25 * noise())
        .collect();
    for bits in [16u8, 24] {
        let path = temp(&format!("loud{bits}.flac"));
        let mut sink = Sink::create(&path, RecFormat::Flac { bits }, 2, 48_000).unwrap();
        sink.write(&sound).unwrap();
        sink.finish().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        // (the header: the largest block's size in bytes, three bytes from the 15th)
        let largest = u32::from_be_bytes([0, bytes[15], bytes[16], bytes[17]]) as usize;
        let as_they_are = FLAC_BLOCK * 2 * bits as usize / 8;
        assert!(
            largest <= as_they_are + 64,
            "{bits} bit: a block of {largest} bytes, its samples are {as_they_are}"
        );
        // and the sound is still all there
        let mut reader = claxon::FlacReader::new(std::io::Cursor::new(bytes)).unwrap();
        assert_eq!(reader.samples().count(), sound.len());
    }
}

#[test]
fn flac_reads_back_exactly() {
    let path = temp("a.flac");
    let frames = FLAC_BLOCK * 2 + 777;
    let sound = sine(frames, 48_000, 440.0, 2);
    let mut s = Sink::create(&path, RecFormat::Flac { bits: 24 }, 2, 48_000).unwrap();
    // in uneven pieces, as the recording hands them over
    for piece in sound.chunks(2 * 250) {
        s.write(piece).unwrap();
    }
    s.finish().unwrap();
    let mut r = claxon::FlacReader::open(&path).expect("a FLAC file a decoder accepts");
    let info = r.streaminfo();
    assert_eq!(
        (
            info.channels,
            info.bits_per_sample,
            info.sample_rate,
            info.samples
        ),
        (2, 24, 48_000, Some(frames as u64))
    );
    // blocks of one size (the last, shorter one does not count): what lets a player
    // jump to a time by the frames' numbers
    assert_eq!(
        (info.min_block_size, info.max_block_size),
        (FLAC_BLOCK as u16, FLAC_BLOCK as u16)
    );
    let back: Vec<i32> = r
        .samples()
        .map(|s| s.expect("every block decodes"))
        .collect();
    let wrote: Vec<i32> = sound.iter().map(|&s| to_int(s, 24, 0.0)).collect();
    assert_eq!(back.len(), wrote.len());
    assert!(back == wrote, "not the samples that were written");
    // and it is smaller than the same sound as WAV
    let size = std::fs::metadata(&path).unwrap().len();
    assert!(
        size < (frames * 2 * 3) as u64 * 8 / 10,
        "{size} bytes for {frames} frames"
    );
    std::fs::remove_file(path).ok();
}
