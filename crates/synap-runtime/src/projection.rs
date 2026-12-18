//! 组合投影。注册时把具名声明编译成无环的执行顺序，提交时只在变化的行上跑 Lua。
//! 连接复用两侧有序树，去重只多写一棵计数树。求和把有符号贡献折进投影自己的覆盖行。
//! 所有状态随目标根一起提交。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use synap_core::{
    encode_prefix, CanonicalValue, EntityId, IndexKey, KeyComponent, KeyScalar, ProjNamespace,
};
use synap_store::{NamespaceWrite, ProjChange, ProjRow, StoreError, World};

use crate::engine::{note, Issue};
use crate::manifest::Aggregate;
use crate::membership;
use crate::registry::{Definitions, ProjectionMeta, Registry};
use crate::{resolve, PluginError, Pool};

// 不能和 `namespace/name` 形式的任何插件声明重名，也不作为草稿的展示数据。
pub(crate) const INTERNAL: &str = "sys/flow/";

#[derive(Clone, Copy)]
enum Input {
    Entities,
    Rows(usize),
    Join {
        left: usize,
        right: usize,
        on: usize,
    },
}

impl Input {
    fn parents(self) -> impl Iterator<Item = usize> {
        match self {
            Self::Entities => [None, None],
            Self::Rows(source) => [Some(source), None],
            Self::Join { left, right, .. } => [Some(left), Some(right)],
        }
        .into_iter()
        .flatten()
    }
}

pub(crate) struct Stage {
    /// 在同一套 Definitions 中，提交线程和 Lua worker 共用这个拓扑下标。
    pub slot: usize,
    pub meta: ProjectionMeta,
    pub namespace: ProjNamespace,
    input: Input,
    materialized: bool,
    counts: Option<ProjNamespace>,
    aggregate: Option<Aggregate>,
    /// 公开投影的成员反查伴随树（聚合投影保持空树，成员判定仍只看覆盖值）。
    membership: Option<ProjNamespace>,
}

impl Stage {
    pub fn namespaces(&self) -> impl Iterator<Item = &ProjNamespace> {
        self.materialized
            .then_some(&self.namespace)
            .into_iter()
            .chain(&self.membership)
            .chain(&self.counts)
    }

    pub fn is_aggregate(&self) -> bool {
        self.aggregate.is_some()
    }

    pub fn can_recover_by_entity(&self) -> bool {
        // 私有流的 flat_map 后缀可能是展开槽位，去重后的后缀是覆盖值摘要。
        // 求和行的后缀是逻辑键摘要，不是来源实体，不能按实体把旧行领回去。
        self.materialized
            && self.counts.is_none()
            && !self.is_aggregate()
            && !self.namespace.proj_id.starts_with(INTERNAL)
    }
}

