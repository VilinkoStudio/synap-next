//! 同步身份。`blockset` 树以它为键；中继和设备比的是这棵树，不再做分桶摘要。

use serde::{Deserialize, Serialize};

use crate::BlockHash;

/// 块在同步里的身份。`BLAKE3_keyed(sync_key, BlockHash)`。
///
/// 同一个库的设备算出同一个值。没有 `sync_key` 的一方不能从它还原 `BlockHash`。
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SyncId([u8; 32]);

impl SyncId {
    /// 从已有的 32 字节还原。不检查它是不是某把密钥派出来的。
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// 原始 32 字节。
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// 用库的同步密钥从内容哈希派生。
    pub fn derive(block: &BlockHash, key: &[u8; 32]) -> Self {
        Self(*blake3::keyed_hash(key, block.as_bytes()).as_bytes())
    }
}

impl std::fmt::Debug for SyncId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SyncId(")?;
        for byte in &self.0[..4] {
            write!(f, "{byte:02x}")?;
        }
        write!(f, "…)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derive_depends_on_the_key() {
        let hash = BlockHash::from_bytes([9; 32]);
        assert_ne!(
            SyncId::derive(&hash, &[1; 32]),
            SyncId::derive(&hash, &[2; 32])
        );
    }
}
