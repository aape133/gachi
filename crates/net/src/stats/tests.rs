use super::*;

/// Feeds packets of 32 frames at 48 kHz (0.667 ms each), `per_burst` at a time.
fn spread_for(per_burst: u32, seconds: f64) -> f32 {
    let mut t = StreamTracker::new(48_000);
    t.packet_ms = 32.0 / 48.0;
    let mut st = PeerNetStats::default();
    let period = per_burst as f64 * t.packet_ms;
    let mut seq = 0u32;
    let mut now = 0.0;
    while now < seconds * 1000.0 {
        for _ in 0..per_burst {
            // the whole burst arrives together, 1 ms after the last packet was captured
            t.on_arrival(seq.into(), now + period + 1.0, &mut st);
            seq += 1;
        }
        now += period;
    }
    st.spread_ms
}

#[test]
fn a_restarted_stream_does_not_look_hugely_late() {
    let mut t = StreamTracker::new(48_000);
    let mut st = PeerNetStats::default();
    for seq in 50_000..50_100u32 {
        t.on_packet(seq, 32, &mut st);
    }
    for seq in 0..100u32 {
        t.on_packet(seq, 32, &mut st);
    }
    assert!(st.spread_ms < 50.0, "{}", st.spread_ms);
    assert_eq!(st.lost, 0);
}

/// One packet comes far behind the stream (more than a restart's distance): no restart,
/// no stop, no lateness of a second and more; three of an old sender's new numbering are
/// its new stream.
#[test]
fn one_packet_far_behind_is_no_restart() {
    let mut t = StreamTracker::new(48_000);
    t.packet_ms = 32.0 / 48.0;
    let mut st = PeerNetStats::default();
    let ms = t.packet_ms;
    for seq in 5_000..6_000u32 {
        t.on_packet_at(seq, 32, seq as f64 * ms + 1.0, &mut st);
    }
    t.on_packet_at(3_000, 32, 6_000.0 * ms + 1.0, &mut st);
    for seq in 6_000..6_100u32 {
        t.on_packet_at(seq, 32, seq as f64 * ms + 1.0, &mut st);
    }
    assert_eq!((st.restarts, st.outages, st.lost), (0, 0, 0), "{st:?}");
    assert!(st.spread_ms < 5.0, "late by {} ms", st.spread_ms);
    // an old sender starts its next stream at 0
    for seq in 0..20u32 {
        t.on_packet_at(seq, 32, (6_100 + seq) as f64 * ms + 1.0, &mut st);
    }
    assert_eq!((st.restarts, st.outages, st.lost), (1, 0, 0), "{st:?}");
}

/// The stream stops for 0.7 s (a link dropping for a moment): a stop, not 60% loss,
/// while a few scattered missing packets still count as loss.
#[test]
fn a_stop_is_not_loss() {
    let mut t = StreamTracker::new(48_000);
    let mut st = PeerNetStats::default();
    for seq in 0..600u32 {
        t.on_packet(seq, 32, &mut st);
    }
    for seq in 1650..2400u32 {
        t.on_packet(seq, 32, &mut st);
    }
    assert_eq!((st.lost, st.outages), (0, 1), "{st:?}");
    assert!(
        st.last_outage
            .is_some_and(|(_, ms)| (ms - 700.0).abs() < 1.0),
        "{st:?}"
    );
    // a late packet from inside the stop fills nothing that was counted
    t.on_packet(1600, 32, &mut st);
    assert_eq!(st.lost, 0);
    // single missing packets are loss as before
    for seq in (2400..2600u32).filter(|s| s % 50 != 0) {
        t.on_packet(seq, 32, &mut st);
    }
    assert_eq!(st.lost, 4, "{st:?}");
}

/// One second in which the stream came 0.8 s late (held, then delivered at once) does
/// not size the jitter buffer for the next 30 s.
#[test]
fn a_stop_does_not_size_the_buffer() {
    let mut t = StreamTracker::new(48_000);
    t.packet_ms = 32.0 / 48.0;
    let mut st = PeerNetStats::default();
    let pm = t.packet_ms;
    let mut seq = 0u32;
    let mut now = 0.0;
    while now < 20_000.0 {
        // seconds 8..9: everything arrives 800 ms late
        let late = if (8000.0..9000.0).contains(&now) {
            800.0
        } else {
            0.0
        };
        t.on_arrival(seq.into(), now + pm + 0.2 + late, &mut st);
        seq += 1;
        now += pm;
    }
    assert!(st.outages >= 1, "{st:?}");
    assert!(st.spread_p_ms < 5.0, "everyday lateness {}", st.spread_p_ms);
}

