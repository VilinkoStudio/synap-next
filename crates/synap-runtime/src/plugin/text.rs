//! `synap.text`：按字节裁 UTF-8 前缀，以及按 Unicode 标量做空白折叠摘录。

use mlua::{Lua, Table, Value};

pub(super) fn library(lua: &Lua) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.raw_set("clip_bytes", lua.create_function(clip_bytes)?)?;
    table.raw_set("excerpt", lua.create_function(excerpt)?)?;
    Ok(table)
}

fn limit(value: &Value, name: &str) -> mlua::Result<u64> {
    u64::try_from(super::integer(value, name)?)
        .map_err(|_| mlua::Error::runtime(format!("{name} must be nonnegative")))
}

fn clip_bytes(lua: &Lua, (value, n): (Value, Value)) -> mlua::Result<Value> {
    let n = limit(&n, "clip_bytes n")?;
    {
        let text = super::string(&value, "clip_bytes text")?.to_str()?;
        if n < text.len() as u64 {
            let prefix = &text[..text.floor_char_boundary(n as usize)];
            return Ok(Value::String(lua.create_string(prefix)?));
        }
    }
    Ok(value)
}

fn excerpt(_: &Lua, (value, n): (Value, Value)) -> mlua::Result<String> {
    let n = limit(&n, "excerpt n")?;
    let text = super::string(&value, "excerpt text")?.to_str()?;
    Ok(excerpt_text(&text, n))
}

/// 空白延迟到下一段正文才写出，避免把尾部空白当成被截掉的内容。
fn excerpt_text(text: &str, mut remaining: u64) -> String {
    let mut out = String::new();
    if remaining == 0 {
        return out;
    }
    let mut space = false;
    for c in text.chars() {
        if c.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if remaining <= u64::from(space) {
            out.push('…');
            break;
        }
        if space {
            out.push(' ');
            remaining -= 1;
            space = false;
        }
        out.push(c);
        remaining -= 1;
    }
    out
}
