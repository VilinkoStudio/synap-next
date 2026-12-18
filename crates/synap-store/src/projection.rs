//! 投影索引的读写。每棵投影是 `roots` 里 `projections` 映射下的一棵独立有序树。
//!
//! 一次提交里多个命名空间的变更和根一起落盘，见 [`crate::round`]。值是覆盖索引，
//! 范围扫描按键返回，不回读块。

use std::ops::Bound;

use synap_core::{
    encode_prefix, exclusive_prefix_end, namespace_prefix, tree, CoreError, Direction, IndexKey,
    KeyComponent, KeyScalar, NodeHash, ProjNamespace,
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
    /// First ascending integer component in `[start, end)`, optionally also
    /// constrained to a key `prefix`. Intersections with non-integer keys are empty.
    Range {
        /// Additional key prefix, empty for the whole projection.
        prefix: Vec<KeyComponent>,
        /// Inclusive lower bound of the first ascending integer component.
        start: i64,
        /// Exclusive upper bound of the first ascending integer component.
        end: i64,
    },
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
        namespace_root(&self.sealed_nodes(), self.record.projections, namespace)
    }

    /// 取一行。没有则是 `None`。
    pub fn projection_get(
        &self,
        namespace: &ProjNamespace,
        key: &IndexKey,
    ) -> Result<Option<Vec<u8>>, StoreError> {
        row(
            &self.sealed_nodes(),
            self.record.projections,
            namespace,
            key,
        )
    }

    /// Whether this root records the namespace, including an attached empty tree.
    pub fn projection_exists(&self, namespace: &ProjNamespace) -> Result<bool, StoreError> {
        Ok(tree::get(
            &self.sealed_nodes(),
            self.record.projections,
            &map_key(namespace)?,
        )?
        .is_some())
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
        let want = limit.saturating_add(1);
        let mut lower = lower;
        let mut upper = upper;
        let mut rows = Vec::new();
        loop {
            let remaining = want - rows.len();
            let raw = tree::range(
                &store,
                Some(root),
                borrowed(&lower),
                borrowed(&upper),
                reverse,
                remaining,
            )?;
            let mut last_raw = None;
            for (index, (key_bytes, value)) in raw.into_iter().enumerate() {
                let key = decode_stored(&key_bytes, namespace)?;
                if key_matches_window(window, &key) {
                    rows.push(ProjRow { key, value });
                }
                // Only a full scan with false positives needs another seek.
                if index + 1 == remaining && rows.len() < want {
                    last_raw = Some(key_bytes);
                }
            }
            let Some(last) = last_raw else {
                break;
            };
            if reverse {
                upper = Bound::Excluded(last);
            } else {
                lower = Bound::Excluded(last);
            }
        }
        let more = rows.len() > limit;
        if more {
            rows.pop();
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
            // 和直接提交一样，同键换覆盖值是一次 Put，不是删除后重新加入。
            let key = decode_stored(&row.key, &namespace)?;
            ops.push(match row.after {
                Some(value) => ProjChange::Put { key, value },
                None => ProjChange::Delete { key },
            });
        }
        if !ops.is_empty() {
            out.push(crate::round::NamespaceWrite { namespace, ops });
        }
    }
    Ok(out)
}

pub(crate) fn decode_stored(
    bytes: &[u8],
    namespace: &ProjNamespace,
) -> Result<IndexKey, StoreError> {
    let (found, key) = IndexKey::decode(bytes).map_err(|err| match err {
        CoreError::InvalidKey => StoreError::CorruptValue,
        other => StoreError::Core(other),
    })?;
    if found != *namespace {
        return Err(StoreError::CorruptValue);
    }
    Ok(key)
}

fn key_matches_window(window: &KeyWindow, key: &IndexKey) -> bool {
    let KeyWindow::Range { prefix, start, end } = window else {
        return true;
    };
    if !key.parts.starts_with(prefix) {
        return false;
    }
    let Some(first) = key.parts.first() else {
        return false;
    };
    if first.direction != Direction::Ascending {
        return false;
    }
    match &first.scalar {
        KeyScalar::Int(value) => *start <= *value && *value < *end,
        _ => false,
    }
}

