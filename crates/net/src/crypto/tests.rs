#[test]
fn the_last_counter_does_not_reset_the_replay_window() {
    let mut w = super::ReplayWindow::default();
    assert!(w.accept(5));
    assert!(!w.accept(u64::MAX));
    assert!(!w.accept(5), "still remembered");
    assert!(w.accept(6));
}

use super::*;
use gachi_proto::audio::{Packet, SampleFormat, MAX_PACKET, MAX_SEALED};

fn pair_using(ca: Cipher, cb: Cipher) -> (PeerCrypto, PeerCrypto) {
    let (a, b) = (Identity::generate(), Identity::generate());
    (
        a.session_using(ca, 1, 2, &b.public).unwrap(),
        b.session_using(cb, 2, 1, &a.public).unwrap(),
    )
}

const BOTH: [Cipher; 2] = [Cipher::Aes256Gcm, Cipher::ChaCha20Poly1305];

fn sealed_audio(c: &PeerCrypto) -> ([u8; MAX_SEALED], usize) {
    let mut plain = [0u8; MAX_PACKET];
    let n = audio::encode_audio(&mut plain, 1, 42, 1, SampleFormat::Pcm16, &[0.25; 32]);
    let mut wire = [0u8; MAX_SEALED];
    let len = c.seal(1, &plain[..n], &mut wire);
    (wire, len)
}

fn open(c: &PeerCrypto, wire: &[u8]) -> Option<usize> {
    let Ok(Packet::Sealed {
        counter, aad, body, ..
    }) = audio::decode(wire)
    else {
        return None;
    };
    let mut out = [0u8; MAX_SEALED];
    c.open(counter, aad, body, &mut out)
}

#[test]
fn roundtrip_and_both_directions() {
    for c in BOTH {
        let (a, b) = pair_using(c, c);
        let (wire, len) = sealed_audio(&a);
        let n = open(&b, &wire[..len]).expect("b opens a's packet");
        assert_eq!(n, len - audio::SEALED_OVERHEAD);
        assert!(
            open(&a, &wire[..len]).is_none(),
            "directions use different keys"
        );
        let (wire, len) = sealed_audio(&b);
        assert!(open(&a, &wire[..len]).is_some());
    }
}

fn key_of(i: &Identity) -> PeerKey {
    PeerKey {
        public: i.public,
        aes: aes_in_hardware(),
    }
}

/// The ML-KEM exchange between `lo` (id 1) and `hi` (id 2), with what travels between
/// them passed through `offer` and `answer` (someone on the path).
fn hybrid_pair(offer: impl Fn(&mut [u8]), answer: impl Fn(&mut [u8])) -> (PeerCrypto, PeerCrypto) {
    let (lo, hi) = (Identity::generate(), Identity::generate());
    let mut offered = *hi.kem_key().unwrap();
    offer(&mut offered);
    let (mut ct, k_lo) = lo.hybrid_to(1, 2, &key_of(&hi), &offered).unwrap();
    answer(&mut ct[..]);
    let k_hi = hi.hybrid_from(2, 1, &key_of(&lo), &ct[..]).unwrap();
    (k_lo, k_hi)
}

#[test]
fn hybrid_keys_open_each_other_and_not_the_x25519_ones() {
    let (lo, hi) = hybrid_pair(|_| {}, |_| {});
    assert!(lo.hybrid() && hi.hybrid());
    let (wire, len) = sealed_audio(&lo);
    assert!(open(&hi, &wire[..len]).is_some());
    assert!(open(&lo, &wire[..len]).is_none(), "one key per direction");
    let (wire, len) = sealed_audio(&hi);
    assert!(open(&lo, &wire[..len]).is_some());

    // the same two identities with X25519 alone: other keys altogether
    let (a, b) = (Identity::generate(), Identity::generate());
    let (ct, k_a) = a
        .hybrid_to(1, 2, &key_of(&b), b.kem_key().unwrap())
        .unwrap();
    let k_b = b.hybrid_from(2, 1, &key_of(&a), &ct[..]).unwrap();
    let classic = b.session_with(2, 1, &key_of(&a)).unwrap();
    assert!(!classic.hybrid());
    let (wire, len) = sealed_audio(&k_a);
    assert!(open(&k_b, &wire[..len]).is_some());
    assert!(open(&classic, &wire[..len]).is_none());
}

