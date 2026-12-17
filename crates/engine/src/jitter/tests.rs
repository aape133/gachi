use super::scale::onset_lost;
use super::*;

fn frame(seq: u32, value: f32) -> Frame {
    let mut f = Frame {
        seq,
        channels: 2,
        frames: 4,
        ..Frame::EMPTY
    };
    f.data[..8].fill(value);
    f
}

/// Smoothing off: these tests check the packet logic with step signals.
fn raw(mut jb: JitterBuffer) -> JitterBuffer {
    jb.declick = false;
    jb
}

/// A 440 Hz tone in `pf`-frame mono packets (amplitude 0.8), starting at packet `seq`.
fn tone(seq: u32, pf: usize) -> Frame {
    let mut f = Frame {
        seq,
        channels: 1,
        frames: pf as u16,
        ..Frame::EMPTY
    };
    for (k, v) in f.data[..pf].iter_mut().enumerate() {
        let n = seq as usize * pf + k;
        *v = 0.8 * (std::f32::consts::TAU * 440.0 * n as f32 / 48_000.0).sin();
    }
    f
}

/// The biggest step between neighbouring samples (left channel). A 440 Hz tone at 0.8
/// moves at most ~0.046 per sample; a click is a step far beyond that.
fn biggest_step(out: &[f32]) -> f32 {
    let l: Vec<f32> = out.iter().step_by(2).copied().collect();
    l.windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn a_lost_packet_does_not_click() {
    for declick in [false, true] {
        let mut jb = JitterBuffer::new(2);
        jb.declick = declick;
        jb.set_drift_correction(false);
        let mut out = Vec::new();
        for seq in 0..40u32 {
            if seq != 17 && seq != 25 && seq != 26 {
                jb.push(tone(seq, 32)); // three lost (one alone, two in a row)
            }
            let mut buf = [0f32; 64];
            jb.read_stereo(&mut buf);
            out.extend_from_slice(&buf);
        }
        // three gone: concealed, or (the two in a row ran it dry) skipped on refilling
        let st = jb.stats();
        assert_eq!(st.concealed + st.skipped, 3, "{st:?}");
        let step = biggest_step(&out);
        println!("declick {declick}: biggest step {step:.3}");
        if declick {
            assert!(step < 0.12, "click: step {step:.3}");
        } else {
            assert!(
                step > 0.2,
                "the test signal should click without smoothing ({step:.3})"
            );
        }
    }
}

/// A lost packet in a steady tone is filled with the tone itself (pitch repetition),
/// not a buzz or a dip.
#[test]
fn a_lost_packet_is_filled_with_the_tone() {
    for (pitch, min_snr) in [(false, 0.0), (true, 25.0)] {
        let mut jb = JitterBuffer::new(2);
        jb.set_drift_correction(false);
        jb.set_concealment(pitch);
        let mut out: Vec<f32> = Vec::new();
        for seq in 0..80u32 {
            if seq != 50 {
                jb.push(tone(seq, 32));
            }
            let mut buf = [0f32; 64];
            jb.read_stereo(&mut buf);
            out.extend(buf.iter().step_by(2));
        }
        // the delay is constant (nothing ran dry): find it from a packet before the loss
        let want = |n: usize| 0.8 * (std::f32::consts::TAU * 440.0 * n as f32 / 48_000.0).sin();
        let d = (0..400)
            .min_by_key(|&d| {
                ((0..64)
                    .map(|k| (out[1000 + k] - want(1000 + k - d)).abs())
                    .sum::<f32>()
                    * 1e6) as u64
            })
            .unwrap();
        let (mut sig, mut err) = (0f32, 0f32);
        for n in 50 * 32..51 * 32 {
            sig += want(n).powi(2);
            err += (out[n + d] - want(n)).powi(2);
        }
        let snr = 10.0 * (sig / err.max(1e-12)).log10();
        println!("pitch {pitch}: SNR {snr:.1} dB over the lost packet");
        if pitch {
            assert!(snr > min_snr, "SNR {snr:.1} dB");
        }
    }
}

/// The buffer runs dry for 10 ms in the middle of a tone: the tone goes on (no gap),
/// and the real sound comes back without a click.
#[test]
fn running_dry_keeps_the_sound_going() {
    let mut jb = JitterBuffer::new(2);
    jb.set_drift_correction(false);
    let mut out: Vec<f32> = Vec::new();
    let mut held = Vec::new();
    for seq in 0..60u32 {
        // packets 30..45 (10 ms) arrive late, all at once
        if (30..45).contains(&seq) {
            held.push(tone(seq, 32));
        } else {
            jb.push(tone(seq, 32));
        }
        if seq == 45 {
            held.drain(..).for_each(|f| jb.push(f));
        }
        let mut buf = [0f32; 64];
        jb.read_stereo(&mut buf);
        out.extend(buf.iter().step_by(2));
    }
    assert!(jb.stats().underruns >= 1, "{:?}", jb.stats());
    // no 1 ms stretch near silent once the tone has started
    let quiet = out[400..]
        .chunks(48)
        .filter(|w| w.iter().map(|x| x * x).sum::<f32>() / 48.0 < 0.01)
        .count();
    assert_eq!(quiet, 0, "the tone stopped for {quiet} ms");
    let step = out
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0f32, f32::max);
    assert!(step < 0.12, "click: step {step:.3}");
}

#[test]
fn running_dry_fades_out_and_back_in() {
    let mut jb = JitterBuffer::new(1);
    jb.set_drift_correction(false);
    let mut out = Vec::new();
    for seq in 0..30u32 {
        // the sender stalls for 6 packets in the middle of a loud tone
        if !(12..18).contains(&seq) {
            jb.push(tone(seq, 32));
        }
        let mut buf = [0f32; 64];
        jb.read_stereo(&mut buf);
        out.extend_from_slice(&buf);
    }
    assert!(jb.stats().underruns >= 1);
    let step = biggest_step(&out);
    assert!(step < 0.12, "click: step {step:.3}");
}

fn read(jb: &mut JitterBuffer, frames: usize) -> Vec<f32> {
    let mut out = vec![9.0; frames * 2];
    jb.read_stereo(&mut out);
    out.iter().step_by(2).copied().collect()
}

#[test]
fn waits_for_target_then_plays_in_order() {
    let mut jb = raw(JitterBuffer::new(2));
    jb.push(frame(10, 1.0));
    assert_eq!(read(&mut jb, 4), vec![0.0; 4], "not primed yet");
    jb.push(frame(11, 2.0));
    assert_eq!(read(&mut jb, 8), [vec![1.0; 4], vec![2.0; 4]].concat());
}

/// A WASAPI sender delivers 15 packets every 10 ms; we read 64 frames at a time.
/// Returns (underruns, skipped) over ~10 s.
fn bursty(target: u32) -> (u32, u32) {
    let mut jb = JitterBuffer::new(target);
    let mut seq = 0u32;
    let mut out = vec![0.0f32; 64 * 2];
    let packet = |seq: u32| {
        let mut f = Frame {
            seq,
            channels: 2,
            frames: 32,
            ..Frame::EMPTY
        };
        f.data[..64].fill(0.5);
        f
    };
    // time in frames: a burst of 480 frames every 480, reads of 64 every 64
    let (mut next_burst, mut next_read) = (0u64, 0u64);
    while next_read < 48_000 * 10 {
        if next_burst <= next_read {
            for _ in 0..15 {
                jb.push(packet(seq));
                seq += 1;
            }
            next_burst += 480;
        } else {
            jb.read_stereo(&mut out);
            next_read += 64;
        }
    }
    let st = jb.stats();
    (st.underruns, st.skipped)
}

#[test]
fn bridges_wasapi_bursts_with_a_burst_sized_target() {
    // what the averaged jitter suggested (~5): each burst overfills past 2×target+2,
    // packets get dropped, and the buffer runs dry before the next burst — every 10 ms
    let (under, _) = bursty(5);
    assert!(under >= 400, "{under}");
    // what auto now picks for a 9.3 ms spread: ceil((9.33 + 0.5) / 0.667) + 1 = 16
    assert_eq!(bursty(16), (0, 0));
}

/// Steady sender (one 32-frame packet per 32 frames read); the target moves up and down.
#[test]
fn target_changes_settle_without_sticking_the_pitch_correction() {
    let mut jb = JitterBuffer::new(4);
    let mut out = vec![0.0f32; 32 * 2];
    let mut seq = 0u32;
    let mut run = |jb: &mut JitterBuffer, packets: u32| {
        for _ in 0..packets {
            let mut f = Frame {
                seq,
                channels: 2,
                frames: 32,
                ..Frame::EMPTY
            };
            f.data[..64].fill(0.5);
            jb.push(f);
            seq += 1;
            jb.read_stereo(&mut out);
        }
    };
    run(&mut jb, 1500 * 5); // 5 s at target 4
    jb.set_target(12); // much bigger: one short refill, no long -1000 ppm crawl
    run(&mut jb, 1500 * 10);
    let up = jb.stats();
    assert!(up.drift_ppm.abs() < 300, "after raising: {up:?}");
    assert!((up.depth as i64 - 12).abs() <= 2, "after raising: {up:?}");
    jb.set_target(8); // coming down: the drift control removes the extra packets
    run(&mut jb, 1500 * 20);
    let down = jb.stats();
    assert!(down.drift_ppm.abs() < 300, "after lowering: {down:?}");
    assert!(
        (down.depth as i64 - 8).abs() <= 2,
        "after lowering: {down:?}"
    );
    assert!(down.underruns <= 1, "{down:?}");
}

