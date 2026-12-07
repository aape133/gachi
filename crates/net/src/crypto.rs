//! End-to-end encryption between peers.
//!
//! - Each session makes a fresh X25519 key pair; the public key goes to the room through
//!   signaling with our candidates.
//! - For each peer: shared secret → HKDF-SHA256 → one key per direction (so the two sides
//!   never use the same key and nonce).
//! - **Against a quantum computer later** (someone who keeps today's packets until one can
//!   undo X25519): two peers of the versions from 0.11 on make a second shared secret with
//!   ML-KEM-768 (FIPS 203) once they have found a path to each other, before anything is
//!   sealed, and the keys come from both secrets together (a hybrid: as strong as the
//!   stronger of the two, so a flaw found in the newer ML-KEM costs nothing). The peer with
//!   the higher id sends its ML-KEM key (`KemOffer`), the other one encapsulates to it and
//!   answers with the ciphertext (`KemAnswer`); see [`Identity::hybrid_to`] and
//!   [`Identity::hybrid_from`].
//!   Those two packets travel in the clear and nobody signs them. They need not be: both
//!   go into the key derivation next to the X25519 secret, so whoever changes either on
//!   the way gets two sides whose keys differ and who open nothing of each other's (and
//!   try again), not a session it can read. What says the X25519 keys are the right ones
//!   is the safety code, as before; it holds against a quantum computer too, since it
//!   has to be forged while the room is on, not later.
//!   With a peer on an older version the keys are X25519's alone, as they were.
//! - The cipher is AES-256-GCM when both machines have AES in hardware (AES-NI + PCLMULQDQ
//!   on x86, the crypto extensions on ARM; nearly every PC since 2011-2015), else
//!   ChaCha20-Poly1305, which is fast without it. Both are equally strong; on a recent desktop CPU
//!   a 32-frame 24-bit stereo packet (232 bytes) seals in ~0.19 µs with AES, ~0.47 µs with
//!   ChaCha20 (with poly1305's plain backend, see `.cargo/config.toml`; its AVX2 one took
//!   ~1.3 µs on packets this small). Each side announces its support with its
//!   key and both pick by the same rule ([`Cipher::pick`]); the pick goes into the key
//!   derivation, so if they ever disagree no packet opens (no garbled audio).
//! - Nonce = a 64-bit send counter (never reused for a key), carried in the packet header,
//!   which is authenticated too.
//! - The receiver keeps a sliding window of seen counters, so recorded packets cannot be
//!   replayed.
//! - Both sides can show a short **safety code** made from the room's public keys. If it
//!   matches on both screens, nobody (not even the signaling server) swapped the keys.
//!
//! Sealing runs on the audio thread: in place, no allocation, no locks.

use aes_gcm::Aes256Gcm;
use chacha20poly1305::aead::AeadInOut;
use chacha20poly1305::{ChaCha20Poly1305, Key, KeyInit, Nonce, Tag};
use gachi_proto::audio::{self, KEM_CT_LEN, KEM_KEY_LEN, SEALED_HEADER, TAG_LEN};
use gachi_proto::PeerId;
use hkdf::Hkdf;
use libcrux_ml_kem::mlkem768;
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use x25519_dalek::{PublicKey, StaticSecret};

/// Whether this CPU runs AES-GCM in hardware (checked once).
pub fn aes_in_hardware() -> bool {
    static FAST: OnceLock<bool> = OnceLock::new();
    *FAST.get_or_init(|| {
        #[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
        let fast =
            std::is_x86_feature_detected!("aes") && std::is_x86_feature_detected!("pclmulqdq");
        #[cfg(target_arch = "aarch64")]
        let fast = std::arch::is_aarch64_feature_detected!("aes");
        #[cfg(not(any(target_arch = "x86_64", target_arch = "x86", target_arch = "aarch64")))]
        let fast = false;
        fast
    })
}

