#[test]
fn a_recording_is_named_by_date_room_and_code() {
    let at = crate::clock::LocalTime {
        year: 2026,
        month: 11,
        day: 16,
        hour: 9,
        minute: 3,
        second: 27,
    };
    let (folder, prefix) = super::recording_names("금요일 합주", "2N4FW8", at);
    assert_eq!(folder, "2026-11-16 0903 금요일 합주 [2N4FW8]");
    assert_eq!(prefix, "금요일 합주 0903 - ");
    // a room name with characters a file name cannot have
    let (folder, _) = super::recording_names("A/B: 합주?", "2N4FW8", at);
    assert_eq!(folder, "2026-11-16 0903 A_B_ 합주_ [2N4FW8]");
    // nor does anything in the code's place lead out of the recordings' folder
    let (folder, _) = super::recording_names("합주", r"X]\..\../Y", at);
    assert_eq!(folder, "2026-11-16 0903 합주 [X]_.._.._Y]");
    let p = |name: &str, inst: &str| gachi_proto::signal::Profile {
        name: name.into(),
        instrument: inst.into(),
        color: None,
    };
    assert_eq!(super::track_label(&p("지민", "보컬")), "지민 (보컬)");
    assert_eq!(super::track_label(&p("지민", " ")), "지민");
}

/// What a newcomer takes for the room's code from the host's welcome: a code (the host's,
/// however it is written; else the one it came in by), never markup, a path, or text that
/// showing it would cut in the middle of a character.
#[test]
fn a_newcomer_takes_only_a_code_for_the_rooms_code() {
    let room = |code: &str| gachi_proto::signal::RoomInfo {
        code: code.into(),
        name: "합주".into(),
        max_peers: 200,
        has_password: false,
    };
    assert_eq!(
        super::joined_room(&room("k7m-q2x"), "2N4FW8").code,
        "K7MQ2X"
    );
    for bad in [
        "",
        "<img src=x onerror=1>",
        r"X]\..\..\Y",
        "a가bb",
        "K7MQ2O",
        "K7MQ2XX",
    ] {
        let state = super::joined_room(&room(bad), "2n4-fw8");
        assert_eq!(state.code, "2N4FW8", "{bad:?}");
        // (what the page is told of the room is made without a hitch)
        assert_eq!(gachi_proto::code::display(&state.code), "2N4-FW8");
    }
    // (and the size is one a room can have)
    let state = super::joined_room(&room("K7MQ2X"), "2N4FW8");
    assert_eq!(state.max_peers, gachi_proto::signal::ROOM_MAX);
    assert_eq!(state.name, "합주");
}

#[test]
fn only_addresses_of_ones_own_are_banned() {
    let key = |s: &str| super::ban_key(s.parse().unwrap()).map(|k| k.to_string());
    assert_eq!(key("203.0.113.7"), Some("203.0.113.7".into()));
    // every home has a 192.168.0.x, and a carrier's shared range is not one person's
    assert_eq!(key("192.168.0.5"), None);
    assert_eq!(key("10.1.2.3"), None);
    assert_eq!(key("100.72.1.9"), None);
    // IPv6: the whole /64 (a device changes the rest by itself)
    assert_eq!(
        key("2001:db8:1:2:aaaa:bbbb:cccc:dddd"),
        Some("2001:db8:1:2::".into())
    );
    assert_eq!(key("fe80::1"), None);
}

#[test]
fn losing_our_own_connection_is_not_everyone_leaving() {
    use std::time::{Duration, Instant};
    let t = Instant::now();
    let s = Duration::from_secs;
    // two others, silent in the same second: it is us (even if our internet looked fine)
    assert!(super::is_cut_off(2, &[(t, false), (t + s(1), false)]));
    // one of two silent: that one has a problem
    assert!(!super::is_cut_off(2, &[(t, false)]));
    // two who dropped out 20 s apart: they left one by one
    assert!(!super::is_cut_off(2, &[(t, false), (t + s(20), false)]));
    // one other, silent while our internet answered: they are gone
    assert!(!super::is_cut_off(1, &[(t, false)]));
    // one other, silent while nothing answered us: it is us
    assert!(super::is_cut_off(1, &[(t, true)]));
    assert!(!super::is_cut_off(0, &[]));
}