pub(crate) fn compile(
    defs: &Definitions,
    mut declarations: BTreeMap<String, ProjectionMeta>,
) -> Result<Vec<Stage>, PluginError> {
    let mut dependencies = BTreeMap::new();
    for (name, meta) in &declarations {
        let def = defs.projection_def(meta);
        let mut inputs = BTreeSet::new();
        for source in def.upstream.iter().chain(def.join.iter().map(|j| &j.0)) {
            let Some(parent) = declarations.get(source) else {
                return Err(PluginError::manifest(format!(
                    "projection `{name}`: unknown upstream projection `{source}`"
                )));
            };
            if parent.plugin != meta.plugin && !defs.projection_def(parent).index {
                return Err(PluginError::manifest(format!(
                    "projection `{name}`: `{source}` is private to plugin `{}`",
                    parent.plugin_id
                )));
            }
            inputs.insert(source.clone());
        }
        dependencies.insert(name.clone(), inputs);
    }
    let names = declarations.keys().cloned().collect();
    let order = resolve::topological(&names, &dependencies);
    if order.len() != names.len() {
        let visited = order.into_iter().collect();
        let blocked = names.difference(&visited).cloned().collect::<Vec<_>>();
        return Err(PluginError::manifest(format!(
            "projection dependency cycle blocks: {}",
            blocked.join(", ")
        )));
    }

    let mut slots = BTreeMap::new();
    let mut stages: Vec<Stage> = Vec::with_capacity(order.len());
    for name in order {
        let meta = declarations.remove(&name).expect("ordered declaration");
        let def = defs.projection_def(&meta);
        let input = match (&def.upstream, &def.join) {
            (None, _) => Input::Entities,
            (Some(source), None) => Input::Rows(slots[source]),
            (Some(source), Some((right, on))) => Input::Join {
                left: slots[source],
                right: slots[right],
                on: *on,
            },
        };
        let mut def_hash = defs.local_projection_hash(&meta);
        if def.upstream.is_some() {
            let mut hasher = blake3::Hasher::new();
            hasher.update(b"synap-flow-v1");
            hasher.update(&def_hash);
            for parent in input.parents() {
                hasher.update(&stages[parent].namespace.def_hash);
            }
            def_hash = *hasher.finalize().as_bytes();
        }
        let namespace = ProjNamespace {
            proj_id: if def.index {
                name.clone()
            } else {
                format!("{INTERNAL}{name}")
            },
            def_hash,
        };
        let slot = stages.len();
        slots.insert(name.clone(), slot);
        let member_index = def.index.then(|| membership::companion(&namespace));
        stages.push(Stage {
            slot,
            meta,
            namespace,
            input,
            materialized: def.index,
            counts: def.distinct.then(|| ProjNamespace {
                proj_id: format!("{INTERNAL}counts/{name}"),
                def_hash,
            }),
            aggregate: def.aggregate,
            membership: member_index,
        });
    }
    // 不为无人消费的私有流建树。只有连接的输入需要按前缀取回未变的另一侧。
    // 被用到的求和要把上一组状态留在自己的行里，所以即使私有也得落盘。
    let mut needed: Vec<_> = stages.iter().map(|s| s.materialized).collect();
    for i in (0..stages.len()).rev() {
        if !needed[i] {
            stages[i].counts = None;
            continue;
        }
        if stages[i].aggregate.is_some() {
            stages[i].materialized = true;
        }
        let input = stages[i].input;
        for parent in input.parents() {
            needed[parent] = true;
            stages[parent].materialized |= matches!(input, Input::Join { .. });
        }
    }
    Ok(stages)
}