pub(crate) fn key_in_window(
    namespace: &ProjNamespace,
    window: &KeyWindow,
    key: &IndexKey,
) -> Result<bool, StoreError> {
    if !key_matches_window(window, key) {
        return Ok(false);
    }
    let (lower, upper) = window_edges(namespace, window)?;
    if upper.as_ref().is_some_and(|end| end <= &lower) {
        return Ok(false);
    }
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

/// 某一版投影映射上的读接口。[`crate::round::World`] 在 `plan` 期间拿着旧根的这一版。
pub(crate) trait IndexRead {
    /// 这个命名空间的全部行。
    fn rows(&self, namespace: &ProjNamespace) -> Result<Vec<ProjRow>, StoreError>;
    /// 点查一行。
    fn row(&self, namespace: &ProjNamespace, key: &IndexKey)
        -> Result<Option<Vec<u8>>, StoreError>;
    /// 排序键前缀，最多 `limit` 行。
    fn prefix(
        &self,
        namespace: &ProjNamespace,
        prefix: &[KeyComponent],
        limit: usize,
    ) -> Result<Vec<ProjRow>, StoreError>;
}

/// `projections` 映射里一棵已经落盘的投影。
pub(crate) struct IndexSnapshot<'a, S> {
    /// 节点源。
    pub(crate) nodes: &'a S,
    /// 投影映射的根。
    pub(crate) map: Option<NodeHash>,
}

impl<S: NodeSource> IndexRead for IndexSnapshot<'_, S> {
    fn rows(&self, namespace: &ProjNamespace) -> Result<Vec<ProjRow>, StoreError> {
        crate::projection::rows(self.nodes, self.map, namespace)
    }

    fn row(
        &self,
        namespace: &ProjNamespace,
        key: &IndexKey,
    ) -> Result<Option<Vec<u8>>, StoreError> {
        crate::projection::row(self.nodes, self.map, namespace, key)
    }

    fn prefix(
        &self,
        namespace: &ProjNamespace,
        prefix: &[KeyComponent],
        limit: usize,
    ) -> Result<Vec<ProjRow>, StoreError> {
        crate::projection::prefix(self.nodes, self.map, namespace, prefix, limit)
    }
}

fn namespace_root(
    nodes: &impl NodeSource,
    map: Option<NodeHash>,
    namespace: &ProjNamespace,
) -> Result<Option<NodeHash>, StoreError> {
    map_root(tree::get(nodes, map, &map_key(namespace)?)?)
}

/// 投影树上的一行。命名空间没有树时是 `None`。
pub(crate) fn row(
    nodes: &impl NodeSource,
    map: Option<NodeHash>,
    namespace: &ProjNamespace,
    key: &IndexKey,
) -> Result<Option<Vec<u8>>, StoreError> {
    let Some(root) = namespace_root(nodes, map, namespace)? else {
        return Ok(None);
    };
    Ok(tree::get(nodes, Some(root), &key.encode(namespace)?)?)
}

/// 排序键以 `parts` 的完整分量开头的行，最多 `limit` 条，按编码升序。
///
/// 扫描停在这段前缀的排他上界，不扫整棵命名空间。分量更短、实体标识的字节
/// 刚好落进同一字节范围的行，解码后丢掉。`limit` 为 0，或命名空间没有树，返回空。
pub(crate) fn prefix(
    nodes: &impl NodeSource,
    map: Option<NodeHash>,
    namespace: &ProjNamespace,
    parts: &[KeyComponent],
    limit: usize,
) -> Result<Vec<ProjRow>, StoreError> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let Some(root) = namespace_root(nodes, map, namespace)? else {
        return Ok(Vec::new());
    };
    let (start, end) = clip_to_namespace(namespace, encode_prefix(namespace, parts)?)?;
    let upper = match end {
        Some(bytes) => Bound::Excluded(bytes),
        None => Bound::Unbounded,
    };
    let mut lower = Bound::Included(start);
    let mut out = Vec::new();
    while out.len() < limit {
        let need = limit - out.len();
        let batch = tree::range(
            nodes,
            Some(root),
            borrowed(&lower),
            borrowed(&upper),
            false,
            need,
        )?;
        let scanned = batch.len();
        for (encoded, value) in batch {
            let key = decode_stored(&encoded, namespace)?;
            if key.parts.starts_with(parts) {
                out.push(ProjRow { key, value });
            }
            lower = Bound::Excluded(encoded);
        }
        if scanned < need {
            break;
        }
    }
    Ok(out)
}

