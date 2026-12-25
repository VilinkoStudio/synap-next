//! 数字与文本互转，以及 `string.format`。
//!
//! 数字的写法会进投影键和正文，所以不能随 VM、C 库或系统区域设置变化。规则沿用旧 VM：
//! 默认 `%.14g`，十进制与十六进制都能读，舍入到最近的偶数。

use mlua::{MultiValue, Value};

/// 数字的默认文本。
pub(crate) fn text(value: f64) -> String {
    let spec = Spec {
        precision: Some(14),
        conversion: b'g',
        ..Spec::default()
    };
    let mut out = Vec::new();
    float(&mut out, &spec, value);
    String::from_utf8(out).expect("numbers format as ASCII")
}

/// 读一个数字：可带首尾空白、正负号、小数、指数，`0x` 十六进制（含小数与 `p` 指数），
/// `0b` 二进制，以及 `inf` / `nan`。
pub(crate) fn parse(text: &[u8]) -> Option<f64> {
    let text = text.trim_ascii_start_with_vt();
    let (negative, text) = match text.split_first()? {
        (b'-', rest) => (true, rest),
        (b'+', rest) => (false, rest),
        _ => (false, text),
    };
    let text = std::str::from_utf8(text.trim_ascii_end_with_vt())
        .ok()?
        .to_ascii_lowercase();
    let value = match text.as_str() {
        "inf" | "infinity" => f64::INFINITY,
        "nan" => return Some(f64::NAN),
        _ => match text.get(..2) {
            Some("0x") => hexadecimal(&text[2..])?,
            Some("0b") => binary(&text[2..])?,
            _ => decimal(&text)?,
        },
    };
    Some(if negative { -value } else { value })
}

/// `tonumber(text, base)`：无符号 64 位整数，溢出时饱和。
pub(crate) fn parse_radix(text: &[u8], base: u32) -> Option<f64> {
    let text = text.trim_ascii_start_with_vt().trim_ascii_end_with_vt();
    let (negative, digits) = match text.split_first()? {
        (b'-', rest) => (true, rest),
        (b'+', rest) => (false, rest),
        _ => (false, text),
    };
    let digits = match digits {
        [b'0', b'x' | b'X', rest @ ..] if base == 16 && !rest.is_empty() => rest,
        [b'0', b'b' | b'B', rest @ ..] if base == 2 && !rest.is_empty() => rest,
        _ => digits,
    };
    let mut value = 0u64;
    for byte in digits {
        let digit = u64::from(char::from(*byte).to_digit(base)?);
        value = value.saturating_mul(u64::from(base)).saturating_add(digit);
    }
    let value = value as f64;
    (!digits.is_empty()).then_some(if negative { -value } else { value })
}

/// Rust 的 ASCII 空白不含 `\v`，Lua 的含。
trait TrimLua {
    fn trim_ascii_start_with_vt(&self) -> &Self;
    fn trim_ascii_end_with_vt(&self) -> &Self;
}

fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | 9..=13)
}

impl TrimLua for [u8] {
    fn trim_ascii_start_with_vt(&self) -> &Self {
        let start = self.iter().position(|byte| !is_space(*byte));
        &self[start.unwrap_or(self.len())..]
    }

    fn trim_ascii_end_with_vt(&self) -> &Self {
        let end = self.iter().rposition(|byte| !is_space(*byte));
        &self[..end.map_or(0, |end| end + 1)]
    }
}

fn decimal(text: &str) -> Option<f64> {
    let (mantissa, exponent) = match text.split_once('e') {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (text, None),
    };
    let digits = mantissa.bytes().filter(u8::is_ascii_digit).count();
    let points = mantissa.bytes().filter(|byte| *byte == b'.').count();
    if digits == 0 || points > 1 || digits + points != mantissa.len() {
        return None;
    }
    if let Some(exponent) = exponent {
        parse_exponent(exponent)?;
    }
    text.parse().ok()
}

fn parse_exponent(text: &str) -> Option<i32> {
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let value: i32 = text.parse().ok()?;
    (value.unsigned_abs() < 1 << 20).then_some(value)
}

fn binary(digits: &str) -> Option<f64> {
    if digits.is_empty() || digits.len() > 64 || !digits.bytes().all(|b| matches!(b, b'0' | b'1')) {
        return None;
    }
    u64::from_str_radix(digits, 2)
        .ok()
        .map(|value| value as f64)
}