/// Whoever undoes X25519 later has its secret and everything that was sent, and still
/// not the keys: with the ML-KEM secret wrong, nothing opens.
#[test]
fn the_x25519_secret_alone_does_not_give_the_hybrid_keys() {
    let (lo, hi) = (Identity::generate(), Identity::generate());
    let (ct, k_lo) = lo
        .hybrid_to(1, 2, &key_of(&hi), hi.kem_key().unwrap())
        .unwrap();
    // the attacker: X25519's secret (it has hi's X25519 key pair here), the offered
    // key and the ciphertext as they went by, but not hi's ML-KEM secret key
    let stranger = Identity::generate();
    let guess = stranger
        .kem
        .as_deref()
        .unwrap()
        .decapsulate(&ct[..])
        .unwrap();
    let attacker = hi
        .derive(
            k_lo.cipher(),
            2,
            1,
            &lo.public,
            Some(Kem {
                shared: &guess,
                key: hi.kem_key().unwrap(),
                ct: &ct[..],
            }),
        )
        .unwrap();
    let (wire, len) = sealed_audio(&k_lo);
    assert!(open(&attacker, &wire[..len]).is_none());
    // (and with the right secret the same derivation does open it)
    let k_hi = hi.hybrid_from(2, 1, &key_of(&lo), &ct[..]).unwrap();
    assert!(open(&k_hi, &wire[..len]).is_some());
}

#[test]
fn an_offer_or_an_answer_changed_on_the_way_gives_keys_that_open_nothing() {
    // one bit of the ciphertext
    let (lo, hi) = hybrid_pair(|_| {}, |ct| ct[100] ^= 1);
    let (wire, len) = sealed_audio(&lo);
    assert!(open(&hi, &wire[..len]).is_none());
    // one bit of the offered key (still a valid key: the low bit of a coefficient)
    let (lo, hi) = hybrid_pair(|key| key[0] ^= 1, |_| {});
    let (wire, len) = sealed_audio(&hi);
    assert!(open(&lo, &wire[..len]).is_none());
}

#[test]
fn an_invalid_offer_or_answer_is_turned_down() {
    let (lo, hi) = (Identity::generate(), Identity::generate());
    // a coefficient that is not reduced (all ones: 4095 > 3328)
    let mut bad = *hi.kem_key().unwrap();
    bad[..3].fill(0xFF);
    assert!(lo.hybrid_to(1, 2, &key_of(&hi), &bad).is_none());
    assert!(lo.hybrid_to(1, 2, &key_of(&hi), &bad[..100]).is_none());
    assert!(hi.hybrid_from(2, 1, &key_of(&lo), &[0u8; 100]).is_none());
    // an identity as before 0.11 neither answers nor opens
    let old = Identity::generate().before_0_11();
    assert!(old.kem_key().is_none());
    assert!(old
        .hybrid_to(1, 2, &key_of(&hi), hi.kem_key().unwrap())
        .is_none());
    assert!(old
        .hybrid_from(2, 1, &key_of(&lo), &[0u8; KEM_CT_LEN])
        .is_none());
}

