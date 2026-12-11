//! Versioned offline recovery envelopes. The code never belongs in the envelope.
use chacha20poly1305::{
    aead::{Aead, KeyInit, Payload},
    XChaCha20Poly1305, XNonce,
};
use hkdf::Hkdf;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use super::{CryptoError, DeviceId, MasterKey};

/// Random recovery secret, formatted with a version and transcription checksum.
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct RecoveryCode([u8; 32]);

impl std::fmt::Debug for RecoveryCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RecoveryCode([redacted])")
    }
}

impl RecoveryCode {
    /// Generate an independent 256-bit secret from the OS random source.
    pub fn generate() -> Self {
        let mut bytes = [0; 32];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        Self(bytes)
    }

    /// Decode the printable representation and check transcription errors.
    pub fn parse(text: &str) -> Result<Self, CryptoError> {
        let compact = Zeroizing::new(
            text.chars()
                .filter(|c| !c.is_whitespace() && *c != '-')
                .flat_map(char::to_uppercase)
                .collect::<String>(),
        );
        let raw = compact.strip_prefix("SR1").ok_or(CryptoError::Corrupt)?;
        if raw.len() != 72 || !raw.is_ascii() {
            return Err(CryptoError::Corrupt);
        }
        let key = decode_key(&raw[..64])?;
        let expected = blake3::hash(&key);
        if !raw[64..].eq_ignore_ascii_case(&encode_hex(&expected.as_bytes()[..4])) {
            return Err(CryptoError::Corrupt);
        }
        Ok(Self(key))
    }

    /// Printable code. Callers must keep it out of logs and preferences.
    pub fn expose(&self) -> Zeroizing<String> {
        let checksum = blake3::hash(&self.0);
        let hex = Zeroizing::new(encode_hex(&self.0));
        let groups: Vec<&str> = hex
            .as_bytes()
            .chunks(8)
            .map(|c| std::str::from_utf8(c).expect("hex is ASCII"))
            .collect();
        Zeroizing::new(format!(
            "SR1-{}-{}",
            groups.join("-"),
            encode_hex(&checksum.as_bytes()[..4])
        ))
    }

    fn wrapping_key(&self, device: &DeviceId) -> Zeroizing<[u8; 32]> {
        let mut key = Zeroizing::new([0; 32]);
        Hkdf::<Sha256>::new(Some(device.as_bytes()), &self.0)
            .expand(b"synap.recovery.master.v1", key.as_mut())
            .expect("32-byte HKDF output is within the limit");
        key
    }
}

/// Public metadata and authenticated ciphertext, safe to store with a volume.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoveryEnvelope {
    version: u32,
    device: DeviceId,
    nonce: [u8; 24],
    ciphertext: Vec<u8>,
}

impl RecoveryEnvelope {
    /// Wrap a local master key, binding the envelope to this volume's identity.
    pub fn seal(
        code: &RecoveryCode,
        master: &MasterKey,
        device: DeviceId,
    ) -> Result<Self, CryptoError> {
        let mut envelope = Self {
            version: 1,
            device,
            nonce: [0; 24],
            ciphertext: Vec::new(),
        };
        rand::rngs::OsRng.fill_bytes(&mut envelope.nonce);
        let key = code.wrapping_key(&device);
        let cipher =
            XChaCha20Poly1305::new_from_slice(key.as_ref()).map_err(|_| CryptoError::Encrypt)?;
        envelope.ciphertext = cipher
            .encrypt(
                XNonce::from_slice(&envelope.nonce),
                Payload {
                    msg: master.as_bytes(),
                    aad: &envelope.aad(),
                },
            )
            .map_err(|_| CryptoError::Encrypt)?;
        Ok(envelope)
    }

    /// Recover only for the expected volume identity, verifying the AEAD tag.
    pub fn open(&self, code: &RecoveryCode, device: DeviceId) -> Result<MasterKey, CryptoError> {
        if self.version != 1 || self.device != device || self.ciphertext.len() != 48 {
            return Err(CryptoError::Corrupt);
        }
        let key = code.wrapping_key(&device);
        let cipher =
            XChaCha20Poly1305::new_from_slice(key.as_ref()).map_err(|_| CryptoError::Decrypt)?;
        let plain = Zeroizing::new(
            cipher
                .decrypt(
                    XNonce::from_slice(&self.nonce),
                    Payload {
                        msg: &self.ciphertext,
                        aad: &self.aad(),
                    },
                )
                .map_err(|_| CryptoError::Unwrap)?,
        );
        MasterKey::try_from_bytes(
            plain
                .as_slice()
                .try_into()
                .map_err(|_| CryptoError::Corrupt)?,
        )
    }

    fn aad(&self) -> Vec<u8> {
        let mut aad = b"synap.recovery.master".to_vec();
        aad.extend_from_slice(&self.version.to_le_bytes());
        aad.extend_from_slice(self.device.as_bytes());
        aad
    }
}

/// Encode a key for a local platform key store.
pub fn encode_hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(&mut out, "{byte:02x}").expect("writing to String");
    }
    out
}

/// Decode a platform key store value. No value is included in errors.
pub fn decode_key(text: &str) -> Result<[u8; 32], CryptoError> {
    if text.len() != 64 || !text.is_ascii() {
        return Err(CryptoError::Corrupt);
    }
    let mut bytes = [0; 32];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16)
            .map_err(|_| CryptoError::Corrupt)?;
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recovery_rejects_wrong_code_identity_and_tampering() {
        let code = RecoveryCode::generate();
        let parsed = RecoveryCode::parse(&code.expose()).unwrap();
        let master = MasterKey::generate();
        let device = DeviceId::from_bytes([7; 32]);
        let envelope = RecoveryEnvelope::seal(&code, &master, device).unwrap();
        assert_eq!(
            envelope.open(&parsed, device).unwrap().as_bytes(),
            master.as_bytes()
        );
        assert!(envelope.open(&RecoveryCode::generate(), device).is_err());
        assert!(envelope.open(&code, DeviceId::from_bytes([8; 32])).is_err());
        let mut bad = envelope.clone();
        bad.ciphertext[0] ^= 1;
        assert!(bad.open(&code, device).is_err());
        let mut text = code.expose();
        text.push('0');
        assert!(RecoveryCode::parse(&text).is_err());
    }
}
