//! Deterministic UTF-8 segmentation and term extraction, shared by Lua and Rust.
use crate::registry::MAX_PROJECTION_ROWS;
use mlua::{Lua, Table};
use std::collections::{BTreeMap, BTreeSet};

// A run of n Han characters produces at most 2n - 1 distinct postings.
const CHARS: usize = MAX_PROJECTION_ROWS / 2;
const MAX_PASSAGE_BYTES: usize = 4096;

pub(super) fn han(c: char) -> bool {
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

fn word(c: char) -> bool {
    c.is_alphanumeric() && !han(c)
}

fn visit(text: &str, query: bool, mut emit: impl FnMut(&str) -> bool) {
    for chunk in text.split(|c: char| !c.is_alphanumeric() && c != '-') {
        if uuid(chunk) {
            continue;
        }
        let mut chars = chunk.char_indices().peekable();
        while let Some((start, c)) = chars.next() {
            if han(c) {
                let end = start + c.len_utf8();
                let next = chars.peek().map(|&(_, n)| n).filter(|n| han(*n));
                let single = !query
                    || (next.is_none() && !chunk[..start].chars().next_back().is_some_and(han));
                if single && !emit(&chunk[start..end]) {
                    return;
                }
                if next.is_some_and(|n| !emit(&chunk[start..end + n.len_utf8()])) {
                    return;
                }
            } else if word(c) {
                let mut count = 1;
                while chars.next_if(|&(_, n)| word(n)).is_some() {
                    count += 1;
                }
                if count >= 2 {
                    let end = chars.peek().map_or(chunk.len(), |&(i, _)| i);
                    if !emit(&chunk[start..end]) {
                        return;
                    }
                }
            }
        }
    }
}

pub(super) fn query_terms(text: &str) -> BTreeSet<String> {
    let mut terms = BTreeSet::new();
    visit(text, true, |term| {
        terms.insert(term.to_ascii_lowercase());
        true
    });
    terms
}

// Preserve the existing sandbox `tokenize` contract for other plugins.
pub(crate) fn tokenize(text: &str) -> Vec<String> {
    let mut terms = BTreeSet::new();
    visit(text, false, |term| {
        terms.insert(term.to_ascii_lowercase());
        terms.len() < 256
    });
    terms.into_iter().collect()
}

pub(super) fn counts(text: &str) -> BTreeMap<String, usize> {
    let mut result = BTreeMap::new();
    visit(text, false, |term| {
        *result.entry(term.to_ascii_lowercase()).or_default() += 1;
        true
    });
    result
}

pub(crate) fn frequencies(lua: &Lua, text: mlua::LuaString) -> mlua::Result<Table> {
    let text = text.to_str()?;
    if text.len() > MAX_PASSAGE_BYTES {
        return Err(mlua::Error::runtime("frequencies expects a single segment"));
    }
    let counts = counts(&text);
    let out = lua.create_table_with_capacity(counts.len(), 0)?;
    for (term, count) in counts {
        let pair = lua.create_table_with_capacity(2, 0)?;
        pair.raw_set(1, term)?;
        pair.raw_set(2, count)?;
        out.raw_push(pair)?;
    }
    Ok(out)
}

// Prefer a sentence boundary in the second half. Don't cut words or UUIDs;
// a hard cut inside Han text shares one character to preserve boundary bigrams.
fn cut(text: &str) -> mlua::Result<(usize, usize)> {
    let mut preferred = 0;
    let mut boundary = 0;
    let mut before = '\0';
    for (i, (at, c)) in text.char_indices().enumerate() {
        let joined = |c| word(c) || c == '-';
        if !joined(c) || !joined(before) {
            if i >= CHARS {
                if preferred > 0 {
                    return Ok((preferred, preferred));
                }
                let overlap = if han(c) && han(before) {
                    before.len_utf8()
                } else {
                    0
                };
                return Ok((at, at - overlap));
            }
            boundary = at;
        } else if i >= CHARS && boundary != 0 {
            let end = preferred.max(boundary);
            return Ok((end, end));
        }
        if at + c.len_utf8() > MAX_PASSAGE_BYTES {
            return Err(mlua::Error::runtime(
                "unbroken search token exceeds 4096 bytes",
            ));
        }
        if i >= CHARS / 2 && matches!(c, '\n' | '。' | '？' | '！' | '.' | '!' | '?') {
            preferred = at + c.len_utf8();
        }
        before = c;
    }
    Ok((text.len(), text.len()))
}

pub(crate) fn segments(lua: &Lua, input: mlua::LuaString) -> mlua::Result<Table> {
    let text = input.to_str()?;
    let out = lua.create_table()?;
    let mut start = 0;
    for _ in 0..MAX_PROJECTION_ROWS {
        if start == text.len() {
            break;
        }
        let (end, next) = cut(&text[start..])?;
        let part = &text[start..start + end];
        let mut length = 0;
        visit(part, false, |_| {
            length += 1;
            length <= MAX_PROJECTION_ROWS
        });
        // A long hyphenated run can span more than CHARS without a safe UUID boundary.
        // Reject the whole document here, not just one row of the downstream posting stream.
        if length > MAX_PROJECTION_ROWS {
            return Err(mlua::Error::runtime(
                "search segment exceeds posting budget",
            ));
        }
        if length > 0 {
            let row = lua.create_table_with_capacity(0, 4)?;
            row.raw_set("start", start)?;
            row.raw_set("length", length)?;
            row.raw_set("text", part)?;
            out.raw_push(row)?;
        }
        start += next;
    }
    if start < text.len() {
        return Err(mlua::Error::runtime("text exceeds search segment budget"));
    }
    Ok(out)
}
