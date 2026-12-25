//! Merkle Search Tree：形状只由内容决定（004 §3.4，005 §2）。
//!
//! * 键按字节序排列；
//! * 键的层级只看键自身：`BLAKE3(key)` 的尾零数（不带密钥，中继也能算）。
//!   尾零数够第 L 层阈值的键是第 L 层的边界，该层节点在它之后结束；
//!   阈值逐层递增，所以边界嵌套（第 L 层的边界也是更低各层的边界），
//!   整棵树就是一张按键哈希分层的跳表；
//! * 节点哈希带不带密钥是节点池的属性（[`NodeSink::hash_key`]）：`blockset` 不带（中继要比较），其余带；
//! * Sans-IO：节点存取经 [`NodeSource`] / [`NodeSink`]，本 crate 不碰存储。
//!
//! 推论（下面的测试逐条锁定）：
//!
//! * 同一组条目，无论什么顺序写入、中间删过什么，根都与 [`build`] 相同；
//! * 改一个非边界键，只重写从叶子到根路径上的节点，每层恰好一个；
//!   插入/删除层级为 t 的边界键，只在第 0..=t 层多切一刀/与右邻合并一次；
//! * 删除后再插回，根回到原值（操作都是内容的纯函数）。
use std::ops::Bound;

/// 内容寻址的树节点哈希。除 `blockset` 树外，用库密钥派生的带密钥哈希计算。
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeHash([u8; 32]);

/// 树里的一条键值。`range` 与节点编解码共用这一形状。
pub type Entry = (Vec<u8>, Vec<u8>);

impl NodeHash {
    /// 从已有的 32 字节还原。
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// 原始 32 字节。
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl std::fmt::Debug for NodeHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "NodeHash(")?;
        for byte in &self.0[..4] {
            write!(f, "{byte:02x}")?;
        }
        write!(f, "…)")?;
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TreeError {
    /// 引用的节点不在源里。
    #[error("missing node {0:?}")]
    Missing(NodeHash),
    /// 节点字节对不上编码。
    #[error("bad node: {0}")]
    BadNode(String),
}

/// 只读的节点源：读、比较、范围、差异。
pub trait NodeSource {
    /// 按哈希取节点编码。
    fn load(&self, hash: &NodeHash) -> Result<Vec<u8>, TreeError>;
}

/// 可写的节点池：更新、批量构建。
///
/// 节点哈希带不带密钥是池的属性，不是每次调用的参数：同一个池里的节点
/// 必须用同一种哈希，否则同样的内容会得到两个根。
pub trait NodeSink: NodeSource {
    /// 节点哈希的密钥。`None` 即不带密钥（`blockset` 树，中继可比）。
    fn hash_key(&self) -> Option<&[u8; 32]>;
    /// 存入节点编码。内容寻址，已经有了就什么都不做，返回 `false`。
    fn store(&mut self, hash: &NodeHash, node: Vec<u8>) -> Result<bool, TreeError>;
}

/// 叶子层阈值：尾零数 `>= 7` 的键是叶子边界（平均每叶约 128 条）。
const LEAF_BITS: u32 = 7;

/// 往上每层阈值再加 6 位（平均扇出约 64）。
const INNER_BITS: u32 = 6;

/// 键的层级：`BLAKE3(key)` 的尾零数（上限 255）。键的分布再偏，哈希都是均匀的。
fn key_height(key: &[u8]) -> u32 {
    let digest = blake3::hash(key);
    let mut height = 0u32;
    for byte in digest.as_bytes() {
        if *byte == 0 {
            height += 8;
        } else {
            height += byte.trailing_zeros();
            break;
        }
    }
    height.min(255)
}

/// 该键是不是第 `level` 层的边界（0 是叶子层）：第 `level` 层的节点在边界键
/// **之后**结束。阈值随层单调递增，所以边界嵌套：第 L 层的边界一定也是
/// 第 L-1 层的边界。第 42 层起阈值超过 255，再没有边界，根收拢一定终止。
fn is_boundary(key: &[u8], level: u8) -> bool {
    key_height(key) >= LEAF_BITS + INNER_BITS * level as u32
}

/// 节点哈希。`key` 为 `None` 时不带密钥（`blockset` 树，中继可比）；`Some`
/// 时用库密钥派生的 32 字节做带密钥哈希。
pub fn hash_node(encoding: &[u8], key: Option<&[u8; 32]>) -> NodeHash {
    match key {
        None => NodeHash(blake3::hash(encoding).into()),
        Some(k) => NodeHash(blake3::keyed_hash(k, encoding).into()),
    }
}

enum Node {
    Leaf {
        entries: Vec<(Vec<u8>, Vec<u8>)>,
    },
    Internal {
        level: u8,
        children: Vec<(Vec<u8>, NodeHash)>,
    },
}

impl Node {
    fn level(&self) -> u8 {
        match self {
            Node::Leaf { .. } => 0,
            Node::Internal { level, .. } => *level,
        }
    }
}

/// `level:u8 | count:u32 BE | 条目…`
/// 叶子条目 = `klen:u32 BE key vlen:u32 BE value`；
/// 内节点条目 = `klen:u32 BE first_key child:32`。`level == 0` 即叶子。
fn encode(node: &Node) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(node.level());
    let (count, is_leaf) = match node {
        Node::Leaf { entries } => (entries.len(), true),
        Node::Internal { children, .. } => (children.len(), false),
    };
    out.extend_from_slice(&(count as u32).to_be_bytes());
    if is_leaf {
        let Node::Leaf { entries } = node else {
            unreachable!();
        };
        for (key, value) in entries {
            out.extend_from_slice(&(key.len() as u32).to_be_bytes());
            out.extend_from_slice(key);
            out.extend_from_slice(&(value.len() as u32).to_be_bytes());
            out.extend_from_slice(value);
        }
    } else {
        let Node::Internal { children, .. } = node else {
            unreachable!();
        };
        for (first, child) in children {
            out.extend_from_slice(&(first.len() as u32).to_be_bytes());
            out.extend_from_slice(first);
            out.extend_from_slice(child.as_bytes());
        }
    }
    out
}

fn decode(bytes: &[u8]) -> Result<Node, TreeError> {
    let bad = |what: &str| TreeError::BadNode(what.to_owned());
    let (level, mut rest) = bytes.split_first().ok_or_else(|| bad("empty"))?;
    let level = *level;
    if rest.len() < 4 {
        return Err(bad("no count"));
    }
    let count = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
    rest = &rest[4..];
    if level == 0 {
        let mut entries = Vec::with_capacity(count.min(1 << 20));
        for _ in 0..count {
            let (key, value, tail) = split_kv(rest).ok_or_else(|| bad("leaf item"))?;
            entries.push((key, value));
            rest = tail;
        }
        if !rest.is_empty() {
            return Err(bad("trailing bytes"));
        }
        Ok(Node::Leaf { entries })
    } else {
        let mut children = Vec::with_capacity(count.min(1 << 20));
        for _ in 0..count {
            let (first, tail) = split_key(rest).ok_or_else(|| bad("child key"))?;
            if tail.len() < 32 {
                return Err(bad("child hash"));
            }
            let mut raw = [0u8; 32];
            raw.copy_from_slice(&tail[..32]);
            children.push((first, NodeHash::from_bytes(raw)));
            rest = &tail[32..];
        }
        if !rest.is_empty() {
            return Err(bad("trailing bytes"));
        }
        Ok(Node::Internal { level, children })
    }
}

/// 打开后的节点。同步从上往下请求子树时用，不暴露内部编码。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenedNode {
    /// 叶子：键值按键排序。
    Leaf {
        /// 键和值。
        entries: Vec<(Vec<u8>, Vec<u8>)>,
    },
    /// 内节点：每个孩子的首键和哈希。
    Internal {
        /// 首键和子节点哈希。
        children: Vec<(Vec<u8>, NodeHash)>,
    },
}

/// 解码一个节点。字节必须是 [`hash_node`] 之前的那份编码。
pub fn open_node(bytes: &[u8]) -> Result<OpenedNode, TreeError> {
    Ok(match decode(bytes)? {
        Node::Leaf { entries } => OpenedNode::Leaf { entries },
        Node::Internal { children, .. } => OpenedNode::Internal { children },
    })
}