/// Packets of sizes the settings never offered (48 from a 96 or 144 block, 60 from a
/// 480 one), read in blocks of 64: the sound comes out whole and in order, and the
/// buffer neither runs dry nor piles up.
#[test]
fn plays_packets_of_any_size() {
    for size in [48usize, 60, 63] {
        // (without the time-scaling: it reshapes the wave on purpose, which the ramp check would take for a fault)
        let mut jb = raw(JitterBuffer::new(4));
        let mut out = vec![0.0f32; 64 * 2];
        let (mut seq, mut made, mut read, mut last, mut started) =
            (0u32, 0usize, 0usize, 0.0f32, false);
        // a steady ramp, so that a frame out of place shows as a jump
        let ramp = |n: usize| (n + 1) as f32 * 1e-6;
        for _ in 0..3000 {
            // the sender is as far along as the reader (same clock)
            while made < read + 64 {
                let mut f = Frame {
                    seq,
                    channels: 2,
                    frames: size as u16,
                    ..Frame::EMPTY
                };
                for k in 0..size {
                    f.data[k * 2] = ramp(made + k);
                    f.data[k * 2 + 1] = ramp(made + k);
                }
                jb.push(f);
                seq += 1;
                made += size;
            }
            jb.read_stereo(&mut out);
            read += 64;
            for s in out.as_chunks::<2>().0 {
                if started {
                    let step = s[0] - last;
                    // (the clock-drift correction stretches a step a little; a frame out of
                    // place would be a jump of a whole packet: 48e-6 and more, or backwards)
                    assert!(
                        (0.0..3e-6).contains(&step),
                        "size {size}: a jump of {step} after {read} frames"
                    );
                }
                if s[0] != 0.0 {
                    started = true;
                }
                last = s[0];
            }
        }
        let st = jb.stats();
        assert!(started, "size {size}: played");
        assert!(
            st.underruns <= 1 && st.late == 0 && st.concealed == 0,
            "size {size}: {st:?}"
        );
        assert!((st.depth as i64 - 4).abs() <= 2, "size {size}: {st:?}");
    }
}

#[test]
fn follows_a_sender_that_restarted_its_stream() {
    let mut jb = raw(JitterBuffer::new(2));
    for seq in 5000..5010 {
        jb.push(frame(seq, 1.0));
    }
    assert_eq!(read(&mut jb, 8), vec![1.0; 8]);
    // the sender changed its audio settings: numbering starts over far behind (at 0
    // up to 0.11; a quarter of the way round behind since)
    for seq in 0..4 {
        jb.push(frame(seq, 2.0));
    }
    assert_eq!(read(&mut jb, 8), vec![2.0; 8], "plays the new stream");
    assert_eq!(jb.stats().late, 0);
}

#[test]
fn a_very_late_packet_is_not_a_new_stream() {
    let mut jb = raw(JitterBuffer::new(2));
    for seq in 5000..5010 {
        jb.push(frame(seq, 1.0));
    }
    assert_eq!(read(&mut jb, 8), vec![1.0; 8]);
    // 300 packets late (100 ms at 16 frames): goes, and what waits is kept
    jb.push(frame(4702, 2.0));
    assert_eq!(jb.stats().late, 1);
    assert_eq!(read(&mut jb, 8), vec![1.0; 8], "goes on with the stream");
}

/// One packet far behind (more than `RESTART_BEHIND`), and one of the first numbers
/// (as an old sender's stream starts) come late: the stream goes on with what waits.
#[test]
fn one_packet_far_behind_is_not_a_new_stream() {
    for late in [3_000u32, 10] {
        let mut jb = raw(JitterBuffer::new(2));
        for first in (4_600..5_000).step_by(4) {
            for seq in first..first + 4 {
                jb.push(frame(seq, 1.0));
            }
            assert_eq!(read(&mut jb, 16), vec![1.0; 16]);
        }
        jb.push(frame(5_000, 1.0));
        jb.push(frame(late, 2.0));
        for seq in 5_001..5_004 {
            jb.push(frame(seq, 1.0));
        }
        assert_eq!(
            read(&mut jb, 16),
            vec![1.0; 16],
            "packet {late}: what waited plays"
        );
        assert_eq!(jb.stats().late, 1);
    }
}

/// A new stream of a sender since 0.12 (a quarter of the way round behind) is followed at
/// its first packet.
#[test]
fn a_new_stream_far_round_is_followed_at_once() {
    let mut jb = raw(JitterBuffer::new(1));
    for seq in 5000..5004 {
        jb.push(frame(seq, 1.0));
    }
    assert_eq!(read(&mut jb, 8), vec![1.0; 8]);
    jb.push(frame(5000u32.wrapping_sub(1 << 30), 2.0));
    assert_eq!(read(&mut jb, 4), vec![2.0; 4]);
}

#[test]
fn follows_an_old_sender_that_restarted_soon() {
    let mut jb = raw(JitterBuffer::new(2));
    for first in (0..400).step_by(4) {
        for seq in first..first + 4 {
            jb.push(frame(seq, 1.0));
        }
        assert_eq!(read(&mut jb, 16), vec![1.0; 16]);
    }
    // up to 0.11 a new stream starts at 0, here 400 behind (a stream of about a second)
    for seq in 0..4 {
        jb.push(frame(seq, 2.0));
    }
    assert_eq!(read(&mut jb, 8), vec![2.0; 8], "plays the new stream");
    assert_eq!(jb.stats().late, 0);
}

#[test]
fn drops_no_more_than_waits() {
    let mut jb = raw(JitterBuffer::new(2));
    jb.push(frame(0, 1.0));
    jb.push(frame(1, 1.0));
    let (mut next, mut buffered) = (0u32, 2u32);
    jb.drop_oldest(&mut next, &mut buffered, 33);
    assert_eq!((next, buffered), (2, 0));
    assert_eq!(jb.stats().skipped, 2);
}

#[test]
fn reorders() {
    let mut jb = JitterBuffer::new(3);
    jb.push(frame(0, 1.0));
    jb.push(frame(2, 3.0));
    jb.push(frame(1, 2.0));
    assert_eq!(
        read(&mut jb, 12),
        [vec![1.0; 4], vec![2.0; 4], vec![3.0; 4]].concat()
    );
}

#[test]
fn conceals_loss_with_decaying_repeat() {
    let mut jb = raw(JitterBuffer::new(1));
    jb.push(frame(0, 1.0));
    jb.push(frame(2, 3.0)); // 1 is lost
    assert_eq!(
        read(&mut jb, 12),
        [vec![1.0; 4], vec![0.5; 4], vec![3.0; 4]].concat()
    );
    assert_eq!(jb.stats().concealed, 1);
}

#[test]
fn drops_late_packets_and_counts_underruns() {
    let mut jb = raw(JitterBuffer::new(1));
    jb.push(frame(5, 1.0));
    read(&mut jb, 4);
    jb.push(frame(4, 9.0)); // already played past it
    assert_eq!(jb.stats().late, 1);
    assert_eq!(read(&mut jb, 4), vec![0.0; 4]);
    assert_eq!(jb.stats().underruns, 1);
}

#[test]
fn skips_when_far_over_target() {
    let mut jb = raw(JitterBuffer::new(1));
    for s in 0..8 {
        jb.push(frame(s, s as f32));
    }
    read(&mut jb, 4);
    assert!(jb.stats().skipped > 0);
    assert!(jb.stats().depth <= 4);
}

/// Far over the target with real sound: nothing is dropped, the extra is played faster
/// (periods folded) until the delay is back, without a click.
#[test]
fn catches_up_by_playing_faster() {
    let mut jb = JitterBuffer::new(3);
    jb.set_drift_correction(false);
    let mut out: Vec<f32> = Vec::new();
    let mut buf = [0f32; 128]; // 64 frames a read, two packets
    let mut seq = 0u32;
    let mut feed = |jb: &mut JitterBuffer, n: u32| {
        for _ in 0..n {
            jb.push(tone(seq, 32));
            seq += 1;
        }
    };
    for _ in 0..40 {
        feed(&mut jb, 2);
        jb.read_stereo(&mut buf);
        out.extend(buf.iter().step_by(2));
    }
    feed(&mut jb, 30); // a stall's worth lands at once (20 ms)
    for _ in 0..300 {
        feed(&mut jb, 2);
        jb.read_stereo(&mut buf);
        out.extend(buf.iter().step_by(2));
    }
    let st = jb.stats();
    assert_eq!(st.skipped, 0, "{st:?}");
    assert!(st.scaled >= 2, "{st:?}");
    assert!(st.depth <= 3 * 2 + 2, "the delay came back: {st:?}");
    let step = out
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0f32, f32::max);
    assert!(step < 0.12, "click: step {step:.3}");
}

/// Short hits 10 ms apart with silence between (a hi-hat, a snare roll), `pf` frames a
/// mono packet: 0.9 at the attack, gone within 4 ms.
fn hits(seq: u32, pf: usize) -> Frame {
    let mut f = Frame {
        seq,
        channels: 1,
        frames: pf as u16,
        ..Frame::EMPTY
    };
    for (k, v) in f.data[..pf].iter_mut().enumerate() {
        let n = seq as usize * pf + k;
        let t = n % 480;
        if t < 200 {
            // (a noise burst: the sign from the frame's number)
            let sign = if (n.wrapping_mul(2_654_435_761) >> 7) & 1 == 0 || t == 0 {
                1.0
            } else {
                -1.0
            };
            *v = 0.9 * (-(t as f32) / 50.0).exp() * sign;
        }
    }
    f
}

#[test]
fn a_hit_where_the_fold_fades_is_seen() {
    let stretch = |at: Option<usize>, level: f32| -> Vec<f32> {
        let mut d = vec![0f32; 2 * 400];
        for i in 0..400 {
            // a steady hiss, and a hit at `at`
            let hiss = level * (((i * 7919) % 13) as f32 / 6.5 - 1.0);
            let hit = at.map_or(0.0, |a| {
                if i >= a {
                    0.5 * (-((i - a) as f32) / 40.0).exp()
                } else {
                    0.0
                }
            });
            d[2 * i] = hiss + hit;
            d[2 * i + 1] = hiss + hit;
        }
        d
    };
    let lag = 160;
    assert!(!onset_lost(&stretch(None, 0.0), lag), "silence");
    assert!(!onset_lost(&stretch(None, 0.1), lag), "a steady hiss");
    assert!(
        onset_lost(&stretch(Some(150), 0.0), lag),
        "the end of the first period"
    );
    assert!(
        onset_lost(&stretch(Some(165), 0.01), lag),
        "the start of the second"
    );
    assert!(
        onset_lost(&stretch(Some(100), 0.01), lag),
        "the middle of the first"
    );
    assert!(
        !onset_lost(&stretch(Some(300), 0.01), lag),
        "the end of the second: kept"
    );
    assert!(
        !onset_lost(&stretch(Some(330), 0.01), lag),
        "past the two periods"
    );
    // a tone has no hit in it
    let mut tone = vec![0f32; 800];
    for i in 0..400 {
        let v = 0.4 * (std::f32::consts::TAU * 300.0 * i as f32 / 48_000.0).sin();
        tone[2 * i] = v;
        tone[2 * i + 1] = v;
    }
    assert!(!onset_lost(&tone, lag), "a tone");
}

