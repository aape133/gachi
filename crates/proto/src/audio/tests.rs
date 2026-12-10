use super::*;

#[test]
fn kem_packets_roundtrip_and_only_at_their_own_length() {
    let (key, ct) = ([7u8; KEM_KEY_LEN], [9u8; KEM_CT_LEN]);
    let mut out = [0u8; MAX_KEM];
    let n = encode_kem(&mut out, false, 5, 0xABCD_0123, &key);
    assert_eq!(n, MAX_KEM);
    assert_eq!(
        decode(&out[..n]),
        Ok(Packet::KemOffer {
            sender: 5,
            token: 0xABCD_0123,
            key: &key
        })
    );
    assert_eq!(decode(&out[..n - 1]), Err(DecodeError::LengthMismatch));
    let n = encode_kem(&mut out, true, 3, 1, &ct);
    assert_eq!(
        decode(&out[..n]),
        Ok(Packet::KemAnswer {
            sender: 3,
            token: 1,
            ct: &ct
        })
    );
    // (a ciphertext under an offer's kind is not a key)
    out[1] = Kind::KemOffer as u8;
    assert_eq!(decode(&out[..n]), Err(DecodeError::LengthMismatch));
}

fn roundtrip(format: SampleFormat, tolerance: f32) {
    let samples: Vec<f32> = (0..64).map(|i| ((i as f32) * 0.1).sin() * 0.9).collect();
    let mut buf = [0u8; MAX_PACKET];
    let n = encode_audio(&mut buf, 3, 42, 2, format, &samples);
    let Packet::Audio {
        sender,
        header,
        payload,
    } = decode(&buf[..n]).unwrap()
    else {
        panic!("not audio")
    };
    assert_eq!(
        (sender, header.seq, header.frames, header.channels),
        (3, 42, 32, 2)
    );
    let mut out = [0f32; 64];
    assert_eq!(decode_samples(&header, payload, &mut out), 64);
    for (a, b) in samples.iter().zip(out.iter()) {
        assert!((a - b).abs() < tolerance, "{a} vs {b}");
    }
}

#[test]
fn pcm16_roundtrip() {
    roundtrip(SampleFormat::Pcm16, 1.0 / 10000.0); // rounding, the dither, 32767 against 32768
}

/// A tone quieter than one 16-bit step: rounding alone would send silence (or a square
/// wave); with the noise added first, the tone is in what arrives.
#[test]
fn pcm16_keeps_what_is_below_a_step() {
    let amp = 0.4 / 32767.0;
    let (mut sum, mut all_zero) = (0f64, true);
    let mut buf = [0u8; MAX_PACKET];
    let mut out = [0f32; 64];
    for seq in 0..3000u32 {
        let tone: Vec<f32> = (0..64)
            .map(|k| amp * (std::f32::consts::TAU * (seq as usize * 64 + k) as f32 / 48.0).sin())
            .collect();
        let n = encode_audio(&mut buf, 1, seq, 1, SampleFormat::Pcm16, &tone);
        let Ok(Packet::Audio {
            header, payload, ..
        }) = decode(&buf[..n])
        else {
            panic!()
        };
        decode_samples(&header, payload, &mut out);
        for (o, t) in out.iter().zip(&tone) {
            sum += (*o * *t) as f64;
            all_zero &= *o == 0.0;
        }
    }
    // what arrived correlates with the tone at about its own power
    let power = 3000.0 * 64.0 * (amp as f64).powi(2) / 2.0;
    assert!(
        !all_zero && sum > 0.7 * power && sum < 1.3 * power,
        "{sum:e} vs {power:e}"
    );
    // and silence stays silence
    let n = encode_audio(&mut buf, 1, 7, 1, SampleFormat::Pcm16, &[0.0; 64]);
    assert!(buf[AUDIO_HEADER..n].iter().all(|&b| b == 0));
}

