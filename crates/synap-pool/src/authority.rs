//! Pool membership credentials and direct peer admission.
//!
//! A membership is a chain of COSE_Sign1 credentials rooted in the pool's
//! pinned root key and epoch. Each credential binds the issuer's parent digest,
//! the pool root and epoch, a device's signing key, iroh endpoint identity and
//! delivery key, and the granted role.

use std::{num::NonZeroU64, time::Duration};

use coset::{iana, Header, HeaderBuilder, TaggedCborSerializable};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use iroh::{
    endpoint::{Connection, ReadToEndError, Side},
    EndpointId,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Admission and the replication that follows it. A peer that offers another
/// version is turned away during the TLS handshake and reported as such.
pub const ALPN: &[u8] = b"synap/pool/2";

const CERT_VERSION: u8 = 1;
const CHAIN_VERSION: u8 = 1;
const AUTH_VERSION: u8 = 1;

const MAX_DEPTH: usize = 16;
const MAX_CERT_BYTES: usize = 1024;
const MAX_CHAIN_BYTES: usize = 2 + MAX_DEPTH * (2 + MAX_CERT_BYTES);
const AUTH_HEADER_BYTES: usize = 1 + 1 + 2;
const SIGNATURE_BYTES: usize = 64;
const MAX_AUTH_BYTES: usize = AUTH_HEADER_BYTES + MAX_CHAIN_BYTES + SIGNATURE_BYTES;
const AUTH_TIMEOUT: Duration = Duration::from_secs(5);

const CERT_AAD: &[u8] = b"synap/pool/1/member";
const CERT_GENESIS_DOMAIN: &[u8] = b"synap/pool/1/genesis";
const CERT_PARENT_DOMAIN: &[u8] = b"synap/pool/1/parent";
const AUTH_PROOF_DOMAIN: &[u8] = b"synap/pool/1/authenticate";
const EXPORTER_LABEL: &[u8] = b"synap/pool/1/connection";
const EXPORTER_CLIENT_TO_SERVER: &[u8] = b"client-to-server";
const EXPORTER_SERVER_TO_CLIENT: &[u8] = b"server-to-client";

/// Admission and credential errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum AdmissionError {
    #[error("signer is not authorized by this pool or credential")]
    UnauthorizedSigner,
    #[error("credential role cannot delegate membership")]
    NotIntroducer,
    #[error("signing key is weak")]
    WeakKey,
    #[error("malformed credential")]
    MalformedCredential,
    #[error("invalid credential signature")]
    InvalidSignature,
    #[error("credential belongs to another pool")]
    PoolMismatch,
    #[error("credential belongs to another pool epoch")]
    EpochMismatch,
    #[error("credential parent digest mismatch")]
    InvalidParent,
    #[error("credential chain exceeds maximum depth")]
    ChainTooDeep,
    #[error("credential exceeds maximum size")]
    CredentialTooLarge,
    #[error("unsupported credential encoding")]
    UnsupportedFormat,
    #[error("credential encoding failed")]
    EncodingFailed,
    #[error("connection ALPN does not match the pool protocol")]
    AlpnMismatch,
    #[error("remote endpoint does not match credential")]
    EndpointMismatch,
    #[error("handshake proof is invalid")]
    InvalidProof,
    #[error("malformed handshake message")]
    MalformedHandshake,
    #[error("handshake message exceeds maximum size")]
    HandshakeTooLarge,
    #[error("TLS exporter unavailable")]
    ExporterFailed,
    #[error("connection transport failure")]
    Transport,
    #[error("admission handshake timed out")]
    Timeout,
}

/// A pinned pool identity and security epoch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Pool {
    root: VerifyingKey,
    epoch: NonZeroU64,
}

impl Pool {
    /// Create a pool pinned to `root` at `epoch`.
    pub fn new(root: VerifyingKey, epoch: NonZeroU64) -> Result<Self, AdmissionError> {
        if root.is_weak() {
            return Err(AdmissionError::WeakKey);
        }
        Ok(Self { root, epoch })
    }