/// 命名空间当前落盘的全部行。驱动算不出某个实体的旧行时，靠它撤销残留。
pub(crate) fn rows(
    nodes: &impl NodeSource,
    map: Option<NodeHash>,
    namespace: &ProjNamespace,
) -> Result<Vec<ProjRow>, StoreError> {
    prefix(nodes, map, namespace, &[], usize::MAX)
}

fn window_edges(
    namespace: &ProjNamespace,
    window: &KeyWindow,
) -> Result<(Vec<u8>, Option<Vec<u8>>), CoreError> {
    match window {
        KeyWindow::TextPrefix(text) => {
            clip_to_namespace(namespace, synap_core::encode_text_prefix(namespace, text)?)
        }
        KeyWindow::All => clip_to_namespace(namespace, namespace_prefix(namespace)?),
        KeyWindow::Prefix(parts) => clip_to_namespace(namespace, encode_prefix(namespace, parts)?),
        KeyWindow::Range { prefix, start, end } => {
            let lower = encode_prefix(namespace, &[KeyComponent::asc(KeyScalar::Int(*start))])?;
            let upper = encode_prefix(namespace, &[KeyComponent::asc(KeyScalar::Int(*end))])?;
            if prefix.is_empty() {
                return Ok((lower, Some(upper)));
            }
            let base = encode_prefix(namespace, prefix)?;
            let end = tighter(exclusive_prefix_end(&base), Some(upper));
            Ok((base.max(lower), end))
        }
    }
}

