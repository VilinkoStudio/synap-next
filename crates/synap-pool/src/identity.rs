use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Write};
use std::net::SocketAddr;
use std::num::NonZeroU64;
use std::path::Path;

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use ed25519_dalek::{SigningKey, VerifyingKey};
use iroh::{EndpointId, SecretKey};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use super::{Device, Membership, Pool, Role};

const IDENTITY_FILE: &str = "identity.bin";
const ENVELOPE_VERSION: u8 = 1;
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
const HEADER_LEN: usize = 1 + NONCE_LEN;
const MIN_ENVELOPE_LEN: usize = HEADER_LEN + TAG_LEN;
const MAX_IDENTITY_BYTES: u64 = 4 * 1024 * 1024;
const IDENTITY_PURPOSE: &[u8] = b"synap.pool.identity.v1";
const AAD_LEN: usize = IDENTITY_PURPOSE.len() + 32;

/// One local device's membership in a trust pool, plus its known peers.
#[derive(Clone)]
pub(crate) struct Identity {
    pub name: String,
    pub paused: bool,
    pub membership: Membership,
    pub signer: SigningKey,
    pub endpoint: SecretKey,
    pub peers: BTreeMap<EndpointId, Peer>,
    pub owner: Option<SigningKey>,
}

/// A known peer, as learned from membership exchange.
#[derive(Clone)]
pub(crate) struct Peer {
    pub name: String,
    pub membership: Membership,
    pub addresses: Vec<SocketAddr>,
}

#[derive(Serialize, Deserialize, Zeroize)]
struct StoredIdentity {
    #[zeroize(skip)]
    name: String,
    #[zeroize(skip)]
    paused: bool,
    #[zeroize(skip)]
    root: [u8; 32],
    #[zeroize(skip)]
    epoch: u64,
    #[zeroize(skip)]
    membership: Vec<u8>,
    signer: [u8; 32],
    endpoint: [u8; 32],
    #[zeroize(skip)]
    peers: Vec<StoredPeer>,
    owner: Option<[u8; 32]>,
}

#[derive(Serialize, Deserialize)]
struct StoredPeer {
    name: String,
    membership: Vec<u8>,
    addresses: Vec<SocketAddr>,
}

pub(crate) fn signing_key() -> SigningKey {
    let mut seed = Zeroizing::new([0u8; 32]);
    rand::rngs::OsRng.fill_bytes(seed.as_mut());
    SigningKey::from_bytes(&*seed)
}

pub(crate) fn name(input: &str) -> Result<String, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("设备名称不能为空".to_owned());
    }
    if trimmed.chars().count() > 48 {
        return Err("设备名称不能超过 48 个字符".to_owned());
    }
    if trimmed.chars().any(char::is_control) {
        return Err("设备名称不能包含控制字符".to_owned());
    }
    Ok(trimmed.to_owned())
}

impl Identity {
    pub(crate) fn new(name: String, delivery: [u8; 32]) -> Result<Self, String> {
        let name = self::name(&name)?;
        let owner = signing_key();
        let signer = signing_key();
        let endpoint = SecretKey::generate();
        let epoch = NonZeroU64::new(1).expect("one is nonzero");
        let pool =
            Pool::new(owner.verifying_key(), epoch).map_err(|_| "无法创建信任池".to_owned())?;
        let device = Device {
            signing: signer.verifying_key(),
            endpoint: endpoint.public(),
            delivery,
        };
        let membership = pool
            .issue(&owner, device, Role::Introducer)
            .map_err(|_| "无法创建本机成员凭据".to_owned())?;
        Ok(Self {
            name,
            paused: false,
            membership,
            signer,
            endpoint,
            peers: BTreeMap::new(),
            owner: Some(owner),
        })
    }

    pub(crate) fn load(
        dir: &Path,
        key: &[u8; 32],
        delivery: [u8; 32],
    ) -> Result<Option<Self>, String> {
        let path = dir.join(IDENTITY_FILE);
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("无法读取设备身份".to_owned()),
        };
        let mut bytes = Vec::new();
        file.take(MAX_IDENTITY_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "无法读取设备身份".to_owned())?;
        if bytes.len() as u64 > MAX_IDENTITY_BYTES {
            return Err("设备身份文件过大".to_owned());
        }
        if bytes.len() < MIN_ENVELOPE_LEN || bytes[0] != ENVELOPE_VERSION {
            return Err("设备身份文件格式无效".to_owned());
        }

        let cipher = XChaCha20Poly1305::new(Key::from_slice(key));
        let aad = identity_aad(&delivery);
        let plaintext = Zeroizing::new(
            cipher
                .decrypt(
                    XNonce::from_slice(&bytes[1..HEADER_LEN]),
                    Payload {
                        msg: &bytes[HEADER_LEN..],
                        aad: &aad,
                    },
                )
                .map_err(|_| "无法解密设备身份".to_owned())?,
        );
        let (stored, remainder) = postcard::take_from_bytes::<StoredIdentity>(plaintext.as_slice())
            .map_err(|_| "设备身份内容损坏".to_owned())?;
        if !remainder.is_empty() {
            return Err("设备身份内容损坏".to_owned());
        }
        let stored = Zeroizing::new(stored);

