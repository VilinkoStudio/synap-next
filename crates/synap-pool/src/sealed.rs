//! Small encrypted files next to the volume. The key comes from this device's
//! seed, so a copied directory without its key custody reveals nothing, and the
//! purpose keeps one file from being passed off as another.
use std::{
    io::{ErrorKind, Read, Write},
    path::Path,
};

use chacha20poly1305::{
    aead::{Aead, KeyInit, Payload},
    Key, XChaCha20Poly1305, XNonce,
};
use rand::RngCore;
use zeroize::Zeroizing;

use crate::Trouble;

const VERSION: u8 = 1;
const NONCE: usize = 24;
const HEADER: usize = 1 + NONCE;
const MAX: u64 = 4 * 1024 * 1024;

/// One file: where it is and what it is bound to.
pub(crate) struct Sealed<'a> {
    pub dir: &'a Path,
    pub file: &'static str,
    pub purpose: &'static [u8],
    pub key: &'a [u8; 32],
    pub delivery: [u8; 32],
}

impl Sealed<'_> {
    fn aad(&self) -> Vec<u8> {
        [self.purpose, &self.delivery].concat()
    }

    pub fn read(&self) -> Result<Option<Zeroizing<Vec<u8>>>, Trouble> {
        let file = match std::fs::File::open(self.dir.join(self.file)) {
            Ok(file) => file,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(Trouble::Storage),
        };
        let mut bytes = Vec::new();
        file.take(MAX + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Trouble::Storage)?;
        if bytes.len() as u64 > MAX || bytes.len() < HEADER || bytes[0] != VERSION {
            return Err(Trouble::Identity);
        }
        XChaCha20Poly1305::new(Key::from_slice(self.key))
            .decrypt(
                XNonce::from_slice(&bytes[1..HEADER]),
                Payload {
                    msg: &bytes[HEADER..],
                    aad: &self.aad(),
                },
            )
            .map(|plain| Some(Zeroizing::new(plain)))
            .map_err(|_| Trouble::Identity)
    }

    pub fn write(&self, plain: &[u8]) -> Result<(), Trouble> {
        let mut nonce = [0u8; NONCE];
        rand::rngs::OsRng.fill_bytes(&mut nonce);
        let sealed = XChaCha20Poly1305::new(Key::from_slice(self.key))
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: plain,
                    aad: &self.aad(),
                },
            )
            .map_err(|_| Trouble::Storage)?;
        if (HEADER + sealed.len()) as u64 > MAX {
            return Err(Trouble::Full);
        }
        let write = || {
            let mut file = tempfile::NamedTempFile::new_in(self.dir)?;
            file.write_all(&[VERSION])?;
            file.write_all(&nonce)?;
            file.write_all(&sealed)?;
            file.as_file().sync_all()?;
            file.persist(self.dir.join(self.file))?;
            #[cfg(unix)]
            if let Ok(dir) = std::fs::File::open(self.dir) {
                let _ = dir.sync_all();
            }
            Ok::<_, std::io::Error>(())
        };
        write().map_err(|_| Trouble::Storage)
    }
}