#[test]
fn aes_only_when_both_have_it() {
    assert_eq!(Cipher::pick(true, true), Cipher::Aes256Gcm);
    assert_eq!(Cipher::pick(true, false), Cipher::ChaCha20Poly1305);
    assert_eq!(Cipher::pick(false, true), Cipher::ChaCha20Poly1305);
    assert_eq!(Cipher::pick(false, false), Cipher::ChaCha20Poly1305);
    // a has AES, b has not: each picks from its own fact and the other's, they agree
    let (a_has, b_has) = (true, false);
    let (sa, sb) = pair_using(Cipher::pick(a_has, b_has), Cipher::pick(b_has, a_has));
    assert_eq!(sa.cipher(), Cipher::ChaCha20Poly1305);
    assert_eq!(sa.cipher(), sb.cipher());
    let (wire, len) = sealed_audio(&sa);
    assert!(open(&sb, &wire[..len]).is_some());
    // two machines that both have it (like this one, most likely) get AES
    let (a, b) = (Identity::generate(), Identity::generate());
    let me = |i: &Identity| PeerKey {
        public: i.public,
        aes: aes_in_hardware(),
    };
    let (sa, sb) = (
        a.session_with(1, 2, &me(&b)).unwrap(),
        b.session_with(2, 1, &me(&a)).unwrap(),
    );
    assert_eq!(
        sa.cipher(),
        Cipher::pick(aes_in_hardware(), aes_in_hardware())
    );
    let (wire, len) = sealed_audio(&sa);
    assert!(open(&sb, &wire[..len]).is_some());
}

#[test]
fn sides_that_disagree_on_the_cipher_open_nothing() {
    let (a, b) = pair_using(Cipher::Aes256Gcm, Cipher::ChaCha20Poly1305);
    let (wire, len) = sealed_audio(&a);
    assert!(open(&b, &wire[..len]).is_none());
    let (wire, len) = sealed_audio(&b);
    assert!(open(&a, &wire[..len]).is_none());
}

#[test]
fn chacha_keys_match_older_builds() {
    // the ChaCha20 derivation is unchanged ("gachi v1 audio"): a packet sealed the old
    // way (same key bytes) still opens
    let (a, b) = (Identity::generate(), Identity::generate());
    let shared = x25519(&a.secret, &b.public).unwrap();
    let (lo, hi) = (&a.public, &b.public); // a has the lower id
    let mut info = b"gachi v1 audio".to_vec();
    info.extend_from_slice(lo);
    info.extend_from_slice(hi);
    let okm = hkdf64(&shared, &info);
    let old = LessSafeKey::new(UnboundKey::new(&aead::CHACHA20_POLY1305, &okm[..32]).unwrap());
    let mut body = b"older build says hi".to_vec();
    old.seal_in_place_append_tag(
        aead::Nonce::assume_unique_for_key(nonce(0)),
        Aad::from(b"hdr"),
        &mut body,
    )
    .unwrap();
    let sb = b
        .session_using(Cipher::ChaCha20Poly1305, 2, 1, &a.public)
        .unwrap();
    let mut out = [0u8; 64];
    assert_eq!(sb.open(0, b"hdr", &body, &mut out), Some(19));
    assert_eq!(&out[..19], b"older build says hi");
}

#[test]
fn room_code_is_order_independent_and_catches_a_swapped_key() {
    let (k1, k2, k3) = ([1u8; 32], [2u8; 32], [3u8; 32]);
    let code = safety_code_rounds(&[(1, k1), (2, k2), (3, k3)], 10);
    assert_eq!(code, safety_code_rounds(&[(3, k3), (1, k1), (2, k2)], 10));
    assert_eq!(code.chars().filter(|c| c.is_ascii_digit()).count(), 16);
    assert_eq!(code.len(), 19, "four groups of four: {code}");
    assert_ne!(
        code,
        safety_code_rounds(&[(1, k1), (2, [9u8; 32]), (3, k3)], 10),
        "swapped key"
    );
    assert_ne!(
        code,
        safety_code_rounds(&[(1, k1), (2, k2)], 10),
        "someone missing"
    );
}