// IndexKey 的物理后缀必须是合法 EntityId。和定义块一样用域分隔的确定性摘要，
// 不创建实体。普通派生行按输入路径区分，distinct 行则按逻辑键和覆盖值区分。
fn suffix(domain: &[u8], first: &[u8], second: &[u8]) -> EntityId {
    let mut hash = blake3::Hasher::new();
    hash.update(domain);
    hash.update(first);
    hash.update(second);
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&hash.finalize().as_bytes()[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x70;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    EntityId::try_from_bytes(bytes).expect("version bits are set")
}

pub(crate) fn output_slot(input: EntityId, slot: usize) -> EntityId {
    suffix(
        b"synap-slot",
        input.as_bytes(),
        &(slot as u64).to_le_bytes(),
    )
}

type Rows = BTreeMap<IndexKey, Vec<u8>>;

/// 同一物理键的覆盖值改变时，旧值在 removed，新值在 added。传到存储层才合成一次 Put。
#[derive(Default)]
pub(crate) struct Delta {
    pub removed: Rows,
    pub added: Rows,
}

impl Delta {
    pub fn extend(&mut self, mut before: Rows, after: Rows) {
        for (key, value) in after {
            if before.get(&key) == Some(&value) {
                before.remove(&key);
            } else {
                self.added.insert(key, value);
            }
        }
        self.removed.extend(before);
    }

    fn cancel_unchanged(&mut self) {
        self.removed.retain(|key, old| {
            if self.added.get(key) == Some(old) {
                self.added.remove(key);
                false
            } else {
                true
            }
        });
    }

    fn write(self, namespace: &ProjNamespace, build: bool, writes: &mut Vec<NamespaceWrite>) {
        if !build && self.removed.is_empty() && self.added.is_empty() {
            return;
        }
        let mut ops = Vec::with_capacity(self.added.len());
        ops.extend(
            self.removed
                .into_keys()
                .filter(|k| !self.added.contains_key(k))
                .map(|key| ProjChange::Delete { key }),
        );
        ops.extend(
            self.added
                .into_iter()
                .map(|(key, value)| ProjChange::Put { key, value }),
        );
        writes.push(NamespaceWrite {
            namespace: namespace.clone(),
            ops,
        });
    }

    fn snapshot(&self, world: &World<'_>, stage: &Stage) -> Result<Self, StoreError> {
        let mut added: Rows = world
            .rows(&stage.namespace)?
            .into_iter()
            .filter(|row| !self.removed.contains_key(&row.key))
            .map(|row| (row.key, row.value))
            .collect();
        added.extend(self.added.iter().map(|(k, v)| (k.clone(), v.clone())));
        Ok(Self {
            added,
            ..Self::default()
        })
    }
}

/// 新装的下游需要已有上游的全量结果，旧消费者仍只接收增量。反向传播这两种
/// 需求，遇到可复用的树就停；纯变换的私有流不占卷里的命名空间。
#[derive(Default, Clone, Copy)]
struct Demand {
    delta: bool,
    full: bool,
    stored: bool,
}

fn demands(stages: &[Stage], world: &World<'_>) -> Vec<Demand> {
    let mut demand = vec![Demand::default(); stages.len()];
    for (slot, stage) in stages.iter().enumerate().rev() {
        let d = &mut demand[slot];
        d.stored = stage.materialized && world.has(&stage.namespace);
        d.delta |= d.stored || stage.counts.as_ref().is_some_and(|ns| world.has(ns));
        d.full |= stage.namespaces().any(|ns| !world.has(ns));
        let propagate = *d;
        for source in stage.input.parents() {
            demand[source].delta |= propagate.delta;
            demand[source].full |= propagate.full && !propagate.stored;
        }
    }
    demand
}

pub(crate) fn plan(
    stages: &[Stage],
    world: &World<'_>,
    pool: &Pool,
    notes: &Mutex<Vec<Issue>>,
    writes: &mut Vec<NamespaceWrite>,
    mut entities: impl FnMut(&Stage, bool) -> Result<Delta, StoreError>,
) -> Result<(), StoreError> {
    let demand = demands(stages, world);
    let mut deltas = Vec::with_capacity(stages.len());
    let mut full = Vec::new();
    if demand.iter().any(|d| d.full) {
        full.resize_with(stages.len(), Delta::default);
    }
    for (i, stage) in stages.iter().enumerate() {
        let mut evaluate = |inputs: &[Delta], build| {
            let mut output = match stage.input {
                Input::Entities => entities(stage, build)?,
                input => {
                    let mut mapper = Mapper::new(pool, notes, stage);
                    match input {
                        Input::Rows(source) => mapper.unary(&stages[source], &inputs[source])?,
                        Input::Join { left, right, on } => mapper.join(
                            (!build).then_some(world),
                            on,
                            (&stages[left], &inputs[left]),
                            (&stages[right], &inputs[right]),
                        )?,
                        Input::Entities => unreachable!(),
                    }
                    mapper.finish()?
                }
            };
            if let Some(counts) = &stage.counts {
                output = distinct(world, counts, output, build, writes)?;
            }
            if stage.aggregate.is_some() {
                output = sum_groups(world, &stage.namespace, output, build)?;
            }
            Ok::<_, StoreError>(output)
        };
        let d = demand[i];
        let delta = if d.delta {
            evaluate(&deltas, false)?
        } else {
            Delta::default()
        };
        if d.full {
            full[i] = if d.stored {
                delta.snapshot(world, stage)?
            } else {
                evaluate(&full[..i], true)?
            };
        }
        deltas.push(delta);
    }
    for (i, stage) in stages.iter().enumerate() {
        if !stage.materialized {
            continue;
        }
        let delta = std::mem::take(&mut deltas[i]);
        let build = !demand[i].stored;
        let output = if build {
            std::mem::take(&mut full[i])
        } else {
            delta
        };
        let complete = if build {
            None
        } else {
            full.get(i).map(|snapshot| &snapshot.added)
        };
        let companion = if let Some(namespace) = &stage.membership {
            Some((
                namespace,
                companion_changes(world, namespace, &output, build, complete)?,
            ))
        } else {
            None
        };
        output.write(&stage.namespace, build, writes);
        if let Some((namespace, (changes, build_index))) = companion {
            changes.write(namespace, build_index, writes);
        }
    }
    Ok(())
}

fn companion_rows(rows: &Rows) -> Rows {
    rows.iter()
        .filter_map(|(key, value)| {
            membership::covering_id(value)
                .map(|member| (membership::entry(key, member), Vec::new()))
        })
        .collect()
}

fn companion_delta(public: &Delta) -> Delta {
    let before: Rows = public
        .removed
        .iter()
        .filter_map(|(key, value)| {
            membership::covering_id(value)
                .map(|member| (membership::entry(key, member), Vec::new()))
        })
        .collect();
    let after: Rows = public
        .added
        .iter()
        .filter_map(|(key, value)| {
            membership::covering_id(value)
                .map(|member| (membership::entry(key, member), Vec::new()))
        })
        .collect();
    let mut delta = Delta::default();
    delta.extend(before, after);
    delta
}

/// 公开投影缺伴随树时从它现有的整组行一次性补建；已有伴随树时只跟随差分。
fn companion_changes(
    world: &World<'_>,
    namespace: &ProjNamespace,
    public: &Delta,
    build_public: bool,
    complete: Option<&Rows>,
) -> Result<(Delta, bool), StoreError> {
    let existing = world.has(namespace);
    let mut delta = Delta::default();
    if build_public || !existing {
        let after = if build_public {
            companion_rows(&public.added)
        } else {
            companion_rows(complete.ok_or(StoreError::CorruptValue)?)
        };
        let before = if build_public && existing {
            world
                .rows(namespace)?
                .into_iter()
                .map(|row| (row.key, row.value))
                .collect()
        } else {
            Rows::new()
        };
        delta.extend(before, after);
    } else {
        delta = companion_delta(public);
    }
    Ok((delta, !existing))
}

fn distinct(
    world: &World<'_>,
    counts: &ProjNamespace,
    input: Delta,
    build: bool,
    writes: &mut Vec<NamespaceWrite>,
) -> Result<Delta, StoreError> {
    let mut changes = BTreeMap::<(IndexKey, Vec<u8>), i64>::new();
    for (rows, sign) in [(input.removed, -1), (input.added, 1)] {
        for (mut key, value) in rows {
            key.entity = suffix(b"synap-distinct", &value, &[]);
            let change = changes.entry((key, value)).or_default();
            *change = change.checked_add(sign).ok_or(StoreError::CorruptValue)?;
        }
    }
    let mut result = Delta::default();
    let mut ops = Vec::new();
    let write_counts = build != world.has(counts);
    for ((key, value), delta) in changes {
        if delta == 0 {
            continue;
        }
        let before = if build {
            0
        } else {
            match world.row(counts, &key)? {
                Some(bytes) => {
                    u64::from_be_bytes(bytes.try_into().map_err(|_| StoreError::CorruptValue)?)
                }
                None => 0,
            }
        };
        let after = before.checked_add_signed(delta).ok_or_else(|| {
            StoreError::Worker(format!(
                "{}: invalid distinct count {before} + {delta}",
                counts.proj_id
            ))
        })?;
        if write_counts {
            if after == 0 {
                ops.push(ProjChange::Delete { key: key.clone() });
            } else {
                ops.push(ProjChange::Put {
                    key: key.clone(),
                    value: after.to_be_bytes().to_vec(),
                });
            }
        }
        if before == 0 {
            result.added.insert(key, value);
        } else if after == 0 {
            result.removed.insert(key, value);
        }
    }
    if write_counts && (build || !ops.is_empty()) {
        writes.push(NamespaceWrite {
            namespace: counts.clone(),
            ops,
        });
    }
    Ok(result)
}

/// 把映射出的有符号整数按完整逻辑键折进一行 `{ count, sum }`。
///
/// 上一组直接点查本投影的覆盖行，后缀由命名空间和逻辑键决定。
/// 同一批里先用更宽的中间和折贡献，再和旧组相加，最后才收窄到 `i64`。
fn sum_groups(
    world: &World<'_>,
    namespace: &ProjNamespace,
    input: Delta,
    build: bool,
) -> Result<Delta, StoreError> {
    let reject =
        |detail: &str| StoreError::Worker(format!("{}: aggregate sum {detail}", namespace.proj_id));
    let mut groups: BTreeMap<Vec<KeyComponent>, (i64, i128)> = BTreeMap::new();
    for (rows, sign) in [(input.removed, -1i64), (input.added, 1)] {
        for (key, value) in rows {
            let CanonicalValue::Int(contribution) = CanonicalValue::decode(&value)? else {
                return Err(StoreError::CorruptValue);
            };
            let slot = groups.entry(key.parts).or_default();
            slot.0 = slot.0.checked_add(sign).ok_or_else(|| reject("overflow"))?;
            let delta = i128::from(contribution) * i128::from(sign);
            slot.1 = slot
                .1
                .checked_add(delta)
                .ok_or_else(|| reject("overflow"))?;
        }
    }

    let mut result = Delta::default();
    for (parts, (count_delta, sum_delta)) in groups {
        if count_delta == 0 && sum_delta == 0 {
            continue;
        }
        let key = sum_key(namespace, parts)?;
        let (before_bytes, before_count, before_sum) = if build {
            (None, 0i64, 0i128)
        } else {
            match world.row(namespace, &key)? {
                None => (None, 0, 0),
                Some(bytes) => {
                    let (count, sum) = decode_cover(&bytes)?;
                    (Some(bytes), count, i128::from(sum))
                }
            }
        };
        let after_count = before_count
            .checked_add(count_delta)
            .ok_or_else(|| reject("overflow"))?;
        let after_sum = before_sum
            .checked_add(sum_delta)
            .ok_or_else(|| reject("overflow"))?;
        if after_count < 0 || (after_count == 0 && after_sum != 0) {
            return Err(reject("state diverged"));
        }
        let after_bytes = if after_count == 0 {
            None
        } else {
            let sum = i64::try_from(after_sum).map_err(|_| reject("overflow"))?;
            Some(cover_bytes(after_count, sum))
        };
        if before_bytes == after_bytes {
            continue;
        }
        if let Some(bytes) = before_bytes {
            result.removed.insert(key.clone(), bytes);
        }
        if let Some(bytes) = after_bytes {
            result.added.insert(key, bytes);
        }
    }
    Ok(result)
}

fn cover_bytes(count: i64, sum: i64) -> Vec<u8> {
    CanonicalValue::Map(BTreeMap::from([
        ("count".to_owned(), CanonicalValue::Int(count)),
        ("sum".to_owned(), CanonicalValue::Int(sum)),
    ]))
    .encode()
}

pub(crate) fn decode_cover(bytes: &[u8]) -> Result<(i64, i64), StoreError> {
    let CanonicalValue::Map(map) =
        CanonicalValue::decode(bytes).map_err(|_| StoreError::CorruptValue)?
    else {
        return Err(StoreError::CorruptValue);
    };
    if map.len() != 2 {
        return Err(StoreError::CorruptValue);
    }
    let count = match map.get("count") {
        Some(CanonicalValue::Int(n)) if *n > 0 => *n,
        _ => return Err(StoreError::CorruptValue),
    };
    let sum = match map.get("sum") {
        Some(CanonicalValue::Int(n)) => *n,
        _ => return Err(StoreError::CorruptValue),
    };
    Ok((count, sum))
}

/// 与普通索引共用有序键编码；组没有唯一来源实体，因此需要一个稳定的物理后缀。
pub(crate) fn sum_key(
    namespace: &ProjNamespace,
    parts: Vec<KeyComponent>,
) -> Result<IndexKey, StoreError> {
    let id = suffix(b"synap-sum", &encode_prefix(namespace, &parts)?, &[]);
    Ok(IndexKey::new(parts, id))
}

/// 只在宿主侧保留物理身份。单个输入参与多次配对时共用解码结果。
struct Row {
    path: blake3::Hash,
    record: CanonicalValue,
}

impl Row {
    fn decode(stage: &Stage, key: &IndexKey, bytes: &[u8]) -> Result<Self, StoreError> {
        let path = blake3::hash(&key.encode(&stage.namespace)?);
        let parts = key
            .parts
            .iter()
            .map(|part| match &part.scalar {
                KeyScalar::Null => CanonicalValue::Null,
                KeyScalar::Bool(b) => CanonicalValue::Bool(*b),
                KeyScalar::Int(n) => CanonicalValue::Int(*n),
                KeyScalar::Text(s) => CanonicalValue::String(s.clone()),
                KeyScalar::Bytes(b) => CanonicalValue::Bytes(b.clone()),
                KeyScalar::Ref(id) => CanonicalValue::Ref(*id),
            })
            .collect();
        Ok(Self {
            path,
            record: CanonicalValue::Map(BTreeMap::from([
                ("key".into(), CanonicalValue::List(parts)),
                ("value".into(), CanonicalValue::decode(bytes)?),
            ])),
        })
    }
}

#[derive(Default)]
struct Side {
    removed: Vec<Arc<Row>>,
    added: Vec<Arc<Row>>,
}

const MAX_JOIN_PAIRS: usize = 65_536;
const JOB_BATCH: usize = 128;

struct Mapping {
    remove: bool,
    left: Arc<Row>,
    right: Option<Arc<Row>>,
}

struct Mapper<'a> {
    pool: &'a Pool,
    notes: &'a Mutex<Vec<Issue>>,
    stage: &'a Stage,
    pending: Vec<Mapping>,
    output: Delta,
}

