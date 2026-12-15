//! Easy Save 3, the most used save plugin in Unity games, can encrypt its
//! files: AES-128 in CBC mode with PKCS7 padding, the 16-byte IV at the
//! start of the file, and the key made from a password with PBKDF2
//! (HMAC-SHA1, 100 rounds, the IV as salt). Games that do not set their
//! own password use the plugin's default, `password`.

use aes::Aes128;
use cbc::cipher::block_padding::Pkcs7;
use cbc::cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit};
use sha1::Sha1;

pub const DEFAULT_PASSWORD: &str = "password";

const ROUNDS: u32 = 100;

fn key(password: &str, iv: &[u8; 16]) -> [u8; 16] {
    let mut key = [0u8; 16];
    pbkdf2::pbkdf2_hmac::<Sha1>(password.as_bytes(), iv, ROUNDS, &mut key);
    key
}

/// The right size for an IV and whole AES blocks.
pub fn could_be(bytes: &[u8]) -> bool {
    bytes.len() >= 32 && bytes.len() % 16 == 0
}

/// The plain bytes and the IV, or None if the password does not fit.
pub fn decrypt(bytes: &[u8], password: &str) -> Option<(Vec<u8>, [u8; 16])> {
    if !could_be(bytes) {
        return None;
    }
    let iv: [u8; 16] = bytes[..16].try_into().ok()?;
    let key = key(password, &iv);
    let plain = cbc::Decryptor::<Aes128>::new(&key.into(), &iv.into())
        .decrypt_padded_vec::<Pkcs7>(&bytes[16..])
        .ok()?;
    Some((plain, iv))
}

/// Encrypts like Easy Save 3 does, with the IV the file had.
pub fn encrypt(plain: &[u8], password: &str, iv: &[u8; 16]) -> Vec<u8> {
    let key = key(password, iv);
    let mut out = iv.to_vec();
    out.extend(
        cbc::Encryptor::<Aes128>::new(&key.into(), &(*iv).into())
            .encrypt_padded_vec::<Pkcs7>(plain),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::{Edit, FieldValue, Layer, parse};

    const IV: [u8; 16] = *b"0123456789abcdef";

    #[test]
    fn decrypts_what_it_encrypts_and_refuses_a_wrong_password() {
        let data = encrypt(b"{\"a\":1}", "secret", &IV);
        assert!(could_be(&data));
        assert_eq!(decrypt(&data, "secret").unwrap().0, b"{\"a\":1}");
        // A wrong key almost never leaves valid padding and JSON.
        assert!(
            decrypt(&data, "nope").is_none_or(|(p, _)| p != b"{\"a\":1}"),
            "wrong password decrypted"
        );
    }

    #[test]
    fn known_vector() {
        // PBKDF2-HMAC-SHA1("password", IV, 100, 16), checked against
        // Python's hashlib.pbkdf2_hmac.
        assert_eq!(
            key("password", &IV),
            [
                0x61, 0xdc, 0xf8, 0x77, 0xbf, 0xf8, 0xa0, 0x47, 0xdd, 0xac, 0xfd, 0xda, 0x25, 0xf8,
                0x03, 0x58
            ]
        );
    }

    #[test]
    fn opens_a_file_made_by_another_aes_implementation() {
        // Made with Python's cryptography package, the same way ES3 does.
        let hex = "5a415a414d5445535449563132333435e347c81f2886793e179a0e52bfb853fc9807d0632a995b030e87ce6ac4e32e6d16d69a802f7c98293ba1ec388e16e4b8";
        let bytes: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        let (plain, iv) = decrypt(&bytes, DEFAULT_PASSWORD).unwrap();
        assert_eq!(plain, br#"{"gold":{"__type":"int","value":7}}"#);
        assert_eq!(encrypt(&plain, DEFAULT_PASSWORD, &iv), bytes);
    }

    #[test]
    fn es3_saves_open_with_the_default_or_a_given_password() {
        let save = br#"{"money":{"__type":"int","value":250},"level":{"__type":"int","value":3}}"#;
        let file = encrypt(save, DEFAULT_PASSWORD, &IV);
        let doc = parse(&file, None).unwrap();
        assert_eq!(
            doc.layers,
            vec![Layer::Es3 {
                password: DEFAULT_PASSWORD.into(),
                iv: IV
            }]
        );
        let money = doc.fields.iter().find(|f| f.path == "money.value").unwrap();
        assert_eq!(money.kind, Some("money"));
        assert_eq!(money.label, "money");
        let out = doc
            .apply(&[Edit {
                index: money.index,
                path: money.path.clone(),
                value: FieldValue::Int(1_000_000),
            }])
            .unwrap();
        let plain = decrypt(&out, DEFAULT_PASSWORD).unwrap().0;
        assert!(
            String::from_utf8(plain)
                .unwrap()
                .contains("\"value\":1000000")
        );

        let own = encrypt(save, "game-secret", &IV);
        assert!(matches!(
            parse(&own, None),
            Err(crate::SaveError::NeedsPassword)
        ));
        assert_eq!(parse(&own, Some("game-secret")).unwrap().fields.len(), 2);
    }

    #[test]
    fn compressed_and_encrypted_es3_saves_keep_both_layers() {
        use std::io::Write;
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(br#"{"gold":{"__type":"int","value":7}}"#)
            .unwrap();
        let file = encrypt(&gz.finish().unwrap(), DEFAULT_PASSWORD, &IV);
        let doc = parse(&file, None).unwrap();
        assert_eq!(doc.layers.len(), 2);
        assert_eq!(doc.layers[1], Layer::Gzip);
        let out = doc
            .apply(&[Edit {
                index: 0,
                path: "gold.value".into(),
                value: FieldValue::Int(70),
            }])
            .unwrap();
        assert_eq!(
            parse(&out, None).unwrap().fields[0].value,
            FieldValue::Int(70)
        );
    }
}