/// The largest room messages the app can make must fit one control packet: one that
/// does not is not sent at all (and the room state carries the key the next host needs).
#[test]
fn the_biggest_room_messages_fit_a_packet() {
    use gachi_proto::audio::MAX_CONTROL_PAYLOAD;
    use gachi_proto::signal::{AudioInfo, Link, PeerInfo, Profile};
    use std::net::{IpAddr, Ipv6Addr, SocketAddr};
    let v6 = |k: u16| Ipv6Addr::new(0xfedc, 0xba98, 0x7654, 0x3210, 0xffff, 0xeeee, 0xdddd, k);
    let state = RoomState {
        code: "ABCDEF".into(),
        name: "가".repeat(super::ROOM_NAME_MAX),
        open: true,
        max_peers: 16,
        // the longest a password can be, of characters that take the most room in JSON
        password: Some("\"".repeat(super::PASSWORD_MAX)),
        host_key: Some("f".repeat(32)),
        next_id: u16::MAX,
        banned: (0..super::MAX_BANNED as u16)
            .map(|k| {
                IpAddr::V6(Ipv6Addr::new(
                    0xfedc,
                    0xba98,
                    0x7654,
                    k | 0xf000,
                    0,
                    0,
                    0,
                    0,
                ))
            })
            .collect(),
        age_ms: Some(super::ROOM_AGE_MAX_MS),
    };
    let n = PeerMsg::RoomState(super::fitting(state.clone()))
        .to_bytes()
        .len();
    println!(
        "room state: {} bytes as is, {n} as sent",
        PeerMsg::RoomState(state).to_bytes().len()
    );
    assert!(n <= MAX_CONTROL_PAYLOAD, "room state {n} bytes");
    let peer = PeerInfo {
        id: u16::MAX,
        profile: Profile {
            name: "🎸".repeat(12),
            instrument: "🎸".repeat(12),
            color: Some(15),
        },
        is_host: true,
        candidates: (0..super::MAX_CANDIDATES as u16)
            .map(|k| SocketAddr::new(IpAddr::V6(v6(k | 0xf000)), 65535))
            .collect(),
        token: u32::MAX,
        key: Some([255; 32]),
        aes: true,
        audio: Some(AudioInfo {
            input_ms: 123.456_79,
            sample_rate: 384_000,
            link: Link::Wifi,
            daw: true,
        }),
        seats: 16,
        // (the longest kind of network to name)
        nat: Some(gachi_proto::signal::NatKind::Unknown),
    };
    let n = PeerMsg::Introduce { peer }.to_bytes().len();
    println!("introduction: {n} bytes");
    assert!(n <= MAX_CONTROL_PAYLOAD, "introduction {n} bytes");
}

/// A PC that comes back in is known by its addresses; another PC is not taken for it.
#[test]
fn the_same_pc_is_known_by_its_addresses() {
    use super::same_pc;
    let a =
        |list: &[&str]| -> Vec<SocketAddr> { list.iter().map(|s| s.parse().unwrap()).collect() };
    // behind a VPN: other ports every time, the same addresses
    let first = a(&[
        "10.8.0.2:62860",
        "192.168.0.20:62860",
        "198.51.100.40:31809",
    ]);
    let again = a(&[
        "10.8.0.2:57453",
        "192.168.0.20:57453",
        "198.51.100.40:53060",
    ]);
    assert!(same_pc(&first, &again));
    // another PC behind the same router: another home address
    assert!(!same_pc(
        &a(&["192.168.0.7:1", "203.0.113.7:1"]),
        &a(&["192.168.0.8:2", "203.0.113.7:2"])
    ));
    // the same home address in another home
    assert!(!same_pc(
        &a(&["192.168.0.7:1", "203.0.113.7:1"]),
        &a(&["192.168.0.7:2", "198.51.100.3:2"])
    ));
    // no home address to tell by: not taken for the same
    assert!(!same_pc(&a(&["203.0.113.7:1"]), &a(&["203.0.113.7:2"])));
    // no public address on either side (no STUN answer), the same home address
    assert!(same_pc(&a(&["192.168.0.7:1"]), &a(&["192.168.0.7:2"])));
}

