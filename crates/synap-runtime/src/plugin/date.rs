//! 确定性日历：ISO 日期构造、拆分、毫秒换日与加减天数。

use chrono::{DateTime, Datelike, Days, NaiveDate};

const MIN_YEAR: i32 = 1;
const MAX_YEAR: i32 = 9999;
const MIN_OFFSET_MINUTES: i64 = -1439;
const MAX_OFFSET_MINUTES: i64 = 1439;

pub(super) fn library(lua: &mlua::Lua) -> mlua::Result<mlua::Table> {
    let lib = lua.create_table()?;
    lib.raw_set(
        "iso",
        lua.create_function(
            |_, (year, month, day): (mlua::Value, mlua::Value, mlua::Value)| {
                iso(&year, &month, &day)
            },
        )?,
    )?;
    lib.raw_set(
        "parts",
        lua.create_function(|lua, day: mlua::Value| parts(lua, &day))?,
    )?;
    lib.raw_set(
        "from_ms",
        lua.create_function(|_, (ms, offset_minutes): (mlua::Value, mlua::Value)| {
            from_ms(&ms, &offset_minutes)
        })?,
    )?;
    lib.raw_set(
        "add_days",
        lua.create_function(|_, (day, delta): (mlua::Value, mlua::Value)| add_days(&day, &delta))?,
    )?;
    Ok(lib)
}

fn iso(year: &mlua::Value, month: &mlua::Value, day: &mlua::Value) -> mlua::Result<Option<String>> {
    let year = super::integer(year, "year")?;
    let month = super::integer(month, "month")?;
    let day = super::integer(day, "day")?;
    Ok(civil_date(year, month, day).map(|date| date.to_string()))
}

fn parts(lua: &mlua::Lua, day: &mlua::Value) -> mlua::Result<Option<mlua::Table>> {
    let Some(date) = parse_day(day)? else {
        return Ok(None);
    };
    let table = lua.create_table()?;
    table.raw_set("year", date.year())?;
    table.raw_set("month", date.month())?;
    table.raw_set("day", date.day())?;
    table.raw_set("weekday", date.weekday().number_from_monday())?;
    Ok(Some(table))
}

fn from_ms(ms: &mlua::Value, offset_minutes: &mlua::Value) -> mlua::Result<Option<String>> {
    let ms = super::integer(ms, "ms")?;
    let offset_minutes = super::integer(offset_minutes, "offset_minutes")?;
    if !(MIN_OFFSET_MINUTES..=MAX_OFFSET_MINUTES).contains(&offset_minutes) {
        return Err(mlua::Error::RuntimeError(
            "offset_minutes must be an integer from -1439 to 1439".to_owned(),
        ));
    }
    // 先平移再取 UTC 日历日，避免极端时间戳转本地日期时越出 chrono 的范围。
    // 输入限定在 Lua 的安全整数范围，偏移不足一天，和仍可用 i64 表示。
    Ok(
        DateTime::from_timestamp_millis(ms + offset_minutes * 60_000)
            .and_then(|local| civil_iso(local.date_naive())),
    )
}

fn add_days(day: &mlua::Value, delta: &mlua::Value) -> mlua::Result<Option<String>> {
    let delta = super::integer(delta, "delta")?;
    let Some(date) = parse_day(day)? else {
        return Ok(None);
    };
    let shifted = if delta >= 0 {
        date.checked_add_days(Days::new(delta as u64))
    } else {
        date.checked_sub_days(Days::new(delta.unsigned_abs()))
    };
    Ok(shifted.and_then(civil_iso))
}

fn parse_day(value: &mlua::Value) -> mlua::Result<Option<NaiveDate>> {
    let text = super::string(value, "day")?;
    let text = text.to_str()?;
    Ok(parse_iso_day(&text))
}

fn parse_iso_day(text: &str) -> Option<NaiveDate> {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let year = parse_digits(&bytes[0..4])?;
    let month = parse_digits(&bytes[5..7])?;
    let day = parse_digits(&bytes[8..10])?;
    civil_date(i64::from(year), i64::from(month), i64::from(day))
}

fn parse_digits(bytes: &[u8]) -> Option<u32> {
    let mut value = 0u32;
    for &byte in bytes {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value * 10 + u32::from(byte - b'0');
    }
    Some(value)
}

fn civil_date(year: i64, month: i64, day: i64) -> Option<NaiveDate> {
    let year = i32::try_from(year).ok()?;
    let month = u32::try_from(month).ok()?;
    let day = u32::try_from(day).ok()?;
    if !(MIN_YEAR..=MAX_YEAR).contains(&year) {
        return None;
    }
    NaiveDate::from_ymd_opt(year, month, day)
}

fn civil_iso(date: NaiveDate) -> Option<String> {
    if (MIN_YEAR..=MAX_YEAR).contains(&date.year()) {
        Some(date.to_string())
    } else {
        None
    }
}