fn split_len(bytes: &[u8]) -> Option<(usize, &[u8])> {
    if bytes.len() < 4 {
        return None;
    }
    let len = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if bytes.len() < 4 + len {
        return None;
    }
    Some((len, &bytes[4..]))
}

fn split_key(bytes: &[u8]) -> Option<(Vec<u8>, &[u8])> {
    let (len, rest) = split_len(bytes)?;
    Some((rest[..len].to_vec(), &rest[len..]))
}

fn split_kv(bytes: &[u8]) -> Option<(Vec<u8>, Vec<u8>, &[u8])> {
    let (key, rest) = split_key(bytes)?;
    let (len, rest2) = split_len(rest)?;
    Some((key, rest2[..len].to_vec(), &rest2[len..]))
}

fn load_node(source: &impl NodeSource, hash: &NodeHash) -> Result<Node, TreeError> {
    let bytes = source.load(hash)?;
    decode(&bytes)
}

/// 存节点；同哈希已存在就跳过（内容寻址天然去重），只数新写的。
fn store_new(
    sink: &mut impl NodeSink,
    node: &Node,
    stored: &mut usize,
) -> Result<NodeHash, TreeError> {
    let encoding = encode(node);
    let hash = hash_node(&encoding, sink.hash_key());
    if sink.store(&hash, encoding)? {
        *stored += 1;
    }
    Ok(hash)
}

/// 更新过程中流动的“一段”：某层的一个节点，连同它的首键和末键。
///
/// `last == None` 表示末键没变、也没去读：它仍是规范树里这个节点的末键，
/// 所以既不会让上层多切一刀，也不需要和右邻合并。只有变过的段才带
/// `Some(末键)`，由上层据此决定切分与合并。
///
/// 新节点先挂在 `Body::Pending`，等被父节点引用（或成为根）才落盘：
/// 删除时缩短的节点往往马上要和右邻合并，提前存就白写一次。
struct Piece {
    first: Vec<u8>,
    last: Option<Vec<u8>>,
    body: Body,
}

enum Body {
    Stored(NodeHash),
    Pending(Node),
}

impl Piece {
    fn unchanged((first, hash): (Vec<u8>, NodeHash)) -> Self {
        Piece {
            first,
            last: None,
            body: Body::Stored(hash),
        }
    }

    /// 落盘并返回父节点里的孩子条目。
    fn seal(
        self,
        sink: &mut impl NodeSink,
        stored: &mut usize,
    ) -> Result<(Vec<u8>, NodeHash), TreeError> {
        let hash = match self.body {
            Body::Stored(hash) => hash,
            Body::Pending(node) => store_new(sink, &node, stored)?,
        };
        Ok((self.first, hash))
    }

    /// 取出节点内容：未落盘的直接拿，已落盘的读出来。
    fn open(self, source: &impl NodeSource) -> Result<Node, TreeError> {
        match self.body {
            Body::Stored(hash) => load_node(source, &hash),
            Body::Pending(node) => Ok(node),
        }
    }
}

/// 叶子段（未落盘）。`entries` 非空。
fn leaf_piece(entries: Vec<(Vec<u8>, Vec<u8>)>) -> Piece {
    let first = entries.first().expect("nonempty leaf").0.clone();
    let last = entries.last().expect("nonempty leaf").0.clone();
    Piece {
        first,
        last: Some(last),
        body: Body::Pending(Node::Leaf { entries }),
    }
}

/// 内节点段（自身未落盘，孩子落盘）：末键沿用最后一个孩子的。`items` 非空。
fn internal_piece(
    sink: &mut impl NodeSink,
    level: u8,
    mut items: Vec<Piece>,
    stored: &mut usize,
) -> Result<Piece, TreeError> {
    let first = items.first().expect("nonempty internal").first.clone();
    let last = items.last_mut().expect("nonempty internal").last.take();
    let children = items
        .into_iter()
        .map(|item| item.seal(sink, stored))
        .collect::<Result<_, _>>()?;
    Ok(Piece {
        first,
        last,
        body: Body::Pending(Node::Internal { level, children }),
    })
}

/// 有序条目切成叶子：在每个叶子边界键之后切一刀，末尾总是收口。
fn cut_leaves(entries: Vec<(Vec<u8>, Vec<u8>)>) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut current = Vec::new();
    let mut iter = entries.into_iter().peekable();
    while let Some(entry) = iter.next() {
        let cut = is_boundary(&entry.0, 0);
        current.push(entry);
        if cut || iter.peek().is_none() {
            out.push(leaf_piece(std::mem::take(&mut current)));
        }
    }
    out
}

/// 第 `level - 1` 层的段切成第 `level` 层的节点：末键是第 `level` 层边界的段
/// 之后切一刀，末尾总是收口。末键未知（`None`）的段按规范树不切。
fn cut_pieces(
    sink: &mut impl NodeSink,
    items: Vec<Piece>,
    level: u8,
    stored: &mut usize,
) -> Result<Vec<Piece>, TreeError> {
    debug_assert!(level >= 1);
    let mut out = Vec::new();
    let mut current = Vec::new();
    let mut iter = items.into_iter().peekable();
    while let Some(item) = iter.next() {
        let cut = item
            .last
            .as_deref()
            .is_some_and(|key| is_boundary(key, level));
        current.push(item);
        if cut || iter.peek().is_none() {
            out.push(internal_piece(
                sink,
                level,
                std::mem::take(&mut current),
                stored,
            )?);
        }
    }
    Ok(out)
}

/// 段收成根：单孩子内节点一路塌缩（规范的根是第一个只剩一个节点的层），
/// 塌掉的外壳不落盘。
fn seal_root(
    sink: &mut impl NodeSink,
    top: Piece,
    stored: &mut usize,
) -> Result<NodeHash, TreeError> {
    let mut hash = match top.body {
        Body::Pending(Node::Internal { mut children, .. }) if children.len() == 1 => {
            children.pop().expect("one").1
        }
        body => {
            Piece {
                first: top.first,
                last: None,
                body,
            }
            .seal(sink, stored)?
            .1
        }
    };
    loop {
        match load_node(sink, &hash)? {
            Node::Internal { children, .. } if children.len() == 1 => {
                hash = children.into_iter().next().expect("one").1;
            }
            _ => return Ok(hash),
        }
    }
}

/// 点查。`root` 为 `None` 即空树。
pub fn get(
    source: &impl NodeSource,
    root: Option<NodeHash>,
    key: &[u8],
) -> Result<Option<Vec<u8>>, TreeError> {
    let mut hash = match root {
        None => return Ok(None),
        Some(hash) => hash,
    };
    loop {
        match load_node(source, &hash)? {
            Node::Leaf { entries } => {
                return Ok(entries
                    .iter()
                    .find(|(k, _)| k.as_slice() == key)
                    .map(|(_, v)| v.clone()));
            }
            Node::Internal { children, .. } => {
                hash = descend(&children, key)?;
            }
        }
    }
}

/// 首键为 `first` 的子树 `hash` 是不是整棵在这棵树里。规范树里同哈希即同内容、
/// 同区间，所以只需沿 `first` 那条路径往下看，不展开兄弟。
pub fn holds(
    source: &impl NodeSource,
    root: Option<NodeHash>,
    first: &[u8],
    hash: &NodeHash,
) -> Result<bool, TreeError> {
    let Some(mut at) = root else {
        return Ok(false);
    };
    loop {
        if at == *hash {
            return Ok(true);
        }
        match load_node(source, &at)? {
            Node::Leaf { .. } => return Ok(false),
            Node::Internal { children, .. } => at = descend(&children, first)?,
        }
    }
}

/// 范围扫描。`to` 为 `Unbounded` 即扫到头；`reverse` 时按降序返回。
/// `limit == 0` 即空。子树区间与查询区间无交集即整棵跳过。
pub fn range(
    source: &impl NodeSource,
    root: Option<NodeHash>,
    from: Bound<&[u8]>,
    to: Bound<&[u8]>,
    reverse: bool,
    limit: usize,
) -> Result<Vec<Entry>, TreeError> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    if let Some(hash) = root {
        walk_range(source, &hash, &from, &to, &mut out, limit, reverse)?;
    }
    Ok(out)
}

