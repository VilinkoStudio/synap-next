//! 一份查询，两种用法：`POST /v1/read` 与 `WS /v1/watch` 共用同一套语义。
//!
//! 组内所有查询只开一个 [`View`]，`snapshot` 是该视图的根哈希，
//! `definition` 是投影名当前修订（`def_hash` 的十六进制）。
//! 行的 `key` 是不透明游标：`IndexKey::encode(namespace)` 的十六进制，
//! 含投影身份与修订，客户端原样存、比、传，不解析。

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};
use synap_core::{Direction, EntityId, IndexKey, KeyComponent, KeyScalar, ProjNamespace};
use synap_store::{KeyBound, KeyWindow, ProjRow, ScanDir, View, MAIN_ROOT};

use crate::engine::Engine;
use crate::text::to_json;

/// 组内最多查询数；整组超限直接报错，不返回半份结果。
pub const MAX_QUERIES_PER_GROUP: usize = 32;
/// 一组返回的总行数上限。
pub const MAX_ROWS_PER_GROUP: usize = 4000;
/// 一组序列化后的字节上限（1 MiB）。
pub const MAX_RESULT_BYTES: usize = 1024 * 1024;
/// `page` 默认行数。
pub const DEFAULT_PAGE_LIMIT: usize = 50;
/// 单个窗口的行数上限。
pub const MAX_WINDOW_ROWS: usize = 1000;

/// 查询失败。`code` 直接进 `{"error":{"code","message"}}`，`status` 是 HTTP 状态码。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryError {
    pub status: u16,
    pub code: &'static str,
    pub message: String,
}

impl QueryError {
    fn invalid(message: impl Into<String>) -> Self {
        Self {
            status: 400,
            code: "invalid_query",
            message: message.into(),
        }
    }
    fn unknown(message: impl Into<String>) -> Self {
        Self {
            status: 404,
            code: "unknown_projection",
            message: message.into(),
        }
    }
    fn stale(message: impl Into<String>) -> Self {
        Self {
            status: 409,
            code: "stale_cursor",
            message: message.into(),
        }
    }
    fn too_large(message: impl Into<String>) -> Self {
        Self {
            status: 413,
            code: "query_too_large",
            message: message.into(),
        }
    }
    fn internal(message: impl Into<String>) -> Self {
        Self {
            status: 500,
            code: "internal",
            message: message.into(),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({ "error": { "code": self.code, "message": self.message } })
    }
}

impl std::fmt::Display for QueryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for QueryError {}

#[derive(Debug, Clone)]
struct SingleQuery {
    namespace: ProjNamespace,
    definition: String,
    prefix: Vec<KeyComponent>,
    /// 文本前缀：命中投影键里第一个文本分量的字符串前缀。
    text_prefix: Option<String>,
    /// 首个升序整数分量的半开区间 `[start, end)`。
    range: Option<(i64, i64)>,
    direction: ScanDir,
    window: Window,
}

#[derive(Debug, Clone)]
enum Window {
    Page {
        limit: usize,
        after: Option<DecodedKey>,
    },
    Span {
        lower: Option<DecodedKey>,
        upper: Option<DecodedKey>,
    },
    Around {
        anchor: Anchor,
        before: usize,
        after: usize,
    },
}

/// Around 的锚点：不透明精确游标，或实体引用（按查询前缀定位唯一行）。
#[derive(Debug, Clone)]
enum Anchor {
    Key(DecodedKey),
    Ref(EntityId),
}

/// 解出来的不透明键：逻辑键 + 完整编码字节（字节序比较用它）。
#[derive(Debug, Clone)]
struct DecodedKey {
    key: IndexKey,
    raw: Vec<u8>,
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push(HEX[(byte >> 4) as usize] as char);
        text.push(HEX[(byte & 15) as usize] as char);
    }
    text
}

fn unhex(text: &str) -> Result<Vec<u8>, ()> {
    if !text.len().is_multiple_of(2) {
        return Err(());
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    let val = |c: u8| match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        b'A'..=b'F' => Ok(c - b'A' + 10),
        _ => Err(()),
    };
    let mut i = 0;
    while i < bytes.len() {
        let hi = val(bytes[i])?;
        let lo = val(bytes[i + 1])?;
        out.push((hi << 4) | lo);
        i += 2;
    }
    Ok(out)
}

pub fn encode_cursor(namespace: &ProjNamespace, key: &IndexKey) -> Result<String, QueryError> {
    key.encode(namespace)
        .map(|raw| hex(&raw))
        .map_err(|err| QueryError::internal(format!("encode key: {err}")))
}

