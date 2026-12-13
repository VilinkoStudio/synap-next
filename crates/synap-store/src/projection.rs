//! 投影索引的读写。每棵投影是 `roots` 里 `projections` 映射下的一棵独立有序树。
//!
//! 一次提交里多个命名空间的变更和根一起落盘，见 [`crate::round`]。值是覆盖索引，
//! 范围扫描按键返回，不回读块。

use std::ops::Bound;

use synap_core::{
    encode_prefix, exclusive_prefix_end, namespace_prefix, tree, CoreError, IndexKey,
    KeyComponent, NodeHash, ProjNamespace,
};

use std::collections::BTreeSet;

use synap_core::{NodeSink, NodeSource};

use crate::error::StoreError;
use crate::view::{everything, View};

/// 一次投影提交里的一行变更。同一键出现多次时，后者生效。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjChange {
    /// 写入或替换一行。值是展示用的覆盖字节。
    Put {
        /// 排序键加实体。
        key: IndexKey,
        /// 覆盖索引的值。
        value: Vec<u8>,
    },
    /// 删掉一行。键不存在也算成功。
    Delete {
        /// 要删的键。
        key: IndexKey,
    },
}

impl ProjChange {
    pub(crate) fn key(&self) -> &IndexKey {
        match self {
            Self::Put { key, .. } | Self::Delete { key } => key,
        }
    }
}

/// 扫描窗口。游标翻页时窗口保持不变，起点换成上一页的 `resume`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyWindow {
    /// 整个投影。
    All,
    /// 排序键前缀，例如某一天、某一棵子树。不含收尾的实体标识。
    Prefix(Vec<KeyComponent>),
    /// Prefix within the first ascending text component.
    TextPrefix(String),
}

/// 这一页从哪个键开始。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyBound {
    /// 包含这个键。
    Inclusive(IndexKey),
    /// 跳过这个键。翻页用上一页的 `resume`。
    Exclusive(IndexKey),
}

impl KeyBound {
    fn key(&self) -> &IndexKey {
        match self {
            Self::Inclusive(key) | Self::Exclusive(key) => key,
        }
    }
}

/// 扫描方向。这是树上的行走方向，和某个分量自己的升序降序无关。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanDir {
    /// 字节序从小到大。
    Forward,
    /// 字节序从大到小。
    Backward,
}

/// 一行投影。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjRow {
    /// 逻辑键。
    pub key: IndexKey,
    /// 覆盖索引的值。
    pub value: Vec<u8>,
}

/// 一页结果。`resume` 有值时，用同样的窗口和方向、`KeyBound::Exclusive(resume)` 取下一页。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjPage {
    /// 这一页的行，顺序就是扫描方向。
    pub rows: Vec<ProjRow>,
    /// 下一页的起点。没有更多行时是 `None`。
    pub resume: Option<IndexKey>,
}

/// 命名空间在 `projections` 映射里的键：投影身份的稳定编码。
pub(crate) fn map_key(namespace: &ProjNamespace) -> Result<Vec<u8>, StoreError> {
    Ok(namespace_prefix(namespace)?)
}

pub(crate) fn map_root(bytes: Option<Vec<u8>>) -> Result<Option<NodeHash>, StoreError> {
    match bytes {
        None => Ok(None),
        // An attached, fully built namespace can have zero rows.
        Some(bytes) if bytes.is_empty() => Ok(None),
        Some(bytes) => {
            let raw: [u8; 32] = bytes
                .as_slice()
                .try_into()
                .map_err(|_| StoreError::CorruptValue)?;
            Ok(Some(NodeHash::from_bytes(raw)))
        }
    }
}

impl View {
    /// 这个命名空间的投影树根。没写过是 `None`。
    fn proj_root(&self, namespace: &ProjNamespace) -> Result<Option<NodeHash>, StoreError> {
        let bytes = tree::get(&self.sealed_nodes(), self.record.projections, &map_key(namespace)?)?;
        map_root(bytes)
    }

