use super::*;
use std::time::Duration;

/// A local stand-in for a public STUN server: answers Binding requests with the sender's
/// address.
fn spawn_stun() -> String {
    let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = sock.local_addr().unwrap();
    thread::spawn(move || {
        let mut buf = [0u8; 576];
        while let Ok((n, from)) = sock.recv_from(&mut buf) {
            if n >= 20 {
                let txid: [u8; 12] = buf[8..20].try_into().unwrap();
                let _ = sock.send_to(&stun::response(&txid, from), from);
            }
        }
    });
    addr.to_string()
}

fn cfg(id: PeerId) -> NetConfig {
    NetConfig {
        my_id: id,
        sample_rate: 48_000,
        packet_frames: 32,
        format: SampleFormat::Pcm24,
        punch_timeout: NetConfig::DEFAULT_PUNCH_TIMEOUT,
        upnp: false, // never touch the real router from tests
        peer_timeout: NetConfig::DEFAULT_PEER_TIMEOUT,
    }
}

fn start_with(stun: &str, cfg: NetConfig) -> Net {
    let g = Gathered::gather(&[stun.to_string()]).unwrap();
    Net::start(g, cfg).unwrap()
}

fn start(stun: &str, id: PeerId) -> Net {
    start_with(stun, cfg(id))
}

fn wait_connected(net: &Net, id: PeerId) -> SocketAddr {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Some(NetEvent::Connected { id: got, addr }) = net.try_event() {
            assert_eq!(got, id);
            return addr;
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("peer {id} never connected");
}

#[test]
fn gathering_asks_stun_for_the_public_address() {
    let stun = spawn_stun();
    let g = Gathered::gather(&["unreachable.invalid:3478".into(), stun]).unwrap();
    let public = g.public.expect("the second STUN server answered");
    assert_eq!(public.port(), g.socket.port());
    assert!(g.candidates.contains(&public));
    // nobody answers: still usable on the LAN
    let none = Gathered::gather(&["127.0.0.1:9".into()]).unwrap();
    assert!(none.public.is_none());
}

#[test]
fn two_peers_punch_and_stream_audio() {
    let stun = spawn_stun();
    let a = start(&stun, 1);
    let b = start(&stun, 2);
    assert!(!a.candidates.is_empty(), "STUN should give a candidate");

    let (a_tx, _a_rx) = rtrb::RingBuffer::<Frame>::new(64);
    let (b_tx, mut b_rx) = rtrb::RingBuffer::<Frame>::new(64);
    a.add_peer(2, a_tx);
    b.add_peer(1, b_tx);
    a.set_candidates(2, b.candidates.clone(), b.token, b.peer_key());
    b.set_candidates(1, a.candidates.clone(), a.token, a.peer_key());

    wait_connected(&a, 2);
    wait_connected(&b, 1);

    send_and_check(&a, &mut b_rx);

    // RTT shows up after a ping round (pings are sealed too)
    // (wait for it: a busy machine running other tests can delay a round)
    let t = std::time::Instant::now();
    while a.stats(2).unwrap().rtt_ms.is_none() && t.elapsed() < Duration::from_secs(5) {
        thread::sleep(Duration::from_millis(50));
    }
    assert!(a.stats(2).unwrap().rtt_ms.is_some());

    // same process, same clock: the measured offset is about zero
    let off = a
        .stats(2)
        .unwrap()
        .clock_offset_us
        .expect("offset measured");
    assert!(off.abs() < 2_000, "offset {off} µs");
}

fn wait_event(net: &Net, f: impl Fn(&NetEvent) -> bool) -> NetEvent {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Some(ev) = net.try_event() {
            if f(&ev) {
                return ev;
            }
        }
        thread::sleep(Duration::from_millis(2));
    }
    panic!("event never came");
}

#[test]
fn room_messages_arrive_in_order_and_bye_is_heard() {
    let (a, b, _b_rx) = connected_pair(&spawn_stun());
    for i in 0..50u32 {
        a.send_control(2, format!("msg {i}").into_bytes());
    }
    let mut got = Vec::new();
    while got.len() < 50 {
        if let NetEvent::Control { id, data } =
            wait_event(&b, |e| matches!(e, NetEvent::Control { .. }))
        {
            assert_eq!(id, 1);
            got.push(String::from_utf8(data).unwrap());
        }
    }
    assert_eq!(got, (0..50).map(|i| format!("msg {i}")).collect::<Vec<_>>());

    // a leaves on purpose: b hears about it right away
    drop(a);
    assert!(matches!(
        wait_event(&b, |e| matches!(e, NetEvent::PeerLeft { .. })),
        NetEvent::PeerLeft { id: 1 }
    ));
}

#[test]
fn silent_peer_is_reported_lost() {
    let stun = spawn_stun();
    let quick = |id| NetConfig {
        peer_timeout: Duration::from_millis(400),
        ..cfg(id)
    };
    let a = start_with(&stun, quick(1));
    let b = start_with(&stun, quick(2));
    let (a_tx, _) = rtrb::RingBuffer::<Frame>::new(8);
    let (b_tx, _) = rtrb::RingBuffer::<Frame>::new(8);
    a.add_peer(2, a_tx);
    b.add_peer(1, b_tx);
    a.set_candidates(2, b.candidates.clone(), b.token, b.peer_key());
    b.set_candidates(1, a.candidates.clone(), a.token, a.peer_key());
    wait_connected(&a, 2);
    // a ping round: a has heard b at least once (waits longer on a busy machine)
    let t = Instant::now();
    while a.stats(2).unwrap().rtt_ms.is_none() && t.elapsed() < Duration::from_secs(5) {
        thread::sleep(Duration::from_millis(50));
    }
    // b goes quiet without a goodbye (it simply stops talking to a)
    b.remove_peer(1);
    assert!(matches!(
        wait_event(&a, |e| matches!(e, NetEvent::PeerLost { .. })),
        NetEvent::PeerLost { id: 2, .. }
    ));
}

/// Connects a and b directly; returns b's ring for audio from a.
fn connected_pair(stun: &str) -> (Net, Net, rtrb::Consumer<Frame>) {
    let a = start(stun, 1);
    let b = start(stun, 2);
    let (a_tx, _) = rtrb::RingBuffer::<Frame>::new(64);
    let (b_tx, b_rx) = rtrb::RingBuffer::<Frame>::new(64);
    a.add_peer(2, a_tx);
    b.add_peer(1, b_tx);
    a.set_candidates(2, b.candidates.clone(), b.token, b.peer_key());
    b.set_candidates(1, a.candidates.clone(), a.token, a.peer_key());
    wait_connected(&a, 2);
    wait_connected(&b, 1);
    (a, b, b_rx)
}

/// The fixed port of the settings: a room opened on a chosen port tells that port in every
/// address, has it for as long as it lasts (a second socket and a second room on it are
/// refused: the app then takes any port, which works), is where a peer finds us, and lets
/// go of it the moment the room is left: one entered again at once is on the same port.
#[test]
fn a_chosen_port_is_the_rooms_until_it_is_left() {
    let stun = spawn_stun();
    let port = Sock::bind().unwrap().port(); // (free a moment ago)
    let open = |port, id| {
        let g = Gathered::gather_on(std::slice::from_ref(&stun), port)?;
        Net::start(g, cfg(id))
    };
    for round in 0..2 {
        let a =
            open(port, 1).unwrap_or_else(|e| panic!("round {round}: the port is not free: {e}"));
        assert!(!a.candidates.is_empty());
        assert!(
            a.candidates.iter().all(|c| c.port() == port),
            "{:?}",
            a.candidates
        );
        let sender = a.sender(); // (as the engine holds one)
        assert!(Sock::bind_on(port).is_err(), "a second socket on the port");
        assert!(open(port, 3).is_err(), "a second room on the port");
        let any = open(0, 3).expect("any port, as the app takes then");
        assert!(any.candidates.iter().all(|c| c.port() != port));
        drop(any);

        let b = start(&stun, 2);
        let (a_tx, _) = rtrb::RingBuffer::<Frame>::new(64);
        let (b_tx, _b_rx) = rtrb::RingBuffer::<Frame>::new(64);
        a.add_peer(2, a_tx);
        b.add_peer(1, b_tx);
        a.set_candidates(2, b.candidates.clone(), b.token, b.peer_key());
        b.set_candidates(1, a.candidates.clone(), a.token, a.peer_key());
        wait_connected(&a, 2);
        assert_eq!(wait_connected(&b, 1).port(), port);

        // left, the engine first and then the network, as the app lets go of a room
        let left = Instant::now();
        drop(sender);
        drop(a);
        let again = open(port, 1).expect("the port is free the moment the room is left");
        println!(
            "round {round}: port {port} closed and opened again in {:.1?}",
            left.elapsed()
        );
        assert!(again.candidates.iter().all(|c| c.port() == port));
    }
    assert_eq!(Sock::bind_on(port).expect("free in the end").port(), port);
}