fn decode_cursor(
    current: &ProjNamespace,
    projection: &str,
    text: &str,
) -> Result<DecodedKey, QueryError> {
    let raw = unhex(text).map_err(|_| QueryError::invalid("key is not hex"))?;
    let (found, key) = IndexKey::decode(&raw).map_err(|_| QueryError::invalid("key is corrupt"))?;
    if found.proj_id != current.proj_id || found.proj_id != projection {
        return Err(QueryError::invalid(format!(
            "key belongs to `{}`",
            found.proj_id
        )));
    }
    if found.def_hash != current.def_hash {
        return Err(QueryError::stale(format!(
            "projection `{projection}` changed revision"
        )));
    }
    Ok(DecodedKey { key, raw })
}

fn scalar_of(value: &Value, what: &str) -> Result<KeyScalar, QueryError> {
    match value {
        Value::Null => Ok(KeyScalar::Null),
        Value::Bool(b) => Ok(KeyScalar::Bool(*b)),
        Value::Number(n) => n
            .as_i64()
            .map(KeyScalar::Int)
            .ok_or_else(|| QueryError::invalid(format!("{what} must be an integer"))),
        Value::String(s) => Ok(KeyScalar::Text(s.clone())),
        Value::Object(map) => {
            if map.len() == 1 {
                if let Some(Value::String(id)) = map.get("$ref") {
                    let entity = id
                        .parse()
                        .map_err(|_| QueryError::invalid(format!("{what} has a bad $ref")))?;
                    return Ok(KeyScalar::Ref(entity));
                }
            }
            Err(QueryError::invalid(format!(
                "{what} must be a scalar or {{\"$ref\": \"<uuid>\"}}"
            )))
        }
        _ => Err(QueryError::invalid(format!("{what} must be a scalar"))),
    }
}

pub(crate) fn parse_prefix(value: Option<&Value>) -> Result<Vec<KeyComponent>, QueryError> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if *value == Value::Null {
        return Ok(Vec::new());
    }
    let Value::Array(items) = value else {
        let hint = match value {
            Value::String(text) if text.trim_start().starts_with('[') => {
                " (key arrived as text; send the array itself, not a JSON string)"
            }
            _ => " (send `key` as a JSON array, e.g. [\"fact\"])",
        };
        return Err(QueryError::invalid(format!(
            "prefix must be an array of scalars{hint}"
        )));
    };
    // 首期沿用 `/v1/rows` 的约定：前缀标量一律升序分量。
    items
        .iter()
        .enumerate()
        .map(|(i, v)| scalar_of(v, &format!("prefix[{i}]")).map(KeyComponent::asc))
        .collect()
}

fn parse_direction(value: Option<&Value>) -> Result<ScanDir, QueryError> {
    match value {
        None | Some(Value::Null) => Ok(ScanDir::Forward),
        Some(Value::String(s)) if s == "forward" => Ok(ScanDir::Forward),
        Some(Value::String(s)) if s == "backward" => Ok(ScanDir::Backward),
        _ => Err(QueryError::invalid(
            "direction must be \"forward\" or \"backward\"",
        )),
    }
}

fn parse_range(value: Option<&Value>) -> Result<Option<(i64, i64)>, QueryError> {
    let Some(value) = value else {
        return Ok(None);
    };
    if *value == Value::Null {
        return Ok(None);
    }
    let obj = value
        .as_object()
        .ok_or_else(|| QueryError::invalid("range must be an object"))?;
    let bound = |field: &str| -> Result<i64, QueryError> {
        match obj.get(field) {
            Some(Value::Number(n)) => n
                .as_i64()
                .ok_or_else(|| QueryError::invalid(format!("range.{field} must be an integer"))),
            _ => Err(QueryError::invalid(format!(
                "range.{field} must be an integer"
            ))),
        }
    };
    let start = bound("start")?;
    let end = bound("end")?;
    if start >= end {
        return Err(QueryError::invalid("range.start must be below range.end"));
    }
    Ok(Some((start, end)))
}