/// Catching up through hits: the delay still comes back, and no hit is faded down or
/// lost on the way (folding wherever the stretch began took some down to nothing).
#[test]
fn catching_up_leaves_the_hits_whole() {
    let mut jb = JitterBuffer::new(3);
    jb.set_drift_correction(false);
    let mut out: Vec<f32> = Vec::new();
    let mut buf = [0f32; 128];
    let mut seq = 0u32;
    let mut feed = |jb: &mut JitterBuffer, n: u32| {
        for _ in 0..n {
            jb.push(hits(seq, 32));
            seq += 1;
        }
    };
    for _ in 0..40 {
        feed(&mut jb, 2);
        jb.read_stereo(&mut buf);
        out.extend(buf.iter().step_by(2));
    }
    // (three times over: the folds land at many places between the hits)
    for _ in 0..3 {
        feed(&mut jb, 30);
        for _ in 0..600 {
            feed(&mut jb, 2);
            jb.read_stereo(&mut buf);
            out.extend(buf.iter().step_by(2));
        }
    }
    let st = jb.stats();
    assert_eq!(st.skipped, 0, "{st:?}");
    assert!(st.scaled >= 6, "{st:?}");
    assert!(st.depth <= 3 * 2 + 2, "the delay came back: {st:?}");
    // every hit that went in comes out at its level: the attacks, each the loudest
    // frame within 5 ms of itself
    let mut attacks = Vec::new();
    let mut i = 0;
    while i < out.len() {
        if out[i].abs() > 0.3 {
            let end = (i + 240).min(out.len());
            let peak = out[i..end].iter().fold(0f32, |m, v| m.max(v.abs()));
            attacks.push(peak);
            i = end;
        } else {
            i += 1;
        }
    }
    let played = out.len() / 480;
    assert!(
        attacks.len() + 2 >= played,
        "{} hits of about {played} came out",
        attacks.len()
    );
    let weakest = attacks.iter().fold(1f32, |m, &v| m.min(v));
    assert!(weakest > 0.8, "a hit came out at {weakest:.2} of 0.9");
}

/// The delay (ms, one figure per 100 ms from 20 s on) of a ramp sent through the buffer
/// from a sound card `ppm` off ours: 64-frame buffers on both sides, a wired link, the
/// arrival times told or not. And the underruns.
fn delay_under_drift(ppm: f64, timed: bool) -> (Vec<f64>, u32) {
    const LAP: usize = 1 << 20;
    let fs = 48_000.0f64;
    let fs_send = fs * (1.0 + ppm * 1e-6);
    let mut jb = JitterBuffer::new(4);
    jb.set_target_f(5.5);
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    let mut flying: std::collections::VecDeque<(f64, u32)> = Default::default();
    let (mut seq, mut block) = (0u32, 0u64);
    let mut buf = [0f32; 128];
    let (mut out, mut acc, mut n) = (Vec::new(), 0f64, 0u32);
    for r in 0..(60.0 * fs / 64.0) as u64 {
        let now = r as f64 * 64.0 / fs;
        // the sender's buffers up to now, two packets each, ~1 ms on the way
        while (block + 1) as f64 * 64.0 / fs_send <= now {
            let leaves = (block + 1) as f64 * 64.0 / fs_send + rnd() * 0.0002;
            for _ in 0..2 {
                flying.push_back((leaves + 0.001 + rnd() * 0.0003, seq));
                seq += 1;
            }
            block += 1;
        }
        while flying.front().is_some_and(|&(t, _)| t <= now) {
            let (t, s) = flying.pop_front().unwrap();
            let mut f = Frame {
                seq: s,
                channels: 1,
                frames: 32,
                ..Frame::EMPTY
            };
            for (k, v) in f.data[..32].iter_mut().enumerate() {
                *v = ((s as usize * 32 + k) % LAP) as f32 / LAP as f32;
            }
            if timed {
                jb.push_at(f, (t * 1e6) as u64 + 1);
            } else {
                jb.push(f);
            }
        }
        if timed {
            jb.set_clock((now * 1e6) as u64 + 1);
        }
        jb.read_stereo(&mut buf);
        let v = buf[64] as f64 * LAP as f64;
        let played = now + 32.0 / fs;
        if v > 256.0 && v < LAP as f64 - 256.0 {
            let idx = v + ((played * fs_send - v) / LAP as f64).round() * LAP as f64;
            acc += (played - idx / fs_send) * 1000.0;
            n += 1;
        }
        if (r + 1) % 75 == 0 {
            if now > 20.0 && n > 0 {
                out.push(acc / n as f64);
            }
            (acc, n) = (0.0, 0);
        }
    }
    (out, jb.stats().underruns)
}

fn deviation(v: &[f64]) -> f64 {
    let mean = v.iter().sum::<f64>() / v.len() as f64;
    (v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / v.len() as f64).sqrt()
}

/// Two sound cards a little apart (as they are): counted in packets alone the delay
/// swings slowly, by a delivery; with the arrival times it stays put far better, at
/// the same delay, and nothing runs dry either way.
#[test]
fn arrival_times_keep_the_delay_steady() {
    let (mut plain_all, mut timed_all) = (0.0, 0.0);
    for ppm in [20.0, 60.0, -60.0] {
        let (plain, dry_plain) = delay_under_drift(ppm, false);
        let (timed, dry_timed) = delay_under_drift(ppm, true);
        assert_eq!((dry_plain, dry_timed), (0, 0), "{ppm} ppm");
        let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
        assert!(
            (mean(&plain) - mean(&timed)).abs() < 0.5,
            "{ppm} ppm: the same delay on average: {:.2} and {:.2} ms",
            mean(&plain),
            mean(&timed)
        );
        plain_all += deviation(&plain);
        timed_all += deviation(&timed);
    }
    assert!(
        timed_all < 0.7 * plain_all,
        "the delay's deviation, three cases summed: {plain_all:.3} ms in packets, {timed_all:.3} ms timed"
    );
}

/// What the sender has captured since its last delivery: none while the arrivals are
/// not told, half a gap either way while they come evenly, and no more than three
/// gaps' worth when the link stops. A late packet or a copy does not move it.
#[test]
fn what_is_on_its_way_is_counted_within_bounds() {
    let mut jb = JitterBuffer::new(4);
    for s in 0..10 {
        jb.push(tone(s, 32));
    }
    jb.set_clock(5_000);
    assert_eq!(jb.ahead(), 0.0, "arrivals not told");
    // deliveries of two packets every 1333 µs
    let mut jb = JitterBuffer::new(4);
    let mut t = 1_000u64;
    for d in 0..600u32 {
        jb.push_at(tone(2 * d, 32), t);
        jb.push_at(tone(2 * d + 1, 32), t + 20);
        t += 1333;
    }
    let last = t - 1333;
    jb.set_clock(last + 20);
    assert!(
        (jb.ahead() + 1.0).abs() < 0.1,
        "just arrived: {}",
        jb.ahead()
    );
    jb.set_clock(last + 1333);
    assert!(
        (jb.ahead() - 1.0).abs() < 0.1,
        "the next is due: {}",
        jb.ahead()
    );
    jb.set_clock(last + 500_000);
    assert!(jb.ahead() <= 5.1, "the link stopped: {}", jb.ahead());
    // a copy of an old packet, arriving now, is not a delivery
    let before = jb.ahead();
    jb.push_at(tone(3, 32), last + 400_000);
    assert_eq!(jb.ahead(), before);
}

/// How often the sender's sound comes, as its packets arrive: a block of four packets
/// every 5.3 ms is one delivery each 5.3 ms (not a packet each 1.3 ms); unknown until
/// told when they came.
#[test]
fn the_senders_deliveries_are_told() {
    let mut jb = JitterBuffer::new(4);
    for s in 0..10 {
        jb.push(tone(s, 64));
    }
    assert_eq!(jb.stats().delivery_us, 0, "arrivals not told");
    let mut jb = JitterBuffer::new(8);
    let mut t = 1_000u64;
    for d in 0..400u32 {
        for k in 0..4 {
            jb.push_at(tone(4 * d + k, 64), t + 15 * k as u64);
        }
        t += 5_333;
    }
    let got = jb.stats().delivery_us;
    assert!(
        (5_300..=5_366).contains(&got),
        "a block of 256 frames: {got} µs"
    );
}

#[test]
fn converts_44k1_to_48k_cleanly() {
    // 1 kHz sine recorded at 44.1 kHz, played back at 48 kHz
    let (src_sr, dst_sr, f) = (44_100.0f64, 48_000.0f64, 1000.0f64);
    let mut jb = JitterBuffer::new(20); // all 40 packets fit without skip-ahead
    jb.set_drift_correction(false);
    jb.set_base_ratio(src_sr / dst_sr);
    let pf = 32usize;
    let mut n = 0usize;
    let mut push = |jb: &mut JitterBuffer, seq: u32| {
        let mut fr = Frame {
            seq,
            channels: 1,
            frames: pf as u16,
            ..Frame::EMPTY
        };
        for (k, v) in fr.data[..pf].iter_mut().enumerate() {
            *v = (std::f64::consts::TAU * f * (n + k) as f64 / src_sr).sin() as f32;
        }
        n += pf;
        jb.push(fr);
    };
    for s in 0..40 {
        push(&mut jb, s);
    }
    let mut out = vec![0.0; 2 * 1000];
    jb.read_stereo(&mut out);
    // compare with the ideal 1 kHz sine at 48 kHz (same phase origin)
    let mut err = 0.0f64;
    let mut sig = 0.0f64;
    for (k, s) in out.iter().step_by(2).enumerate() {
        let ideal = (std::f64::consts::TAU * f * k as f64 / dst_sr).sin();
        err += (*s as f64 - ideal).powi(2);
        sig += ideal * ideal;
    }
    let snr_db = 10.0 * (sig / err).log10();
    assert!(snr_db > 60.0, "SNR {snr_db:.1} dB");
}