/// The real thing: slow on purpose, and the same for the same members.
#[test]
fn the_room_code_takes_its_time() {
    let members = [(1, [1u8; 32]), (2, [2u8; 32])];
    let t = std::time::Instant::now();
    let code = room_safety_code(&members);
    let took = t.elapsed();
    assert_eq!(code, room_safety_code(&members));
    assert_ne!(
        code,
        safety_code_rounds(&members, 10),
        "the rounds are part of it"
    );
    assert!(took.as_millis() >= 20, "stretched: {took:?}");
}

#[test]
fn rejects_tampering_and_strangers() {
    for c in BOTH {
        let (a, b) = pair_using(c, c);
        let (mut wire, len) = sealed_audio(&a);
        wire[SEALED_HEADER + 5] ^= 1; // payload
        assert!(open(&b, &wire[..len]).is_none());
        let (mut wire, len) = sealed_audio(&a);
        wire[4] ^= 1; // counter (authenticated header)
        assert!(open(&b, &wire[..len]).is_none());
        let (mut wire, len) = sealed_audio(&a);
        wire[len - 1] ^= 1; // tag
        assert!(open(&b, &wire[..len]).is_none());

        let (mallory, _) = pair_using(c, c); // someone with a different key
        let (wire, len) = sealed_audio(&mallory);
        assert!(open(&b, &wire[..len]).is_none());
    }
}

#[test]
fn sealing_is_cheap_enough_for_the_audio_thread() {
    // 24-bit stereo, 32 frames = 204-byte packet; 1500 packets/s per peer
    for c in BOTH {
        let (a, _) = pair_using(c, c);
        let mut plain = [0u8; MAX_PACKET];
        let n = audio::encode_audio(&mut plain, 1, 0, 2, SampleFormat::Pcm24, &[0.1; 64]);
        let mut wire = [0u8; MAX_SEALED];
        let t = std::time::Instant::now();
        for _ in 0..10_000 {
            std::hint::black_box(a.seal(1, &plain[..n], &mut wire));
        }
        let per = t.elapsed() / 10_000;
        println!("{} seal {n} bytes: {per:?}", c.label());
        assert!(
            per < std::time::Duration::from_micros(10),
            "{per:?} per packet"
        );
    }
}

#[test]
fn rejects_low_order_keys() {
    // 0 and 1 (each gives the all-zero secret)
    let mut one = [0u8; 32];
    one[0] = 1;
    for public in [[0u8; 32], one] {
        assert!(Identity::generate()
            .session_with(1, 2, &PeerKey { public, aes: true })
            .is_none());
    }
}

/// A key pair from a secret given (the tests' fixed ones).
fn identity_of(secret: [u8; 32]) -> Identity {
    let secret = PrivateKey::from_private_key(&X25519, &secret).unwrap();
    Identity {
        public: public_of(&secret),
        secret,
        kem: None,
        born: std::time::Instant::now(),
    }
}

/// What goes over the wire, to the byte, for keys and a counter given: the key
/// exchange, the key derivation and both ciphers as the versions out there do them.
/// A library changed under this (or a label, or the order of what goes into a key)
/// shows here, before two versions fail to hear each other.
#[test]
fn a_sealed_packet_is_what_it_was_in_0_9_0() {
    let (a, b) = (identity_of([0x11; 32]), identity_of([0x22; 32]));
    assert_eq!(
        gachi_proto::to_hex(&a.public),
        "7b4e909bbe7ffe44c465a220037d608ee35897d31ef972f07f74892cb0f73f13"
    );
    for (cipher, golden) in [
        (Cipher::Aes256Gcm, "a70a01000700000000000000a20c10d9be46d9931a0f14059cff3e247692bbdea0f2db9e164885e785b9c1b446db3293355097"),
        (Cipher::ChaCha20Poly1305, "a70a01000700000000000000faca2e900a3abfed6bc29e1ae374544b8656f94e9caa1e5a337dea8cca2eea38e758a212a93eef"),
    ] {
        let ka = a.session_using(cipher, 1, 2, &b.public).unwrap();
        ka.counter.store(7, Ordering::Relaxed);
        let plain = b"a packet of gachi 0.9.0";
        let mut wire = [0u8; 64];
        let n = ka.seal(1, plain, &mut wire);
        assert_eq!(
            gachi_proto::to_hex(&wire[..n]),
            golden,
            "{}",
            cipher.label()
        );
        // and the other side opens it
        let kb = b.session_using(cipher, 2, 1, &a.public).unwrap();
        let mut out = [0u8; 64];
        let (aad, body) = wire[..n].split_at(SEALED_HEADER);
        assert_eq!(kb.open(7, aad, body, &mut out), Some(plain.len()));
        assert_eq!(&out[..plain.len()], plain);
    }
}