fn in_range(key: &[u8], from: &Bound<&[u8]>, to: &Bound<&[u8]>) -> bool {
    let low = match from {
        Bound::Unbounded => true,
        Bound::Included(start) => key >= *start,
        Bound::Excluded(start) => key > *start,
    };
    let high = match to {
        Bound::Unbounded => true,
        Bound::Included(end) => key <= *end,
        Bound::Excluded(end) => key < *end,
    };
    low && high
}

/// 子树区间 `[first, next_first)`（末孩子到 `+inf`）整体落在 `from` 之下即跳过。
fn child_below_from(next_first: Option<&[u8]>, from: &Bound<&[u8]>) -> bool {
    match (next_first, from) {
        (Some(next), Bound::Included(start) | Bound::Excluded(start)) => next <= *start,
        _ => false,
    }
}

/// 子树整体落在 `to` 之上即跳过（降序时后面的更小，可直接停）。
fn child_above_to(first: &[u8], to: &Bound<&[u8]>) -> bool {
    match to {
        Bound::Unbounded => false,
        Bound::Included(end) => first > *end,
        Bound::Excluded(end) => first >= *end,
    }
}

fn walk_range(
    source: &impl NodeSource,
    hash: &NodeHash,
    from: &Bound<&[u8]>,
    to: &Bound<&[u8]>,
    out: &mut Vec<(Vec<u8>, Vec<u8>)>,
    limit: usize,
    reverse: bool,
) -> Result<(), TreeError> {
    if out.len() >= limit {
        return Ok(());
    }
    match load_node(source, hash)? {
        Node::Leaf { entries } => {
            if reverse {
                for (key, value) in entries.iter().rev() {
                    if out.len() >= limit {
                        break;
                    }
                    if in_range(key, from, to) {
                        out.push((key.clone(), value.clone()));
                    }
                }
            } else {
                for (key, value) in &entries {
                    if out.len() >= limit {
                        break;
                    }
                    if in_range(key, from, to) {
                        out.push((key.clone(), value.clone()));
                    }
                }
            }
        }
        Node::Internal { children, .. } => {
            if reverse {
                for (index, (first, child)) in children.iter().enumerate().rev() {
                    if out.len() >= limit {
                        break;
                    }
                    let next_first = children.get(index + 1).map(|(k, _)| k.as_slice());
                    if child_above_to(first, to) {
                        continue;
                    }
                    if child_below_from(next_first, from) {
                        break;
                    }
                    walk_range(source, child, from, to, out, limit, reverse)?;
                }
            } else {
                for (index, (first, child)) in children.iter().enumerate() {
                    if out.len() >= limit {
                        break;
                    }
                    let next_first = children.get(index + 1).map(|(k, _)| k.as_slice());
                    if child_below_from(next_first, from) {
                        continue;
                    }
                    if child_above_to(first, to) {
                        break;
                    }
                    walk_range(source, child, from, to, out, limit, reverse)?;
                }
            }
        }
    }
    Ok(())
}

/// 有序的变化流：按 key 升序。`before`/`after` 为 `None` 即新增/删除。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub key: Vec<u8>,
    pub before: Option<Vec<u8>>,
    pub after: Option<Vec<u8>>,
}

/// 比较两棵树。两边各是一条按键升序、惰性展开的游标；两边游标头是同一个
/// 节点哈希时整棵跳过（规范树里同哈希即同内容、同区间），否则展开起点更靠前
/// 的那边（同起点就展开层数更高的，同层两边都展开），直到落到条目上逐条归并。
pub fn diff(
    source: &impl NodeSource,
    before: Option<NodeHash>,
    after: Option<NodeHash>,
) -> Result<Vec<Change>, TreeError> {
    let mut left = Cursor::new(source, before)?;
    let mut right = Cursor::new(source, after)?;
    let mut out = Vec::new();
    loop {
        match (left.peek(), right.peek()) {
            (None, None) => return Ok(out),
            (Some(_), None) => {
                let (key, value) = left.next_entry(source)?;
                out.push(Change {
                    key,
                    before: Some(value),
                    after: None,
                });
            }
            (None, Some(_)) => {
                let (key, value) = right.next_entry(source)?;
                out.push(Change {
                    key,
                    before: None,
                    after: Some(value),
                });
            }
            (Some(a), Some(b)) => match (a, b) {
                (Item::Node { hash: ha, .. }, Item::Node { hash: hb, .. }) if ha == hb => {
                    left.stack.pop();
                    right.stack.pop();
                }
                (Item::Entry(ka, _), Item::Entry(kb, _)) => match ka.cmp(kb) {
                    std::cmp::Ordering::Less => {
                        let (key, value) = left.next_entry(source)?;
                        out.push(Change {
                            key,
                            before: Some(value),
                            after: None,
                        });
                    }
                    std::cmp::Ordering::Greater => {
                        let (key, value) = right.next_entry(source)?;
                        out.push(Change {
                            key,
                            before: None,
                            after: Some(value),
                        });
                    }
                    std::cmp::Ordering::Equal => {
                        let (key, old) = left.next_entry(source)?;
                        let (_, new) = right.next_entry(source)?;
                        if old != new {
                            out.push(Change {
                                key,
                                before: Some(old),
                                after: Some(new),
                            });
                        }
                    }
                },
                // 一边是条目、且严格领先另一边的节点首键：对端剩下的键都不小于
                // 那个首键，这个键在对端一定不存在，直接按单边变化输出。
                // （条目展不开，不先处理就会原地空转。）
                (Item::Entry(ka, _), b) if ka.as_slice() < b.first() => {
                    let (key, value) = left.next_entry(source)?;
                    out.push(Change {
                        key,
                        before: Some(value),
                        after: None,
                    });
                }
                (a, Item::Entry(kb, _)) if kb.as_slice() < a.first() => {
                    let (key, value) = right.next_entry(source)?;
                    out.push(Change {
                        key,
                        before: None,
                        after: Some(value),
                    });
                }
                // 剩下的情况里，要展开的一边一定是节点：首键更小，或首键相同但
                // 层数不低于对端（条目算 -1 层，不会被选中展开），游标必前进。
                _ => {
                    let (fa, la) = (a.first(), a.level());
                    let (fb, lb) = (b.first(), b.level());
                    let expand_left = fa < fb || (fa == fb && la >= lb);
                    let expand_right = fb < fa || (fa == fb && lb >= la);
                    if expand_left {
                        left.expand(source)?;
                    }
                    if expand_right {
                        right.expand(source)?;
                    }
                }
            },
        }
    }
}

/// 游标里待处理的一项：还没展开的子树，或已经落到的条目。
enum Item {
    Node {
        level: u8,
        first: Vec<u8>,
        hash: NodeHash,
    },
    Entry(Vec<u8>, Vec<u8>),
}

impl Item {
    fn first(&self) -> &[u8] {
        match self {
            Item::Node { first, .. } => first,
            Item::Entry(key, _) => key,
        }
    }

    /// 条目算 -1 层，用 `i16` 免得和叶子（0 层）混淆。
    fn level(&self) -> i16 {
        match self {
            Item::Node { level, .. } => *level as i16,
            Item::Entry(..) => -1,
        }
    }
}

/// 升序游标：栈顶是下一项。
struct Cursor {
    stack: Vec<Item>,
}

impl Cursor {
    fn new(source: &impl NodeSource, root: Option<NodeHash>) -> Result<Self, TreeError> {
        let mut stack = Vec::new();
        if let Some(hash) = root {
            let node = load_node(source, &hash)?;
            stack.push(Item::Node {
                level: node.level(),
                first: node_first(&node),
                hash,
            });
        }
        Ok(Cursor { stack })
    }

    fn peek(&self) -> Option<&Item> {
        self.stack.last()
    }

    /// 栈顶若是子树，换成它的孩子（或条目）。
    fn expand(&mut self, source: &impl NodeSource) -> Result<(), TreeError> {
        let Some(Item::Node { hash, .. }) = self.stack.last() else {
            return Ok(());
        };
        let hash = *hash;
        self.stack.pop();
        match load_node(source, &hash)? {
            Node::Leaf { entries } => {
                self.stack
                    .extend(entries.into_iter().rev().map(|(k, v)| Item::Entry(k, v)));
            }
            Node::Internal { level, children } => {
                self.stack
                    .extend(children.into_iter().rev().map(|(first, hash)| Item::Node {
                        level: level - 1,
                        first,
                        hash,
                    }));
            }
        }
        Ok(())
    }