/// The clocks a little apart (the read position slides between samples): a high tone
/// comes out as it went in, at a steady level.
#[test]
fn a_high_tone_survives_the_drift_correction() {
    let (sr, f, ratio) = (48_000.0f64, 12_000.0f64, 1.0002f64);
    let mut jb = JitterBuffer::new(4);
    jb.set_drift_correction(false);
    jb.set_base_ratio(ratio);
    let (mut n, mut seq) = (0usize, 0u32);
    let mut out: Vec<f64> = Vec::new();
    let mut buf = [0f32; 128];
    while out.len() < 48_000 {
        while (n as f64) < (out.len() + 64) as f64 * ratio + 192.0 {
            let mut fr = Frame {
                seq,
                channels: 1,
                frames: 32,
                ..Frame::EMPTY
            };
            for (k, v) in fr.data[..32].iter_mut().enumerate() {
                *v = (0.5 * (std::f64::consts::TAU * f * (n + k) as f64 / sr).sin()) as f32;
            }
            n += 32;
            seq += 1;
            jb.push(fr);
        }
        jb.read_stereo(&mut buf);
        out.extend(buf.iter().step_by(2).map(|&s| s as f64));
    }
    // level over 10 ms stretches (at 12 kHz: 4 samples a cycle, so sum of squares)
    let levels: Vec<f64> = out[4800..]
        .as_chunks::<480>()
        .0
        .iter()
        .map(|c| (c.iter().map(|v| v * v).sum::<f64>() / 240.0).sqrt())
        .collect();
    let (lo, hi) = levels
        .iter()
        .fold((f64::MAX, 0f64), |(lo, hi), &v| (lo.min(v), hi.max(v)));
    assert!(
        (lo - 0.5).abs() < 0.005 && (hi - 0.5).abs() < 0.005,
        "level {lo:.4}..{hi:.4}"
    );
}

/// A sender at 192 kHz to our 44.1 (4.35 times) and the other way round: its tone plays
/// at its pitch, and the buffer keeps up with what comes (at most 4 times, read a quarter
/// too slow, it filled up and was cut short, or ran dry).
#[test]
fn the_furthest_rates_apart_play_at_their_pitch() {
    for (src, dst) in [(192_000.0f64, 44_100.0f64), (44_100.0, 192_000.0)] {
        let ratio = src / dst;
        super::prepare_ratio(ratio);
        let mut jb = JitterBuffer::new(6);
        jb.set_base_ratio(ratio);
        let (pf, block, tone) = (64usize, 64usize, 1_000.0f64);
        let (mut n, mut seq) = (0usize, 0u32);
        let mut out: Vec<f64> = Vec::new();
        let mut buf = vec![0f32; block * 2];
        let blocks = (6.0 * dst / block as f64) as usize;
        for _ in 0..blocks {
            // what the sender has captured by the end of this read, the target ahead
            let due = ((out.len() + block) as f64 * ratio) as usize + 6 * pf;
            while n < due {
                let mut fr = Frame {
                    seq,
                    channels: 1,
                    frames: pf as u16,
                    ..Frame::EMPTY
                };
                for (k, v) in fr.data[..pf].iter_mut().enumerate() {
                    *v = (0.5 * (std::f64::consts::TAU * tone * (n + k) as f64 / src).sin()) as f32;
                }
                n += pf;
                seq += 1;
                jb.push(fr);
            }
            jb.read_stereo(&mut buf);
            out.extend(buf.iter().step_by(2).map(|&s| s as f64));
        }
        // the last 4 s: rising zero crossings a second
        let tail = &out[out.len() - (4.0 * dst) as usize..];
        let ups = tail
            .windows(2)
            .filter(|w| w[0] < 0.0 && w[1] >= 0.0)
            .count();
        let heard = ups as f64 / 4.0;
        assert!(
            (heard - tone).abs() < 2.0,
            "{src} Hz to {dst}: a {tone} Hz tone came out at {heard} Hz"
        );
        let st = jb.stats();
        assert_eq!(st.skipped, 0, "{src} Hz to {dst}: cut short");
    }
}

#[test]
fn handles_sequence_wraparound() {
    let mut jb = JitterBuffer::new(2);
    jb.push(frame(u32::MAX, 1.0));
    jb.push(frame(0, 2.0));
    assert_eq!(read(&mut jb, 8), [vec![1.0; 4], vec![2.0; 4]].concat());
}

/// The sender's clock runs `ppm` fast (negative = slow). Plays `secs` of audio with
/// 32-frame packets and 64-frame output callbacks.
fn simulate_drift(ppm: f64, secs: f64, correct: bool) -> JitterStats {
    let (sr, pf, block) = (48_000.0, 32usize, 64usize);
    let mut jb = JitterBuffer::new(3);
    jb.set_drift_correction(correct);
    let mut out = vec![0.0; block * 2];
    let (mut sent, mut t_send, mut t_play) = (0u32, 0.0f64, 0.0f64);
    let packet_s = pf as f64 / sr / (1.0 + ppm * 1e-6);
    while t_play < secs {
        while t_send <= t_play {
            let mut f = Frame {
                seq: sent,
                channels: 1,
                frames: pf as u16,
                ..Frame::EMPTY
            };
            f.data[..pf].fill(0.25);
            jb.push(f);
            sent += 1;
            t_send += packet_s;
        }
        jb.read_stereo(&mut out);
        t_play += block as f64 / sr;
    }
    jb.stats()
}

#[test]
fn drift_correction_holds_the_buffer_at_target() {
    for ppm in [300.0, -300.0] {
        let st = simulate_drift(ppm, 120.0, true);
        assert_eq!(st.skipped, 0, "{ppm} ppm: {st:?}");
        assert!(st.underruns <= 1, "{ppm} ppm: {st:?}");
        assert!((1..=6).contains(&st.depth), "{ppm} ppm: {st:?}");
        assert_eq!(
            st.drift_ppm.signum(),
            (ppm as i32).signum(),
            "{ppm} ppm: {st:?}"
        );
    }
}

#[test]
fn small_or_no_drift_stays_stable() {
    for ppm in [0.0, 50.0, -50.0] {
        let st = simulate_drift(ppm, 300.0, true);
        assert_eq!(st.skipped, 0, "{ppm} ppm: {st:?}");
        assert!(st.underruns <= 1, "{ppm} ppm: {st:?}");
        assert!(st.drift_ppm.abs() <= 300, "{ppm} ppm: {st:?}");
    }
    // without drift the controller only nudges the fill into its dead band
    assert!(
        simulate_drift(0.0, 60.0, true).drift_ppm.abs() <= 20,
        "barely any correction without drift"
    );
}

#[test]
fn without_correction_drift_causes_glitches() {
    // sanity check for the test above: the same scenario does go wrong uncorrected
    let fast = simulate_drift(300.0, 120.0, false);
    let slow = simulate_drift(-300.0, 120.0, false);
    assert!(fast.skipped + fast.scaled > 0, "{fast:?}");
    assert!(slow.underruns > 1, "{slow:?}");
}

#[test]
fn interpolation_is_smooth_across_packets() {
    // a ramp split into packets must come out monotonic while resampling
    let mut jb = JitterBuffer::new(12); // high target: no skip-ahead in this test
    jb.ratio = 1.0007;
    jb.drift = false;
    for p in 0..20u32 {
        let mut f = Frame {
            seq: p,
            channels: 1,
            frames: 32,
            ..Frame::EMPTY
        };
        for (i, v) in f.data[..32].iter_mut().enumerate() {
            *v = (p * 32 + i as u32) as f32;
        }
        jb.push(f);
    }
    let mut out = vec![0.0; 2 * 500];
    jb.read_stereo(&mut out);
    let l: Vec<f32> = out.iter().step_by(2).copied().collect();
    assert!(
        l.windows(2).all(|w| w[1] > w[0] && w[1] - w[0] < 1.01),
        "not smooth"
    );
}

/// Two USB devices on one LAN: 64-frame packets sent and 64-frame
/// blocks read, each side's clock ticks unevenly as the logs show (0.7..2.3 ms between
/// callbacks), and one stall of `stall` frames at the sender after 5 s.
fn lan_pair(target: f64, stall: u64, seed: u64) -> (u32, u32, u32) {
    let mut jb = JitterBuffer::new(3);
    jb.set_target_f(target);
    let mut s = seed;
    let mut rnd = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        (s >> 11) as f64 / (1u64 << 53) as f64
    };
    let packet = |seq: u32| {
        let mut f = Frame {
            seq,
            channels: 2,
            frames: 64,
            ..Frame::EMPTY
        };
        f.data[..128].fill(0.5);
        f
    };
    // events in time order, time in frames (as f64)
    let (mut seq, mut k_send, mut k_read) = (0u32, 0u64, 0u64);
    let jitter = 28.0; // frames either way: 0.75..1.9 ms between callbacks
    let mut next_send = 0.0f64;
    let mut next_read = 96.0f64;
    let mut out = vec![0.0f32; 128];
    let mut before = 0;
    let end = 48_000.0 * 15.0;
    while next_read < end {
        if next_send <= next_read {
            let stalled = stall > 0
                && (next_send >= 48_000.0 * 5.0)
                && (next_send < 48_000.0 * 5.0 + stall as f64);
            if !stalled {
                // what was held back during the stall leaves together
                while (seq as u64) <= k_send {
                    jb.push(packet(seq));
                    seq += 1;
                }
            }
            k_send += 1;
            next_send = k_send as f64 * 64.0 + (rnd() * 2.0 - 1.0) * jitter;
        } else {
            if next_read >= 48_000.0 * 4.9 && before == 0 {
                before = jb.stats().underruns + 1;
            }
            jb.read_stereo(&mut out);
            k_read += 1;
            next_read = 96.0 + k_read as f64 * 64.0 + (rnd() * 2.0 - 1.0) * jitter;
        }
    }
    let st = jb.stats();
    (before.saturating_sub(1), st.underruns, st.skipped)
}

/// Two USB interfaces on one LAN at the smallest buffers: the uneven callbacks alone
/// never run the buffer dry, and a stall at the sender costs one gap, not a row of them
/// (the buffer starts again at half its target after one: this is what that must not
/// turn into).
#[test]
fn a_lan_pair_with_uneven_callbacks_does_not_run_dry() {
    for target in [2.75, 3.0, 4.0] {
        for seed in [1u64, 7, 99, 12345] {
            let seed = seed.wrapping_mul(0x9E3779B97F4A7C15);
            let (_, steady, _) = lan_pair(target, 0, seed);
            assert_eq!(steady, 0, "target {target}: ran dry with nothing wrong");
            for stall in [144u64, 240, 480, 1440] {
                let (before, total, _) = lan_pair(target, stall, seed);
                assert!(
                    before == 0 && total <= 1,
                    "target {target}, a stall of {stall} frames: {total} gaps"
                );
            }
        }
    }
}

