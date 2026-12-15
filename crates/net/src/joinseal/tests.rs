use super::*;

fn pw(p: &str) -> [u8; 32] {
    password_key_rounds("K7MQ2X", p, 10)
}

#[test]
fn with_the_hosts_ml_kem_key_request_and_answer_round_trip() {
    let host = JoinKey::generate();
    for password in [None, Some(pw("secret"))] {
        let (eph, sealed, answer_key) = seal_to(
            &host.public,
            Some(host.kem_public()),
            password.as_ref(),
            b"hello",
        )
        .unwrap();
        assert_eq!(sealed.len(), KEM_CT_LEN + 5 + 16);
        let (plain, host_answer) = host.open(&eph, password.as_ref(), &sealed).unwrap();
        assert_eq!(plain, b"hello");
        assert_eq!(
            answer_key.open(&host_answer.seal(b"welcome")).unwrap(),
            b"welcome"
        );
        // not with the wrong password, or none where there is one, or one where none
        assert!(host.open(&eph, Some(&pw("guess")), &sealed).is_err());
        if password.is_some() {
            assert!(host.open(&eph, None, &sealed).is_err());
        }
    }
}

/// Whoever has the X25519 secret (a quantum computer, one day) and everything that
/// was sent still has neither key: what follows the ciphertext does not open with the
/// keys X25519 gives alone, nor with a guessed ML-KEM secret.
#[test]
fn the_x25519_secret_alone_opens_neither_request_nor_answer() {
    let host = JoinKey::generate();
    let (eph, sealed, answer_key) =
        seal_to(&host.public, Some(host.kem_public()), None, b"hello").unwrap();
    let shared = x25519(&host.secret, &eph).unwrap();
    let (ct, rest) = sealed.split_at(KEM_CT_LEN);
    let (req, answer) = keys(&shared, None, &eph, &host.public, None);
    assert!(req.open(rest).is_none() && req.open(&sealed).is_none());
    let (req2, answer2) = keys(
        &shared,
        None,
        &eph,
        &host.public,
        Some(Kem {
            shared: &[0u8; 32],
            key: host.kem_public(),
            ct,
        }),
    );
    assert!(req2.open(rest).is_none());
    let welcome = host.open(&eph, None, &sealed).unwrap().1.seal(b"welcome");
    assert!(answer.open(&welcome).is_none() && answer2.open(&welcome).is_none());
    assert!(answer_key.open(&welcome).is_some());
}

#[test]
fn a_ciphertext_or_an_ml_kem_key_changed_on_the_way_opens_nothing() {
    let host = JoinKey::generate();
    let (eph, mut sealed, _) =
        seal_to(&host.public, Some(host.kem_public()), None, b"hello").unwrap();
    sealed[100] ^= 1;
    assert!(host.open(&eph, None, &sealed).is_err());
    // the server hands the newcomer another ML-KEM key (its own): the host, who opens
    // with its own, gets other keys
    let other = JoinKey::generate();
    let (eph, sealed, _) = seal_to(&host.public, Some(other.kem_public()), None, b"hello").unwrap();
    assert!(host.open(&eph, None, &sealed).is_err());
    // a key that is none is not sealed to
    let mut bad = *host.kem_public();
    bad[..3].fill(0xFF);
    assert!(seal_to(&host.public, Some(&bad), None, b"x").is_none());
    assert!(seal_to(&host.public, Some(&bad[..10]), None, b"x").is_none());
}

/// A newcomer on a version before 0.11 (X25519 alone), however long its request.
#[test]
fn a_request_sealed_with_x25519_alone_still_opens() {
    let host = JoinKey::generate();
    for len in [5, KEM_CT_LEN, 3000] {
        let plain = vec![7u8; len];
        let (eph, sealed, answer_key) = seal(&host.public, None, &plain).unwrap();
        let (got, host_answer) = host.open(&eph, None, &sealed).unwrap();
        assert_eq!(got, plain);
        assert!(answer_key.open(&host_answer.seal(b"w")).is_some());
    }
}

#[test]
fn request_and_answer_round_trip() {
    let host = JoinKey::generate();
    let (eph, sealed, answer_key) = seal(&host.public, None, b"hello").unwrap();
    assert!(!sealed.windows(5).any(|w| w == b"hello"), "ciphertext only");
    let (plain, reply) = host.open(&eph, None, &sealed).unwrap();
    assert_eq!(plain, b"hello");
    let welcome = reply.seal(b"welcome");
    assert_eq!(answer_key.open(&welcome).unwrap(), b"welcome");
    // the answer key is not the request key
    assert!(host.open(&eph, None, &welcome).is_err());
}