    /// 展开到条目并取出它。调用前栈非空。
    fn next_entry(&mut self, source: &impl NodeSource) -> Result<(Vec<u8>, Vec<u8>), TreeError> {
        loop {
            match self.stack.pop() {
                Some(Item::Entry(key, value)) => return Ok((key, value)),
                Some(node) => {
                    self.stack.push(node);
                    self.expand(source)?;
                }
                None => return Err(TreeError::BadNode("cursor exhausted".to_owned())),
            }
        }
    }
}

fn node_first(node: &Node) -> Vec<u8> {
    match node {
        Node::Leaf { entries } => entries.first().map(|(k, _)| k.clone()).unwrap_or_default(),
        Node::Internal { children, .. } => {
            children.first().map(|(k, _)| k.clone()).unwrap_or_default()
        }
    }
}

/// 插入。`stored` 是本轮新写的节点数（内容寻址，去重后只计新的）。
pub fn insert(
    sink: &mut impl NodeSink,
    root: Option<NodeHash>,
    key: Vec<u8>,
    value: Vec<u8>,
) -> Result<InsertReport, TreeError> {
    let mut stored = 0;
    let (new_root, old) = apply(sink, root, &key, Op::Put(value), &mut stored)?;
    Ok(InsertReport {
        root: new_root,
        stored,
        levels: levels(sink, &new_root)?,
        old,
    })
}

/// 删除。不存在即空操作（`stored == 0`，根不变）。
pub fn remove(
    sink: &mut impl NodeSink,
    root: Option<NodeHash>,
    key: &[u8],
) -> Result<RemoveReport, TreeError> {
    let mut stored = 0;
    let (new_root, old) = apply(sink, root, key, Op::Delete, &mut stored)?;
    Ok(RemoveReport {
        root: new_root,
        stored,
        levels: levels(sink, &new_root)?,
        old,
    })
}

pub struct InsertReport {
    pub root: Option<NodeHash>,
    /// 本轮新写的节点数。
    pub stored: usize,
    /// 新根的层数（空树为 0）。
    pub levels: usize,
    /// 被覆盖的旧值。
    pub old: Option<Vec<u8>>,
}

pub struct RemoveReport {
    pub root: Option<NodeHash>,
    pub stored: usize,
    pub levels: usize,
    pub old: Option<Vec<u8>>,
}

enum Op {
    Put(Vec<u8>),
    Delete,
}

/// 子树更新的结果：替换它的同层段与被替换掉的旧值。
type UpdateResult = (Option<Vec<Piece>>, Option<Vec<u8>>);

/// 对整棵树做一次更新，返回新根与旧值。
///
/// 规范树是条目集合的纯函数：第 L 层的节点恰好在第 L 层边界键之后结束
/// （或在全局末尾结束），根是第一个只剩一个节点的层。更新只沿编辑路径
/// 重建，结果与 [`build`] 逐字节一致：
///
/// * 插入层级为 t 的键，只在第 0..=t 层多出一个边界，各切一刀；
/// * 删除层级为 t 的键，只在第 0..=t 层少一个边界，各与右邻合并一次；
/// * 根：多段就往上收拢，单孩子内节点一路塌缩。
fn apply(
    sink: &mut impl NodeSink,
    root: Option<NodeHash>,
    key: &[u8],
    op: Op,
    stored: &mut usize,
) -> Result<(Option<NodeHash>, Option<Vec<u8>>), TreeError> {
    let mut level = root_level(sink, &root)?;
    let (pieces, old) = update(sink, root, key, op, stored)?;
    let Some(mut pieces) = pieces else {
        return Ok((root, old));
    };
    // 根层的段之间本身就切在根层边界上；往上逐层按更高的边界收拢。
    while pieces.len() > 1 {
        level = level
            .checked_add(1)
            .ok_or_else(|| TreeError::BadNode("tree too deep".to_owned()))?;
        pieces = cut_pieces(sink, pieces, level, stored)?;
    }
    match pieces.pop() {
        None => Ok((None, old)),
        // 删除可能让根只剩一个孩子，`seal_root` 负责塌缩。
        Some(top) => Ok((Some(seal_root(sink, top, stored)?), old)),
    }
}

/// 更新某棵子树，返回替换它的同层段（插入可能多段，删空则为空）与旧值。
/// `None` 表示毫无变化。
fn update(
    sink: &mut impl NodeSink,
    hash: Option<NodeHash>,
    key: &[u8],
    op: Op,
    stored: &mut usize,
) -> Result<UpdateResult, TreeError> {
    let node = match hash {
        None => Node::Leaf {
            entries: Vec::new(),
        },
        Some(hash) => load_node(sink, &hash)?,
    };
    match node {
        Node::Leaf { mut entries } => {
            let position = entries.binary_search_by(|(k, _)| k.as_slice().cmp(key));
            let old = match (op, position) {
                (Op::Put(value), Ok(index)) => {
                    if entries[index].1 == value {
                        // 值没变：什么都不写。
                        return Ok((None, Some(value)));
                    }
                    Some(std::mem::replace(&mut entries[index].1, value))
                }
                (Op::Put(value), Err(index)) => {
                    entries.insert(index, (key.to_vec(), value));
                    None
                }
                (Op::Delete, Ok(index)) => Some(entries.remove(index).1),
                (Op::Delete, Err(_)) => return Ok((None, None)),
            };
            Ok((Some(cut_leaves(entries)), old))
        }
        Node::Internal { level, children } => {
            if children.is_empty() {
                return Err(TreeError::BadNode("empty internal node".to_owned()));
            }
            let mut target = match children.binary_search_by(|(k, _)| k.as_slice().cmp(key)) {
                Ok(index) => index,
                Err(0) => 0,
                Err(index) => index - 1,
            };
            // 节点在末键处结束，所以落在两个孩子缝隙里的新键属于右边那个
            // （成为它的新首键）。已有的键一定不超过所在孩子的最大键。
            if matches!(op, Op::Put(_)) && target + 1 < children.len() {
                if let Some(max) = subtree_max(sink, &children[target].1)? {
                    if key > max.as_slice() {
                        target += 1;
                    }
                }
            }
            let was_final = target + 1 == children.len();
            let (replacement, old) = update(sink, Some(children[target].1), key, op, stored)?;
            let Some(replacement) = replacement else {
                return Ok((None, old));
            };
            let removed = replacement.is_empty();
            let mut items: Vec<Piece> = Vec::with_capacity(children.len() + replacement.len());
            let mut rest = children.into_iter();
            items.extend(rest.by_ref().take(target).map(Piece::unchanged));
            rest.next();
            items.extend(replacement);
            items.extend(rest.map(Piece::unchanged));
            if items.is_empty() {
                return Ok((Some(Vec::new()), old));
            }
            // 末孩子被删空：本节点的末键换成了前一个孩子的末键，要读出来，
            // 上层据此判断本节点是否还以边界收口。
            if removed && was_final {
                let tail = items.last_mut().expect("nonempty");
                if let Body::Stored(hash) = &tail.body {
                    tail.last = subtree_max(sink, hash)?;
                }
            }
            // 非末尾的孩子必须以本层孩子的边界收口；删掉了边界键的段
            // 与右邻合并（右邻一定没变过，合并后末键沿用它的）。
            let child_level = level - 1;
            let mut index = 0;
            while index + 1 < items.len() {
                let open = items[index]
                    .last
                    .as_deref()
                    .is_some_and(|last| !is_boundary(last, child_level));
                if open {
                    let right = items.remove(index + 1);
                    let left = items.remove(index);
                    let merged = merge(sink, left, right, child_level, stored)?;
                    items.insert(index, merged);
                } else {
                    index += 1;
                }
            }
            Ok((Some(cut_pieces(sink, items, level, stored)?), old))
        }
    }
}