/// A peer at 96 kHz to our 48: a 40 kHz tone (beyond what 48 kHz can carry) is filtered
/// out, not folded down to 8 kHz; a 10 kHz one comes through at its level.
#[test]
fn a_faster_sender_s_highs_do_not_fold_down() {
    let level = |f: f64| {
        let (src_sr, ratio) = (96_000.0f64, 2.0f64);
        super::prepare_ratio(ratio);
        let mut jb = JitterBuffer::new(4);
        jb.set_drift_correction(false);
        jb.set_base_ratio(ratio);
        let (mut n, mut seq) = (0usize, 0u32);
        let mut out: Vec<f64> = Vec::new();
        let mut buf = [0f32; 128];
        while out.len() < 9_600 {
            while (n as f64) < (out.len() + 64) as f64 * ratio + 192.0 {
                let mut fr = Frame {
                    seq,
                    channels: 1,
                    frames: 32,
                    ..Frame::EMPTY
                };
                for (k, v) in fr.data[..32].iter_mut().enumerate() {
                    *v = (0.5 * (std::f64::consts::TAU * f * (n + k) as f64 / src_sr).sin()) as f32;
                }
                n += 32;
                seq += 1;
                jb.push(fr);
            }
            jb.read_stereo(&mut buf);
            out.extend(buf.iter().step_by(2).map(|&s| s as f64));
        }
        let tail = &out[2_400..];
        (tail.iter().map(|v| v * v).sum::<f64>() / tail.len() as f64).sqrt()
    };
    let db = |v: f64| 20.0 * (v / (0.5 / 2f64.sqrt())).log10();
    let folded = db(level(40_000.0));
    assert!(folded < -60.0, "40 kHz folded down at {folded:.1} dB");
    let kept = db(level(10_000.0));
    assert!(kept.abs() < 0.5, "10 kHz at {kept:.2} dB");
}

/// What a wired link delivers, read through the buffer: 64-frame packets, our reads of 64,
/// the arrival times told, the sender `offset_ms` into our read cycle. The packets carry a
/// ramp, so each read says when what it plays was captured. At `gap.0` s nothing arrives
/// for `gap.1` s: lost (`gap.2`) or held up and then all at once.
struct Link {
    /// per read: ms from capture to the read (NaN: not real sound in one piece)
    delay: Vec<f64>,
    /// per read: frame of the read at which a packet starts (from the ramp)
    phase: Vec<u32>,
    /// ms from the link's coming back to the sound from the gap on being played
    back_ms: f64,
}

fn link(target: f64, offset_ms: f64, gap: Option<(f64, f64, bool)>, secs: f64) -> Link {
    const FS: f64 = 48_000.0;
    const LAP: f64 = (1u64 << 20) as f64;
    let mut jb = JitterBuffer::new(4);
    jb.set_target_f(target);
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    let mut rnd = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x >> 11) as f64 / (1u64 << 53) as f64
    };
    let (mut seq, mut flying) = (0u32, Vec::<(f64, u32)>::new());
    let mut gap_first = u64::MAX;
    let mut out = Link {
        delay: Vec::new(),
        phase: Vec::new(),
        back_ms: f64::NAN,
    };
    let mut buf = [0f32; 128];
    // (made-up sound repeats what played before: real sound only ever moves on)
    let mut last = 0f64;
    for r in 0..(secs * FS / 64.0) as u64 {
        let now = r as f64 * 64.0 / FS;
        loop {
            let leaves = (seq as f64 + 1.0) * 64.0 / FS + offset_ms / 1000.0;
            if leaves > now {
                break;
            }
            let mut at = leaves + 0.001 + 0.0003 * rnd();
            if let Some((from, len, lost)) = gap {
                if (from..from + len).contains(&leaves) {
                    gap_first = gap_first.min(seq as u64 * 64);
                    if lost {
                        seq += 1;
                        continue;
                    }
                    at = at.max(from + len + 0.001);
                }
            }
            flying.push((at, seq));
            seq += 1;
        }
        flying.sort_by(|a, b| a.0.total_cmp(&b.0));
        while flying.first().is_some_and(|a| a.0 <= now) {
            let (at, s) = flying.remove(0);
            let mut f = Frame {
                seq: s,
                channels: 1,
                frames: 64,
                ..Frame::EMPTY
            };
            for (k, v) in f.data[..64].iter_mut().enumerate() {
                *v = ((s as u64 * 64 + k as u64) % (1 << 20)) as f32 / LAP as f32;
            }
            jb.push_at(f, (at * 1e6) as u64 + 1);
        }
        jb.set_clock((now * 1e6) as u64 + 1);
        jb.read_stereo(&mut buf);
        let v0 = buf[0] as f64 * LAP;
        let idx = v0 + ((now * FS - v0) / LAP).round() * LAP;
        if let Some((from, len, _)) = gap {
            if out.back_ms.is_nan() && now > from && v0 > 256.0 && idx as u64 >= gap_first {
                out.back_ms = (now - from - len) * 1000.0;
            }
        }
        let whole = ((buf[126] - buf[0]) as f64 * LAP - 63.0).abs() < 0.5;
        let fine = whole && v0 > 256.0 && v0 < LAP - 256.0 && idx > last;
        if fine {
            last = idx;
        }
        out.delay.push(if fine {
            (now - idx / FS) * 1000.0
        } else {
            f64::NAN
        });
        out.phase.push((64 - (idx as u64 % 64) as u32) % 64);
    }
    out
}

/// The mean delay over reads `from`..`to` seconds (real sound only).
fn mean_delay(l: &Link, from: f64, to: f64) -> f64 {
    let at = |s: f64| (s * 750.0) as usize;
    let d: Vec<f64> = l.delay[at(from)..at(to)]
        .iter()
        .copied()
        .filter(|d| !d.is_nan())
        .collect();
    d.iter().sum::<f64>() / d.len() as f64
}

/// Packets lost while the buffer was dry are skipped, not stood in for after the ones
/// that came behind them: the sound is back with the link, the delay where it was.
#[test]
fn packets_lost_while_dry_are_skipped() {
    let l = link(3.25, 0.6, Some((3.0, 0.03, true)), 6.0);
    let before = mean_delay(&l, 2.0, 3.0);
    assert!(
        l.back_ms < 12.0,
        "sound back {:.1} ms after the link",
        l.back_ms
    );
    let worst = l.delay[(3.0 * 750.0) as usize..]
        .iter()
        .copied()
        .filter(|d| !d.is_nan())
        .fold(0.0, f64::max);
    assert!(
        worst < before + 1.5,
        "delay up to {worst:.2} ms, {before:.2} before"
    );
    let after = mean_delay(&l, 4.0, 6.0);
    assert!(
        (after - before).abs() < 0.7,
        "{before:.2} ms before, {after:.2} after"
    );
}

/// After a stall, what was held up is caught up with down to the fill held before (not
/// to the target's whole packets, from where the drift control took off the rest for
/// seconds and then undershot): within a second the delay is back where it was, and stays.
#[test]
fn after_a_stall_the_fill_is_back_where_it_was() {
    let l = link(3.25, 0.6, Some((3.0, 0.03, false)), 12.0);
    let before = mean_delay(&l, 2.0, 3.0);
    assert!(
        l.back_ms < 8.0,
        "sound back {:.1} ms after the link",
        l.back_ms
    );
    for (from, to) in [(4.0, 5.0), (6.0, 8.0), (10.0, 12.0)] {
        let d = mean_delay(&l, from, to);
        assert!(
            (d - before).abs() < 0.7,
            "{from}-{to} s: {d:.2} ms, {before:.2} before"
        );
    }
}

/// Once the fill is steady, packets that start far into our reads are moved to the front
/// (a period folded away): the same fill, a millisecond less delay. Never closer than the
/// interpolation's look-ahead.
#[test]
fn packets_start_near_the_front_of_the_reads() {
    // (sender timings where the fill is steady at one count: at others it steps between
    // two either side of the target, and the starts sit at the step, at the front)
    for offset in [0.3, 0.5, 0.7] {
        let l = link(3.25, offset, None, 4.0);
        // joined: the fill cut to the target, the starts left at the end of the reads
        let early = mean_delay(&l, 0.5, 0.8);
        let settled = mean_delay(&l, 3.0, 4.0);
        let phase = l.phase[3 * 750..].iter().copied().max().unwrap();
        let least = l.phase[3 * 750..].iter().copied().min().unwrap();
        assert!(
            settled < early - 0.6,
            "{offset} ms: {early:.2} ms at first, {settled:.2} settled"
        );
        assert!(
            (HALF as u32..=28).contains(&least) && phase <= 28,
            "{offset} ms: packets start at {least}..{phase}"
        );
    }
}

/// A steady link for the tests below: 64-frame packets whose arrivals are timed (each a
/// millisecond after its last frame, give or take a fifth of one), read 64 frames at a
/// time, the two clocks the same. The target is told at every read, as the engine does.
struct Steady {
    jb: JitterBuffer,
    seq: u32,
    reads: u64,
    rng: u64,
    /// frames the sender's deliveries are behind (its device stood still that long)
    late: f64,
    /// how much faster the sender's clock runs than ours
    fast_ppm: f64,
    target: f64,
    sound: Sound,
    out: Vec<f32>,
}

/// The sample at a place in the sender's stream.
type Sound = fn(u64) -> f32;

fn sine(hz: f32, n: u64) -> f32 {
    0.5 * (std::f32::consts::TAU * hz * (n % 480_000) as f32 / 48_000.0).sin()
}

fn two_tones(n: u64) -> f32 {
    0.6 * sine(220.0, n) + 0.4 * sine(1234.5, n)
}

impl Steady {
    fn new(target: f64, sound: Sound) -> Self {
        let mut jb = JitterBuffer::new(4);
        jb.set_target_f(target);
        Steady {
            jb,
            seq: 0,
            reads: 0,
            rng: 0x9E37_79B9_7F4A_7C15,
            late: 0.0,
            fast_ppm: 0.0,
            target,
            sound,
            out: Vec::new(),
        }
    }

