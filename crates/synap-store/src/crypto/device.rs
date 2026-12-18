use std::fmt;

use hkdf::Hkdf;
use hpke::{
    aead::ChaCha20Poly1305, kdf::HkdfSha256, kem::X25519HkdfSha256, Deserializable, HpkeError,
    Kem as KemTrait, OpModeR, OpModeS, Serializable,
};
use sha2::Sha256;
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use super::keys::{ContentKey, WrapKey, AAD_CONTENT_PEER};
use super::CryptoError;

type PoolKem = X25519HkdfSha256;
type PoolAead = ChaCha20Poly1305;
type PoolKdf = HkdfSha256;

const POOL_KEY_INFO: &[u8] = b"synap.pool-key.v1";
const POOL_STORAGE_KEY_INFO: &[u8] = b"synap.pool-storage-key.v1";
const POOL_KEY_FORMAT_VERSION: u8 = 1;
const X25519_KEY_LEN: usize = 32;
const POOL_KEY_PLAINTEXT_LEN: usize = 32;
const POOL_AEAD_TAG_LEN: usize = 16;
const POOL_KEY_SEALED_LEN: usize = 1 + X25519_KEY_LEN + POOL_KEY_PLAINTEXT_LEN + POOL_AEAD_TAG_LEN;

/// 设备身份。就是本机 X25519 公钥，交换时直接把它交给对端。
#[derive(Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct DeviceId([u8; 32]);

impl DeviceId {
    /// 公钥字节。
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// 从对端发来的 32 字节公钥构造。是否是低阶点，要等 `agree` 的结果来拒绝。
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
}