/// 合并同在第 `level` 层、相邻的两个节点：`left` 的末键不再是本层边界
/// （删掉了），两者之间没有切点，合成一个节点。`left` 的末孩子若也失去了
/// 下一层的边界，就递归合并它和 `right` 的首孩子。每层只写一个新节点。
fn merge(
    sink: &mut impl NodeSink,
    mut left: Piece,
    right: Piece,
    level: u8,
    stored: &mut usize,
) -> Result<Piece, TreeError> {
    let left_last = left
        .last
        .take()
        .ok_or_else(|| TreeError::BadNode("merge without left end".to_owned()))?;
    let right_last = right.last.clone();
    match (left.open(sink)?, right.open(sink)?) {
        (Node::Leaf { mut entries }, Node::Leaf { entries: tail }) => {
            entries.extend(tail);
            Ok(leaf_piece(entries))
        }
        (Node::Internal { children: lc, .. }, Node::Internal { children: rc, .. })
            if level >= 1 && !lc.is_empty() && !rc.is_empty() =>
        {
            let mut items: Vec<Piece> = lc.into_iter().map(Piece::unchanged).collect();
            let mut tail = rc.into_iter().map(Piece::unchanged);
            if is_boundary(&left_last, level - 1) {
                items.extend(tail);
            } else {
                let mut inner_left = items.pop().expect("nonempty");
                inner_left.last = Some(left_last);
                let inner_right = tail.next().expect("nonempty");
                items.push(merge(sink, inner_left, inner_right, level - 1, stored)?);
                items.extend(tail);
            }
            // 末键沿用 right 的：right 没变过，规范树里它就以该键收口。
            items.last_mut().expect("nonempty").last = right_last;
            internal_piece(sink, level, items, stored)
        }
        _ => Err(TreeError::BadNode("merge across levels".to_owned())),
    }
}

fn root_level(sink: &impl NodeSink, root: &Option<NodeHash>) -> Result<u8, TreeError> {
    match root {
        None => Ok(0),
        Some(hash) => Ok(load_node(sink, hash)?.level()),
    }
}

/// 批量构建：导入和重建时用。先排序，再自底向上切分，与逐条插入结果一致。
/// 去重留首个（排序稳定，确定）。
pub fn build(
    sink: &mut impl NodeSink,
    entries: Vec<(Vec<u8>, Vec<u8>)>,
) -> Result<Option<NodeHash>, TreeError> {
    Ok(build_counted(sink, entries)?.0)
}

fn build_counted(
    sink: &mut impl NodeSink,
    mut entries: Vec<(Vec<u8>, Vec<u8>)>,
) -> Result<(Option<NodeHash>, usize), TreeError> {
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries.dedup_by(|later, earlier| later.0 == earlier.0);
    if entries.is_empty() {
        return Ok((None, 0));
    }
    let mut stored = 0;
    let mut pieces = cut_leaves(entries);
    let mut level: u8 = 0;
    while pieces.len() > 1 {
        level = level
            .checked_add(1)
            .ok_or_else(|| TreeError::BadNode("tree too deep".to_owned()))?;
        pieces = cut_pieces(sink, pieces, level, &mut stored)?;
    }
    let root = pieces
        .pop()
        .map(|top| seal_root(sink, top, &mut stored))
        .transpose()?;
    Ok((root, stored))
}

/// 一次批量编辑的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchReport {
    /// 编辑后的根。
    pub root: Option<NodeHash>,
    /// 本轮新写的节点数（内容寻址，去重后只计新的）。
    pub stored: usize,
}

/// 批量编辑：一次改一批键，只落最终节点。
///
/// `ops` 是 `(键, Some(新值) | None(删除))`，顺序有意义：同一个键出现多次时
/// **后者生效**（含删除）。结果与按同样顺序逐条 [`insert`] / [`remove`] 相同，
/// 但沿途被后续操作取代的节点不会写进 [`NodeSink`]：整棵受影响的子树只按最终
/// 内容重建，未改动的子树按哈希原样复用。
///
/// 空树直接走 [`build`]；已有树沿编辑路径下行，内存里只留当前层尚未落盘的节点。
pub fn edit_batch(
    sink: &mut impl NodeSink,
    root: Option<NodeHash>,
    ops: Vec<(Vec<u8>, Option<Vec<u8>>)>,
) -> Result<BatchReport, TreeError> {
    let ops = normalize_ops(ops);
    if ops.is_empty() {
        return Ok(BatchReport { root, stored: 0 });
    }
    match root {
        None => {
            let entries = ops
                .into_iter()
                .filter_map(|(key, value)| value.map(|value| (key, value)))
                .collect();
            let (root, stored) = build_counted(sink, entries)?;
            Ok(BatchReport { root, stored })
        }
        Some(hash) => {
            let mut stored = 0;
            let mut level = load_node(sink, &hash)?.level();
            let Some(mut pieces) = edit_node(sink, &hash, &ops, &mut stored)? else {
                return Ok(BatchReport {
                    root: Some(hash),
                    stored: 0,
                });
            };
            while pieces.len() > 1 {
                level = level
                    .checked_add(1)
                    .ok_or_else(|| TreeError::BadNode("tree too deep".to_owned()))?;
                pieces = cut_pieces(sink, pieces, level, &mut stored)?;
            }
            let root = match pieces.pop() {
                None => None,
                Some(top) => Some(seal_root(sink, top, &mut stored)?),
            };
            Ok(BatchReport { root, stored })
        }
    }
}

/// 按键排序；同一个键只留最后一次操作。排序是稳定的，所以“最后”就是输入顺序里的最后。
fn normalize_ops(mut ops: Vec<(Vec<u8>, Option<Vec<u8>>)>) -> Vec<(Vec<u8>, Option<Vec<u8>>)> {
    ops.sort_by(|a, b| a.0.cmp(&b.0));
    let mut keep = 0;
    for read in 0..ops.len() {
        if keep > 0 && ops[keep - 1].0 == ops[read].0 {
            ops.swap(keep - 1, read);
        } else {
            ops.swap(keep, read);
            keep += 1;
        }
    }
    ops.truncate(keep);
    ops
}

/// 更新一棵子树；`None` 表示内容没变。返回的段都在同一层，供上层继续收拢。
fn edit_node(
    sink: &mut impl NodeSink,
    hash: &NodeHash,
    ops: &[(Vec<u8>, Option<Vec<u8>>)],
    stored: &mut usize,
) -> Result<Option<Vec<Piece>>, TreeError> {
    debug_assert!(!ops.is_empty());
    match load_node(sink, hash)? {
        Node::Leaf { entries } => Ok(edit_leaf(entries, ops).map(cut_leaves)),
        Node::Internal { level, children } => {
            if children.is_empty() {
                return Err(TreeError::BadNode("empty internal node".to_owned()));
            }
            let replacements = distribute(sink, &children, ops, stored)?;
            let mut items = Vec::with_capacity(children.len() + 1);
            let mut changed = false;
            let mut tail_removed = false;
            for (index, (child, replacement)) in children.iter().zip(replacements).enumerate() {
                match replacement {
                    None => items.push(Piece::unchanged((child.0.clone(), child.1))),
                    Some(pieces) => {
                        changed = true;
                        tail_removed = index + 1 == children.len() && pieces.is_empty();
                        items.extend(pieces);
                    }
                }
            }
            if !changed {
                return Ok(None);
            }
            if items.is_empty() {
                return Ok(Some(Vec::new()));
            }
            // 末孩子删空后，本节点的末键换成了前一个的；上层要据此判断是否还与右邻合并。
            if tail_removed {
                let tail = items.last_mut().expect("nonempty");
                tail.last = piece_max(sink, tail)?;
            }
            let child_level = level - 1;
            let mut index = 0;
            while index + 1 < items.len() {
                let open = items[index]
                    .last
                    .as_deref()
                    .is_some_and(|last| !is_boundary(last, child_level));
                if open {
                    let right = items.remove(index + 1);
                    let left = items.remove(index);
                    let merged = merge(sink, left, right, child_level, stored)?;
                    items.insert(index, merged);
                } else {
                    index += 1;
                }
            }
            Ok(Some(cut_pieces(sink, items, level, stored)?))
        }
    }
}

