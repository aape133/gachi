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
//! Every key is used once (a fresh one-time key per request), so a zero nonce is safe.

use chacha20poly1305::aead::Aead;
use chacha20poly1305::{ChaCha20Poly1305, Key, KeyInit, Nonce};
use gachi_proto::audio::{KEM_CT_LEN, KEM_KEY_LEN};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use libcrux_ml_kem::mlkem768;
use sha2::Sha256;
use x25519_dalek::{PublicKey, StaticSecret};

/// PBKDF2 rounds for the room password (~0.2 s in a release build; paid once per join):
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
    let mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret).expect("any key length");
    let mut u = mac
        .clone()
        .chain_update(label)
        .chain_update(salt)
        .chain_update(1u32.to_be_bytes())
        .finalize()
        .into_bytes();
    let mut out: [u8; 32] = u.into();
    for _ in 1..rounds {
        u = mac.clone().chain_update(u).finalize().into_bytes();
        for (o, x) in out.iter_mut().zip(u.iter()) {
            *o ^= x;
        }
    }
    out
}

/// One direction's key (used once).
pub struct OneKey([u8; 32]);

impl OneKey {
    pub fn seal(&self, plain: &[u8]) -> Vec<u8> {
        ChaCha20Poly1305::new(&Key::from(self.0))
            .encrypt(&Nonce::from([0u8; 12]), plain)
            .expect("in memory")
    }

    pub fn open(&self, sealed: &[u8]) -> Option<Vec<u8>> {
        ChaCha20Poly1305::new(&Key::from(self.0))
            .decrypt(&Nonce::from([0u8; 12]), sealed)
            .ok()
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
        info.extend_from_slice(&<Sha256 as sha2::Digest>::digest(k.key));
        info.extend_from_slice(&<Sha256 as sha2::Digest>::digest(k.ct));
    }
    let mut okm = [0u8; 64];
    Hkdf::<Sha256>::new(None, ikm)
        .expand(&info, &mut okm)
        .expect("64 bytes is a valid length");
    let (a, b) = okm.split_at(32);
    (
        OneKey(a.try_into().expect("32")),
        OneKey(b.try_into().expect("32")),
    )
}

/// The host's join key pairs (X25519 and ML-KEM-768). Live in memory only, for as long
/// as the app runs.
pub struct JoinKey {
    secret: StaticSecret,
    pub public: [u8; 32],
    kem: Box<mlkem768::MlKem768KeyPair>,
}

impl JoinKey {
    pub fn generate() -> Self {
        let secret = StaticSecret::random();
        let public = PublicKey::from(&secret).to_bytes();
        Self {
            secret,
            public,
            kem: Box::new(mlkem768::generate_key_pair(rand::random())),
        }
    }

    /// The ML-KEM public key, for the newcomers that know of it (from 0.11 on).
    pub fn kem_public(&self) -> &[u8; KEM_KEY_LEN] {
        self.kem.pk()
    }

    /// Host: opens a newcomer's request. `password`: the room's [`password_key`], if the
    /// room has one. Returns the request and the key to seal the answer with; `None` if it
    /// does not open (wrong password, or tampered with).
    pub fn open(
        &self,
        eph: &[u8; 32],
        password: Option<&[u8; 32]>,
        sealed: &[u8],
    ) -> Option<(Vec<u8>, OneKey)> {
        let shared = self.secret.diffie_hellman(&PublicKey::from(*eph));
        if !shared.was_contributory() {
            return None;
        }
        let (req, answer) = keys(shared.as_bytes(), password, eph, &self.public, None);
        if let Some(plain) = req.open(sealed) {
            return Some((plain, answer));
        }
        // not X25519's keys alone: a newcomer that had our ML-KEM key put its ciphertext
        // in front (anything else of that length gives keys that open nothing)
        let (ct, rest) = sealed.split_at_checked(KEM_CT_LEN)?;
        let sent = mlkem768::MlKem768Ciphertext::try_from(ct).ok()?;
        let kem_shared = mlkem768::decapsulate(self.kem.private_key(), &sent);
        let (req, answer) = keys(
            shared.as_bytes(),
            password,
            eph,
            &self.public,
            Some(Kem {
                shared: kem_shared.as_slice(),
                key: self.kem.pk(),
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
    let secret = StaticSecret::random();
    let eph = PublicKey::from(&secret).to_bytes();
    let shared = secret.diffie_hellman(&PublicKey::from(*host));
    if !shared.was_contributory() {
        return None;
    }
    let Some(host_kem) = host_kem else {
        let (req, answer) = keys(shared.as_bytes(), password, &eph, host, None);
        return Some((eph, req.seal(plain), answer));
    };
    let key = mlkem768::MlKem768PublicKey::try_from(host_kem).ok()?;
    if !mlkem768::validate_public_key(&key) {
        return None;
    }
    let (ct, kem_shared) = mlkem768::encapsulate(&key, rand::random());
    let (req, answer) = keys(
        shared.as_bytes(),
        password,
        &eph,
        host,
        Some(Kem {
            shared: kem_shared.as_slice(),
            key: host_kem,
            ct: ct.as_slice(),
        }),
    );
    let mut sealed = ct.as_slice().to_vec();
    sealed.extend_from_slice(&req.seal(plain));
    Some((eph, sealed, answer))
}

#[cfg(test)]
mod tests;
