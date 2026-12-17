//! 候选定义集的统一解析。
//!
//! 已存定义、收件箱、安装、导入和同步帧最终都落成同一种输入：一组
//! [`DefinitionRecord`]。这里不再各走各的路径，而是统一做三步：
//!
//! 1. **归属**：一条定义只能由一个插件声明；同一批里重复的后来者被挡下。
//! 2. **依赖**：定义之间的引用先收集成图（[`DefinitionRecord::references`]），
//!    再验证整批是否可满足。缺依赖、成环和源码本身坏掉分别诊断，并沿反向
//!    边停用依赖它们的插件，不牵连无关插件。
//! 3. **加载**：其余插件按依赖顺序合成源码并加载，最后建出注册表。
//!
//! 这里只回答"这批定义里哪些能一起生效"，不改任何根，也不替同步决定谁
//! 生效：调用方拿 [`Rejection`] 自行展示或转为错误。T20 的同步候选集校验
//! 直接使用 [`resolve`] 与 [`registry_from_records`]。

use std::collections::{BTreeMap, BTreeSet};

use crate::error::PluginError;
use crate::plugin::{Plugin, HOST_API};
use crate::registry::{Definitions, Registry};
use crate::revision::{self, DefKey, DefinitionRecord};

/// 插件被挡下的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectKind {
    /// 同一条定义被两个插件声明。
    Ownership,
    /// 引用的定义不在候选集里，或它的提供者已被停用。
    MissingDependency,
    /// 一组插件互相依赖。
    Cycle,
    /// 定义本身合成、加载或校验失败。
    InvalidPlugin,
}

impl RejectKind {
    /// 给人看的短名，用于诊断消息。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ownership => "ownership conflict",
            Self::MissingDependency => "missing dependency",
            Self::Cycle => "dependency cycle",
            Self::InvalidPlugin => "invalid plugin",
        }
    }
}

/// 一个插件被挡下的诊断。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejection {
    /// 被挡下的插件 id。
    pub owner: String,
    /// 原因分类。
    pub kind: RejectKind,
    /// 具体说明：缺哪条定义、环上有谁、加载时的错误原文。
    pub detail: String,
}

impl std::fmt::Display for Rejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.kind.as_str(), self.detail)
    }
}

/// 一组候选定义的解析结果。只描述判定，不持有 Lua 状态。
#[derive(Debug, Default)]
pub struct Resolution {
    groups: BTreeMap<String, Vec<DefinitionRecord>>,
    deps: BTreeMap<String, BTreeSet<String>>,
    dependents: BTreeMap<String, BTreeSet<String>>,
    order: Vec<String>,
    rejected: Vec<Rejection>,
}

impl Resolution {
    /// 可生效的插件，按依赖先后（被依赖者在前，`std` 恒在首位）。
    pub fn order(&self) -> &[String] {
        &self.order
    }

    /// 逐插件的诊断，按插件 id 排序。
    pub fn rejected(&self) -> &[Rejection] {
        &self.rejected
    }

    /// 这个插件是否在这批候选里生效。
    pub fn contains(&self, owner: &str) -> bool {
        self.order.iter().any(|id| id == owner)
    }

    /// 该插件被挡下的原因。
    pub fn rejection(&self, owner: &str) -> Option<&Rejection> {
        self.rejected.iter().find(|item| item.owner == owner)
    }