    fn read(&mut self) {
        let now = self.reads as f64 * 64.0;
        loop {
            self.rng ^= self.rng << 13;
            self.rng ^= self.rng >> 7;
            self.rng ^= self.rng << 17;
            let wobble = (self.rng >> 11) as f64 % 10.0;
            let sent = (self.seq as f64 + 1.0) * 64.0 / (1.0 + self.fast_ppm * 1e-6);
            let at = sent + 48.0 + wobble + self.late;
            if at > now {
                break;
            }
            let mut f = Frame {
                seq: self.seq,
                channels: 1,
                frames: 64,
                ..Frame::EMPTY
            };
            for (k, v) in f.data[..64].iter_mut().enumerate() {
                *v = (self.sound)(self.seq as u64 * 64 + k as u64);
            }
            self.jb.push_at(f, (at * 1e6 / 48_000.0) as u64 + 1);
            self.seq += 1;
        }
        self.jb.set_target_f(self.target);
        self.jb.set_clock((now * 1e6 / 48_000.0) as u64 + 1);
        let mut buf = [0f32; 128];
        self.jb.read_stereo(&mut buf);
        self.out.extend(buf.iter().step_by(2));
        self.reads += 1;
    }

    /// Runs `secs`: the packets that waited, on average, and the most the control took
    /// for a clock difference meanwhile (ppm).
    fn run(&mut self, secs: f64) -> (f64, f64) {
        let n = (750.0 * secs).round() as u64;
        let (mut sum, mut learnt) = (0u64, 0f64);
        for _ in 0..n {
            self.read();
            sum += self.jb.buffered() as u64;
            learnt = learnt.max(self.jb.integral.abs() * 1e6);
        }
        (sum as f64 / n as f64, learnt)
    }

    /// Takes the target down as the app does: halfway a second, in quarter packets.
    /// Returns the most taken for a clock difference meanwhile (ppm).
    fn come_down(&mut self, to: f64) -> f64 {
        let (mut t, mut learnt) = (self.target, 0f64);
        while t - to > 0.25 {
            t = to + (t - to) / 2.0;
            self.target = (t * 4.0).ceil() / 4.0;
            learnt = learnt.max(self.run(1.0).1);
        }
        self.target = to;
        learnt
    }

    /// The sharpest bend of the wave (its second difference) from `from` on.
    fn bend(&self, from: usize) -> f32 {
        self.out[from..]
            .windows(3)
            .map(|w| (w[2] - 2.0 * w[1] + w[0]).abs())
            .fold(0.0, f32::max)
    }
}

/// A much bigger target is there in half a second, however little waits: the period that
/// is played twice comes from what was played. (With one packet waiting there was never
/// a whole period in hand: the raise stood owed for seconds, counted as if it were
/// buffered, and on the way down the control played faster for it until the buffer ran
/// dry.)
#[test]
fn a_big_raise_is_there_at_once_with_little_waiting() {
    let sounds: [(&str, Sound); 4] = [
        ("silence", |_| 0.0),
        ("100 Hz", |n| sine(100.0, n)),
        ("440 Hz", |n| sine(440.0, n)),
        ("two tones", two_tones),
    ];
    for (name, sound) in sounds {
        for (low, high) in [(2.25, 12.0), (3.5, 15.0), (1.5, 6.0)] {
            let mut s = Steady::new(low, sound);
            s.run(6.0);
            let usual = s.bend(48_000);
            let from = s.out.len();
            s.target = high;
            s.run(0.5);
            let (waiting, _) = s.run(0.5);
            assert!(
                waiting >= high - 1.5 && s.jb.insert_debt == 0,
                "{name}, {low} to {high}: {waiting:.2} waiting, {} owed",
                s.jb.insert_debt
            );
            // (the doubled period joins without a click)
            let bend = s.bend(from);
            assert!(
                bend < usual + 0.01,
                "{name}, {low} to {high}: bend {bend:.4}, {usual:.4} before"
            );
            s.run(4.0);
            s.come_down(low);
            let (waiting, _) = s.run(10.0);
            let st = s.jb.stats();
            assert_eq!(st.underruns, 0, "{name}, {low} to {high} and back");
            assert!(
                waiting >= low - 1.3 && waiting <= low + 0.3,
                "{name}, back at {low}: {waiting:.2} waiting"
            );
        }
    }
}

/// A raise taken back before it was paid leaves nothing owed.
#[test]
fn a_raise_taken_back_is_not_owed() {
    let mut s = Steady::new(2.25, two_tones);
    s.run(6.0);
    s.jb.set_target_f(12.0);
    assert!(s.jb.insert_debt > 400, "{} owed", s.jb.insert_debt);
    s.jb.set_target_f(2.25);
    assert_eq!((s.jb.insert_debt, s.jb.remove_debt), (0, 0));
    let (waiting, learnt) = s.run(10.0);
    assert!((1.0..=2.3).contains(&waiting), "{waiting:.2} waiting");
    assert!(learnt < 30.0, "{learnt:.0} ppm");
    assert_eq!(s.jb.stats().underruns, 0);
}

/// Real sound comes back from the made-up sound as smoothly with the read position
/// between two samples as on one: the interpolation looks ahead into the same blend of
/// the two that is played next. (It looked at the real packet alone, and the first
/// samples of the blend were worked out from the wrong wave: a tick, thirty times the
/// wave's own bend.)
#[test]
fn real_sound_comes_back_without_a_tick_between_samples() {
    let sound = |n: u64| sine(100.0, n) + 0.4 * sine(1234.5, n);
    for ratio in [1.0f64, 1.0002, 0.9998, 44_100.0 / 48_000.0] {
        for lost in [1u32, 3] {
            let (mut usual, mut worst) = (0f32, 0f32);
            for first in 300u32..340 {
                let mut jb = JitterBuffer::new(4);
                jb.set_drift_correction(false);
                jb.set_base_ratio(ratio);
                let mut out: Vec<f32> = Vec::new();
                let (mut seq, mut was, mut back) = (0u32, false, Vec::new());
                let mut src = 0f64;
                for n in 0..30_000usize {
                    src += ratio;
                    while (seq as f64) * 64.0 < src + 64.0 * 5.0 {
                        if !(first..first + lost).contains(&seq) {
                            let mut f = Frame {
                                seq,
                                channels: 1,
                                frames: 64,
                                ..Frame::EMPTY
                            };
                            for (k, v) in f.data[..64].iter_mut().enumerate() {
                                *v = sound(seq as u64 * 64 + k as u64);
                            }
                            jb.push(f);
                        }
                        seq += 1;
                    }
                    let mut one = [0f32; 2];
                    jb.read_stereo(&mut one);
                    out.push(one[0]);
                    if !jb.concealing && was {
                        back.push(n);
                    }
                    was = jb.concealing;
                }
                let bend = |a: usize, b: usize| {
                    (a..b)
                        .map(|k| (out[k + 1] - 2.0 * out[k] + out[k - 1]).abs())
                        .fold(0f32, f32::max)
                };
                assert!(
                    back.len() == 1,
                    "packet {first} at {ratio}: back at {back:?}"
                );
                usual = usual.max(bend(8_000, 12_000));
                worst = worst.max(bend(back[0] - 40, back[0] + 200));
            }
            assert!(
                worst < usual * 2.0,
                "{lost} lost at {ratio:.4}: bend {worst:.4} coming back, {usual:.4} usual"
            );
        }
    }
}

/// What a moment's standstill leaves the fill off its target is made up for within a
/// second, by folding or doubling periods: ours (all that came meanwhile waits at once,
/// short of the far-over rule) and the sender's (what waited was played out, and its
/// deliveries are that much later from then on). Left to the read rate, a millisecond a
/// second: 8 to 16 s, the margin short all the while.
#[test]
fn a_standstill_is_made_up_for_within_a_second() {
    for (target, still) in [(8.0, 6u64), (16.0, 10), (4.0, 3)] {
        let mut s = Steady::new(target, two_tones);
        s.run(15.0);
        let (usual, _) = s.run(10.0);
        s.reads += still;
        let (at_once, _) = s.run(0.1);
        assert!(at_once > usual + still as f64 - 1.0, "{at_once:.2} waiting");
        s.run(0.9);
        let (waiting, _) = s.run(1.0);
        assert!(
            (waiting - usual).abs() < 0.75,
            "ours for {still} at {target}: {waiting:.2} waiting, {usual:.2} before"
        );
        let (later, learnt) = s.run(40.0);
        assert!(
            (later - usual).abs() < 0.75 && learnt < 80.0,
            "ours for {still} at {target}: {later:.2} later, {learnt:.0} ppm"
        );
        assert_eq!(s.jb.stats().underruns, 0);
    }
    for (target, still) in [(8.0, 5.0), (16.0, 10.0), (4.0, 2.0)] {
        let mut s = Steady::new(target, two_tones);
        s.run(15.0);
        let (usual, _) = s.run(10.0);
        s.late = still * 64.0;
        s.run(2.0);
        let (waiting, _) = s.run(1.0);
        assert!(
            (waiting - usual).abs() < 0.75,
            "the sender's for {still} at {target}: {waiting:.2} waiting, {usual:.2} before"
        );
        let (later, learnt) = s.run(40.0);
        assert!(
            (later - usual).abs() < 0.75 && learnt < 120.0,
            "the sender's for {still} at {target}: {later:.2} later, {learnt:.0} ppm"
        );
        assert_eq!(s.jb.stats().underruns, 0);
    }
}

/// A target change is no clock difference: what it takes to get there is not learnt as
/// one. (The cut was worked off by the read rate over seconds, the control took that
/// for the clocks: up to 270 ppm, and the fill sat a packet under where it belongs for
/// 20 to 45 s after, at a target of two.)
#[test]
fn a_target_change_is_not_learnt_as_a_clock_difference() {
    for (from, to) in [(6.0, 4.0), (5.0, 3.0), (4.0, 3.0), (4.0, 5.0), (3.0, 4.0)] {
        let mut usual = Steady::new(to, two_tones);
        usual.run(30.0);
        let (usual, _) = usual.run(30.0);
        let mut s = Steady::new(from, two_tones);
        s.run(30.0);
        s.target = to;
        let (_, mut learnt) = s.run(5.0);
        for at in [5, 15, 25, 35] {
            let (waiting, l) = s.run(10.0);
            learnt = learnt.max(l);
            assert!(
                (waiting - usual).abs() < 0.45,
                "{from} to {to}, {at} s on: {waiting:.2} waiting, {usual:.2} usual"
            );
        }
        assert!(learnt < 60.0, "{from} to {to}: {learnt:.0} ppm");
        assert_eq!(s.jb.stats().underruns, 0);
    }
    // as the app takes it down after a bad moment
    for (high, low) in [(12.0, 2.25), (6.0, 1.5), (15.0, 3.5)] {
        let mut usual = Steady::new(low, two_tones);
        usual.run(30.0);
        let (usual, _) = usual.run(30.0);
        let mut s = Steady::new(low, two_tones);
        s.run(10.0);
        s.target = high;
        let (_, mut learnt) = s.run(20.0);
        learnt = learnt.max(s.come_down(low));
        let (_, l) = s.run(10.0);
        learnt = learnt.max(l);
        for at in [10, 20, 30] {
            let (waiting, l) = s.run(10.0);
            learnt = learnt.max(l);
            assert!(
                (waiting - usual).abs() < 0.3,
                "{high} down to {low}, {at} s on: {waiting:.2} waiting, {usual:.2} usual"
            );
        }
        assert!(learnt < 60.0, "{high} down to {low}: {learnt:.0} ppm");
        assert_eq!(s.jb.stats().underruns, 0);
    }
}