/// Memory over a long room: two peers stream audio and room messages to each other while
/// others come and go many times a second (each with its own keys, punching, stats). What
/// the process holds must level off, not grow with every one who came and went.
/// Run alone (it measures the whole process):
/// `cargo test -p gachi-net --release --lib -- --ignored --exact tests::memory_levels_off_while_people_come_and_go --nocapture`
/// (`GACHI_SOAK_SECS` for longer than 40 s)
#[test]
#[ignore]
fn memory_levels_off_while_people_come_and_go() {
    let secs: u64 = std::env::var("GACHI_SOAK_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(40);
    let (a, b, mut b_rx) = connected_pair(&spawn_stun());
    let mut sender = a.sender();
    let mut f = Frame {
        channels: 2,
        frames: 32,
        ..Frame::EMPTY
    };
    let start = Instant::now();
    let (mut seq, mut next_id, mut churned) = (0u32, 100u16, 0u32);
    let mut last_churn = Instant::now();
    let mut visitor: Option<PeerId> = None;
    let mut samples = Vec::new();
    let mut next_sample = Duration::from_secs(5);
    while start.elapsed() < Duration::from_secs(secs) {
        // ~1000 audio packets a second, a room message now and then
        for _ in 0..2 {
            f.seq = seq;
            seq = seq.wrapping_add(1);
            sender.send(&f);
        }
        if seq % 100 == 0 {
            a.send_control(2, vec![7u8; 200]);
        }
        while b_rx.pop().is_ok() {}
        while a.try_event().is_some() {}
        while b.try_event().is_some() {}
        // someone comes in and goes again, every 50 ms
        if last_churn.elapsed() >= Duration::from_millis(50) {
            last_churn = Instant::now();
            if let Some(id) = visitor.take() {
                b.remove_peer(id);
                churned += 1;
            } else {
                let id = next_id;
                next_id = next_id.wrapping_add(1).max(100);
                let (tx, _) = rtrb::RingBuffer::<Frame>::new(64);
                b.add_peer(id, tx);
                let key = crypto::PeerKey {
                    public: crypto::Identity::generate().public,
                    aes: false,
                };
                b.set_candidates(id, a.candidates.clone(), rand::random(), key);
                b.send_control(id, vec![1u8; 100]);
                visitor = Some(id);
            }
        }
        if start.elapsed() >= next_sample {
            next_sample += Duration::from_secs(5);
            let live = alloc_guard::live_bytes();
            println!(
                "{:>4} s: {:>9} bytes held, {churned} came and went",
                start.elapsed().as_secs(),
                live
            );
            samples.push(live);
        }
        thread::sleep(Duration::from_millis(2));
    }
    // from 10 s on (everything warmed up) to the end
    let (first, last) = (samples[1], *samples.last().unwrap());
    let per_visit = (last - first) as f64
        / (churned as f64 * (samples.len() - 2) as f64 / samples.len() as f64).max(1.0);
    println!(
        "grew {} bytes after warm-up ({per_visit:.0} per one who came and went)",
        last - first
    );
    assert!(
        last - first < 64 * 1024,
        "held {first} at 10 s, {last} at the end: grows"
    );
}

#[test]
fn drops_unencrypted_and_wrongly_keyed_audio() {
    let (a, b, mut b_rx) = connected_pair(&spawn_stun());
    let b_addr = *b.candidates.first().unwrap();

    // an attacker spoofing a's socket: plain audio packet, then one sealed with another key
    let mut plain = [0u8; audio::MAX_PACKET];
    let n = audio::encode_audio(&mut plain, 1, 99, 1, SampleFormat::Pcm16, &[0.9; 32]);
    a.socket.send_to(&plain[..n], b_addr).unwrap();
    let stranger = crypto::Identity::generate()
        .session_with(1, 2, &b.peer_key())
        .unwrap();
    let mut wire = [0u8; audio::MAX_SEALED];
    let len = stranger.seal(1, &plain[..n], &mut wire);
    a.socket.send_to(&wire[..len], b_addr).unwrap();
    thread::sleep(Duration::from_millis(200));
    assert!(b_rx.pop().is_err(), "forged audio must not reach the mixer");

    // a replayed genuine packet is accepted once only
    let keys = a.routes.load().first().map(|r| r.2.clone()).unwrap();
    let len = keys.seal(1, &plain[..n], &mut wire);
    a.socket.send_to(&wire[..len], b_addr).unwrap();
    a.socket.send_to(&wire[..len], b_addr).unwrap();
    thread::sleep(Duration::from_millis(200));
    assert!(b_rx.pop().is_ok());
    assert!(b_rx.pop().is_err(), "replay dropped");
}

fn send_and_check(from: &Net, to_rx: &mut rtrb::Consumer<Frame>) {
    let mut sender = from.sender();
    let mut f = Frame {
        seq: 7,
        channels: 2,
        frames: 32,
        ..Frame::EMPTY
    };
    f.data[..64]
        .iter_mut()
        .enumerate()
        .for_each(|(i, s)| *s = i as f32 / 100.0);
    // (sent again every 100 ms until it is there: what is checked is that the connection
    // carries audio, and one datagram can be lost on a busy machine, the tests running side
    // by side. It failed once that way. The receiver keeps one copy of a sequence number)
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut resend = Instant::now();
    let got = loop {
        if Instant::now() >= resend {
            sender.send(&f);
            resend += Duration::from_millis(100);
        }
        if let Ok(frame) = to_rx.pop() {
            break frame;
        }
        assert!(Instant::now() < deadline, "audio never arrived");
        thread::sleep(Duration::from_millis(2));
    };
    assert_eq!((got.seq, got.frames, got.channels), (7, 32, 2));
    assert!((got.data[10] - 0.10).abs() < 1e-5);
}

#[test]
fn unreachable_peer_is_reported_not_relayed() {
    let stun = spawn_stun();
    let quick = |id| NetConfig {
        punch_timeout: Duration::from_millis(300),
        ..cfg(id)
    };
    let a = start_with(&stun, quick(1));
    let b = start_with(&stun, quick(2));
    let (a_tx, _) = rtrb::RingBuffer::<Frame>::new(8);
    a.add_peer(2, a_tx);
    // addresses nobody listens on: punching cannot get through
    a.set_candidates(
        2,
        vec!["127.0.0.1:9".parse().unwrap()],
        b.token,
        b.peer_key(),
    );
    assert!(matches!(
        wait_event(&a, |e| matches!(e, NetEvent::PunchFailed { .. })),
        NetEvent::PunchFailed { id: 2 }
    ));
    assert!(
        a.routes.load().is_empty(),
        "no route, nothing is sent anywhere"
    );
}

#[test]
fn ignores_punch_with_wrong_token() {
    let stun = spawn_stun();
    let a = start(&stun, 1);
    let b = start(&stun, 2);
    let (a_tx, _) = rtrb::RingBuffer::<Frame>::new(8);
    let (b_tx, _) = rtrb::RingBuffer::<Frame>::new(8);
    a.add_peer(2, a_tx);
    b.add_peer(1, b_tx);
    // b expects a wrong token from a, and a never punches toward b
    b.set_candidates(
        1,
        a.candidates.clone(),
        a.token.wrapping_add(1),
        a.peer_key(),
    );
    thread::sleep(Duration::from_millis(400));
    assert!(a.try_event().is_none());
}

#[test]
fn connects_over_ipv6() {
    let stun = spawn_stun();
    let a = start(&stun, 1);
    let b = start(&stun, 2);
    if !a.socket.is_dual_stack() {
        eprintln!("no IPv6 on this machine; skipping");
        return;
    }
    // offer only IPv6 loopback addresses, so the route can only be IPv6
    let v6 = |n: &Net| {
        vec![SocketAddr::new(
            std::net::Ipv6Addr::LOCALHOST.into(),
            n.socket.port(),
        )]
    };
    let (a_tx, _) = rtrb::RingBuffer::<Frame>::new(64);
    let (b_tx, mut b_rx) = rtrb::RingBuffer::<Frame>::new(64);
    a.add_peer(2, a_tx);
    b.add_peer(1, b_tx);
    a.set_candidates(2, v6(&b), b.token, b.peer_key());
    b.set_candidates(1, v6(&a), a.token, a.peer_key());
    assert!(wait_connected(&a, 2).is_ipv6());
    assert!(a.routes.load().iter().all(|r| r.1.is_ipv6()));
    send_and_check(&a, &mut b_rx);
}

#[test]
fn copies_on_a_lossy_link_arrive_once() {
    let (a, b, mut b_rx) = connected_pair(&spawn_stun());
    a.set_redundancy(2, true);
    thread::sleep(Duration::from_millis(50)); // the routes are republished
    let mut sender = a.sender();
    for seq in 0..20u32 {
        let mut f = Frame {
            seq,
            channels: 2,
            frames: 32,
            ..Frame::EMPTY
        };
        f.data[0] = seq as f32;
        sender.send(&f);
        thread::sleep(Duration::from_millis(1));
    }
    thread::sleep(Duration::from_millis(200));
    let mut got = Vec::new();
    while let Ok(f) = b_rx.pop() {
        got.push(f.seq);
    }
    // every packet once: the late copies (2 packets behind) are recognised and dropped
    assert_eq!(got, (0..20).collect::<Vec<_>>());
    drop(b);
}

/// Random bytes, and random bytes behind a valid header (so they get past the first
/// checks): what an attacker or a broken router could send.
fn junk(rng: &mut impl rand::Rng) -> Vec<u8> {
    use rand::RngExt;
    let len = rng.random_range(0..1600);
    let mut b: Vec<u8> = (0..len).map(|_| rng.random()).collect();
    if len >= 2 && rng.random_bool(0.7) {
        b[0] = audio::MAGIC;
        b[1] = rng.random_range(0..12);
    }
    b
}

#[test]
fn parsers_survive_random_input() {
    use rand::{RngExt, SeedableRng};
    let mut rng = rand::rngs::StdRng::seed_from_u64(0x9ac41);
    let keys = crypto::Identity::generate()
        .session_with(
            1,
            2,
            &crypto::PeerKey {
                public: crypto::Identity::generate().public,
                aes: true,
            },
        )
        .unwrap();
    let join = joinseal::JoinKey::generate();
    let mut out = [0u8; audio::MAX_PACKET];
    let mut samples = [0f32; audio::MAX_FRAMES * audio::MAX_CHANNELS];
    for i in 0..50_000 {
        let b = junk(&mut rng);
        match audio::decode(&b) {
            Ok(audio::Packet::Audio {
                header, payload, ..
            }) => {
                audio::decode_samples(&header, payload, &mut samples);
            }
            Ok(audio::Packet::Sealed {
                counter, aad, body, ..
            }) => {
                assert!(
                    keys.open(counter, aad, body, &mut out).is_none(),
                    "random bytes never authenticate"
                );
            }
            _ => {}
        }
        let _ = gachi_proto::peer::PeerMsg::from_bytes(&b);
        let _ = stun::parse_response(&b, &[0; 12]);
        if b.len() >= 32 && i % 25 == 0 {
            let eph: [u8; 32] = b[..32].try_into().unwrap();
            assert!(join.open(&eph, None, &b[32..]).is_err());
        }
    }
    // JSON-shaped junk for the room messages
    for s in [
        "{}",
        r#"{"t":"chat"}"#,
        r#"{"t":"chat","text":1}"#,
        r#"{"t":"link_report","raw_loss":"x"}"#,
        "[",
        "null",
    ] {
        assert!(
            gachi_proto::peer::PeerMsg::from_bytes(s.as_bytes()).is_none(),
            "{s}"
        );
    }
    let _ = rng.random::<u8>();
}

/// Packets as they really are, a little wrong: a bit flipped, a byte changed, cut short,
/// longer than they say. Random bytes seldom get past the first look at a header; these
/// reach the code behind it. Nothing may panic, read past its input, or pass for real:
/// what was sealed and then changed never opens.
///
/// 200,000 of them here; `GACHI_FUZZ_ROUNDS=30000000 cargo test -p gachi-net --release
/// mutated` for a long look.
#[test]
fn parsers_survive_mutated_packets() {
    use rand::{RngExt, SeedableRng};
    let rounds: u64 = std::env::var("GACHI_FUZZ_ROUNDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(200_000);
    let mut rng = rand::rngs::StdRng::seed_from_u64(0x5eed_9ac4);
    let (a, b) = (crypto::Identity::generate(), crypto::Identity::generate());
    let peer = |i: &crypto::Identity| crypto::PeerKey {
        public: i.public,
        aes: true,
    };
    let (ka, kb) = (
        a.session_with(1, 2, &peer(&b)).unwrap(),
        b.session_with(2, 1, &peer(&a)).unwrap(),
    );

    // one of each kind of packet, as the app sends them
    let samples: Vec<f32> = (0..128).map(|k| (k as f32 * 0.37).sin() * 0.5).collect();
    let mut seeds: Vec<Vec<u8>> = Vec::new();
    let mut buf = [0u8; audio::MAX_WIRE];
    for (ch, format, n) in [
        (2, audio::SampleFormat::Pcm16, 64),
        (1, audio::SampleFormat::Pcm24, 32),
        (2, audio::SampleFormat::Pcm24, 128),
    ] {
        let len = audio::encode_audio(&mut buf, 1, 77, ch, format, &samples[..n]);
        seeds.push(buf[..len].to_vec());
        // …and sealed, as it travels
        let plain = buf[..len].to_vec();
        let sealed = ka.seal(1, &plain, &mut buf);
        seeds.push(buf[..sealed].to_vec());
    }
    let n = audio::encode_ping(&mut buf, 1, 5, 123_456);
    seeds.push(buf[..n].to_vec());
    let n = audio::encode_control(&mut buf, 1, 9, br#"{"t":"chat","text":"hi"}"#);
    seeds.push(buf[..n].to_vec());
    let n = audio::encode_control_ack(&mut buf, 1, 9);
    seeds.push(buf[..n].to_vec());
    let n = audio::encode_punch(&mut buf, false, 1, 0xDEAD_BEEF);
    seeds.push(buf[..n].to_vec());
    let n = audio::encode_bye(&mut buf, 1);
    seeds.push(buf[..n].to_vec());
    let mut kem = [0u8; audio::MAX_KEM];
    let n = audio::encode_kem(&mut kem, false, 1, 0xDEAD_BEEF, a.kem_key().unwrap());
    seeds.push(kem[..n].to_vec());
    let n = audio::encode_kem(&mut kem, true, 1, 0xDEAD_BEEF, &[3u8; audio::KEM_CT_LEN]);
    seeds.push(kem[..n].to_vec());
    // a STUN answer (binding success, XOR-MAPPED-ADDRESS) for the transaction below
    let txid = [7u8; 12];
    let mut stun_ok = vec![0x01, 0x01, 0x00, 0x0C, 0x21, 0x12, 0xA4, 0x42];
    stun_ok.extend_from_slice(&txid);
    stun_ok.extend_from_slice(&[
        0x00, 0x20, 0x00, 0x08, 0x00, 0x01, 0x11, 0x2B, 0xE1, 0xBA, 0xA5, 0x61,
    ]);
    assert!(
        stun::parse_response(&stun_ok, &txid).is_some(),
        "the seed is a real answer"
    );
    seeds.push(stun_ok);
    // room messages and what the connection server says, as text
    let texts: Vec<Vec<u8>> = [
        r#"{"t":"chat","text":"hello"}"#,
        r#"{"t":"status","audio":{"input_ms":1.5,"sample_rate":48000,"link":"wired"},"safety":2}"#,
        r#"{"t":"gone","id":3}"#,
        r#"{"t":"link_report","raw_loss":0.5,"loss":0.1}"#,
        r#"{"t":"error","kind":"not_found","message":"x"}"#,
        r#"{"t":"host","join_key":"00","locked":true}"#,
        r#"{"t":"nearby","rooms":[{"code":"K7MQ2X","name":"a","host":"b","locked":false,"members":1,"max_peers":4}]}"#,
    ]
    .iter()
    .map(|t| t.as_bytes().to_vec())
    .collect();

    let join = joinseal::JoinKey::generate();
    let mut out = [0u8; audio::MAX_PACKET];
    let mut frames = [0f32; audio::MAX_FRAMES * audio::MAX_CHANNELS];
    let mut opened = 0u64;
    for round in 0..rounds {
        let text = round % 6 == 5;
        let pool = if text { &texts } else { &seeds };
        let mut m = pool[rng.random_range(0..pool.len())].clone();
        // one to three changes
        let mut changed = false;
        for _ in 0..rng.random_range(1..=3) {
            match rng.random_range(0..6) {
                0 if !m.is_empty() => {
                    let i = rng.random_range(0..m.len());
                    m[i] ^= 1 << rng.random_range(0..8);
                    changed = true;
                }
                1 if !m.is_empty() => {
                    let i = rng.random_range(0..m.len());
                    m[i] = [0x00, 0xFF, 0x7F, 0x80, rng.random()][rng.random_range(0..5)];
                    changed = true;
                }
                2 if !m.is_empty() => {
                    m.truncate(rng.random_range(0..m.len()));
                    changed = true;
                }
                3 => {
                    let more = rng.random_range(1..40);
                    m.extend((0..more).map(|_| rng.random::<u8>()));
                    changed = true;
                }
                4 if m.len() > 4 => {
                    // (two bytes at once near the front: where lengths and counts sit)
                    let i = rng.random_range(0..m.len().min(24) - 1);
                    let v: u16 = [0, 1, 0xFFFF, 0x8000, rng.random()][rng.random_range(0..5)];
                    m[i..i + 2].copy_from_slice(&v.to_le_bytes());
                    changed = true;
                }
                _ => {}
            }
        }
        match audio::decode(&m) {
            Ok(audio::Packet::Audio {
                header, payload, ..
            }) => {
                audio::decode_samples(&header, payload, &mut frames);
            }
            Ok(audio::Packet::Sealed {
                counter, aad, body, ..
            }) => {
                if let Some(n) = kb.open(counter, aad, body, &mut out) {
                    // (only what was not changed, or changed back, opens)
                    assert!(
                        !changed || seeds.contains(&m),
                        "a changed packet opened: {m:02x?}"
                    );
                    opened += 1;
                    if let Ok(audio::Packet::Audio {
                        header, payload, ..
                    }) = audio::decode(&out[..n])
                    {
                        audio::decode_samples(&header, payload, &mut frames);
                    }
                }
            }
            // (the ML-KEM library gets whatever has the right length: a key that is none
            // is turned down, a ciphertext that is none gives keys that open nothing)
            Ok(audio::Packet::KemOffer { key, .. }) => {
                let _ = a.hybrid_to(1, 2, &peer(&b), key);
            }
            Ok(audio::Packet::KemAnswer { ct, .. }) => {
                let _ = b.hybrid_from(2, 1, &peer(&a), ct);
            }
            _ => {}
        }
        let _ = audio::peek_sender(&m);
        let _ = gachi_proto::peer::PeerMsg::from_bytes(&m);
        let _ = serde_json::from_slice::<gachi_proto::signal::FromWorker>(&m);
        let _ = serde_json::from_slice::<gachi_proto::signal::ToWorker>(&m);
        let _ = stun::parse_response(&m, &txid);
        if round % 50 == 0 && m.len() >= 32 {
            let eph: [u8; 32] = m[..32].try_into().unwrap();
            assert!(join.open(&eph, None, &m[32..]).is_err());
        }
    }
    // (an unchanged sealed packet is among them now and then: the opening itself works)
    let _ = opened;
}

#[test]
fn junk_packets_do_not_disturb_a_connection() {
    use rand::SeedableRng;
    let (a, b, mut b_rx) = connected_pair(&spawn_stun());
    let b_addr = *b.candidates.first().unwrap();
    let route_before = a.routes.load().first().map(|r| r.1);
    // a stranger floods b with junk while a and b talk
    let attacker = UdpSocket::bind("127.0.0.1:0").unwrap();
    let mut rng = rand::rngs::StdRng::seed_from_u64(7);
    for _ in 0..5_000 {
        let _ = attacker.send_to(&junk(&mut rng), b_addr);
    }
    // and replays/forges with a's real sender id from its own address
    let mut fake = [0u8; audio::MAX_SEALED];
    fake[0] = audio::MAGIC;
    fake[1] = 10; // sealed
    fake[2] = 1;
    for _ in 0..500 {
        let _ = attacker.send_to(&fake[..64], b_addr);
    }
    thread::sleep(Duration::from_millis(200));
    while b_rx.pop().is_ok() {}
    send_and_check(&a, &mut b_rx);
    assert_eq!(
        a.routes.load().first().map(|r| r.1),
        route_before,
        "junk never moves a route"
    );
    let b_route = b.routes.load().first().map(|r| r.1);
    assert_ne!(
        b_route,
        Some(attacker.local_addr().unwrap()),
        "unauthenticated packets never move a route"
    );
}

#[test]
fn public_address_on_the_pc_means_no_router() {
    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    assert!(behind_router(ip("192.168.0.7")));
    assert!(behind_router(ip("10.1.2.3")));
    assert!(behind_router(ip("100.72.1.9")), "carrier NAT");
    assert!(!behind_router(ip("203.0.113.5")), "straight on the modem");
    assert!(!behind_router(ip("100.128.0.1")));
}

#[test]
fn a_peer_back_with_the_same_key_keeps_its_counter() {
    let (a, b, _b_rx) = connected_pair(&spawn_stun());
    let keys = |n: &Net| n.routes.load().first().map(|r| r.2.clone()).unwrap();
    let before = keys(&a);
    // a drops b and takes it in again (same session, same key)
    a.remove_peer(2);
    let (tx, _) = rtrb::RingBuffer::<Frame>::new(8);
    a.add_peer(2, tx);
    a.set_candidates(2, b.candidates.clone(), b.token, b.peer_key());
    wait_connected(&a, 2);
    // the same keys (send counter going on), not new ones starting again at 0
    assert!(
        Arc::ptr_eq(&before, &keys(&a)),
        "keys were derived anew: nonces would repeat"
    );
}

#[test]
fn punches_cannot_pull_a_live_route_away() {
    let (a, b, _b_rx) = connected_pair(&spawn_stun());
    let route = |n: &Net| n.routes.load().first().map(|r| r.1).unwrap();
    // a talks to b sealed (pings) so b has heard a recently
    let t = Instant::now();
    while b.stats(1).unwrap().rtt_ms.is_none() && t.elapsed() < Duration::from_secs(5) {
        thread::sleep(Duration::from_millis(50));
    }
    let before = route(&b);
    // someone who saw a's token (it travels in the clear in punches) punches b as "a"
    let mallory = UdpSocket::bind("127.0.0.1:0").unwrap();
    let mut out = [0u8; 32];
    let n = audio::encode_punch(&mut out, false, 1, a.token);
    let b_addr = *b.candidates.first().unwrap();
    for _ in 0..5 {
        mallory.send_to(&out[..n], b_addr).unwrap();
        let n = audio::encode_punch(&mut out, true, 1, a.token);
        mallory.send_to(&out[..n], b_addr).unwrap();
    }
    thread::sleep(Duration::from_millis(200));
    assert_eq!(route(&b), before, "b still sends a's audio to a");
    assert_ne!(route(&b), mallory.local_addr().unwrap());
}

#[test]
fn a_roundabout_first_path_moves_to_a_more_direct_one() {
    let stun = spawn_stun();
    let a = start(&stun, 1);
    let b = start(&stun, 2);
    if !a.socket.is_dual_stack() || !b.socket.is_dual_stack() {
        return; // no IPv6 on this machine: nothing to rank against
    }
    let v6 = |n: &Net| SocketAddr::new("::1".parse().unwrap(), n.socket.port());
    let v4 = |n: &Net| SocketAddr::new("127.0.0.1".parse().unwrap(), n.socket.port());
    let (a_tx, _a_rx) = rtrb::RingBuffer::<Frame>::new(64);
    let (b_tx, _b_rx) = rtrb::RingBuffer::<Frame>::new(64);
    a.add_peer(2, a_tx);
    b.add_peer(1, b_tx);
    // first only the roundabout path (IPv6 ranks below "on our network")
    a.set_candidates(2, vec![v6(&b)], b.token, b.peer_key());
    b.set_candidates(1, vec![v6(&a)], a.token, a.peer_key());
    assert_eq!(wait_connected(&a, 2), v6(&b));
    // then the room tells the direct one too, shortly after connecting
    a.set_candidates(2, vec![v6(&b), v4(&b)], b.token, b.peer_key());
    b.set_candidates(1, vec![v6(&a), v4(&a)], a.token, a.peer_key());
    let route = |n: &Net| n.routes.load().first().map(|r| r.1);
    let t = Instant::now();
    while (route(&a) != Some(v4(&b)) || route(&b) != Some(v4(&a)))
        && t.elapsed() < Duration::from_secs(4)
    {
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(route(&a), Some(v4(&b)), "a moved to the direct path");
    assert_eq!(route(&b), Some(v4(&a)), "and b with it");
}

/// Sending runs on the input audio callback: encode, seal and send_to, single and doubled
/// (copies on a lossy link), without asking the allocator for anything.
#[test]
fn sending_does_not_allocate() {
    let (a, _b, _b_rx) = connected_pair(&spawn_stun());
    let mut sender = a.sender();
    let mut frame = Frame {
        channels: 2,
        frames: 32,
        ..Frame::EMPTY
    };
    frame.data[..64].fill(0.25);
    for doubled in [false, true] {
        a.set_redundancy(2, doubled);
        thread::sleep(Duration::from_millis(100));
        for seq in 0..8 {
            frame.seq = seq; // (first calls: the history fills)
            sender.send(&frame);
        }
        let calls = crate::alloc_guard::count(|| {
            for seq in 8..2000 {
                frame.seq = seq;
                sender.send(&frame);
            }
        });
        assert_eq!(
            calls, 0,
            "send (doubled: {doubled}) asked the allocator {calls} times"
        );
    }
}

/// Leaving: from the moment `stop_audio` returns, nothing of our sound reaches the room,
/// from the engine's sender or one a device reopen made, copies on a lossy link included,
/// while both keep being called as an audio callback would.
#[test]
fn leaving_stops_every_sender_at_once() {
    let (a, _b, mut b_rx) = connected_pair(&spawn_stun());
    a.set_redundancy(2, true);
    thread::sleep(Duration::from_millis(300));
    let stopped = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    // two callbacks, as the room's engine and a reopened one: +0.25 until the stop has
    // returned, −0.25 after (what must never arrive)
    let callbacks: Vec<_> = [a.sender(), a.sender()]
        .into_iter()
        .enumerate()
        .map(|(i, mut sender)| {
            let (stopped, done) = (stopped.clone(), done.clone());
            thread::spawn(move || {
                let mut f = Frame {
                    channels: 2,
                    frames: 32,
                    ..Frame::EMPTY
                };
                let mut seq = i as u32 * 1_000_000;
                while !done.load(Ordering::SeqCst) {
                    let after = stopped.load(Ordering::SeqCst);
                    f.data[..64].fill(if after { -0.25 } else { 0.25 });
                    f.seq = seq;
                    seq += 1;
                    sender.send(&f);
                    thread::sleep(Duration::from_micros(300));
                }
            })
        })
        .collect();
    // sound arrives while the room goes on
    let t = Instant::now();
    let mut before = 0;
    while t.elapsed() < Duration::from_millis(300) {
        if b_rx.pop().is_ok() {
            before += 1;
        }
    }
    assert!(before > 100, "only {before} packets came before leaving");
    assert!(a.stop_audio(), "a send under way was not waited out");
    stopped.store(true, Ordering::SeqCst);
    assert!(a.audio_stopped());
    // what was on its way before the stop comes in; after that, nothing
    thread::sleep(Duration::from_millis(100));
    let mut late = Vec::new();
    while let Ok(f) = b_rx.pop() {
        late.push(f.data[0]);
    }
    assert!(
        late.iter().all(|&s| s > 0.0),
        "sound from after the stop arrived: {late:?}"
    );
    let t = Instant::now();
    let mut after = 0;
    while t.elapsed() < Duration::from_millis(400) {
        if b_rx.pop().is_ok() {
            after += 1;
        }
    }
    done.store(true, Ordering::SeqCst);
    callbacks.into_iter().for_each(|c| c.join().unwrap());
    assert_eq!(after, 0, "{after} packets came after leaving");
}

/// From the sender's call to the packet in the receiver's mixer ring: the receive thread
/// must pick each one up at once (it waits on the socket, not on a timer). Prints the
/// figures (`cargo test -p gachi-net arrival -- --nocapture`).
#[test]
fn audio_reaches_the_mixer_ring_at_once() {
    let (a, _b, mut b_rx) = connected_pair(&spawn_stun());
    thread::sleep(Duration::from_millis(300));
    while b_rx.pop().is_ok() {}
    let mut sender = a.sender();
    let mut f = Frame {
        channels: 2,
        frames: 32,
        ..Frame::EMPTY
    };
    let mut took = Vec::new();
    for seq in 0..300u32 {
        f.seq = seq;
        let t = Instant::now();
        sender.send(&f);
        // (spun on: sleeping between looks would measure the sleep)
        while b_rx.pop().is_err() {
            if t.elapsed() > Duration::from_millis(100) {
                break;
            }
            std::hint::spin_loop();
        }
        took.push(t.elapsed().as_micros() as u64);
        thread::sleep(Duration::from_millis(2));
    }
    took.sort_unstable();
    let at = |q: f64| took[((took.len() - 1) as f64 * q) as usize];
    println!(
        "arrival µs: p50 {} p90 {} p99 {} max {}",
        at(0.5),
        at(0.9),
        at(0.99),
        at(1.0)
    );
    assert!(at(0.5) < 2_000, "half the packets took over 2 ms: {took:?}");
    assert!(at(0.99) < 20_000, "p99 {} µs", at(0.99));
}

/// The started socket does not wait: a send the system has no room for is dropped instead
/// of holding up the audio callback (see `Sock::set_nonblocking`).
#[cfg(windows)]
#[test]
fn the_socket_never_waits() {
    let a = start(&spawn_stun(), 1);
    let mut buf = [0u8; 64];
    let t = Instant::now();
    let r = a.socket.recv_from(&mut buf);
    assert!(
        matches!(&r, Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
        "{r:?}"
    );
    assert!(
        t.elapsed() < Duration::from_millis(3),
        "a read waited {:?}",
        t.elapsed()
    );
}

/// With nothing to read the receive thread waits on the socket: it must not spin (the
/// socket no longer waits by itself). Measured as the thread's own CPU time over a second.
#[cfg(windows)]
#[test]
fn an_idle_receive_thread_does_not_spin() {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::GetThreadTimes;
    let a = start(&spawn_stun(), 1);
    let handle = a.thread.as_ref().unwrap().as_raw_handle();
    let cpu = || {
        let z = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut c, mut e, mut k, mut u) = (z, z, z, z);
        // SAFETY: the handle of a thread that lives as long as `a`; four valid out-pointers
        assert_ne!(
            unsafe { GetThreadTimes(handle as _, &mut c, &mut e, &mut k, &mut u) },
            0
        );
        let t = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) / 10; // µs
        t(k) + t(u)
    };
    thread::sleep(Duration::from_millis(200));
    let before = cpu();
    thread::sleep(Duration::from_secs(1));
    let used = cpu() - before;
    assert!(
        used < 100_000,
        "the idle receive thread used {used} µs of CPU in a second"
    );
}

/* ───────────── behind routers (see `nat_sim`) ───────────── */

mod behind_routers {
    use super::*;
    use crate::nat_sim::{reachable, stun_at, Filter, Mapping, Nat};
    use std::net::Ipv4Addr;

    fn lo(n: u8) -> Ipv4Addr {
        Ipv4Addr::new(127, 0, 0, n)
    }

    /// A peer behind `nat`: it asks the STUN servers through it, as it would at home.
    fn behind(nat: &Nat, stuns: &[SocketAddr], id: PeerId) -> Net {
        let servers: Vec<String> = stuns.iter().map(|s| nat.view(*s).to_string()).collect();
        start_with_servers(&servers, id)
    }

    fn start_with_servers(servers: &[String], id: PeerId) -> Net {
        let g = Gathered::gather(servers).unwrap();
        Net::start(g, cfg(id)).unwrap()
    }

    /// Two peers, each behind its router, told of each other as the room tells them (the
    /// addresses each announced, as the other's router shows them). Two STUN servers, as
    /// the app asks: that is how a router that changes ports per destination is noticed.
    fn pair(na: &Nat, nb: &Nat) -> (Net, Net, rtrb::Consumer<Frame>) {
        let stuns = [stun_at(lo(10)), stun_at(lo(11))];
        let a = behind(na, &stuns, 1);
        let b = behind(nb, &stuns, 2);
        let (a_tx, _) = rtrb::RingBuffer::<Frame>::new(64);
        let (b_tx, b_rx) = rtrb::RingBuffer::<Frame>::new(64);
        a.add_peer(2, a_tx);
        b.add_peer(1, b_tx);
        a.set_candidates(2, reachable(&b.candidates, nb, na), b.token, b.peer_key());
        b.set_candidates(1, reachable(&a.candidates, na, nb), a.token, a.peer_key());
        (a, b, b_rx)
    }

    /// Connected, or punching gave up (`None`), within the punch timeout.
    fn outcome(net: &Net) -> Option<SocketAddr> {
        let deadline = Instant::now() + NetConfig::DEFAULT_PUNCH_TIMEOUT + Duration::from_secs(2);
        while Instant::now() < deadline {
            match net.try_event() {
                Some(NetEvent::Connected { addr, .. }) => return Some(addr),
                Some(NetEvent::PunchFailed { .. }) => return None,
                _ => thread::sleep(Duration::from_millis(5)),
            }
        }
        panic!("neither connected nor gave up");
    }

    fn connects(na: Nat, nb: Nat) {
        let (a, b, mut b_rx) = pair(&na, &nb);
        assert!(outcome(&a).is_some(), "a did not get through");
        assert!(outcome(&b).is_some(), "b did not get through");
        thread::sleep(Duration::from_millis(100));
        while b_rx.pop().is_ok() {}
        send_and_check(&a, &mut b_rx);
    }

    fn home(ip: u8) -> Nat {
        Nat::new(lo(ip), Mapping::Independent, Filter::AddressPort)
    }

    fn symmetric(ip: u8) -> Nat {
        Nat::new(lo(ip), Mapping::PerDestination, Filter::AddressPort)
    }

    /// The common case: two homes, each router port restricted (it lets in only what
    /// answers what was sent).
    #[test]
    fn home_router_to_home_router() {
        connects(home(20), home(21));
    }

    #[test]
    fn open_router_to_home_router() {
        connects(
            Nat::new(lo(22), Mapping::Independent, Filter::Open),
            home(23),
        );
    }

    #[test]
    fn address_restricted_router_to_home_router() {
        connects(
            Nat::new(lo(24), Mapping::Independent, Filter::Address),
            home(25),
        );
    }

    /// A phone's hotspot (a carrier that changes ports per destination, in order) to a
    /// home: the home side knocks on the ports the hotspot will use next.
    #[test]
    fn hotspot_to_home_router() {
        connects(symmetric(26), home(27));
    }

    /// A hotspot whose ports cannot be guessed, to a home router that only lets in what
    /// answers what it sent: nobody can get in. To one that lets in anything from an
    /// address it sent to (address restricted, or a port opened by UPnP), it gets through.
    #[test]
    fn unguessable_hotspot_needs_the_home_side_open() {
        let random = || Nat::new(lo(30), Mapping::PerDestinationRandom, Filter::AddressPort);
        let (a, b, _) = pair(&random(), &home(31));
        assert_eq!(
            (outcome(&a), outcome(&b)),
            (None, None),
            "port restricted home: no way in"
        );
        drop((a, b));
        connects(
            random(),
            Nat::new(lo(32), Mapping::Independent, Filter::Address),
        );
    }

    /// The router forgets its mappings mid-session (restarted, or a carrier NAT moved us):
    /// what one side sends goes out from a new public port, which the other side's router
    /// does not let in, and nothing gets back either. The side that moved must know it is
    /// its own silence (the app then comes back in through the room); the other side sees
    /// a peer that went away.
    #[test]
    fn a_router_that_forgets_its_mappings_is_noticed_by_its_own_side() {
        let (na, nb) = (home(33), home(34));
        let (a, b, _) = pair(&na, &nb);
        assert!(outcome(&a).is_some() && outcome(&b).is_some());
        thread::sleep(Duration::from_millis(300));
        na.rebind();
        let deadline = Instant::now() + Duration::from_secs(15);
        let (mut a_lost, mut b_lost) = (None, None);
        while Instant::now() < deadline && (a_lost.is_none() || b_lost.is_none()) {
            if let Some(NetEvent::PeerLost { online, .. }) = a.try_event() {
                a_lost = Some(online);
            }
            if let Some(NetEvent::PeerLost { online, .. }) = b.try_event() {
                b_lost = Some(online);
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            a_lost,
            Some(false),
            "a's address moved: its own silence (as if offline)"
        );
        assert_eq!(b_lost, Some(true), "b's internet is fine: a went away");
    }

    /// The STUN server that told us our address no longer answers (it is down, or not
    /// reached from where we are), and a peer goes silent: the other server is asked, and
    /// its answer says that the silence is the peer's. (One server alone was asked: with
    /// it silent too, we counted as offline.)
    #[test]
    fn a_stun_server_gone_silent_does_not_make_us_offline() {
        let (na, nb) = (home(37), home(38));
        // (the first of the two: the one that tells both their address; up until told)
        let up = Arc::new(AtomicBool::new(true));
        let first = {
            let sock = UdpSocket::bind((lo(12), 0)).unwrap();
            let (addr, up) = (sock.local_addr().unwrap(), up.clone());
            thread::spawn(move || {
                let mut buf = [0u8; 576];
                while let Ok((n, from)) = sock.recv_from(&mut buf) {
                    if n >= 20 && up.load(Ordering::SeqCst) {
                        let txid: [u8; 12] = buf[8..20].try_into().unwrap();
                        let _ = sock.send_to(&stun::response(&txid, from), from);
                    }
                }
            });
            addr
        };
        let stuns = [first, stun_at(lo(13))];
        let (a, b) = (behind(&na, &stuns, 1), behind(&nb, &stuns, 2));
        let (a_tx, _) = rtrb::RingBuffer::<Frame>::new(64);
        let (b_tx, _b_rx) = rtrb::RingBuffer::<Frame>::new(64);
        a.add_peer(2, a_tx);
        b.add_peer(1, b_tx);
        a.set_candidates(2, reachable(&b.candidates, &nb, &na), b.token, b.peer_key());
        b.set_candidates(1, reachable(&a.candidates, &na, &nb), a.token, a.peer_key());
        assert!(outcome(&a).is_some() && outcome(&b).is_some());
        thread::sleep(Duration::from_millis(300));
        // the server goes down, and b's router forgets b: for a, b is gone
        up.store(false, Ordering::SeqCst);
        nb.rebind();
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut a_lost = None;
        while Instant::now() < deadline && a_lost.is_none() {
            if let Some(NetEvent::PeerLost { online, .. }) = a.try_event() {
                a_lost = Some(online);
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(a_lost, Some(true), "a's internet is fine: b went away");
    }

    /// A path that breaks right after connecting, before anything sealed came through: the
    /// peer must still be reported silent (it was never "heard", so it never was).
    #[test]
    fn a_peer_never_heard_after_connecting_still_goes_silent() {
        let (na, nb) = (home(35), home(36));
        let (a, _b, _) = pair(&na, &nb);
        assert!(outcome(&a).is_some());
        na.rebind();
        let deadline = Instant::now() + Duration::from_secs(14);
        while Instant::now() < deadline {
            if let Some(NetEvent::PeerLost { .. }) = a.try_event() {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("never reported silent");
    }

    /// Two people behind the same carrier NAT (two homes, or two phones, of one provider):
    /// each can reach the other only at the carrier's public address, which only works if
    /// the carrier's router sends that back in ("hairpinning"). Without it, punching gives
    /// up and says so.
    #[test]
    fn two_behind_one_carrier_nat() {
        let carrier = || Nat::new(lo(40), Mapping::Independent, Filter::AddressPort);
        let cgn = carrier();
        connects(cgn.clone(), cgn);
        let cgn = carrier().without_hairpin();
        let (a, b, _) = pair(&cgn, &cgn);
        assert_eq!((outcome(&a), outcome(&b)), (None, None));
    }

    /// Two hotspots whose ports cannot be guessed: neither knows where the other will be
    /// let in. Punching must give up and say so (no relay).
    ///
    /// (Not two that hand their ports out in order: those do meet when each one's next
    /// port is the one the other guessed, see the test below, and here the order in which
    /// a router maps what a host sends at once is decided by its threads. With the ports
    /// in order this test failed now and then, when the whole workspace was tested at once.)
    #[test]
    fn hotspot_to_hotspot_gives_up() {
        let random = |ip| Nat::new(lo(ip), Mapping::PerDestinationRandom, Filter::AddressPort);
        let (na, nb) = (random(28), random(29));
        let (a, b, _) = pair(&na, &nb);
        assert_eq!(outcome(&a), None, "a should have given up");
        assert_eq!(outcome(&b), None, "b should have given up");
        // (the routers did turn the knocking away: nothing went around them)
        assert!(na.filtered() > 0 && nb.filtered() > 0);
    }

    /// Two hotspots that hand their ports out in order can meet: each knocks on the port
    /// the other will use next, and when that is the very next thing each router maps, the
    /// two knocks meet. Each side is told only the other's first guessed address here, so
    /// that it is (told all of them, which one a router maps first is up to its threads).
    #[test]
    fn hotspots_with_ports_in_order_meet_when_the_guess_is_next() {
        let (na, nb) = (symmetric(48), symmetric(49));
        let stuns = [stun_at(lo(10)), stun_at(lo(11))];
        let a = behind(&na, &stuns, 1);
        let b = behind(&nb, &stuns, 2);
        let (a_tx, _) = rtrb::RingBuffer::<Frame>::new(64);
        let (b_tx, _b_rx) = rtrb::RingBuffer::<Frame>::new(64);
        a.add_peer(2, a_tx);
        b.add_peer(1, b_tx);
        // (as announced: the address the first server saw, then the guesses)
        let first_guess = |c: Vec<SocketAddr>| c.into_iter().skip(1).take(1).collect::<Vec<_>>();
        a.set_candidates(
            2,
            first_guess(reachable(&b.candidates, &nb, &na)),
            b.token,
            b.peer_key(),
        );
        b.set_candidates(
            1,
            first_guess(reachable(&a.candidates, &na, &nb)),
            a.token,
            a.peer_key(),
        );
        assert!(outcome(&a).is_some(), "a did not get through");
        assert!(outcome(&b).is_some(), "b did not get through");
    }
}

/// The ML-KEM exchange between two peers (see `recv::Pq`).
mod kem {
    use super::*;
    use gachi_proto::audio::{KEM_CT_LEN, MAX_KEM};

    /// A peer as the versions before 0.11 are: X25519 alone, and deaf to offers.
    fn start_old(stun: &str, id: PeerId) -> Net {
        let g = Gathered::gather(&[stun.to_string()]).unwrap().before_0_11();
        Net::start(g, cfg(id)).unwrap()
    }

    /// Tells `net` of `of` as the room does. Returns where `of`'s audio comes out.
    fn introduce(net: &Net, of: &Net) -> rtrb::Consumer<Frame> {
        let (tx, rx) = rtrb::RingBuffer::<Frame>::new(64);
        net.add_peer(of.cfg.my_id, tx);
        net.set_candidates(of.cfg.my_id, of.candidates.clone(), of.token, of.peer_key());
        rx
    }

    /// The keys `net`'s audio thread seals with for `peer`, once it has them.
    fn keys_for(net: &Net, peer: PeerId) -> Arc<PeerCrypto> {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(r) = net.routes.load().iter().find(|r| r.0 == peer) {
                return r.2.clone();
            }
            assert!(Instant::now() < deadline, "never got keys for peer {peer}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// A packet of audio with this sequence number gets from `from` into `rx` (sent again
    /// every 50 ms: the receiver takes one copy).
    fn audio_arrives(from: &Net, rx: &mut rtrb::Consumer<Frame>, seq: u32) {
        let mut sender = from.sender();
        let f = Frame {
            seq,
            channels: 2,
            frames: 32,
            ..Frame::EMPTY
        };
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut resend = Instant::now();
        loop {
            if Instant::now() >= resend {
                sender.send(&f);
                resend += Duration::from_millis(50);
            }
            while let Ok(got) = rx.pop() {
                if got.seq == seq {
                    return;
                }
            }
            assert!(Instant::now() < deadline, "audio {seq} never arrived");
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn two_peers_of_this_version_seal_with_keys_from_both_secrets() {
        let stun = spawn_stun();
        let (a, b) = (start(&stun, 1), start(&stun, 2));
        let (mut a_rx, mut b_rx) = (introduce(&a, &b), introduce(&b, &a));
        wait_connected(&a, 2);
        wait_connected(&b, 1);
        // (the app is told of the peer only once there are keys: see `Receiver::set_route`)
        assert!(a.routes.load().iter().any(|r| r.0 == 2));
        assert!(keys_for(&a, 2).hybrid() && keys_for(&b, 1).hybrid());
        audio_arrives(&a, &mut b_rx, 1);
        audio_arrives(&b, &mut a_rx, 1);
        let t = Instant::now();
        while !(a.stats(2).unwrap().hybrid && b.stats(1).unwrap().hybrid) {
            assert!(t.elapsed() < Duration::from_secs(5), "the app is not told");
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// With the lower id and with the higher one (the one that would offer, and the one
    /// that would answer).
    #[test]
    fn a_peer_on_an_older_version_is_met_with_x25519_keys() {
        for (old_id, new_id) in [(1, 2), (2, 1)] {
            let stun = spawn_stun();
            let (old, new) = (start_old(&stun, old_id), start(&stun, new_id));
            let (mut old_rx, mut new_rx) = (introduce(&old, &new), introduce(&new, &old));
            wait_connected(&old, new_id);
            wait_connected(&new, old_id);
            let (k_old, k_new) = (keys_for(&old, new_id), keys_for(&new, old_id));
            assert!(!k_old.hybrid() && !k_new.hybrid());
            assert_eq!(k_old.cipher(), k_new.cipher());
            audio_arrives(&old, &mut new_rx, 1);
            audio_arrives(&new, &mut old_rx, 1);
            assert!(!new.stats(old_id).unwrap().hybrid);
        }
    }

    #[test]
    fn offers_and_answers_made_up_later_change_no_keys() {
        let stun = spawn_stun();
        let (a, b) = (start(&stun, 1), start(&stun, 2));
        let (mut a_rx, mut b_rx) = (introduce(&a, &b), introduce(&b, &a));
        audio_arrives(&a, &mut b_rx, 1);
        audio_arrives(&b, &mut a_rx, 1);
        let (k_a, k_b) = (keys_for(&a, 2), keys_for(&b, 1));

        // someone who saw the punch tokens go by, from the peers' own addresses: an answer
        // for b (the higher id), an offer for a
        let mut out = [0u8; MAX_KEM];
        let n = audio::encode_kem(&mut out, true, 1, a.token, &[0x55; KEM_CT_LEN]);
        a.socket.send_to(&out[..n], b.candidates[0]).unwrap();
        let other = crypto::Identity::generate();
        let n = audio::encode_kem(&mut out, false, 2, b.token, other.kem_key().unwrap());
        b.socket.send_to(&out[..n], a.candidates[0]).unwrap();
        thread::sleep(Duration::from_millis(300));

        assert!(Arc::ptr_eq(&k_a, &keys_for(&a, 2)));
        assert!(Arc::ptr_eq(&k_b, &keys_for(&b, 1)));
        audio_arrives(&a, &mut b_rx, 2);
        audio_arrives(&b, &mut a_rx, 2);
    }

    /// An answer nobody asked for, before the two have met: the keys from it open nothing,
    /// and the real answer replaces them.
    #[test]
    fn a_made_up_answer_that_came_first_gives_way_to_the_real_one() {
        let stun = spawn_stun();
        let (a, b) = (start(&stun, 1), start(&stun, 2));
        let mut b_rx = introduce(&b, &a);
        thread::sleep(Duration::from_millis(100));
        let mut out = [0u8; MAX_KEM];
        let n = audio::encode_kem(&mut out, true, 1, a.token, &[0x55; KEM_CT_LEN]);
        a.socket.send_to(&out[..n], b.candidates[0]).unwrap();
        thread::sleep(Duration::from_millis(100));

        let mut a_rx = introduce(&a, &b);
        audio_arrives(&a, &mut b_rx, 1);
        audio_arrives(&b, &mut a_rx, 1);
        assert!(keys_for(&a, 2).hybrid() && keys_for(&b, 1).hybrid());
    }

    /// One side forgets the peer for longer than it keeps a departed peer's keys, and meets
    /// it again; the other never noticed. Whichever of the two it is, they come to the
    /// same keys again. (Takes ~15 s: the keys are kept for 5 s in tests.)
    #[test]
    fn a_side_that_forgot_the_keys_gets_keys_again() {
        for forgets in [1, 2] {
            let stun = spawn_stun();
            let (a, b) = (start(&stun, 1), start(&stun, 2));
            let (mut a_rx, mut b_rx) = (introduce(&a, &b), introduce(&b, &a));
            audio_arrives(&a, &mut b_rx, 1);
            audio_arrives(&b, &mut a_rx, 1);

            let (x, y) = if forgets == 1 { (&a, &b) } else { (&b, &a) };
            x.remove_peer(y.cfg.my_id);
            thread::sleep(Duration::from_millis(5300));
            let mut x_rx = introduce(x, y);
            let y_rx = if forgets == 1 { &mut b_rx } else { &mut a_rx };
            audio_arrives(x, y_rx, 2);
            audio_arrives(y, &mut x_rx, 2);
            assert!(keys_for(x, y.cfg.my_id).hybrid() && keys_for(y, x.cfg.my_id).hybrid());
        }
    }
}

/// Packets the system will not take are counted (the receive thread logs them): here a
/// route the socket cannot send to (IPv6 on the tests' IPv4 socket), every packet, the
/// copies too.
#[test]
fn audio_the_system_refuses_is_counted() {
    let (a, _b, _b_rx) = connected_pair(&spawn_stun());
    let routes = a.routes.load_full();
    let (id, _, keys, _) = routes[0].clone();
    let mut sender = a.sender();
    let mut f = Frame {
        channels: 2,
        frames: 32,
        ..Frame::EMPTY
    };
    for (copies, sends) in [(false, 10u64), (true, 10)] {
        let before = a.send_failed.load(Ordering::Relaxed);
        a.routes.store(Arc::new(vec![(
            id,
            "[::1]:9".parse().unwrap(),
            keys.clone(),
            copies,
        )]));
        for seq in 0..sends as u32 {
            f.seq = seq;
            sender.send(&f);
        }
        let failed = a.send_failed.load(Ordering::Relaxed) - before;
        // (the copies come from the packets sent before: there are, by now)
        let want = if copies { 2 * sends } else { sends };
        assert_eq!(failed, want, "copies {copies}");
    }
}

/* ───────────── network adapters turned off (see `adapters`) ───────────── */

mod adapters_off {
    use super::*;
    use std::net::Ipv4Addr;

    /// The address of the adapter the tests turn off (a VPN mesh both peers are on).
    const MESH_IP: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 9, 9, 9));

    fn at(port: u16) -> SocketAddr {
        SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port)
    }

    /// Another way between two peers on this PC, as a second network both are on is: what
    /// `a` sends to the first address reaches `b` from the second, and the other way
    /// round. Nothing passes until `open` says so.
    fn second_way(a: SocketAddr, b: SocketAddr, open: Arc<AtomicBool>) -> (SocketAddr, SocketAddr) {
        second_way_on(Ipv4Addr::LOCALHOST, a, b, open)
    }

    /// As [`second_way`], with its two ends at `ip` (another of this PC's own addresses:
    /// a network of its own, as the system's routes go by address).
    fn second_way_on(
        ip: Ipv4Addr,
        a: SocketAddr,
        b: SocketAddr,
        open: Arc<AtomicBool>,
    ) -> (SocketAddr, SocketAddr) {
        let for_a = Arc::new(UdpSocket::bind((ip, 0)).unwrap());
        let for_b = Arc::new(UdpSocket::bind((ip, 0)).unwrap());
        let ends = (for_a.local_addr().unwrap(), for_b.local_addr().unwrap());
        for (from, out, to) in [(for_a.clone(), for_b.clone(), b), (for_b, for_a, a)] {
            let open = open.clone();
            thread::spawn(move || {
                let mut buf = [0u8; 2048];
                loop {
                    match from.recv_from(&mut buf) {
                        Ok((n, _)) if open.load(Ordering::Relaxed) => {
                            let _ = out.send_to(&buf[..n], to);
                        }
                        Ok(_) => {}
                        // (Windows: an earlier send found nobody there)
                        Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {}
                        Err(_) => break,
                    }
                }
            });
        }
        ends
    }

    fn always() -> Arc<AtomicBool> {
        Arc::new(AtomicBool::new(true))
    }

    /// The system's routes as `a` has them: toward `mesh` through the mesh's adapter,
    /// everywhere else from this PC's own address. `off`: the adapters turned off from the
    /// start.
    fn routes_of_a(off: &[&str], mesh: SocketAddr) -> adapters::Paths {
        let cards = vec![adapters::Adapter {
            name: "Mesh".into(),
            description: String::new(),
            index: 0,
            ips: vec![MESH_IP],
            internet: false,
        }];
        adapters::Paths::asking(off, cards, move |to| {
            Some(if to == mesh {
                MESH_IP
            } else {
                Ipv4Addr::LOCALHOST.into()
            })
        })
    }

    fn turn_off(net: &Net, off: &[&str]) {
        let ips = if off.is_empty() {
            vec![]
        } else {
            vec![MESH_IP]
        };
        let off = off.iter().map(|s| s.to_string()).collect();
        let on = Vec::new();
        net.ctl_tx.send(Ctl::Adapters { off, ips, on }).unwrap();
    }

    fn quick(id: PeerId) -> NetConfig {
        NetConfig {
            punch_timeout: Duration::from_millis(600),
            peer_timeout: Duration::from_millis(600),
            ..cfg(id)
        }
    }

    fn route(n: &Net) -> Option<SocketAddr> {
        n.routes.load().first().map(|r| r.1)
    }

    fn done(net: &Net) -> NetEvent {
        wait_event(net, |e| {
            matches!(e, NetEvent::Connected { .. } | NetEvent::PunchFailed { .. })
        })
    }

    /// Two peers, a (1) and b (2), not told of each other yet, with two ways between them:
    /// "the mesh" (always there) and "the home network" (once the returned switch is on).
    /// a's system reaches the mesh's addresses through the mesh's adapter. Gives, for each
    /// way, the address a reaches b at and the one b reaches a at.
    #[allow(clippy::type_complexity)]
    fn two_ways(
        off: &[&str],
    ) -> (
        Net,
        Net,
        rtrb::Consumer<Frame>,
        (SocketAddr, SocketAddr),
        (SocketAddr, SocketAddr),
        Arc<AtomicBool>,
    ) {
        two_ways_with(off, false)
    }

    /// The mesh's network, where it is one of its own (see [`two_ways_with`]).
    const MESH_NET: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 2);

    /// As [`two_ways`]. `around`: another of a's adapters leads to the mesh's network as
    /// well, as Wi-Fi does to the router a cable is plugged into: a's system is asked for
    /// that way, and the socket told where to send from.
    #[allow(clippy::type_complexity)]
    fn two_ways_with(
        off: &[&str],
        around: bool,
    ) -> (
        Net,
        Net,
        rtrb::Consumer<Frame>,
        (SocketAddr, SocketAddr),
        (SocketAddr, SocketAddr),
        Arc<AtomicBool>,
    ) {
        let stun = spawn_stun();
        let mut ga = Gathered::gather(std::slice::from_ref(&stun)).unwrap();
        let b = start_with(&stun, quick(2));
        let (a_at, b_at) = (at(ga.socket.port()), at(b.socket.port()));
        let home_open = Arc::new(AtomicBool::new(false));
        let mesh = match around {
            true => second_way_on(MESH_NET, a_at, b_at, always()),
            false => second_way(a_at, b_at, always()),
        };
        let home = second_way(a_at, b_at, home_open.clone());
        ga.paths = routes_of_a(off, mesh.0);
        if around {
            let from = crate::sock::Source {
                ip: Ipv4Addr::LOCALHOST.into(),
                index: 0,
            };
            ga.paths = (ga.paths)
                .reaching(move |to, _| (to.ip() == IpAddr::V4(MESH_NET)).then_some(from))
                .telling(ga.socket.sources());
        }
        let a = Net::start(ga, quick(1)).unwrap();
        let (a_tx, _) = rtrb::RingBuffer::<Frame>::new(64);
        let (b_tx, b_rx) = rtrb::RingBuffer::<Frame>::new(64);
        a.add_peer(2, a_tx);
        b.add_peer(1, b_tx);
        (a, b, b_rx, mesh, home, home_open)
    }

    /// The mesh's adapter is turned off at a, and the mesh is the only way: neither side
    /// connects (a does not answer what comes over it either, so b takes it for no way).
    /// With the home network there as well, they meet on it.
    #[test]
    fn nothing_goes_through_an_adapter_turned_off() {
        let (a, b, mut b_rx, mesh, home, home_open) = two_ways(&["Mesh"]);
        a.set_candidates(2, vec![mesh.0], b.token, b.peer_key());
        b.set_candidates(1, vec![mesh.1], a.token, a.peer_key());
        assert!(matches!(done(&a), NetEvent::PunchFailed { id: 2 }));
        assert!(matches!(done(&b), NetEvent::PunchFailed { id: 1 }));
        assert!(route(&a).is_none() && route(&b).is_none());
        home_open.store(true, Ordering::Relaxed);
        a.set_candidates(2, vec![mesh.0, home.0], b.token, b.peer_key());
        b.set_candidates(1, vec![mesh.1, home.1], a.token, a.peer_key());
        assert_eq!(wait_connected(&a, 2), home.0);
        assert_eq!(wait_connected(&b, 1), home.1);
        send_and_check(&a, &mut b_rx);
        assert_eq!((route(&a), route(&b)), (Some(home.0), Some(home.1)));
    }

    /// The mesh's adapter is turned off at a, the mesh is the only way, and another of
    /// a's adapters leads to the mesh's network as well: a goes around through that one,
    /// and the two meet, where a reached nobody (a cable unticked, with Wi-Fi to the same
    /// router ticked). What a sends there, audio too, is sent from the address the socket
    /// is told; with the adapter ticked again it is told none, and the path stays.
    #[test]
    fn a_way_turned_off_is_gone_around_through_another_adapter() {
        let (a, b, mut b_rx, mesh, _home, _open) = two_ways_with(&["Mesh"], true);
        a.set_candidates(2, vec![mesh.0], b.token, b.peer_key());
        b.set_candidates(1, vec![mesh.1], a.token, a.peer_key());
        assert_eq!(wait_connected(&a, 2), mesh.0);
        assert_eq!(wait_connected(&b, 1), mesh.1);
        let here: IpAddr = Ipv4Addr::LOCALHOST.into();
        assert_eq!(a.sends_from(MESH_NET.into()), Some(here));
        assert_eq!(a.sends_from(here), None, "the system's own way was in use");
        send_and_check(&a, &mut b_rx);

        turn_off(&a, &[]);
        let t = Instant::now();
        while a.sends_from(MESH_NET.into()).is_some() {
            assert!(
                t.elapsed() < Duration::from_secs(2),
                "still told an address"
            );
            thread::sleep(Duration::from_millis(10));
        }
        // (the path is looked at again with the adapters: it is one in use as it was)
        thread::sleep(Duration::from_millis(300));
        assert_eq!((route(&a), route(&b)), (Some(mesh.0), Some(mesh.1)));
    }

    /// With every adapter on, the same two meet over the mesh (the way that is there
    /// first), and stay on it when the home network comes: as before there was a list.
    /// Then the mesh's adapter is turned off at a, in the room: a leaves that path and
    /// finds b on the home network, and b follows. Turned on again, nothing moves back.
    #[test]
    fn an_adapter_turned_off_in_the_room_moves_the_path() {
        let (a, b, mut b_rx, mesh, home, home_open) = two_ways(&[]);
        a.set_candidates(2, vec![mesh.0, home.0], b.token, b.peer_key());
        b.set_candidates(1, vec![mesh.1, home.1], a.token, a.peer_key());
        assert_eq!(wait_connected(&a, 2), mesh.0);
        assert_eq!(wait_connected(&b, 1), mesh.1);
        home_open.store(true, Ordering::Relaxed);
        thread::sleep(Duration::from_millis(300));
        assert_eq!((route(&a), route(&b)), (Some(mesh.0), Some(mesh.1)));

        turn_off(&a, &["Mesh"]);
        assert_eq!(wait_connected(&a, 2), home.0);
        let t = Instant::now();
        while route(&b) != Some(home.1) && t.elapsed() < Duration::from_secs(3) {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(route(&b), Some(home.1), "b followed a to the home network");
        while b_rx.pop().is_ok() {}
        send_and_check(&a, &mut b_rx);
        // (neither was told the other is gone: the move took less than the time for that)
        thread::sleep(Duration::from_millis(700));
        while let Some(e) = a.try_event().or_else(|| b.try_event()) {
            assert!(
                !matches!(e, NetEvent::PeerLost { .. } | NetEvent::PunchFailed { .. }),
                "{e:?}"
            );
        }

        turn_off(&a, &[]);
        thread::sleep(Duration::from_millis(300));
        assert_eq!((route(&a), route(&b)), (Some(home.0), Some(home.1)));
    }

    /// Turned off in the room with no other way: a stops talking to b there and takes
    /// nothing b still sends over it, so both report the other silent (and a, that it found
    /// no way).
    #[test]
    fn an_adapter_turned_off_with_no_other_way_cuts_the_peer_off() {
        let (a, b, _b_rx, mesh, _home, _) = two_ways(&[]);
        a.set_candidates(2, vec![mesh.0], b.token, b.peer_key());
        b.set_candidates(1, vec![mesh.1], a.token, a.peer_key());
        assert_eq!(wait_connected(&a, 2), mesh.0);
        assert_eq!(wait_connected(&b, 1), mesh.1);
        // (a ping round: each has heard the other)
        let t = Instant::now();
        while (a.stats(2).unwrap().rtt_ms.is_none() || b.stats(1).unwrap().rtt_ms.is_none())
            && t.elapsed() < Duration::from_secs(5)
        {
            thread::sleep(Duration::from_millis(20));
        }
        turn_off(&a, &["Mesh"]);
        let lost = |e: &NetEvent| matches!(e, NetEvent::PeerLost { .. });
        assert!(matches!(
            wait_event(&b, lost),
            NetEvent::PeerLost { id: 1, .. }
        ));
        assert!(route(&a).is_none(), "a sends b nothing over the mesh");
        // b goes on sending to a over the mesh (it knows no better): a takes none of it
        let mut events = Vec::new();
        let t = Instant::now();
        while events.len() < 2 && t.elapsed() < Duration::from_secs(5) {
            match a.try_event() {
                Some(e @ (NetEvent::PeerLost { .. } | NetEvent::PunchFailed { .. })) => {
                    events.push(e)
                }
                Some(NetEvent::Connected { .. } | NetEvent::PeerBack { .. }) => {
                    panic!("a took b's packets over the adapter turned off")
                }
                _ => thread::sleep(Duration::from_millis(5)),
            }
        }
        assert!(events
            .iter()
            .any(|e| matches!(e, NetEvent::PeerLost { id: 2, .. })));
        assert!(events
            .iter()
            .any(|e| matches!(e, NetEvent::PunchFailed { id: 2 })));
    }

    /// Gathering without this PC's own adapters (all of them named): none of their
    /// addresses is a candidate. With them, as before.
    #[test]
    fn addresses_of_adapters_turned_off_are_not_candidates() {
        let stun = spawn_stun();
        let cards = adapters::read();
        let theirs = |g: &Gathered| {
            (g.candidates.iter())
                .filter(|c| cards.iter().any(|a| a.ips.contains(&c.ip())))
                .count()
        };
        let names: Vec<String> = cards.iter().map(|c| c.name.clone()).collect();
        let without = Gathered::gather_with(std::slice::from_ref(&stun), 0, &names).unwrap();
        assert_eq!(theirs(&without), 0, "{:?}", without.candidates.len());
        // (the test's own "network" is this PC's loopback address: still there)
        assert!(without.candidates.iter().any(|c| c.ip().is_loopback()));
        let with = Gathered::gather(std::slice::from_ref(&stun)).unwrap();
        let v4 = (cards.iter().flat_map(|c| &c.ips))
            .filter(|ip| ip.is_ipv4())
            .count();
        assert_eq!(theirs(&with), v4.min(adapters::MAX_OTHER));
    }

    /// The settings' network check, with this PC's own adapters (all of them named): no
    /// IPv6 internet through any of them. With none named: as the system has it.
    #[test]
    fn the_check_finds_no_ipv6_on_adapters_turned_off() {
        let names: Vec<String> = adapters::read().into_iter().map(|c| c.name).collect();
        assert!(!crate::has_ipv6(&names));
        assert_eq!(crate::has_ipv6(&[]), sock::global_ipv6().is_some());
    }
}

/// More than one way between two players at once (both on a VPN, say: one way over the
/// internet and one through the VPN), and which of them the two settle on. The one with
/// the lower id leads: it keeps its way, and the other goes after it.
mod ways {
    use super::*;

    /// A way between two players other than the direct one: what one sends to the address
    /// that stands for the other reaches the other `delay` later, from the address that
    /// stands for the sender. Each direction can be shut.
    struct Way {
        /// stands for a: b sends here, and sees what a sends come from here
        a: SocketAddr,
        /// stands for b
        b: SocketAddr,
        a_to_b: Arc<AtomicBool>,
        b_to_a: Arc<AtomicBool>,
    }

    impl Way {
        /// Between the sockets of `a` and `b`, at this PC's `ip`: "127.0.0.1" for a way
        /// on their network, "127.100.0.1" for one over the internet (see `path_rank`).
        fn between(a: &Net, b: &Net, ip: &str, delay: Duration) -> Way {
            let ip: IpAddr = ip.parse().unwrap();
            let at = |n: &Net| SocketAddr::new("127.0.0.1".parse().unwrap(), n.socket.port());
            let bind = || Arc::new(UdpSocket::bind(SocketAddr::new(ip, 0)).unwrap());
            let (for_a, for_b) = (bind(), bind());
            let way = Way {
                a: for_a.local_addr().unwrap(),
                b: for_b.local_addr().unwrap(),
                a_to_b: Arc::new(AtomicBool::new(true)),
                b_to_a: Arc::new(AtomicBool::new(true)),
            };
            carry(
                for_b.clone(),
                for_a.clone(),
                at(b),
                delay,
                way.a_to_b.clone(),
            );
            carry(for_a, for_b, at(a), delay, way.b_to_a.clone());
            way
        }

        fn open(&self, a_to_b: bool, b_to_a: bool) {
            self.a_to_b.store(a_to_b, Ordering::Relaxed);
            self.b_to_a.store(b_to_a, Ordering::Relaxed);
        }
    }

    /// One direction of a way: what arrives at `from` goes on from `out` to `to`, `delay`
    /// later, while `open`. (Its threads end with the tests.)
    fn carry(
        from: Arc<UdpSocket>,
        out: Arc<UdpSocket>,
        to: SocketAddr,
        delay: Duration,
        open: Arc<AtomicBool>,
    ) {
        let (tx, rx) = mpsc::channel::<(Instant, Vec<u8>)>();
        thread::spawn(move || {
            let mut buf = [0u8; 2048];
            loop {
                // (an error: what was sent to a player gone since came back refused)
                if let Ok((n, _)) = from.recv_from(&mut buf) {
                    if open.load(Ordering::Relaxed) {
                        let _ = tx.send((Instant::now() + delay, buf[..n].to_vec()));
                    }
                }
            }
        });
        thread::spawn(move || {
            while let Ok((due, data)) = rx.recv() {
                thread::sleep(due.saturating_duration_since(Instant::now()));
                let _ = out.send_to(&data, to);
            }
        });
    }

    /// Two players who know of each other, at the addresses given for each.
    struct Two {
        a: Net,
        b: Net,
        /// where b's sound comes out at a, and a's at b
        a_rx: rtrb::Consumer<Frame>,
        b_rx: rtrb::Consumer<Frame>,
        playing: Arc<AtomicBool>,
    }

    impl Two {
        fn new() -> Two {
            let stun = spawn_stun();
            let (a, b) = (start(&stun, 1), start(&stun, 2));
            let (a_tx, a_rx) = rtrb::RingBuffer::<Frame>::new(4096);
            let (b_tx, b_rx) = rtrb::RingBuffer::<Frame>::new(4096);
            a.add_peer(2, a_tx);
            b.add_peer(1, b_tx);
            Two {
                a,
                b,
                a_rx,
                b_rx,
                playing: Arc::new(AtomicBool::new(false)),
            }
        }

        /// What the room says: where each of the two can be found.
        fn meet(&self, a_at: Vec<SocketAddr>, b_at: Vec<SocketAddr>) {
            self.a
                .set_candidates(2, b_at, self.b.token, self.b.peer_key());
            self.b
                .set_candidates(1, a_at, self.a.token, self.a.peer_key());
        }

        /// Both play from here on: a packet about every 1.5 ms each, as in a room.
        fn play(&self) {
            self.playing.store(true, Ordering::Relaxed);
            for net in [&self.a, &self.b] {
                let mut sender = net.sender();
                let playing = self.playing.clone();
                thread::spawn(move || {
                    let mut seq = 0u32;
                    while playing.load(Ordering::Relaxed) {
                        sender.send(&Frame {
                            seq,
                            channels: 2,
                            frames: 32,
                            ..Frame::EMPTY
                        });
                        seq = seq.wrapping_add(1);
                        thread::sleep(Duration::from_micros(1333));
                    }
                });
            }
        }

        fn routes(&self) -> (Option<SocketAddr>, Option<SocketAddr>) {
            let route = |n: &Net| n.routes.load().first().map(|r| r.1);
            (route(&self.a), route(&self.b))
        }

        /// What happens in `during`: how often a's route to b was set and b's to a (as the
        /// app hears of it), and how many packets of sound a took from b and b from a.
        fn watch(&mut self, during: Duration) -> ((u32, u32), (u32, u32)) {
            let (mut moves, mut heard) = ((0, 0), (0, 0));
            let until = Instant::now() + during;
            while Instant::now() < until {
                while let Some(ev) = self.a.try_event() {
                    moves.0 += matches!(ev, NetEvent::Connected { .. }) as u32;
                }
                while let Some(ev) = self.b.try_event() {
                    moves.1 += matches!(ev, NetEvent::Connected { .. }) as u32;
                }
                while self.a_rx.pop().is_ok() {
                    heard.0 += 1;
                }
                while self.b_rx.pop().is_ok() {
                    heard.1 += 1;
                }
                thread::sleep(Duration::from_millis(2));
            }
            (moves, heard)
        }

        /// Waits until the routes are as `want` says, `for_` at most; how long it took.
        /// (What the app heard of it is taken in before this returns: counted by no
        /// `watch` after it.)
        fn until(
            &mut self,
            for_: Duration,
            want: impl Fn((Option<SocketAddr>, Option<SocketAddr>)) -> bool,
        ) -> Option<Duration> {
            let from = Instant::now();
            while from.elapsed() < for_ {
                if want(self.routes()) {
                    let took = from.elapsed();
                    self.watch(Duration::from_millis(20));
                    return Some(took);
                }
                self.watch(Duration::from_millis(2));
            }
            None
        }
    }

    impl Drop for Two {
        fn drop(&mut self) {
            self.playing.store(false, Ordering::Relaxed);
        }
    }

    /// Two ways as direct as each other, and each player first hears the other on another
    /// one. Each took the other for moved with every packet, and went after it: with 20 ms
    /// between them the routes traded places some 47 times a second, for as long as both
    /// played (seen in a user's logs too, between the internet and a VPN). Now the one who
    /// leads keeps its way and the other comes over.
    #[test]
    fn two_ways_as_direct_do_not_trade_places() {
        let mut two = Two::new();
        let delay = Duration::from_millis(20);
        let first = Way::between(&two.a, &two.b, "127.0.0.1", delay);
        let second = Way::between(&two.a, &two.b, "127.0.0.1", delay);
        // a hears b on the first way only, b hears a on the second only
        first.open(false, true);
        second.open(true, false);
        two.meet(vec![first.a, second.a], vec![first.b, second.b]);
        thread::sleep(Duration::from_millis(300));
        first.open(true, true);
        second.open(true, true);
        two.play();
        // the keys are made, and one way found for both
        two.watch(Duration::from_secs(1));
        let (moves, heard) = two.watch(Duration::from_secs(2));
        assert_eq!(moves, (0, 0), "the routes went on trading places");
        assert_eq!(
            two.routes(),
            (Some(first.b), Some(first.a)),
            "the way of the one who leads, for both"
        );
        assert!(heard.0 > 500 && heard.1 > 500, "both are heard: {heard:?}");
    }

    /// A more direct way that carries one direction only (what b sends on it reaches a,
    /// nothing comes back). a took it on b's knock, sent its sound where it did not
    /// arrive, was brought back by b's next packet, and took it again on the next knock:
    /// 30 times in the 3 s in which better ways are tried (a user's log). Now a way is
    /// taken when an answer came back on it, by the one who leads.
    #[test]
    fn a_way_that_carries_one_direction_is_not_taken() {
        let mut two = Two::new();
        let round = Way::between(&two.a, &two.b, "127.100.0.1", Duration::from_millis(2));
        let near = Way::between(&two.a, &two.b, "127.0.0.1", Duration::from_millis(1));
        near.open(false, false);
        two.meet(vec![round.a, near.a], vec![round.b, near.b]);
        let met = two.until(Duration::from_secs(5), |r| {
            r == (Some(round.b), Some(round.a))
        });
        assert!(met.is_some(), "the two meet on the way round");
        two.play();
        two.watch(Duration::from_millis(100));
        near.open(false, true);
        let (moves, heard) = two.watch(Duration::from_millis(3500));
        assert_eq!(moves, (0, 0), "a way that brings nothing back was taken");
        assert_eq!(two.routes(), (Some(round.b), Some(round.a)));
        assert!(heard.1 > 1000, "a's sound went on reaching b: {heard:?}");
    }

    /// A more direct way that works: the one who leads takes it on the answer that came
    /// back, and the other goes after it once, while both play.
    #[test]
    fn a_more_direct_way_is_taken_once_by_both() {
        let mut two = Two::new();
        let round = Way::between(&two.a, &two.b, "127.100.0.1", Duration::from_millis(2));
        let near = Way::between(&two.a, &two.b, "127.0.0.1", Duration::from_millis(1));
        near.open(false, false);
        two.meet(vec![round.a, near.a], vec![round.b, near.b]);
        let met = two.until(Duration::from_secs(5), |r| {
            r == (Some(round.b), Some(round.a))
        });
        assert!(met.is_some(), "the two meet on the way round");
        two.play();
        two.watch(Duration::from_millis(100));
        near.open(true, true);
        let (moves, _) = two.watch(Duration::from_millis(1500));
        assert_eq!(two.routes(), (Some(near.b), Some(near.a)));
        assert_eq!(moves, (1, 1), "each moved once");
        let (moves, heard) = two.watch(Duration::from_millis(2500));
        assert_eq!(moves, (0, 0), "and stays");
        assert!(heard.0 > 500 && heard.1 > 500, "both are heard: {heard:?}");
    }

    /// The one who leads found the other on a way that takes nothing there (it heard a
    /// knock on it). The other's sound comes from another of its addresses: when the way
    /// has brought nothing for `ROAM_AFTER`, the one who leads goes over.
    #[test]
    fn the_one_who_leads_leaves_a_way_that_brings_nothing() {
        let mut two = Two::new();
        let delay = Duration::from_millis(2);
        let first = Way::between(&two.a, &two.b, "127.0.0.1", delay);
        let second = Way::between(&two.a, &two.b, "127.0.0.1", delay);
        first.open(false, true);
        second.open(false, false);
        two.meet(vec![first.a, second.a], vec![first.b, second.b]);
        thread::sleep(Duration::from_millis(200));
        second.open(true, true);
        two.play();
        let over = two.until(Duration::from_secs(4), |r| {
            r == (Some(second.b), Some(second.a))
        });
        assert!(
            over.is_some(),
            "both on the way that works: {:?}",
            two.routes()
        );
        let (moves, heard) = two.watch(Duration::from_secs(1));
        assert_eq!(moves, (0, 0));
        assert!(heard.0 > 250 && heard.1 > 250, "both are heard: {heard:?}");
    }

    /// The other player is at an address the room never named all of a sudden (its router
    /// gave it another port, it went from Wi-Fi to a phone): that is no second way, and
    /// the one who leads goes after it with the first packet, as before.
    #[test]
    fn an_address_never_named_is_gone_after_at_once() {
        let mut two = Two::new();
        let delay = Duration::from_millis(2);
        let first = Way::between(&two.a, &two.b, "127.0.0.1", delay);
        let second = Way::between(&two.a, &two.b, "127.0.0.1", delay);
        second.open(false, false);
        two.meet(vec![first.a], vec![first.b]);
        let met = two.until(Duration::from_secs(5), |r| {
            r == (Some(first.b), Some(first.a))
        });
        assert!(met.is_some(), "the two meet");
        two.play();
        two.watch(Duration::from_millis(300));
        // the first way is gone; b hears where a is now, a hears nothing of b
        first.open(false, false);
        second.open(true, true);
        two.b
            .set_candidates(1, vec![second.a], two.a.token, two.a.peer_key());
        let b_over = two.until(Duration::from_secs(4), |r| r.1 == Some(second.a));
        assert!(b_over.is_some(), "b finds a again");
        let a_after = two.until(Duration::from_millis(250), |r| r.0 == Some(second.b));
        assert!(
            a_after.is_some(),
            "a goes after b at once: {:?}",
            two.routes()
        );
    }
}

/// Someone who cannot be reached is punched fast for the first second, and a fifth as
/// often after it. (Every 20 ms until the punch timeout, it was: hundreds of packets to
/// each address where nobody listens.) Someone who answers late is still connected to.
#[test]
fn a_peer_not_reached_is_punched_less_often_after_the_first_second() {
    let stun = spawn_stun();
    let a = start_with(
        &stun,
        NetConfig {
            punch_timeout: Duration::from_secs(3),
            ..cfg(1)
        },
    );
    let b = Gathered::gather(&[stun]).unwrap();
    // (the address the room has for b: nobody answers there yet)
    let silent = UdpSocket::bind("127.0.0.1:0").unwrap();
    silent
        .set_read_timeout(Some(Duration::from_millis(20)))
        .unwrap();
    let (a_tx, _) = rtrb::RingBuffer::<Frame>::new(64);
    a.add_peer(2, a_tx);
    let start = Instant::now();
    a.set_candidates(2, vec![silent.local_addr().unwrap()], b.token, b.peer_key());
    let (mut fast, mut slow) = (0, 0);
    let mut buf = [0u8; 64];
    while start.elapsed() < Duration::from_millis(2500) {
        if silent.recv_from(&mut buf).is_ok() {
            match start.elapsed().as_millis() {
                0..=900 => fast += 1,
                1200..=2200 => slow += 1,
                _ => {}
            }
        }
    }
    assert!(fast >= 20, "the first second: {fast} punches");
    assert!(
        (5..=14).contains(&slow),
        "a second later on: {slow} punches"
    );

    // b turns up at last, two seconds in: connected to all the same
    let b = Net::start(b, cfg(2)).unwrap();
    let (b_tx, _b_rx) = rtrb::RingBuffer::<Frame>::new(64);
    b.add_peer(1, b_tx);
    b.set_candidates(1, a.candidates.clone(), a.token, a.peer_key());
    wait_connected(&b, 1);
}