/// 把有序的键分给各孩子：`[first_i, next_first_i)` 里超过第 i 棵子树最大键的
/// 归右边（成为右孩子的新首键），这样每棵非末尾子树都只在自己原有的键区间内变化。
fn distribute(
    sink: &mut impl NodeSink,
    children: &[(Vec<u8>, NodeHash)],
    ops: &[(Vec<u8>, Option<Vec<u8>>)],
    stored: &mut usize,
) -> Result<Vec<Option<Vec<Piece>>>, TreeError> {
    let mut out: Vec<Option<Vec<Piece>>> = Vec::with_capacity(children.len());
    out.resize_with(children.len(), || None);
    let mut start = 0;
    for (index, child) in children.iter().enumerate() {
        let end = if index + 1 == children.len() {
            ops.len()
        } else {
            let next_first = children[index + 1].0.as_slice();
            let mut end = start;
            while end < ops.len() && ops[end].0.as_slice() < next_first {
                end += 1;
            }
            if end > start {
                let max = subtree_max(sink, &child.1)?
                    .ok_or_else(|| TreeError::BadNode("empty subtree".to_owned()))?;
                end =
                    start + ops[start..end].partition_point(|op| op.0.as_slice() <= max.as_slice());
            }
            end
        };
        if end > start {
            out[index] = edit_node(sink, &child.1, &ops[start..end], stored)?;
        }
        start = end;
    }
    debug_assert_eq!(start, ops.len());
    Ok(out)
}

/// 叶子合并。没有实际变化时返回 `None`。
fn edit_leaf(
    entries: Vec<(Vec<u8>, Vec<u8>)>,
    ops: &[(Vec<u8>, Option<Vec<u8>>)],
) -> Option<Vec<(Vec<u8>, Vec<u8>)>> {
    let mut out = Vec::with_capacity(entries.len() + ops.len());
    let mut changed = false;
    let mut entries = entries.into_iter().peekable();
    for (key, value) in ops {
        while entries
            .peek()
            .is_some_and(|(existing, _)| existing.as_slice() < key.as_slice())
        {
            let (key, value) = entries.next().expect("peeked");
            out.push((key, value));
        }
        let same = entries
            .peek()
            .is_some_and(|(existing, _)| existing.as_slice() == key.as_slice());
        if same {
            let (_, old) = entries.next().expect("peeked");
            match value {
                Some(value) if value == &old => out.push((key.clone(), old)),
                Some(value) => {
                    out.push((key.clone(), value.clone()));
                    changed = true;
                }
                None => changed = true,
            }
        } else if let Some(value) = value {
            out.push((key.clone(), value.clone()));
            changed = true;
        }
    }
    for (key, value) in entries {
        out.push((key, value));
    }
    if changed {
        Some(out)
    } else {
        None
    }
}

/// 一个尚未落盘的段的末键。
fn piece_max(sink: &impl NodeSource, piece: &Piece) -> Result<Option<Vec<u8>>, TreeError> {
    match &piece.body {
        Body::Stored(hash) => subtree_max(sink, hash),
        Body::Pending(Node::Leaf { entries }) => Ok(entries.last().map(|(key, _)| key.clone())),
        Body::Pending(Node::Internal { children, .. }) => match children.last() {
            Some((_, hash)) => subtree_max(sink, hash),
            None => Err(TreeError::BadNode("empty internal node".to_owned())),
        },
    }
}

fn levels(sink: &impl NodeSink, root: &Option<NodeHash>) -> Result<usize, TreeError> {
    match root {
        None => Ok(0),
        Some(hash) => Ok(load_node(sink, hash)?.level() as usize + 1),
    }
}

fn descend(children: &[(Vec<u8>, NodeHash)], key: &[u8]) -> Result<NodeHash, TreeError> {
    let index = match children.binary_search_by(|(k, _)| k.as_slice().cmp(key)) {
        Ok(index) => index,
        Err(0) => 0,
        Err(index) => index - 1,
    };
    children
        .get(index)
        .map(|(_, hash)| *hash)
        .ok_or_else(|| TreeError::BadNode("empty internal node".to_owned()))
}

