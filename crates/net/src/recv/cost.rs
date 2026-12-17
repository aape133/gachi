//! What taking one audio packet costs the receive thread: open it, check it, decode it and
//! push it to the peer's ring. No socket is read: sealed packets made beforehand are handed
//! to `on_datagram` one after another.
//!
//! cargo test -p gachi-net --release -- --ignored one_audio_packet --nocapture

use super::*;
use crate::crypto::PeerKey;
use arc_swap::ArcSwap;
use gachi_proto::audio::SampleFormat;

#[test]
#[ignore = "a measurement, not a check"]
fn one_audio_packet() {
    const PACKETS: usize = 50_000;
    const ROUNDS: usize = 15;
    let (me, them): (PeerId, PeerId) = (2, 1);
    // (as versions before 0.11: the keys are there from the start, no ML-KEM exchange first)
    let mine = Arc::new(Identity::generate().before_0_11());
    let theirs = Identity::generate().before_0_11();
    let key = |i: &Identity| PeerKey {
        public: i.public,
        aes: true,
    };
    let cfg = NetConfig {
        my_id: me,
        sample_rate: 48_000,
        packet_frames: 32,
        format: SampleFormat::Pcm24,
        punch_timeout: NetConfig::DEFAULT_PUNCH_TIMEOUT,
        upnp: false,
        peer_timeout: NetConfig::DEFAULT_PEER_TIMEOUT,
    };
    let (ctl, ctl_rx) = mpsc::channel();
    let (events, _events_rx) = mpsc::channel();
    let from: SocketAddr = "127.0.0.1:50999".parse().unwrap();
    let mut r = Receiver::new(
        Arc::new(Sock::bind().unwrap()),
        cfg,
        7,
        mine.clone(),
        Arc::new(ArcSwap::from_pointee(Vec::new())),
        Arc::new(Mutex::new(HashMap::new())),
        ctl_rx,
        events,
        Arc::new(AtomicBool::new(false)),
        // (given, so that none is looked up; nothing is asked of it here)
        [Some("127.0.0.1:9".parse().unwrap()), None],
        None,
        Default::default(),
        crate::adapters::Paths::new(&[], &[], Default::default()),
        Vec::new(),
        Default::default(),
    );
    let (tx, mut rx) = rtrb::RingBuffer::<Frame>::new(64);
    ctl.send(Ctl::AddPeer { id: them, tx }).unwrap();
    ctl.send(Ctl::Candidates {
        id: them,
        addrs: vec![from],
        token: 9,
        key: key(&theirs),
    })
    .unwrap();
    r.handle_ctl();
    r.set_route(them, from);

    let sealing = theirs.session_with(them, me, &key(&mine)).unwrap();
    let samples: Vec<f32> = (0..64).map(|i| (i as f32 * 0.37).sin() * 0.5).collect();
    let (mut plain, mut frame) = ([0u8; MAX_SEALED], Frame::EMPTY);
    let mut seq = 0u32;
    let mut per_packet = Vec::new();
    for _ in 0..ROUNDS {
        let wire: Vec<Vec<u8>> = (0..PACKETS)
            .map(|_| {
                let (mut inner, mut out) = ([0u8; MAX_INNER], [0u8; MAX_WIRE]);
                let n =
                    audio::encode_audio(&mut inner, them, seq, 2, SampleFormat::Pcm24, &samples);
                seq += 1;
                let n = sealing.seal(them, &inner[..n], &mut out);
                out[..n].to_vec()
            })
            .collect();
        let mut got = 0;
        let start = Instant::now();
        for packet in &wire {
            r.on_datagram(packet, from, &mut plain, &mut frame);
            got += rx.pop().is_ok() as usize;
        }
        let took = start.elapsed();
        assert_eq!(got, PACKETS, "every packet reached the ring");
        per_packet.push(took.as_nanos() as f64 / PACKETS as f64);
    }
    per_packet.sort_by(|a, b| a.total_cmp(b));
    println!(
        "one audio packet (32 frames, 24-bit stereo, {}): fastest round {:.0} ns, median {:.0} ns, slowest {:.0} ns",
        sealing.cipher().label(),
        per_packet[0],
        per_packet[ROUNDS / 2],
        per_packet[ROUNDS - 1]
    );
}