/// The screen says what really sets a peer's buffer: with manual for everyone, a card
/// that follows the room is the room's, not "auto".
#[test]
fn the_jitter_mode_shown_is_the_one_applied() {
    use super::tuning::jitter_mode;
    assert_eq!(jitter_mode(true, None), "auto");
    assert_eq!(jitter_mode(true, Some(4)), "room");
    assert_eq!(jitter_mode(false, Some(4)), "peer");
    assert_eq!(jitter_mode(false, None), "peer");
}

/// Sample rates further apart than the jitter buffer reads are told (192 kHz to 44.1 is
/// read; 384 to 44.1 is not).
#[test]
fn rates_too_far_apart_are_told() {
    use super::tuning::rates_too_far;
    assert!(!rates_too_far(192_000, 44_100));
    assert!(!rates_too_far(44_100, 192_000));
    assert!(!rates_too_far(48_000, 48_000));
    assert!(rates_too_far(384_000, 44_100));
    assert!(rates_too_far(44_100, 384_000));
    assert!(!rates_too_far(0, 48_000), "not told yet");
}

/// A loss is reported once: while nothing new is measured (the peer's audio stopped,
/// only room messages come), no report goes out.
#[test]
fn the_same_loss_is_not_reported_twice() {
    use super::tuning::fresh_loss;
    let mut st = gachi_net::PeerNetStats {
        raw_loss_recent_pct: 3.0,
        loss_windows: 4,
        ..Default::default()
    };
    let mut told = 0;
    assert_eq!(fresh_loss(&st, &mut told), Some(3.0));
    assert_eq!(fresh_loss(&st, &mut told), None, "the same figure again");
    assert_eq!(fresh_loss(&st, &mut told), None);
    st.loss_windows += 1;
    st.raw_loss_recent_pct = 0.0;
    assert_eq!(fresh_loss(&st, &mut told), Some(0.0), "measured anew");
}

/// Only the answer to the latest request for the code's connection, in the same room, as
/// its host, is taken.
#[test]
fn an_answer_about_the_code_is_taken_only_by_its_request() {
    use super::room::{gate_wanted, GateTicket};
    let t = GateTicket { session: 3, ask: 2 };
    assert!(
        gate_wanted(t, 3, 2, true),
        "the latest request, the same room, its host"
    );
    assert!(
        !gate_wanted(t, 3, 3, true),
        "a newer one since (turned off, opened anew)"
    );
    assert!(!gate_wanted(t, 4, 2, true), "another room since");
    assert!(!gate_wanted(t, 3, 2, false), "no longer its host");
}

/// A new host whose clock began after the metronome did keeps its bars where they were.
#[test]
fn a_new_host_keeps_the_bars() {
    use super::metronome::bars_from_zero;
    // 120 BPM in 4: a bar is 2 s. Beat 0 1.2 s before our clock began
    let (start, count_in) = bars_from_zero(-1_200_000, 120.0, 4, 0);
    assert_eq!(start, 800_000, "one bar on");
    assert_eq!(count_in, 0);
    // the bars of count-in gone by are gone
    assert_eq!(bars_from_zero(-1_200_000, 120.0, 4, 2), (800_000, 1));
    // further back, and a tempo with no whole µs to a bar: still on a bar line
    let (start, _) = bars_from_zero(-7_654_321, 97.0, 3, 0);
    let bar = 60_000_000.0 / 97.0 * 3.0;
    let bars = (start as f64 + 7_654_321.0) / bar;
    assert!((bars - bars.round()).abs() < 1e-5, "{bars} bars");
    assert!((start as f64) < bar);
    // already on our clock: as it was
    assert_eq!(bars_from_zero(5_000, 120.0, 4, 1), (5_000, 1));
}