fn hexadecimal(text: &str) -> Option<f64> {
    let (mantissa, exponent) = match text.split_once('p') {
        Some((mantissa, exponent)) => (mantissa, parse_exponent(exponent)?),
        None => (text, 0),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if whole.is_empty() && fraction.is_empty() {
        return None;
    }
    // 前 15 位有效数字进尾数，其余只留一个粘滞位参与舍入。
    let mut value = 0u64;
    let mut kept = 0;
    let mut dropped = 0i32;
    for byte in whole.bytes().chain(fraction.bytes()) {
        let digit = u64::from(char::from(byte).to_digit(16)?);
        if kept < 15 {
            value = value << 4 | digit;
            kept += i32::from(value != 0);
        } else {
            value |= u64::from(digit != 0);
            dropped += 1;
        }
    }
    let shift = exponent
        .checked_add(4 * dropped)?
        .checked_sub(4 * i32::try_from(fraction.len()).ok()?)?;
    Some(scale(value as f64, shift))
}

/// `value * 2^shift`，分步乘以免中间结果提前溢出。
fn scale(mut value: f64, mut shift: i32) -> f64 {
    while shift > 1000 && value.is_finite() && value != 0.0 {
        value *= 2f64.powi(1000);
        shift -= 1000;
    }
    while shift < -1000 && value != 0.0 {
        value *= 2f64.powi(-1000);
        shift += 1000;
    }
    value * 2f64.powi(shift.clamp(-1000, 1000))
}

/// 源码里与 `value` 逐位相同、又不含小数点的写法。C 库读小数点时受区域设置影响。
pub(crate) fn exact_literal(value: f64) -> String {
    if value.is_infinite() {
        return "1e999".to_owned();
    }
    if value.fract() == 0.0 && value < 1e18 {
        return format!("{value:.0}");
    }
    let bits = value.to_bits();
    let biased = (bits >> 52 & 0x7ff) as i32;
    let fraction = bits & ((1 << 52) - 1);
    let (mantissa, exponent) = if biased == 0 {
        (fraction, -1074)
    } else {
        (fraction | 1 << 52, biased - 1075)
    };
    format!("({mantissa}*2^{exponent})")
}

/// 一条 `%` 说明。
#[derive(Debug, Clone, Default)]
struct Spec {
    left: bool,
    plus: bool,
    zero: bool,
    space: bool,
    alternate: bool,
    width: usize,
    precision: Option<usize>,
    conversion: u8,
}

/// `string.format`。错误以文本返回，由沙箱脚本按调用者的位置抛出。
pub(crate) fn format(template: &[u8], args: &MultiValue) -> mlua::Result<Result<Vec<u8>, String>> {
    let mut out = Vec::with_capacity(template.len() + 16);
    let mut args = args.iter();
    let mut index = 1;
    let mut at = 0;
    while let Some(&byte) = template.get(at) {
        at += 1;
        if byte != b'%' {
            out.push(byte);
            continue;
        }
        let start = at - 1;
        if template.get(at) == Some(&b'%') {
            out.push(b'%');
            at += 1;
            continue;
        }
        let spec = match directive(template, &mut at) {
            Some(spec) => spec,
            None => {
                return Ok(Err(format!(
                    "invalid option '{}' to 'format'",
                    String::from_utf8_lossy(&template[start..at])
                )));
            }
        };
        index += 1;
        let Some(value) = args.next() else {
            return Ok(Err(format!(
                "bad argument #{index} to 'format' (value expected)"
            )));
        };
        if matches!(spec.conversion, b's' | b'q' | b'*') {
            let value = display(value)?;
            match spec.conversion {
                b'q' => quoted(&mut out, &value),
                _ => {
                    let kept = spec.precision.unwrap_or(value.len()).min(value.len());
                    pad(&mut out, &spec, &value[..kept]);
                }
            }
            continue;
        }
        let number = match value {
            Value::String(value) => parse(&value.as_bytes()),
            other => crate::lua_value::number(other),
        };
        let Some(number) = number else {
            return Ok(Err(format!(
                "bad argument #{index} to 'format' (number expected, got {})",
                kind(value)
            )));
        };
        match spec.conversion {
            // 字符码先收成 32 位整数，越界得 0。
            b'c' => {
                let code = if number.abs() < 2_147_483_648.0 {
                    number as i32
                } else {
                    0
                };
                pad(&mut out, &spec, &[code as u8]);
            }
            b'd' | b'i' => {
                let value = to_i64(number);
                let sign = if value < 0 {
                    "-"
                } else if spec.plus {
                    "+"
                } else if spec.space {
                    " "
                } else {
                    ""
                };
                integer(&mut out, &spec, sign, value.unsigned_abs().to_string());
            }
            b'u' => integer(&mut out, &spec, "", to_u64(number).to_string()),
            b'o' => {
                let mut digits = format!("{:o}", to_u64(number));
                if spec.alternate && digits != "0" {
                    digits.insert(0, '0');
                }
                integer(&mut out, &spec, "", digits);
            }
            b'x' | b'X' => {
                let value = to_u64(number);
                let (digits, prefix) = if spec.conversion == b'x' {
                    (format!("{value:x}"), "0x")
                } else {
                    (format!("{value:X}"), "0X")
                };
                let prefix = if spec.alternate && value != 0 {
                    prefix
                } else {
                    ""
                };
                integer(&mut out, &spec, prefix, digits);
            }
            _ => float(&mut out, &spec, number),
        }
    }
    Ok(Ok(out))
}

fn directive(template: &[u8], at: &mut usize) -> Option<Spec> {
    let mut spec = Spec::default();
    let peek = |at: usize| template.get(at).copied().unwrap_or(0);
    if peek(*at) == b'*' {
        *at += 1;
        spec.conversion = b'*';
        return Some(spec);
    }
    loop {
        match peek(*at) {
            b'-' => spec.left = true,
            b'+' => spec.plus = true,
            b'0' => spec.zero = true,
            b' ' => spec.space = true,
            b'#' => spec.alternate = true,
            _ => break,
        }
        *at += 1;
    }
    // 宽度与精度最多两位数字。
    let digits = |at: &mut usize| {
        let mut value = 0;
        for _ in 0..2 {
            if peek(*at).is_ascii_digit() {
                value = value * 10 + usize::from(peek(*at) - b'0');
                *at += 1;
            }
        }
        value
    };
    spec.width = digits(at);
    if peek(*at) == b'.' {
        *at += 1;
        spec.precision = Some(digits(at));
    }
    spec.conversion = peek(*at);
    if *at < template.len() {
        *at += 1;
    }
    // `%p` 打印内存地址，结果每次不同，不提供。
    b"diucoxXsqeEfFgGaA"
        .contains(&spec.conversion)
        .then_some(spec)
}

/// 值的文本。表、函数等只写种类名：地址不确定。
fn display(value: &Value) -> mlua::Result<Vec<u8>> {
    Ok(match value {
        Value::Nil => b"nil".to_vec(),
        Value::Boolean(value) => value.to_string().into_bytes(),
        Value::Integer(_) | Value::Number(_) => {
            text(crate::lua_value::number(value).unwrap_or_default()).into_bytes()
        }
        Value::String(value) => value.as_bytes().to_vec(),
        Value::Table(table) => {
            let custom = match table.metatable() {
                Some(metatable) => metatable.raw_get::<Value>("__tostring")?,
                None => Value::Nil,
            };
            match custom {
                Value::Function(function) => match function.call::<Value>(table)? {
                    Value::Table(_) => b"table".to_vec(),
                    value => display(&value)?,
                },
                _ => b"table".to_vec(),
            }
        }
        other => kind(other).as_bytes().to_vec(),
    })
}

/// Lua 里 `type(value)` 的结果。
pub(crate) fn kind(value: &Value) -> &'static str {
    match value {
        Value::Integer(_) => "number",
        Value::LightUserData(_) | Value::UserData(_) | Value::Error(_) => "userdata",
        other => other.type_name(),
    }
}