    /// The pool root verifying key.
    pub fn root(&self) -> VerifyingKey {
        self.root
    }

    /// The pool security epoch.
    pub fn epoch(&self) -> NonZeroU64 {
        self.epoch
    }

    /// Verify an encoded membership chain against this pinned pool.
    pub fn verify(&self, bytes: &[u8]) -> Result<Membership, AdmissionError> {
        if bytes.is_empty() {
            return Err(AdmissionError::MalformedCredential);
        }
        if bytes.len() > MAX_CHAIN_BYTES {
            return Err(AdmissionError::CredentialTooLarge);
        }

        let mut rest = bytes;
        let version = take_u8(&mut rest)?;
        if version != CHAIN_VERSION {
            return Err(AdmissionError::UnsupportedFormat);
        }
        let count = take_u8(&mut rest)? as usize;
        if count == 0 {
            return Err(AdmissionError::MalformedCredential);
        }
        if count > MAX_DEPTH {
            return Err(AdmissionError::ChainTooDeep);
        }

        let mut certs = Vec::with_capacity(count);
        let mut parent = genesis_parent(&self.root, self.epoch);
        let mut issuer = self.root;
        let mut previous_role = None;
        let mut leaf = None;

        for _ in 0..count {
            if let Some(role) = previous_role {
                if role != Role::Introducer {
                    return Err(AdmissionError::NotIntroducer);
                }
            }

            let len_bytes = take_array::<2>(&mut rest)?;
            let cert_len = u16::from_be_bytes(len_bytes) as usize;
            if cert_len == 0 || cert_len > MAX_CERT_BYTES {
                return Err(AdmissionError::MalformedCredential);
            }
            if rest.len() < cert_len {
                return Err(AdmissionError::MalformedCredential);
            }
            let (cert, tail) = rest.split_at(cert_len);
            rest = tail;

            let verified = verify_cert(self, &issuer, parent, cert)?;
            parent = chain_parent(cert);
            issuer = verified.device.signing;
            previous_role = Some(verified.role);
            leaf = Some((verified.device, verified.role));
            certs.push(cert.to_vec());
        }

        if !rest.is_empty() {
            return Err(AdmissionError::MalformedCredential);
        }
        let (device, role) = leaf.ok_or(AdmissionError::MalformedCredential)?;
        Ok(Membership {
            pool: *self,
            certs,
            device,
            role,
        })
    }

    /// Issue the root credential for a device.
    pub fn issue(
        &self,
        signer: &SigningKey,
        device: Device,
        role: Role,
    ) -> Result<Membership, AdmissionError> {
        if signer.verifying_key() != self.root {
            return Err(AdmissionError::UnauthorizedSigner);
        }
        if device.signing.is_weak() {
            return Err(AdmissionError::WeakKey);
        }
        let parent = genesis_parent(&self.root, self.epoch);
        let cert = create_cert(*self, parent, device, role, signer)?;
        Ok(Membership {
            pool: *self,
            certs: vec![cert],
            device,
            role,
        })
    }
}

/// A device identity bound to a membership credential.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Device {
    /// Long-term Ed25519 signing key.
    pub signing: VerifyingKey,
    /// iroh TLS endpoint identity.
    pub endpoint: EndpointId,
    /// Volume delivery public key bytes.
    pub delivery: [u8; 32],
}

/// Role granted by a membership credential.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Role {
    /// May issue credentials for new members.
    Introducer,
    /// May not issue credentials.
    Replica,
}

/// A verified chain of membership credentials.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Membership {
    pool: Pool,
    certs: Vec<Vec<u8>>,
    device: Device,
    role: Role,
}

impl Membership {
    /// The leaf device identity.
    pub fn device(&self) -> Device {
        self.device
    }

    /// The leaf device role.
    pub fn role(&self) -> Role {
        self.role
    }

    /// The pool this membership is anchored to.
    pub(crate) fn pool(&self) -> Pool {
        self.pool
    }

    /// Encode only the verified credential chain.
    pub(crate) fn to_bytes(&self) -> Vec<u8> {
        encode_chain(&self.certs)
    }