/// The user's choice of ChaCha20 with everybody (the settings' "software" encryption).
static SOFTWARE_ONLY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Sets whether AES is left unused (see [`aes_offered`]). To be set before a room is
/// entered and not while in one: what we told the room of us and what we pick by must be
/// the same for as long as the room lasts.
pub fn set_software_only(on: bool) {
    SOFTWARE_ONLY.store(on, Ordering::Relaxed);
}

/// What we tell the room of us, and pick by: AES in hardware, and not turned down by the
/// user. Told "no", every peer picks ChaCha20 with us, whatever its version.
pub fn aes_offered() -> bool {
    aes_in_hardware() && !SOFTWARE_ONLY.load(Ordering::Relaxed)
}

/// A peer's public key and whether its CPU has AES in hardware (both from the room).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeerKey {
    pub public: [u8; 32],
    pub aes: bool,
}

/// The cipher audio to and from one peer uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cipher {
    Aes256Gcm,
    ChaCha20Poly1305,
}

impl Cipher {
    /// AES when both sides have it in hardware, else ChaCha20. Both sides compute this from
    /// the same two facts, so they agree.
    pub fn pick(mine: bool, theirs: bool) -> Self {
        if mine && theirs {
            Self::Aes256Gcm
        } else {
            Self::ChaCha20Poly1305
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Aes256Gcm => "AES-256-GCM",
            Self::ChaCha20Poly1305 => "ChaCha20-Poly1305",
        }
    }

    /// HKDF info prefix. ChaCha20 keeps the original one, so it still talks to older builds.
    fn label_for_keys(self) -> &'static [u8] {
        match self {
            Self::Aes256Gcm => b"gachi v1 audio aes-256-gcm",
            Self::ChaCha20Poly1305 => b"gachi v1 audio",
        }
    }

    /// The same for keys made from both secrets (X25519 and ML-KEM).
    fn label_for_hybrid_keys(self) -> &'static [u8] {
        match self {
            Self::Aes256Gcm => b"gachi v2 audio x25519+ml-kem-768 aes-256-gcm",
            Self::ChaCha20Poly1305 => b"gachi v2 audio x25519+ml-kem-768 chacha20-poly1305",
        }
    }
}

/// One direction's key.
enum Aead {
    Aes(Box<Aes256Gcm>),
    ChaCha(ChaCha20Poly1305),
}

/// The 32 bytes of a key, as the ciphers take it.
fn key32(key: &[u8]) -> &Key {
    key.try_into().expect("a 32-byte key")
}

impl Aead {
    fn new(cipher: Cipher, key: &[u8]) -> Self {
        match cipher {
            Cipher::Aes256Gcm => Self::Aes(Box::new(Aes256Gcm::new(key32(key)))),
            Cipher::ChaCha20Poly1305 => Self::ChaCha(ChaCha20Poly1305::new(key32(key))),
        }
    }

    fn seal(&self, nonce: &Nonce, aad: &[u8], buf: &mut [u8]) -> Tag {
        let r = match self {
            Self::Aes(k) => k.encrypt_inout_detached(nonce, aad, buf.into()),
            Self::ChaCha(k) => k.encrypt_inout_detached(nonce, aad, buf.into()),
        };
        r.expect("payload is far below either cipher's length limit")
    }

    fn open(&self, nonce: &Nonce, aad: &[u8], buf: &mut [u8], tag: &Tag) -> bool {
        match self {
            Self::Aes(k) => k
                .decrypt_inout_detached(nonce, aad, buf.into(), tag)
                .is_ok(),
            Self::ChaCha(k) => k
                .decrypt_inout_detached(nonce, aad, buf.into(), tag)
                .is_ok(),
        }
    }
}

/// What the ML-KEM exchange adds to a peer's keys: the secret, and what was sent to make it.
struct Kem<'a> {
    shared: &'a [u8],
    /// the higher id's ML-KEM key, as the encapsulating side got it
    key: &'a [u8],
    /// the ciphertext, as the decapsulating side got it
    ct: &'a [u8],
}