/// 向零取整。超出 64 位时取最小值，与旧 VM 在 x86 上的结果一致。
fn to_i64(value: f64) -> i64 {
    if (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&value) {
        value as i64
    } else {
        i64::MIN
    }
}

fn to_u64(value: f64) -> u64 {
    if value >= 9_223_372_036_854_775_808.0 {
        to_i64(value - 18_446_744_073_709_551_616.0) as u64
    } else {
        to_i64(value) as u64
    }
}

fn pad(out: &mut Vec<u8>, spec: &Spec, body: &[u8]) {
    let fill = spec.width.saturating_sub(body.len());
    if spec.left {
        out.extend_from_slice(body);
    }
    out.resize(out.len() + fill, b' ');
    if !spec.left {
        out.extend_from_slice(body);
    }
}

fn integer(out: &mut Vec<u8>, spec: &Spec, prefix: &str, mut digits: String) {
    if spec.precision == Some(0) && digits == "0" && !(spec.conversion == b'o' && spec.alternate) {
        digits.clear();
    }
    let wanted = match spec.precision {
        Some(precision) => precision,
        None if spec.zero && !spec.left => spec.width.saturating_sub(prefix.len()),
        None => 0,
    };
    let zeros = "0".repeat(wanted.saturating_sub(digits.len()));
    pad(out, spec, format!("{prefix}{zeros}{digits}").as_bytes());
}

