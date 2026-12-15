//! Sealing the join request and the host's answer, so the connection server passes on only
//! ciphertext.
//!
//! - The host holds a join key pair (X25519) and gives the server its public half when it
//!   opens the code. The server hands it to each newcomer.
//! - The newcomer makes a one-time key pair, does Diffie-Hellman with the host's key, and
//!   seals its request (ChaCha20-Poly1305). The host's answer is sealed with a second key
//!   from the same exchange, so only that newcomer can read it.
//! - With a room password, a key stretched from the password (PBKDF2-SHA256, 600,000
//!   rounds, salted with the room code) goes into the key derivation. The password itself is never sent: a
//!   wrong password simply makes a request the host cannot open. And a server in the middle
//!   that swapped the host's key still cannot read the request or forge the answer without
//!   the password (it could only try guesses offline, which the stretching slows down).
//! - Without a password nothing is secret between newcomer and host to begin with; the
//!   room's safety code ([`crate::crypto::room_safety_code`]) is the check against a server
//!   in the middle there.
//!
//! - **Against a quantum computer later** (versions from 0.11 on): the host also holds an
//!   ML-KEM-768 pair and gives the server that public key too. A newcomer that gets it
//!   encapsulates to it, puts the ciphertext in front of the sealed request, and both
//!   keys (request and answer) come from the X25519 secret and the ML-KEM secret together,
//!   as the audio keys do (`crate::crypto`). Someone who keeps what the server passed on
//!   and undoes X25519 one day still does not read who joined from where.
//!   A newcomer on an older version, or one the server gave no ML-KEM key, seals with
//!   X25519 alone as before, and the host opens that too. A server that leaves the key out
//!   on purpose gets no more than it has today (requests it cannot read now); the host
//!   says in its answer that it had given one, so the newcomer's log shows it.
//!
//! Every key is used once (a fresh one-time key per request), so a zero nonce is safe. The
//! host sees to its side of that: a request it has opened is not opened again
//! ([`JoinKey::open`]), so no second answer is ever sealed with the first one's key.

use crate::crypto::{encapsulate, hkdf64, new_x25519, public_of, sha256, x25519, KemPair};
use aws_lc_rs::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305};
use aws_lc_rs::agreement::PrivateKey;
use aws_lc_rs::pbkdf2;
use gachi_proto::audio::{KEM_CT_LEN, KEM_KEY_LEN};
use std::collections::{HashSet, VecDeque};
use std::sync::Mutex;

/// PBKDF2 rounds for the room password (~0.05 s in a release build; paid once per join):
/// what OWASP gives for PBKDF2-HMAC-SHA256. The versions up to 0.8 did 100,000, which a
/// server in the middle guessing passwords offline gets through six times as fast.
/// Those versions and this one cannot open each other's password requests.
pub const PASSWORD_ROUNDS: u32 = 600_000;
const ROUNDS_BEFORE: u32 = 100_000;
const LABEL: &[u8] = b"gachi v2 join password";
const LABEL_BEFORE: &[u8] = b"gachi v1 join password";

/// The room password stretched into a key, salted with the room code (so one table of
/// guesses does not fit every room). Slow on purpose.
pub fn password_key(code: &str, password: &str) -> [u8; 32] {
    password_key_rounds(code, password, PASSWORD_ROUNDS)
}

/// The key the versions up to 0.8 made of a room password. Nothing is sealed with it any
/// more. A host tries it on a request its own key does not open, for one thing: to tell a
/// newcomer on such a version who has the password right to update, where "wrong
/// password" would have them type it again and again. (It is also what
/// [`crate::router_key`] has always been made with: that value must stay what it was.)
pub fn password_key_before(code: &str, password: &str) -> [u8; 32] {
    stretch(
        LABEL_BEFORE,
        code.as_bytes(),
        password.as_bytes(),
        ROUNDS_BEFORE,
    )
}

/// A room's password as its host holds it: the key, and the earlier versions' key.
#[derive(Clone, Copy)]
pub struct PasswordKeys {
    pub now: [u8; 32],
    pub before: [u8; 32],
}

impl PasswordKeys {
    /// Slow (both stretchings): once per code and password, off the async threads.
    pub fn of(code: &str, password: &str) -> Self {
        Self {
            now: password_key(code, password),
            before: password_key_before(code, password),
        }
    }
}