/// Our key pairs for one session.
pub struct Identity {
    secret: StaticSecret,
    pub public: [u8; 32],
    /// our ML-KEM-768 pair (`None`: this side does as the versions before 0.11 did, in
    /// tests)
    kem: Option<Box<mlkem768::MlKem768KeyPair>>,
    /// when the pair was made: what the send counters of its keys start from (see
    /// [`Identity::session_using`])
    born: std::time::Instant,
}

impl Identity {
    pub fn generate() -> Self {
        let secret = StaticSecret::random();
        let public = PublicKey::from(&secret).to_bytes();
        // (the thread's generator: a ChaCha stream keyed from the system's randomness)
        let seed: [u8; 64] = rand::random();
        Self {
            secret,
            public,
            kem: Some(Box::new(mlkem768::generate_key_pair(seed))),
            born: std::time::Instant::now(),
        }
    }

    /// The same identity as the versions before 0.11 had it: no ML-KEM pair, so it makes
    /// no offer and answers none.
    #[cfg(test)]
    pub(crate) fn before_0_11(mut self) -> Self {
        self.kem = None;
        self
    }

    /// Our ML-KEM key, to offer to a peer with a lower id (`None`: see [`Identity::kem`]).
    pub fn kem_key(&self) -> Option<&[u8; KEM_KEY_LEN]> {
        self.kem.as_deref().map(|k| k.pk())
    }

    /// The lower id's part of the ML-KEM exchange: encapsulates to the key the peer
    /// offered. Returns the ciphertext to answer with and the keys for this peer (from
    /// X25519 and ML-KEM together). `None` if either of the peer's keys is invalid, or we
    /// have no ML-KEM pair ourselves (then we answer nothing, like an older version).
    pub fn hybrid_to(
        &self,
        my_id: PeerId,
        their_id: PeerId,
        their: &PeerKey,
        offered: &[u8],
    ) -> Option<(Box<[u8; KEM_CT_LEN]>, PeerCrypto)> {
        self.kem.as_ref()?;
        let key = mlkem768::MlKem768PublicKey::try_from(offered).ok()?;
        // (FIPS 203's check of an encapsulation key: every coefficient reduced)
        if !mlkem768::validate_public_key(&key) {
            return None;
        }
        let (ct, shared) = mlkem768::encapsulate(&key, rand::random());
        let keys = self.derive(
            Cipher::pick(aes_offered(), their.aes),
            my_id,
            their_id,
            &their.public,
            Some(Kem {
                shared: shared.as_slice(),
                key: offered,
                ct: ct.as_slice(),
            }),
        )?;
        Some((Box::new(*ct.as_slice()), keys))
    }

    /// The higher id's part: opens the ciphertext the peer answered our offer with.
    /// A ciphertext that was not made for our key gives keys all the same (ML-KEM says
    /// nothing about it, by design), which then open nothing.
    pub fn hybrid_from(
        &self,
        my_id: PeerId,
        their_id: PeerId,
        their: &PeerKey,
        ct: &[u8],
    ) -> Option<PeerCrypto> {
        let pair = self.kem.as_deref()?;
        let sent = mlkem768::MlKem768Ciphertext::try_from(ct).ok()?;
        let shared = mlkem768::decapsulate(pair.private_key(), &sent);
        self.derive(
            Cipher::pick(aes_offered(), their.aes),
            my_id,
            their_id,
            &their.public,
            Some(Kem {
                shared: shared.as_slice(),
                key: pair.pk(),
                ct,
            }),
        )
    }

    /// Keys for talking to one peer from X25519 alone (what the versions before 0.11 use),
    /// with the cipher both sides pick. `None` if their key is invalid (low-order point).
    pub fn session_with(
        &self,
        my_id: PeerId,
        their_id: PeerId,
        their: &PeerKey,
    ) -> Option<PeerCrypto> {
        let cipher = Cipher::pick(aes_offered(), their.aes);
        self.session_using(cipher, my_id, their_id, &their.public)
    }

