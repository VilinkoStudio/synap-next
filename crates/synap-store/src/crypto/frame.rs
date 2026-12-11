use super::aead;
use super::keys::ContentKey;
use super::CryptoError;

/// 帧里装的是逻辑块、大二进制，还是一棵状态树的节点。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameKind {
    /// 逻辑块的规范字节。
    Block,
    /// 大二进制。
    Blob,
    /// 状态树节点（`blockset` 树除外，见 005 §3）。
    Node,
}

/// 解开一帧之后的明文。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedFrame {
    /// 种类。
    pub kind: FrameKind,
    /// 压缩和加密都去掉之后的字节。
    pub plaintext: Vec<u8>,
}

/// 帧的压缩和 AEAD。内容密钥总是存在，帧格式不随用户是否保护主密钥而改变。
#[derive(Clone)]
pub struct FrameCodec {
    content: ContentKey,
}

impl FrameCodec {
    pub(in crate::crypto) fn new(content: ContentKey) -> Self {
        Self { content }
    }

    /// 先用 `zrip` 压成 Zstd 帧，再 XChaCha20-Poly1305。认证数据是标志字节。
    pub fn seal(&self, kind: FrameKind, plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let compressed =
            zrip::compress(plaintext, ZSTD_LEVEL).map_err(|_| CryptoError::Compress)?;
        let flags = FrameFlags {
            kind,
            compress: Compress::Zstd,
            aead: AeadAlg::XChaCha20Poly1305,
        };
        let flag_byte = flags.to_byte();
        let sealed = aead::seal_extended(self.content.as_bytes(), &[flag_byte], &compressed)?;
        let mut out = Vec::with_capacity(1 + sealed.len());
        out.push(flag_byte);
        out.extend_from_slice(&sealed);
        Ok(out)
    }

    /// 先核对标志位，再解 AEAD，最后解 Zstd。
    pub fn open(&self, frame: &[u8]) -> Result<OpenedFrame, CryptoError> {
        let (flags, rest) = split_flags(frame)?;
        let compressed = match flags.aead {
            AeadAlg::XChaCha20Poly1305 => {
                aead::open_extended(self.content.as_bytes(), &[flags.to_byte()], rest)?
            }
            AeadAlg::ChaCha20Poly1305 => {
                if rest.len() < 28 {
                    return Err(CryptoError::Truncated);
                }
                let nonce = rest[..12].try_into().map_err(|_| CryptoError::Truncated)?;
                aead::open(
                    self.content.as_bytes(),
                    &[flags.to_byte()],
                    &nonce,
                    &rest[12..],
                )?
            }
            AeadAlg::None => return Err(CryptoError::BadFlags),
        };
        let plaintext = match flags.compress {
            Compress::None => compressed,
            Compress::Zstd => zrip::decompress(&compressed).map_err(|_| CryptoError::Decompress)?,
        };
        Ok(OpenedFrame {
            kind: flags.kind,
            plaintext,
        })
    }
}

/// `zrip` 的级别范围是 -7 到 4。3 落在压缩率更好的一档，产出的仍是标准 Zstd 帧。
const ZSTD_LEVEL: i32 = 3;

#[derive(Clone, Copy)]
enum Compress {
    None,
    Zstd,
}

#[derive(Clone, Copy)]
enum AeadAlg {
    None,
    ChaCha20Poly1305,
    XChaCha20Poly1305,
}

#[derive(Clone, Copy)]
struct FrameFlags {
    kind: FrameKind,
    compress: Compress,
    aead: AeadAlg,
}

impl FrameFlags {
    fn to_byte(self) -> u8 {
        let kind = match self.kind {
            FrameKind::Block => 1,
            FrameKind::Blob => 2,
            FrameKind::Node => 3,
        };
        let compress = match self.compress {
            Compress::None => 0,
            Compress::Zstd => 1,
        };
        let aead = match self.aead {
            AeadAlg::None => 0,
            AeadAlg::ChaCha20Poly1305 => 1,
            AeadAlg::XChaCha20Poly1305 => 2,
        };
        kind | (compress << 2) | (aead << 4)
    }
}

fn split_flags(frame: &[u8]) -> Result<(FrameFlags, &[u8]), CryptoError> {
    let (&flag_byte, rest) = frame.split_first().ok_or(CryptoError::Truncated)?;
    if flag_byte & 0b1100_0000 != 0 {
        return Err(CryptoError::BadFlags);
    }
    let kind = match flag_byte & 0b11 {
        1 => FrameKind::Block,
        2 => FrameKind::Blob,
        3 => FrameKind::Node,
        _ => return Err(CryptoError::BadFlags),
    };
    let compress = match (flag_byte >> 2) & 0b11 {
        0 => Compress::None,
        1 => Compress::Zstd,
        _ => return Err(CryptoError::BadFlags),
    };
    let aead = match (flag_byte >> 4) & 0b11 {
        0 => AeadAlg::None,
        1 => AeadAlg::ChaCha20Poly1305,
        2 => AeadAlg::XChaCha20Poly1305,
        _ => return Err(CryptoError::BadFlags),
    };
    Ok((
        FrameFlags {
            kind,
            compress,
            aead,
        },
        rest,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_legacy_frames_and_authenticates_extended_frames() {
        let key = ContentKey::generate();
        let compressed = zrip::compress(b"legacy", ZSTD_LEVEL).unwrap();
        let sealed = aead::seal(key.as_bytes(), &[0x15], &compressed).unwrap();
        let mut legacy = vec![0x15];
        legacy.extend_from_slice(&sealed.nonce);
        legacy.extend_from_slice(&sealed.ciphertext);
        let codec = FrameCodec::new(key);
        assert_eq!(codec.open(&legacy).unwrap().plaintext, b"legacy");
        let mut frame = codec.seal(FrameKind::Block, b"new").unwrap();
        assert_eq!(frame[0], 0x25);
        assert_eq!(codec.open(&frame).unwrap().plaintext, b"new");
        frame[1] ^= 1;
        assert!(codec.open(&frame).is_err());
    }
}
