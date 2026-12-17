//! 根记录：一个时刻四棵树的根哈希，加上一个指向上一根的指针。
//!
//! 编码定长、带版本号，以后只能追加字段，不能改现有字节的含义：
//! `format:u8 | mask:u8 | 按位依次的 32 字节哈希 | prev_flag:u8 | prev:32?`。
//! `heads`、`blockset`、`defs`、`projections` 四棵树的根；`prev` 指向上一个
//! 根记录（blake3），main 的本机历史与草稿的每一步历史都靠它串起来。

use redb::ReadableTable;
use synap_core::NodeHash;

use crate::error::StoreError;
use crate::tables::ROOTS;

/// 根记录的编码版本。改这里的字节布局时加一，老库直接拒绝（见 [`LAYOUT_VERSION`]）。
pub(crate) const ROOT_FORMAT: u8 = 1;

/// 主库在 `roots` 表里的名字。
pub const MAIN_ROOT: &str = "main";

/// 根记录本身的哈希。内容寻址：`prev` 存的就是它，`expected_root` 比的也是它。
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct RootHash([u8; 32]);

impl RootHash {
    /// 从已有的 32 字节还原（读 `prev` 字段时用）。
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// 原始 32 字节。
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// 小写十六进制，给日志和状态输出用。
    pub fn hex(&self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut text = String::with_capacity(64);
        for byte in &self.0 {
            text.push(HEX[(byte >> 4) as usize] as char);
            text.push(HEX[(byte & 15) as usize] as char);
        }
        text
    }
}

impl std::fmt::Debug for RootHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "RootHash(")?;
        for byte in &self.0[..4] {
            write!(f, "{byte:02x}")?;
        }
        write!(f, "…)")?;
        Ok(())
    }
}

/// 一个时刻四棵树的根。`None` 表示那棵树是空的（刚建库、或投影全删光）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootRecord {
    /// `EntityId -> Vec<BlockHash>`。
    pub heads: Option<NodeHash>,
    /// `SyncId -> ()`。同步对账比的就是这棵树。
    pub blockset: Option<NodeHash>,
    /// 定义键 → 定义块的哈希：这个根上生效的定义。键由运行时编码，store 不解释。
    pub defs: Option<NodeHash>,
    /// 命名空间前缀 → 投影树根哈希。每个常驻投影一棵树。
    pub projections: Option<NodeHash>,
    /// 上一个根记录的哈希；创世根没有。
    pub prev: Option<RootHash>,
}

impl RootRecord {
    /// 空库的创世记录：四棵树全空，没有上一个。
    pub fn empty() -> Self {
        Self {
            heads: None,
            blockset: None,
            defs: None,
            projections: None,
            prev: None,
        }
    }

    /// 记录本身的哈希。`prev` 存的就是它，乐观并发比较的也是它。
    pub fn hash(&self) -> RootHash {
        RootHash(blake3::hash(&self.encode()).into())
    }

    fn mask(&self) -> u8 {
        let mut mask = 0u8;
        if self.heads.is_some() {
            mask |= 1 << 0;
        }
        if self.blockset.is_some() {
            mask |= 1 << 1;
        }
        if self.defs.is_some() {
            mask |= 1 << 2;
        }
        if self.projections.is_some() {
            mask |= 1 << 3;
        }
        mask
    }

    /// 定长编码：`format | mask | 哈希… | prev_flag | prev?`。
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(2 + 4 * 32 + 1 + 32);
        out.push(ROOT_FORMAT);
        out.push(self.mask());
        for root in [&self.heads, &self.blockset, &self.defs, &self.projections]
            .into_iter()
            .flatten()
        {
            out.extend_from_slice(root.as_bytes());
        }
        match &self.prev {
            None => out.push(0),
            Some(prev) => {
                out.push(1);
                out.extend_from_slice(prev.as_bytes());
            }
        }
        out
    }

    /// 解码并校验：版本号不对、长度不对、多余字节都拒绝。
    pub fn decode(bytes: &[u8]) -> Result<Self, StoreError> {
        let bad = || StoreError::CorruptValue;
        let (&format, mut rest) = bytes.split_first().ok_or_else(bad)?;
        if format != ROOT_FORMAT {
            return Err(bad());
        }
        let (&mask, tail) = rest.split_first().ok_or_else(bad)?;
        rest = tail;
        if mask & 0b1111_0000 != 0 {
            return Err(bad());
        }
        let mut hashes = [None; 4];
        for (index, slot) in hashes.iter_mut().enumerate() {
            if mask & (1 << index) == 0 {
                continue;
            }
            if rest.len() < 32 {
                return Err(bad());
            }
            let mut raw = [0u8; 32];
            raw.copy_from_slice(&rest[..32]);
            rest = &rest[32..];
            *slot = Some(NodeHash::from_bytes(raw));
        }
        let (&flag, tail) = rest.split_first().ok_or_else(bad)?;
        rest = tail;
        let prev = match flag {
            0 => None,
            1 => {
                if rest.len() != 32 {
                    return Err(bad());
                }
                let mut raw = [0u8; 32];
                raw.copy_from_slice(rest);
                rest = &[];
                Some(RootHash::from_bytes(raw))
            }
            _ => return Err(bad()),
        };
        if !rest.is_empty() {
            return Err(bad());
        }
        let [heads, blockset, defs, projections] = hashes;
        Ok(Self {
            heads,
            blockset,
            defs,
            projections,
            prev,
        })
    }
}