/// 子树的最大键（最右叶子的末条目）。
fn subtree_max(source: &impl NodeSource, hash: &NodeHash) -> Result<Option<Vec<u8>>, TreeError> {
    let mut hash = *hash;
    loop {
        match load_node(source, &hash)? {
            Node::Leaf { entries } => return Ok(entries.last().map(|(key, _)| key.clone())),
            Node::Internal { children, .. } => {
                let (_, child) = children
                    .last()
                    .ok_or_else(|| TreeError::BadNode("empty internal node".to_owned()))?;
                hash = *child;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    /// 按内容寻址的内存池。
    #[derive(Default)]
    struct MemStore {
        map: BTreeMap<NodeHash, Vec<u8>>,
        key: Option<[u8; 32]>,
    }

    impl NodeSource for MemStore {
        fn load(&self, hash: &NodeHash) -> Result<Vec<u8>, TreeError> {
            self.map.get(hash).cloned().ok_or(TreeError::Missing(*hash))
        }
    }

    impl NodeSink for MemStore {
        fn hash_key(&self) -> Option<&[u8; 32]> {
            self.key.as_ref()
        }

        fn store(&mut self, hash: &NodeHash, node: Vec<u8>) -> Result<bool, TreeError> {
            Ok(self.map.insert(*hash, node).is_none())
        }
    }

    /// 确定性 PRNG（xorshift64*），固定种子：属性测试可复现，不添新依赖。
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545F4914F6CDD1D)
        }

        fn bytes(&mut self, len: usize) -> Vec<u8> {
            let mut out = Vec::with_capacity(len);
            while out.len() < len {
                out.extend_from_slice(&self.next().to_be_bytes());
            }
            out.truncate(len);
            out
        }
    }

    fn sample_entries(rng: &mut Rng, count: usize) -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut entries = BTreeMap::new();
        while entries.len() < count {
            let key_len = 8 + (rng.next() % 24) as usize;
            let key = rng.bytes(key_len);
            let value_len = (rng.next() % 200) as usize;
            let value = rng.bytes(value_len);
            entries.insert(key, value);
        }
        entries.into_iter().collect()
    }

    fn shuffle<T>(rng: &mut Rng, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            let j = (rng.next() as usize) % (i + 1);
            items.swap(i, j);
        }
    }

    fn insert_all(
        store: &mut MemStore,
        root: Option<NodeHash>,
        entries: &[(Vec<u8>, Vec<u8>)],
    ) -> Option<NodeHash> {
        let mut root = root;
        for (key, value) in entries {
            let report = insert(store, root, key.clone(), value.clone()).unwrap();
            root = report.root;
        }
        root
    }

    #[test]
    fn order_does_not_change_root() {
        for seed in [11u64, 22, 33] {
            let mut rng = Rng(seed);
            let mut entries = sample_entries(&mut rng, 300);
            let mut store = MemStore::default();
            let root1 = insert_all(&mut store, None, &entries);
            shuffle(&mut rng, &mut entries);
            let mut store2 = MemStore::default();
            let root2 = insert_all(&mut store2, None, &entries);
            assert_eq!(root1, root2, "seed {seed}");
            // 批量构建与逐条插入一致。
            let mut store3 = MemStore::default();
            let root3 = build(&mut store3, entries).unwrap();
            assert_eq!(root1, root3, "build seed {seed}");
        }
    }

    fn build_of(model: &BTreeMap<Vec<u8>, Vec<u8>>) -> Option<NodeHash> {
        let mut store = MemStore::default();
        build(&mut store, model.clone().into_iter().collect()).unwrap()
    }

    /// 每一步都与同内容的批量构建对比：插入、改值、删除随机交错。
    #[test]
    fn every_step_matches_build() {
        for seed in [11u64, 22, 33] {
            let mut rng = Rng(seed);
            let pool = sample_entries(&mut rng, 400);
            let mut model = BTreeMap::new();
            let mut store = MemStore::default();
            let mut root = None;
            for step in 0..1200 {
                let (key, value) = &pool[(rng.next() as usize) % pool.len()];
                if rng.next().is_multiple_of(3) {
                    let report = remove(&mut store, root, key).unwrap();
                    assert_eq!(report.old, model.remove(key));
                    root = report.root;
                } else {
                    let mut value = value.clone();
                    value.push((step % 7) as u8);
                    let report = insert(&mut store, root, key.clone(), value.clone()).unwrap();
                    assert_eq!(report.old, model.insert(key.clone(), value));
                    root = report.root;
                }
                assert_eq!(root, build_of(&model), "seed {seed} step {step}");
            }
        }
    }

    /// 深树（三层以上）：删掉每个高层级的边界键都与构建一致，插回根复原。
    /// 这条覆盖跨父节点的多层合并与根塌缩。
    #[test]
    fn boundary_keys_merge_across_levels() {
        let mut rng = Rng(4242);
        let entries = sample_entries(&mut rng, 20_000);
        let mut store = MemStore::default();
        let root = build(&mut store, entries.clone()).unwrap();
        assert!(levels(&store, &root).unwrap() >= 3);
        let model: BTreeMap<Vec<u8>, Vec<u8>> = entries.iter().cloned().collect();
        let mut boundary: Vec<(Vec<u8>, Vec<u8>)> = entries
            .iter()
            .filter(|(key, _)| is_boundary(key, 0))
            .cloned()
            .collect();
        // 层级最高的先测，再加上全局首尾键。
        boundary.sort_by_key(|(key, _)| std::cmp::Reverse(key_height(key)));
        boundary.truncate(12);
        for (key, value) in [model.iter().next(), model.iter().next_back()]
            .into_iter()
            .flatten()
        {
            boundary.push((key.clone(), value.clone()));
        }
        for (key, value) in &boundary {
            let removed = remove(&mut store, root, key).unwrap();
            let mut without = model.clone();
            without.remove(key);
            assert_eq!(
                removed.root,
                build_of(&without),
                "remove h={}",
                key_height(key)
            );
            let back = insert(&mut store, removed.root, key.clone(), value.clone()).unwrap();
            assert_eq!(back.root, root, "reinsert h={}", key_height(key));
        }
    }

    /// 乱序插满，再乱序删掉一半：一路与构建一致。
    #[test]
    fn shuffled_inserts_then_deletes_match_build() {
        let mut rng = Rng(808);
        let mut entries = sample_entries(&mut rng, 3000);
        shuffle(&mut rng, &mut entries);
        let mut store = MemStore::default();
        let root = insert_all(&mut store, None, &entries);
        let mut model: BTreeMap<Vec<u8>, Vec<u8>> = entries.iter().cloned().collect();
        assert_eq!(root, build_of(&model));
        shuffle(&mut rng, &mut entries);
        let mut root = root;
        for (step, (key, _)) in entries.iter().take(1500).enumerate() {
            let before = levels(&store, &root).unwrap();
            let report = remove(&mut store, root, key).unwrap();
            // 每层至多写一个新节点（合并或重写）。
            assert!(
                report.stored <= before,
                "step {step} wrote {}",
                report.stored
            );
            model.remove(key);
            root = report.root;
            if step % 100 == 0 {
                assert_eq!(root, build_of(&model), "step {step}");
            }
        }
        assert_eq!(root, build_of(&model));
    }

    #[test]
    fn diff_matches_brute_force() {
        let mut rng = Rng(77);
        for _ in 0..10 {
            let base = sample_entries(&mut rng, 200);
            let mut store = MemStore::default();
            let root_a = insert_all(&mut store, None, &base);
            let mut model: BTreeMap<Vec<u8>, Vec<u8>> = base.into_iter().collect();
            // 随机改一批：改值、删键、加键。
            for _ in 0..30 {
                let key_len = 8 + (rng.next() % 24) as usize;
                let key = rng.bytes(key_len);
                match rng.next() % 3 {
                    0 => {
                        let value_len = (rng.next() % 100) as usize;
                        let value = rng.bytes(value_len);
                        model.insert(key, value);
                    }
                    1 => {
                        model.remove(&key);
                    }
                    _ => {
                        if let Some(first) = model.keys().next().cloned() {
                            model.insert(first, rng.bytes(50));
                        }
                    }
                }
            }
            let wanted: Vec<(Vec<u8>, Vec<u8>)> = model.clone().into_iter().collect();
            let root_b = insert_all(&mut store, root_a, &wanted);
            // 期望：逐条比较。
            let before: BTreeMap<Vec<u8>, Vec<u8>> = dump_all(&store, root_a);
            let mut expected = Vec::new();
            for (key, value) in &before {
                match model.get(key) {
                    None => expected.push(Change {
                        key: key.clone(),
                        before: Some(value.clone()),
                        after: None,
                    }),
                    Some(new) if new != value => expected.push(Change {
                        key: key.clone(),
                        before: Some(value.clone()),
                        after: Some(new.clone()),
                    }),
                    _ => {}
                }
            }
            for (key, value) in &model {
                if !before.contains_key(key) {
                    expected.push(Change {
                        key: key.clone(),
                        before: None,
                        after: Some(value.clone()),
                    });
                }
            }
            expected.sort_by(|a, b| a.key.cmp(&b.key));
            let mut got = diff(&store, root_a, root_b).unwrap();
            got.sort_by(|a, b| a.key.cmp(&b.key));
            assert_eq!(got, expected);
        }
    }

    fn dump_all(store: &MemStore, root: Option<NodeHash>) -> BTreeMap<Vec<u8>, Vec<u8>> {
        range(
            store,
            root,
            Bound::Unbounded,
            Bound::Unbounded,
            false,
            usize::MAX,
        )
        .unwrap()
        .into_iter()
        .collect()
    }

    #[test]
    fn delete_then_insert_restores_root() {
        let mut rng = Rng(99);
        let entries = sample_entries(&mut rng, 300);
        let mut store = MemStore::default();
        let root = insert_all(&mut store, None, &entries);
        for (key, value) in entries.iter().take(20) {
            let removed = remove(&mut store, root, key).unwrap();
            assert_eq!(removed.old.as_deref(), Some(value.as_slice()));
            let restored = insert(&mut store, removed.root, key.clone(), value.clone()).unwrap();
            assert_eq!(restored.root, root, "key {key:?}");
        }
    }

    /// 不是任何层边界的键（边界嵌套，叶子层不是就哪层都不是）。
    fn plain_key(rng: &mut Rng) -> Vec<u8> {
        loop {
            let key = rng.bytes(16);
            if !is_boundary(&key, 0) {
                return key;
            }
        }
    }

    #[test]
    fn single_change_writes_at_most_depth_nodes() {
        let mut rng = Rng(1234);
        let entries = sample_entries(&mut rng, 2000);
        let mut store = MemStore::default();
        let root = insert_all(&mut store, None, &entries);
        let depth = levels(&store, &root).unwrap();
        assert!(depth >= 2, "depth {depth}");
        for _ in 0..20 {
            let key = plain_key(&mut rng);
            let before = store.map.len();
            let report = insert(&mut store, root, key.clone(), b"v".to_vec()).unwrap();
            let fresh = store.map.len() - before;
            assert_eq!(report.stored, fresh);
            assert_eq!(report.stored, depth, "plain insert wrote {}", report.stored);
            assert_eq!(report.levels, depth);
            // 删回去：根回到原值，路径上的节点全是旧的，内容寻址一个都不新写。
            let back = remove(&mut store, report.root, &key).unwrap();
            assert_eq!(back.stored, 0, "plain delete wrote {}", back.stored);
            assert_eq!(back.root, root);
            assert_eq!(back.old.as_deref(), Some(b"v".as_slice()));
        }
    }

    #[test]
    fn node_encoding_is_stable() {
        let node = Node::Leaf {
            entries: vec![(b"k".to_vec(), b"v".to_vec())],
        };
        let bytes = encode(&node);
        let decoded = decode(&bytes).unwrap();
        assert_eq!(encode(&decoded), bytes);
        assert!(decode(&bytes[..bytes.len() - 1]).is_err());
        assert!(decode(b"").is_err());
    }

    #[test]
    fn get_and_range_match_model() {
        let mut rng = Rng(555);
        let entries = sample_entries(&mut rng, 300);
        let mut store = MemStore::default();
        let root = insert_all(&mut store, None, &entries);
        let model: BTreeMap<Vec<u8>, Vec<u8>> = entries.into_iter().collect();
        for (key, value) in model.iter().take(30) {
            assert_eq!(
                get(&store, root, key).unwrap().as_deref(),
                Some(value.as_slice())
            );
        }
        assert_eq!(get(&store, root, b"missing").unwrap(), None);
        let all = range(
            &store,
            root,
            Bound::Unbounded,
            Bound::Unbounded,
            false,
            usize::MAX,
        )
        .unwrap();
        let expected: Vec<(Vec<u8>, Vec<u8>)> = model.clone().into_iter().collect();
        assert_eq!(all, expected);
        // 有界 + 降序。
        let from = model.keys().nth(50).unwrap().clone();
        let to = model.keys().nth(100).unwrap().clone();
        let window: Vec<(Vec<u8>, Vec<u8>)> = model
            .range(from.clone()..=to.clone())
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let got = range(
            &store,
            root,
            Bound::Included(from.as_slice()),
            Bound::Included(to.as_slice()),
            false,
            usize::MAX,
        )
        .unwrap();
        assert_eq!(got, window);
        let mut window_desc = window.clone();
        window_desc.reverse();
        let got_desc = range(
            &store,
            root,
            Bound::Included(from.as_slice()),
            Bound::Included(to.as_slice()),
            true,
            usize::MAX,
        )
        .unwrap();
        assert_eq!(got_desc, window_desc);
        // limit 生效（正反都只取前 N 个）。
        let got_lim = range(&store, root, Bound::Unbounded, Bound::Unbounded, false, 7).unwrap();
        assert_eq!(got_lim, expected[..7]);
        let got_lim_desc =
            range(&store, root, Bound::Unbounded, Bound::Unbounded, true, 7).unwrap();
        let mut tail = expected[expected.len() - 7..].to_vec();
        tail.reverse();
        assert_eq!(got_lim_desc, tail);
    }

    #[test]
    fn hash_key_belongs_to_the_pool() {
        let mut rng = Rng(0x5eed_0007);
        let entries = sample_entries(&mut rng, 500);
        let plain = build(&mut MemStore::default(), entries.clone()).unwrap();
        let keyed = |key: [u8; 32]| {
            let mut store = MemStore {
                key: Some(key),
                ..MemStore::default()
            };
            build(&mut store, entries.clone()).unwrap()
        };
        assert_ne!(plain, keyed([1; 32]));
        assert_ne!(keyed([1; 32]), keyed([2; 32]));
        assert_eq!(keyed([1; 32]), keyed([1; 32]));
    }

    fn seq_edit(
        store: &mut MemStore,
        mut root: Option<NodeHash>,
        ops: &[(Vec<u8>, Option<Vec<u8>>)],
    ) -> Option<NodeHash> {
        for (key, value) in ops {
            root = match value {
                Some(value) => {
                    insert(store, root, key.clone(), value.clone())
                        .unwrap()
                        .root
                }
                None => remove(store, root, key).unwrap().root,
            };
        }
        root
    }

    fn mark(store: &MemStore, root: Option<NodeHash>, out: &mut BTreeMap<NodeHash, ()>) {
        let Some(hash) = root else {
            return;
        };
        if out.insert(hash, ()).is_some() {
            return;
        }
        if let Node::Internal { children, .. } = load_node(store, &hash).unwrap() {
            for (_, child) in children {
                mark(store, Some(child), out);
            }
        }
    }

    /// 一批混着改值、删键、加键、重复键的操作，结果与逐条执行、与批量构建都一致。
    #[test]
    fn batch_edit_matches_sequential_and_build() {
        for seed in [11u64, 22, 33] {
            let mut rng = Rng(seed);
            let entries = sample_entries(&mut rng, 800);
            let mut store = MemStore::default();
            let root = build(&mut store, entries.clone()).unwrap();
            let mut model: BTreeMap<Vec<u8>, Vec<u8>> = entries.into_iter().collect();
            let keys: Vec<Vec<u8>> = model.keys().cloned().collect();
            let mut ops = Vec::new();
            for (index, key) in keys.iter().enumerate() {
                match index % 5 {
                    0 => {
                        let value = rng.bytes(20);
                        ops.push((key.clone(), Some(value.clone())));
                        model.insert(key.clone(), value);
                    }
                    1 => {
                        ops.push((key.clone(), None));
                        model.remove(key);
                    }
                    _ => {}
                }
            }
            for _ in 0..40 {
                let key = rng.bytes(12);
                let value = rng.bytes(10);
                ops.push((key.clone(), Some(value.clone())));
                model.insert(key, value);
            }
            // 重复键：后者生效，删除也算。
            let twice = rng.bytes(12);
            ops.push((twice.clone(), Some(b"first".to_vec())));
            ops.push((twice.clone(), Some(b"second".to_vec())));
            model.insert(twice, b"second".to_vec());
            let removed = rng.bytes(12);
            ops.push((removed.clone(), Some(b"x".to_vec())));
            ops.push((removed.clone(), None));
            model.remove(&removed);
            let revived = rng.bytes(12);
            ops.push((revived.clone(), None));
            ops.push((revived.clone(), Some(b"again".to_vec())));
            model.insert(revived, b"again".to_vec());

            let report = edit_batch(&mut store, root, ops.clone()).unwrap();
            assert_eq!(report.root, build_of(&model), "seed {seed}");
            assert_eq!(dump_all(&store, report.root), model, "seed {seed}");
            assert_eq!(report.root, seq_edit(&mut store, root, &ops), "seed {seed}");
        }
    }

    /// 空批不动树；空树上的批量走构建。
    #[test]
    fn batch_edit_handles_empty_input() {
        let mut store = MemStore::default();
        let report = edit_batch(&mut store, None, Vec::new()).unwrap();
        assert_eq!(
            report,
            BatchReport {
                root: None,
                stored: 0
            }
        );
        let entries = sample_entries(&mut Rng(9), 100);
        let mut expected = MemStore::default();
        let expected_root = build(&mut expected, entries.clone()).unwrap();
        let ops = entries
            .into_iter()
            .map(|(key, value)| (key, Some(value)))
            .collect();
        let report = edit_batch(&mut store, None, ops).unwrap();
        assert_eq!(report.root, expected_root);
        assert_eq!(store.map.len(), expected.map.len());
        assert_eq!(report.stored, store.map.len());
    }

    /// 大批量只写最终树上的节点：新写的每个节点都能从新根走到，
    /// 且与同内容的完整构建节点数相同。插入和改值不触发合并，
    /// 被后续操作取代的节点一个都不该出现。
    #[test]
    fn batch_edit_writes_only_reachable_nodes() {
        let mut rng = Rng(2024);
        let entries = sample_entries(&mut rng, 3000);
        let mut store = MemStore::default();
        let root = build(&mut store, entries.clone()).unwrap();
        let base: BTreeMap<Vec<u8>, Vec<u8>> = entries.into_iter().collect();
        let mut model = base.clone();
        let mut ops = Vec::new();
        for key in base.keys().take(300) {
            let value = rng.bytes(20);
            ops.push((key.clone(), Some(value.clone())));
            model.insert(key.clone(), value);
        }
        for _ in 0..1000 {
            let key = rng.bytes(15);
            let value = rng.bytes(12);
            ops.push((key.clone(), Some(value.clone())));
            model.insert(key, value);
        }
        let before: BTreeMap<NodeHash, ()> = store.map.keys().map(|hash| (*hash, ())).collect();
        let report = edit_batch(&mut store, root, ops).unwrap();
        assert_eq!(report.root, build_of(&model));
        let mut reachable = BTreeMap::new();
        mark(&store, report.root, &mut reachable);

        let mut fresh = MemStore::default();
        let fresh_root = build(&mut fresh, model.into_iter().collect()).unwrap();
        assert_eq!(fresh_root, report.root);
        assert_eq!(reachable.len(), fresh.map.len());
        // 新写的节点数与报告一致，且每个都能从新根走到（没有中间节点落盘）。
        assert_eq!(report.stored, store.map.len() - before.len());
        for hash in store.map.keys() {
            if before.contains_key(hash) {
                continue;
            }
            assert!(
                reachable.contains_key(hash),
                "unreachable node written: {hash:?}"
            );
        }
    }
}