    /// Extend this membership with a credential issued by its introducer.
    pub fn delegate(
        &self,
        signer: &SigningKey,
        device: Device,
        role: Role,
    ) -> Result<Membership, AdmissionError> {
        if signer.verifying_key() != self.device.signing {
            return Err(AdmissionError::UnauthorizedSigner);
        }
        if self.role != Role::Introducer {
            return Err(AdmissionError::NotIntroducer);
        }
        if device.signing.is_weak() {
            return Err(AdmissionError::WeakKey);
        }
        if self.certs.len() >= MAX_DEPTH {
            return Err(AdmissionError::ChainTooDeep);
        }
        let previous = self
            .certs
            .last()
            .ok_or(AdmissionError::MalformedCredential)?;
        let parent = chain_parent(previous);
        let cert = create_cert(self.pool, parent, device, role, signer)?;
        let mut certs = self.certs.clone();
        certs.push(cert);
        Ok(Membership {
            pool: self.pool,
            certs,
            device,
            role,
        })
    }
}

/// Authenticate both ends of an iroh connection symmetrically.
pub async fn authenticate(
    conn: &Connection,
    local: &Membership,
    signer: &SigningKey,
) -> Result<Membership, AdmissionError> {
    tokio::time::timeout(AUTH_TIMEOUT, authenticate_inner(conn, local, signer))
        .await
        .map_err(|_| AdmissionError::Timeout)?
}

async fn authenticate_inner(
    conn: &Connection,
    local: &Membership,
    signer: &SigningKey,
) -> Result<Membership, AdmissionError> {
    if conn.alpn() != ALPN {
        return Err(AdmissionError::AlpnMismatch);
    }
    if signer.verifying_key() != local.device.signing {
        return Err(AdmissionError::UnauthorizedSigner);
    }

    let side = conn.side();
    let remote_id = conn.remote_id();
    let local_exporter = match side {
        Side::Client => export_keying_material(conn, EXPORTER_CLIENT_TO_SERVER)?,
        Side::Server => export_keying_material(conn, EXPORTER_SERVER_TO_CLIENT)?,
    };
    let peer_exporter = match side {
        Side::Client => export_keying_material(conn, EXPORTER_SERVER_TO_CLIENT)?,
        Side::Server => export_keying_material(conn, EXPORTER_CLIENT_TO_SERVER)?,
    };

    let outgoing = build_auth_message(local, signer, side, remote_id, &local_exporter)?;
    let incoming = exchange_first_uni(conn, &outgoing).await?;
    verify_auth_message(local, side, remote_id, &peer_exporter, &incoming)
}

async fn exchange_first_uni(conn: &Connection, outgoing: &[u8]) -> Result<Vec<u8>, AdmissionError> {
    if outgoing.len() > MAX_AUTH_BYTES {
        return Err(AdmissionError::CredentialTooLarge);
    }

    let mut send = conn
        .open_uni()
        .await
        .map_err(|_| AdmissionError::Transport)?;
    send.write_all(outgoing)
        .await
        .map_err(|_| AdmissionError::Transport)?;
    send.finish().map_err(|_| AdmissionError::Transport)?;

    let mut recv = conn
        .accept_uni()
        .await
        .map_err(|_| AdmissionError::Transport)?;
    let incoming = recv.read_to_end(MAX_AUTH_BYTES).await.map_err(|err| {
        if matches!(err, ReadToEndError::TooLong) {
            AdmissionError::HandshakeTooLarge
        } else {
            AdmissionError::Transport
        }
    })?;
    drop(send);
    Ok(incoming)
}

fn export_keying_material(conn: &Connection, context: &[u8]) -> Result<[u8; 32], AdmissionError> {
    let mut out = [0u8; 32];
    conn.export_keying_material(&mut out, EXPORTER_LABEL, context)
        .map_err(|_| AdmissionError::ExporterFailed)?;
    Ok(out)
}