fn parse_anchor(
    value: Option<&Value>,
    ns: &ProjNamespace,
    projection: &str,
) -> Result<Anchor, QueryError> {
    match value {
        None | Some(Value::Null) => Err(QueryError::invalid(
            "around.anchor must be a key string or {\"$ref\": \"<uuid>\"}",
        )),
        Some(Value::String(text)) => Ok(Anchor::Key(decode_cursor(ns, projection, text)?)),
        Some(Value::Object(map)) => {
            if map.len() == 1 {
                if let Some(Value::String(id)) = map.get("$ref") {
                    let entity = id
                        .parse::<EntityId>()
                        .map_err(|_| QueryError::invalid("around.anchor has a bad $ref"))?;
                    return Ok(Anchor::Ref(entity));
                }
            }
            Err(QueryError::invalid(
                "around.anchor must be a key string or {\"$ref\": \"<uuid>\"}",
            ))
        }
        Some(_) => Err(QueryError::invalid(
            "around.anchor must be a key string or {\"$ref\": \"<uuid>\"}",
        )),
    }
}

fn parse_around_count(obj: &Map<String, Value>, field: &str) -> Result<usize, QueryError> {
    let name = format!("around.{field}");
    match obj.get(field) {
        None | Some(Value::Null) => Ok(0),
        Some(Value::Number(n)) => {
            let Some(value) = n.as_u64() else {
                return Err(QueryError::invalid(format!(
                    "{name} must be a non-negative integer"
                )));
            };
            if value > MAX_WINDOW_ROWS as u64 {
                return Err(QueryError::too_large(format!(
                    "{name} exceeds {MAX_WINDOW_ROWS}"
                )));
            }
            Ok(value as usize)
        }
        Some(_) => Err(QueryError::invalid(format!(
            "{name} must be a non-negative integer"
        ))),
    }
}

/// `window` 的解码：不透明键需要当前命名空间校验身份与修订。
fn parse_window_with_ns(
    value: Option<&Value>,
    ns: &ProjNamespace,
    projection: &str,
) -> Result<Window, QueryError> {
    let Some(value) = value else {
        return Ok(Window::Page {
            limit: DEFAULT_PAGE_LIMIT,
            after: None,
        });
    };
    let obj = value
        .as_object()
        .ok_or_else(|| QueryError::invalid("window must be an object"))?;
    match obj.get("kind").and_then(Value::as_str) {
        Some("page") => {
            let limit = match obj.get("limit") {
                None | Some(Value::Null) => DEFAULT_PAGE_LIMIT,
                Some(Value::Number(n)) => {
                    let Some(v) = n.as_u64() else {
                        return Err(QueryError::invalid("page.limit must be an integer"));
                    };
                    if v < 1 {
                        return Err(QueryError::invalid("page.limit must be >= 1"));
                    }
                    if v as usize > MAX_WINDOW_ROWS {
                        return Err(QueryError::too_large(format!(
                            "page.limit exceeds {MAX_WINDOW_ROWS}"
                        )));
                    }
                    v as usize
                }
                Some(_) => return Err(QueryError::invalid("page.limit must be an integer")),
            };
            let after = match obj.get("after") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(decode_cursor(ns, projection, s)?),
                Some(_) => return Err(QueryError::invalid("page.after must be a key string")),
            };
            Ok(Window::Page { limit, after })
        }
        Some("span") => {
            let lower = match obj.get("lower") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(decode_cursor(ns, projection, s)?),
                Some(_) => return Err(QueryError::invalid("span.lower must be a key string")),
            };
            let upper = match obj.get("upper") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(decode_cursor(ns, projection, s)?),
                Some(_) => return Err(QueryError::invalid("span.upper must be a key string")),
            };
            if let (Some(lo), Some(hi)) = (&lower, &upper) {
                if lo.raw.as_slice() > hi.raw.as_slice() {
                    return Err(QueryError::invalid("span.lower is above span.upper"));
                }
            }
            Ok(Window::Span { lower, upper })
        }
        Some("around") => {
            let anchor = parse_anchor(obj.get("anchor"), ns, projection)?;
            let before = parse_around_count(obj, "before")?;
            let after = parse_around_count(obj, "after")?;
            let total = before
                .checked_add(after)
                .and_then(|n| n.checked_add(1))
                .ok_or_else(|| {
                    QueryError::too_large(format!("around window exceeds {MAX_WINDOW_ROWS} rows"))
                })?;
            if total > MAX_WINDOW_ROWS {
                return Err(QueryError::too_large(format!(
                    "around window exceeds {MAX_WINDOW_ROWS} rows"
                )));
            }
            Ok(Window::Around {
                anchor,
                before,
                after,
            })
        }
        _ => Err(QueryError::invalid(
            "window.kind must be \"page\", \"span\", or \"around\"",
        )),
    }
}