/// A newcomer we never got through to, or a member gone silent, keeps its seat with us
/// but not in the connection server's count; coming back, the same PC takes it again.
#[test]
fn a_seat_left_behind_is_found_by_the_same_pc_only() {
    use super::room::{ghosts_of, seated};
    let a =
        |list: &[&str]| -> Vec<SocketAddr> { list.iter().map(|s| s.parse().unwrap()).collect() };
    let now = Instant::now();
    let here = a(&["192.168.0.20:5000", "198.51.100.40:5000"]);
    let mut peers = BTreeMap::new();
    let mut joining = entry(now);
    joining.info.candidates = here.clone();
    peers.insert(2, joining);
    // just let in, not through to us yet: its seat is taken
    assert_eq!(seated(&peers), 1);
    // it gave up on reaching us: no longer counted by the server
    peers.get_mut(&2).unwrap().added = now - Duration::from_secs(11);
    assert_eq!(seated(&peers), 0);
    // the same PC again (other ports): it takes the seat it left; another PC does not
    assert_eq!(
        ghosts_of(
            &peers,
            &a(&["192.168.0.20:6000", "198.51.100.40:6001"]),
            None
        ),
        [2]
    );
    assert!(ghosts_of(
        &peers,
        &a(&["192.168.0.21:6000", "198.51.100.40:6001"]),
        None
    )
    .is_empty());
    // got through to us: counted, and nobody's to take
    let p = peers.get_mut(&2).unwrap();
    p.route = Some(here[0]);
    assert_eq!(seated(&peers), 1);
    assert!(ghosts_of(&peers, &here, None).is_empty());
    // gone silent: free in the server's count, its own again
    peers.get_mut(&2).unwrap().lost_since = Some(now);
    assert_eq!(seated(&peers), 0);
    assert_eq!(ghosts_of(&peers, &here, None), [2]);
    // back from another network (its line changed): not known by its addresses, but by
    // the token it had in the room; another token is someone else
    let elsewhere = a(&["10.1.0.5:7000", "203.0.113.9:7000"]);
    let token = 0x5eed_0002;
    peers.get_mut(&2).unwrap().info.token = token;
    assert!(ghosts_of(&peers, &elsewhere, None).is_empty());
    assert_eq!(ghosts_of(&peers, &elsewhere, Some(token)), [2]);
    assert!(ghosts_of(&peers, &elsewhere, Some(token ^ 1)).is_empty());
    // one still here is nobody's to take, whatever token comes
    peers.get_mut(&2).unwrap().lost_since = None;
    assert!(ghosts_of(&peers, &elsewhere, Some(token)).is_empty());
}

#[test]
fn newcomers_get_a_number_nobody_has_even_at_the_end() {
    use super::next_peer_id;
    assert_eq!(next_peer_id(2, &[1]), 2);
    assert_eq!(next_peer_id(5, &[1, 2]), 5, "numbers are not reused");
    assert_eq!(next_peer_id(0, &[1, 7]), 8);
    // the last numbers: the lowest free one, no overflow
    assert_eq!(next_peer_id(u16::MAX, &[1, 2, 3]), 4);
    assert_eq!(next_peer_id(9, &[1, u16::MAX - 1]), 2);
    assert_eq!(next_peer_id(u16::MAX, &[u16::MAX]), 2);
}

#[test]
fn a_little_loss_that_repeats_calls_for_copies_too() {
    use std::time::Duration;
    let s = Duration::from_secs;
    // much loss at once: copies, off again after a clean minute
    assert_eq!(super::copies_wanted(0.4, None), Some(super::COPIES_HOLD));
    // 0.2% once (a wired link does that every ten minutes): single packets
    assert_eq!(super::copies_wanted(0.2, None), None);
    assert_eq!(super::copies_wanted(0.2, Some(s(586))), None);
    // 0.2% again within two minutes (Wi-Fi): copies, kept on over the minutes between
    assert_eq!(
        super::copies_wanted(0.2, Some(s(51))),
        Some(super::COPIES_HOLD_REPEATED)
    );
    // the next report, 2 s on, may be the same lost packet told again: not a repeat
    assert_eq!(super::copies_wanted(0.2, Some(s(2))), None);
    // no loss to speak of is no reason, however recent the last one
    assert_eq!(super::copies_wanted(0.0, Some(s(30))), None);
}