impl<'a> Mapper<'a> {
    fn new(pool: &'a Pool, notes: &'a Mutex<Vec<Issue>>, stage: &'a Stage) -> Self {
        Self {
            pool,
            notes,
            stage,
            pending: Vec::new(),
            output: Delta::default(),
        }
    }

    fn unary(&mut self, source: &Stage, delta: &Delta) -> Result<(), StoreError> {
        for (remove, rows) in [(true, &delta.removed), (false, &delta.added)] {
            for (key, bytes) in rows {
                self.enqueue(Mapping {
                    remove,
                    left: Arc::new(Row::decode(source, key, bytes)?),
                    right: None,
                })?;
            }
        }
        Ok(())
    }

    fn join(
        &mut self,
        world: Option<&World<'_>>,
        on: usize,
        left: (&Stage, &Delta),
        right: (&Stage, &Delta),
    ) -> Result<(), StoreError> {
        let mut groups = BTreeMap::<&[KeyComponent], [Side; 2]>::new();
        for (i, (stage, delta)) in [left, right].into_iter().enumerate() {
            for (remove, rows) in [(true, &delta.removed), (false, &delta.added)] {
                for (key, bytes) in rows {
                    let Some(prefix) = key.parts.get(..on) else {
                        note(
                            self.notes,
                            format!("projection {}", self.stage.meta.name),
                            format!(
                                "join on {on}: `{}` emitted a key with only {} components",
                                stage.meta.name,
                                key.parts.len()
                            ),
                        );
                        continue;
                    };
                    let side = &mut groups.entry(prefix).or_default()[i];
                    let dest = if remove {
                        &mut side.removed
                    } else {
                        &mut side.added
                    };
                    dest.push(Arc::new(Row::decode(stage, key, bytes)?));
                }
            }
        }
        for (prefix, [l, r]) in groups {
            let unchanged = |(stage, delta): (&Stage, &Delta),
                             removed: usize|
             -> Result<Vec<ProjRow>, StoreError> {
                let Some(world) = world else {
                    return Ok(Vec::new());
                };
                let mut old =
                    world.prefix(&stage.namespace, prefix, MAX_JOIN_PAIRS + 1 + removed)?;
                old.retain(|row| !delta.removed.contains_key(&row.key));
                Ok(old)
            };
            // 只有一侧变动且另一侧没有匹配时，不要回读整组同侧行。
            let (ls, rs) = if r.added.is_empty() && r.removed.is_empty() {
                let rs = unchanged(right, 0)?;
                if rs.is_empty() {
                    continue;
                }
                (unchanged(left, l.removed.len())?, rs)
            } else {
                let ls = unchanged(left, l.removed.len())?;
                if ls.is_empty() && l.added.is_empty() && l.removed.is_empty() {
                    continue;
                }
                (ls, unchanged(right, r.removed.len())?)
            };
            let sizes = (ls.len() + l.added.len(), rs.len() + r.added.len());
            if sizes.0.saturating_mul(sizes.1) > MAX_JOIN_PAIRS {
                return Err(StoreError::Worker(format!(
                    "projection `{}` join: {} × {} rows for one key exceeds {MAX_JOIN_PAIRS} pairs",
                    self.stage.meta.name, sizes.0, sizes.1
                )));
            }
            // 分开未变配对和两侧同批变化的配对。等价于 ΔL⋈R旧 + L新⋈ΔR，
            // 但不会让 Lua 看到只存在于中间步骤的 (新左, 旧右)。
            for (remove, lc, rc) in [(true, &l.removed, &r.removed), (false, &l.added, &r.added)] {
                for a in lc {
                    for b in rc {
                        self.pair(remove, a, b)?;
                    }
                }
                if !lc.is_empty() {
                    for b in &rs {
                        let b = Arc::new(Row::decode(right.0, &b.key, &b.value)?);
                        for a in lc {
                            self.pair(remove, a, &b)?;
                        }
                    }
                }
                if !rc.is_empty() {
                    for a in &ls {
                        let a = Arc::new(Row::decode(left.0, &a.key, &a.value)?);
                        for b in rc {
                            self.pair(remove, &a, b)?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn pair(&mut self, remove: bool, left: &Arc<Row>, right: &Arc<Row>) -> Result<(), StoreError> {
        self.enqueue(Mapping {
            remove,
            left: Arc::clone(left),
            right: Some(Arc::clone(right)),
        })
    }

    fn enqueue(&mut self, mapping: Mapping) -> Result<(), StoreError> {
        self.pending.push(mapping);
        if self.pending.len() == JOB_BATCH {
            self.flush()?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), StoreError> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let slot = self.stage.slot;
        let jobs = self
            .pending
            .drain(..)
            .map(|input| {
                move |registry: &Registry| {
                    let meta = &registry.definitions().projections[slot].meta;
                    let path = match &input.right {
                        None => suffix(b"synap-unary", input.left.path.as_bytes(), &[]),
                        Some(right) => suffix(
                            b"synap-pair",
                            input.left.path.as_bytes(),
                            right.path.as_bytes(),
                        ),
                    };
                    let rows = registry
                        .derived_rows(
                            meta,
                            path,
                            &input.left.record,
                            input.right.as_ref().map(|row| &row.record),
                        )
                        .map_err(|e| e.to_string());
                    (input.remove, rows)
                }
            })
            .collect();
        for result in self.pool.run_many(jobs) {
            let (remove, rows) = result.map_err(|e| StoreError::Worker(e.to_string()))?;
            match rows {
                Ok(rows) if remove => self.output.removed.extend(rows),
                Ok(rows) => self.output.added.extend(rows),
                Err(error) if self.stage.is_aggregate() => {
                    return Err(StoreError::Worker(format!(
                        "{}: aggregate sum left out a contribution: {error}",
                        self.stage.meta.name
                    )));
                }
                Err(error) => note(
                    self.notes,
                    format!("projection {}", self.stage.meta.name),
                    format!("left out of projection `{}`: {error}", self.stage.meta.name),
                ),
            }
        }
        Ok(())
    }

    fn finish(mut self) -> Result<Delta, StoreError> {
        self.flush()?;
        self.output.cancel_unchanged();
        Ok(self.output)
    }
}