    /// [`Identity::session_with`] with a given cipher.
    pub fn session_using(
        &self,
        cipher: Cipher,
        my_id: PeerId,
        their_id: PeerId,
        their_public: &[u8; 32],
    ) -> Option<PeerCrypto> {
        self.derive(cipher, my_id, their_id, their_public, None)
    }

    fn derive(
        &self,
        cipher: Cipher,
        my_id: PeerId,
        their_id: PeerId,
        their_public: &[u8; 32],
        kem: Option<Kem<'_>>,
    ) -> Option<PeerCrypto> {
        let shared = self.secret.diffie_hellman(&PublicKey::from(*their_public));
        if !shared.was_contributory() {
            return None;
        }
        // both sides must derive the same bytes: order everything by peer id
        let (lo, hi) = if my_id < their_id {
            (&self.public, their_public)
        } else {
            (their_public, &self.public)
        };
        let mut info = Vec::with_capacity(64 + 128);
        let mut secret = [0u8; 64];
        secret[..32].copy_from_slice(shared.as_bytes());
        let secret = match &kem {
            None => {
                info.extend_from_slice(cipher.label_for_keys());
                &secret[..32]
            }
            // both secrets, X25519's first (each 32 bytes: nothing to tell apart), and
            // everything the two sides sent each other for them: the keys only come out
            // alike when both saw the same ML-KEM key and the same ciphertext
            Some(k) => {
                info.extend_from_slice(cipher.label_for_hybrid_keys());
                info.extend_from_slice(&Sha256::digest(k.key));
                info.extend_from_slice(&Sha256::digest(k.ct));
                secret[32..].copy_from_slice(k.shared);
                &secret[..]
            }
        };
        info.extend_from_slice(lo);
        info.extend_from_slice(hi);
        let mut okm = [0u8; 64];
        Hkdf::<Sha256>::new(None, secret)
            .expand(&info, &mut okm)
            .ok()?;
        let (lo_to_hi, hi_to_lo) = okm.split_at(32);
        let (send, recv) = if my_id < their_id {
            (lo_to_hi, hi_to_lo)
        } else {
            (hi_to_lo, lo_to_hi)
        };
        Some(PeerCrypto {
            send: Aead::new(cipher, send),
            recv: Aead::new(cipher, recv),
            cipher,
            hybrid: kem.is_some(),
            // The counter is the nonce, and the same two key pairs always give the same
            // keys: derived a second time (a peer forgotten and back, see
            // `Receiver::retired`), a counter from 0 would use the first one's nonces
            // again, which breaks either cipher. So it starts at the pair's age in
            // nanoseconds: more than any counter of earlier keys has reached, as none
            // seals a packet per nanosecond (one takes ~200 ns).
            counter: AtomicU64::new(self.born.elapsed().as_nanos() as u64),
        })
    }
}

/// Rounds of stretching for the room's safety code: about a third of a second in a release
/// build, once per change of members (see [`room_safety_code`]).
pub const SAFETY_ROUNDS: u32 = 4_000_000;

/// The version of the safety code a member shows, as it tells the room (`PeerMsg::Status`):
/// 2 for this one. The versions up to 0.8 say nothing (0) and show twelve digits of
/// another making, so a room with one of them in it cannot compare.
pub const SAFETY_VERSION: u8 = 2;

/// One sixteen-digit code for the whole room, e.g. "4829 1305 7716 0042", from every
/// member's public key. Everyone sees the same code unless someone's key was swapped on
/// the way (a man in the middle): then that person's code differs. The host reads it out,
/// the others compare.
///
/// Why sixteen digits and slow to make: whoever swaps keys does so on both sides, and is
/// free to try key after key on each until the two codes come out alike (a birthday
/// search: the square root of the possibilities on each side, not all of them). The
/// twelve digits of one hash the versions up to 0.8 showed took two million tries a side:
/// seconds, with the keys made beforehand. Sixteen digits take a hundred million a side,
/// and every try costs `SAFETY_ROUNDS` now: about two years of one processor core for a
/// room, where the keys are new every session and it has the moments of connecting.
/// Slow (see `SAFETY_ROUNDS`): not for an async thread or the audio thread.
pub fn room_safety_code(members: &[(PeerId, [u8; 32])]) -> String {
    safety_code_rounds(members, SAFETY_ROUNDS)
}

