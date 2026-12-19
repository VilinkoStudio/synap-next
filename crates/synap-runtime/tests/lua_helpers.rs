//! 在真实插件的声明、Trait 提取和投影中验证 `synap.date`、`synap.text`。

use serde_json::json;
use synap_core::{CanonicalValue, EntityId, KeyScalar};
use synap_runtime::{from_json, to_json, Registry, VersionedName};

#[test]
fn a_projection_formats_the_local_day_and_a_short_preview() {
    let source = r#"
plugin "test.helpers" { api = 1 }
trait "test.helpers/Card@1" {
  read = { day = "text", body = "text" },
}
schema "test.helpers/note" {
  fields = { body = "text", at_ms = "i64", offset = "int" },
  args = { body = "text", at_ms = "i64", offset = "int" },
  construct = function(args) return args end,
}
impl "test.helpers/Card@1" {
  schema = "test.helpers/note@1",
  extract = function(r)
    return { day = synap.date.from_ms(r.at_ms, r.offset), body = r.body }
  end,
}
projection "test.helpers/by_day" {
  from = "test.helpers/Card@1",
  map = function(t)
    local names = { "一", "二", "三", "四", "五", "六", "日" }
    local parts = synap.date.parts(t.Card.day)
    return { t.Card.day }, {
      weekday = string.format("周%s", names[parts.weekday]),
      excerpt = synap.text.excerpt(t.Card.body, 4),
      clipped = synap.text.clip_bytes(t.Card.body, 7),
    }
  end,
  index = true,
}
"#;
    let registry = Registry::load([source.as_bytes()]).expect("load journal projection");
    let schema = VersionedName::parse("test.helpers/note@1").unwrap();
    // 2026-12-18 16:30 UTC，UTC+08:00 已是第二天。
    let args = from_json(&json!({
        "body": "你好世界以及更多\n", "at_ms": 1_797_611_400_000_i64, "offset": 480,
    }))
    .unwrap();
    let payload = registry.construct(&schema, &args).unwrap();
    let meta = registry
        .projection_metas()
        .into_iter()
        .find(|meta| meta.name == "test.helpers/by_day")
        .expect("projection");
    let (key, bytes) = registry
        .projection_row(&meta, EntityId::new(), &schema, &payload)
        .unwrap()
        .expect("day row");
    assert_eq!(key.parts[0].scalar, KeyScalar::Text("2026-12-19".into()));
    assert_eq!(
        to_json(&CanonicalValue::decode(&bytes).unwrap()),
        json!({"weekday":"周六", "excerpt":"你好世界…", "clipped":"你好"})
    );
}

fn check_lua(assertions: &str) {
    let source = format!("plugin \"test.check\" {{ api = 1 }}\n{assertions}");
    Registry::load([source.as_bytes()]).expect("plugin assertions");
}

#[test]
fn calendar_respects_leap_years_explicit_offsets_and_range() {
    check_lua(
        r#"
local date = synap.date
assert(date.iso(1, 2, 3) == "0001-02-03")
assert(date.iso(2000, 2, 29) == "2000-02-29")
assert(date.iso(1900, 2, 29) == nil and date.iso(0, 1, 1) == nil)
assert(date.iso(2024, 13, 1) == nil and date.iso(2024, 2, 30) == nil)
local leap = date.parts("2024-02-29")
assert(leap.year == 2024 and leap.month == 2 and leap.day == 29 and leap.weekday == 4)
for _, day in ipairs({"2024-2-29", "2023-02-29", "0000-01-01", "2024-01-01 ", "２０２４"}) do
  assert(date.parts(day) == nil and date.add_days(day, 1) == nil)
end
assert(date.add_days("2024-02-29", 1) == "2024-03-01")
assert(date.add_days("2024-01-01", -1) == "2023-12-31")
assert(date.add_days("0001-01-01", -1) == nil and date.add_days("9999-12-31", 1) == nil)
assert(date.add_days("2024-01-01", 9007199254740991) == nil)
assert(date.from_ms(-1, 0) == "1969-12-31" and date.from_ms(-1, 90) == "1970-01-01")
assert(date.from_ms(0, -90) == "1969-12-31")
assert(date.from_ms(253402300800000, -1) == "9999-12-31")
assert(date.from_ms(253402300800000, 0) == nil)
assert(date.from_ms(9007199254740991, 1439) == nil)
assert(date.from_ms(-9007199254740991, -1439) == nil)
"#,
    );
}

#[test]
fn text_distinguishes_utf8_bytes_from_normalized_scalars() {
    check_lua(
        r#"
local text = synap.text
assert(text.clip_bytes("鸟a", 1) == "" and text.clip_bytes("鸟a", 3) == "鸟")
assert(text.clip_bytes("鸟a", 4) == "鸟a" and text.clip_bytes("a", 0) == "")
assert(text.excerpt("你好世界   \n", 4) == "你好世界")
assert(text.excerpt("  春　\n夏  秋", 4) == "春 夏…")
assert(text.excerpt("hello world", 6) == "hello…" and text.excerpt("hello world", 5) == "hello…")
assert(text.excerpt("a", 0) == "" and text.excerpt("  \t", 4) == "")
assert(text.excerpt("abc", 9007199254740991) == "abc")
assert(text.clip_bytes(" abc\n", 9007199254740991) == " abc\n")
"#,
    );
}

#[test]
fn invalid_arguments_and_library_overwrites_are_errors() {
    check_lua(
        r#"
local text, date = synap.text, synap.date
assert(not pcall(text.clip_bytes, 1, 2))
assert(not pcall(text.excerpt, true, 2))
assert(not pcall(text.clip_bytes, string.char(0xff), 0))
assert(not pcall(text.excerpt, string.char(0xc3, 0x28), 2))
for _, limit in ipairs({-1, 1.5, "2", 0/0, math.huge, 2^53}) do
  assert(not pcall(text.excerpt, "abc", limit))
  assert(not pcall(text.clip_bytes, "abc", limit))
end
assert(not pcall(date.add_days, "2024-01-01", 1.5))
assert(not pcall(date.iso, "2024", 1, 1))
assert(not pcall(date.parts, 20241219))
assert(not pcall(date.from_ms, 0, 1440) and not pcall(date.from_ms, 0))
assert(not pcall(function() text.excerpt = nil end))
assert(not pcall(function() date.iso = nil end))
assert(not pcall(function() synap.date = {} end))
"#,
    );
}
