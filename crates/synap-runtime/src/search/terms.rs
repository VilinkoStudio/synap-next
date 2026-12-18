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

// Sentence affinity only scales the existing tf base; corpus rarity stays in
// SearchSnapshot::idf, so no stopword list or tokenizer/index change is needed.
const LINKED_SENTENCE: f64 = 1.5;
const UNLINKED_SENTENCE: f64 = 0.75;

fn sentence_end(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r'
            | '\u{85}'
            | '\u{2028}'
            | '\u{2029}'
            | '。'
            | '！'
            | '？'
            | '．'
            | '｡'
            | '!'
            | '?'
            | '…'
            | '؟'
            | '۔'
            | '।'
            | '॥'
    )
}

fn each_sentence(text: &str, mut emit: impl FnMut(&str)) {
    let mut start = 0;
    let mut before: Option<char> = None;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let next = chars.peek().map(|&(_, next)| next);
        let boundary = if c == '.' {
            // Keep decimals in one sentence; other dots end a sentence.
            !(before.is_some_and(|b| b.is_ascii_digit())
                && next.is_some_and(|n| n.is_ascii_digit()))
        } else {
            sentence_end(c)
        };
        if boundary {
            let end = at + c.len_utf8();
            emit(&text[start..end]);
            start = end;
        }
        before = Some(c);
    }
    if start < text.len() {
        emit(&text[start..]);
    }
}

fn question_prefixes(question: &BTreeSet<String>) -> Vec<&str> {
    question
        .iter()
        .filter(|term| !term.chars().all(han))
        .map(String::as_str)
        .collect()
}

fn covered(term: &str, question: &BTreeSet<String>, prefixes: &[&str]) -> bool {
    question.contains(term) || prefixes.iter().any(|q| term.starts_with(*q))
}

fn anchored_terms(
    question: &BTreeSet<String>,
    prefixes: &[&str],
    text: &str,
) -> Option<BTreeSet<String>> {
    let mut anchored = BTreeSet::new();
    let mut any = false;
    each_sentence(text, |sentence| {
        let mut terms = BTreeSet::new();
        visit(sentence, false, |term| {
            terms.insert(term.to_ascii_lowercase());
            true
        });
        if terms.iter().any(|term| covered(term, question, prefixes)) {
            any = true;
            anchored.extend(terms);
        }
    });
    any.then_some(anchored)
}

/// Non-query bridge terms with sentence affinity applied to the existing tf base.
///
/// Callers still multiply by corpus idf, which downweights common high-df terms.
/// With no query or no question term in the passage, weights are exactly the
/// previous `1 + ln(tf)` base.
pub(super) fn activation_terms(query: &str, text: &str) -> Vec<(String, f64)> {
    let question = query_terms(query);
    let prefixes = question_prefixes(&question);
    let anchored = if question.is_empty() {
        None
    } else {
        anchored_terms(&question, &prefixes, text)
    };
    let mut out = Vec::new();
    for (term, tf) in counts(text) {
        if term.chars().nth(1).is_none() || covered(term.as_str(), &question, &prefixes) {
            continue;
        }
        let affinity = match &anchored {
            Some(anchored) if anchored.contains(term.as_str()) => LINKED_SENTENCE,
            Some(_) => UNLINKED_SENTENCE,
            None => 1.0,
        };
        out.push((term, (1.0 + (tf as f64).ln()) * affinity));
    }
    out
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

#[cfg(test)]
mod tests {
    use super::*;

    fn weight(query: &str, text: &str, term: &str) -> f64 {
        activation_terms(query, text)
            .into_iter()
            .find_map(|(t, w)| (t.as_str() == term).then_some(w))
            .unwrap_or_else(|| panic!("missing term {term}"))
    }

    fn base(tf: usize) -> f64 {
        1.0 + (tf as f64).ln()
    }

    #[test]
    fn chinese_bridge_prefers_question_sentence_including_comma_clauses() {
        let text = "兰花很香，桌子很大。无关的椅子很小！";
        assert!(weight("兰花", text, "很香") > weight("兰花", text, "椅子"));
        assert!(weight("兰花", text, "很大") > weight("兰花", text, "椅子"));
        assert_eq!(weight("兰花", text, "很大"), weight("兰花", text, "很香"));
        assert_eq!(weight("兰花", text, "很小"), weight("兰花", text, "椅子"));
    }

    #[test]
    fn query_sentence_without_bridge_still_discounts_other_sentences() {
        let text = "兰花。桌子很大。";
        assert_eq!(weight("兰花", text, "很大"), UNLINKED_SENTENCE);
    }

    #[test]
    fn mixed_punctuation_multilingual_and_decimal_keep_sentence_context() {
        let text = "orchid 花园，很香！unrelated table. Version 1.2 has orchid? tail";
        assert_eq!(weight("orchid", text, "花园"), LINKED_SENTENCE);
        assert_eq!(weight("orchid", text, "很香"), LINKED_SENTENCE);
        assert_eq!(weight("orchid", text, "table"), UNLINKED_SENTENCE);
        // "Version 1.2 has orchid?" stays one sentence; splitting at 1.2 would orphan "version".
        assert!(weight("orchid", text, "version") > weight("orchid", text, "table"));
        assert!(weight("orchid", text, "tail") < weight("orchid", text, "花园"));
    }

    #[test]
    fn unicode_sentence_boundaries_and_lines_split_context() {
        let text = "orchid garden। table\norchid chair。desk";
        assert!(weight("orchid", text, "garden") > weight("orchid", text, "table"));
        assert!(weight("orchid", text, "chair") > weight("orchid", text, "desk"));
    }

    #[test]
    fn source_without_query_or_overlap_keeps_the_original_base() {
        let text = "orchid garden orchid。桌子很大";
        for (term, tf) in [
            ("garden", 1usize),
            ("orchid", 2),
            ("很大", 1),
            ("子很", 1),
            ("桌子", 1),
        ] {
            assert_eq!(weight("", text, term), base(tf), "term {term}");
        }
        assert_eq!(weight("absent", text, "garden"), base(1));
        assert_eq!(weight("！？", text, "orchid"), base(2));
        let names: Vec<_> = activation_terms("", "兰花")
            .into_iter()
            .map(|(term, _)| term)
            .collect();
        assert_eq!(names, vec![String::from("兰花")]);
        assert!(activation_terms("orchid", "").is_empty());
    }

    #[test]
    fn query_terms_single_han_chars_and_prefix_words_stay_excluded() {
        let terms = activation_terms("coffee 兰", "coffeezzz 花园 兰");
        let names: Vec<_> = terms.iter().map(|(term, _)| term.as_str()).collect();
        assert_eq!(names, ["花园"]);
        assert_eq!(terms[0].1, LINKED_SENTENCE);

        let prefix = activation_terms("coffee", "coffeezzz table");
        assert_eq!(prefix.len(), 1);
        assert_eq!(prefix[0].0.as_str(), "table");
        assert_eq!(prefix[0].1, LINKED_SENTENCE);
    }
}