fn quoted(out: &mut Vec<u8>, value: &[u8]) {
    out.push(b'"');
    for (at, byte) in value.iter().enumerate() {
        match byte {
            b'"' | b'\\' | b'\n' => out.extend([b'\\', *byte]),
            0..=31 | 127 => {
                let digits = value.get(at + 1).is_some_and(u8::is_ascii_digit);
                let code = if digits {
                    format!("\\{byte:03}")
                } else {
                    format!("\\{byte}")
                };
                out.extend(code.into_bytes());
            }
            _ => out.push(*byte),
        }
    }
    out.push(b'"');
}

fn float(out: &mut Vec<u8>, spec: &Spec, value: f64) {
    let upper = spec.conversion.is_ascii_uppercase();
    let sign = if value.is_sign_negative() && !value.is_nan() {
        "-"
    } else if spec.plus && !value.is_nan() {
        "+"
    } else if spec.space {
        " "
    } else {
        ""
    };
    let magnitude = value.abs();
    let (prefix, body) = if !value.is_finite() {
        let name = if value.is_nan() { "nan" } else { "inf" };
        ("", name.to_owned())
    } else {
        match spec.conversion.to_ascii_lowercase() {
            b'f' => ("", fixed(magnitude, spec.precision.unwrap_or(6), spec)),
            b'e' => (
                "",
                scientific(magnitude, spec.precision.unwrap_or(6), spec).0,
            ),
            b'a' => ("0x", hex_digits(magnitude, spec)),
            _ => ("", general(magnitude, spec)),
        }
    };
    let mut full = format!("{sign}{prefix}");
    if spec.zero && !spec.left && value.is_finite() {
        let used = full.len() + body.len();
        full.push_str(&"0".repeat(spec.width.saturating_sub(used)));
    }
    full.push_str(&body);
    if upper {
        full.make_ascii_uppercase();
    }
    pad(out, spec, full.as_bytes());
}

fn fixed(value: f64, precision: usize, spec: &Spec) -> String {
    let mut out = format!("{value:.precision$}");
    if precision == 0 && spec.alternate {
        out.push('.');
    }
    out
}

/// 科学计数法与它的十进制指数。
fn scientific(value: f64, precision: usize, spec: &Spec) -> (String, i32) {
    let text = format!("{value:.precision$e}");
    let (mantissa, exponent) = text.split_once('e').expect("LowerExp writes an exponent");
    let exponent: i32 = exponent
        .parse()
        .expect("LowerExp writes a decimal exponent");
    let point = if precision == 0 && spec.alternate {
        "."
    } else {
        ""
    };
    let sign = if exponent < 0 { '-' } else { '+' };
    (
        format!("{mantissa}{point}e{sign}{:02}", exponent.abs()),
        exponent,
    )
}

fn general(value: f64, spec: &Spec) -> String {
    let precision = spec.precision.unwrap_or(6).max(1);
    let (science, exponent) = scientific(value, precision - 1, spec);
    let strip = |text: &str| {
        if spec.alternate || !text.contains('.') {
            text.to_owned()
        } else {
            text.trim_end_matches('0').trim_end_matches('.').to_owned()
        }
    };
    if (-4..precision as i32).contains(&exponent) {
        let decimals = (precision as i32 - 1 - exponent) as usize;
        return strip(&fixed(value, decimals, spec));
    }
    let (mantissa, exponent) = science.split_once('e').expect("written above");
    format!("{}e{exponent}", strip(mantissa))
}

