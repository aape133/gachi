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
//!   a 32-frame 24-bit stereo packet (204 bytes inside) seals in ~0.13 µs with AES, ~0.18 µs
//!   with ChaCha20, and opens in ~0.11 and ~0.16 µs. Each side announces its support with its
//!   key and both pick by the same rule ([`Cipher::pick`]); the pick goes into the key
//!   derivation, so if they ever disagree no packet opens (no garbled audio).
//! - All of it (X25519, ML-KEM-768, HKDF, both ciphers) is AWS-LC's, through aws-lc-rs: the
//!   library the app's TLS uses too. The bytes are what 0.9 and 0.11 made with the
//!   libraries they had (RustCrypto, libcrux-ml-kem): the tests hold them to it to the byte.
//! - Nonce = a 64-bit send counter (never reused for a key), carried in the packet header,
//!   which is authenticated too.
//! - The receiver keeps a sliding window of seen counters, so recorded packets cannot be
//!   replayed.
//! - Both sides can show a short **safety code** made from the room's public keys. If it
//!   matches on both screens, nobody (not even the signaling server) swapped the keys.
//!
//! Sealing runs on the audio thread: in place, no allocation, no locks.

use aws_lc_rs::aead::{self, Aad, LessSafeKey, UnboundKey};
use aws_lc_rs::agreement::{self, PrivateKey, UnparsedPublicKey, X25519};
use aws_lc_rs::digest::{self, SHA256};
use aws_lc_rs::hkdf;
use aws_lc_rs::kem::{Ciphertext, DecapsulationKey, EncapsulationKey, ML_KEM_768};
use gachi_proto::audio::{self, KEM_CT_LEN, KEM_KEY_LEN, SEALED_HEADER, TAG_LEN};
use gachi_proto::PeerId;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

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

/// One direction's key. (Made off the audio thread; sealing and opening with it allocate
/// nothing and work in the buffers given.)
struct Aead(LessSafeKey);

impl Aead {
    fn new(cipher: Cipher, key: &[u8]) -> Self {
        let alg = match cipher {
            Cipher::Aes256Gcm => &aead::AES_256_GCM,
            Cipher::ChaCha20Poly1305 => &aead::CHACHA20_POLY1305,
        };
        Self(LessSafeKey::new(
            UnboundKey::new(alg, key).expect("a 32-byte key"),
        ))
    }

    /// Seals `buf` in place; returns the tag.
    fn seal(&self, nonce: [u8; 12], aad: &[u8], buf: &mut [u8]) -> [u8; TAG_LEN] {
        let tag = self
            .0
            .seal_in_place_separate_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                Aad::from(aad),
                buf,
            )
            .expect("payload is far below either cipher's length limit");
        tag.as_ref().try_into().expect("a 16-byte tag")
    }

    /// Opens `ct` with its `tag` into `out` (as long as `ct`).
    fn open(&self, nonce: [u8; 12], aad: &[u8], ct: &[u8], tag: &[u8], out: &mut [u8]) -> bool {
        self.0
            .open_separate_gather(
                aead::Nonce::assume_unique_for_key(nonce),
                Aad::from(aad),
                ct,
                tag,
                out,
            )
            .is_ok()
    }
}

/// X25519 between our key and theirs. `None` for a key that gives no secret: a low-order
/// point, whose shared secret is all zeros (known to anyone).
pub(crate) fn x25519(mine: &PrivateKey, theirs: &[u8; 32]) -> Option<[u8; 32]> {
    agreement::agree(mine, UnparsedPublicKey::new(&X25519, theirs), (), |s| {
        s.try_into().map_err(|_| ())
    })
    .ok()
}

/// The public half of an X25519 key, as it is sent.
pub(crate) fn public_of(key: &PrivateKey) -> [u8; 32] {
    key.compute_public_key()
        .expect("an X25519 key's public half")
        .as_ref()
        .try_into()
        .expect("32 bytes")
}

/// A new X25519 key from the system's randomness.
pub(crate) fn new_x25519() -> PrivateKey {
    PrivateKey::generate(&X25519).expect("an X25519 key")
}

/// HKDF-SHA256 (RFC 5869) without a salt: 64 bytes from `ikm` for `info`.
pub(crate) fn hkdf64(ikm: &[u8], info: &[u8]) -> [u8; 64] {
    struct Len64;
    impl hkdf::KeyType for Len64 {
        fn len(&self) -> usize {
            64
        }
    }
    let mut okm = [0u8; 64];
    hkdf::Salt::new(hkdf::HKDF_SHA256, &[])
        .extract(ikm)
        .expand(&[info], Len64)
        .and_then(|o| o.fill(&mut okm))
        .expect("64 bytes is a valid length");
    okm
}

pub(crate) fn sha256(data: &[u8]) -> [u8; 32] {
    digest::digest(&SHA256, data)
        .as_ref()
        .try_into()
        .expect("32 bytes")
}

/// An ML-KEM-768 key pair: the private key, and the public one as it is sent.
pub(crate) struct KemPair {
    dk: DecapsulationKey,
    pub(crate) pk: [u8; KEM_KEY_LEN],
}