#[test]
fn the_password_is_part_of_the_key() {
    let host = JoinKey::generate();
    let right = pw("secret");
    let (eph, sealed, answer_key) = seal(&host.public, Some(&right), b"req").unwrap();
    assert!(
        host.open(&eph, Some(&pw("wrong")), &sealed).is_err(),
        "wrong password"
    );
    assert!(
        host.open(&eph, None, &sealed).is_err(),
        "room without the password"
    );
    let (_, reply) = host.open(&eph, Some(&right), &sealed).unwrap();
    // someone without the password (a server in the middle) cannot forge the answer
    let (_, _, guess) = seal(&host.public, Some(&pw("guess")), b"x").unwrap();
    assert!(answer_key.open(&guess.seal(b"fake")).is_none());
    assert!(answer_key.open(&reply.seal(b"real")).is_some());
}

#[test]
fn a_swapped_host_key_cannot_open_a_password_request() {
    // the server hands the newcomer its own key instead of the host's
    let host = JoinKey::generate();
    let mitm = JoinKey::generate();
    let (eph, sealed, _) = seal(&mitm.public, Some(&pw("secret")), b"req").unwrap();
    assert!(
        mitm.open(&eph, None, &sealed).is_err(),
        "the server does not know the password"
    );
    assert!(
        host.open(&eph, Some(&pw("secret")), &sealed).is_err(),
        "and it was not for the host"
    );
}

#[test]
fn tampering_and_junk_are_refused() {
    let host = JoinKey::generate();
    let (eph, mut sealed, _) = seal(&host.public, None, b"req").unwrap();
    sealed[3] ^= 1;
    assert!(host.open(&eph, None, &sealed).is_err());
    assert!(host.open(&[0; 32], None, &sealed).is_err(), "low-order key");
    assert!(host.open(&eph, None, &[]).is_err());
    assert!(seal(&[0; 32], None, b"x").is_none());
}

/// A request opens once. Handed to the host again (by the connection server, or whoever
/// sits in its place), it gets no second answer: that one would be sealed with the first
/// one's key. Tries that did not open (a wrong password) use nothing up.
#[test]
fn a_request_is_opened_once() {
    let host = JoinKey::generate();
    for kem in [None, Some(host.kem_public().to_vec())] {
        let right = pw("secret");
        let (eph, sealed, answer_key) =
            seal_to(&host.public, kem.as_deref(), Some(&right), b"req").unwrap();
        assert_eq!(
            host.open(&eph, Some(&pw("guess")), &sealed).err(),
            Some(Unopened::Wrong)
        );
        let (plain, reply) = host.open(&eph, Some(&right), &sealed).unwrap();
        assert_eq!(plain, b"req");
        assert!(answer_key.open(&reply.seal(b"welcome")).is_some());
        for _ in 0..2 {
            assert_eq!(
                host.open(&eph, Some(&right), &sealed).err(),
                Some(Unopened::Again)
            );
        }
        // (told apart from one that does not open: a wrong password stays a wrong password)
        assert_eq!(
            host.open(&eph, Some(&pw("guess")), &sealed).err(),
            Some(Unopened::Wrong)
        );
        // (the next request is a new one)
        let (eph2, sealed2, _) =
            seal_to(&host.public, kem.as_deref(), Some(&right), b"req").unwrap();
        assert!(host.open(&eph2, Some(&right), &sealed2).is_ok());
    }
}

/// What is remembered of the requests opened has an end: the newest `OPENED_KEPT`.
#[test]
fn the_opened_requests_remembered_are_the_newest() {
    let mut opened = Opened::default();
    let key = |n: usize| {
        let mut k = [0u8; 32];
        k[..8].copy_from_slice(&(n as u64).to_le_bytes());
        k
    };
    for n in 0..OPENED_KEPT {
        assert!(opened.first(&key(n)));
    }
    assert!(!opened.first(&key(0)) && !opened.first(&key(OPENED_KEPT - 1)));
    // one more: the oldest is let go, and nothing else
    assert!(opened.first(&key(OPENED_KEPT)));
    assert_eq!(opened.keys.len(), OPENED_KEPT);
    assert_eq!(opened.oldest_first.len(), OPENED_KEPT);
    assert!(!opened.first(&key(1)) && !opened.first(&key(OPENED_KEPT)));
    assert!(opened.first(&key(0)));
}