        let root = VerifyingKey::from_bytes(&stored.root)
            .map_err(|_| "设备身份中的根公钥无效".to_owned())?;
        let epoch =
            NonZeroU64::new(stored.epoch).ok_or_else(|| "设备身份中的池代际无效".to_owned())?;
        let pool = Pool::new(root, epoch).map_err(|_| "设备身份中的池无效".to_owned())?;
        let membership = pool
            .verify(&stored.membership)
            .map_err(|_| "设备身份中的成员凭据无效".to_owned())?;
        if membership.pool() != pool {
            return Err("设备身份中的成员凭据不属于当前池".to_owned());
        }

        let signer = SigningKey::from_bytes(&stored.signer);
        let endpoint = SecretKey::from_bytes(&stored.endpoint);
        let local = membership.device();
        if local.signing != signer.verifying_key()
            || local.endpoint != endpoint.public()
            || local.delivery != delivery
        {
            return Err("设备身份中的本机密钥不匹配".to_owned());
        }

        let owner = match stored.owner {
            Some(bytes) => {
                let owner = SigningKey::from_bytes(&bytes);
                if owner.verifying_key() != pool.root() {
                    return Err("设备身份中的主人密钥不匹配".to_owned());
                }
                Some(owner)
            }
            None => None,
        };

        let local_name = name(&stored.name)?;
        if local_name != stored.name {
            return Err("设备身份中的设备名称无效".to_owned());
        }

        let mut peers = BTreeMap::new();
        for peer in &stored.peers {
            let peer_membership = pool
                .verify(&peer.membership)
                .map_err(|_| "设备身份中的对端凭据无效".to_owned())?;
            if peer_membership.pool() != pool {
                return Err("设备身份中的对端凭据不属于当前池".to_owned());
            }
            let peer_id = peer_membership.device().endpoint;
            let entry = Peer {
                name: peer.name.clone(),
                membership: peer_membership,
                addresses: peer.addresses.clone(),
            };
            if peers.insert(peer_id, entry).is_some() {
                return Err("设备身份中的对端凭据重复".to_owned());
            }
        }

        Ok(Some(Self {
            name: local_name,
            paused: stored.paused,
            membership,
            signer,
            endpoint,
            peers,
            owner,
        }))
    }

    pub(crate) fn save(&self, dir: &Path, key: &[u8; 32]) -> Result<(), String> {
        let pool = self.membership.pool();
        let delivery = self.membership.device().delivery;
        let signer = Zeroizing::new(self.signer.to_bytes());
        let endpoint = Zeroizing::new(self.endpoint.to_bytes());
        let owner = self
            .owner
            .as_ref()
            .map(|key| Zeroizing::new(key.to_bytes()));
        let peers = self
            .peers
            .values()
            .map(|peer| StoredPeer {
                name: peer.name.clone(),
                membership: peer.membership.to_bytes(),
                addresses: peer.addresses.clone(),
            })
            .collect();
        let stored = Zeroizing::new(StoredIdentity {
            name: self.name.clone(),
            paused: self.paused,
            root: pool.root().to_bytes(),
            epoch: pool.epoch().get(),
            membership: self.membership.to_bytes(),
            signer: *signer,
            endpoint: *endpoint,
            peers,
            owner: owner.as_ref().map(|bytes| **bytes),
        });
        let plaintext = Zeroizing::new(
            postcard::to_allocvec(&*stored).map_err(|_| "无法编码设备身份".to_owned())?,
        );

        let cipher = XChaCha20Poly1305::new(Key::from_slice(key));
        let mut nonce = [0u8; NONCE_LEN];
        rand::rngs::OsRng.fill_bytes(&mut nonce);
        let aad = identity_aad(&delivery);
        let ciphertext = cipher
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: plaintext.as_slice(),
                    aad: &aad,
                },
            )
            .map_err(|_| "无法加密设备身份".to_owned())?;
        let mut envelope = Vec::with_capacity(HEADER_LEN + ciphertext.len());
        envelope.push(ENVELOPE_VERSION);
        envelope.extend_from_slice(&nonce);
        envelope.extend_from_slice(&ciphertext);
        if envelope.len() as u64 > MAX_IDENTITY_BYTES {
            return Err("设备身份过大".to_owned());
        }

        let mut file = tempfile::NamedTempFile::new_in(dir)
            .map_err(|_| "无法创建设备身份临时文件".to_owned())?;
        file.write_all(&envelope)
            .map_err(|_| "无法写入设备身份".to_owned())?;
        file.flush().map_err(|_| "无法写入设备身份".to_owned())?;
        file.as_file()
            .sync_all()
            .map_err(|_| "无法写入设备身份".to_owned())?;
        file.persist(dir.join(IDENTITY_FILE))
            .map_err(|_| "无法持久化设备身份".to_owned())?;
        #[cfg(unix)]
        if let Ok(parent) = std::fs::File::open(dir) {
            let _ = parent.sync_all();
        }
        Ok(())
    }
}

fn identity_aad(delivery: &[u8; 32]) -> [u8; AAD_LEN] {
    let mut aad = [0u8; AAD_LEN];
    aad[..IDENTITY_PURPOSE.len()].copy_from_slice(IDENTITY_PURPOSE);
    aad[IDENTITY_PURPOSE.len()..].copy_from_slice(delivery);
    aad
}