    /// 取一行。没有则是 `None`。
    pub fn projection_get(
        &self,
        namespace: &ProjNamespace,
        key: &IndexKey,
    ) -> Result<Option<Vec<u8>>, StoreError> {
        let Some(root) = self.proj_root(namespace)? else {
            return Ok(None);
        };
        let store = self.sealed_nodes();
        let encoded = key.encode(namespace)?;
        Ok(tree::get(&store, Some(root), &encoded)?)
    }

    /// 按窗口扫描一页。`limit` 为 0 时返回空页。
    pub fn projection_range(
        &self,
        namespace: &ProjNamespace,
        window: &KeyWindow,
        direction: ScanDir,
        from: Option<&KeyBound>,
        limit: usize,
    ) -> Result<ProjPage, StoreError> {
        if limit == 0 {
            return Ok(ProjPage {
                rows: Vec::new(),
                resume: None,
            });
        }
        let Some(root) = self.proj_root(namespace)? else {
            return Ok(ProjPage {
                rows: Vec::new(),
                resume: None,
            });
        };
        let Some((lower, upper)) = clip(namespace, window, direction, from)? else {
            return Ok(ProjPage {
                rows: Vec::new(),
                resume: None,
            });
        };
        let store = self.sealed_nodes();
        let reverse = direction == ScanDir::Backward;
        let fetch = limit.saturating_add(1);
        let mut raw = tree::range(
            &store,
            Some(root),
            borrowed(&lower),
            borrowed(&upper),
            reverse,
            fetch,
        )?;
        let more = raw.len() > limit;
        if more {
            raw.pop();
        }
        let mut rows = Vec::with_capacity(raw.len());
        for (key_bytes, value) in raw {
            rows.push(ProjRow {
                key: decode_stored(&key_bytes, namespace)?,
                value,
            });
        }
        let resume = if more {
            rows.last().map(|row| row.key.clone())
        } else {
            None
        };
        Ok(ProjPage { rows, resume })
    }
}

/// 映射里已有的命名空间。
pub(crate) fn namespaces(
    nodes: &impl NodeSource,
    map: Option<NodeHash>,
) -> Result<BTreeSet<ProjNamespace>, StoreError> {
    let mut out = BTreeSet::new();
    for (key, _) in everything(nodes, map)? {
        let (namespace, rest) = synap_core::split_namespace(&key)?;
        if !rest.is_empty() {
            return Err(StoreError::CorruptValue);
        }
        out.insert(namespace);
    }
    Ok(out)
}

/// 把一个命名空间的行变更写进它自己的投影树，返回新树根；不碰 `projections` 映射。
///
/// 空树（新命名空间、或重建时）用 [`tree::build`] 一次建好；已有树走批量编辑，
/// 同键多次出现时后者生效（删除也算一次）。中间节点不落盘，映射由调用方统一改。
pub(crate) fn apply_rows(
    nodes: &mut impl NodeSink,
    root: Option<NodeHash>,
    namespace: &ProjNamespace,
    ops: &[ProjChange],
) -> Result<Option<NodeHash>, StoreError> {
    if ops.is_empty() {
        return Ok(root);
    }
    let mut batch = Vec::with_capacity(ops.len());
    for op in ops {
        let key = op.key().encode(namespace)?;
        match op {
            ProjChange::Put { value, .. } => batch.push((key, Some(value.clone()))),
            ProjChange::Delete { .. } => batch.push((key, None)),
        }
    }
    Ok(tree::edit_batch(nodes, root, batch)?.root)
}

/// 映射里记录一棵投影树的字节。空树也留一个空值，表示这个命名空间仍然挂着。
pub(crate) fn map_value(root: Option<NodeHash>) -> Vec<u8> {
    root.map(|root| root.as_bytes().to_vec())
        .unwrap_or_default()
}