/// What the level is: the cheapest of "cover it" (that much delay, always) and "leave
/// it" (`worth` per moment in 30 s).
#[test]
fn the_buffer_covers_what_is_worth_covering() {
    let mut quiet = vec![1.5f32; 30];
    // stalls no buffer covers (100 ms), five in 30 s: the old rule went to the limit
    for k in [3, 9, 15, 21, 27] {
        quiet[k] = 100.0;
    }
    assert_eq!(buffer_level(&quiet, WORTH_BALANCED), Some(1.5));
    // a 12 ms stall every 3 s: ten moments, worth covering at any leaning
    let mut bursty = vec![1.5f32; 30];
    for k in (0..30).step_by(3) {
        bursty[k] = 12.0;
    }
    assert_eq!(buffer_level(&bursty, WORTH_FAST), Some(12.0));
    // two 12 ms stalls in 30 s: not worth 10 ms of delay all the time, unless steadiness
    // is what counts
    let mut rare = vec![1.5f32; 30];
    rare[5] = 12.0;
    rare[20] = 12.0;
    assert_eq!(buffer_level(&rare, WORTH_BALANCED), Some(1.5));
    assert_eq!(buffer_level(&rare, WORTH_STEADY), Some(12.0));
    // the first seconds of a stream err on the steady side: a hiccup then is covered
    // (it may be how the link is) until the history shows it was a one-off
    assert_eq!(buffer_level(&[1.5, 12.0, 1.5], WORTH_BALANCED), Some(12.0));
    // and what every second shows is the floor, never left uncovered
    assert_eq!(buffer_level(&[1.5, 1.5, 1.5], WORTH_FAST), Some(1.5));
}

#[test]
fn steady_packets_have_no_spread() {
    assert!(spread_for(1, 5.0) < 0.05, "{}", spread_for(1, 5.0));
}

#[test]
fn one_rare_hiccup_does_not_size_the_buffer() {
    // 10 ms bursts, plus one 25 ms stall every 10 s (twice in 20 s → within RARE_ALLOWED)
    let mut t = StreamTracker::new(48_000);
    t.packet_ms = 32.0 / 48.0;
    let mut st = PeerNetStats::default();
    let (mut seq, mut now) = (0u32, 0.0f64);
    while now < 30_000.0 {
        let stall = if (now as u64 / 10).is_multiple_of(1000) && now > 1000.0 {
            15.0
        } else {
            0.0
        };
        for _ in 0..15 {
            t.on_arrival(seq.into(), now + 10.0 + 1.0 + stall, &mut st);
            seq += 1;
        }
        now += 10.0;
    }
    assert!(st.spread_p_ms < 10.5, "p {}", st.spread_p_ms);
}

/// A stream like the logs from real tests: 32-frame packets sent two per 64-frame
/// callback, everyday jitter (exponential, mean `jitter` ms), plus stalls: every packet
/// sent during a stall of `len` ms arrives at its end. Returns `spread_p_ms` once per
/// second over `secs`.
fn trace(secs: f64, jitter: f64, stalls: &[(f64, f64)], seed: u64) -> Vec<f32> {
    let mut t = StreamTracker::new(48_000);
    t.packet_ms = 32.0 / 48.0;
    let mut st = PeerNetStats::default();
    let mut rng = seed;
    let mut rand = move || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        (rng >> 11) as f64 / (1u64 << 53) as f64
    };
    let mut arrivals: Vec<(f64, u32)> = Vec::new();
    let (mut seq, mut now) = (0u32, 0.0f64);
    while now < secs * 1000.0 {
        for _ in 0..2 {
            let mut at = now + 1.333 + 0.3 - jitter * (1.0 - rand()).ln();
            if let Some(&(s, len)) = stalls
                .iter()
                .find(|&&(s, len)| at >= s * 1000.0 && at < s * 1000.0 + len)
            {
                at = s * 1000.0 + len + 0.1 * rand();
            }
            arrivals.push((at, seq));
            seq += 1;
        }
        now += 1.333;
    }
    arrivals.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    let mut out = Vec::new();
    let mut next_sample = 1000.0;
    for (at, s) in arrivals {
        while at >= next_sample {
            out.push(st.spread_p_ms);
            next_sample += 1000.0;
        }
        t.on_arrival(s.into(), at, &mut st);
    }
    out
}

/// One bad moment as the logs show it: not a single stall but a few within ~1.5 s
/// (Wi-Fi power save or scanning, another program waking up), each `len` ms.
fn cluster(at: f64, len: f64) -> [(f64, f64); 4] {
    [
        (at, len),
        (at + 0.3, len * 0.6),
        (at + 0.8, len),
        (at + 1.4, len * 0.5),
    ]
}