#[test]
fn copies_that_fill_the_link_are_recognised() {
    // 0.5% before; 0.4% or 1.5% with copies is the same link, 6% is a full one
    assert!(!super::copies_hurt(0.5, 0.4));
    assert!(!super::copies_hurt(0.5, 1.5));
    assert!(super::copies_hurt(0.5, 6.0));
    // a link that was bad already: only clearly more than double
    assert!(!super::copies_hurt(4.0, 7.0));
    assert!(super::copies_hurt(4.0, 9.0));
}

#[test]
fn only_a_host_left_alone_closes_the_code_on_leaving() {
    assert!(
        super::leaving_closes_code(true, 0),
        "empty room: gone at once"
    );
    assert!(
        !super::leaving_closes_code(true, 2),
        "others stay: the next host takes the code over"
    );
    assert!(
        !super::leaving_closes_code(false, 0),
        "not the host: not ours to close"
    );
}

#[tokio::test]
async fn a_cancelled_join_stops_waiting_at_once() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};
    let flag = std::sync::Arc::new(AtomicBool::new(false));
    let cancelled = {
        let f = flag.clone();
        move || f.load(Ordering::SeqCst)
    };
    // a wait like "the host has not answered yet" (15 s)
    let started = Instant::now();
    let cancel = {
        let f = flag.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            f.store(true, Ordering::SeqCst)
        })
    };
    let r = super::unless_cancelled(tokio::time::sleep(Duration::from_secs(15)), &cancelled).await;
    cancel.await.unwrap();
    assert_eq!(r, Err("cancelled".to_string()));
    assert!(
        started.elapsed() < Duration::from_millis(600),
        "gave up in {:?}",
        started.elapsed()
    );
    // not cancelled: the result comes through
    let flag = AtomicBool::new(false);
    let r = super::unless_cancelled(async { 7 }, &|| flag.load(Ordering::SeqCst)).await;
    assert_eq!(r, Ok(7));
}

/// A newcomer's request, sealed to `host` the way the app does it, with a password's
/// key in it or none.
fn sealed_join(host: &gachi_net::joinseal::JoinKey, pw: Option<&[u8; 32]>) -> SealedJoin {
    let join = JoinRequest {
        profile: gachi_proto::signal::Profile {
            name: "newcomer".into(),
            instrument: String::new(),
            color: None,
        },
        candidates: vec!["192.0.2.7:4000".parse().unwrap()],
        token: 7,
        key: [9; 32],
        aes: true,
        seats: gachi_proto::signal::ROOM_MAX,
        nat: None,
        back: None,
    };
    let plain = serde_json::to_vec(&join).unwrap();
    let (eph, sealed, _) = gachi_net::joinseal::seal(&host.public, pw, &plain).unwrap();
    SealedJoin {
        eph: gachi_proto::to_hex(&eph),
        pw: pw.is_some(),
        sealed: gachi_proto::to_hex(&sealed),
    }
}