fn safety_code_rounds(members: &[(PeerId, [u8; 32])], rounds: u32) -> String {
    const LABEL: &[u8] = b"gachi v2 room safety";
    let mut sorted = members.to_vec();
    sorted.sort_by_key(|m| m.0);
    let mut h = Sha256::new().chain_update(LABEL);
    for (id, key) in &sorted {
        h.update(id.to_le_bytes());
        h.update(key);
    }
    let slow = crate::joinseal::stretch(LABEL, &[], &h.finalize(), rounds);
    let n = u64::from_le_bytes(slow[..8].try_into().expect("8 bytes")) % 10_000_000_000_000_000;
    format!(
        "{:04} {:04} {:04} {:04}",
        n / 1_000_000_000_000,
        n / 100_000_000 % 10_000,
        n / 10_000 % 10_000,
        n % 10_000
    )
}

fn nonce(counter: u64) -> Nonce {
    let mut n = [0u8; 12];
    n[..8].copy_from_slice(&counter.to_le_bytes());
    Nonce::from(n)
}

/// Keys for one peer. Shared (via `Arc`) by the audio thread (sending audio) and the
/// receive thread (pings, decrypting), hence the atomic counter.
pub struct PeerCrypto {
    send: Aead,
    recv: Aead,
    cipher: Cipher,
    hybrid: bool,
    counter: AtomicU64,
}

impl PeerCrypto {
    pub fn cipher(&self) -> Cipher {
        self.cipher
    }

    /// The keys come from X25519 and ML-KEM together (false: from X25519 alone, with a
    /// peer on a version before 0.11).
    pub fn hybrid(&self) -> bool {
        self.hybrid
    }

    /// Seals `plain` (an encoded inner packet) into `out` as a `Sealed` packet.
    /// `out` must hold `plain.len() + SEALED_OVERHEAD` bytes. Returns the packet length.
    pub fn seal(&self, me: PeerId, plain: &[u8], out: &mut [u8]) -> usize {
        let counter = self.counter.fetch_add(1, Ordering::Relaxed);
        let n = plain.len();
        audio::encode_sealed_header(out, me, counter);
        let (aad, rest) = out.split_at_mut(SEALED_HEADER);
        rest[..n].copy_from_slice(plain);
        let tag = self.send.seal(&nonce(counter), aad, &mut rest[..n]);
        rest[n..n + TAG_LEN].copy_from_slice(&tag);
        SEALED_HEADER + n + TAG_LEN
    }

    /// Decrypts a `Sealed` packet's body into `out`. Returns the inner packet's length, or
    /// `None` if it was forged, damaged or encrypted with another key.
    /// (Replay is checked separately with [`ReplayWindow`], after this succeeds.)
    pub fn open(&self, counter: u64, aad: &[u8], body: &[u8], out: &mut [u8]) -> Option<usize> {
        let n = body.len().checked_sub(TAG_LEN)?;
        let out = out.get_mut(..n)?;
        out.copy_from_slice(&body[..n]);
        let tag: &Tag = body[n..].try_into().ok()?;
        self.recv.open(&nonce(counter), aad, out, tag).then_some(n)
    }
}