/// Seconds the measured spread spent above `limit`, and its peak.
fn time_above(p: &[f32], limit: f32) -> (usize, f32) {
    (
        p.iter().filter(|&&v| v > limit).count(),
        p.iter().fold(0f32, |m, &v| m.max(v)),
    )
}

#[test]
fn wifi_like_link_with_a_stall_now_and_then() {
    // everyday ~5 ms of lateness, and a 40 ms stall about once a minute (what Wi-Fi 6
    // 5 GHz showed between two PCs in one room)
    let stalls: Vec<(f64, f64)> = [cluster(25.0, 40.0), cluster(80.0, 35.0)].concat();
    let p = trace(120.0, 0.7, &stalls, 7);
    let (secs, peak) = time_above(&p, 12.0);
    println!(
        "wifi: {secs} s above 12 ms (peak {peak:.1}), everyday {:.1}",
        p[20]
    );
    assert!(
        secs <= 2,
        "sized for the rare stalls for {secs} s (peak {peak:.1})"
    );
}

#[test]
fn a_busy_receiver_now_and_then() {
    // wired, but another program makes us late by ~15 ms every ~12 s (Spotify)
    let stalls: Vec<(f64, f64)> = (1..10)
        .flat_map(|k| cluster(k as f64 * 12.0 + 0.4 * k as f64, 15.0))
        .collect();
    let p = trace(120.0, 0.1, &stalls, 11);
    let (secs, peak) = time_above(&p, 6.0);
    println!(
        "busy receiver: {secs} s above 6 ms (peak {peak:.1}), everyday {:.1}",
        p[8]
    );
    assert!(
        secs <= 2,
        "sized for the rare stalls for {secs} s (peak {peak:.1})"
    );
}

#[test]
fn stalls_that_keep_coming_size_the_buffer() {
    // a 20 ms stall every 2 s is the link's normal state: the buffer must cover it
    let stalls: Vec<(f64, f64)> = (2..60).map(|k| (k as f64 * 2.0 + 0.5, 20.0)).collect();
    let p = trace(120.0, 0.1, &stalls, 13);
    let late = &p[30..];
    let covered = late.iter().filter(|&&v| v >= 18.0).count();
    println!("frequent stalls: covered {covered} of {} s", late.len());
    assert!(
        covered >= late.len() * 9 / 10,
        "only {covered} of {} s",
        late.len()
    );
}

#[test]
fn a_link_that_gets_worse_is_followed_within_seconds() {
    // wired, then from 40 s on a stall every 0.5 s (the link went bad and stays so)
    let stalls: Vec<(f64, f64)> = (0..160).map(|k| (40.0 + k as f64 * 0.5, 12.0)).collect();
    let p = trace(120.0, 0.1, &stalls, 17);
    assert!(p[35] < 3.0, "before: {}", p[35]);
    let caught = p[40..]
        .iter()
        .position(|&v| v >= 10.0)
        .expect("never followed");
    println!("worse link: followed after {caught} s");
    assert!(caught <= 6, "took {caught} s");
}

#[test]
fn a_sender_that_paused_and_went_on_is_not_late_forever() {
    // the DAW stops calling the plugin for 324 ms; the sender then goes on with the next
    // sequence number, so every packet after looks 324 ms late
    let mut t = StreamTracker::new(48_000);
    t.packet_ms = 32.0 / 48.0;
    let mut st = PeerNetStats::default();
    let (mut seq, mut now, mut shift) = (0u32, 0.0f64, 0.0f64);
    let mut seen = Vec::new();
    while now < 40_000.0 {
        if (10_000.0..10_000.0 + t.packet_ms).contains(&now) {
            shift += 324.0;
        }
        t.on_arrival(seq.into(), now + 1.0 + shift, &mut st);
        seq += 1;
        now += t.packet_ms;
        if (now as u64).is_multiple_of(1000) && seen.len() < (now / 1000.0) as usize {
            seen.push((st.spread_ms, st.spread_p_ms));
        }
    }
    println!("after a pause: {:?}", &seen[8..16]);
    // a few seconds of a big spread right after (one bad moment), then normal again
    let late: Vec<_> = seen[14..]
        .iter()
        .filter(|(s, p)| *s > 3.0 || *p > 3.0)
        .collect();
    assert!(late.is_empty(), "still late after the pause: {late:?}");
    assert!(
        seen[12].1 < 3.0,
        "the buffer is never sized for the pause: {:?}",
        seen[12]
    );
}