fn build_auth_message(
    local: &Membership,
    signer: &SigningKey,
    side: Side,
    remote_id: EndpointId,
    exporter: &[u8; 32],
) -> Result<Vec<u8>, AdmissionError> {
    if signer.verifying_key() != local.device.signing {
        return Err(AdmissionError::UnauthorizedSigner);
    }
    let chain = local.to_bytes();
    if chain.is_empty() || chain.len() > MAX_CHAIN_BYTES {
        return Err(AdmissionError::CredentialTooLarge);
    }
    let chain_len = u16::try_from(chain.len()).map_err(|_| AdmissionError::CredentialTooLarge)?;
    let chain_digest = digest(&chain);
    let proof = auth_proof(
        side,
        local.device.endpoint,
        remote_id,
        exporter,
        &chain_digest,
    );
    let signature = signer.sign(&proof).to_bytes();

    let total = AUTH_HEADER_BYTES + chain.len() + SIGNATURE_BYTES;
    if total > MAX_AUTH_BYTES {
        return Err(AdmissionError::CredentialTooLarge);
    }
    let mut message = Vec::with_capacity(total);
    message.push(AUTH_VERSION);
    message.push(side_byte(side));
    message.extend_from_slice(&chain_len.to_be_bytes());
    message.extend_from_slice(&chain);
    message.extend_from_slice(&signature);
    Ok(message)
}

fn verify_auth_message(
    local: &Membership,
    local_side: Side,
    remote_id: EndpointId,
    peer_exporter: &[u8; 32],
    message: &[u8],
) -> Result<Membership, AdmissionError> {
    if message.len() > MAX_AUTH_BYTES {
        return Err(AdmissionError::HandshakeTooLarge);
    }
    let mut rest = message;
    let version = take_u8(&mut rest).map_err(|_| AdmissionError::MalformedHandshake)?;
    if version != AUTH_VERSION {
        return Err(AdmissionError::UnsupportedFormat);
    }
    let side = take_u8(&mut rest).map_err(|_| AdmissionError::MalformedHandshake)?;
    let expected_side = match local_side {
        Side::Client => Side::Server,
        Side::Server => Side::Client,
    };
    if side != side_byte(expected_side) {
        return Err(AdmissionError::InvalidProof);
    }
    let chain_len_bytes =
        take_array::<2>(&mut rest).map_err(|_| AdmissionError::MalformedHandshake)?;
    let chain_len = u16::from_be_bytes(chain_len_bytes) as usize;
    if chain_len == 0 || chain_len > MAX_CHAIN_BYTES {
        return Err(AdmissionError::CredentialTooLarge);
    }
    if rest.len() != chain_len + SIGNATURE_BYTES {
        return Err(AdmissionError::MalformedHandshake);
    }
    let (chain, signature_slice) = rest.split_at(chain_len);
    let signature_bytes: [u8; SIGNATURE_BYTES] = signature_slice
        .try_into()
        .map_err(|_| AdmissionError::MalformedHandshake)?;

    let peer = local.pool.verify(chain)?;
    let peer_device = peer.device();
    if peer_device.endpoint != remote_id {
        return Err(AdmissionError::EndpointMismatch);
    }

    let chain_digest = digest(chain);
    let proof = auth_proof(
        expected_side,
        remote_id,
        local.device.endpoint,
        peer_exporter,
        &chain_digest,
    );
    let signature = Signature::from_bytes(&signature_bytes);
    peer_device
        .signing
        .verify_strict(&proof, &signature)
        .map_err(|_| AdmissionError::InvalidProof)?;
    Ok(peer)
}

fn auth_proof(
    side: Side,
    sender: EndpointId,
    receiver: EndpointId,
    exporter: &[u8; 32],
    chain_digest: &[u8; 32],
) -> Vec<u8> {
    let mut proof = Vec::with_capacity(AUTH_PROOF_DOMAIN.len() + 2 + 4 * 32);
    proof.extend_from_slice(AUTH_PROOF_DOMAIN);
    proof.push(AUTH_VERSION);
    proof.push(side_byte(side));
    proof.extend_from_slice(sender.as_bytes());
    proof.extend_from_slice(receiver.as_bytes());
    proof.extend_from_slice(exporter);
    proof.extend_from_slice(chain_digest);
    proof
}