/// 两份投影映射之间变了的行，按命名空间分组。
///
/// 通知监听者用：和驱动算出来的行无关，只看落盘的投影树前后差了什么。
pub(crate) fn changes_between(
    nodes: &impl NodeSource,
    before: Option<NodeHash>,
    after: Option<NodeHash>,
) -> Result<Vec<crate::round::NamespaceWrite>, StoreError> {
    let mut out = Vec::new();
    for change in tree::diff(nodes, before, after)? {
        let (namespace, rest) = synap_core::split_namespace(&change.key)?;
        if !rest.is_empty() {
            return Err(StoreError::CorruptValue);
        }
        let mut ops = Vec::new();
        for row in tree::diff(nodes, map_root(change.before)?, map_root(change.after)?)? {
            match (&row.before, &row.after) {
                (None, None) => {}
                (Some(_), None) => ops.push(ProjChange::Delete {
                    key: decode_stored(&row.key, &namespace)?,
                }),
                (None, Some(value)) => ops.push(ProjChange::Put {
                    key: decode_stored(&row.key, &namespace)?,
                    value: value.clone(),
                }),
                (Some(old), Some(value)) if old != value => {
                    let key = decode_stored(&row.key, &namespace)?;
                    ops.push(ProjChange::Delete { key: key.clone() });
                    ops.push(ProjChange::Put {
                        key,
                        value: value.clone(),
                    });
                }
                (Some(_), Some(_)) => {}
            }
        }
        if !ops.is_empty() {
            out.push(crate::round::NamespaceWrite { namespace, ops });
        }
    }
    Ok(out)
}

pub(crate) fn decode_stored(bytes: &[u8], namespace: &ProjNamespace) -> Result<IndexKey, StoreError> {
    let (found, key) = IndexKey::decode(bytes).map_err(|err| match err {
        CoreError::InvalidKey => StoreError::CorruptValue,
        other => StoreError::Core(other),
    })?;
    if found != *namespace {
        return Err(StoreError::CorruptValue);
    }
    Ok(key)
}

pub(crate) fn key_in_window(
    namespace: &ProjNamespace,
    window: &KeyWindow,
    key: &IndexKey,
) -> Result<bool, StoreError> {
    let (lower, upper) = window_edges(namespace, window)?;
    let encoded = key.encode(namespace)?;
    if encoded.as_slice() < lower.as_slice() {
        return Ok(false);
    }
    if let Some(upper) = upper {
        if encoded.as_slice() >= upper.as_slice() {
            return Ok(false);
        }
    }
    Ok(true)
}

/// 命名空间当前落盘的全部行。驱动算不出某个实体的旧行时，靠它撤销残留。
pub(crate) fn rows(
    nodes: &impl NodeSource,
    map: Option<NodeHash>,
    namespace: &ProjNamespace,
) -> Result<Vec<ProjRow>, StoreError> {
    let Some(root) = map_root(tree::get(nodes, map, &map_key(namespace)?)?)? else {
        return Ok(Vec::new());
    };
    let (lower, upper) = window_edges(namespace, &KeyWindow::All)?;
    let lower = Bound::Included(lower);
    let upper = match upper {
        Some(bytes) => Bound::Excluded(bytes),
        None => Bound::Unbounded,
    };
    let raw = tree::range(
        nodes,
        Some(root),
        borrowed(&lower),
        borrowed(&upper),
        false,
        usize::MAX,
    )?;
    let mut out = Vec::with_capacity(raw.len());
    for (key, value) in raw {
        out.push(ProjRow {
            key: decode_stored(&key, namespace)?,
            value,
        });
    }
    Ok(out)
}

fn window_edges(
    namespace: &ProjNamespace,
    window: &KeyWindow,
) -> Result<(Vec<u8>, Option<Vec<u8>>), CoreError> {
    let prefix = match window {
        KeyWindow::TextPrefix(text) => synap_core::encode_text_prefix(namespace, text)?,
        KeyWindow::All => namespace_prefix(namespace)?,
        KeyWindow::Prefix(parts) => encode_prefix(namespace, parts)?,
    };
    let namespace_end = exclusive_prefix_end(&namespace_prefix(namespace)?);
    let prefix_end = exclusive_prefix_end(&prefix);
    Ok((prefix, tighter(prefix_end, namespace_end)))
}

fn tighter(left: Option<Vec<u8>>, right: Option<Vec<u8>>) -> Option<Vec<u8>> {
    match (left, right) {
        (None, None) => None,
        (Some(bound), None) | (None, Some(bound)) => Some(bound),
        (Some(left), Some(right)) => Some(if left <= right { left } else { right }),
    }
}

type KeyBounds = (Bound<Vec<u8>>, Bound<Vec<u8>>);