/// 读出一个名字的根记录和它的哈希。不存在是 `None`（空库，或没开过的草稿）。
/// 只读事务和写事务打开的 `roots` 表都能用。
pub(crate) fn load_root<T: ReadableTable<&'static [u8], &'static [u8]>>(
    table: &T,
    name: &str,
) -> Result<Option<(RootRecord, RootHash)>, StoreError> {
    let Some(guard) = table.get(name.as_bytes())? else {
        return Ok(None);
    };
    let record = RootRecord::decode(guard.value())?;
    let hash = record.hash();
    Ok(Some((record, hash)))
}

/// main 历史在 `roots` 表里的键。按根记录哈希寻址，`prev` 才能往回走。
pub(crate) fn history_key(hash: &RootHash) -> String {
    format!("hist/{}", hash.hex())
}

/// 把一份根记录按哈希留下，供 main 的历史链和回收使用。
pub(crate) fn remember(
    txn: &redb::WriteTransaction,
    record: &RootRecord,
) -> Result<(), StoreError> {
    let key = history_key(&record.hash());
    txn.open_table(ROOTS)?
        .insert(key.as_bytes(), record.encode().as_slice())?;
    Ok(())
}

/// 按哈希读回一份曾经的根记录。
pub(crate) fn load_history<T: ReadableTable<&'static [u8], &'static [u8]>>(
    table: &T,
    hash: &RootHash,
) -> Result<Option<RootRecord>, StoreError> {
    let key = history_key(hash);
    let Some(guard) = table.get(key.as_bytes())? else {
        return Ok(None);
    };
    Ok(Some(RootRecord::decode(guard.value())?))
}

/// 写出根记录，返回它的哈希。
pub(crate) fn store_root(
    txn: &redb::WriteTransaction,
    name: &str,
    record: &RootRecord,
) -> Result<RootHash, StoreError> {
    let mut table = txn.open_table(ROOTS)?;
    table.insert(name.as_bytes(), record.encode().as_slice())?;
    Ok(record.hash())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root<const N: usize>(first: u8) -> NodeHash {
        let mut raw = [0u8; 32];
        raw[0] = first;
        raw[1] = N as u8;
        NodeHash::from_bytes(raw)
    }

    #[test]
    fn empty_round_trip() {
        let record = RootRecord::empty();
        assert_eq!(RootRecord::decode(&record.encode()).unwrap(), record);
    }

    #[test]
    fn full_round_trip() {
        let record = RootRecord {
            heads: Some(root::<0>(1)),
            blockset: Some(root::<1>(2)),
            defs: None,
            projections: Some(root::<2>(3)),
            prev: Some(RootHash::from_bytes([9u8; 32])),
        };
        let bytes = record.encode();
        assert_eq!(RootRecord::decode(&bytes).unwrap(), record);
    }

    #[test]
    fn rejects_bad_bytes() {
        let record = RootRecord {
            heads: Some(root::<0>(1)),
            blockset: None,
            defs: None,
            projections: None,
            prev: None,
        };
        let mut bytes = record.encode();
        // 版本不对。
        bytes[0] ^= 0xff;
        assert!(RootRecord::decode(&bytes).is_err());
        // 截断。
        assert!(RootRecord::decode(&bytes[..bytes.len() - 1]).is_err());
        // 多余尾巴。
        bytes.push(0);
        assert!(RootRecord::decode(&bytes).is_err());
    }

    #[test]
    fn hash_is_stable() {
        let record = RootRecord {
            heads: Some(root::<0>(7)),
            blockset: None,
            defs: None,
            projections: None,
            prev: None,
        };
        assert_eq!(record.hash(), record.hash());
        assert_eq!(record.hash().hex().len(), 64);
    }
}