fn key_in_query_window(window: &KeyWindow, key: &IndexKey) -> bool {
    match window {
        KeyWindow::All => true,
        KeyWindow::Prefix(prefix) => key.parts.starts_with(prefix),
        KeyWindow::TextPrefix(text) => key.parts.first().is_some_and(|part| {
            part.direction == Direction::Ascending
                && matches!(&part.scalar, KeyScalar::Text(value) if value.starts_with(text))
        }),
        KeyWindow::Range { prefix, start, end } => {
            key.parts.starts_with(prefix)
                && key.parts.first().is_some_and(|part| {
                    part.direction == Direction::Ascending
                        && matches!(
                            &part.scalar,
                            KeyScalar::Int(value) if *value >= *start && *value < *end
                        )
                })
        }
    }
}

fn parts_start_with(parts: &[KeyComponent], prefix: &[KeyComponent]) -> bool {
    if parts.len() < prefix.len() {
        return false;
    }
    parts
        .iter()
        .zip(prefix.iter())
        .all(|(got, want)| got.scalar == want.scalar)
}

/// 整组查询的一次性读。所有查询来自同一个 [`View`]。
pub fn read_group(engine: &Engine, body: &Value) -> Result<Value, QueryError> {
    read_group_at(engine, body, MAIN_ROOT)
}

/// 同 [`read_group`]，但绑定到 `root`：草稿读草稿根上的定义与投影。
pub fn read_group_at(engine: &Engine, body: &Value, root: &str) -> Result<Value, QueryError> {
    let queries_value = body
        .get("queries")
        .ok_or_else(|| QueryError::invalid("missing queries"))?;
    let queries_obj = queries_value
        .as_object()
        .ok_or_else(|| QueryError::invalid("queries must be an object"))?;
    if queries_obj.is_empty() {
        return Err(QueryError::invalid("queries must not be empty"));
    }
    if queries_obj.len() > MAX_QUERIES_PER_GROUP {
        return Err(QueryError::too_large(format!(
            "too many queries (>{MAX_QUERIES_PER_GROUP})"
        )));
    }

    // 先把每个查询的命名空间与窗口解出来，再开一个 View 统一读。
    let mut parsed: BTreeMap<String, SingleQuery> = BTreeMap::new();
    for (name, spec) in queries_obj {
        if name.is_empty() || name.len() > 128 {
            return Err(QueryError::invalid("query name must be 1..128 chars"));
        }
        let spec_obj = spec
            .as_object()
            .ok_or_else(|| QueryError::invalid(format!("query `{name}` must be an object")))?;
        let projection = spec_obj
            .get("projection")
            .and_then(Value::as_str)
            .ok_or_else(|| QueryError::invalid(format!("query `{name}` misses projection")))?;
        if projection.is_empty() || projection.len() > 256 {
            return Err(QueryError::invalid(format!(
                "query `{name}` has a bad projection"
            )));
        }
        let namespace = engine
            .projection_namespace_at(root, projection)
            .ok_or_else(|| QueryError::unknown(format!("projection `{projection}` is unknown")))?;
        let definition = hex(&namespace.def_hash);
        let mut prefix = parse_prefix(spec_obj.get("prefix"))?;
        crate::engine::normalize_prefix(projection, &mut prefix);
        // `text_prefix` 和 `prefix` 都限定窗口，语义上互斥，不能悄悄叠加。
        let text_prefix = match spec_obj.get("text_prefix") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => {
                if !prefix.is_empty() {
                    return Err(QueryError::invalid(format!(
                        "query `{name}`: prefix and text_prefix are mutually exclusive"
                    )));
                }
                Some(text.clone())
            }
            Some(_) => {
                return Err(QueryError::invalid(format!(
                    "query `{name}`: text_prefix must be a string"
                )));
            }
        };
        let range = parse_range(spec_obj.get("range"))?;
        let direction = parse_direction(spec_obj.get("direction"))?;
        // 不透明键的解码需要当前命名空间（校验身份与修订），一次解完。
        let window = parse_window_with_ns(spec_obj.get("window"), &namespace, projection)?;
        // `page.after` 必须落在查询前缀里（删掉的行也能用：只比字节，不查存在）。
        if let Window::Page {
            after: Some(after), ..
        } = &window
        {
            if !prefix.is_empty() && !parts_start_with(&after.key.parts, &prefix) {
                return Err(QueryError::invalid(format!(
                    "query `{name}`: after is outside prefix"
                )));
            }
        }
        parsed.insert(
            name.clone(),
            SingleQuery {
                namespace,
                definition,
                prefix,
                text_prefix,
                range,
                direction,
                window,
            },
        );
    }

    let view = engine
        .volume()
        .view(root)
        .map_err(|err| QueryError::internal(err.to_string()))?;
    let snapshot = view.root().hex();

    let mut results = serde_json::Map::with_capacity(parsed.len());
    let mut total_rows: usize = 0;
    for (name, query) in &parsed {
        let (rows, next) = read_one(&view, query).map_err(|err| {
            // 把“哪个查询”带进消息里，但 code 保持原样，方便按 id 终止订阅。
            match err.code {
                "invalid_query" | "stale_cursor" | "query_too_large" | "unknown_projection" => {
                    QueryError {
                        message: format!("query `{name}`: {}", err.message),
                        ..err
                    }
                }
                _ => err,
            }
        })?;
        total_rows += rows.len();
        if total_rows > MAX_ROWS_PER_GROUP {
            return Err(QueryError::too_large(format!(
                "group exceeds {MAX_ROWS_PER_GROUP} rows"
            )));
        }
        results.insert(
            name.clone(),
            json!({
                "definition": query.definition,
                "rows": rows,
                "next": next,
            }),
        );
    }

    let out = json!({ "snapshot": snapshot, "results": results });
    let bytes = serde_json::to_vec(&out).map_err(|err| QueryError::internal(err.to_string()))?;
    if bytes.len() > MAX_RESULT_BYTES {
        return Err(QueryError::too_large("group result exceeds 1 MiB"));
    }
    Ok(out)
}