fn side_byte(side: Side) -> u8 {
    match side {
        Side::Client => 0,
        Side::Server => 1,
    }
}

struct VerifiedCert {
    device: Device,
    role: Role,
}

fn verify_cert(
    pool: &Pool,
    issuer: &VerifyingKey,
    expected_parent: [u8; 32],
    bytes: &[u8],
) -> Result<VerifiedCert, AdmissionError> {
    if bytes.is_empty() || bytes.len() > MAX_CERT_BYTES {
        return Err(AdmissionError::MalformedCredential);
    }
    let cose = coset::CoseSign1::from_tagged_slice(bytes)
        .map_err(|_| AdmissionError::MalformedCredential)?;
    if cose.protected.header != cose_header() || !cose.unprotected.is_empty() {
        return Err(AdmissionError::MalformedCredential);
    }
    let payload = cose
        .payload
        .as_deref()
        .ok_or(AdmissionError::MalformedCredential)?;
    let signature_bytes: [u8; SIGNATURE_BYTES] = cose
        .signature
        .as_slice()
        .try_into()
        .map_err(|_| AdmissionError::MalformedCredential)?;

    let parsed = decode_cert_payload(payload)?;
    if parsed.root != *pool.root.as_bytes() {
        return Err(AdmissionError::PoolMismatch);
    }
    if parsed.epoch != pool.epoch.get() {
        return Err(AdmissionError::EpochMismatch);
    }
    if parsed.parent != expected_parent {
        return Err(AdmissionError::InvalidParent);
    }
    if parsed.device.signing.is_weak() {
        return Err(AdmissionError::WeakKey);
    }

    let signature = Signature::from_bytes(&signature_bytes);
    issuer
        .verify_strict(&cose.tbs_data(CERT_AAD), &signature)
        .map_err(|_| AdmissionError::InvalidSignature)?;

    Ok(VerifiedCert {
        device: parsed.device,
        role: parsed.role,
    })
}

struct CertPayload {
    root: [u8; 32],
    epoch: u64,
    parent: [u8; 32],
    device: Device,
    role: Role,
}

fn encode_cert_payload(pool: Pool, parent: [u8; 32], device: Device, role: Role) -> Vec<u8> {
    let mut payload = Vec::with_capacity(1 + 32 + 8 + 32 + 32 + 32 + 32 + 1);
    payload.push(CERT_VERSION);
    payload.extend_from_slice(pool.root.as_bytes());
    payload.extend_from_slice(&pool.epoch.get().to_be_bytes());
    payload.extend_from_slice(&parent);
    payload.extend_from_slice(device.signing.as_bytes());
    payload.extend_from_slice(device.endpoint.as_bytes());
    payload.extend_from_slice(&device.delivery);
    payload.push(role_byte(role));
    payload
}

fn decode_cert_payload(bytes: &[u8]) -> Result<CertPayload, AdmissionError> {
    let mut rest = bytes;
    let version = take_u8(&mut rest)?;
    if version != CERT_VERSION {
        return Err(AdmissionError::UnsupportedFormat);
    }
    let root = take_array::<32>(&mut rest)?;
    let epoch = u64::from_be_bytes(take_array::<8>(&mut rest)?);
    let parent = take_array::<32>(&mut rest)?;
    let signing = take_array::<32>(&mut rest)?;
    let endpoint = take_array::<32>(&mut rest)?;
    let delivery = take_array::<32>(&mut rest)?;
    let role = role_from_byte(take_u8(&mut rest)?)?;
    if !rest.is_empty() {
        return Err(AdmissionError::MalformedCredential);
    }

    let signing =
        VerifyingKey::from_bytes(&signing).map_err(|_| AdmissionError::MalformedCredential)?;
    if signing.is_weak() {
        return Err(AdmissionError::WeakKey);
    }
    let endpoint =
        EndpointId::from_bytes(&endpoint).map_err(|_| AdmissionError::MalformedCredential)?;
    Ok(CertPayload {
        root,
        epoch,
        parent,
        device: Device {
            signing,
            endpoint,
            delivery,
        },
        role,
    })
}

