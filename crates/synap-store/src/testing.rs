//! 各模块测试共用的小工具。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use synap_core::{
    Block, BlockHash, BlockHeader, EntityId, Hlc, IndexKey, KeyComponent, KeyScalar, ProjNamespace,
    SchemaId,
};

use crate::crypto::MasterCustody;
use crate::volume::Volume;

/// 一个临时目录，放下就删。
pub(crate) struct TempDir {
    pub(crate) path: PathBuf,
}

impl TempDir {
    pub(crate) fn new(prefix: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "synap-store-{prefix}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        Self { path }
    }

    /// 在这个目录里建一个新卷。
    pub(crate) fn volume(&self) -> Volume {
        std::fs::create_dir_all(&self.path).unwrap();
        Volume::create(&self.path.join("v.redb"), MasterCustody::Embedded)
            .unwrap()
            .volume
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

pub(crate) fn eid(n: u8) -> EntityId {
    let mut bytes = [0u8; 16];
    bytes[6] = 0x70;
    bytes[8] = 0x80;
    bytes[15] = n;
    EntityId::try_from_bytes(bytes).unwrap()
}

pub(crate) fn block(entity: EntityId, parents: Vec<BlockHash>, payload: &[u8]) -> Block {
    Block {
        header: BlockHeader {
            entity_id: entity,
            parents,
            schema_id: SchemaId::parse("notes/item").unwrap(),
            schema_version: BlockHash::ZERO,
            hlc: Hlc {
                physical_ms: 1,
                logical: 0,
                node_id: 1,
            },
            author: None,
            is_tombstone: false,
        },
        payload: payload.to_vec(),
    }
}

pub(crate) fn ns(name: &str) -> ProjNamespace {
    ProjNamespace {
        proj_id: name.to_owned(),
        def_hash: [9; 32],
    }
}

pub(crate) fn key(entity: EntityId, n: i64) -> IndexKey {
    IndexKey {
        parts: vec![KeyComponent::asc(KeyScalar::Int(n))],
        entity,
    }
}
