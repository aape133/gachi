//! The settings' "software" encryption: ChaCha20 with everybody. (A test of its own: the
//! choice is the whole program's, and the crate's other tests run beside each other.)

use gachi_net::crypto::{self, Cipher, Identity, PeerKey};

#[test]
fn software_encryption_means_chacha20_with_everybody() {
    let (me, them) = (Identity::generate(), Identity::generate());
    // a peer with AES in its processor
    let their_key = PeerKey {
        public: them.public,
        aes: true,
    };
    // as the program starts: AES with them, if this machine has it too
    let hardware = me.session_with(1, 2, &their_key).unwrap().cipher();
    assert_eq!(hardware, Cipher::pick(crypto::aes_in_hardware(), true));

    crypto::set_software_only(true);
    // we tell the room we have no AES, so they pick ChaCha20 with us by the rule every
    // version has, and so do we
    assert!(!crypto::aes_offered());
    assert_eq!(
        Cipher::pick(true, crypto::aes_offered()),
        Cipher::ChaCha20Poly1305
    );
    let software = me.session_with(1, 2, &their_key).unwrap().cipher();
    assert_eq!(software, Cipher::ChaCha20Poly1305);

    // and back
    crypto::set_software_only(false);
    assert_eq!(crypto::aes_offered(), crypto::aes_in_hardware());
    assert_eq!(
        me.session_with(1, 2, &their_key).unwrap().cipher(),
        hardware
    );
}
