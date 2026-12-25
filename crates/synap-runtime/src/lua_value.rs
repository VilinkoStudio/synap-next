//! `CanonicalValue` 与 Lua 值之间的转换。
//!
//! 转换是**类型导向**的：字段声明了什么类型，就按那个类型收。没有类型提示
//! （例如动作参数、自由 map）时才按结构猜：连续整数键是 list，字符串键是 map。
//!
//! 引用、Blob 与 Hlc 在 Lua 里仍是普通 table，带保留键：
//! `{ __synap = "ref", id = "<uuid>" }`

use std::collections::BTreeMap;

use mlua::{Table, Value};
use synap_core::{BlobHash, CanonicalValue, EntityId, Hlc};

use crate::error::PluginError;
use crate::types::TypeSpec;

pub(crate) const REF_TAG: &str = "ref";
pub(crate) const BLOB_TAG: &str = "blob";
const TAG_KEY: &str = "__synap";

/// 值的最大嵌套深度。自引用的 table 也靠它截住，不会让宿主栈溢出。
pub(crate) const MAX_DEPTH: usize = 64;

/// VM 的数字是 double，超出这个范围的整数进出 Lua 会悄悄变值。
pub(crate) const MAX_SAFE_INT: i64 = 1 << 53;

#[allow(clippy::useless_conversion)]
pub(crate) fn lua_to_i64(value: mlua::Integer) -> i64 {
    i64::from(value)
}

/// 值是数字时取出来。
pub(crate) fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Integer(value) => Some(lua_to_i64(*value) as f64),
        Value::Number(value) => Some(*value),
        _ => None,
    }
}

/// 值是整数时取出来。VM 里只有 double；32 位平台上 `mlua::Integer` 也是 32 位，
/// 更大的整数会以 `Number` 出现。
pub(crate) fn integral(value: &Value) -> Option<i64> {
    match value {
        Value::Integer(value) => Some(lua_to_i64(*value)),
        Value::Number(value) if value.fract() == 0.0 && value.abs() < i64::MAX as f64 => {
            Some(*value as i64)
        }
        _ => None,
    }
}

fn too_deep(path: &str) -> PluginError {
    PluginError::manifest(format!(
        "{path}: value is nested deeper than {MAX_DEPTH} levels (or contains a cycle)"
    ))
}

/// 把规范化值推成 Lua 值。
pub(crate) fn push(lua: &mlua::Lua, value: &CanonicalValue) -> mlua::Result<Value> {
    push_at(lua, value, 0)
}

fn push_at(lua: &mlua::Lua, value: &CanonicalValue, depth: usize) -> mlua::Result<Value> {
    if depth > MAX_DEPTH {
        return Err(mlua::Error::RuntimeError(format!(
            "value is nested deeper than {MAX_DEPTH} levels"
        )));
    }
    Ok(match value {
        CanonicalValue::Null => Value::Nil,
        CanonicalValue::Bool(value) => Value::Boolean(*value),
        CanonicalValue::Int(value) => {
            if !(-MAX_SAFE_INT..=MAX_SAFE_INT).contains(value) {
                return Err(mlua::Error::RuntimeError(format!(
                    "integer {value} cannot pass through Lua without losing precision (limit is ±2^53)"
                )));
            }
            Value::Number(*value as f64)
        }
        CanonicalValue::Float(value) => Value::Number(*value),
        CanonicalValue::String(text) => Value::String(lua.create_string(text)?),
        CanonicalValue::Bytes(bytes) => Value::String(lua.create_string(bytes)?),
        CanonicalValue::List(items) => {
            let table = lua.create_table_with_capacity(items.len(), 0)?;
            for (index, item) in items.iter().enumerate() {
                table.raw_set(index + 1, push_at(lua, item, depth + 1)?)?;
            }
            Value::Table(table)
        }
        CanonicalValue::Map(map) => {
            let table = lua.create_table_with_capacity(0, map.len())?;
            for (key, item) in map {
                table.raw_set(key.as_str(), push_at(lua, item, depth + 1)?)?;
            }
            Value::Table(table)
        }
        CanonicalValue::Ref(entity) => {
            let table = lua.create_table_with_capacity(0, 2)?;
            table.raw_set(TAG_KEY, REF_TAG)?;
            table.raw_set("id", entity.to_string())?;
            Value::Table(table)
        }
        CanonicalValue::Blob(hash) => {
            let table = lua.create_table_with_capacity(0, 2)?;
            table.raw_set(TAG_KEY, BLOB_TAG)?;
            table.raw_set("hash", hex(hash.as_bytes()))?;
            Value::Table(table)
        }
        CanonicalValue::Hlc(hlc) => {
            let table = lua.create_table_with_capacity(0, 3)?;
            table.raw_set("physical_ms", hlc.physical_ms as i64)?;
            table.raw_set("logical", i64::from(hlc.logical))?;
            table.raw_set("node_id", i64::from(hlc.node_id))?;
            Value::Table(table)
        }
    })
}

