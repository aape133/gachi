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

/// A FLAC file as Xiph's own decoder (libFLAC, the reference) reads it: its description
/// and its samples, interleaved.
struct ReadBack {
    info: libflac_sys::FLAC__StreamMetadata_StreamInfo,
    samples: Vec<i32>,
}

/// Reads a FLAC file with libFLAC, which must find no error on the way and the sound
/// matching the checksum in the header (the MD5 of every sample; a file never finished
/// has none to match yet).
fn libflac_read(path: &std::path::Path) -> ReadBack {
    use libflac_sys as flac;
    use std::ffi::c_void;
    struct Seen {
        back: ReadBack,
        errors: u32,
    }
    unsafe extern "C" fn write(
        _: *const flac::FLAC__StreamDecoder,
        frame: *const flac::FLAC__Frame,
        buffer: *const *const i32,
        client: *mut c_void,
    ) -> flac::FLAC__StreamDecoderWriteStatus {
        // SAFETY: libFLAC hands the frame's header and, per channel, its samples
        unsafe {
            let seen = &mut *(client as *mut Seen);
            let head = &(*frame).header;
            let n = head.blocksize as usize;
            let channels: Vec<&[i32]> = (0..head.channels as usize)
                .map(|c| std::slice::from_raw_parts(*buffer.add(c), n))
                .collect();
            for i in 0..n {
                seen.back.samples.extend(channels.iter().map(|c| c[i]));
            }
        }
        flac::FLAC__STREAM_DECODER_WRITE_STATUS_CONTINUE
    }
    unsafe extern "C" fn metadata(
        _: *const flac::FLAC__StreamDecoder,
        block: *const flac::FLAC__StreamMetadata,
        client: *mut c_void,
    ) {
        // SAFETY: as in `write`; the description is the block of kind STREAMINFO
        unsafe {
            if (*block).type_ == flac::FLAC__METADATA_TYPE_STREAMINFO {
                (*(client as *mut Seen)).back.info = (*block).data.stream_info;
            }
        }
    }
    unsafe extern "C" fn error(
        _: *const flac::FLAC__StreamDecoder,
        _: flac::FLAC__StreamDecoderErrorStatus,
        client: *mut c_void,
    ) {
        unsafe { (*(client as *mut Seen)).errors += 1 };
    }
    let name = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
    let mut seen = Seen {
        // SAFETY: plain numbers, all of which may be zero
        back: ReadBack {
            info: unsafe { std::mem::zeroed() },
            samples: Vec::new(),
        },
        errors: 0,
    };
    // SAFETY: the decoder is used and deleted here; `seen` outlives it
    unsafe {
        let d = flac::FLAC__stream_decoder_new();
        assert!(!d.is_null());
        flac::FLAC__stream_decoder_set_md5_checking(d, 1);
        let init = flac::FLAC__stream_decoder_init_file(
            d,
            name.as_ptr(),
            Some(write),
            Some(metadata),
            Some(error),
            &mut seen as *mut Seen as *mut c_void,
        );
        assert_eq!(init, flac::FLAC__STREAM_DECODER_INIT_STATUS_OK);
        let read = flac::FLAC__stream_decoder_process_until_end_of_stream(d) != 0;
        let md5_ok = flac::FLAC__stream_decoder_finish(d) != 0;
        flac::FLAC__stream_decoder_delete(d);
        assert!(read && seen.errors == 0, "libFLAC found errors in the file");
        assert!(md5_ok, "the sound does not match the header's checksum");
    }
    assert!(seen.back.info.channels > 0, "no description");
    seen.back
}

/// The frames libFLAC reads in a FLAC file (see `libflac_read`).
fn libflac_reads(path: &std::path::Path) -> u64 {
    let back = libflac_read(path);
    (back.samples.len() / back.info.channels as usize) as u64
}