    /// 全部诊断的合并文本，按 id 排序。
    pub fn diagnostics(&self) -> String {
        self.rejected
            .iter()
            .map(|item| format!("plugin `{}`: {item}", item.owner))
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// 某个插件这批定义合成出的源码。
    fn source(&self, owner: &str) -> Option<String> {
        let records = self.groups.get(owner)?;
        Some(revision::synthesize(owner, HOST_API, records))
    }

    /// 停用一批插件，再沿反向边停用依赖它们的插件。重复调用安全。
    ///
    /// 先写下所有直接原因（缺依赖、环、坏源码），再做一次传染：否则先处理的
    /// 环成员会把其它成员的"在环上"诊断覆盖成"依赖了被停用的插件"。
    fn reject_all(&mut self, seeds: Vec<(String, RejectKind, String)>) {
        for (owner, kind, detail) in seeds {
            if self.rejected.iter().any(|item| item.owner == owner) {
                continue;
            }
            self.rejected.push(Rejection {
                owner: owner.clone(),
                kind,
                detail,
            });
            self.order.retain(|id| id != &owner);
        }
        let mut queue: Vec<String> = self
            .rejected
            .iter()
            .map(|item| item.owner.clone())
            .collect();
        while let Some(bad) = queue.pop() {
            for dependent in self.dependents.get(&bad).cloned().unwrap_or_default() {
                if self.rejected.iter().any(|item| item.owner == dependent) {
                    continue;
                }
                self.rejected.push(Rejection {
                    owner: dependent.clone(),
                    kind: RejectKind::MissingDependency,
                    detail: format!("depends on disabled plugin `{bad}`"),
                });
                self.order.retain(|id| id != &dependent);
                queue.push(dependent);
            }
        }
        self.rejected
            .sort_by(|left, right| left.owner.cmp(&right.owner));
    }

    /// 停用一个插件并传播。加载阶段发现新坏插件时用。
    fn reject(&mut self, owner: impl Into<String>, kind: RejectKind, detail: impl Into<String>) {
        self.reject_all(vec![(owner.into(), kind, detail.into())]);
    }
}

/// 用候选定义覆盖已存定义，得到一份有序的候选序列。
///
/// 候选按插件整组替换已存定义（新版声明里删掉的定义不会残留），其余已存定义
/// 原样保留；输出里已存的在前，候选按调用方给的顺序在后。归属冲突按这个顺序
/// 决定先到者，与文件遍历顺序无关。
pub fn overlay(
    stored: impl IntoIterator<Item = DefinitionRecord>,
    candidates: impl IntoIterator<Item = Vec<DefinitionRecord>>,
) -> Vec<DefinitionRecord> {
    let mut records: Vec<DefinitionRecord> = stored.into_iter().collect();
    let mut replaced = BTreeSet::new();
    let mut appended = Vec::new();
    for group in candidates {
        if let Some(first) = group.first() {
            replaced.insert(first.owner().to_owned());
        }
        appended.extend(group);
    }
    records.retain(|record| !replaced.contains(record.owner()));
    records.extend(appended);
    records
}

/// 解析一组候选定义：先收集归属与引用，再判定可满足集合。
///
/// 输入里同一个 `DefKey` 被两个插件声明时，序列中先出现的保留，后来者记
/// [`RejectKind::Ownership`]。调用方用 [`overlay`] 固定"已存在先于新候选"。
pub fn resolve(records: impl IntoIterator<Item = DefinitionRecord>) -> Resolution {
    let mut groups: BTreeMap<String, BTreeMap<DefKey, DefinitionRecord>> = BTreeMap::new();
    let mut providers: BTreeMap<DefKey, String> = BTreeMap::new();
    let mut banned: Vec<(String, RejectKind, String)> = Vec::new();
    for record in records {
        let owner = record.owner().to_owned();
        let key = record.key().clone();
        match providers.get(&key) {
            Some(previous) if previous != &owner => {
                banned.push((
                    owner,
                    RejectKind::Ownership,
                    format!("`{key}` is also declared by plugin `{previous}`"),
                ));
            }
            Some(_) => {}
            None => {
                providers.insert(key.clone(), owner.clone());
                groups.entry(owner).or_default().insert(key, record);
            }
        }
    }
    let mut banned_owners: BTreeSet<String> =
        banned.iter().map(|(owner, _, _)| owner.clone()).collect();

    // 依赖图覆盖全部候选（包括刚被归属冲突挡下的插件），这样停用时能沿
    // 反向边找到依赖它的插件；真正的生效集合最后才按 `banned_owners` 过滤。
    let mut deps: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut dependents: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for owner in groups.keys() {
        deps.entry(owner.clone()).or_default();
        dependents.entry(owner.clone()).or_default();
    }
    for (owner, records) in &groups {
        if banned_owners.contains(owner) {
            continue;
        }
        let mut missing = BTreeSet::new();
        for record in records.values() {
            for reference in record.references() {
                match providers.get(&reference) {
                    Some(provider) if provider != owner => {
                        deps.get_mut(owner)
                            .expect("owner indexed above")
                            .insert(provider.clone());
                        dependents
                            .get_mut(provider)
                            .expect("provider indexed above")
                            .insert(owner.clone());
                    }
                    Some(_) => {}
                    None => {
                        missing.insert(reference);
                    }
                }
            }
        }
        if !missing.is_empty() {
            let names = missing
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("`, `");
            banned.push((
                owner.clone(),
                RejectKind::MissingDependency,
                format!("missing dependency `{names}`"),
            ));
            banned_owners.insert(owner.clone());
        }
    }

    // 环只可能出现在没被前面两步挡下的插件之间。先在候选上做拓扑排序，
    // 排不进去的再区分"真的在环上"和"只是依赖了环上的插件"。
    let remaining: BTreeSet<String> = groups
        .keys()
        .filter(|owner| !banned_owners.contains(*owner))
        .cloned()
        .collect();
    let ordered = topological(&remaining, &deps);
    if ordered.len() != remaining.len() {
        let placed: BTreeSet<&String> = ordered.iter().collect();
        let leftover: Vec<String> = remaining
            .iter()
            .filter(|owner| !placed.contains(owner))
            .cloned()
            .collect();
        for owner in leftover {
            if let Some(path) = cycle_path(&owner, &dependents, &remaining) {
                banned.push((owner.clone(), RejectKind::Cycle, path.join(" -> ")));
                banned_owners.insert(owner);
            }
        }
    }

    // 生效集合去掉被挡下的插件；依赖图保留完整，停用才能传染到下游。
    let groups: BTreeMap<String, Vec<DefinitionRecord>> = groups
        .into_iter()
        .filter(|(owner, _)| !banned_owners.contains(owner))
        .map(|(owner, records)| (owner, records.into_values().collect()))
        .collect();
    let mut resolution = Resolution {
        groups,
        deps,
        dependents,
        order: Vec::new(),
        rejected: Vec::new(),
    };
    banned.sort_by(|left, right| left.0.cmp(&right.0));
    resolution.reject_all(banned);
    // 传染停用的插件也要从生效集合里拿掉，否则会按依赖顺序重建出来。
    let rejected: BTreeSet<&String> = resolution.rejected.iter().map(|item| &item.owner).collect();
    let active: BTreeSet<String> = resolution
        .groups
        .keys()
        .filter(|owner| !rejected.contains(owner))
        .cloned()
        .collect();
    resolution.order = topological(&active, &resolution.deps);
    resolution
}

/// 从一组定义建注册表：解析候选集，只加载可生效的部分。
///
/// 返回的 [`Resolution`] 里既有失败于依赖判定的插件，也有加载阶段才发现
/// 坏掉的插件；调用方据此记录诊断。任何一个插件坏了都不会连累无关插件。
pub fn registry_from_records(
    records: impl IntoIterator<Item = DefinitionRecord>,
) -> Result<(Registry, Resolution), PluginError> {
    let mut resolution = resolve(records);
    loop {
        let candidates = resolution.order.clone();
        let mut loaded = Vec::with_capacity(candidates.len());
        let mut failure = None;
        for owner in &candidates {
            let Some(source) = resolution.source(owner) else {
                continue;
            };
            match Plugin::load(source.as_bytes()) {
                Ok(plugin) => loaded.push(plugin),
                Err(error) => {
                    failure = Some((owner.clone(), error));
                    break;
                }
            }
        }
        if let Some((owner, error)) = failure {
            resolution.reject(owner, RejectKind::InvalidPlugin, error.to_string());
            continue;
        }
        match Definitions::from_plugins(loaded) {
            Ok(definitions) => {
                let registry = Registry::from_definitions(definitions)?;
                return Ok((registry, resolution));
            }
            Err(error) => match attribute_failure(&resolution) {
                Some(owner) => {
                    resolution.reject(owner, RejectKind::InvalidPlugin, error.to_string());
                }
                None => return Err(error),
            },
        }
    }
}

/// 跨插件校验失败时，按拓扑顺序逐个加入，找出第一个把整组带坏的插件。
fn attribute_failure(resolution: &Resolution) -> Option<String> {
    let mut accepted: Vec<String> = Vec::new();
    for owner in &resolution.order {
        let mut sources: Vec<String> = accepted
            .iter()
            .filter_map(|id| resolution.source(id))
            .collect();
        let Some(own) = resolution.source(owner) else {
            return Some(owner.clone());
        };
        sources.push(own);
        let borrowed: Vec<&[u8]> = sources.iter().map(String::as_bytes).collect();
        match Definitions::load(borrowed) {
            Ok(_) => accepted.push(owner.clone()),
            Err(_) => return Some(owner.clone()),
        }
    }
    None
}

/// 依赖在前的确定性顺序：`std` 最先，其余按 id。`deps` 里不在 `nodes` 的边忽略。
pub(crate) fn topological(
    nodes: &BTreeSet<String>,
    deps: &BTreeMap<String, BTreeSet<String>>,
) -> Vec<String> {
    let mut indegree: BTreeMap<String, usize> = BTreeMap::new();
    let mut waiters: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for node in nodes {
        let mut count = 0;
        for dependency in deps.get(node).into_iter().flatten() {
            if nodes.contains(dependency) {
                count += 1;
                waiters
                    .entry(dependency.clone())
                    .or_default()
                    .push(node.clone());
            }
        }
        indegree.insert(node.clone(), count);
    }
    let mut ready: BTreeSet<(bool, String)> = indegree
        .iter()
        .filter(|(_, count)| **count == 0)
        .map(|(node, _)| (node != crate::plugin::STD_PLUGIN, node.clone()))
        .collect();
    let mut order = Vec::with_capacity(nodes.len());
    while let Some((_, node)) = ready.pop_first() {
        for waiter in waiters.get(&node).cloned().unwrap_or_default() {
            let count = indegree.get_mut(&waiter).expect("waiter indexed");
            *count -= 1;
            if *count == 0 {
                ready.insert((waiter != crate::plugin::STD_PLUGIN, waiter));
            }
        }
        order.push(node);
    }
    order
}

/// 从 `start` 沿依赖方向走回自己，返回环上的插件。
fn cycle_path(
    start: &str,
    dependents: &BTreeMap<String, BTreeSet<String>>,
    nodes: &BTreeSet<String>,
) -> Option<Vec<String>> {
    fn walk(
        current: &str,
        start: &str,
        dependents: &BTreeMap<String, BTreeSet<String>>,
        nodes: &BTreeSet<String>,
        path: &mut Vec<String>,
        seen: &mut BTreeSet<String>,
    ) -> bool {
        for next in dependents.get(current).into_iter().flatten() {
            if !nodes.contains(next) {
                continue;
            }
            if next == start {
                path.push(start.to_owned());
                return true;
            }
            if !seen.insert(next.clone()) {
                continue;
            }
            path.push(next.clone());
            if walk(next, start, dependents, nodes, path, seen) {
                return true;
            }
            path.pop();
        }
        false
    }

    let mut path = vec![start.to_owned()];
    let mut seen = BTreeSet::new();
    seen.insert(start.to_owned());
    if walk(start, start, dependents, nodes, &mut path, &mut seen) {
        Some(path)
    } else {
        None
    }
}