// VM 只有一种数值类型，且 nil 会删键。只对开放映射保留容器种类和
// 有歧义的标量类型；元表不占用属性名，也不参与 pairs 或规范编码。
const SHAPE: &str = "__synap_shape";
const HINTS: &str = "__synap_types";

fn container(lua: &mlua::Lua, list: bool, size: usize) -> mlua::Result<Table> {
    let table = if list {
        lua.create_table_with_capacity(size, 0)?
    } else {
        lua.create_table_with_capacity(0, size)?
    };
    let meta = lua.create_table()?;
    meta.raw_set(SHAPE, if list { "list" } else { "map" })?;
    meta.raw_set("__metatable", false)?;
    table.set_metatable(Some(meta))?;
    Ok(table)
}

fn set_hint(lua: &mlua::Lua, meta: &Table, key: &Value, hint: Value) -> mlua::Result<()> {
    let hints = match meta.raw_get::<Option<Table>>(HINTS)? {
        Some(hints) => hints,
        None if hint.is_nil() => return Ok(()),
        None => {
            let hints = lua.create_table()?;
            meta.raw_set(HINTS, &hints)?;
            hints
        }
    };
    hints.raw_set(key, hint)
}

// 普通 Lua 赋值无法区分 8.0 与 8、字节串与文本。按键覆盖时同时转移来源的类型。
pub(crate) fn patch_map(lua: &mlua::Lua, (base, changes): (Table, Table)) -> mlua::Result<Table> {
    let meta = base
        .metatable()
        .ok_or_else(|| mlua::Error::runtime("patch expects a map"))?;
    let source = changes
        .metatable()
        .map(|m| m.raw_get::<Option<Table>>(HINTS))
        .transpose()?
        .flatten();
    for pair in changes.pairs::<mlua::LuaString, Value>() {
        let (key, value) = pair?;
        let key = Value::String(key);
        let hint = match &source {
            Some(hints) => hints.raw_get(&key)?,
            None => Value::Nil,
        };
        set_hint(lua, &meta, &key, hint)?;
        base.raw_set(key, value)?;
    }
    Ok(base)
}

fn push_open(lua: &mlua::Lua, value: &CanonicalValue, depth: usize) -> mlua::Result<Value> {
    if depth > MAX_DEPTH {
        return Err(mlua::Error::runtime("map exceeds nesting limit"));
    }
    let table = match value {
        CanonicalValue::Null => return Ok(Value::NULL),
        CanonicalValue::Map(map) => container(lua, false, map.len())?,
        CanonicalValue::List(items) => container(lua, true, items.len())?,
        _ => return push_at(lua, value, depth),
    };
    let meta = table
        .metatable()
        .expect("container has a protected metatable");
    let insert = |key: Value, item: &CanonicalValue| -> mlua::Result<()> {
        let hint = match item {
            CanonicalValue::Float(n) if n.fract() == 0.0 => Some("float"),
            CanonicalValue::Bytes(_) => Some("bytes"),
            CanonicalValue::Hlc(_) => Some("hlc"),
            _ => None,
        };
        if let Some(hint) = hint {
            set_hint(lua, &meta, &key, Value::String(lua.create_string(hint)?))?;
        }
        table.raw_set(key, push_open(lua, item, depth + 1)?)
    };
    match value {
        CanonicalValue::Map(map) => {
            for (key, item) in map {
                insert(Value::String(lua.create_string(key)?), item)?;
            }
        }
        CanonicalValue::List(items) => {
            for (i, item) in items.iter().enumerate() {
                insert(Value::Number((i + 1) as f64), item)?;
            }
        }
        _ => unreachable!(),
    }
    Ok(Value::Table(table))
}