/// A FLAC file's header, block by block: (kind, where its contents start, their length),
/// and where the sound starts.
fn flac_blocks(bytes: &[u8]) -> (Vec<(u8, usize, usize)>, usize) {
    assert_eq!(&bytes[..4], b"fLaC");
    let (mut at, mut out) = (4, Vec::new());
    loop {
        let head = bytes[at];
        let len = u32::from_be_bytes([0, bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize;
        out.push((head & 0x7f, at + 4, len));
        at += 4 + len;
        if head & 0x80 != 0 {
            return (out, at);
        }
    }
}

/// Files to try in players, one of each format, in the folder `GACHI_REC_SAMPLES` names:
/// `cargo test -p gachi-engine --no-default-features samples_for_players -- --ignored`
/// Four minutes of two tones, some noise and a silent stretch, in stereo; and the left
/// one alone as a mono file of each kind (which should play on both speakers).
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
    let mono: Vec<f32> = sound.iter().step_by(2).copied().collect();
    for (name, format) in [
        ("wav16", RecFormat::Wav { bits: 16 }),
        ("wav24", RecFormat::Wav { bits: 24 }),
        ("wav32f", RecFormat::Wav { bits: 32 }),
        ("flac16", RecFormat::Flac { bits: 16 }),
        ("flac24", RecFormat::Flac { bits: 24 }),
    ] {
        for (channels, sound, end) in [(2, &sound, ""), (1, &mono, "-mono")] {
            let path = std::path::Path::new(&dir).join(format!("{name}{end}.{}", format.ext()));
            let mut sink = Sink::create(&path, format, channels, rate).unwrap();
            // (in pieces, as the recording's writer hands them over)
            for piece in sound.chunks(480 * channels) {
                sink.write(piece).unwrap();
            }
            sink.finish().unwrap();
        }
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
    let back = libflac_read(&path);
    let told = back.info.total_samples;
    assert!(
        told >= rate as u64 * 20 && told <= rate as u64 * 25,
        "the header tells {told} frames"
    );
    let read = back.samples.len() as u64 / 2;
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

/// A WAV file's parts after "RIFF", its length and "WAVE": (name, contents), checking
/// the lengths add up to the file's.
fn wav_chunks(bytes: &[u8]) -> Vec<([u8; 4], &[u8])> {
    assert_eq!((&bytes[..4], &bytes[8..12]), (&b"RIFF"[..], &b"WAVE"[..]));
    let riff = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    assert_eq!(riff, bytes.len() - 8, "RIFF length");
    let (mut at, mut out) = (12, Vec::new());
    while at < bytes.len() {
        let id: [u8; 4] = bytes[at..at + 4].try_into().unwrap();
        let len = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        out.push((id, &bytes[at + 8..at + 8 + len]));
        // (each part an even length: a byte after one that is not)
        at += 8 + len + len % 2;
    }
    assert_eq!(at, bytes.len(), "the parts fill the file");
    out
}

/// The header players take most widely: plain PCM for integers, the float format (with its
/// "fact") for float, never the extensible one (which names speakers: a mono file was
/// "front left" in it). An odd number of bytes of samples gets its byte after them.
#[test]
fn wav_headers_are_the_plain_kinds() {
    let frames = 1001;
    for channels in [1usize, 2] {
        for bits in [16u8, 24, 32] {
            let path = temp(&format!("head{bits}-{channels}.wav"));
            let mut s = Sink::create(&path, RecFormat::Wav { bits }, channels, 44_100).unwrap();
            s.write(&sine(frames, 44_100, 440.0, channels)).unwrap();
            s.finish().unwrap();
            let bytes = std::fs::read(&path).unwrap();
            std::fs::remove_file(&path).ok();
            let parts = wav_chunks(&bytes);
            let names: Vec<&[u8]> = parts.iter().map(|p| &p.0[..]).collect();
            let frame = channels * bits as usize / 8;
            let fmt = parts[0].1;
            let u16_at = |b: &[u8], i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
            let u32_at = |b: &[u8], i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
            if bits == 32 {
                assert_eq!(names, [&b"fmt "[..], b"fact", b"data"]);
                assert_eq!((fmt.len(), u16_at(fmt, 0), u16_at(fmt, 16)), (18, 3, 0));
                assert_eq!(u32_at(parts[1].1, 0) as usize, frames);
            } else {
                assert_eq!(names, [&b"fmt "[..], b"data"]);
                assert_eq!((fmt.len(), u16_at(fmt, 0)), (16, 1));
            }
            assert_eq!(u16_at(fmt, 2) as usize, channels);
            assert_eq!(u32_at(fmt, 4), 44_100);
            assert_eq!(u32_at(fmt, 8) as usize, 44_100 * frame);
            assert_eq!(
                (u16_at(fmt, 12) as usize, u16_at(fmt, 14)),
                (frame, bits as u16)
            );
            assert_eq!(parts.last().unwrap().1.len(), frames * frame);
        }
    }
}

/// A recording that stops on an error drops its file unfinished: the header still gets
/// the whole length (not only what the last update had).
#[test]
fn a_wav_dropped_unfinished_gets_its_length() {
    let path = temp("dropped.wav");
    let rate = 1000;
    let mut s = Sink::create(&path, RecFormat::Wav { bits: 24 }, 1, rate).unwrap();
    for _ in 0..13 {
        s.write(&sine(rate as usize, rate, 50.0, 1)).unwrap();
    }
    s.write(&sine(1, rate, 50.0, 1)).unwrap();
    drop(s);
    let bytes = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).ok();
    let parts = wav_chunks(&bytes);
    assert_eq!(parts.last().unwrap().1.len(), (13 * rate as usize + 1) * 3);
}

/// What is not a number does not go into a float file (it would stop the mix of whoever
/// opens it): silence in its place.
#[test]
fn a_float_wav_holds_only_numbers() {
    let path = temp("nan.wav");
    let mut s = Sink::create(&path, RecFormat::Wav { bits: 32 }, 1, 48_000).unwrap();
    s.write(&[0.5, f32::NAN, f32::INFINITY, -0.25]).unwrap();
    s.finish().unwrap();
    let back: Vec<f32> = hound::WavReader::open(&path)
        .unwrap()
        .samples::<f32>()
        .map(|s| s.unwrap())
        .collect();
    std::fs::remove_file(&path).ok();
    assert_eq!(back, [0.5, 0.0, 0.0, -0.25]);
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
                    libflac_read(&path)
                        .samples
                        .iter()
                        .map(|&s| s as f64 / max)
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
        assert_eq!(libflac_reads(&path), (secs * 48_000) as u64);
        let bytes = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        let (head, first_block) = flac_blocks(&bytes);
        assert_eq!(
            head.iter().map(|b| b.0).collect::<Vec<_>>(),
            [0, 4, 3],
            "the description, libFLAC's comment (what made the file), then the table, last"
        );
        let (_, table_at, table_len) = head[2];
        assert_eq!(table_len, SEEK_POINTS * 18);
        let blocks = (secs * 48_000).div_ceil(FLAC_BLOCK);
        let step = blocks.div_ceil(SEEK_POINTS).max(1);
        let (mut used, mut unused_seen, mut last) = (0usize, false, None);
        for p in bytes[table_at..table_at + table_len].chunks(18) {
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
        // the sound is all there
        assert_eq!(libflac_reads(&path), (sound.len() / 2) as u64);
        let bytes = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        // (the header: the largest block's size in bytes, three bytes from the 15th)
        let largest = u32::from_be_bytes([0, bytes[15], bytes[16], bytes[17]]) as usize;
        let as_they_are = FLAC_BLOCK * 2 * bits as usize / 8;
        assert!(
            largest <= as_they_are + 64,
            "{bits} bit: a block of {largest} bytes, its samples are {as_they_are}"
        );
    }
}

/// Loud noise that stops dead inside a block (an instrument cut by a gate, a track muted):
/// the encoder used before libFLAC (flacenc 0.5.1) made gigabytes of one such 24 bit
/// block. Every block stays within its samples stored as they are, and reads back exactly.
#[test]
fn noise_that_stops_dead_stays_small() {
    let mut seed = 7u32;
    let mut noise = move || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0
    };
    // a block each: full-scale noise up to `cut`, then digital silence (right: half as loud)
    let mut sound = Vec::new();
    for cut in [512, 1152, 2048, 2944, 3500, 4000] {
        for f in 0..FLAC_BLOCK {
            let v = if f < cut { noise() } else { 0.0 };
            sound.extend([v, 0.5 * v]);
        }
    }
    for bits in [16u8, 24] {
        let path = temp(&format!("cut{bits}.flac"));
        let mut sink = Sink::create(&path, RecFormat::Flac { bits }, 2, 48_000).unwrap();
        sink.write(&sound).unwrap();
        sink.finish().unwrap();
        let back = libflac_read(&path).samples;
        let bytes = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        let largest = u32::from_be_bytes([0, bytes[15], bytes[16], bytes[17]]) as usize;
        let as_they_are = FLAC_BLOCK * 2 * bits as usize / 8;
        assert!(
            largest <= as_they_are + 64,
            "{bits} bit: a block of {largest} bytes, its samples are {as_they_are}"
        );
        let (_, first_block) = flac_blocks(&bytes);
        assert!(bytes.len() - first_block <= (as_they_are + 64) * 6);
        assert_eq!(back.len(), sound.len());
        if bits == 24 {
            let wrote: Vec<i32> = sound.iter().map(|&s| to_int(s, 24, 0.0)).collect();
            assert!(back == wrote, "not the samples that were written");
        }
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
    let ReadBack {
        info,
        samples: back,
    } = libflac_read(&path);
    assert_eq!(
        (
            info.channels,
            info.bits_per_sample,
            info.sample_rate,
            info.total_samples
        ),
        (2, 24, 48_000, frames as u64)
    );
    // blocks of one size (the last, shorter one does not count): what lets a player
    // jump to a time by the frames' numbers
    assert_eq!(
        (info.min_blocksize, info.max_blocksize),
        (FLAC_BLOCK as u32, FLAC_BLOCK as u32)
    );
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

/// Silence is written as zeros are, in every format (only without each sample going
/// through the conversion).
/// Where the file system can (NTFS here), a WAV file's long silence is a hole: the file
/// reads byte for byte as one with the zeros written, headers updated within it (every
/// 10 s) and one that ends in it included, and takes a fraction of the disk.
#[test]
fn long_silence_in_a_wav_is_a_hole_that_reads_as_zeros() {
    let channels = 2;
    let sound = sine(4800, 48_000, 440.0, channels);
    // 25 s: two header updates within it; then sound, then silence to the end
    let quiet = 25 * 48_000;
    let make = |name: &str, how: u8| {
        let path = temp(name);
        let mut s = Sink::create(&path, RecFormat::Wav { bits: 16 }, channels, 48_000).unwrap();
        let Sink::Wav(w) = &mut s else { unreachable!() };
        w.dither = Dither(7);
        let sparse = w.sparse;
        if how == 1 {
            w.sparse = false;
        }
        for _ in 0..2 {
            s.write(&sound).unwrap();
            match how {
                // zeros written as samples
                2 => s.write(&vec![0.0; quiet as usize * channels]).unwrap(),
                // silence: a hole (0), or zeros as bytes (1)
                _ => s.silence(quiet, channels).unwrap(),
            }
        }
        s.finish().unwrap();
        (path, sparse)
    };
    let (holes, sparse) = make("holes", 0);
    let (zeros, _) = make("zeros", 1);
    let (written, _) = make("written", 2);
    let read = |p: &std::path::Path| std::fs::read(p).unwrap();
    let (h, z, w) = (read(&holes), read(&zeros), read(&written));
    #[cfg(windows)]
    let on_disk = {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetCompressedFileSizeW;
        let wide: Vec<u16> = holes.as_os_str().encode_wide().chain([0]).collect();
        let mut high = 0u32;
        // SAFETY: a path ending in 0, and a place for the high half that is ours
        let low = unsafe { GetCompressedFileSizeW(wide.as_ptr(), &mut high) };
        ((high as u64) << 32) | low as u64
    };
    for p in [&holes, &zeros, &written] {
        let _ = std::fs::remove_file(p);
    }
    assert_eq!(h.len(), w.len(), "as long");
    assert!(h == w, "the holes read as the zeros written");
    assert!(z == w, "zeros written as bytes: the same file");
    // the header says the whole of it (and is a WAV file's)
    let r = hound::WavReader::new(std::io::Cursor::new(&h)).unwrap();
    assert_eq!(r.duration(), 2 * (4800 + quiet as u32));
    #[cfg(windows)]
    if sparse {
        assert!(
            on_disk < h.len() as u64 / 4,
            "{on_disk} bytes on the disk of {}",
            h.len()
        );
    }
    #[cfg(not(windows))]
    let _ = sparse;
}

/// A file there already (another PC's, recording into the same shared folder) is never
/// written over: making one of the same name fails, and the file is as it was.
#[test]
fn a_file_already_there_is_never_written_over() {
    for format in [RecFormat::Wav { bits: 16 }, RecFormat::Flac { bits: 16 }] {
        let path = temp("there-already");
        std::fs::write(&path, b"someone else's mix").unwrap();
        assert!(
            Sink::create(&path, format, 2, 48_000).is_err(),
            "{format:?}"
        );
        let kept = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(kept, b"someone else's mix", "{format:?}: as it was");
    }
}

/// A WAV file cut off right after a hole (the app going down, the file never finished):
/// as long as its header says, as one with the zeros written would be.
#[test]
fn a_wav_cut_off_after_a_hole_is_as_long_as_its_header_says() {
    let path = temp("cut-off");
    let mut s = Sink::create(&path, RecFormat::Wav { bits: 16 }, 2, 48_000).unwrap();
    s.write(&sine(48_000, 48_000, 440.0, 2)).unwrap();
    // 12 s: the header gets the length within it
    s.silence(12 * 48_000, 2).unwrap();
    // gone without finishing (no drop: that finishes the file)
    std::mem::forget(s);
    let f = std::fs::read(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    let said = u32::from_le_bytes(f[40..44].try_into().unwrap()) as usize;
    assert_eq!(
        said,
        13 * 48_000 * 4,
        "the header has the length with the silence"
    );
    assert_eq!(f.len(), 44 + said, "the file is as long");
    assert!(
        f[44 + 48_000 * 4..].iter().all(|&b| b == 0),
        "the silence reads as zeros"
    );
}

#[test]
fn silence_makes_the_file_zeros_make() {
    let formats = [
        RecFormat::Wav { bits: 16 },
        RecFormat::Wav { bits: 24 },
        RecFormat::Wav { bits: 32 },
        RecFormat::Flac { bits: 16 },
        RecFormat::Flac { bits: 24 },
    ];
    for format in formats {
        for channels in [1, 2] {
            let sound = sine(1000, 48_000, 440.0, channels);
            // (more than a chunk of zeros, and not a whole one)
            let quiet = 70_001;
            let files = [temp("silence-a"), temp("silence-b")].map(|path| {
                let mut s = Sink::create(&path, format, channels, 48_000).unwrap();
                // the same hiss in both (each file has its own)
                match &mut s {
                    Sink::Wav(w) => w.dither = Dither(7),
                    Sink::Flac(f) => f.dither = Dither(7),
                }
                (path, s)
            });
            let [(a, mut sa), (b, mut sb)] = files;
            sa.write(&sound).unwrap();
            sa.silence(quiet, channels).unwrap();
            sa.write(&sound).unwrap();
            sa.finish().unwrap();
            sb.write(&sound).unwrap();
            sb.write(&vec![0.0; quiet as usize * channels]).unwrap();
            sb.write(&sound).unwrap();
            sb.finish().unwrap();
            let (fa, fb) = (std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
            let _ = (std::fs::remove_file(&a), std::fs::remove_file(&b));
            assert!(
                fa == fb,
                "{format:?}, {channels} channels: not the same file"
            );
        }
    }
}