fn clip_to_namespace(
    namespace: &ProjNamespace,
    prefix: Vec<u8>,
) -> Result<(Vec<u8>, Option<Vec<u8>>), CoreError> {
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
    if hi.as_ref().is_some_and(|end| end <= &lo) {
        return Ok(None);
    }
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
            .commit(
                MAIN_ROOT,
                None,
                CommitBatch {
                    blocks,
                    ..CommitBatch::default()
                },
            )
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
        volume
            .commit(MAIN_ROOT, None, CommitBatch::default())
            .unwrap();
        let view = volume.view(MAIN_ROOT).unwrap();
        assert_eq!(
            view.projection_get(&namespace, &key(eid(2), 1)).unwrap(),
            None
        );
        let page = view
            .projection_range(&namespace, &KeyWindow::All, ScanDir::Forward, None, 10)
            .unwrap();
        assert_eq!(page.rows.len(), 2);
    }

    #[test]
    fn range_window_bounds_first_ascending_integer_and_paginates() {
        struct SeedRows {
            namespace: ProjNamespace,
            rows: Vec<(IndexKey, Vec<u8>)>,
        }

        impl ProjectionDriver for SeedRows {
            fn namespaces(&self) -> BTreeSet<ProjNamespace> {
                BTreeSet::from([self.namespace.clone()])
            }

            fn plan(&self, _: &World<'_>) -> Result<Vec<NamespaceWrite>, StoreError> {
                let ops = self
                    .rows
                    .iter()
                    .map(|(key, value)| ProjChange::Put {
                        key: key.clone(),
                        value: value.clone(),
                    })
                    .collect();
                Ok(vec![NamespaceWrite {
                    namespace: self.namespace.clone(),
                    ops,
                }])
            }
        }

        let dir = TempDir::new("proj-int-range");
        let volume = dir.volume();
        let namespace = ns("notes");
        let row = |key: IndexKey, value: &[u8]| (key, value.to_vec());
        // Empty-parts key whose entity bytes start like an ascending Int
        // component for 0x70_0080; it must not be mistaken for a range row.
        let mut decoy_bytes = [0u8; 16];
        decoy_bytes[0] = 0x03;
        decoy_bytes[1] = 0x80;
        decoy_bytes[6] = 0x70;
        decoy_bytes[8] = 0x80;
        decoy_bytes[15] = 9;
        let decoy = synap_core::EntityId::try_from_bytes(decoy_bytes).unwrap();
        let rows = vec![
            row(key(eid(1), -5), b"-5"),
            row(key(eid(2), -1), b"-1"),
            row(key(eid(3), 0), b"0"),
            row(key(eid(4), 1), b"1"),
            row(key(eid(5), 2), b"2"),
            row(key(eid(6), 3), b"3"),
            row(
                IndexKey::new(vec![KeyComponent::desc(KeyScalar::Int(1))], eid(7)),
                b"desc",
            ),
            row(
                IndexKey::new(vec![KeyComponent::asc(KeyScalar::Text("1".into()))], eid(8)),
                b"text",
            ),
            row(IndexKey::new(Vec::new(), decoy), b"decoy-int"),
        ];
        volume
            .set_driver(Some(Arc::new(SeedRows {
                namespace: namespace.clone(),
                rows,
            })))
            .unwrap();
        volume
            .commit(MAIN_ROOT, None, CommitBatch::default())
            .unwrap();
        let view = volume.view(MAIN_ROOT).unwrap();
        let window = |prefix: Vec<KeyComponent>, start: i64, end: i64| KeyWindow::Range {
            prefix,
            start,
            end,
        };

        let all = view
            .projection_range(
                &namespace,
                &window(vec![], -1, 3),
                ScanDir::Forward,
                None,
                10,
            )
            .unwrap();
        assert_eq!(
            values(&all.rows),
            [&b"-1"[..], &b"0"[..], &b"1"[..], &b"2"[..]]
        );
        assert!(all.resume.is_none());

        let back = view
            .projection_range(
                &namespace,
                &window(vec![], -1, 3),
                ScanDir::Backward,
                None,
                10,
            )
            .unwrap();
        assert_eq!(
            values(&back.rows),
            [&b"2"[..], &b"1"[..], &b"0"[..], &b"-1"[..]]
        );

        // Range applies before page pagination, forward and backward; cursors
        // are still the ordinary full keys returned in rows.
        let first = view
            .projection_range(
                &namespace,
                &window(vec![], -1, 3),
                ScanDir::Forward,
                None,
                2,
            )
            .unwrap();
        assert_eq!(values(&first.rows), [&b"-1"[..], &b"0"[..]]);
        let resume = first.resume.clone().expect("more rows in range");
        let second = view
            .projection_range(
                &namespace,
                &window(vec![], -1, 3),
                ScanDir::Forward,
                Some(&KeyBound::Exclusive(resume)),
                2,
            )
            .unwrap();
        assert_eq!(values(&second.rows), [&b"1"[..], &b"2"[..]]);
        assert!(second.resume.is_none());

        let first_back = view
            .projection_range(
                &namespace,
                &window(vec![], -1, 3),
                ScanDir::Backward,
                None,
                2,
            )
            .unwrap();
        assert_eq!(values(&first_back.rows), [&b"2"[..], &b"1"[..]]);
        let resume = first_back.resume.clone().expect("more backward rows");
        let second_back = view
            .projection_range(
                &namespace,
                &window(vec![], -1, 3),
                ScanDir::Backward,
                Some(&KeyBound::Exclusive(resume)),
                2,
            )
            .unwrap();
        assert_eq!(values(&second_back.rows), [&b"0"[..], &b"-1"[..]]);
        assert!(second_back.resume.is_none());

        // Prefix intersects with the range; a disjoint prefix is empty.
        let narrowed = view
            .projection_range(
                &namespace,
                &window(vec![KeyComponent::asc(KeyScalar::Int(1))], -1, 3),
                ScanDir::Forward,
                None,
                10,
            )
            .unwrap();
        assert_eq!(values(&narrowed.rows), [&b"1"[..]]);
        let disjoint = view
            .projection_range(
                &namespace,
                &window(vec![KeyComponent::asc(KeyScalar::Text("x".into()))], -1, 3),
                ScanDir::Forward,
                None,
                10,
            )
            .unwrap();
        assert!(disjoint.rows.is_empty());
        let decoy_only = view
            .projection_range(
                &namespace,
                &window(vec![], 0x70_0080, 0x70_0081),
                ScanDir::Forward,
                None,
                10,
            )
            .unwrap();
        assert!(
            decoy_only.rows.is_empty(),
            "empty-parts key must not impersonate an integer range row"
        );
        // Empty/inverted bounds are empty pages, not errors or whole-tree scans.
        for (start, end) in [(2, 2), (3, 1)] {
            let empty = view
                .projection_range(
                    &namespace,
                    &window(vec![], start, end),
                    ScanDir::Forward,
                    None,
                    10,
                )
                .unwrap();
            assert!(empty.rows.is_empty(), "{start}..{end}");
        }
    }

    #[test]
    fn namespaces_the_driver_no_longer_keeps_are_detached() {
        let dir = TempDir::new("proj");
        let volume = dir.volume();
        let old = ns("notes-v1");
        volume
            .set_driver(Some(Arc::new(OneRow {
                namespace: old.clone(),
            })))
            .unwrap();
        let a = eid(1);
        let blocks = vec![block(a, vec![], b"x")];
        volume
            .commit(
                MAIN_ROOT,
                None,
                CommitBatch {
                    blocks,
                    ..CommitBatch::default()
                },
            )
            .unwrap();
        assert!(volume
            .view(MAIN_ROOT)
            .unwrap()
            .projection_get(&old, &key(a, 1))
            .unwrap()
            .is_some());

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
            .set_driver(Some(Arc::new(Rebuild {
                namespace: new.clone(),
            })))
            .unwrap();
        volume
            .commit(MAIN_ROOT, None, CommitBatch::default())
            .unwrap();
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
        assert!(rows(
            &view.sealed_nodes(),
            view.record().projections,
            &ns("other")
        )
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
        assert!(
            view.heads(&b).unwrap().is_empty(),
            "the new entity must not land"
        );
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

    fn marked(head: &[u8], mark: u8) -> synap_core::EntityId {
        let mut bytes = [0u8; 16];
        bytes[..head.len()].copy_from_slice(head);
        bytes[6] = 0x70;
        bytes[8] = 0x80;
        bytes[15] = mark;
        synap_core::EntityId::try_from_bytes(bytes).unwrap()
    }

    fn part(scalar: synap_core::KeyScalar) -> KeyComponent {
        KeyComponent::asc(scalar)
    }

    fn values(rows: &[ProjRow]) -> Vec<&[u8]> {
        rows.iter().map(|row| row.value.as_slice()).collect()
    }

    /// 点查是整键；前缀只认完整排序分量。实体标识即使接上同一段字节也不算命中。
    #[test]
    fn point_and_prefix_skip_entity_suffix_and_rebuild_is_empty() {
        use synap_core::KeyScalar;

        let namespace = ns("notes");
        let decoy_null = IndexKey::new(vec![], marked(&[0x01], 1));
        let null_more = IndexKey::new(
            vec![part(KeyScalar::Null), part(KeyScalar::Text(String::new()))],
            marked(&[0x00], 2),
        );
        let null_a = IndexKey::new(vec![part(KeyScalar::Null)], marked(&[0xFF], 3));
        let null_b = IndexKey::new(vec![part(KeyScalar::Null)], marked(&[0xFF], 4));
        let decoy_text = IndexKey::new(vec![], marked(&[0x04, 0x00, 0x00], 5));
        let empty_more = IndexKey::new(
            vec![
                part(KeyScalar::Text(String::new())),
                part(KeyScalar::Bytes(vec![0xFF])),
            ],
            marked(&[0x10], 6),
        );
        let empty_text = IndexKey::new(
            vec![part(KeyScalar::Text(String::new()))],
            marked(&[0xFF], 7),
        );
        let text_a = IndexKey::new(vec![part(KeyScalar::Text("a".into()))], marked(&[0x20], 8));
        let text_ab = IndexKey::new(vec![part(KeyScalar::Text("ab".into()))], marked(&[0x20], 9));
        let text_nul = IndexKey::new(
            vec![part(KeyScalar::Text("a\0".into()))],
            marked(&[0x20], 10),
        );
        let decoy_bytes = IndexKey::new(vec![], marked(&[0x05, 0x00, 0x00], 11));
        let bytes_empty = IndexKey::new(vec![part(KeyScalar::Bytes(vec![]))], marked(&[0xFF], 12));
        let bytes_zero = IndexKey::new(
            vec![part(KeyScalar::Bytes(vec![0x00]))],
            marked(&[0x30], 13),
        );
        let bytes_long = IndexKey::new(
            vec![part(KeyScalar::Bytes(vec![0x00, 0xFF, 0x00]))],
            marked(&[0x30], 14),
        );
        let seeded = [
            (decoy_null.clone(), b"decoy-null".as_slice()),
            (null_more.clone(), b"null-more".as_slice()),
            (null_a.clone(), b"null-a".as_slice()),
            (null_b.clone(), b"null-b".as_slice()),
            (decoy_text.clone(), b"decoy-text".as_slice()),
            (empty_more.clone(), b"empty-more".as_slice()),
            (empty_text.clone(), b"empty".as_slice()),
            (text_a.clone(), b"a".as_slice()),
            (text_ab.clone(), b"ab".as_slice()),
            (text_nul.clone(), b"a-nul".as_slice()),
            (decoy_bytes.clone(), b"decoy-bytes".as_slice()),
            (bytes_empty.clone(), b"bempty".as_slice()),
            (bytes_zero.clone(), b"b0".as_slice()),
            (bytes_long.clone(), b"b0ff0".as_slice()),
        ];

        struct Seed {
            namespace: ProjNamespace,
            rows: Vec<(IndexKey, Vec<u8>)>,
        }

        impl ProjectionDriver for Seed {
            fn namespaces(&self) -> BTreeSet<ProjNamespace> {
                BTreeSet::from([self.namespace.clone()])
            }

            fn plan(&self, _: &World<'_>) -> Result<Vec<NamespaceWrite>, StoreError> {
                let ops = self
                    .rows
                    .iter()
                    .map(|(key, value)| ProjChange::Put {
                        key: key.clone(),
                        value: value.clone(),
                    })
                    .collect();
                Ok(vec![NamespaceWrite {
                    namespace: self.namespace.clone(),
                    ops,
                }])
            }
        }

        struct Read {
            namespace: ProjNamespace,
            null_a: IndexKey,
            text_ab: IndexKey,
            decoy_null: IndexKey,
            count: usize,
        }

        impl ProjectionDriver for Read {
            fn namespaces(&self) -> BTreeSet<ProjNamespace> {
                BTreeSet::from([self.namespace.clone()])
            }

            fn plan(&self, world: &World<'_>) -> Result<Vec<NamespaceWrite>, StoreError> {
                let current = &self.namespace;
                let nulls = world.prefix(current, &[part(KeyScalar::Null)], 10)?;
                assert_eq!(
                    values(&nulls),
                    [&b"null-more"[..], &b"null-a"[..], &b"null-b"[..]]
                );
                assert_eq!(
                    values(&world.prefix(current, &[part(KeyScalar::Null)], 1)?),
                    [&b"null-more"[..]]
                );
                let text = part(KeyScalar::Text(String::new()));
                assert_eq!(
                    values(&world.prefix(current, &[text], 10)?),
                    [&b"empty-more"[..], &b"empty"[..]]
                );
                assert_eq!(
                    values(&world.prefix(current, &[part(KeyScalar::Text("a".into()))], 10)?),
                    [&b"a"[..]]
                );
                assert_eq!(
                    values(&world.prefix(current, &[part(KeyScalar::Text("a\0".into()))], 10)?),
                    [&b"a-nul"[..]]
                );
                assert_eq!(
                    values(&world.prefix(current, &[part(KeyScalar::Text("ab".into()))], 10)?),
                    [&b"ab"[..]]
                );
                assert_eq!(
                    values(&world.prefix(current, &[part(KeyScalar::Bytes(vec![]))], 10)?),
                    [&b"bempty"[..]]
                );
                assert_eq!(
                    values(&world.prefix(current, &[part(KeyScalar::Bytes(vec![0x00]))], 10)?),
                    [&b"b0"[..]]
                );
                assert_eq!(
                    values(&world.prefix(
                        current,
                        &[part(KeyScalar::Bytes(vec![0x00, 0xFF, 0x00]))],
                        10
                    )?),
                    [&b"b0ff0"[..]]
                );
                assert!(world
                    .prefix(current, &[part(KeyScalar::Bytes(vec![0x00, 0xFF]))], 10)?
                    .is_empty());
                assert!(world
                    .prefix(current, &[KeyComponent::desc(KeyScalar::Null)], 10)?
                    .is_empty());
                let all = world.prefix(current, &[], self.count)?;
                assert_eq!(all.len(), self.count);
                let first_two = world.prefix(current, &[], 2)?;
                assert_eq!(first_two.as_slice(), &all[..2]);
                assert!(world.prefix(current, &[], 0)?.is_empty());
                assert_eq!(
                    world.row(current, &self.decoy_null)?.as_deref(),
                    Some(&b"decoy-null"[..])
                );
                assert_eq!(
                    world.row(current, &self.null_a)?.as_deref(),
                    Some(&b"null-a"[..])
                );
                assert_eq!(
                    world.row(current, &self.text_ab)?.as_deref(),
                    Some(&b"ab"[..])
                );
                let missed = IndexKey::new(vec![part(KeyScalar::Null)], marked(&[0xFF], 9));
                assert_eq!(world.row(current, &missed)?, None);
                let absent = ns("absent");
                assert_eq!(world.row(&absent, &self.null_a)?, None);
                assert!(world.prefix(&absent, &[], 5)?.is_empty());
                Ok(vec![])
            }
        }

        let dir = TempDir::new("proj-prefix");
        let volume = dir.volume();
        volume
            .set_driver(Some(Arc::new(Seed {
                namespace: namespace.clone(),
                rows: seeded
                    .iter()
                    .map(|(key, value)| ((*key).clone(), value.to_vec()))
                    .collect(),
            })))
            .unwrap();
        volume
            .commit(MAIN_ROOT, None, CommitBatch::default())
            .unwrap();

        volume
            .set_driver(Some(Arc::new(Read {
                namespace: namespace.clone(),
                null_a: null_a.clone(),
                text_ab,
                decoy_null,
                count: seeded.len(),
            })))
            .unwrap();
        volume
            .commit(MAIN_ROOT, None, CommitBatch::default())
            .unwrap();

        struct Rebuild {
            namespace: ProjNamespace,
            key: IndexKey,
            count: usize,
        }

        impl ProjectionDriver for Rebuild {
            fn namespaces(&self) -> BTreeSet<ProjNamespace> {
                BTreeSet::from([self.namespace.clone()])
            }

            fn plan(&self, world: &World<'_>) -> Result<Vec<NamespaceWrite>, StoreError> {
                assert!(!world.has(&self.namespace));
                assert_eq!(world.row(&self.namespace, &self.key)?, None);
                assert!(world.prefix(&self.namespace, &[], 10)?.is_empty());
                assert!(world
                    .prefix(&self.namespace, &[part(KeyScalar::Null)], 10)?
                    .is_empty());
                assert_eq!(world.rows(&self.namespace)?.len(), self.count);
                Ok(vec![])
            }
        }

        volume
            .rebuild_projections(
                MAIN_ROOT,
                None,
                &Rebuild {
                    namespace,
                    key: null_a,
                    count: seeded.len(),
                },
            )
            .unwrap();
    }
}