/// 开放容器保留类型和显式 null；记录、参数和 Trait 外壳仍以 nil 表示缺席。
pub(crate) fn push_typed(
    lua: &mlua::Lua,
    value: &CanonicalValue,
    spec: &TypeSpec,
) -> mlua::Result<Value> {
    match (value, spec) {
        (_, TypeSpec::Optional(inner)) => push_typed(lua, value, inner),
        (CanonicalValue::Map(_), TypeSpec::Map) => push_open(lua, value, 0),
        // nil 会删除数组元素；尤其不能让前缀尾部的 null 静默缩短查询键。
        (CanonicalValue::List(_), TypeSpec::List(inner)) if **inner == TypeSpec::Any => {
            push_open(lua, value, 0)
        }
        (CanonicalValue::List(items), TypeSpec::List(inner)) if inner.contains_map() => {
            let table = lua.create_table_with_capacity(items.len(), 0)?;
            for (i, item) in items.iter().enumerate() {
                table.raw_set(i + 1, push_typed(lua, item, inner)?)?;
            }
            Ok(Value::Table(table))
        }
        _ => push(lua, value),
    }
}

pub(crate) fn push_fields<'s>(
    lua: &mlua::Lua,
    fields: &BTreeMap<String, CanonicalValue>,
    spec: impl Fn(&str) -> Option<&'s TypeSpec>,
) -> mlua::Result<Table> {
    let table = lua.create_table_with_capacity(0, fields.len())?;
    for (name, item) in fields {
        let value = match spec(name) {
            Some(ty) => push_typed(lua, item, ty)?,
            None => push(lua, item)?,
        };
        table.raw_set(name.as_str(), value)?;
    }
    Ok(table)
}

