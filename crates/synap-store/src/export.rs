//! 明文导出与导入：原型期引擎升级的逃生口（005 §5）。
//!
//! 只导 main 里的块。`heads`、`blockset`、`sync_ids`、投影是从块算出来的，导入时
//! 一次提交重建；`defs`（哪些定义生效）是本机的决定，由导入方的运行时按自己装的
//! 插件重新决定。文件按父块在前排列。
//! 导出的是解密后的规范字节，不是加密帧，所以目录本身是明文，保管责任在调用方。
//!
//! 同一内容哈希入库即去重，所以**导出后原样导入不写任何块**，
//! 这条由下面的 golden 测试守住。
//!
//! 人可读的逐实体 markdown（006 §6.7）是 runtime 的事：它要解 payload
//! 才知道组件长什么样，store 只管把逻辑块原样交出去。

use std::path::Path;

use redb::ReadableTable;
use serde::{Deserialize, Serialize};
use synap_core::{Block, BlockHash};

use crate::commit::{parents_first, CommitBatch};
use crate::nodes::{ReadNodes, Sealing};
use crate::roots::MAIN_ROOT;
use crate::tables::SYNC_IDS;
use crate::view::everything;
use crate::volume::Volume;
use crate::StoreError;

/// 导出目录的清单。`format` 为 0 是旧的按序号布局，不再读取。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Manifest {
    format: u32,
    count: u64,
}

const EXPORT_FORMAT: u32 = 1;
const MANIFEST_FILE: &str = "manifest.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportStats {
    pub blocks: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportStats {
    /// 真正落盘的新块。
    pub new_blocks: u64,
    /// 已在库里、直接跳过的块。
    pub skipped: u64,
}

/// 把 main 里的所有块导出到目录，文件按父块在前排列。目录必须不存在或为空。
pub fn export_blocks(volume: &Volume, dir: &Path) -> Result<ExportStats, StoreError> {
    std::fs::create_dir_all(dir)?;
    if std::fs::read_dir(dir)?.next().is_some() {
        return Err(StoreError::Export(format!(
            "{} is not empty",
            dir.display()
        )));
    }
    let view = volume.view(MAIN_ROOT)?;
    let ids = everything(
        &ReadNodes::new(&view.txn, Sealing::Plain),
        view.record.blockset,
    )?;
    let sync_ids = view.txn.open_table(SYNC_IDS)?;
    let mut blocks = Vec::with_capacity(ids.len());
    for (id, _) in ids {
        let id: [u8; 32] = id
            .as_slice()
            .try_into()
            .map_err(|_| StoreError::CorruptValue)?;
        let hash = sync_ids.get(&id)?.ok_or(StoreError::CorruptValue)?.value();
        let hash = BlockHash::from_bytes(hash);
        // 导出即自证：`View::block` 按规范字节重算过哈希。
        let block = view.block(&hash)?.ok_or(StoreError::CorruptValue)?;
        blocks.push((hash, block));
    }
    // main 里每个块的父块都在 main 里，排不下去就是库断了链。
    let ordered = parents_first(blocks, |_| Ok(false)).map_err(|err| match err {
        StoreError::MissingParent => StoreError::CorruptValue,
        other => other,
    })?;
    drop(sync_ids);
    drop(view);
    let mut stats = ExportStats {
        blocks: 0,
        bytes: 0,
    };
    for (index, (_, block)) in ordered.iter().enumerate() {
        let canonical = block.canonical_bytes()?;
        stats.bytes += canonical.len() as u64;
        std::fs::write(dir.join(file_name(index)), &canonical)?;
        stats.blocks += 1;
    }
    let manifest = Manifest {
        format: EXPORT_FORMAT,
        count: stats.blocks,
    };
    let text =
        serde_json::to_string_pretty(&manifest).map_err(|e| StoreError::Export(e.to_string()))?;
    std::fs::write(dir.join(MANIFEST_FILE), text)?;
    Ok(stats)
}