/// Remembers which counters arrived recently (a sliding window as in WireGuard, kept the
/// way RFC 6479 does: a ring of words, nothing shifted), so a packet is accepted at most
/// once. Allows reordering within the window.
///
/// The window is 2048 counters minus the word being filled, at least 1984: with the
/// smallest packets and a copy of each (6000 a second) a third of a second, more than
/// any jitter buffer holds. (It was 128: 21 ms then, less than the buffer on a bad link.)
pub struct ReplayWindow {
    /// highest counter seen + 1 (0 = nothing yet)
    top: u64,
    /// bit (c % 64) of word (c / 64 % WORDS) = counter c was seen, for the counters in
    /// the window; words the window has moved past are cleared as it reaches them again
    bits: [u64; Self::WORDS],
}

impl Default for ReplayWindow {
    fn default() -> Self {
        Self {
            top: 0,
            bits: [0; Self::WORDS],
        }
    }
}

impl ReplayWindow {
    const WORDS: usize = 32;
    /// Counters this far behind the highest are still told apart.
    const SIZE: u64 = (Self::WORDS as u64 - 1) * 64;

    fn word(counter: u64) -> usize {
        (counter / 64) as usize % Self::WORDS
    }

    /// Returns true (and records it) if `counter` is new.
    pub fn accept(&mut self, counter: u64) -> bool {
        // (the last counter is never sent: taking it would wrap `top` and open the window
        // to everything seen before)
        if counter == u64::MAX {
            return false;
        }
        let bit = 1u64 << (counter % 64);
        if counter >= self.top {
            // the words the window moves into held counters a ring ago: cleared first
            // (all of them when it moves further than the ring is long)
            let newest = if self.top == 0 {
                None
            } else {
                Some((self.top - 1) / 64)
            };
            let fresh = match newest {
                Some(w) => (counter / 64 - w).min(Self::WORDS as u64),
                None => Self::WORDS as u64,
            };
            for k in 0..fresh {
                self.bits[(Self::word(counter) + Self::WORDS - k as usize) % Self::WORDS] = 0;
            }
            self.bits[Self::word(counter)] |= bit;
            self.top = counter + 1;
            return true;
        }
        let age = self.top - 1 - counter;
        if age >= Self::SIZE {
            return false; // too old to tell: drop
        }
        let w = &mut self.bits[Self::word(counter)];
        if *w & bit != 0 {
            return false;
        }
        *w |= bit;
        true
    }
}

#[cfg(test)]
mod tests {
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
    fn hybrid_pair(
        offer: impl Fn(&mut [u8]),
        answer: impl Fn(&mut [u8]),
    ) -> (PeerCrypto, PeerCrypto) {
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
        let guess = mlkem768::decapsulate(
            stranger.kem.as_deref().unwrap().private_key(),
            &mlkem768::MlKem768Ciphertext::try_from(&ct[..]).unwrap(),
        );
        let attacker = hi
            .derive(
                k_lo.cipher(),
                2,
                1,
                &lo.public,
                Some(Kem {
                    shared: guess.as_slice(),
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
        let shared = a.secret.diffie_hellman(&PublicKey::from(b.public));
        let (lo, hi) = (&a.public, &b.public); // a has the lower id
        let mut info = b"gachi v1 audio".to_vec();
        info.extend_from_slice(lo);
        info.extend_from_slice(hi);
        let mut okm = [0u8; 64];
        Hkdf::<Sha256>::new(None, shared.as_bytes())
            .expand(&info, &mut okm)
            .unwrap();
        let old = ChaCha20Poly1305::new(key32(&okm[..32]));
        let mut plain = *b"older build says hi";
        let tag = old
            .encrypt_inout_detached(&nonce(0), b"hdr", plain.as_mut_slice().into())
            .unwrap();
        let mut body = plain.to_vec();
        body.extend_from_slice(&tag);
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
        assert!(Identity::generate()
            .session_with(
                1,
                2,
                &PeerKey {
                    public: [0u8; 32],
                    aes: true
                }
            )
            .is_none());
    }

    /// A key pair from a secret given (the tests' fixed ones).
    fn identity_of(secret: [u8; 32]) -> Identity {
        let secret = StaticSecret::from(secret);
        let public = PublicKey::from(&secret).to_bytes();
        Identity {
            secret,
            public,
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
}