/// The room's safety code for members given, as every 0.9 shows it.
#[test]
fn the_room_code_is_what_it_was_in_0_9_0() {
    let members = [(1, [0x11u8; 32]), (2, [0x22u8; 32]), (7, [0x33u8; 32])];
    assert_eq!(room_safety_code(&members), "9346 7256 0616 8844");
}

/// The keys made from X25519 and ML-KEM together, to the byte, for inputs given: what a
/// peer on 0.11 opens. (ML-KEM's part is given bytes here: ML-KEM itself is held to
/// `ml_kem_768_is_what_it_was_in_0_11`.)
#[test]
fn a_hybrid_sealed_packet_is_what_it_was_in_0_11() {
    let (a, b) = (identity_of([0x11; 32]), identity_of([0x22; 32]));
    let (key, ct) = ([0x66u8; KEM_KEY_LEN], [0x77u8; KEM_CT_LEN]);
    let kem = || {
        Some(Kem {
            shared: &[0x55; 32],
            key: &key,
            ct: &ct,
        })
    };
    for (cipher, golden) in [
        (Cipher::Aes256Gcm, "a70a010007000000000000004b52e2d39a54aabf48c85985a206053a4e8e0248e64a987c89842acce6c5b9241fae0f222edc41b4"),
        (Cipher::ChaCha20Poly1305, "a70a01000700000000000000823ec2e0aa2e82b1907c4cbb8f3224f6705ee101f5de22c3c4601749ffea9741ae66b762300abc3e"),
    ] {
        let ka = a.derive(cipher, 1, 2, &b.public, kem()).unwrap();
        ka.counter.store(7, Ordering::Relaxed);
        let plain = b"a packet of gachi 0.11.0";
        let mut wire = [0u8; 64];
        let n = ka.seal(1, plain, &mut wire);
        assert_eq!(
            gachi_proto::to_hex(&wire[..n]),
            golden,
            "{}",
            cipher.label()
        );
        let kb = b.derive(cipher, 2, 1, &a.public, kem()).unwrap();
        let mut out = [0u8; 64];
        let (aad, body) = wire[..n].split_at(SEALED_HEADER);
        assert_eq!(kb.open(7, aad, body, &mut out), Some(plain.len()));
    }
}

/// A key pair, a ciphertext and the secret in it, made by the ML-KEM of 0.11
/// (libcrux-ml-kem 0.0.13: the key pair from the seed 0x5a × 64, the encapsulation with
/// the randomness 0xa5 × 32): what we decapsulate must come out as it did there.
fn ml_kem_vector() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let text = include_str!("ml_kem_768.txt");
    let field = |name: &str| {
        let line = text
            .lines()
            .find_map(|l| l.strip_prefix(name))
            .unwrap_or_else(|| panic!("{name}"));
        gachi_proto::from_hex(line.trim()).expect("hex")
    };
    (field("dk "), field("ct "), field("ss "))
}

