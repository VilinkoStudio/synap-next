//! Root-local, covering inverted index for user text.
use crate::{Engine, EngineError, SEARCH_PROJECTION};
use serde_json::Value;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use synap_core::{CanonicalValue, EntityId, KeyComponent, KeyScalar};
use synap_store::{KeyBound, KeyWindow, ScanDir, MAIN_ROOT};

const MAX_TERMS: usize = 256;

fn han(c: char) -> bool {
    matches!(c as u32, 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff |
        0x20000..=0x2ee5f | 0x2f800..=0x2fa1f | 0x30000..=0x3347f)
}

fn uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

fn tokenize(text: &str, query: bool, terms: &mut BTreeSet<String>) {
    for chunk in text.split(|c: char| !c.is_alphanumeric() && c != '-') {
        if uuid(chunk) {
            continue;
        }
        let mut chars = chunk.char_indices().peekable();
        while let Some((start, c)) = chars.next() {
            if !query && terms.len() >= MAX_TERMS {
                return;
            }
            if han(c) {
                let next = chars.peek().map(|&(_, n)| n).filter(|n| han(*n));
                if !query
                    || (next.is_none() && !chunk[..start].chars().next_back().is_some_and(han))
                {
                    terms.insert(c.to_string());
                }
                if let Some(n) = next.filter(|_| query || terms.len() < MAX_TERMS) {
                    terms.insert(format!("{c}{n}"));
                }
            } else if c.is_alphanumeric() {
                let mut count = 1;
                while chars
                    .next_if(|&(_, n)| n.is_alphanumeric() && !han(n))
                    .is_some()
                {
                    count += 1;
                }
                let end = chars.peek().map_or(chunk.len(), |&(i, _)| i);
                if count >= 2 {
                    terms.insert(chunk[start..end].to_ascii_lowercase());
                }
            }
        }
    }
}

/// 沙箱里的 `tokenize(text)`：纯函数，返回排好序的词项数组。
///
/// 与索引侧用同一条分词规则，插件的 `flat_map` 才和宿主读得懂同一批词。
pub fn tokenize_pub(text: &str, query: bool) -> BTreeSet<String> {
    let mut terms = BTreeSet::new();
    tokenize(text, query, &mut terms);
    terms
}

impl Engine {
    /// Search the current main root.
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<Value>, EngineError> {
        self.search_at(MAIN_ROOT, query, limit)
    }

    /// Intersect term postings from one immutable root snapshot.
    ///
    /// 倒排由 `synap.search/terms` 插件投影维护；插件没装时没有命名空间，返回空。
    /// 结果按（命中标题, `at_ms`）降序，排序和截断都在解码 JSON 之前完成。
    pub fn search_at(
        &self,
        root: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<Value>, EngineError> {
        self.check_draft_root(root)?;
        let terms = tokenize_pub(query, true);
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let Some(namespace) = self.projection_namespace_at(root, SEARCH_PROJECTION) else {
            return Ok(Vec::new());
        };
        let view = self.volume().view(root)?;
        // 每个命中的实体保留原始覆盖值字节，等排序截断后再解码成 JSON。
        let mut matches: Option<BTreeMap<EntityId, (bool, i64, Vec<u8>)>> = None;
        for term in terms {
            let window = if term.chars().all(han) {
                KeyWindow::Prefix(vec![KeyComponent::asc(KeyScalar::Text(term))])
            } else {
                KeyWindow::TextPrefix(term)
            };
            let mut hits = BTreeMap::new();
            let mut from = None;
            loop {
                let page = view.projection_range(
                    &namespace,
                    &window,
                    ScanDir::Forward,
                    from.as_ref(),
                    256,
                )?;
                for row in page.rows {
                    let id = row.key.entity;
                    if matches.as_ref().is_some_and(|m| !m.contains_key(&id)) {
                        continue;
                    }
                    let cover = CanonicalValue::decode(&row.value)?;
                    let CanonicalValue::Map(map) = &cover else {
                        continue;
                    };
                    let in_title = matches!(map.get("in_title"), Some(CanonicalValue::Bool(true)));
                    // 插件覆盖值里的 `at_ms` 目前恒为 0（`t` 表不提供写入时间）。
                    let at_ms = match map.get("at_ms") {
                        Some(CanonicalValue::Int(value)) => *value,
                        _ => 0,
                    };
                    // 实体在前几个词项里已经在标题命中的排名要带过来。
                    let prior_title = matches
                        .as_ref()
                        .and_then(|m| m.get(&id))
                        .is_some_and(|entry| entry.0);
                    let (rank, _, _) = hits.entry(id).or_insert((prior_title, at_ms, row.value));
                    *rank |= in_title;
                }
                let Some(key) = page.resume else {
                    break;
                };
                from = Some(KeyBound::Exclusive(key));
            }
            if hits.is_empty() {
                return Ok(Vec::new());
            }
            matches = Some(hits);
        }
        let mut results: Vec<(EntityId, (bool, i64, Vec<u8>))> =
            matches.unwrap_or_default().into_iter().collect();
        results.sort_by_key(|(_, (in_title, at_ms, _))| Reverse((*in_title, *at_ms)));
        let mut out = Vec::new();
        for (id, (_, _, bytes)) in results.into_iter().take(limit.clamp(1, 200)) {
            let mut cover = crate::to_json(&CanonicalValue::decode(&bytes)?);
            if let Some(map) = cover.as_object_mut() {
                map.remove("in_title");
                map.insert("id".to_owned(), Value::String(id.to_string()));
            }
            out.push(cover);
        }
        Ok(out)
    }
}