/// 把导出目录导回库里：一次提交，内容寻址去重。已有的块只计数，不写新根。
pub fn import_blocks(volume: &Volume, dir: &Path) -> Result<ImportStats, StoreError> {
    let text = std::fs::read_to_string(dir.join(MANIFEST_FILE))
        .map_err(|_| StoreError::Export(format!("missing {}", MANIFEST_FILE)))?;
    let manifest: Manifest =
        serde_json::from_str(&text).map_err(|e| StoreError::Export(e.to_string()))?;
    if manifest.format != EXPORT_FORMAT {
        return Err(StoreError::Export(format!(
            "unsupported format {}",
            manifest.format
        )));
    }
    let mut names: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(StoreError::from)? {
        let entry = entry.map_err(StoreError::from)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".block") {
            names.push(name);
        }
    }
    // 文件名即拓扑顺序，父块先入库（提交里还有一遍拓扑排序兜底）。
    names.sort();
    let mut blocks = Vec::with_capacity(names.len());
    for name in &names {
        let bytes = std::fs::read(dir.join(name))?;
        let block = Block::from_canonical_bytes(&bytes)?;
        // 进库前自证：文件名不参与信任，只认内容哈希。
        block.hash()?;
        blocks.push(block);
    }
    if blocks.len() as u64 != manifest.count {
        return Err(StoreError::Export(format!(
            "manifest says {}, found {}",
            manifest.count,
            blocks.len()
        )));
    }
    let batch = CommitBatch {
        blocks,
        ..CommitBatch::default()
    };
    let report = volume.commit(MAIN_ROOT, None, batch)?;
    Ok(ImportStats {
        new_blocks: report.accepted as u64,
        skipped: report.skipped as u64,
    })
}

/// 文件名即拓扑顺序：零填充保证字符串排序等于数字排序。
fn file_name(index: usize) -> String {
    format!("{index:08}.block")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{block, eid, TempDir};

    fn heads_of(volume: &Volume, entity: &synap_core::EntityId) -> Vec<BlockHash> {
        let mut hashes = volume.view(MAIN_ROOT).unwrap().heads(entity).unwrap();
        hashes.sort();
        hashes
    }

    fn batch(blocks: Vec<Block>) -> CommitBatch {
        CommitBatch {
            blocks,
            ..CommitBatch::default()
        }
    }

    #[test]
    fn export_import_round_trip() {
        let vault_a = TempDir::new("export");
        let a = vault_a.volume();
        let out = TempDir::new("export-out");
        let (e1, e2) = (eid(1), eid(2));
        let first = a
            .commit(
                MAIN_ROOT,
                None,
                batch(vec![block(e1, vec![], b"a1"), block(e2, vec![], b"b1")]),
            )
            .unwrap();
        let a1 = a
            .view(MAIN_ROOT)
            .unwrap()
            .heads(&e1)
            .unwrap()
            .pop()
            .unwrap();
        a.commit(
            MAIN_ROOT,
            Some(first.root),
            batch(vec![block(e1, vec![a1], b"a2")]),
        )
        .unwrap();
        // 草稿里的块不导出。
        a.commit(
            "draft/x",
            None,
            batch(vec![block(eid(9), vec![], b"draft")]),
        )
        .unwrap();

        let stats = export_blocks(&a, &out.path).unwrap();
        assert_eq!(stats.blocks, 3);

        // 导进一个空库：头块对上。两个库密钥不同，同步身份一定不同，只比个数。
        let vault_b = TempDir::new("export");
        let b = vault_b.volume();
        let imported = import_blocks(&b, &out.path).unwrap();
        assert_eq!(
            imported,
            ImportStats {
                new_blocks: 3,
                skipped: 0
            }
        );
        assert_eq!(a.blockset_ids().unwrap().len(), 3);
        assert_eq!(b.blockset_ids().unwrap().len(), 3);
        for entity in [e1, e2] {
            assert_eq!(heads_of(&a, &entity), heads_of(&b, &entity));
        }
    }

    #[test]
    fn import_is_idempotent_golden() {
        let vault = TempDir::new("export");
        let volume = vault.volume();
        let out = TempDir::new("export-out");
        volume
            .commit(MAIN_ROOT, None, batch(vec![block(eid(1), vec![], b"a1")]))
            .unwrap();
        export_blocks(&volume, &out.path).unwrap();
        let before = volume.root(MAIN_ROOT).unwrap();
        // 导出后原样导入：不写任何块，根不变。
        let stats = import_blocks(&volume, &out.path).unwrap();
        assert_eq!(
            stats,
            ImportStats {
                new_blocks: 0,
                skipped: 1
            }
        );
        assert_eq!(volume.root(MAIN_ROOT).unwrap(), before);
    }

    #[test]
    fn import_rejects_unknown_format() {
        let vault = TempDir::new("export");
        let volume = vault.volume();
        let out = TempDir::new("export-out");
        std::fs::create_dir_all(&out.path).unwrap();
        std::fs::write(out.path.join(MANIFEST_FILE), r#"{"format":0,"count":0}"#).unwrap();
        let err = import_blocks(&volume, &out.path).unwrap_err();
        assert!(matches!(err, StoreError::Export(_)));
    }
}