fn clip(
    namespace: &ProjNamespace,
    window: &KeyWindow,
    direction: ScanDir,
    from: Option<&KeyBound>,
) -> Result<Option<KeyBounds>, StoreError> {
    let (lo, hi) = window_edges(namespace, window)?;
    let mut lower = Bound::Included(lo.clone());
    let mut upper = match hi.clone() {
        Some(bytes) => Bound::Excluded(bytes),
        None => Bound::Unbounded,
    };
    let Some(from) = from else {
        return Ok(Some((lower, upper)));
    };
    let key = from.key().encode(namespace)?;
    let before = key.as_slice() < lo.as_slice();
    let past = hi
        .as_ref()
        .is_some_and(|end| key.as_slice() >= end.as_slice());
    match (direction, from, before, past) {
        (ScanDir::Forward, KeyBound::Inclusive(_), true, _) => {}
        (ScanDir::Forward, KeyBound::Inclusive(_), false, true) => return Ok(None),
        (ScanDir::Forward, KeyBound::Inclusive(_), false, false) => {
            lower = Bound::Included(key);
        }
        (ScanDir::Forward, KeyBound::Exclusive(_), true, _) => {}
        (ScanDir::Forward, KeyBound::Exclusive(_), false, true) => return Ok(None),
        (ScanDir::Forward, KeyBound::Exclusive(_), false, false) => {
            lower = Bound::Excluded(key);
        }
        (ScanDir::Backward, KeyBound::Inclusive(_), true, _) => return Ok(None),
        (ScanDir::Backward, KeyBound::Inclusive(_), false, true) => {}
        (ScanDir::Backward, KeyBound::Inclusive(_), false, false) => {
            upper = Bound::Included(key);
        }
        (ScanDir::Backward, KeyBound::Exclusive(_), true, _) => return Ok(None),
        (ScanDir::Backward, KeyBound::Exclusive(_), false, true) => {}
        (ScanDir::Backward, KeyBound::Exclusive(_), false, false) => {
            upper = Bound::Excluded(key);
        }
    }
    Ok(Some((lower, upper)))
}

