//! Encryption for secrets the server must read back, such as the provider's refresh token, which it
//! sends to the provider. AES-256-GCM with a fresh random nonce per value. The associated data binds
//! each value to its row, so a ciphertext copied to another session does not open.

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

/// Seals and opens values with one key.
pub struct Sealer {
    key: LessSafeKey,
}

impl Sealer {
    /// Builds a sealer from a base64 key of exactly 32 bytes. Generate one with
    /// `openssl rand -base64 32`.
    pub fn from_base64(encoded: &str) -> Result<Self, String> {
        let bytes = URL_SAFE_NO_PAD
            .decode(encoded.trim().trim_end_matches('='))
            .or_else(|_| base64::engine::general_purpose::STANDARD.decode(encoded.trim()))
            .map_err(|_| "AUTH_ENCRYPTION_KEY must be base64".to_string())?;
        if bytes.len() != 32 {
            return Err(format!(
                "AUTH_ENCRYPTION_KEY must decode to 32 bytes, not {}",
                bytes.len()
            ));
        }
        let key = UnboundKey::new(&AES_256_GCM, &bytes)
            .map_err(|_| "AUTH_ENCRYPTION_KEY was rejected".to_string())?;
        Ok(Self {
            key: LessSafeKey::new(key),
        })
    }

    /// Encrypts `plaintext`, bound to `context`. The result is base64 of nonce, ciphertext and tag.
    pub fn seal(&self, plaintext: &str, context: &str) -> Result<String, String> {
        let mut nonce = [0u8; NONCE_LEN];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| "no randomness for a nonce".to_string())?;
        let mut buffer = plaintext.as_bytes().to_vec();
        self.key
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(context.as_bytes()),
                &mut buffer,
            )
            .map_err(|_| "encryption failed".to_string())?;
        let mut out = nonce.to_vec();
        out.extend_from_slice(&buffer);
        Ok(URL_SAFE_NO_PAD.encode(out))
    }

    /// Decrypts a value made by [`Sealer::seal`] with the same `context`. Fails on any change to the
    /// value, the context, or the key.
    pub fn open(&self, sealed: &str, context: &str) -> Result<String, String> {
        let bytes = URL_SAFE_NO_PAD
            .decode(sealed)
            .map_err(|_| "sealed value is not base64".to_string())?;
        if bytes.len() < NONCE_LEN + AES_256_GCM.tag_len() {
            return Err("sealed value is too short".into());
        }
        let (nonce, rest) = bytes.split_at(NONCE_LEN);
        let mut nonce_bytes = [0u8; NONCE_LEN];
        nonce_bytes.copy_from_slice(nonce);
        let mut buffer = rest.to_vec();
        let plaintext = self
            .key
            .open_in_place(
                Nonce::assume_unique_for_key(nonce_bytes),
                Aad::from(context.as_bytes()),
                &mut buffer,
            )
            .map_err(|_| "sealed value did not open".to_string())?;
        String::from_utf8(plaintext.to_vec()).map_err(|_| "sealed value is not text".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=";

    fn sealer() -> Sealer {
        Sealer::from_base64(KEY).unwrap()
    }

    #[test]
    fn round_trips_with_the_same_context() {
        let s = sealer();
        let sealed = s.seal("refresh-token-value", "row1:refresh").unwrap();
        assert!(!sealed.contains("refresh-token-value"));
        assert_eq!(
            s.open(&sealed, "row1:refresh").unwrap(),
            "refresh-token-value"
        );
    }

    #[test]
    fn each_seal_uses_a_fresh_nonce() {
        let s = sealer();
        assert_ne!(s.seal("same", "c").unwrap(), s.seal("same", "c").unwrap());
    }

    #[test]
    fn a_value_moved_to_another_row_does_not_open() {
        let s = sealer();
        let sealed = s.seal("token", "row1:refresh").unwrap();
        assert!(s.open(&sealed, "row2:refresh").is_err());
        assert!(s.open(&sealed, "row1:access").is_err());
    }

    #[test]
    fn tampering_is_detected() {
        let s = sealer();
        let sealed = s.seal("token", "c").unwrap();
        let mut bytes = URL_SAFE_NO_PAD.decode(&sealed).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        let tampered = URL_SAFE_NO_PAD.encode(bytes);
        assert!(s.open(&tampered, "c").is_err());
    }

    #[test]
    fn another_key_cannot_open_it() {
        let other = Sealer::from_base64("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=").unwrap();
        let sealed = sealer().seal("token", "c").unwrap();
        assert!(other.open(&sealed, "c").is_err());
    }

    #[test]
    fn key_must_be_32_bytes_of_base64() {
        assert!(Sealer::from_base64("not base64!!").is_err());
        assert!(Sealer::from_base64("c2hvcnQ=").is_err());
    }

    #[test]
    fn short_or_garbage_input_is_refused() {
        let s = sealer();
        assert!(s.open("abc", "c").is_err());
        assert!(s.open("!!!", "c").is_err());
    }
}