/// `%a` 的数字部分，不含 `0x`。
fn hex_digits(value: f64, spec: &Spec) -> String {
    let mut bits = value.to_bits();
    let mut exponent = (bits >> 52) as i32;
    bits &= (1 << 52) - 1;
    if exponent != 0 {
        bits |= 1 << 52;
        exponent -= 1023;
    } else if bits != 0 {
        let shift = bits.leading_zeros() as i32 - 11;
        exponent = -1022 - shift;
        bits <<= shift;
    }
    let precision = match spec.precision {
        None => 13 - ((bits | 1 << 52).trailing_zeros() / 4) as usize,
        Some(precision) => {
            if precision < 13 {
                bits += 1 << (51 - precision * 4);
            }
            precision
        }
    };
    let mut out = (bits >> 52).to_string();
    if precision > 0 || spec.alternate {
        out.push('.');
        let digits = format!("{:013x}", bits & ((1 << 52) - 1));
        out.push_str(&digits[..precision.min(13)]);
        out.push_str(&"0".repeat(precision.saturating_sub(13)));
    }
    let sign = if exponent < 0 { '-' } else { '+' };
    format!("{out}p{sign}{}", exponent.abs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn formatted(template: &str, value: f64) -> String {
        let args = MultiValue::from_iter([Value::Number(value)]);
        let out = format(template.as_bytes(), &args).unwrap().unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn numbers_print_with_fourteen_digits() {
        for (value, expected) in [
            (0.0, "0"),
            (-0.0, "-0"),
            (0.1 + 0.2, "0.3"),
            (1e14, "1e+14"),
            (99_999_999_999_999.0, "99999999999999"),
            (1_700_000_000_123.0, "1700000000123"),
            (9_007_199_254_740_991.0, "9.007199254741e+15"),
            (1.0 / 3.0, "0.33333333333333"),
            (1e-5, "1e-05"),
            (f64::INFINITY, "inf"),
            (f64::NEG_INFINITY, "-inf"),
            (f64::NAN, "nan"),
        ] {
            assert_eq!(text(value), expected);
        }
    }

    #[test]
    fn format_matches_the_previous_vm() {
        for (template, value, expected) in [
            ("%5.2f|", 2.5, " 2.50|"),
            ("%.0f", 2.5, "2"),
            ("%.0f", 3.5, "4"),
            ("%-8d|", 42.9, "42      |"),
            ("%08.3f", -3.25159, "-003.252"),
            ("%+d", 7.0, "+7"),
            ("%#x", 255.0, "0xff"),
            ("%x", -1.0, "ffffffffffffffff"),
            ("%a", 1.0, "0x1p+0"),
            ("%.3a", 0.1, "0x1.99ap-4"),
            ("%G", 1e-10, "1E-10"),
            ("%#.3g", 1.0, "1.00"),
        ] {
            assert_eq!(formatted(template, value), expected, "{template}");
        }
    }

    #[test]
    fn text_reads_back_the_same_number() {
        for (text, expected) in [
            (" 10 ", 10.0),
            ("0x10", 16.0),
            ("0x1.8p3", 12.0),
            ("0b101", 5.0),
            ("1e3", 1000.0),
            (".5", 0.5),
            ("5.", 5.0),
            ("-inf", f64::NEG_INFINITY),
        ] {
            assert_eq!(parse(text.as_bytes()), Some(expected), "{text}");
        }
        for text in ["", "0x", "1e", "1..2", "12abc", ".", "1_000", "--1", "0b2"] {
            assert_eq!(parse(text.as_bytes()), None, "{text}");
        }
        assert_eq!(parse_radix(b"ff", 16), Some(255.0));
        assert_eq!(parse_radix(b"0xff", 16), Some(255.0));
        assert_eq!(parse_radix(b"zz", 36), Some(1295.0));
        assert_eq!(parse_radix(b"12", 2), None);
    }

    #[test]
    fn literals_without_a_point_keep_every_bit() {
        assert_eq!(exact_literal(0.1), "(7205759403792794*2^-56)");
        assert_eq!(exact_literal(1.0), "1");
        for value in [0.1, 1.5, 3.25159, 1e-300, 5e-324, 123_456.789] {
            let text = exact_literal(value);
            let (mantissa, exponent) = text
                .trim_matches(['(', ')'])
                .split_once("*2^")
                .expect("scaled integer");
            let mantissa: f64 = mantissa.parse().unwrap();
            assert_eq!(scale(mantissa, exponent.parse().unwrap()), value);
        }
    }
}