/// Who the host lets in, and what the others are told: the right password and no
/// other; a password asked for where none was given; one stretched the way the versions
/// up to 0.8 did sent to update, and not counted as a wrong try; a host whose keys are
/// not made yet asks to come again; junk is junk.
#[test]
fn a_join_request_is_let_in_or_told_why_not() {
    use gachi_net::joinseal::{JoinKey, PasswordKeys};
    let host = JoinKey::generate();
    let keys = PasswordKeys::of("K7MQ2X", "secret");
    let wrong = PasswordKeys::of("K7MQ2X", "guess");
    let why = |r: Result<(JoinRequest, gachi_net::joinseal::OneKey), super::NotOpened>| {
        r.map(|(join, _)| join.profile.name)
            .map_err(|no| (no.kind, no.message, no.wrong_try))
    };
    let open = |sj: &SealedJoin, locked, pw| why(super::open_join(&host, sj, locked, pw));

    // a room without a password
    assert_eq!(
        open(&sealed_join(&host, None), false, None),
        Ok("newcomer".to_string())
    );
    // the right password
    assert_eq!(
        open(&sealed_join(&host, Some(&keys.now)), true, Some(&keys)),
        Ok("newcomer".to_string())
    );
    // a request that was let in, handed to the host once more (by the connection server):
    // not let in twice, and not counted as a wrong try
    let once = sealed_join(&host, Some(&keys.now));
    assert_eq!(open(&once, true, Some(&keys)), Ok("newcomer".to_string()));
    assert_eq!(
        open(&once, true, Some(&keys)),
        Err((ErrorKind::BadRequest, "잘못된 요청이에요.", false))
    );
    // none given where one is asked for
    assert_eq!(
        open(&sealed_join(&host, None), true, Some(&keys)),
        Err((
            ErrorKind::PasswordRequired,
            "비밀번호가 있는 방이에요.",
            false
        ))
    );
    // a wrong one: counted
    assert_eq!(
        open(&sealed_join(&host, Some(&wrong.now)), true, Some(&keys)),
        Err((ErrorKind::WrongPassword, "비밀번호가 맞지 않아요.", true))
    );
    // the right one, the way the versions up to 0.8 stretch it: sent to update, not counted
    assert_eq!(
        open(&sealed_join(&host, Some(&keys.before)), true, Some(&keys)),
        Err((
            ErrorKind::BadRequest,
            "앱을 최신 버전으로 업데이트해 주세요.",
            false
        ))
    );
    // a wrong one stretched that way is a wrong one
    assert_eq!(
        open(&sealed_join(&host, Some(&wrong.before)), true, Some(&keys)),
        Err((ErrorKind::WrongPassword, "비밀번호가 맞지 않아요.", true))
    );
    // the host's keys are not made yet
    assert_eq!(
        open(&sealed_join(&host, Some(&keys.now)), true, None),
        Err((
            ErrorKind::Timeout,
            "방장이 아직 준비 중이에요. 다시 시도해 주세요.",
            false
        ))
    );
    // a password given to a room that has none: the request does not open
    assert_eq!(
        open(&sealed_join(&host, Some(&keys.now)), false, None),
        Err((ErrorKind::BadRequest, "잘못된 요청이에요.", false))
    );
    // sealed to another host, or no hex at all
    let other = JoinKey::generate();
    assert_eq!(
        open(&sealed_join(&other, None), false, None),
        Err((ErrorKind::BadRequest, "잘못된 요청이에요.", false))
    );
    let mut junk = sealed_join(&host, None);
    junk.sealed = "not hex".into();
    assert_eq!(
        open(&junk, false, None),
        Err((ErrorKind::BadRequest, "잘못된 요청이에요.", false))
    );
}

#[test]
fn the_target_counts_in_the_senders_packets() {
    let ms = |pf: f32| pf / 48.0; // packet length at 48 kHz
                                  // the same network and output buffer: about the same time, whatever packets come
    let small = auto_target_ms(2.0, 0.1, ms(16.0), 1.33);
    let big = auto_target_ms(2.0, 0.1, ms(64.0), 1.33);
    assert!(
        big > small,
        "bigger packets need more room ({small} vs {big})"
    );
    assert!(
        (big - small - MARGIN_PACKETS * (ms(64.0) - ms(16.0))).abs() < 1e-4,
        "MARGIN_PACKETS packets' worth more"
    );
    // counted in each sender's own packets, it comes back to the same time (at most a
    // quarter packet more, never less)
    for (t, pf) in [(small, 16.0), (big, 64.0)] {
        let back = to_packets(t, ms(pf)) * ms(pf);
        assert!(
            back >= t && back - t < ms(pf) / 4.0 + 1e-4,
            "{t} ms in {pf}-frame packets → {back} ms"
        );
    }
    // never less than one output callback plus a packet; a bad link may go to 40 ms
    assert!(auto_target_ms(0.0, 0.0, ms(32.0), 2.67) >= 2.67 + ms(32.0));
    assert_eq!(auto_target_ms(500.0, 0.0, ms(32.0), 1.33), MAX_AUTO_MS);
    // quarter packets, rounded up
    assert_eq!(to_packets(1.0, 0.5), 2.0);
    assert_eq!(to_packets(1.1, 0.5), 2.25);
    assert_eq!(to_packets(1000.0, 0.333), MAX_TARGET_PACKETS);
}