fn check_open(value: &CanonicalValue, path: &str, depth: usize) -> Result<(), PluginError> {
    if depth > MAX_DEPTH {
        return Err(too_deep(path));
    }
    let check_int = |n: i128| {
        if n.abs() > i128::from(MAX_SAFE_INT) {
            return Err(PluginError::manifest(format!(
                "{path}: integer {n} exceeds Lua's exact range"
            )));
        }
        Ok(())
    };
    match value {
        CanonicalValue::Int(n) => check_int(i128::from(*n))?,
        CanonicalValue::Hlc(hlc) => check_int(i128::from(hlc.physical_ms))?,
        CanonicalValue::Map(map) => {
            for (key, item) in map {
                check_open(item, &format!("{path}.{key}"), depth + 1)?;
            }
        }
        CanonicalValue::List(items) => {
            for (i, item) in items.iter().enumerate() {
                check_open(item, &format!("{path}[{i}]"), depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn take_open(
    table: &Table,
    meta: &Table,
    list: bool,
    path: &str,
    depth: usize,
) -> Result<CanonicalValue, PluginError> {
    let hints: Option<Table> = meta.raw_get(HINTS)?;
    let item = |key: &Value, value: Value, field: &str| {
        let hint: Option<mlua::LuaString> = match &hints {
            Some(hints) => hints.raw_get(key)?,
            None => None,
        };
        match (hint.as_ref().map(|h| h.as_bytes()), &value) {
            (Some(h), _) if &*h == b"float" && integral(&value).is_some() => {
                Ok(CanonicalValue::Float(number(&value).unwrap_or_default()))
            }
            (Some(h), Value::String(s)) if &*h == b"bytes" => {
                Ok(CanonicalValue::Bytes(s.as_bytes().to_vec()))
            }
            (Some(h), Value::Table(_)) if &*h == b"hlc" => {
                take_at(value, &TypeSpec::Hlc, field, depth + 1)
            }
            _ => take_any_at(value, field, depth + 1),
        }
    };
    if list {
        let mut out = Vec::with_capacity(table.raw_len());
        for (key, value) in entries(table)? {
            let i = out.len();
            if integral(&key) != Some((i + 1) as i64) {
                return Err(PluginError::manifest(format!(
                    "{path}: expected a dense list"
                )));
            }
            out.push(item(&key, value, &format!("{path}[{i}]"))?);
        }
        return Ok(CanonicalValue::List(out));
    }
    let mut map = BTreeMap::new();
    for (key, value) in entries(table)? {
        let Value::String(name) = &key else {
            return Err(PluginError::manifest(format!(
                "{path}: map keys must be strings"
            )));
        };
        let name = name.to_str()?;
        let value = item(&key, value, &format!("{path}.{name}"))?;
        map.insert(name.to_owned(), value);
    }
    Ok(CanonicalValue::Map(map))
}

/// 按类型收一个值。
pub(crate) fn take(
    value: Value,
    spec: &TypeSpec,
    path: &str,
) -> Result<CanonicalValue, PluginError> {
    take_at(value, spec, path, 0)
}

fn take_at(
    value: Value,
    spec: &TypeSpec,
    path: &str,
    depth: usize,
) -> Result<CanonicalValue, PluginError> {
    if depth > MAX_DEPTH {
        return Err(too_deep(path));
    }
    match spec {
        TypeSpec::Optional(inner) => {
            if matches!(value, Value::Nil) {
                Ok(CanonicalValue::Null)
            } else {
                take_at(value, inner, path, depth)
            }
        }
        TypeSpec::Any => take_any_at(value, path, depth),
        TypeSpec::Map => {
            let Value::Table(table) = value else {
                return mismatch(path, "map", &value);
            };
            let value = take_table(table, path, depth)?;
            if !matches!(value, CanonicalValue::Map(_)) {
                return Err(type_error(path, "map", &value));
            }
            check_open(&value, path, depth)?;
            Ok(value)
        }
        TypeSpec::Bool => match value {
            Value::Boolean(value) => Ok(CanonicalValue::Bool(value)),
            other => mismatch(path, "bool", &other),
        },
        TypeSpec::Int(kind) => match integral(&value) {
            Some(value) => {
                let (low, high) = kind.bounds();
                if value < low || value > high {
                    return Err(PluginError::manifest(format!(
                        "{path}: {value} is out of range for {}",
                        spec.describe()
                    )));
                }
                Ok(CanonicalValue::Int(value))
            }
            None => mismatch(path, &spec.describe(), &value),
        },
        TypeSpec::Float => match number(&value) {
            Some(value) => Ok(CanonicalValue::Float(value)),
            None => mismatch(path, "float", &value),
        },
        TypeSpec::Text => match value {
            Value::String(text) => text
                .to_str()
                .map(|text| CanonicalValue::String(text.to_owned()))
                .map_err(|_| PluginError::manifest(format!("{path}: text is not UTF-8"))),
            other => mismatch(path, "text", &other),
        },
        TypeSpec::Bytes => match value {
            Value::String(text) => Ok(CanonicalValue::Bytes(text.as_bytes().to_vec())),
            other => mismatch(path, "bytes", &other),
        },
        TypeSpec::Ref => match value {
            Value::Table(table) => {
                let tag: Option<String> = table.raw_get(TAG_KEY)?;
                if tag.as_deref() != Some(REF_TAG) {
                    return Err(PluginError::manifest(format!(
                        "{path}: expected a ref (synap.ref), got a plain table"
                    )));
                }
                let id: String = table.raw_get("id")?;
                let entity = id.parse::<EntityId>().map_err(|_| {
                    PluginError::manifest(format!("{path}: `{id}` is not an entity id"))
                })?;
                Ok(CanonicalValue::Ref(entity))
            }
            other => mismatch(path, "ref", &other),
        },
        TypeSpec::Blob => match value {
            Value::Table(table) => {
                let tag: Option<String> = table.raw_get(TAG_KEY)?;
                if tag.as_deref() != Some(BLOB_TAG) {
                    return Err(PluginError::manifest(format!(
                        "{path}: expected a blob (synap.blob), got a plain table"
                    )));
                }
                let text: String = table.raw_get("hash")?;
                let hash = unhex(&text).ok_or_else(|| {
                    PluginError::manifest(format!("{path}: `{text}` is not a 32-byte hex hash"))
                })?;
                Ok(CanonicalValue::Blob(BlobHash::from_bytes(hash)))
            }
            other => mismatch(path, "blob", &other),
        },
        TypeSpec::Hlc => match value {
            Value::Table(table) => Ok(CanonicalValue::Hlc(Hlc {
                physical_ms: hlc_part(&table, "physical_ms", path)?,
                logical: hlc_part(&table, "logical", path)?,
                node_id: hlc_part(&table, "node_id", path)?,
            })),
            other => mismatch(path, "hlc", &other),
        },
        TypeSpec::List(inner) => match value {
            Value::Table(table) => {
                let items = take_array(table, path)?;
                let mut out = Vec::with_capacity(items.len());
                for (index, item) in items.into_iter().enumerate() {
                    out.push(take_at(
                        item,
                        inner,
                        &format!("{path}[{index}]"),
                        depth + 1,
                    )?);
                }
                Ok(CanonicalValue::List(out))
            }
            other => mismatch(path, "list", &other),
        },
    }
}

/// 没有类型提示时按结构收。
pub(crate) fn take_any(value: Value, path: &str) -> Result<CanonicalValue, PluginError> {
    take_any_at(value, path, 0)
}

fn take_any_at(value: Value, path: &str, depth: usize) -> Result<CanonicalValue, PluginError> {
    if depth > MAX_DEPTH {
        return Err(too_deep(path));
    }
    Ok(match value {
        Value::Nil => CanonicalValue::Null,
        ref v if v.is_null() => CanonicalValue::Null,
        Value::Boolean(value) => CanonicalValue::Bool(value),
        Value::Integer(value) => CanonicalValue::Int(lua_to_i64(value)),
        Value::Number(number) => match integral(&value) {
            Some(value) => CanonicalValue::Int(value),
            None => CanonicalValue::Float(number),
        },
        Value::String(text) => match text.to_str() {
            Ok(text) => CanonicalValue::String(text.to_owned()),
            Err(_) => CanonicalValue::Bytes(text.as_bytes().to_vec()),
        },
        Value::Table(table) => take_table(table, path, depth)?,
        other => {
            return Err(PluginError::manifest(format!(
                "{path}: unsupported Lua value `{}`",
                other.type_name()
            )));
        }
    })
}

fn take_table(table: Table, path: &str, depth: usize) -> Result<CanonicalValue, PluginError> {
    if let Some(meta) = table.metatable() {
        if let Some(kind) = meta.raw_get::<Option<mlua::LuaString>>(SHAPE)? {
            return take_open(&table, &meta, &*kind.as_bytes() == b"list", path, depth);
        }
    }
    let tag: Option<String> = table.raw_get(TAG_KEY)?;
    if tag.as_deref() == Some(REF_TAG) {
        let id: String = table.raw_get("id")?;
        return id
            .parse::<EntityId>()
            .map(CanonicalValue::Ref)
            .map_err(|_| PluginError::manifest(format!("{path}: `{id}` is not an entity id")));
    }
    if tag.as_deref() == Some(BLOB_TAG) {
        let text: String = table.raw_get("hash")?;
        let hash = unhex(&text).ok_or_else(|| {
            PluginError::manifest(format!("{path}: `{text}` is not a 32-byte hex hash"))
        })?;
        return Ok(CanonicalValue::Blob(BlobHash::from_bytes(hash)));
    }

    let entries = entries(&table)?;
    if entries.is_empty() {
        return Ok(CanonicalValue::Map(BTreeMap::new()));
    }
    if is_array(&entries) {
        let mut items = Vec::with_capacity(entries.len());
        for (_, value) in entries {
            items.push(take_any_at(value, path, depth + 1)?);
        }
        return Ok(CanonicalValue::List(items));
    }
    let mut map = BTreeMap::new();
    for (key, value) in entries {
        let Value::String(key) = key else {
            return Err(PluginError::manifest(format!(
                "{path}: map keys must be strings"
            )));
        };
        let key = key
            .to_str()
            .map_err(|_| PluginError::manifest(format!("{path}: map key is not UTF-8")))?
            .to_owned();
        map.insert(
            key.clone(),
            take_any_at(value, &format!("{path}.{key}"), depth + 1)?,
        );
    }
    Ok(CanonicalValue::Map(map))
}

fn take_array(table: Table, path: &str) -> Result<Vec<Value>, PluginError> {
    let entries = entries(&table)?;
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    if !is_array(&entries) {
        return Err(PluginError::manifest(format!(
            "{path}: expected an array, got a map"
        )));
    }
    Ok(entries.into_iter().map(|(_, value)| value).collect())
}

/// 表的全部条目：整数键升序，其后是其余键。哈希顺序随 VM 和插入历史变化，
/// 不能让它决定一张表算不算列表，或者先报哪个错。
fn entries(table: &Table) -> mlua::Result<Vec<(Value, Value)>> {
    let mut entries = table
        .pairs::<Value, Value>()
        .collect::<mlua::Result<Vec<_>>>()?;
    let rank = |key: &Value| match (integral(key), key) {
        (Some(index), _) => (0, index, Vec::new()),
        (None, Value::String(name)) => (1, 0, name.as_bytes().to_vec()),
        _ => (2, 0, Vec::new()),
    };
    entries.sort_by_cached_key(|(key, _)| rank(key));
    Ok(entries)
}

fn is_array(entries: &[(Value, Value)]) -> bool {
    entries
        .iter()
        .enumerate()
        .all(|(index, (key, _))| integral(key) == Some(index as i64 + 1))
}

/// Hlc 的分量必须是范围内的整数，不接受数字字符串。
fn hlc_part<T: TryFrom<i64>>(table: &Table, key: &str, path: &str) -> Result<T, PluginError> {
    integral(&table.raw_get::<Value>(key)?)
        .and_then(|value| T::try_from(value).ok())
        .ok_or_else(|| PluginError::manifest(format!("{path}: `{key}` is not a valid hlc part")))
}

fn mismatch<T>(path: &str, expected: &str, value: &Value) -> Result<T, PluginError> {
    Err(PluginError::manifest(format!(
        "{path}: expected {expected}, got `{}`",
        value.type_name()
    )))
}

/// 校验一个已经是规范形状的值。`Null` 一律放行，表示字段缺席。
pub(crate) fn check(
    value: &CanonicalValue,
    spec: &TypeSpec,
    path: &str,
) -> Result<(), PluginError> {
    if matches!(value, CanonicalValue::Null) {
        return Ok(());
    }
    match spec {
        TypeSpec::Optional(inner) => check(value, inner, path),
        TypeSpec::Any => Ok(()),
        TypeSpec::Map => match value {
            CanonicalValue::Map(_) => check_open(value, path, 0),
            _ => Err(type_error(path, "map", value)),
        },
        TypeSpec::Bool => matches!(value, CanonicalValue::Bool(_))
            .then_some(())
            .ok_or_else(|| type_error(path, "bool", value)),
        TypeSpec::Int(kind) => match value {
            CanonicalValue::Int(number) => {
                let (low, high) = kind.bounds();
                if *number < low || *number > high {
                    Err(PluginError::manifest(format!(
                        "{path}: {number} is out of range for {}",
                        spec.describe()
                    )))
                } else {
                    Ok(())
                }
            }
            _ => Err(type_error(path, &spec.describe(), value)),
        },
        TypeSpec::Float => match value {
            CanonicalValue::Int(_) | CanonicalValue::Float(_) => Ok(()),
            _ => Err(type_error(path, "float", value)),
        },
        TypeSpec::Text => matches!(value, CanonicalValue::String(_))
            .then_some(())
            .ok_or_else(|| type_error(path, "text", value)),
        TypeSpec::Bytes => matches!(value, CanonicalValue::Bytes(_))
            .then_some(())
            .ok_or_else(|| type_error(path, "bytes", value)),
        TypeSpec::Ref => matches!(value, CanonicalValue::Ref(_))
            .then_some(())
            .ok_or_else(|| type_error(path, "ref", value)),
        TypeSpec::Blob => matches!(value, CanonicalValue::Blob(_))
            .then_some(())
            .ok_or_else(|| type_error(path, "blob", value)),
        TypeSpec::Hlc => matches!(value, CanonicalValue::Hlc(_))
            .then_some(())
            .ok_or_else(|| type_error(path, "hlc", value)),
        TypeSpec::List(inner) => match value {
            CanonicalValue::List(items) => {
                for (index, item) in items.iter().enumerate() {
                    check(item, inner, &format!("{path}[{index}]"))?;
                }
                Ok(())
            }
            _ => Err(type_error(path, "list", value)),
        },
    }
}

fn type_error(path: &str, expected: &str, value: &CanonicalValue) -> PluginError {
    PluginError::manifest(format!("{path}: expected {expected}, got {}", kind(value)))
}

fn kind(value: &CanonicalValue) -> &'static str {
    match value {
        CanonicalValue::Null => "null",
        CanonicalValue::Bool(_) => "bool",
        CanonicalValue::Int(_) => "int",
        CanonicalValue::Float(_) => "float",
        CanonicalValue::String(_) => "text",
        CanonicalValue::Bytes(_) => "bytes",
        CanonicalValue::List(_) => "list",
        CanonicalValue::Map(_) => "map",
        CanonicalValue::Ref(_) => "ref",
        CanonicalValue::Blob(_) => "blob",
        CanonicalValue::Hlc(_) => "hlc",
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

fn unhex(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (index, slot) in out.iter_mut().enumerate() {
        let high = text.as_bytes()[index * 2];
        let low = text.as_bytes()[index * 2 + 1];
        *slot = (hex_digit(high)? << 4) | hex_digit(low)?;
    }
    Some(out)
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}
