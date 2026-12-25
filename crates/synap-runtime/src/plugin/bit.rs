//! `bit.*`：32 位有符号位运算，与旧 VM 自带的库逐位一致。
//!
//! Luau 自带的 `bit32` 用无符号结果，并且截断小数；已有插件依赖的是这里的规则。

use mlua::{Lua, MultiValue, Table, Value};

/// 取低 32 位。加上 2^52 + 2^51 后，double 的尾数低位就是四舍六入五成双的整数。
fn to_bit(value: f64) -> i32 {
    (value + 6_755_399_441_055_744.0).to_bits() as i32
}

/// `(函数名, 最少参数, 运算)`。运算收到全部已换算的参数。
type Operation = (&'static str, usize, fn(&[i32]) -> i32);

const OPERATIONS: [Operation; 11] = [
    ("tobit", 1, |a| a[0]),
    ("bnot", 1, |a| !a[0]),
    ("bswap", 1, |a| a[0].swap_bytes()),
    ("band", 1, |a| a.iter().fold(-1, |x, y| x & y)),
    ("bor", 1, |a| a.iter().fold(0, |x, y| x | y)),
    ("bxor", 1, |a| a.iter().fold(0, |x, y| x ^ y)),
    ("lshift", 2, |a| a[0].wrapping_shl(a[1] as u32)),
    ("rshift", 2, |a| {
        (a[0] as u32).wrapping_shr(a[1] as u32) as i32
    }),
    ("arshift", 2, |a| a[0].wrapping_shr(a[1] as u32)),
    ("rol", 2, |a| a[0].rotate_left(a[1] as u32 & 31)),
    ("ror", 2, |a| a[0].rotate_right(a[1] as u32 & 31)),
];

fn arguments(name: &str, least: usize, args: &MultiValue) -> mlua::Result<Vec<i32>> {
    let count = args.len().max(least);
    (0..count)
        .map(|index| {
            let value = args.get(index).unwrap_or(&Value::Nil);
            let number = match value {
                Value::String(text) => crate::number::parse(&text.as_bytes()),
                other => crate::lua_value::number(other),
            };
            number.map(to_bit).ok_or_else(|| {
                mlua::Error::runtime(format!(
                    "bad argument #{} to '{name}' (number expected, got {})",
                    index + 1,
                    crate::number::kind(value)
                ))
            })
        })
        .collect()
}

pub(super) fn library(lua: &Lua) -> mlua::Result<Table> {
    let library = lua.create_table()?;
    for (name, least, apply) in OPERATIONS {
        library.raw_set(
            name,
            lua.create_function(move |_, args: MultiValue| {
                Ok(f64::from(apply(&arguments(name, least, &args)?)))
            })?,
        )?;
    }
    library.raw_set(
        "tohex",
        lua.create_function(|_, args: MultiValue| {
            let args = arguments("tohex", 1, &args)?;
            let width = args.get(1).copied().unwrap_or(8);
            let digits = width.unsigned_abs().min(254) as usize;
            let value = args[0] as u32;
            let value = if digits < 8 {
                value & ((1 << (4 * digits)) - 1)
            } else {
                value
            };
            Ok(match (digits, width < 0) {
                (0, _) => String::new(),
                (_, true) => format!("{value:0digits$X}"),
                (_, false) => format!("{value:0digits$x}"),
            })
        })?,
    )?;
    Ok(library)
}