use super::*;

#[test]
fn the_hosts_room_state_is_kept_within_what_a_room_can_be() {
    let ours = RoomState {
        code: "K7MQ2X".into(),
        name: "합주".into(),
        open: true,
        max_peers: 4,
        password: None,
        host_key: None,
        next_id: 3,
        banned: vec![],
        age_ms: None,
    };
    let wild = RoomState {
        code: "<script>".into(),
        name: format!("  {}\u{202E}\n", "가".repeat(500)),
        open: false,
        max_peers: 255,
        password: Some("p".repeat(5000)),
        host_key: Some("not a key".into()),
        next_id: 9,
        banned: (0..200u8)
            .map(|n| std::net::IpAddr::from([203, 0, 113, n]))
            .collect(),
        age_ms: Some(u64::MAX),
    };
    let got = clean_room_state(wild, &ours);
    assert_eq!(got.code, "K7MQ2X", "a code that is none: ours stays");
    assert_eq!(got.name, "가".repeat(ROOM_NAME_MAX));
    assert_eq!(got.max_peers, gachi_proto::signal::ROOM_MAX);
    assert_eq!((got.password, got.host_key), (None, None));
    assert_eq!(got.banned.len(), MAX_BANNED);
    assert_eq!(
        got.banned.last(),
        Some(&std::net::IpAddr::from([203, 0, 113, 199])),
        "the latest are kept"
    );
    assert!(!got.open);
    assert_eq!(got.age_ms, None, "a room older than any is not believed");
    // an ordinary one passes as it is
    let fine = RoomState {
        code: "ABCDEF".into(),
        host_key: Some("0f".repeat(16)),
        password: Some("pw".into()),
        max_peers: 16,
        age_ms: Some(3_600_000),
        ..ours.clone()
    };
    assert_eq!(clean_room_state(fine.clone(), &ours), fine);
    assert_eq!(
        gachi_lang::with("ko-KR", || clip_room_name("   ")),
        "새 합주방"
    );
}

fn entry(now: Instant) -> PeerEntry {
    PeerEntry {
        safety: None,
        info: PeerInfo {
            seats: 0,
            nat: None,
            id: 2,
            profile: Profile {
                name: "B".into(),
                instrument: "기타".into(),
                color: None,
            },
            is_host: false,
            candidates: vec![],
            token: 0,
            key: None,
            aes: false,
            audio: None,
        },
        handle: None,
        chats: (now, 0),
        ui: PeerUi::default(),
        route: None,
        added: Instant::now(),
        lost: false,
        lost_since: None,
        lost_offline: false,
        auto_ms: START_MS,
        raised_at: now,
        lowered_at: now,
        waiting: None,
        settled: true,
        restarts_seen: 0,
        copies_since: None,
        copies_before: 0.0,
        copies_worse: 0,
        copies_blocked: None,
        copies_hold: COPIES_HOLD,
        reported_loss: 0,
        last_loss: None,
        clean_since: None,
    }
}

#[test]
fn auto_target_rises_at_once_and_comes_down_in_a_few_steps() {
    let t0 = Instant::now();
    let at = |s: u64| t0 + Duration::from_secs(s);
    let mut p = entry(t0);
    hold_auto(&mut p, 32.0, at(1));
    assert_eq!(p.auto_ms, 32.0, "up at once");
    // the measurement wobbles below: nothing changes within the hold time
    for s in 2..6 {
        hold_auto(&mut p, 6.0, at(s));
    }
    assert_eq!(p.auto_ms, 32.0);
    // then halfway down each second, the last bit at once
    let mut seen = vec![];
    for s in 6..14 {
        hold_auto(&mut p, 6.0, at(s));
        seen.push(p.auto_ms);
    }
    assert_eq!(
        seen,
        vec![19.0, 12.5, 9.25, 7.625, 6.8125, 6.40625, 6.0, 6.0]
    );
    // needing more again restarts the hold
    hold_auto(&mut p, 10.0, at(14));
    hold_auto(&mut p, 6.0, at(17));
    assert_eq!(p.auto_ms, 10.0);
}