impl fmt::Debug for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DeviceId(")?;
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        write!(f, ")")
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

/// 本机 X25519 私钥。种子是已经钳位过的 32 字节。
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub(in crate::crypto) struct DeviceSecret {
    seed: [u8; 32],
}

impl DeviceSecret {
    pub(in crate::crypto) fn generate() -> Self {
        let secret = StaticSecret::random_from_rng(rand::rngs::OsRng);
        Self {
            seed: secret.to_bytes(),
        }
    }

    pub(in crate::crypto) fn from_seed(seed: [u8; 32]) -> Self {
        Self { seed }
    }

    pub(in crate::crypto) fn seed_bytes(&self) -> &[u8; 32] {
        &self.seed
    }

    pub(in crate::crypto) fn public_id(&self) -> DeviceId {
        let secret = StaticSecret::from(self.seed);
        DeviceId(*PublicKey::from(&secret).as_bytes())
    }

    pub(in crate::crypto) fn agree(&self, peer: &DeviceId) -> Result<SharedSecret, CryptoError> {
        let secret = StaticSecret::from(self.seed);
        let shared = secret.diffie_hellman(&PublicKey::from(peer.0));
        if !shared.was_contributory() {
            return Err(CryptoError::WeakSharedSecret);
        }
        Ok(SharedSecret(*shared.as_bytes()))
    }

    pub(in crate::crypto) fn pool_storage_key(&self) -> Zeroizing<[u8; 32]> {
        let hk = Hkdf::<Sha256>::new(None, self.seed_bytes());
        let mut key = Zeroizing::new([0u8; 32]);
        hk.expand(POOL_STORAGE_KEY_INFO, key.as_mut())
            .expect("32-byte HKDF output is within the limit");
        key
    }

    pub(in crate::crypto) fn seal_pool_key(
        &self,
        peer: &DeviceId,
        context: &[u8],
        content: &ContentKey,
    ) -> Result<Vec<u8>, CryptoError> {
        let sk = pool_private_key(&self.seed)?;
        let pk = <PoolKem as KemTrait>::sk_to_pk(&sk);
        let peer_pk = pool_public_key(peer)?;
        let mode = OpModeS::<PoolKem>::Auth((sk, pk));
        let mut rng = rand09::rng();
        let (encapped, ciphertext) = hpke::single_shot_seal::<PoolAead, PoolKdf, PoolKem, _>(
            &mode,
            &peer_pk,
            POOL_KEY_INFO,
            content.as_bytes(),
            context,
            &mut rng,
        )
        .map_err(pool_seal_error)?;
        let mut sealed = Vec::with_capacity(POOL_KEY_SEALED_LEN);
        sealed.push(POOL_KEY_FORMAT_VERSION);
        sealed.extend_from_slice(&encapped.to_bytes());
        sealed.extend_from_slice(&ciphertext);
        Ok(sealed)
    }

    pub(in crate::crypto) fn open_pool_key(
        &self,
        peer: &DeviceId,
        context: &[u8],
        sealed: &[u8],
    ) -> Result<Zeroizing<[u8; 32]>, CryptoError> {
        if sealed.len() < POOL_KEY_SEALED_LEN {
            return Err(CryptoError::Truncated);
        }
        if sealed.len() != POOL_KEY_SEALED_LEN || sealed[0] != POOL_KEY_FORMAT_VERSION {
            return Err(CryptoError::Corrupt);
        }
        let encapped =
            <PoolKem as KemTrait>::EncappedKey::from_bytes(&sealed[1..1 + X25519_KEY_LEN])
                .map_err(|_| CryptoError::Corrupt)?;
        let ciphertext = &sealed[1 + X25519_KEY_LEN..];
        let sk = pool_private_key(&self.seed)?;
        let peer_pk = pool_public_key(peer)?;
        let mode = OpModeR::<PoolKem>::Auth(peer_pk);
        let plaintext = Zeroizing::new(
            hpke::single_shot_open::<PoolAead, PoolKdf, PoolKem>(
                &mode,
                &sk,
                &encapped,
                POOL_KEY_INFO,
                ciphertext,
                context,
            )
            .map_err(pool_open_error)?,
        );
        if plaintext.len() != POOL_KEY_PLAINTEXT_LEN {
            return Err(CryptoError::Unwrap);
        }
        let mut content = Zeroizing::new([0u8; 32]);
        (&mut *content).copy_from_slice(plaintext.as_slice());
        Ok(content)
    }
}

fn pool_private_key(seed: &[u8; 32]) -> Result<<PoolKem as KemTrait>::PrivateKey, CryptoError> {
    <PoolKem as KemTrait>::PrivateKey::from_bytes(seed).map_err(|_| CryptoError::Corrupt)
}

fn pool_public_key(peer: &DeviceId) -> Result<<PoolKem as KemTrait>::PublicKey, CryptoError> {
    <PoolKem as KemTrait>::PublicKey::from_bytes(peer.as_bytes()).map_err(|_| CryptoError::Corrupt)
}

fn pool_seal_error(err: HpkeError) -> CryptoError {
    match err {
        HpkeError::EncapError => CryptoError::WeakSharedSecret,
        _ => CryptoError::Encrypt,
    }
}

fn pool_open_error(err: HpkeError) -> CryptoError {
    match err {
        HpkeError::DecapError => CryptoError::WeakSharedSecret,
        _ => CryptoError::Unwrap,
    }
}

impl fmt::Debug for DeviceSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DeviceSecret([redacted])")
    }
}

/// 两台设备算出的共享秘密。只用来派生包裹内容密钥的 [`WrapKey`]。
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct SharedSecret([u8; 32]);

impl SharedSecret {
    pub(in crate::crypto) fn wrap_key(&self) -> WrapKey {
        let hk = Hkdf::<Sha256>::new(None, &self.0);
        let mut okm = [0u8; 32];
        // 32 字节远小于 HKDF 的上限，展开失败就是实现错误。
        hk.expand(AAD_CONTENT_PEER, &mut okm)
            .expect("32-byte HKDF output is within the limit");
        WrapKey::from_bytes(okm)
    }
}

impl fmt::Debug for SharedSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SharedSecret([redacted])")
    }
}