/// 查询的前缀窗口：`prefix` 是分量数组，`text_prefix` 是文本串；都没有就是整棵。
/// `range` 为首个升序整数分量的半开区间，与 `prefix` 取交集。
fn key_window(query: &SingleQuery) -> KeyWindow {
    if let Some((start, end)) = query.range {
        // A first key cannot be both text and integer. Use the empty interval
        // for this intersection so every window and anchor sees the same bounds.
        KeyWindow::Range {
            prefix: query.prefix.clone(),
            start,
            end: if query.text_prefix.is_some() {
                start
            } else {
                end
            },
        }
    } else if !query.prefix.is_empty() {
        KeyWindow::Prefix(query.prefix.clone())
    } else if let Some(text) = &query.text_prefix {
        KeyWindow::TextPrefix(text.clone())
    } else {
        KeyWindow::All
    }
}

fn row_json(namespace: &ProjNamespace, row: &ProjRow) -> Result<Value, QueryError> {
    let cursor = encode_cursor(namespace, &row.key)?;
    let value = synap_core::CanonicalValue::decode(&row.value)
        .map_err(|err| QueryError::internal(err.to_string()))?;
    Ok(json!({ "key": cursor, "value": to_json(&value) }))
}

fn read_one(view: &View, query: &SingleQuery) -> Result<(Vec<Value>, Value), QueryError> {
    match &query.window {
        Window::Page { limit, after } => {
            let window = key_window(query);
            let from = after
                .as_ref()
                .map(|a| KeyBound::Exclusive(IndexKey::new(a.key.parts.clone(), a.key.entity)));
            let page = view
                .projection_range(
                    &query.namespace,
                    &window,
                    query.direction,
                    from.as_ref(),
                    *limit,
                )
                .map_err(|err| QueryError::internal(err.to_string()))?;
            let mut rows = Vec::with_capacity(page.rows.len());
            for row in &page.rows {
                let cursor = encode_cursor(&query.namespace, &row.key)?;
                let value = synap_core::CanonicalValue::decode(&row.value)
                    .map_err(|err| QueryError::internal(err.to_string()))?;
                rows.push(json!({ "key": cursor, "value": to_json(&value) }));
            }
            let next = match page.resume {
                Some(key) => Value::String(encode_cursor(&query.namespace, &key)?),
                None => Value::Null,
            };
            Ok((rows, next))
        }
        Window::Span { lower, upper } => {
            let window = key_window(query);
            // 固定区间：始终按索引正向定义上下界，与输出方向无关；
            // 结果与前缀取交集，不补位。
            let start = lower
                .as_ref()
                .map(|k| KeyBound::Inclusive(IndexKey::new(k.key.parts.clone(), k.key.entity)));
            let upper_raw = upper.as_ref().map(|k| k.raw.clone());
            let mut rows: Vec<Value> = Vec::new();
            let mut from: Option<KeyBound> = start;
            loop {
                let rest = MAX_WINDOW_ROWS + 1 - rows.len();
                let page = view
                    .projection_range(
                        &query.namespace,
                        &window,
                        ScanDir::Forward,
                        from.as_ref(),
                        rest,
                    )
                    .map_err(|err| QueryError::internal(err.to_string()))?;
                if page.rows.is_empty() {
                    break;
                }
                let mut hit_end = page.resume.is_none();
                for row in &page.rows {
                    let raw = row
                        .key
                        .encode(&query.namespace)
                        .map_err(|err| QueryError::internal(err.to_string()))?;
                    if let Some(hi) = &upper_raw {
                        if raw.as_slice() > hi.as_slice() {
                            hit_end = true;
                            break;
                        }
                    }
                    if rows.len() >= MAX_WINDOW_ROWS {
                        return Err(QueryError::too_large(format!(
                            "span exceeds {MAX_WINDOW_ROWS} rows"
                        )));
                    }
                    let cursor = hex(&raw);
                    let value = synap_core::CanonicalValue::decode(&row.value)
                        .map_err(|err| QueryError::internal(err.to_string()))?;
                    rows.push(json!({ "key": cursor, "value": to_json(&value) }));
                }
                if hit_end {
                    break;
                }
                let Some(last) = page.rows.last() else { break };
                // `projection_range` 的 `resume` 即最后一行的键；从它之后继续。
                from = Some(KeyBound::Exclusive(last.key.clone()));
                if rows.len() > MAX_WINDOW_ROWS {
                    return Err(QueryError::too_large(format!(
                        "span exceeds {MAX_WINDOW_ROWS} rows"
                    )));
                }
            }
            if query.direction == ScanDir::Backward {
                rows.reverse();
            }
            Ok((rows, Value::Null))
        }
        Window::Around {
            anchor,
            before,
            after,
        } => {
            let window = key_window(query);
            let anchor_key = match anchor {
                Anchor::Key(anchor) => anchor.key.clone(),
                Anchor::Ref(entity) => {
                    let keys =
                        crate::membership::locate(view, &query.namespace, &query.prefix, *entity)
                            .map_err(|err| match err {
                            crate::EngineError::EntityNotFound(_) => QueryError::invalid(format!(
                                "anchor entity `{entity}` does not exist"
                            )),
                            other => QueryError::internal(other.to_string()),
                        })?;
                    let mut matching: Vec<IndexKey> = keys
                        .into_iter()
                        .filter(|key| key_in_query_window(&window, key))
                        .collect();
                    match matching.len() {
                        0 => {
                            return Err(QueryError::invalid(format!(
                                "anchor entity `{entity}` has no row in the query window"
                            )));
                        }
                        1 => matching.remove(0),
                        count => {
                            return Err(QueryError::invalid(format!(
                                "anchor entity `{entity}` matches {count} rows"
                            )));
                        }
                    }
                }
            };
            if !key_in_query_window(&window, &anchor_key) {
                return Err(QueryError::invalid("anchor is outside the query window"));
            }
            // 锚点与显示方向上的后续行。多取一行用来判断 `next`，
            // 同时首行必须恰好是锚点，借此确认锚点行存在且未被过滤掉。
            let after_page = view
                .projection_range(
                    &query.namespace,
                    &window,
                    query.direction,
                    Some(&KeyBound::Inclusive(anchor_key.clone())),
                    after + 1,
                )
                .map_err(|err| QueryError::internal(err.to_string()))?;
            if after_page.rows.first().map(|row| &row.key) != Some(&anchor_key) {
                return Err(QueryError::invalid(
                    "anchor row is missing or outside the query window",
                ));
            }
            let mut rows = Vec::with_capacity(before + after_page.rows.len());
            if *before > 0 {
                let behind = match query.direction {
                    ScanDir::Forward => ScanDir::Backward,
                    ScanDir::Backward => ScanDir::Forward,
                };
                let before_page = view
                    .projection_range(
                        &query.namespace,
                        &window,
                        behind,
                        Some(&KeyBound::Exclusive(anchor_key)),
                        *before,
                    )
                    .map_err(|err| QueryError::internal(err.to_string()))?;
                for row in before_page.rows.iter().rev() {
                    rows.push(row_json(&query.namespace, row)?);
                }
            }
            for row in &after_page.rows {
                rows.push(row_json(&query.namespace, row)?);
            }
            let next = match (after_page.resume.as_ref(), after_page.rows.last()) {
                (Some(_), Some(last)) => Value::String(encode_cursor(&query.namespace, &last.key)?),
                _ => Value::Null,
            };
            Ok((rows, next))
        }
    }
}