/// Our link changes when two looks in a row see the new one, not on one look (a card
/// roaming, a moment without an address).
#[test]
fn a_link_seen_twice_in_a_row_is_taken() {
    use gachi_proto::signal::Link::*;
    let mut link = Wired;
    let mut seen = None;
    let mut look = |now| {
        if now == link {
            seen = None;
        } else if super::tuning::link_changes(&mut seen, now) {
            link = now;
        }
        link
    };
    assert_eq!(look(Unknown), Wired, "a blink");
    assert_eq!(look(Wired), Wired);
    assert_eq!(look(Wifi), Wired);
    assert_eq!(look(Unknown), Wired, "not two of one kind");
    assert_eq!(look(Wifi), Wired);
    assert_eq!(look(Wifi), Wifi, "twice in a row");
    assert_eq!(look(Wifi), Wifi);
    assert_eq!(look(Wired), Wifi);
    assert_eq!(look(Wired), Wired);
}

/// The fixed port could not be had: the user is told which of the three it was, with the
/// port's number (a sentence no language file has comes out as its key, without one).
#[test]
fn the_notice_says_why_the_fixed_port_could_not_be_had() {
    use std::io::ErrorKind::{AddrInUse, NetworkDown, PermissionDenied};
    let say = |why| super::start::fixed_port_notice(24620, why);
    let (in_use, kept, other) = (say(AddrInUse), say(PermissionDenied), say(NetworkDown));
    assert!(in_use != kept && kept != other && other != in_use);
    for text in [&in_use, &kept, &other] {
        assert!(text.contains("24620"), "{text}");
    }
}

/// The delay shown is of the target while what waits is near it, and of what waits
/// while it is not: until it is back near.
#[test]
fn the_delay_shown_is_of_what_waits_when_that_is_not_the_target() {
    // nothing plays: the target's
    assert_eq!(shown_waiting(None, 4.0, 0), None);
    assert_eq!(shown_waiting(Some(2.0), 4.0, 0), None);
    // near the target (the measure rests anywhere in the control's band)
    assert_eq!(shown_waiting(None, 4.0, 420), None);
    assert_eq!(shown_waiting(None, 4.0, 352), None);
    // a raise not there yet, a stop being caught up with: what waits, in quarter packets
    assert_eq!(shown_waiting(None, 12.0, 262), Some(2.5));
    assert_eq!(shown_waiting(None, 4.0, 1010), Some(10.0));
    // …until it is back within a quarter packet
    assert_eq!(shown_waiting(Some(10.0), 4.0, 440), Some(4.5));
    assert_eq!(shown_waiting(Some(4.5), 4.0, 424), None);
    assert_eq!(shown_waiting(None, 4.0, 440), None);
}

/// What someone says of where they are reached is kept as far as a peer can be there, and
/// no longer than the list we knock through.
#[test]
fn addresses_that_are_no_peers_are_not_kept() {
    use super::clip_candidates;
    let a =
        |list: &[&str]| -> Vec<SocketAddr> { list.iter().map(|s| s.parse().unwrap()).collect() };
    assert_eq!(
        clip_candidates(a(&[
            "239.255.255.250:1900",
            "192.168.0.20:40000",
            "255.255.255.255:40000",
            "[ff02::1]:40000",
            "203.0.113.9:40000",
            "0.0.0.0:40000",
            "203.0.113.9:0",
            "[2001:db8::9]:40000",
            "127.0.0.1:40000",
        ])),
        a(&[
            "192.168.0.20:40000",
            "203.0.113.9:40000",
            "[2001:db8::9]:40000",
            "127.0.0.1:40000",
        ])
    );
    // (the ones that are no peers take no place among the twelve)
    let mut many = a(&["224.0.0.251:5353"; 12]);
    many.extend((1..=20u16).map(|k| SocketAddr::from(([203, 0, 113, 9], 40_000 + k))));
    let kept = clip_candidates(many);
    assert_eq!(kept.len(), super::MAX_CANDIDATES);
    assert_eq!(kept[0], "203.0.113.9:40001".parse().unwrap());
}