fn create_cert(
    pool: Pool,
    parent: [u8; 32],
    device: Device,
    role: Role,
    signer: &SigningKey,
) -> Result<Vec<u8>, AdmissionError> {
    if device.signing.is_weak() {
        return Err(AdmissionError::WeakKey);
    }
    let payload = encode_cert_payload(pool, parent, device, role);
    let signed = coset::CoseSign1Builder::new()
        .protected(cose_header())
        .payload(payload)
        .create_signature(CERT_AAD, |tbs| signer.sign(tbs).to_bytes().to_vec())
        .build();
    signed
        .to_tagged_vec()
        .map_err(|_| AdmissionError::EncodingFailed)
}

fn cose_header() -> Header {
    HeaderBuilder::new()
        .algorithm(iana::Algorithm::Ed25519)
        .build()
}

fn genesis_parent(root: &VerifyingKey, epoch: NonZeroU64) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(CERT_GENESIS_DOMAIN);
    hasher.update(root.as_bytes());
    hasher.update(&epoch.get().to_be_bytes());
    let hash = hasher.finalize();
    *hash.as_bytes()
}

fn chain_parent(previous_cert: &[u8]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(CERT_PARENT_DOMAIN);
    hasher.update(previous_cert);
    let hash = hasher.finalize();
    *hash.as_bytes()
}

fn digest(bytes: &[u8]) -> [u8; 32] {
    let hash = blake3::hash(bytes);
    *hash.as_bytes()
}

fn encode_chain(certs: &[Vec<u8>]) -> Vec<u8> {
    let capacity = 2 + certs.iter().map(|cert| 2 + cert.len()).sum::<usize>();
    let mut out = Vec::with_capacity(capacity);
    out.push(CHAIN_VERSION);
    out.push(certs.len() as u8);
    for cert in certs {
        out.extend_from_slice(&(cert.len() as u16).to_be_bytes());
        out.extend_from_slice(cert);
    }
    out
}

fn role_byte(role: Role) -> u8 {
    match role {
        Role::Introducer => 0,
        Role::Replica => 1,
    }
}

fn role_from_byte(byte: u8) -> Result<Role, AdmissionError> {
    match byte {
        0 => Ok(Role::Introducer),
        1 => Ok(Role::Replica),
        _ => Err(AdmissionError::MalformedCredential),
    }
}

fn take_u8(input: &mut &[u8]) -> Result<u8, AdmissionError> {
    let (&first, rest) = input
        .split_first()
        .ok_or(AdmissionError::MalformedCredential)?;
    *input = rest;
    Ok(first)
}