#[test]
fn wasapi_bursts_show_their_length() {
    // 15 packets = 10 ms per burst: the first one waited ~9.3 ms for the rest
    let s = spread_for(15, 5.0);
    assert!((9.0..9.7).contains(&s), "{s}");
}

/// Small packets: a window of 500 is a third of a second, six of them between two reports.
/// A lossy one among them is told, whichever came last.
#[test]
fn a_report_tells_the_worst_window_since_the_last() {
    let mut t = StreamTracker::new(48_000);
    let mut st = PeerNetStats::default();
    let packet_ms = 32.0 / 48.0;
    let mut seq = 0u32;
    let mut send = |t: &mut StreamTracker, st: &mut PeerNetStats, windows: u32, lost_in: u32| {
        for w in 0..windows {
            let mut n = 0;
            while n < 500 {
                // the second window loses 5 of its 500 packets, one in each hundred
                if w == lost_in && n % 100 == 50 {
                    seq += 1;
                    n += 1;
                    continue;
                }
                t.on_packet_at(seq, 32, seq as f64 * packet_ms, st);
                seq += 1;
                n += 1;
            }
        }
    };
    send(&mut t, &mut st, 6, 1);
    assert_eq!(st.raw_loss_pct, 0.0, "the latest window was clean");
    assert!(
        (st.raw_loss_recent_pct - 1.0).abs() < 0.01,
        "but one before it lost 1%: {}",
        st.raw_loss_recent_pct
    );
    // two clean spans later it is no longer news
    send(&mut t, &mut st, 13, u32::MAX);
    assert_eq!(st.raw_loss_recent_pct, 0.0);
}

/// One lost packet is in the figure told to its sender for at least 2 s (reports go every
/// 2 s: none misses it) and for less than `LOSS_TOLD_FOR` (two reports further apart are
/// two losses: see the app's `COPIES_REPEAT_APART`), whatever the packet size the app
/// sends (8 to 64 frames), the rate, and where the loss falls in the spans.
#[test]
fn one_lost_packet_is_told_for_a_while_and_no_longer() {
    let mut longest = (0.0f64, 0u16, 0u32);
    for rate in [44_100u32, 48_000, 96_000] {
        for frames in [8u16, 16, 32, 48, 60, 63, 64] {
            let packet_ms = frames as f64 / rate as f64 * 1000.0;
            // the loss at 30 places over 3 s, a while into the stream
            for k in 0..30u32 {
                let mut t = StreamTracker::new(rate);
                let mut st = PeerNetStats::default();
                let lost = ((4_000.0 + k as f64 * 100.0) / packet_ms) as u32;
                let end = lost + (8_000.0 / packet_ms) as u32;
                let (mut on, mut off) = (None, None);
                for seq in 0..end {
                    if seq == lost {
                        continue;
                    }
                    // (arrivals a little uneven, as on a real link)
                    let arrival =
                        seq as f64 * packet_ms + (seq.wrapping_mul(7919) % 97) as f64 * 0.004;
                    t.on_packet_at(seq, frames, arrival, &mut st);
                    let told = st.raw_loss_recent_pct > 0.0;
                    if told && on.is_none() {
                        on = Some(arrival);
                    } else if !told && on.is_some() && off.is_none() {
                        off = Some(arrival);
                    }
                }
                let (on, off) = (on.expect("told"), off.expect("and then no longer"));
                let held = off - on;
                assert!(
                    held >= 2000.0,
                    "{frames} frames at {rate} Hz, loss {k}: told for {held:.0} ms only"
                );
                assert!(
                    held < super::LOSS_TOLD_FOR.as_secs_f64() * 1000.0,
                    "{frames} frames at {rate} Hz, loss {k}: told for {held:.0} ms"
                );
                if held > longest.0 {
                    longest = (held, frames, rate);
                }
            }
        }
    }
    // (the longest seen, to keep the bound honest)
    eprintln!(
        "longest told: {:.0} ms ({} frames at {} Hz)",
        longest.0, longest.1, longest.2
    );
}

/// Packet numbers that go round past the top keep their timing: a stream may start
/// anywhere (each new one starts far behind the one before, see gachi-engine).
#[test]
fn numbers_going_round_keep_their_timing() {
    let mut t = StreamTracker::new(48_000);
    let mut st = PeerNetStats::default();
    let pm = 32.0 / 48.0;
    let start = u32::MAX - 3000;
    for k in 0..6000u32 {
        t.on_packet_at(start.wrapping_add(k), 32, 1.0 + k as f64 * pm, &mut st);
    }
    assert!(
        st.spread_ms < 0.01 && st.jitter_ms < 0.01 && st.outages == 0 && st.lost == 0,
        "{st:?}"
    );
    assert_eq!(st.restarts, 0);
}