/// A target goes to 40 ms with the shortest packets too: 240 of 16 frames at 96 kHz.
/// (The buffer held 256 packets, a target half of that: 21 ms.)
#[test]
fn a_target_of_40_ms_is_held_with_the_shortest_packets() {
    let mut jb = JitterBuffer::new(4);
    jb.set_target_f(240.0);
    let mut out = [0f32; 32];
    let (mut seq, mut most) = (0u32, 0u32);
    // (a delivery of four packets every fourth read)
    for read in 0..40_000u32 {
        if read % 4 == 0 {
            for _ in 0..4 {
                jb.push(tone(seq, 16));
                seq += 1;
            }
        }
        jb.read_stereo(&mut out);
        most = most.max(jb.stats().depth);
    }
    let st = jb.stats();
    assert_eq!((st.target, st.underruns, st.skipped), (240, 0, 0));
    assert!((236..=244).contains(&st.depth), "{} waiting", st.depth);
    assert!(most <= 244, "{most} waiting at most");
    // (and no further than half of what the buffer holds)
    jb.set_target_f(10_000.0);
    assert_eq!(jb.stats().target as usize, CAP / 2);
}

/// What the buffer learnt of the two clocks' difference outlasts a stop of the link, and
/// our own output standing still: the stream goes on, the clocks are the same two. (A
/// gap of more packets than the buffer held was taken for a new stream: 85 ms at 16
/// frames, and the difference was learnt again from nothing.) A new stream's is not kept.
#[test]
fn what_was_learnt_of_the_clocks_outlasts_a_gap() {
    let learnt_of = |s: &Steady| s.jb.integral * 1e6;
    for gap in [400u32, 3000] {
        let mut s = Steady::new(4.0, two_tones);
        s.fast_ppm = -200.0;
        s.run(90.0);
        let before = learnt_of(&s);
        assert!((-250.0..-150.0).contains(&before), "{before:.0} ppm learnt");
        // the link stops for that many packets
        s.seq += gap;
        s.run(gap as f64 / 750.0 + 0.5);
        let after = learnt_of(&s);
        assert!(
            (after - before).abs() < 20.0,
            "after {gap} packets: {after:.0} ppm, {before:.0} before"
        );
        let (waiting, _) = s.run(10.0);
        assert!((2.5..=4.5).contains(&waiting), "{waiting:.2} waiting");
    }
    // our output stood still (a DAW stopped): what waited goes, the stream goes on
    let mut s = Steady::new(4.0, two_tones);
    s.fast_ppm = -200.0;
    s.run(90.0);
    let before = learnt_of(&s);
    s.jb.start_over();
    s.seq += 500;
    s.reads += 500;
    s.run(0.5);
    let after = learnt_of(&s);
    assert!(
        (after - before).abs() < 20.0,
        "{after:.0} ppm, {before:.0} before"
    );
    // the sender starts a new stream (another device, another clock): its numbering is
    // a quarter of the way round behind
    s.jb.push(tone(s.seq.wrapping_sub(1 << 30), 64));
    assert_eq!(s.jb.integral, 0.0);
    // …and so after our output stood still
    let mut s = Steady::new(4.0, two_tones);
    s.fast_ppm = -200.0;
    s.run(90.0);
    s.jb.start_over();
    s.jb.push(tone(s.seq.wrapping_sub(1 << 30), 64));
    assert_eq!(s.jb.integral, 0.0);
}

/// The buffer tells what waits, not only what should: nothing until it plays, about the
/// target once steady, and after a raise what is there until the raise is played up to.
#[test]
fn what_waits_is_told() {
    let mut s = Steady::new(4.0, two_tones);
    assert_eq!(s.jb.stats().fill_centi, 0);
    s.run(20.0);
    let fill = s.jb.stats().fill_centi;
    assert!((350..=450).contains(&fill), "{fill} at a target of 4");
    // (a raise is owed first: what waits is still what waited)
    s.jb.set_target_f(12.0);
    let fill = s.jb.stats().fill_centi;
    assert!(
        (350..=450).contains(&fill),
        "{fill} as the target is raised"
    );
    s.target = 12.0;
    s.run(1.0);
    let fill = s.jb.stats().fill_centi;
    assert!((1100..=1250).contains(&fill), "{fill} a second on");
    // the link stops: nothing plays
    s.seq += 400;
    s.run(0.2);
    assert_eq!(s.jb.stats().fill_centi, 0);
}

/// A mono packet of `pf` frames of a tone of `hz`, sampled at `rate`.
fn tone_at(seq: u32, pf: usize, hz: f32, rate: f32) -> Frame {
    let mut f = Frame {
        seq,
        channels: 1,
        frames: pf as u16,
        ..Frame::EMPTY
    };
    for (k, v) in f.data[..pf].iter_mut().enumerate() {
        let n = (seq as usize * pf + k) as f32;
        *v = 0.8 * (std::f32::consts::TAU * hz * (n / rate).fract()).sin();
    }
    f
}

/// Made-up sound lasts 60 ms at any rate, the sender's or ours. (Its length was in
/// frames: 30 ms from a sender at 96 kHz, 15 at 192.)
#[test]
fn made_up_sound_lasts_as_long_at_any_rate() {
    crate::jitter::prepare_ratio(2.0);
    for (ours, ratio) in [
        (48_000u32, 1.0f64),
        (96_000, 1.0),
        (192_000, 1.0),
        (48_000, 2.0),
    ] {
        let theirs = ours as f64 * ratio;
        let mut jb = JitterBuffer::new(4);
        jb.set_drift_correction(false);
        jb.set_output_rate(ours);
        jb.set_base_ratio(ratio);
        let mut out: Vec<f32> = Vec::new();
        let mut seq = 0u32;
        // half a second of a tone, then nothing more comes
        let stop = ours as usize / 2;
        while out.len() < stop + ours as usize / 5 {
            let wanted = (out.len() as f64 * ratio) as u32 / 64 + 5;
            while out.len() < stop && seq < wanted {
                jb.push(tone_at(seq, 64, 440.0, theirs as f32));
                seq += 1;
            }
            let mut buf = [0f32; 128];
            jb.read_stereo(&mut buf);
            out.extend(buf.iter().step_by(2));
        }
        let last = out.iter().rposition(|x| x.abs() > 0.01).unwrap();
        // (what waited when it stopped plays first: 5 packets)
        let waited = 5.0 * 64.0 / theirs * 1000.0;
        let ms = (last as f64 - stop as f64) / ours as f64 * 1000.0 - waited;
        assert!(
            (52.0..66.0).contains(&ms),
            "{theirs} Hz into {ours}: sound for {ms:.1} ms after the last packet"
        );
        assert!(jb.stats().underruns >= 1);
    }
}

/// How well `lost` ms of a tone of `hz`, a second in, are filled in at `rate` (the sender's
/// and ours): the signal over the error, in dB.
fn filled_in_snr(rate: u32, hz: f32, lost_ms: u32) -> f32 {
    // (10.7 ms wait at any rate: the loss is a hole in what waits, the delay stays)
    let mut jb = JitterBuffer::new(8 * rate / 48_000);
    jb.set_drift_correction(false);
    jb.set_output_rate(rate);
    let mut out: Vec<f32> = Vec::new();
    let first = rate / 64;
    let lost = first..first + (rate * lost_ms / 1000).div_ceil(64);
    for seq in 0..first + first / 8 {
        if !lost.contains(&seq) {
            jb.push(tone_at(seq, 64, hz, rate as f32));
        }
        let mut buf = [0f32; 128];
        jb.read_stereo(&mut buf);
        out.extend(buf.iter().step_by(2));
    }
    assert_eq!(jb.stats().concealed, lost.len() as u32);
    let want =
        |n: usize| 0.8 * (std::f32::consts::TAU * hz * (n as f32 / rate as f32).fract()).sin();
    // the delay is constant (nothing ran dry): find it from a stretch before the loss
    let at = (first as usize - 100) * 64;
    let d = (0..4096)
        .min_by_key(|&d| {
            ((0..256)
                .map(|k| (out[at + k] - want(at + k - d)).abs())
                .sum::<f32>()
                * 1e6) as u64
        })
        .unwrap();
    let (mut sig, mut err) = (0f32, 0f32);
    for n in lost.start as usize * 64..lost.end as usize * 64 {
        sig += want(n).powi(2);
        err += (out[n + d] - want(n)).powi(2);
    }
    10.0 * (sig / err.max(1e-12)).log10()
}

/// A low note is filled in with its own period at any rate: 80 Hz is 1200 frames at
/// 96 kHz, more than the longest period looked for was (800 frames: 60 Hz at 48 kHz,
/// 120 Hz at 96, 240 Hz at 192).
#[test]
fn a_low_note_is_filled_in_at_any_rate() {
    for hz in [65.0f32, 80.0, 110.0, 220.0, 440.0] {
        for rate in [48_000u32, 96_000, 192_000] {
            let snr = filled_in_snr(rate, hz, 5);
            assert!(
                snr > 30.0,
                "{hz} Hz at {rate}: SNR {snr:.1} dB over 5 ms lost"
            );
        }
    }
}