fn password_key_rounds(code: &str, password: &str, rounds: u32) -> [u8; 32] {
    stretch(LABEL, code.as_bytes(), password.as_bytes(), rounds)
}

/// PBKDF2-HMAC-SHA256, one block (RFC 8018), of `secret` with the salt `label` + `salt`.
pub(crate) fn stretch(label: &[u8], salt: &[u8], secret: &[u8], rounds: u32) -> [u8; 32] {
    let salt = [label, salt].concat();
    let mut out = [0u8; 32];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        std::num::NonZeroU32::new(rounds).expect("at least one round"),
        &salt,
        secret,
        &mut out,
    );
    out
}

/// One direction's key (used once).
pub struct OneKey([u8; 32]);

impl OneKey {
    fn key(&self) -> LessSafeKey {
        LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, &self.0).expect("32 bytes"))
    }

    pub fn seal(&self, plain: &[u8]) -> Vec<u8> {
        let mut out = plain.to_vec();
        self.key()
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key([0; 12]),
                Aad::empty(),
                &mut out,
            )
            .expect("in memory");
        out
    }

    pub fn open(&self, sealed: &[u8]) -> Option<Vec<u8>> {
        let mut out = sealed.to_vec();
        let n = self
            .key()
            .open_in_place(
                Nonce::assume_unique_for_key([0; 12]),
                Aad::empty(),
                &mut out,
            )
            .ok()?
            .len();
        out.truncate(n);
        Some(out)
    }
}

/// What ML-KEM adds to an exchange: the secret, and what was sent to make it.
struct Kem<'a> {
    shared: &'a [u8],
    /// the host's ML-KEM key, as the newcomer got it
    key: &'a [u8],
    /// the ciphertext, as the host got it
    ct: &'a [u8],
}

/// Request key and answer key from one exchange.
fn keys(
    shared: &[u8; 32],
    password: Option<&[u8; 32]>,
    eph: &[u8; 32],
    host: &[u8; 32],
    kem: Option<Kem<'_>>,
) -> (OneKey, OneKey) {
    let mut ikm = [0u8; 96];
    ikm[..32].copy_from_slice(shared);
    if let Some(p) = password {
        ikm[32..64].copy_from_slice(p);
    }
    let mut info = Vec::with_capacity(32 + 1 + 128);
    // (without ML-KEM: to the byte what the versions before 0.11 derive)
    let ikm = match &kem {
        None => {
            info.extend_from_slice(b"gachi v1 join");
            &ikm[..64]
        }
        Some(k) => {
            info.extend_from_slice(b"gachi v2 join x25519+ml-kem-768");
            ikm[64..].copy_from_slice(k.shared);
            &ikm[..]
        }
    };
    info.push(password.is_some() as u8);
    info.extend_from_slice(eph);
    info.extend_from_slice(host);
    // (the keys only come out alike when both saw the same ML-KEM key and ciphertext)
    if let Some(k) = &kem {
        info.extend_from_slice(&sha256(k.key));
        info.extend_from_slice(&sha256(k.ct));
    }
    let okm = hkdf64(ikm, &info);
    let (a, b) = okm.split_at(32);
    (
        OneKey(a.try_into().expect("32")),
        OneKey(b.try_into().expect("32")),
    )
}

/// Why [`JoinKey::open`] gave no request back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unopened {
    /// it does not open: a wrong password, or tampered with
    Wrong,
    /// it opens, and was opened before: the same request, passed on once more
    Again,
}

/// How many opened requests a join key remembers (see [`Opened`]).
const OPENED_KEPT: usize = 4096;

/// The one-time keys of the requests a join key has opened: the newest [`OPENED_KEPT`]. A
/// room sees a few newcomers an hour. To push one out of here takes that many requests
/// that open (made with the password, where the room has one), and the connection server
/// lets one address try 40 a minute.
#[derive(Default)]
struct Opened {
    keys: HashSet<[u8; 32]>,
    oldest_first: VecDeque<[u8; 32]>,
}

impl Opened {
    /// Notes `eph`; whether it is the first time.
    fn first(&mut self, eph: &[u8; 32]) -> bool {
        if !self.keys.insert(*eph) {
            return false;
        }
        self.oldest_first.push_back(*eph);
        if self.oldest_first.len() > OPENED_KEPT {
            if let Some(old) = self.oldest_first.pop_front() {
                self.keys.remove(&old);
            }
        }
        true
    }
}