fn take_array<const N: usize>(input: &mut &[u8]) -> Result<[u8; N], AdmissionError> {
    if input.len() < N {
        return Err(AdmissionError::MalformedCredential);
    }
    let (head, rest) = input.split_at(N);
    *input = rest;
    let mut out = [0u8; N];
    out.copy_from_slice(head);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signing(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn endpoint(seed: u8) -> EndpointId {
        let key = signing(seed);
        EndpointId::from_bytes(key.verifying_key().as_bytes()).expect("valid endpoint id")
    }

    fn device(key: &SigningKey, endpoint: EndpointId, delivery: u8) -> Device {
        Device {
            signing: key.verifying_key(),
            endpoint,
            delivery: [delivery; 32],
        }
    }

    fn new_pool(root: &SigningKey, epoch: u64) -> Pool {
        Pool::new(
            root.verifying_key(),
            NonZeroU64::new(epoch).expect("nonzero epoch"),
        )
        .expect("create pool")
    }

    #[test]
    fn verifies_chain_and_rejects_modified_certs_and_other_pools() {
        let root = signing(1);
        let alice = signing(2);
        let bob = signing(3);
        let carol = signing(4);
        let epoch = NonZeroU64::new(1).expect("nonzero epoch");
        let pool = Pool::new(root.verifying_key(), epoch).expect("create pool");

        let device_a = device(&alice, endpoint(11), 1);
        let device_b = device(&bob, endpoint(12), 2);
        let device_c = device(&carol, endpoint(13), 3);

        let membership_a = pool
            .issue(&root, device_a, Role::Introducer)
            .expect("root admits A");
        let membership_b = membership_a
            .delegate(&alice, device_b, Role::Introducer)
            .expect("A delegates B");
        let membership_c = membership_b
            .delegate(&bob, device_c, Role::Replica)
            .expect("B delegates C");

        let chain = membership_c.to_bytes();
        let verified = pool.verify(&chain).expect("verify chain");
        assert_eq!(verified.device(), device_c);
        assert_eq!(verified.role(), Role::Replica);
        assert_eq!(verified.pool(), pool);

        let mut modified = chain.clone();
        let last = modified.len() - 1;
        modified[last] ^= 0x01;
        assert_eq!(
            pool.verify(&modified)
                .expect_err("modified signature rejected"),
            AdmissionError::InvalidSignature
        );

        let mut trailing = chain.clone();
        trailing.push(0);
        assert_eq!(
            pool.verify(&trailing).expect_err("trailing byte rejected"),
            AdmissionError::MalformedCredential
        );

        let mut spliced_certs = membership_a.certs.clone();
        spliced_certs.push(membership_c.certs.last().expect("leaf cert").clone());
        let spliced = encode_chain(&spliced_certs);
        assert_eq!(
            pool.verify(&spliced).expect_err("skipped parent rejected"),
            AdmissionError::InvalidParent
        );

        let foreign = new_pool(&signing(5), 1);
        assert_eq!(
            foreign.verify(&chain).expect_err("foreign pool rejected"),
            AdmissionError::PoolMismatch
        );

        let newer = new_pool(&root, 2);
        assert_eq!(
            newer.verify(&chain).expect_err("stale epoch rejected"),
            AdmissionError::EpochMismatch
        );
    }

    #[test]
    fn rejects_wrong_signer_and_non_introducer_escalation() {
        let root = signing(1);
        let alice = signing(2);
        let bob = signing(3);
        let carol = signing(4);
        let pool = new_pool(&root, 1);

        let device_a = device(&alice, endpoint(11), 1);
        let device_b = device(&bob, endpoint(12), 2);
        let device_c = device(&carol, endpoint(13), 3);

        assert_eq!(
            pool.issue(&alice, device_a, Role::Introducer)
                .expect_err("non-root cannot issue"),
            AdmissionError::UnauthorizedSigner
        );

        let membership_a = pool
            .issue(&root, device_a, Role::Introducer)
            .expect("root admits A");
        assert_eq!(
            membership_a
                .delegate(&bob, device_b, Role::Introducer)
                .expect_err("wrong signer cannot delegate"),
            AdmissionError::UnauthorizedSigner
        );

        let membership_r = pool
            .issue(&root, device_b, Role::Replica)
            .expect("root admits replica");
        assert_eq!(
            membership_r
                .delegate(&bob, device_c, Role::Introducer)
                .expect_err("replica cannot delegate"),
            AdmissionError::NotIntroducer
        );

        let parent = genesis_parent(&pool.root(), pool.epoch());
        let replica_cert =
            create_cert(pool, parent, device_b, Role::Replica, &root).expect("create replica cert");
        let escalated = create_cert(
            pool,
            chain_parent(&replica_cert),
            device_c,
            Role::Introducer,
            &bob,
        )
        .expect("create escalated cert");
        let chain = encode_chain(&[replica_cert, escalated]);
        assert_eq!(
            pool.verify(&chain)
                .expect_err("replica-delegated chain rejected"),
            AdmissionError::NotIntroducer
        );

        let parent = genesis_parent(&pool.root(), pool.epoch());
        let introducer_cert = create_cert(pool, parent, device_a, Role::Introducer, &root)
            .expect("create introducer cert");
        let wrong_signer_cert = create_cert(
            pool,
            chain_parent(&introducer_cert),
            device_c,
            Role::Replica,
            &carol,
        )
        .expect("create wrong signer cert");
        let chain = encode_chain(&[introducer_cert, wrong_signer_cert]);
        assert_eq!(
            pool.verify(&chain).expect_err("wrong issuer rejected"),
            AdmissionError::InvalidSignature
        );
    }

    #[test]
    fn enforces_chain_depth_limit() {
        let root = signing(1);
        let alice = signing(2);
        let pool = new_pool(&root, 1);
        let device_a = device(&alice, endpoint(11), 1);

        let mut membership = pool
            .issue(&root, device_a, Role::Introducer)
            .expect("root admits A");
        for _ in 1..MAX_DEPTH {
            membership = membership
                .delegate(&alice, device_a, Role::Introducer)
                .expect("within depth limit");
        }
        assert!(pool.verify(&membership.to_bytes()).is_ok());
        assert_eq!(
            membership
                .delegate(&alice, device_a, Role::Introducer)
                .expect_err("depth limit enforced"),
            AdmissionError::ChainTooDeep
        );
    }

    #[test]
    fn auth_proof_binds_endpoint_direction_and_exporter() {
        let root = signing(1);
        let alice = signing(2);
        let bob = signing(3);
        let pool = new_pool(&root, 1);

        let ep_a = endpoint(11);
        let ep_b = endpoint(12);
        let ep_x = endpoint(13);
        let device_a = device(&alice, ep_a, 1);
        let device_b = device(&bob, ep_b, 2);

        let membership_a = pool
            .issue(&root, device_a, Role::Introducer)
            .expect("root admits A");
        let membership_b = membership_a
            .delegate(&alice, device_b, Role::Replica)
            .expect("A delegates B");

        let exporter_a_to_b = [0x11u8; 32];
        let message =
            build_auth_message(&membership_a, &alice, Side::Client, ep_b, &exporter_a_to_b)
                .expect("build auth message");

        let peer = verify_auth_message(
            &membership_b,
            Side::Server,
            ep_a,
            &exporter_a_to_b,
            &message,
        )
        .expect("verify peer");
        assert_eq!(peer.device(), device_a);
        assert_eq!(peer.role(), Role::Introducer);

        assert_eq!(
            verify_auth_message(
                &membership_b,
                Side::Server,
                ep_x,
                &exporter_a_to_b,
                &message,
            )
            .expect_err("changed TLS endpoint rejected"),
            AdmissionError::EndpointMismatch
        );

        let wrong_receiver =
            build_auth_message(&membership_a, &alice, Side::Client, ep_x, &exporter_a_to_b)
                .expect("build wrong receiver message");
        assert_eq!(
            verify_auth_message(
                &membership_b,
                Side::Server,
                ep_a,
                &exporter_a_to_b,
                &wrong_receiver,
            )
            .expect_err("changed receiver endpoint rejected"),
            AdmissionError::InvalidProof
        );

        assert_eq!(
            verify_auth_message(&membership_b, Side::Server, ep_a, &[0x22u8; 32], &message,)
                .expect_err("replayed proof on another connection rejected"),
            AdmissionError::InvalidProof
        );

        assert_eq!(
            verify_auth_message(
                &membership_b,
                Side::Client,
                ep_a,
                &exporter_a_to_b,
                &message,
            )
            .expect_err("reflected direction rejected"),
            AdmissionError::InvalidProof
        );

        assert_eq!(
            build_auth_message(&membership_a, &bob, Side::Client, ep_b, &exporter_a_to_b,)
                .expect_err("wrong proof signer rejected"),
            AdmissionError::UnauthorizedSigner
        );

        let mut tampered = message.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0x01;
        assert_eq!(
            verify_auth_message(
                &membership_b,
                Side::Server,
                ep_a,
                &exporter_a_to_b,
                &tampered,
            )
            .expect_err("modified proof rejected"),
            AdmissionError::InvalidProof
        );

        let mut trailing = message.clone();
        trailing.push(0);
        assert_eq!(
            verify_auth_message(
                &membership_b,
                Side::Server,
                ep_a,
                &exporter_a_to_b,
                &trailing,
            )
            .expect_err("trailing auth bytes rejected"),
            AdmissionError::MalformedHandshake
        );
    }
}