impl KemPair {
    pub(crate) fn generate() -> Self {
        let dk = DecapsulationKey::generate(&ML_KEM_768).expect("an ML-KEM-768 key pair");
        let pk = dk
            .encapsulation_key()
            .and_then(|k| k.key_bytes())
            .expect("its public key")
            .as_ref()
            .try_into()
            .expect("an ML-KEM-768 public key");
        Self { dk, pk }
    }

    /// The secret in a ciphertext sent to our key (`None`: not a ciphertext's length).
    /// A ciphertext that was not made for our key gives a secret all the same (FIPS 203's
    /// implicit rejection), which then opens nothing.
    pub(crate) fn decapsulate(&self, ct: &[u8]) -> Option<[u8; 32]> {
        if ct.len() != KEM_CT_LEN {
            return None;
        }
        let shared = self.dk.decapsulate(Ciphertext::from(ct)).ok()?;
        shared.as_ref().try_into().ok()
    }
}

/// Encapsulates to someone's ML-KEM key: the ciphertext and the secret in it. `None` if
/// the key is none: not a key's length, or a coefficient not reduced (FIPS 203's check of
/// an encapsulation key, which encapsulating does first).
pub(crate) fn encapsulate(key: &[u8]) -> Option<(Box<[u8; KEM_CT_LEN]>, [u8; 32])> {
    let (ct, shared) = EncapsulationKey::new(&ML_KEM_768, key)
        .ok()?
        .encapsulate()
        .ok()?;
    Some((
        Box::new(ct.as_ref().try_into().ok()?),
        shared.as_ref().try_into().ok()?,
    ))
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
    secret: PrivateKey,
    pub public: [u8; 32],
    /// our ML-KEM-768 pair (`None`: this side does as the versions before 0.11 did, in
    /// tests)
    kem: Option<Box<KemPair>>,
    /// when the pair was made: what the send counters of its keys start from (see
    /// [`Identity::session_using`])
    born: std::time::Instant,
}

impl Identity {
    pub fn generate() -> Self {
        let secret = new_x25519();
        Self {
            public: public_of(&secret),
            secret,
            kem: Some(Box::new(KemPair::generate())),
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
        self.kem.as_deref().map(|k| &k.pk)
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
        // (refused: a key that is none, see `encapsulate`)
        let (ct, shared) = encapsulate(offered)?;
        let keys = self.derive(
            Cipher::pick(aes_offered(), their.aes),
            my_id,
            their_id,
            &their.public,
            Some(Kem {
                shared: &shared,
                key: offered,
                ct: &ct[..],
            }),
        )?;
        Some((ct, keys))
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
        let shared = pair.decapsulate(ct)?;
        self.derive(
            Cipher::pick(aes_offered(), their.aes),
            my_id,
            their_id,
            &their.public,
            Some(Kem {
                shared: &shared,
                key: &pair.pk,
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
        let shared = x25519(&self.secret, their_public)?;
        // both sides must derive the same bytes: order everything by peer id
        let (lo, hi) = if my_id < their_id {
            (&self.public, their_public)
        } else {
            (their_public, &self.public)
        };
        let mut info = Vec::with_capacity(64 + 128);
        let mut secret = [0u8; 64];
        secret[..32].copy_from_slice(&shared);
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
                info.extend_from_slice(&sha256(k.key));
                info.extend_from_slice(&sha256(k.ct));
                secret[32..].copy_from_slice(k.shared);
                &secret[..]
            }
        };
        info.extend_from_slice(lo);
        info.extend_from_slice(hi);
        let okm = hkdf64(secret, &info);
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
    let mut h = digest::Context::new(&SHA256);
    h.update(LABEL);
    for (id, key) in &sorted {
        h.update(&id.to_le_bytes());
        h.update(key);
    }
    let slow = crate::joinseal::stretch(LABEL, &[], h.finish().as_ref(), rounds);
    let n = u64::from_le_bytes(slow[..8].try_into().expect("8 bytes")) % 10_000_000_000_000_000;
    format!(
        "{:04} {:04} {:04} {:04}",
        n / 1_000_000_000_000,
        n / 100_000_000 % 10_000,
        n / 10_000 % 10_000,
        n % 10_000
    )
}

fn nonce(counter: u64) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[..8].copy_from_slice(&counter.to_le_bytes());
    n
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
        let tag = self.send.seal(nonce(counter), aad, &mut rest[..n]);
        rest[n..n + TAG_LEN].copy_from_slice(&tag);
        SEALED_HEADER + n + TAG_LEN
    }

    /// Decrypts a `Sealed` packet's body into `out`. Returns the inner packet's length, or
    /// `None` if it was forged, damaged or encrypted with another key.
    /// (Replay is checked separately with [`ReplayWindow`], after this succeeds.)
    pub fn open(&self, counter: u64, aad: &[u8], body: &[u8], out: &mut [u8]) -> Option<usize> {
        let n = body.len().checked_sub(TAG_LEN)?;
        let out = out.get_mut(..n)?;
        let (ct, tag) = body.split_at(n);
        self.recv
            .open(nonce(counter), aad, ct, tag, out)
            .then_some(n)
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

    /// Whether `counter`, taken just now, is the highest there is: the newest packet from
    /// this peer. One that came late, behind others, is new and not the newest.
    pub fn newest(&self, counter: u64) -> bool {
        self.top.checked_sub(1) == Some(counter)
    }
}

#[cfg(test)]
mod tests;