/// The host's join key pairs (X25519 and ML-KEM-768). Live in memory only, for as long
/// as the app runs.
pub struct JoinKey {
    secret: PrivateKey,
    pub public: [u8; 32],
    kem: Box<KemPair>,
    opened: Mutex<Opened>,
}

impl JoinKey {
    pub fn generate() -> Self {
        let secret = new_x25519();
        Self {
            public: public_of(&secret),
            secret,
            kem: Box::new(KemPair::generate()),
            opened: Mutex::default(),
        }
    }

    /// The ML-KEM public key, for the newcomers that know of it (from 0.11 on).
    pub fn kem_public(&self) -> &[u8; KEM_KEY_LEN] {
        &self.kem.pk
    }

    /// Host: opens a newcomer's request. `password`: the room's [`password_key`], if the
    /// room has one. Returns the request and the key to seal the answer with, or why not.
    ///
    /// Once per request. The answer's key is good for one answer (its nonce is zero): two
    /// answers sealed with it would give away what they say to whoever passed them on, and
    /// let that one change them. A connection server (or whoever sits in its place) that
    /// hands the host a request a second time must not get a second answer, so the request's
    /// one-time key is remembered once it has opened, and refused from then on
    /// ([`Unopened::Again`]). A request that did not open is not remembered: nothing is
    /// sealed for it.
    pub fn open(
        &self,
        eph: &[u8; 32],
        password: Option<&[u8; 32]>,
        sealed: &[u8],
    ) -> Result<(Vec<u8>, OneKey), Unopened> {
        let opened = self.unseal(eph, password, sealed).ok_or(Unopened::Wrong)?;
        let mut before = self.opened.lock().unwrap_or_else(|e| e.into_inner());
        if !before.first(eph) {
            return Err(Unopened::Again);
        }
        Ok(opened)
    }

    /// The request and the answer's key, if `sealed` opens.
    fn unseal(
        &self,
        eph: &[u8; 32],
        password: Option<&[u8; 32]>,
        sealed: &[u8],
    ) -> Option<(Vec<u8>, OneKey)> {
        let shared = x25519(&self.secret, eph)?;
        let (req, answer) = keys(&shared, password, eph, &self.public, None);
        if let Some(plain) = req.open(sealed) {
            return Some((plain, answer));
        }
        // not X25519's keys alone: a newcomer that had our ML-KEM key put its ciphertext
        // in front (anything else of that length gives keys that open nothing)
        let (ct, rest) = sealed.split_at_checked(KEM_CT_LEN)?;
        let kem_shared = self.kem.decapsulate(ct)?;
        let (req, answer) = keys(
            &shared,
            password,
            eph,
            &self.public,
            Some(Kem {
                shared: &kem_shared,
                key: &self.kem.pk,
                ct,
            }),
        );
        Some((req.open(rest)?, answer))
    }
}

/// Newcomer: seals a request to the host's join key, with X25519 alone (as the versions
/// before 0.11 do, and as we do when the server gave us no ML-KEM key of the host's).
/// Returns our one-time public key, the sealed request, and the key the host's answer
/// will be sealed with.
pub fn seal(
    host: &[u8; 32],
    password: Option<&[u8; 32]>,
    plain: &[u8],
) -> Option<([u8; 32], Vec<u8>, OneKey)> {
    seal_to(host, None, password, plain)
}

/// [`seal`], to the host's ML-KEM key as well when there is one (`host_kem`): the
/// ciphertext goes in front of the sealed request. `None` if either key is invalid.
pub fn seal_to(
    host: &[u8; 32],
    host_kem: Option<&[u8]>,
    password: Option<&[u8; 32]>,
    plain: &[u8],
) -> Option<([u8; 32], Vec<u8>, OneKey)> {
    let secret = new_x25519();
    let eph = public_of(&secret);
    let shared = x25519(&secret, host)?;
    let Some(host_kem) = host_kem else {
        let (req, answer) = keys(&shared, password, &eph, host, None);
        return Some((eph, req.seal(plain), answer));
    };
    let (ct, kem_shared) = encapsulate(host_kem)?;
    let (req, answer) = keys(
        &shared,
        password,
        &eph,
        host,
        Some(Kem {
            shared: &kem_shared,
            key: host_kem,
            ct: &ct[..],
        }),
    );
    let mut sealed = ct.to_vec();
    sealed.extend_from_slice(&req.seal(plain));
    Some((eph, sealed, answer))
}

#[cfg(test)]
mod tests;