/// What the buffer owes to play faster for is 60 ms at any rate: 50 ms landing at once
/// from a sender at 96 kHz are caught up with, none of it dropped. (Half of 60 ms in
/// frames: all beyond 30 ms was dropped.)
#[test]
fn a_stall_is_caught_up_with_at_96_khz() {
    const RATE: f32 = 96_000.0;
    let mut jb = JitterBuffer::new(3);
    jb.set_drift_correction(false);
    jb.set_output_rate(RATE as u32);
    let mut out: Vec<f32> = Vec::new();
    let mut buf = [0f32; 128];
    let mut seq = 0u32;
    let mut feed = |jb: &mut JitterBuffer, n: u32| {
        for _ in 0..n {
            jb.push(tone_at(seq, 64, 100.0, RATE));
            seq += 1;
        }
    };
    for _ in 0..400 {
        feed(&mut jb, 1);
        jb.read_stereo(&mut buf);
        out.extend(buf.iter().step_by(2));
    }
    feed(&mut jb, 75); // 50 ms
    for _ in 0..6000 {
        feed(&mut jb, 1);
        jb.read_stereo(&mut buf);
        out.extend(buf.iter().step_by(2));
    }
    let st = jb.stats();
    assert_eq!(st.skipped, 0, "{st:?}");
    assert!(st.scaled >= 2, "{st:?}");
    assert!(st.depth <= 3 * 2 + 2, "the delay came back: {st:?}");
    // (a 100 Hz tone at 0.8 moves 0.005 a sample at this rate)
    let step = out
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0f32, f32::max);
    assert!(step < 0.02, "click: step {step:.4}");
}

/// The rate is told while the stream plays (the sender's becomes known a moment after
/// it joins): the lengths follow, and nothing kept at the other rate's lengths is used.
#[test]
fn the_lengths_follow_a_rate_told_later() {
    let mut jb = JitterBuffer::new(3);
    jb.set_drift_correction(false);
    let mut out: Vec<f32> = Vec::new();
    let mut buf = [0f32; 128];
    for seq in 0..4000u32 {
        match seq {
            1000 => jb.set_output_rate(192_000),
            2000 => jb.set_output_rate(48_000),
            3000 => jb.set_output_rate(96_000),
            _ => {}
        }
        // (packets lost before and after each change, and a late burst)
        let lost = seq % 1000 >= 990 || (seq % 1000 < 30 && seq > 100);
        if !lost {
            jb.push(tone_at(seq, 64, 440.0, 48_000.0));
        }
        jb.read_stereo(&mut buf);
        out.extend(buf.iter().step_by(2));
    }
    assert!(out.iter().all(|x| x.is_finite() && x.abs() <= 1.0));
    let st = jb.stats();
    assert!(st.concealed + st.underruns > 0, "{st:?}");
}

/// A sender whose clock is fast is read faster by all of the difference, as a slow one
/// is read slower, and nothing is folded while the stream only plays. (The packets'
/// starts go round our reads with the difference; each time round they were moved to
/// the front again, a period folded away: 8 times in 80 s at 200 ppm, the read rate
/// left at half the difference.)
#[test]
fn a_fast_clock_is_learnt_like_a_slow_one() {
    for ppm in [200.0f64, 60.0, -60.0] {
        let mut s = Steady::new(4.0, two_tones);
        s.fast_ppm = ppm;
        for _ in 0..60 * 750 {
            s.read();
            s.out.clear();
        }
        let before = s.jb.stats();
        let mut learnt = 0.0;
        const READS: u32 = 80 * 750;
        for _ in 0..READS {
            s.read();
            s.out.clear();
            learnt += s.jb.integral * 1e6 / READS as f64;
        }
        let st = s.jb.stats();
        assert_eq!(
            st.scaled, before.scaled,
            "{ppm} ppm: periods folded or doubled"
        );
        assert!(
            (learnt - ppm).abs() < 20.0,
            "{ppm} ppm: read {learnt:.0} ppm faster"
        );
        assert_eq!((st.underruns, st.skipped), (0, 0), "{ppm} ppm");
    }
}

/// The starts are moved to the front again after the buffer has caught up with a stall:
/// once for each time something moves them (see `PHASE_MARGIN`). (A sender timing where
/// the catching up leaves them at the end of the reads: at others it leaves them less
/// than a period from the front, where they stay.)
#[test]
fn packets_start_near_the_front_again_after_a_stall() {
    let l = link(3.25, 0.3, Some((4.0, 0.03, false)), 10.0);
    let before = l.phase[3 * 750..4 * 750 - 8].iter().copied().max().unwrap();
    let after = l.phase[8 * 750..].iter().copied().max().unwrap();
    assert!(
        before <= 28 && after <= 28,
        "packets start at up to {before} before the stall, {after} after"
    );
}

/// A sound full of highs with a packet lost now and then: what is played is never louder
/// than the sound itself. (The jump at a lost packet was spread by adding what was left
/// of it on top of the new sound: 2.0 dB over its own level with the cymbal-like sound
/// here, 4.6 and 8.2 dB with the bare notes.)
#[test]
fn a_lost_packet_does_not_make_the_sound_louder() {
    type Wave = fn(f64) -> f64;
    let high: Wave = |t| (std::f64::consts::TAU * 11_000.0 * t).sin();
    let mid: Wave = |t| (std::f64::consts::TAU * 5_000.0 * t).sin();
    // cymbal-like: high partials that share no period
    let cymbal: Wave = |t| {
        [
            3313.0, 4127.0, 5231.0, 6113.0, 7459.0, 8731.0, 10477.0, 12893.0,
        ]
        .iter()
        .map(|f| (std::f64::consts::TAU * f * t).sin())
        .sum::<f64>()
            / 8.0
    };
    for (name, wave) in [("11 kHz", high), ("5 kHz", mid), ("cymbal-like", cymbal)] {
        let mut rng = 0xA5A5_1234_9E37_79B9u64;
        let mut next = move || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        let mut jb = JitterBuffer::new(4);
        let pf = 64usize;
        let (mut seq, mut now, mut owed) = (0u32, 1u64, 0f64);
        let mut out = [0f32; 128];
        let (mut sent, mut played, mut lost) = (0f32, 0f32, 0u32);
        for read in 0..30_000 {
            // (the sender's clock 80 ppm fast: the reads fall between its samples)
            owed += 1.000_08;
            while owed >= 1.0 {
                owed -= 1.0;
                let mut f = Frame {
                    seq,
                    channels: 1,
                    frames: pf as u16,
                    ..Frame::EMPTY
                };
                for (k, v) in f.data[..pf].iter_mut().enumerate() {
                    let n = (seq as usize * pf + k) as f64;
                    *v = (0.5 * wave(n / 48_000.0)) as f32;
                    sent = sent.max(v.abs());
                }
                seq += 1;
                if next() % 100 == 0 {
                    lost += 1;
                } else {
                    jb.push_at(f, now);
                }
            }
            now += 1333;
            jb.set_clock(now);
            jb.read_stereo(&mut out);
            if read > 400 {
                played = out.iter().fold(played, |m, s| m.max(s.abs()));
            }
        }
        let over = 20.0 * (played / sent).log10();
        println!("{name}: {lost} packets lost, sent up to {sent:.3}, played up to {played:.3} ({over:+.2} dB)");
        assert!(lost > 200, "{name}: {lost} lost");
        assert!(
            over < 1.0,
            "{name}: played {over:.1} dB over the sound's own level"
        );
    }
}

/// What a read near a segment's ends weighs besides the segment: the last frames of the
/// one before, and the first of the packet waiting (with none waiting, the segment's own
/// last frame goes on). They are put in a row for a call (`row`); each read looked them
/// up one by one before.
#[test]
fn the_frames_around_a_segment_are_its_neighbours() {
    let pf = 32usize;
    // (every frame its own number, the right side under zero)
    let ramp = |seq: u32| {
        let mut f = Frame {
            seq,
            channels: 2,
            frames: pf as u16,
            ..Frame::EMPTY
        };
        for k in 0..pf {
            let n = (seq as usize * pf + k) as f32;
            f.data[k * 2] = n;
            f.data[k * 2 + 1] = -n;
        }
        f
    };
    let mut jb = raw(JitterBuffer::new(4));
    for seq in 0..6 {
        jb.push(ramp(seq));
    }
    // into the third packet: the second was played to its end before it
    let mut out = [0f32; 2 * 80];
    jb.read_stereo(&mut out);
    assert!(jb.cur_valid);
    let first = jb.cur.data[0] as isize;
    assert!(
        (pf as isize..5 * pf as isize).contains(&first),
        "in hand: {first}"
    );
    let frames = jb.cur.frames;
    assert_eq!(frames, pf);
    // around its start, and around its end (the packet after it is waiting)
    for from in [-(TAIL as isize), frames as isize - (TAPS as isize - 1)] {
        let row = jb.row(frames, from);
        for (j, f) in row.as_chunks::<2>().0.iter().enumerate() {
            let k = from + j as isize;
            if k < (frames + HALF) as isize {
                let n = (first + k) as f32;
                assert_eq!(*f, [n, -n], "frame {j} of the row from {from}");
            }
        }
    }
    // the last packet in hand, none waiting: its last frame goes on
    let mut out = [0f32; 2 * 16];
    while jb.cur.data[0] as usize != 5 * pf {
        jb.read_stereo(&mut out);
    }
    assert!(jb.cur_valid);
    let from = frames as isize - (TAPS as isize - 1);
    let row = jb.row(frames, from);
    let last = (6 * pf - 1) as f32;
    for (j, f) in row.as_chunks::<2>().0.iter().enumerate() {
        let n = ((5 * pf) as f32 + (from + j as isize) as f32).min(last);
        assert_eq!(*f, [n, -n], "frame {j} of the row, with nothing waiting");
    }
    // a segment shorter than a row (a packet of 16 frames): the one before it, itself and
    // what follows, all three in the one row
    let mut jb = raw(JitterBuffer::new(4));
    let short = |seq: u32| {
        let mut f = ramp(seq);
        f.frames = 16;
        for k in 0..16 {
            let n = (seq as usize * 16 + k) as f32;
            f.data[k * 2] = n;
            f.data[k * 2 + 1] = -n;
        }
        f
    };
    for seq in 0..8 {
        jb.push(short(seq));
    }
    let mut out = [0f32; 2 * 40];
    jb.read_stereo(&mut out);
    assert!(jb.cur_valid && jb.cur.frames == 16);
    let first = jb.cur.data[0] as isize;
    assert!((16..6 * 16).contains(&first), "in hand: {first}");
    for from in [-(TAIL as isize), 16 - (TAPS as isize - 1)] {
        let row = jb.row(16, from);
        for (j, f) in row.as_chunks::<2>().0.iter().enumerate() {
            let k = from + j as isize;
            if (-(TAIL as isize)..(16 + HALF) as isize).contains(&k) {
                let n = (first + k) as f32;
                assert_eq!(*f, [n, -n], "frame {j} of the short row from {from}");
            }
        }
    }
}
