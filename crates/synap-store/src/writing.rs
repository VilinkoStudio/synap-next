//! 工作稿：还没正式保存的写作，只留在这台机器的卷里。
//!
//! 和草稿（`draft/<id>` 根）不同，它不是一棵树，也不产生块：表里只有一份当前内容，
//! 新内容直接盖掉旧的。所以自动保存多少次都不会进 `main`，也没有东西可以同步出去。
//! 值由运行时编码，这一层只保证两件事：单独写一份是一次事务；正式提交时，
//! 工作稿的收尾和新根在同一个事务里落盘（见 [`Volume::commit_settling_writing`]）。
//!
//! 表在第一次写的时候才建。旧库没有它就当作没有工作稿，不需要换布局版本。

use redb::{ReadableDatabase, ReadableTable, TableError, WriteTransaction};

use crate::commit::{Alongside, CommitBatch, CommitReport};
use crate::error::StoreError;
use crate::roots::{RootHash, MAIN_ROOT};
use crate::round::ProjectionDriver;
use crate::tables::WRITINGS;
use crate::volume::Volume;

/// 一份工作稿的键和内容。
pub type WritingEntry = (Vec<u8>, Vec<u8>);

/// 对工作稿表的一处改动。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WritingEdit {
    /// 哪一份。
    pub key: Vec<u8>,
    /// 新内容；`None` 是删掉。
    pub value: Option<Vec<u8>>,
}

impl Volume {
    /// 一份工作稿的内容。没有就是 `None`。
    pub fn writing(&self, key: &[u8]) -> Result<Option<Vec<u8>>, StoreError> {
        let txn = self.database().begin_read()?;
        let table = match txn.open_table(WRITINGS) {
            Ok(table) => table,
            Err(TableError::TableDoesNotExist(_)) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let found = table.get(key)?.map(|guard| guard.value().to_vec());
        Ok(found)
    }

    /// 键以 `prefix` 开头的全部工作稿，按键排序。
    pub fn writings(&self, prefix: &[u8]) -> Result<Vec<WritingEntry>, StoreError> {
        let txn = self.database().begin_read()?;
        let table = match txn.open_table(WRITINGS) {
            Ok(table) => table,
            Err(TableError::TableDoesNotExist(_)) => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut found = Vec::new();
        for item in table.range(prefix..)? {
            let (key, value) = item?;
            if !key.value().starts_with(prefix) {
                break;
            }
            found.push((key.value().to_vec(), value.value().to_vec()));
        }
        Ok(found)
    }

    /// 只动工作稿表。任何根都不变，也不惊动监听者。
    pub fn edit_writings(&self, edits: &[WritingEdit]) -> Result<(), StoreError> {
        let _guard = self.coord.begin()?;
        let txn = self.database().begin_write()?;
        for edit in edits {
            edit_in_txn(&txn, edit)?;
        }
        txn.commit()?;
        Ok(())
    }

    /// 提交到 `main`，并在同一个事务里改掉这份工作稿。
    ///
    /// 两件事要么都落盘、要么都没有：不会出现“记录已经建好、工作稿还显示未保存”，
    /// 重试就又建一条。这一批没有带来变化时根不动，工作稿仍然收尾。
    pub fn commit_settling_writing(
        &self,
        expected: Option<RootHash>,
        batch: CommitBatch,
        driver: &dyn ProjectionDriver,
        settle: WritingEdit,
    ) -> Result<CommitReport, StoreError> {
        self.commit_impl(
            MAIN_ROOT,
            expected,
            batch,
            Some(driver),
            Some(Alongside::Writing(settle)),
            false,
        )
    }
}

pub(crate) fn edit_in_txn(txn: &WriteTransaction, edit: &WritingEdit) -> Result<(), StoreError> {
    let mut table = txn.open_table(WRITINGS)?;
    match &edit.value {
        Some(value) => table.insert(edit.key.as_slice(), value.as_slice())?,
        None => table.remove(edit.key.as_slice())?,
    };
    Ok(())
}