fn borrowed(bound: &Bound<Vec<u8>>) -> Bound<&[u8]> {
    match bound {
        Bound::Unbounded => Bound::Unbounded,
        Bound::Included(bytes) => Bound::Included(bytes.as_slice()),
        Bound::Excluded(bytes) => Bound::Excluded(bytes.as_slice()),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::commit::CommitBatch;
    use crate::roots::MAIN_ROOT;
    use crate::round::{NamespaceWrite, ProjectionDriver, World};
    use crate::testing::{block, eid, key, ns, TempDir};

    /// 每个变化的实体写一行 `key(entity, 1)`，值是它的头块数。
    struct OneRow {
        namespace: ProjNamespace,
    }

    impl ProjectionDriver for OneRow {
        fn namespaces(&self) -> BTreeSet<ProjNamespace> {
            BTreeSet::from([self.namespace.clone()])
        }

        fn plan(&self, world: &World<'_>) -> Result<Vec<NamespaceWrite>, StoreError> {
            let ops = world
                .changed()
                .iter()
                .map(|unit| ProjChange::Put {
                    key: key(unit.entity, 1),
                    value: unit.after.len().to_string().into_bytes(),
                })
                .collect();
            Ok(vec![NamespaceWrite {
                namespace: self.namespace.clone(),
                ops,
            }])
        }
    }

    #[test]
    fn put_get_and_range_round_trip() {
        let dir = TempDir::new("proj");
        let volume = dir.volume();
        let namespace = ns("notes");
        volume
            .set_driver(Some(Arc::new(OneRow {
                namespace: namespace.clone(),
            })))
            .unwrap();
        let a = eid(1);
        let report = volume
            .commit(
                MAIN_ROOT,
                None,
                CommitBatch {
                    blocks: vec![block(a, vec![], b"hello")],
                    ..CommitBatch::default()
                },
            )
            .unwrap();
        assert_eq!(report.accepted, 1);

        let view = volume.view(MAIN_ROOT).unwrap();
        assert_eq!(view.root(), report.root);
        let row = view.projection_get(&namespace, &key(a, 1)).unwrap();
        assert_eq!(row.as_deref(), Some(&b"1"[..]));

        let page = view
            .projection_range(&namespace, &KeyWindow::All, ScanDir::Forward, None, 10)
            .unwrap();
        assert_eq!(page.rows.len(), 1);
        assert_eq!(page.rows[0].key, key(a, 1));
        assert!(page.resume.is_none());

        // 没写过的命名空间是空的。
        let other = ns("other");
        assert_eq!(view.projection_get(&other, &key(a, 1)).unwrap(), None);
        let empty = view
            .projection_range(&other, &KeyWindow::All, ScanDir::Forward, None, 10)
            .unwrap();
        assert!(empty.rows.is_empty());
    }

    #[test]
    fn range_pagination_and_delete() {
        let dir = TempDir::new("proj");
        let volume = dir.volume();
        let namespace = ns("notes");
        volume
            .set_driver(Some(Arc::new(OneRow {
                namespace: namespace.clone(),
            })))
            .unwrap();
        let blocks = (1..=3).map(|n| block(eid(n), vec![], b"x")).collect();
        volume
            .commit(MAIN_ROOT, None, CommitBatch { blocks, ..CommitBatch::default() })
            .unwrap();

        let view = volume.view(MAIN_ROOT).unwrap();
        let first = view
            .projection_range(&namespace, &KeyWindow::All, ScanDir::Forward, None, 2)
            .unwrap();
        assert_eq!(first.rows.len(), 2);
        let resume = first.resume.clone().expect("must have next page");
        let second = view
            .projection_range(
                &namespace,
                &KeyWindow::All,
                ScanDir::Forward,
                Some(&KeyBound::Exclusive(resume)),
                2,
            )
            .unwrap();
        assert_eq!(second.rows.len(), 1);
        assert!(second.resume.is_none());

        // 反向扫，顺序和正向相反。
        let back = view
            .projection_range(&namespace, &KeyWindow::All, ScanDir::Backward, None, 10)
            .unwrap();
        assert_eq!(back.rows.len(), 3);
        assert_eq!(back.rows[0].key, second.rows[0].key);
        assert_eq!(back.rows[2].key, first.rows[0].key);

        // 删掉中间一行：换个只做删除的驱动，走一次空提交。
        struct Deleter {
            namespace: ProjNamespace,
            key: IndexKey,
        }
        impl ProjectionDriver for Deleter {
            fn namespaces(&self) -> BTreeSet<ProjNamespace> {
                BTreeSet::from([self.namespace.clone()])
            }

            fn plan(&self, _: &World<'_>) -> Result<Vec<NamespaceWrite>, StoreError> {
                Ok(vec![NamespaceWrite {
                    namespace: self.namespace.clone(),
                    ops: vec![ProjChange::Delete {
                        key: self.key.clone(),
                    }],
                }])
            }
        }
        volume
            .set_driver(Some(Arc::new(Deleter {
                namespace: namespace.clone(),
                key: key(eid(2), 1),
            })))
            .unwrap();
        volume.commit(MAIN_ROOT, None, CommitBatch::default()).unwrap();
        let view = volume.view(MAIN_ROOT).unwrap();
        assert_eq!(view.projection_get(&namespace, &key(eid(2), 1)).unwrap(), None);
        let page = view
            .projection_range(&namespace, &KeyWindow::All, ScanDir::Forward, None, 10)
            .unwrap();
        assert_eq!(page.rows.len(), 2);
    }

    #[test]
    fn namespaces_the_driver_no_longer_keeps_are_detached() {
        let dir = TempDir::new("proj");
        let volume = dir.volume();
        let old = ns("notes-v1");
        volume
            .set_driver(Some(Arc::new(OneRow { namespace: old.clone() })))
            .unwrap();
        let a = eid(1);
        let blocks = vec![block(a, vec![], b"x")];
        volume
            .commit(MAIN_ROOT, None, CommitBatch { blocks, ..CommitBatch::default() })
            .unwrap();
        assert!(volume.view(MAIN_ROOT).unwrap().projection_get(&old, &key(a, 1)).unwrap().is_some());

        // 定义变了：驱动换成新的命名空间。旧树从根上摘掉，新树按全量建。
        struct Rebuild {
            namespace: ProjNamespace,
        }
        impl ProjectionDriver for Rebuild {
            fn namespaces(&self) -> BTreeSet<ProjNamespace> {
                BTreeSet::from([self.namespace.clone()])
            }

            fn plan(&self, world: &World<'_>) -> Result<Vec<NamespaceWrite>, StoreError> {
                assert!(!world.has(&self.namespace));
                let ops = world
                    .all()?
                    .into_iter()
                    .map(|state| ProjChange::Put {
                        key: key(state.entity, 2),
                        value: Vec::new(),
                    })
                    .collect();
                Ok(vec![NamespaceWrite {
                    namespace: self.namespace.clone(),
                    ops,
                }])
            }
        }
        let new = ns("notes-v2");
        volume
            .set_driver(Some(Arc::new(Rebuild { namespace: new.clone() })))
            .unwrap();
        volume.commit(MAIN_ROOT, None, CommitBatch::default()).unwrap();
        let view = volume.view(MAIN_ROOT).unwrap();
        assert_eq!(view.projection_get(&old, &key(a, 1)).unwrap(), None);
        assert!(view.projection_get(&new, &key(a, 2)).unwrap().is_some());
        let left = namespaces(&view.sealed_nodes(), view.record().projections).unwrap();
        assert_eq!(left, BTreeSet::from([new]));
    }

    #[test]
    fn the_driver_reads_the_rows_already_indexed() {
        let dir = TempDir::new("proj-rows");
        let volume = dir.volume();
        let namespace = ns("notes");
        volume
            .set_driver(Some(Arc::new(OneRow {
                namespace: namespace.clone(),
            })))
            .unwrap();
        let a = eid(1);
        volume
            .commit(
                MAIN_ROOT,
                None,
                CommitBatch {
                    blocks: vec![block(a, vec![], b"x")],
                    ..CommitBatch::default()
                },
            )
            .unwrap();

        // 第二个驱动先读命名空间里已有的行，再把它们删掉、写一条新行。
        struct Reconcile {
            namespace: ProjNamespace,
        }
        impl ProjectionDriver for Reconcile {
            fn namespaces(&self) -> BTreeSet<ProjNamespace> {
                BTreeSet::from([self.namespace.clone()])
            }

            fn plan(&self, world: &World<'_>) -> Result<Vec<NamespaceWrite>, StoreError> {
                let mut ops: Vec<ProjChange> = world
                    .rows(&self.namespace)?
                    .into_iter()
                    .map(|row| ProjChange::Delete { key: row.key })
                    .collect();
                ops.push(ProjChange::Put {
                    key: key(eid(2), 1),
                    value: b"2".to_vec(),
                });
                Ok(vec![NamespaceWrite {
                    namespace: self.namespace.clone(),
                    ops,
                }])
            }
        }
        volume
            .set_driver(Some(Arc::new(Reconcile {
                namespace: namespace.clone(),
            })))
            .unwrap();
        volume
            .commit(
                MAIN_ROOT,
                None,
                CommitBatch::of_blocks(vec![block(eid(2), vec![], b"y")]),
            )
            .unwrap();

        let view = volume.view(MAIN_ROOT).unwrap();
        assert_eq!(view.projection_get(&namespace, &key(a, 1)).unwrap(), None);
        assert_eq!(
            view.projection_get(&namespace, &key(eid(2), 1))
                .unwrap()
                .as_deref(),
            Some(&b"2"[..])
        );

        // 没建过的命名空间读出来是空的，不是错误。
        assert!(rows(&view.sealed_nodes(), view.record().projections, &ns("other"))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn a_failing_plan_leaves_the_root_entity_and_index_where_they_were() {
        let dir = TempDir::new("proj-reject");
        let volume = dir.volume();
        let namespace = ns("notes");
        volume
            .set_driver(Some(Arc::new(OneRow {
                namespace: namespace.clone(),
            })))
            .unwrap();
        let a = eid(1);
        let first = volume
            .commit(
                MAIN_ROOT,
                None,
                CommitBatch::of_blocks(vec![block(a, vec![], b"x")]),
            )
            .unwrap();

        // 驱动算不出行就整体回滚：新实体、新块、索引都不前进。
        struct Failing;
        impl ProjectionDriver for Failing {
            fn namespaces(&self) -> BTreeSet<ProjNamespace> {
                BTreeSet::new()
            }

            fn plan(&self, _: &World<'_>) -> Result<Vec<NamespaceWrite>, StoreError> {
                Err(StoreError::Worker("cannot plan".into()))
            }
        }
        volume.set_driver(Some(Arc::new(Failing))).unwrap();
        let b = eid(2);
        assert!(volume
            .commit(
                MAIN_ROOT,
                None,
                CommitBatch::of_blocks(vec![block(b, vec![], b"y")]),
            )
            .is_err());

        let view = volume.view(MAIN_ROOT).unwrap();
        assert_eq!(view.root(), first.root);
        assert!(view.heads(&b).unwrap().is_empty(), "the new entity must not land");
        assert_eq!(
            view.projection_get(&namespace, &key(a, 1))
                .unwrap()
                .as_deref(),
            Some(&b"1"[..])
        );
        assert_eq!(view.projection_get(&namespace, &key(b, 1)).unwrap(), None);
    }

    /// 同一键在一批里出现多次：后者生效，删除也算；新树和已有树都一样。
    #[test]
    fn duplicate_row_ops_use_the_last_one() {
        struct Dups {
            namespace: ProjNamespace,
            incremental: bool,
        }

        impl ProjectionDriver for Dups {
            fn namespaces(&self) -> BTreeSet<ProjNamespace> {
                BTreeSet::from([self.namespace.clone()])
            }

            fn plan(&self, _: &World<'_>) -> Result<Vec<NamespaceWrite>, StoreError> {
                let ops = if self.incremental {
                    vec![
                        ProjChange::Put {
                            key: key(eid(1), 1),
                            value: b"third".to_vec(),
                        },
                        ProjChange::Delete {
                            key: key(eid(1), 1),
                        },
                        ProjChange::Put {
                            key: key(eid(1), 1),
                            value: b"fourth".to_vec(),
                        },
                    ]
                } else {
                    vec![
                        ProjChange::Put {
                            key: key(eid(1), 1),
                            value: b"first".to_vec(),
                        },
                        ProjChange::Put {
                            key: key(eid(1), 1),
                            value: b"second".to_vec(),
                        },
                        ProjChange::Put {
                            key: key(eid(2), 1),
                            value: b"gone".to_vec(),
                        },
                        ProjChange::Delete {
                            key: key(eid(2), 1),
                        },
                    ]
                };
                Ok(vec![NamespaceWrite {
                    namespace: self.namespace.clone(),
                    ops,
                }])
            }
        }

        let dir = TempDir::new("proj-dups");
        let volume = dir.volume();
        let namespace = ns("notes");
        volume
            .set_driver(Some(Arc::new(Dups {
                namespace: namespace.clone(),
                incremental: false,
            })))
            .unwrap();
        volume
            .commit(
                MAIN_ROOT,
                None,
                CommitBatch::of_blocks(vec![block(eid(1), vec![], b"x")]),
            )
            .unwrap();
        let view = volume.view(MAIN_ROOT).unwrap();
        assert_eq!(
            view.projection_get(&namespace, &key(eid(1), 1))
                .unwrap()
                .as_deref(),
            Some(&b"second"[..])
        );
        assert_eq!(
            view.projection_get(&namespace, &key(eid(2), 1)).unwrap(),
            None
        );

        // 已有树上的重复键同样后者生效。
        volume
            .set_driver(Some(Arc::new(Dups {
                namespace: namespace.clone(),
                incremental: true,
            })))
            .unwrap();
        volume
            .commit(MAIN_ROOT, None, CommitBatch::default())
            .unwrap();
        let view = volume.view(MAIN_ROOT).unwrap();
        assert_eq!(
            view.projection_get(&namespace, &key(eid(1), 1))
                .unwrap()
                .as_deref(),
            Some(&b"fourth"[..])
        );
        assert_eq!(
            view.projection_get(&namespace, &key(eid(2), 1)).unwrap(),
            None
        );
    }
}