#[test]
fn pcm24_roundtrip() {
    roundtrip(SampleFormat::Pcm24, 1.0 / 4_000_000.0);
}

#[test]
fn pcm24_negative_full_scale() {
    let mut buf = [0u8; MAX_PACKET];
    let n = encode_audio(&mut buf, 1, 0, 1, SampleFormat::Pcm24, &[-1.0]);
    let Packet::Audio {
        header, payload, ..
    } = decode(&buf[..n]).unwrap()
    else {
        panic!()
    };
    let mut out = [0f32; 1];
    decode_samples(&header, payload, &mut out);
    assert!((out[0] + 1.0).abs() < 1e-6);
}

#[test]
fn rejects_malformed_audio() {
    let mut buf = [0u8; MAX_PACKET];
    let n = encode_audio(&mut buf, 1, 0, 2, SampleFormat::Pcm16, &[0.0; 8]);
    assert_eq!(decode(&buf[..n - 1]), Err(DecodeError::LengthMismatch));
    buf[10] = 9; // channels
    assert_eq!(decode(&buf[..n]), Err(DecodeError::BadAudioHeader));
    assert_eq!(decode(&[MAGIC, 1]), Err(DecodeError::TooShort));
    assert_eq!(decode(&[0, 1, 0, 0]), Err(DecodeError::BadMagic));
    assert_eq!(
        decode(&[MAGIC, 99, 0, 0]),
        Err(DecodeError::UnknownKind(99))
    );
}

#[test]
fn sealed_layout() {
    let mut buf = [0u8; 64];
    encode_sealed_header(&mut buf, 3, 0x0102_0304_0506_0708);
    let n = SEALED_HEADER + 20 + TAG_LEN;
    let Packet::Sealed {
        sender,
        counter,
        aad,
        body,
    } = decode(&buf[..n]).unwrap()
    else {
        panic!()
    };
    assert_eq!(
        (sender, counter, aad.len(), body.len()),
        (3, 0x0102_0304_0506_0708, 12, 36)
    );
    assert_eq!(
        decode(&buf[..SEALED_HEADER + TAG_LEN]),
        Err(DecodeError::TooShort)
    );
}

#[test]
fn control_roundtrip() {
    let mut buf = [0u8; 32];
    let n = encode_pong(&mut buf, 5, 9, 123_456, 777);
    assert_eq!(
        decode(&buf[..n]),
        Ok(Packet::Pong {
            sender: 5,
            nonce: 9,
            sent_us: 123_456,
            their_us: 777
        })
    );
    let n = encode_ping(&mut buf, 5, 9, 1);
    assert_eq!(
        decode(&buf[..n]),
        Ok(Packet::Ping {
            sender: 5,
            nonce: 9,
            sent_us: 1
        })
    );
    let n = encode_bye(&mut buf, 5);
    assert_eq!(decode(&buf[..n]), Ok(Packet::Bye { sender: 5 }));
    let n = encode_control_ack(&mut buf, 5, 41);
    assert_eq!(
        decode(&buf[..n]),
        Ok(Packet::ControlAck { sender: 5, seq: 41 })
    );
    let mut big = [0u8; MAX_INNER];
    let n = encode_control(&mut big, 5, 40, b"{\"t\":\"chat\"}");
    assert_eq!(
        decode(&big[..n]),
        Ok(Packet::Control {
            sender: 5,
            seq: 40,
            payload: b"{\"t\":\"chat\"}"
        })
    );
    let n = encode_control(&mut big, 5, 40, &[b'x'; MAX_CONTROL_PAYLOAD]);
    assert!(decode(&big[..n]).is_ok());
    assert_eq!(n, MAX_INNER.min(CONTROL_HEADER + MAX_CONTROL_PAYLOAD));
    let n = encode_punch(&mut buf, false, 5, 77);
    assert_eq!(
        decode(&buf[..n]),
        Ok(Packet::Punch {
            sender: 5,
            token: 77
        })
    );
}