#[test]
fn ml_kem_768_is_what_it_was_in_0_11() {
    let (dk, ct, ss) = ml_kem_vector();
    assert_eq!((dk.len(), ct.len(), ss.len()), (2400, KEM_CT_LEN, 32));
    // (FIPS 203's private key: the inner one, 1152 bytes, then the public key)
    let pair = KemPair {
        dk: DecapsulationKey::new(&ML_KEM_768, &dk).unwrap(),
        pk: dk[1152..1152 + KEM_KEY_LEN].try_into().unwrap(),
    };
    assert_eq!(pair.decapsulate(&ct).unwrap()[..], ss[..]);
    // its public key is one we encapsulate to, and what we make for it opens with it
    let (ct2, ss2) = encapsulate(&pair.pk).unwrap();
    assert_eq!(pair.decapsulate(&ct2[..]), Some(ss2));
    // a ciphertext changed on the way gives another secret (not an error)
    let mut bad = ct.clone();
    bad[0] ^= 1;
    assert_ne!(pair.decapsulate(&bad).unwrap()[..], ss[..]);
}

#[test]
fn keys_made_again_do_not_take_up_used_counters() {
    let (a, b) = (Identity::generate(), Identity::generate());
    let first = a.session_using(Cipher::Aes256Gcm, 1, 2, &b.public).unwrap();
    let (plain, mut wire) = ([7u8; 200], [0u8; 300]);
    let mut last = 0;
    for _ in 0..5000 {
        first.seal(1, &plain, &mut wire);
        last = u64::from_le_bytes(wire[4..12].try_into().unwrap());
    }
    // the same pairs again: the same keys, and so no counter the first has used
    let again = a.session_using(Cipher::Aes256Gcm, 1, 2, &b.public).unwrap();
    again.seal(1, &plain, &mut wire);
    let next = u64::from_le_bytes(wire[4..12].try_into().unwrap());
    assert!(next > last, "{next} after {last}");
}

#[test]
fn replay_window() {
    let mut w = ReplayWindow::default();
    assert!(w.accept(0));
    assert!(!w.accept(0), "duplicate");
    assert!(w.accept(5));
    assert!(w.accept(3), "late but new");
    assert!(!w.accept(3));
    assert!(w.accept(500));
    assert!(w.accept(5 + 1), "still inside the window");
    assert!(w.accept(450));
    assert!(!w.accept(450));
    assert!(w.accept(5000));
    assert!(!w.accept(500), "fell out of the window");
    assert!(
        !w.accept(5000 - ReplayWindow::SIZE),
        "the first one too old"
    );
    assert!(
        w.accept(5000 - ReplayWindow::SIZE + 1),
        "the last one inside"
    );
}

/// Against a plain record of what was seen: every counter once and no more, whatever
/// the order, and none refused that is inside the window and new.
#[test]
fn replay_window_takes_each_counter_once() {
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for round in 0..20 {
        let mut w = ReplayWindow::default();
        let mut seen = std::collections::HashSet::new();
        let (mut top, mut base) = (0u64, rnd() % 1000);
        for _ in 0..20_000 {
            // mostly near the newest, now and then far behind, a jump ahead, or a repeat
            let c = match rnd() % 100 {
                0 => base + 3000 + rnd() % 5000,
                1..=4 => base.saturating_sub(rnd() % 4000),
                5..=30 => base.saturating_sub(rnd() % 300),
                _ => base + rnd() % 4,
            };
            base = base.max(c);
            let fresh = !seen.contains(&c);
            let inside = top == 0 || c >= top || top - 1 - c < ReplayWindow::SIZE;
            let took = w.accept(c);
            assert_eq!(
                took,
                fresh && inside,
                "round {round}: counter {c}, top {top}"
            );
            if took {
                seen.insert(c);
                top = top.max(c + 1);
            }
        }
    }
}

#[test]
fn the_newest_packet_is_the_one_with_the_highest_counter() {
    let mut w = ReplayWindow::default();
    assert!(!w.newest(0), "nothing taken yet");
    assert!(w.accept(10) && w.newest(10));
    assert!(w.accept(12) && w.newest(12));
    // one that came late, behind the others: new, and not the newest
    assert!(w.accept(11) && !w.newest(11));
    assert!(!w.newest(10) && w.newest(12));
}