/// The password's key and a sealed request, to the byte, for inputs given: what a host
/// on 0.9.0 opens. (See `crypto::tests::a_sealed_packet_is_what_it_was_in_0_9_0`.)
#[test]
fn a_join_request_is_what_it_was_in_0_9_0() {
    let pw = password_key("K7MQ2X", "secret");
    assert_eq!(
        gachi_proto::to_hex(&pw),
        "43a781afd9d78816961233e6eef9ed1fc5ed060908803bff428e49a791f53d42"
    );
    let (shared, eph, host) = ([0x41u8; 32], [0x42u8; 32], [0x43u8; 32]);
    let (request, answer) = keys(&shared, Some(&pw), &eph, &host, None);
    assert_eq!(
        gachi_proto::to_hex(&request.seal(b"let me in")),
        "cd90cd128a9281f60495dd05d8b195cb5bb39634a0a591adb3"
    );
    assert_eq!(
        gachi_proto::to_hex(&answer.seal(b"welcome")),
        "88cb7fafcd91bd65880d78cb267a08fc3d17f0bdfa1c99"
    );
    let (open_request, _) = keys(&shared, None, &eph, &host, None);
    assert_eq!(
        gachi_proto::to_hex(&open_request.seal(b"let me in")),
        "b62ab62f614087117020a5aceebc7c2fd2d8d8f09c49b5ae8d"
    );
}

/// The same with the host's ML-KEM key (0.11 on; ML-KEM's part as given bytes, see
/// `crypto::tests::ml_kem_768_is_what_it_was_in_0_11`).
#[test]
fn a_join_request_with_ml_kem_is_what_it_was_in_0_11() {
    let pw = password_key("K7MQ2X", "secret");
    let (shared, eph, host) = ([0x41u8; 32], [0x42u8; 32], [0x43u8; 32]);
    let (key, ct) = ([0x66u8; KEM_KEY_LEN], [0x77u8; KEM_CT_LEN]);
    let kem = || {
        Some(Kem {
            shared: &[0x55; 32],
            key: &key,
            ct: &ct,
        })
    };
    let (request, answer) = keys(&shared, Some(&pw), &eph, &host, kem());
    let (open_request, _) = keys(&shared, None, &eph, &host, kem());
    let got = [
        gachi_proto::to_hex(&request.seal(b"let me in")),
        gachi_proto::to_hex(&answer.seal(b"welcome")),
        gachi_proto::to_hex(&open_request.seal(b"let me in")),
    ];
    assert_eq!(
        got,
        [
            "12da4de6ff02f0fa3eab52ab928266aac2459fc1200764c753",
            "d7a60930978e863de9a0139bfb7b13a1108ec4feafbb4c",
            "213a6128dde4b43c80508bc0400b2aea777bacd05b6aca6ad9"
        ]
    );
}

#[test]
fn pbkdf2_matches_the_standard() {
    // RFC 7914 §11's PBKDF2-HMAC-SHA256 vectors (their first 32 bytes): the label and the
    // salt go in one after the other
    assert_eq!(
        gachi_proto::to_hex(&stretch(b"sa", b"lt", b"passwd", 1)),
        "55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc"
    );
    assert_eq!(
        gachi_proto::to_hex(&stretch(b"NaCl", b"", b"Password", 80_000)),
        "4ddcd8f60b98be21830cee5ef22701f9641a4418d04c0414aeff08876b34ab56"
    );
    // and the salt (room code) matters
    assert_ne!(
        password_key_rounds("AAAAAA", "pw", 3),
        password_key_rounds("BBBBBB", "pw", 3)
    );
}

/// The earlier versions' key is what it always was (a request of theirs is told by
/// it, and the router value is made with it), and not this version's.
#[test]
fn the_earlier_key_is_unchanged_and_another() {
    let before = password_key_before("K7MQ2X", "secret");
    assert_eq!(
        gachi_proto::to_hex(&before),
        "30b9b7658be468cfb75c8137abcfbc6d506ba20d05c7f86693a44d0a2c672b8f"
    );
    let keys = PasswordKeys::of("K7MQ2X", "secret");
    assert_eq!(keys.before, before);
    assert_ne!(keys.now, before);
    // a request sealed the earlier way opens with the earlier key only
    let host = JoinKey::generate();
    let (eph, sealed, _) = seal(&host.public, Some(&before), b"req").unwrap();
    assert!(host.open(&eph, Some(&keys.now), &sealed).is_err());
    assert!(host.open(&eph, Some(&keys.before), &sealed).is_ok());
}
