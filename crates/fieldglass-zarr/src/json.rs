//! Metadata documents read as JSON, with an array's `fill_value` kept as
//! written where the parser's double is not the number written (#2693).
//!
//! serde_json reads a number with a fraction or an exponent as an `f64`, so
//! `1e-400`, which no double holds, arrives as `0.0`, the integer literal
//! `-0` as `-0.0`, and `-9223372036854775809` as the double nearest it, which
//! is `i64::MIN`. A fill read from those doubles is wrong in a way the value
//! cannot show: `1e-400` on a v2 array reads as a stated zero and masks every
//! stored zero without a word, and `-9223372036854775809` reads as an `int64`
//! though it is out of the type's range.
//!
//! So [`document`] reads the text as serde_json reads it, and then looks at
//! the array documents the file holds, and only those ([`Holds`]): the
//! document itself for a `.zarray`, and for a `zarr.json` the document and
//! the entries of its `consolidated_metadata`, and the `.zarray` entries of
//! a `.zmetadata`. Nothing under an array's `attributes`, and no `.zattrs`,
//! is looked at. Where such a document's `fill_value` is a double on an
//! integer or `bool` type, which is compared as written and named so in a
//! finding (`1e2`, not `100.0`, #2701), or a zero on a float type where the
//! text may hold a number too small for a double ([`tiny_number`]), it finds
//! the member's text in the bytes ([`members`]) and keeps it in place of the
//! number: on an integer or `bool` type always, and on a float type where
//! the zero was written as a nonzero number. On a float type any other
//! double is the number as the type reads it: the fill is rounded to the
//! type's nearest value either way. [`written`] gives the text back.
//! Nothing else changes but a forged kept text (below), and a document
//! holding neither is read once, as before, and looked at without
//! allocating.
//!
//! The text is kept as an object of one member, [`WRITTEN`], whose name
//! begins with a NUL. A document can write such an object as its own fill,
//! so one it writes at an array document's `fill_value` is given a second
//! member, which leaves it an object, and a fill of no value of the type,
//! as before (it was never a number). Only `metadata` reads a `fill_value`.
//!
//! **No serde_json feature.** `arbitrary_precision` keeps every number's
//! text, but it changes `serde_json::Value` in every crate of a build that
//! turns it on, as cargo unifies features. `raw_value` changes how every such
//! crate reads an object with one member of its private name. So the text is
//! found by [`members`], over bytes serde_json has already read as JSON.
//!
//! **Python's bare `NaN`, `Infinity` and `-Infinity` (#2800).** JSON has
//! no such number (RFC 8259, section 6), but Python's `json` module writes
//! a non-finite float so by default, and zarr-python 3.3.0 writes every
//! attribute with it, in a v2 `.zattrs` and a v3 `zarr.json` alike, as
//! kerchunk 0.2.10 and ujson do. zarr-python reads every metadata document
//! with `json.loads`, which takes them. So bytes serde_json refuses are read
//! once more with each such token, where a value goes (after `:`, `[` or
//! `,`, before whitespace, `,`, `]`, `}` or the end, and not before a `:`)
//! and outside every string, read as a string of a NUL and the token ([`standard`]): a leaf
//! for a leaf, so no reader takes it for an object or a list.
//! [`non_finite`] reads such a string as its float, [`text`] writes a value
//! with each back as the token, and a walk names each document that holds
//! one ([`non_finite_tokens`]). A document that writes such a string itself
//! is read the same way. A document holding none is read once, as before,
//! and bytes that are still no JSON document are refused with serde_json's
//! words for them as written.

use std::borrow::Cow;

use serde_json::{Map, Value};

/// Which array documents a file holds, by its name ([`Holds::of`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Holds {
    /// The document is one array's: a `.zarray`, or an array document read
    /// without a file name.
    Array,
    /// A v3 `zarr.json`: an array's, or a group's whose
    /// `consolidated_metadata` `metadata` holds an entry per node.
    V3,
    /// A v2 `.zmetadata`: its `metadata` entries whose key names a
    /// `.zarray`.
    Zmetadata,
    /// No array document: a `.zattrs`, a `.zgroup`, anything else.
    Nothing,
}

impl Holds {
    /// What the file stored under `key` holds, by the key's last segment.
    pub(crate) fn of(key: &str) -> Self {
        match key.rsplit('/').next() {
            Some(".zarray") => Self::Array,
            Some("zarr.json") => Self::V3,
            Some(".zmetadata") => Self::Zmetadata,
            _ => Self::Nothing,
        }
    }
}

/// The one member of the object a `fill_value` written otherwise than its
/// double is kept as: its text.
pub(crate) const WRITTEN: &str = "\u{0}written";

/// The member added to an object a document writes as an array's fill that
/// would otherwise read as one [`document`] kept.
const FORGED: &str = "\u{0}forged";

/// `bytes`, the file `holds` describes, read as JSON as serde_json reads
/// it, with each of its array documents' `fill_value` kept as written where
/// its double is not that number (see the module doc).
///
/// Python's bare `NaN`, `Infinity` and `-Infinity` are read as
/// [`standard`] reads them.
///
/// # Errors
///
/// serde_json's, for bytes that are no JSON document, as written.
pub(crate) fn document(bytes: &[u8], holds: Holds) -> serde_json::Result<Value> {
    let (mut doc, read) = parse(bytes)?;
    // The text the value was read from, where a fill's is found.
    let bytes: &[u8] = &read;
    if holds == Holds::Nothing {
        return Ok(doc);
    }
    // A zero is the number written unless the text may hold a nonzero
    // number too small for a double, which nearly every document does not.
    // Scanned only for a document with a zero fill.
    let scanned = std::cell::OnceCell::new();
    let tiny = || *scanned.get_or_init(|| tiny_number(bytes));
    // Each doubtful fill's path, and whether its type is an integer or
    // `bool`, read before anything changes.
    let mut paths: Vec<(Vec<&str>, bool)> = Vec::new();
    let mut forged: Vec<Vec<&str>> = Vec::new();
    // Most fills are no double, or are on a float type and not zero, so
    // the fill is looked at before anything else of the document.
    for_each_array(&doc, holds, &mut |path, members, fill| {
        if fill.is_object() {
            if written(fill).is_some() && array_like(members) {
                forged.push(path.to_vec());
            }
        } else if let Some(v) = fill.as_f64() {
            // A double that may not be the number written: any on an
            // integer or `bool` type, and a zero when the text may hold a
            // nonzero number too small for a double.
            let integer = integer_typed(members);
            if (integer || (v == 0.0 && tiny())) && array_like(members) {
                paths.push((path.to_vec(), integer));
            }
        }
    });
    if paths.is_empty() && forged.is_empty() {
        return Ok(doc);
    }
    // The fills to keep as written, found while `doc` is only read: on an
    // integer or `bool` type every one, and on a float type, whose doubtful
    // fill is a zero, one whose text is not.
    let mut kept: Vec<(Vec<String>, &str)> = Vec::new();
    if let Ok(text) = std::str::from_utf8(bytes)
        && !paths.is_empty()
    {
        let mut spans = vec![None; paths.len()];
        let wanted: Vec<(usize, &[&str])> = paths
            .iter()
            .enumerate()
            .map(|(i, (path, _))| (i, path.as_slice()))
            .collect();
        locate(text, 0, &wanted, &mut spans);
        for ((path, integer), span) in paths.iter().zip(spans) {
            if let Some(span) = span
                && (*integer || nonzero(&text[span.clone()]))
            {
                kept.push((owned(path), &text[span]));
            }
        }
    }
    let forged: Vec<Vec<String>> = forged.iter().map(|path| owned(path)).collect();
    for path in &forged {
        if let Some(Value::Object(members)) = at_path(&mut doc, path).get_mut("fill_value") {
            members.insert(FORGED.to_string(), Value::Null);
        }
    }
    for (path, fill) in kept {
        if let Some(slot) = at_path(&mut doc, &path).get_mut("fill_value") {
            *slot = Value::Object(Map::from_iter([(
                WRITTEN.to_string(),
                Value::String(fill.to_string()),
            )]));
        }
    }
    Ok(doc)
}

/// The tokens Python's `json` module writes for a non-finite float, and
/// the float each names, in the order a finding lists them.
const NON_FINITE: [(&str, f64); 3] = [
    ("NaN", f64::NAN),
    ("Infinity", f64::INFINITY),
    ("-Infinity", f64::NEG_INFINITY),
];

/// `bytes` read as JSON, and the text they were read from: `bytes`, or
/// [`standard`]'s text when serde_json refuses `bytes` and reads that.
///
/// # Errors
///
/// serde_json's for `bytes`, when it reads neither.
pub(crate) fn parse(bytes: &[u8]) -> serde_json::Result<(Value, Cow<'_, [u8]>)> {
    match serde_json::from_slice(bytes) {
        Ok(doc) => Ok((doc, Cow::Borrowed(bytes))),
        Err(error) => {
            let Some(text) = standard(bytes) else {
                return Err(error);
            };
            match serde_json::from_slice(&text) {
                Ok(doc) => Ok((doc, Cow::Owned(text))),
                // Its words for the bytes as written, not as rewritten.
                Err(_) => Err(error),
            }
        }
    }
}

/// Not advertised API: shared with fieldglass-fetchplan, so a reference
/// document and the inline documents it holds are read as a store reads
/// its metadata.
///
/// `bytes` read as JSON, with Python's bare `NaN`, `Infinity` and
/// `-Infinity` read as a store reads them (#2800).
///
/// # Errors
///
/// serde_json's, for bytes that are no JSON document, as written.
#[doc(hidden)]
pub fn read_json(bytes: &[u8]) -> serde_json::Result<Value> {
    parse(bytes).map(|(value, _)| value)
}

/// Not advertised API: shared with fieldglass-fetchplan.
///
/// `bytes` with Python's bare `NaN`, `Infinity` and `-Infinity` rewritten
/// as a store reads them, or `None` when they hold none (#2800): the text a
/// caller that holds a document as text, and reads it later, keeps.
#[doc(hidden)]
#[must_use]
pub fn standard_json(bytes: &[u8]) -> Option<Vec<u8>> {
    standard(bytes)
}

/// Not advertised API: shared with fieldglass-fetchplan.
///
/// How many of Python's bare `NaN`, `Infinity` and `-Infinity` a value
/// [`read_json`] read holds, `value` itself included (#2800).
#[doc(hidden)]
#[must_use]
pub fn non_finite_count(value: &Value) -> usize {
    let below: usize = non_finite_tokens(value, None).iter().sum();
    below + usize::from(non_finite(value).is_some())
}

/// `bytes` with each of Python's bare `NaN`, `Infinity` and `-Infinity`
/// written as a JSON string of a NUL and the token, `"\u0000NaN"`, or
/// `None` when they hold none. A token is one only outside every string,
/// after `:`, `[` or `,` (whitespace between), before whitespace, `,`,
/// `]`, `}` or the end, and not before a `:` (whitespace between), so
/// `-NaN`, `NaNa`, `{NaN: 1}`, `{"a": 1, NaN : 2}` and a document that is
/// a bare `NaN` are left as they are, and refused as Python refuses them.
/// One pass, reading each byte at most twice.
pub(crate) fn standard(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out: Option<Vec<u8>> = None;
    // How far `bytes` is copied into `out`.
    let mut copied = 0;
    // The last byte outside strings that is not whitespace.
    let mut before = None;
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        match b {
            b'"' => {
                // Past the string, escapes and all.
                i += 1;
                while let Some(&c) = bytes.get(i) {
                    i += match c {
                        b'\\' => 2,
                        b'"' => break,
                        _ => 1,
                    };
                }
                i += 1;
                before = Some(b'"');
                continue;
            }
            b' ' | b'\t' | b'\n' | b'\r' => {}
            b'N' | b'I' | b'-' if matches!(before, Some(b':' | b'[' | b',')) => {
                let token = NON_FINITE.iter().map(|(token, _)| *token).find(|token| {
                    let end = i + token.len();
                    bytes[i..].starts_with(token.as_bytes())
                        && bytes.get(end).is_none_or(|next| {
                            matches!(next, b' ' | b'\t' | b'\n' | b'\r' | b',' | b']' | b'}')
                        })
                        // Where a name goes, `, NaN : 1`, it is no value.
                        && bytes.get(skip_space(bytes, end)) != Some(&b':')
                });
                if let Some(token) = token {
                    let out = out.get_or_insert_with(|| Vec::with_capacity(bytes.len() + 16));
                    out.extend_from_slice(&bytes[copied..i]);
                    out.extend_from_slice(b"\"\\u0000");
                    out.extend_from_slice(token.as_bytes());
                    out.push(b'"');
                    i += token.len();
                    copied = i;
                    before = Some(b'"');
                    continue;
                }
                before = Some(b);
            }
            _ => before = Some(b),
        }
        i += 1;
    }
    let mut out = out?;
    out.extend_from_slice(&bytes[copied.min(bytes.len())..]);
    Some(out)
}

/// The token and float of a string [`standard`] wrote for one of Python's
/// bare `NaN`, `Infinity` and `-Infinity`: `None` for any other value.
pub(crate) fn non_finite(value: &Value) -> Option<(&'static str, f64)> {
    let token = value.as_str()?.strip_prefix('\u{0}')?;
    NON_FINITE.iter().copied().find(|(t, _)| *t == token)
}

/// How many of each of Python's bare tokens `document` holds ([`non_finite`]),
/// below its root, in [`NON_FINITE`]'s order, leaving out the member `skip`
/// of the root (a v3 root's `consolidated_metadata`, whose entries are
/// documents of their own). All zero for nearly every document.
pub(crate) fn non_finite_tokens(document: &Value, skip: Option<&str>) -> [usize; 3] {
    fn count(value: &Value, counts: &mut [usize; 3]) {
        match value {
            Value::Array(items) => items.iter().for_each(|item| count(item, counts)),
            Value::Object(members) => members.values().for_each(|member| count(member, counts)),
            leaf => {
                if let Some((token, _)) = non_finite(leaf)
                    && let Some(at) = NON_FINITE.iter().position(|(t, _)| *t == token)
                {
                    counts[at] += 1;
                }
            }
        }
    }
    let mut counts = [0; 3];
    match document {
        Value::Array(items) => items.iter().for_each(|item| count(item, &mut counts)),
        Value::Object(members) => members
            .iter()
            .filter(|(name, _)| Some(name.as_str()) != skip)
            .for_each(|(_, member)| count(member, &mut counts)),
        _ => {}
    }
    counts
}

/// The token of each count [`non_finite_tokens`] gives that is not zero.
pub(crate) fn tokens_of(counts: [usize; 3]) -> impl Iterator<Item = (&'static str, usize)> {
    NON_FINITE
        .iter()
        .zip(counts)
        .filter(|(_, n)| *n > 0)
        .map(|((token, _), n)| (*token, n))
}

/// `value` as compact JSON, with each string [`standard`] wrote for a bare
/// token written back as that token, as the document wrote it. A value
/// holding none is serde_json's own text, written as serde_json writes it.
pub(crate) fn text(value: &Value) -> String {
    if non_finite_count(value) == 0 {
        return value.to_string();
    }
    fn write(value: &Value, out: &mut String) {
        match value {
            Value::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write(item, out);
                }
                out.push(']');
            }
            Value::Object(members) => {
                out.push('{');
                for (i, (name, member)) in members.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&Value::String(name.clone()).to_string());
                    out.push(':');
                    write(member, out);
                }
                out.push('}');
            }
            leaf => match non_finite(leaf) {
                Some((token, _)) => out.push_str(token),
                None => out.push_str(&leaf.to_string()),
            },
        }
    }
    let mut out = String::new();
    write(value, &mut out);
    out
}

/// `path`, owned.
fn owned(path: &[&str]) -> Vec<String> {
    path.iter().map(|name| (*name).to_string()).collect()
}

/// The value `path` leads to in `doc`, by object member names.
fn at_path<'d>(doc: &'d mut Value, path: &[String]) -> &'d mut Value {
    path.iter().fold(doc, |slot, name| &mut slot[name.as_str()])
}

/// Call `met` with the path to, the members of, and the double or object
/// `fill_value` of each array document position `holds` names in `doc`
/// that is an object holding one. `met` asks whether it is an array
/// document ([`array_like`]), last, as most fills need no more.
fn for_each_array<'a>(
    doc: &'a Value,
    holds: Holds,
    met: &mut impl FnMut(&[&'a str], &'a Map<String, Value>, &'a Value),
) {
    let mut at = |path: &[&'a str], value: &'a Value| {
        if let Value::Object(members) = value
            && let Some(fill) = members.get("fill_value")
            && (fill.is_f64() || fill.is_object())
        {
            met(path, members, fill);
        }
    };
    match holds {
        Holds::Nothing => {}
        Holds::Array => at(&[], doc),
        Holds::V3 => {
            at(&[], doc);
            if let Some(Value::Object(entries)) = doc
                .get("consolidated_metadata")
                .and_then(|c| c.get("metadata"))
            {
                for (name, entry) in entries {
                    at(&["consolidated_metadata", "metadata", name], entry);
                }
            }
        }
        Holds::Zmetadata => {
            if let Some(Value::Object(entries)) = doc.get("metadata") {
                for (key, entry) in entries {
                    if Holds::of(key) == Holds::Array {
                        at(&["metadata", key], entry);
                    }
                }
            }
        }
    }
}

/// Whether `bytes` may hold a number too small for a double that is not
/// zero. Such a number is below 10^-323, so it has a negative exponent of
/// -100 or less, or, past `0.`, a run of at least 224 zeros: a nonzero
/// number with `z` zeros after its point and an exponent of `-k` is at
/// least 10^-(z+k+1), which a double holds unless `z + k` is 323 or more.
/// An exponent written with leading zeros, `1e-005`, is looked for too.
/// `1e-5` and `0.001` are neither, so an attribute such as a
/// `scale_factor` of `1e-05` does not make every zero fill be looked for.
///
/// Both are looked for without reading every byte one at a time, as this
/// runs on every document with a zero float fill, which is most of them: a
/// run of [`ZERO_RUN`] zeros holds a zero at a multiple of [`ZERO_RUN`], and
/// an exponent's `-` is looked for 16 bytes at a time, in a loop the
/// compiler can turn into vector compares; only a block holding a `-` is
/// read closely.
fn tiny_number(bytes: &[u8]) -> bool {
    let zero_run = (0..bytes.len())
        .step_by(ZERO_RUN)
        .any(|at| bytes[at] == b'0' && zeros_around(bytes, at) >= ZERO_RUN);
    zero_run
        || bytes.chunks(16).enumerate().any(|(block, chunk)| {
            chunk.iter().fold(false, |any, &b| any | (b == b'-'))
                && chunk.iter().enumerate().any(|(i, &b)| {
                    // The `-` is an exponent's third byte.
                    b == b'-'
                        && (block * 16 + i)
                            .checked_sub(2)
                            .is_some_and(|s| exponent_at(bytes, s))
                })
        })
}

/// The shortest run of zeros [`tiny_number`] looks for.
const ZERO_RUN: usize = 224;

/// How many zeros the run holding `bytes[at]` has.
fn zeros_around(bytes: &[u8], at: usize) -> usize {
    let before = bytes[..at].iter().rev().take_while(|&&b| b == b'0').count();
    let after = bytes[at..].iter().take_while(|&&b| b == b'0').count();
    before + after
}

/// Whether a digit, `e` or `E`, `-` and three digits start at `start`.
fn exponent_at(bytes: &[u8], start: usize) -> bool {
    let Some(text) = bytes.get(start..start + 6) else {
        return false;
    };
    text[0].is_ascii_digit()
        && matches!(text[1], b'e' | b'E')
        && text[2] == b'-'
        && text[3..].iter().all(u8::is_ascii_digit)
}

/// The text of a `fill_value` that [`document`] kept as written, `1e-400`.
pub(crate) fn written(value: &Value) -> Option<&str> {
    match value {
        Value::Object(members) if members.len() == 1 => members.get(WRITTEN)?.as_str(),
        _ => None,
    }
}

/// Whether `members` are an array document's, as far as a `fill_value` is
/// concerned: a `shape` that is a list, and a data type (v2 `dtype`, v3
/// `data_type`).
fn array_like(members: &Map<String, Value>) -> bool {
    members.get("shape").is_some_and(Value::is_array)
        && (members.contains_key("dtype") || members.contains_key("data_type"))
}

/// Whether `members`, an array document's, state an integer or `bool` data
/// type, where a fill's double was written with a fraction or an exponent
/// part, or as an integer past 64 bits or `-0`, and is compared, and named
/// in a finding, as written (#2701): a v2 `dtype` of kind `i`, `u` or `b`
/// (`<i2`, `|b1`), or a v3 `data_type` such as `int16`, `uint8` or `bool`.
fn integer_typed(members: &Map<String, Value>) -> bool {
    let v2 = members
        .get("dtype")
        .and_then(Value::as_str)
        .is_some_and(|dtype| matches!(dtype.as_bytes().get(1), Some(b'i' | b'u' | b'b')));
    let v3 = members
        .get("data_type")
        .and_then(Value::as_str)
        .is_some_and(|name| name.starts_with("int") || name.starts_with("uint") || name == "bool");
    v2 || v3
}

/// Where, in `text`, a JSON document serde_json has read, the `fill_value`
/// member's value is in the object each of `paths` leads to, by object
/// member names from the object at `at`: into `spans`, by each path's
/// index. Each object on the way is scanned once, for every path through
/// it. Of two members of one name, the last is the one serde_json keeps, and
/// so the one found here.
fn locate(
    text: &str,
    at: usize,
    paths: &[(usize, &[&str])],
    spans: &mut [Option<std::ops::Range<usize>>],
) {
    let names: std::collections::BTreeSet<&str> = paths
        .iter()
        .filter_map(|(_, path)| path.first().copied())
        .collect();
    let fill_wanted = paths.iter().any(|(_, path)| path.is_empty());
    let mut fill = None;
    let mut below: std::collections::BTreeMap<&str, std::ops::Range<usize>> =
        std::collections::BTreeMap::new();
    let scanned = members(text, at, &mut |key, span| {
        if fill_wanted && key == "fill_value" {
            fill = Some(span.clone());
        }
        if let Some(name) = names.get(key) {
            below.insert(name, span);
        }
    });
    if scanned.is_none() {
        return;
    }
    let mut next: std::collections::BTreeMap<&str, Vec<(usize, &[&str])>> =
        std::collections::BTreeMap::new();
    for &(index, path) in paths {
        match path.split_first() {
            None => spans[index] = fill.clone(),
            Some((first, rest)) => next.entry(*first).or_default().push((index, rest)),
        }
    }
    for (name, paths) in next {
        if let Some(span) = below.get(name) {
            locate(text, span.start, &paths, spans);
        }
    }
}

/// Call `met` with each member of the JSON object starting at or after `at`
/// in `text`, its name, unescaped, and where its value is. `None` when no
/// object starts there. `text` is JSON serde_json has read, so this only
/// finds where things are; it checks nothing.
fn members(text: &str, at: usize, met: &mut dyn FnMut(&str, std::ops::Range<usize>)) -> Option<()> {
    let bytes = text.as_bytes();
    let mut i = skip_space(bytes, at);
    if bytes.get(i) != Some(&b'{') {
        return None;
    }
    i += 1;
    loop {
        i = skip_space(bytes, i);
        match bytes.get(i)? {
            b'}' => return Some(()),
            b',' => {
                i += 1;
                continue;
            }
            b'"' => {}
            _ => return None,
        }
        let key_end = value_end(bytes, i)?;
        let literal = &text[i..key_end];
        i = skip_space(bytes, key_end);
        if bytes.get(i) != Some(&b':') {
            return None;
        }
        let start = skip_space(bytes, i + 1);
        let end = value_end(bytes, start)?;
        if literal.contains('\\') {
            let key: String = serde_json::from_str(literal).ok()?;
            met(&key, start..end);
        } else {
            met(&literal[1..literal.len() - 1], start..end);
        }
        i = end;
    }
}

fn skip_space(bytes: &[u8], mut i: usize) -> usize {
    while bytes
        .get(i)
        .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
    {
        i += 1;
    }
    i
}

/// Where the JSON value starting at `i` in `bytes` ends.
fn value_end(bytes: &[u8], mut i: usize) -> Option<usize> {
    match *bytes.get(i)? {
        b'"' => {
            i += 1;
            loop {
                match *bytes.get(i)? {
                    b'\\' => i += 2,
                    b'"' => return Some(i + 1),
                    _ => i += 1,
                }
            }
        }
        b'{' | b'[' => {
            let mut depth = 0usize;
            loop {
                match *bytes.get(i)? {
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(i + 1);
                        }
                    }
                    b'"' => {
                        i = value_end(bytes, i)?;
                        continue;
                    }
                    _ => {}
                }
                i += 1;
            }
        }
        _ => {
            while bytes
                .get(i)
                .is_some_and(|b| !matches!(b, b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r'))
            {
                i += 1;
            }
            Some(i)
        }
    }
}

/// Whether `text` is a JSON number: `-?(0|[1-9][0-9]*)(\.[0-9]+)?([eE][+-]?[0-9]+)?`.
fn json_number(text: &str) -> bool {
    let b = text.as_bytes();
    let mut i = usize::from(b.first() == Some(&b'-'));
    let digits = |i: &mut usize| {
        let from = *i;
        while b.get(*i).is_some_and(u8::is_ascii_digit) {
            *i += 1;
        }
        *i - from
    };
    match b.get(i) {
        Some(b'0') => i += 1,
        Some(b'1'..=b'9') => {
            digits(&mut i);
        }
        _ => return false,
    }
    if b.get(i) == Some(&b'.') {
        i += 1;
        if digits(&mut i) == 0 {
            return false;
        }
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(b.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        if digits(&mut i) == 0 {
            return false;
        }
    }
    i == b.len()
}

/// Whether `text` is a JSON number with no fraction and no exponent part.
pub(crate) fn integer_literal(text: &str) -> bool {
    !text.contains(['.', 'e', 'E'])
}

/// The digits of the number `text` before its exponent, sign and point
/// included.
fn mantissa(text: &str) -> &str {
    text.split(['e', 'E']).next().unwrap_or(text)
}

/// Whether the number `text` is not zero.
pub(crate) fn nonzero(text: &str) -> bool {
    mantissa(text).bytes().any(|b| matches!(b, b'1'..=b'9'))
}

/// The JSON number `text`, exactly, when it is a whole number: `None` for
/// one with a fraction, such as `1e-400` or `2.5`, or for text that is no
/// JSON number, such as `+5`, and a value outside every
/// 64-bit range, `i128::MAX` or `i128::MIN` by its sign, for a whole number
/// too large for 128 bits.
pub(crate) fn exact_integer(text: &str) -> Option<i128> {
    if !json_number(text) {
        return None;
    }
    let (sign, unsigned) = match text.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, text),
    };
    let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
        Some((m, e)) => (m, e),
        None => (unsigned, "0"),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let exponent: i64 = match exponent.trim_start_matches('+').parse() {
        Ok(e) => e,
        // Past any i64: a fraction when negative, past any range when not,
        // unless the digits are all zero.
        Err(_) => {
            if !nonzero(mantissa) {
                return Some(0);
            }
            return if exponent.starts_with('-') {
                None
            } else {
                Some(if sign < 0 { i128::MIN } else { i128::MAX })
            };
        }
    };
    let digits: String = format!("{whole}{fraction}");
    let digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        return Some(0);
    }
    // The value is `digits` times ten to `scale`.
    let fraction_len = i64::try_from(fraction.len()).ok()?;
    let mut scale = exponent.checked_sub(fraction_len)?;
    let mut digits = digits;
    while scale < 0 && digits.ends_with('0') {
        digits = &digits[..digits.len() - 1];
        scale += 1;
    }
    if scale < 0 {
        return None;
    }
    let too_large = Some(if sign < 0 { i128::MIN } else { i128::MAX });
    // 39 digits is past every 64-bit range, and 38 is within i128's.
    let length = i64::try_from(digits.len()).ok()?;
    if length.saturating_add(scale) > 38 {
        return too_large;
    }
    let mut value: i128 = digits.parse().ok()?;
    for _ in 0..scale {
        value *= 10;
    }
    Some(sign * value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill(json: &str) -> Value {
        document(json.as_bytes(), Holds::Array).expect("JSON")["fill_value"].clone()
    }

    /// [`standard`]'s text for `json`, as a string.
    fn rewritten(json: &str) -> Option<String> {
        standard(json.as_bytes()).map(|text| String::from_utf8(text).expect("UTF-8"))
    }

    #[test]
    fn a_bare_token_is_rewritten_only_where_a_value_goes_outside_strings() {
        assert_eq!(
            rewritten(r#"{"a": NaN, "b": [Infinity,-Infinity] , "c":NaN}"#).as_deref(),
            Some(
                r#"{"a": "\u0000NaN", "b": ["\u0000Infinity","\u0000-Infinity"] , "c":"\u0000NaN"}"#
            )
        );
        assert_eq!(
            rewritten("[\n\tNaN\r\n]").as_deref(),
            Some("[\n\t\"\\u0000NaN\"\r\n]")
        );
        // Inside a string, escapes and all, nothing is a token.
        for text in [
            r#"{"a": "NaN"}"#,
            r#"{"a": "x\", NaN"}"#,
            r#"{"a\\": "\\", "b": "\"NaN\""}"#,
            r#"{"NaN": 1}"#,
            r#"{"a": "\u004eaN"}"#,
        ] {
            assert_eq!(rewritten(text), None, "{text}");
        }
        // After an escaped backslash a string ends, and a token may follow.
        assert_eq!(
            rewritten(r#"{"a\\": NaN}"#).as_deref(),
            Some(r#"{"a\\": "\u0000NaN"}"#)
        );
        // Not where no value goes, and not a longer word or another
        // spelling.
        for text in [
            "NaN",
            " Infinity",
            r#"{NaN: 1}"#,
            r#"{"a": -NaN}"#,
            r#"{"a": NaNa}"#,
            r#"{"a": Infinity1}"#,
            r#"{"a": nan}"#,
            r#"{"a": +Infinity}"#,
            r#"{"a": 1 NaN}"#,
            r#"{"a": -Infinit}"#,
            "",
            // Where a name goes, whatever whitespace is before the `:`.
            r#"{"a": 1, NaN : 2}"#,
            "{\"a\":1,\nNaN\n:2}",
            "{\"a\": {\"b\": 1, -Infinity\t: 2}}",
        ] {
            assert_eq!(rewritten(text), None, "{text}");
        }
        // At the end of the bytes, a token is one; the document is still
        // refused, as it was.
        assert_eq!(rewritten("[NaN").as_deref(), Some("[\"\\u0000NaN\""));
        assert!(parse(b"[NaN").is_err());
    }

    #[test]
    fn a_bare_token_is_read_as_its_float_and_written_back_as_itself() {
        let (doc, text) =
            parse(br#"{"a": [-999.0, NaN], "b": {"c": -Infinity}, "s": "NaN"}"#).expect("read");
        assert!(matches!(text, Cow::Owned(_)));
        let floats: Vec<f64> = doc["a"]
            .as_array()
            .expect("a list")
            .iter()
            .map(|v| {
                v.as_f64()
                    .or_else(|| Some(non_finite(v)?.1))
                    .expect("a number")
            })
            .collect();
        assert_eq!(floats[0], -999.0);
        assert!(floats[1].is_nan());
        assert_eq!(
            non_finite(&doc["b"]["c"]),
            Some(("-Infinity", f64::NEG_INFINITY))
        );
        assert_eq!(non_finite(&doc["s"]), None);
        assert_eq!(doc["s"], "NaN");
        assert_eq!(
            text_of(&doc),
            r#"{"a":[-999.0,NaN],"b":{"c":-Infinity},"s":"NaN"}"#
        );
        assert_eq!(non_finite_tokens(&doc, None), [1, 0, 1]);
        assert_eq!(non_finite_tokens(&doc, Some("a")), [0, 0, 1]);
        assert_eq!(non_finite_count(&doc), 2);
        // A document serde_json reads is read once, as it is.
        let (_, text) = parse(br#"{"a": 1}"#).expect("read");
        assert!(matches!(text, Cow::Borrowed(_)));
        // Bytes still no JSON document are refused with serde_json's words
        // for them as written.
        let written = serde_json::from_slice::<Value>(br#"{"a": NaN,}"#).unwrap_err();
        let refused = parse(br#"{"a": NaN,}"#).unwrap_err();
        assert_eq!(refused.to_string(), written.to_string());
    }

    fn text_of(value: &Value) -> String {
        text(value)
    }

    /// One pass: a large document of many tokens and strings is read in
    /// time linear in its size (#2800).
    #[test]
    fn a_large_document_of_tokens_is_rewritten_in_one_pass() {
        let mut big = String::from("{\"a\": [");
        for i in 0..200_000 {
            if i > 0 {
                big.push(',');
            }
            big.push_str(["NaN", "\"NaN \\\" x\"", "-Infinity", "1.5"][i % 4]);
        }
        big.push_str("]}");
        let started = std::time::Instant::now();
        let (doc, _) = parse(big.as_bytes()).expect("read");
        assert_eq!(non_finite_tokens(&doc, None), [50_000, 0, 50_000]);
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn a_fill_its_double_is_not_is_kept_as_written() {
        let long = format!("0.{}1", "0".repeat(330));
        // 10^-324, the largest power of ten a double reads as zero, written
        // at each edge of what `tiny_number` looks for.
        let edge = format!("0.{}1", "0".repeat(323));
        let run = format!("0.{}1e-99", "0".repeat(224));
        let exponent = format!("0.{}1e-100", "0".repeat(223));
        for text in [
            "1e-400", "-1e-400", "0.5e-400", "10e-401", &long, &edge, &run, &exponent,
        ] {
            let doc = format!(r#"{{"shape": [1], "dtype": "<f8", "fill_value": {text}}}"#);
            assert_eq!(written(&fill(&doc)), Some(text), "{text}");
        }
        // The double is the number as a float type reads it: no text kept.
        for text in [
            "0",
            "0.0",
            "-0.0",
            "-0",
            "0e5",
            "0e-5",
            "100.0",
            "1e2",
            "1e-46",
            "9007199254740993.5",
        ] {
            let doc = format!(r#"{{"shape": [1], "dtype": "<f8", "fill_value": {text}}}"#);
            assert_eq!(written(&fill(&doc)), None, "{text}");
            // Nor where the document holds a number too small elsewhere.
            let doc =
                format!(r#"{{"shape": [1], "dtype": "<f8", "fill_value": {text}, "s": 1e-400}}"#);
            assert_eq!(written(&fill(&doc)), None, "{text}");
        }
        // On an integer or `bool` type, a double is kept as written, so a
        // finding names it so.
        for (data_type, text) in [
            ("int16", "1e2"),
            ("uint8", "0.0"),
            ("bool", "1.0"),
            ("int16", "-0"),
            ("int64", "-9223372036854775809"),
            ("int16", "0.5"),
        ] {
            let doc =
                format!(r#"{{"shape": [1], "data_type": "{data_type}", "fill_value": {text}}}"#);
            assert_eq!(written(&fill(&doc)), Some(text), "{text}");
        }
        let doc = r#"{"shape": [1], "dtype": "<i2", "fill_value": 100.0}"#;
        assert_eq!(written(&fill(doc)), Some("100.0"));
        assert_eq!(
            fill(r#"{"shape": [1], "dtype": "<i2", "fill_value": 100}"#),
            100
        );
        // Only an array document's: no text kept without a `shape` list and
        // a data type.
        for doc in [
            r#"{"fill_value": 1e-400}"#,
            r#"{"shape": 1, "dtype": "<f8", "fill_value": 1e-400}"#,
            r#"{"shape": [1], "fill_value": 1e-400}"#,
        ] {
            assert_eq!(written(&fill(doc)), None, "{doc}");
        }
    }

    #[test]
    fn only_array_document_positions_are_looked_at() {
        let array = r#"{"shape": [1], "dtype": "<i2", "fill_value": 1.5}"#;
        // A `.zattrs` shaped like an array keeps its number.
        let zattrs = document(array.as_bytes(), Holds::of("a/.zattrs")).expect("JSON");
        assert_eq!(zattrs["fill_value"], 1.5);
        // In a `.zmetadata`, only a `.zarray` entry.
        let v2 = format!(r#"{{"metadata": {{"a/.zarray": {array}, "a/.zattrs": {array}}}}}"#);
        let doc = document(v2.as_bytes(), Holds::of(".zmetadata")).expect("JSON");
        assert_eq!(
            written(&doc["metadata"]["a/.zarray"]["fill_value"]),
            Some("1.5")
        );
        assert_eq!(doc["metadata"]["a/.zattrs"]["fill_value"], 1.5);
        // In a `zarr.json`, the document and its consolidated entries, never
        // their attributes.
        let v3 = format!(
            r#"{{"shape": [1], "data_type": "int16", "fill_value": 2.5, "attributes": {{"o": {array}}},
               "consolidated_metadata": {{"metadata": {{"a": {{"shape": [1],
               "data_type": "float64", "fill_value": -1E-400, "attributes": {{"o": {array}}}}}}}}}}}"#
        );
        let doc = document(v3.as_bytes(), Holds::of("zarr.json")).expect("JSON");
        assert_eq!(written(&doc["fill_value"]), Some("2.5"));
        assert_eq!(doc["attributes"]["o"]["fill_value"], 1.5);
        let a = &doc["consolidated_metadata"]["metadata"]["a"];
        assert_eq!(written(&a["fill_value"]), Some("-1E-400"));
        assert_eq!(a["attributes"]["o"]["fill_value"], 1.5);
        // A key written with an escape is the key it stands for, and the
        // last of two is the one read, as serde_json reads them.
        let doc = document(
            br#"{"shape": [1], "dtype": "<f8", "fill_value": 1e-400, "fill\u005fvalue": 2e-400}"#,
            Holds::Array,
        )
        .expect("JSON");
        assert_eq!(written(&doc["fill_value"]), Some("2e-400"));
        // So is an object on the way to one.
        let doc = document(
            br#"{"metadata": {"a/.zarray": {"shape": [1], "dtype": "<f8", "fill_value": 0}},
                 "metadata": {"a/.zarray": {"shape": [1], "dtype": "<f8", "fill_value": 3e-400}}}"#,
            Holds::Zmetadata,
        )
        .expect("JSON");
        assert_eq!(
            written(&doc["metadata"]["a/.zarray"]["fill_value"]),
            Some("3e-400")
        );
        // Values the scanner steps over: strings holding braces, quotes and
        // escapes, nested lists.
        let doc = document(
            br#"{"a": "}\"{[", "shape": [[1], {"x": "]"}], "dtype": "<i2", "b": [1, {"c": "\\"}], "fill_value" : 7.0 }"#,
            Holds::Array,
        )
        .expect("JSON");
        assert_eq!(written(&doc["fill_value"]), Some("7.0"));
    }

    #[test]
    fn an_object_a_document_writes_is_no_kept_text() {
        let forged = r#"{"shape": [1], "dtype": "<i2", "fill_value": {"\u0000written": "5"}}"#;
        let fill = fill(forged);
        assert_eq!(written(&fill), None);
        assert!(fill.is_object());
        // Elsewhere, such as in attributes, it is left as written.
        let doc = format!(r#"{{"shape": [1], "data_type": "int16", "attributes": {forged}}}"#);
        let doc = document(doc.as_bytes(), Holds::V3).expect("JSON");
        assert_eq!(written(&doc["attributes"]["fill_value"]), Some("5"));
    }

    #[test]
    fn consolidated_documents_keep_the_fill_as_written() {
        let root = br#"{"zarr_consolidated_format": 1, "metadata": {
            ".zgroup": {"zarr_format": 2},
            "a/.zarray": {"zarr_format": 2, "shape": [1], "chunks": [1], "dtype": "<f8",
                "compressor": null, "fill_value": 1e-400, "filters": null, "order": "C"}}}"#;
        let (documents, _, _) = crate::consolidated_documents(2, root).expect("read");
        assert_eq!(
            written(&documents["a/.zarray"]["fill_value"]),
            Some("1e-400")
        );
    }

    #[test]
    fn a_number_too_small_is_found_at_every_offset() {
        let run = "0".repeat(ZERO_RUN);
        let short = "0".repeat(ZERO_RUN - 1);
        for (text, tiny) in [
            ("1e-100", true),
            ("1E-400", true),
            ("1e-005", true),
            ("1e-99", false),
            ("1e+100", false),
            ("e-100", false),
            ("1x-100", false),
            (run.as_str(), true),
            (short.as_str(), false),
        ] {
            for pad in 0..=ZERO_RUN + 8 {
                let doc = format!("{}{text},", " ".repeat(pad));
                assert_eq!(tiny_number(doc.as_bytes()), tiny, "{text} after {pad}");
            }
        }
    }

    #[test]
    fn a_whole_number_is_read_exactly() {
        let cases: [(&str, Option<i128>); 12] = [
            ("100", Some(100)),
            ("100.0", Some(100)),
            ("1e2", Some(100)),
            ("1.50e1", Some(15)),
            ("-0", Some(0)),
            ("0e99999999999999999999", Some(0)),
            ("2.5", None),
            ("1e-400", None),
            ("1e99999999999999999999", Some(i128::MAX)),
            ("-1e99999999999999999999", Some(i128::MIN)),
            ("-9223372036854775809", Some(-9_223_372_036_854_775_809)),
            ("1E+3", Some(1000)),
        ];
        for (text, expected) in cases {
            assert_eq!(exact_integer(text), expected, "{text}");
        }
        assert_eq!(exact_integer("1e-99999999999999999999"), None);
        assert_eq!(exact_integer("1e39"), Some(i128::MAX));
        // An exponent at the end of an i64 adds without overflow.
        assert_eq!(exact_integer("1e9223372036854775807"), Some(i128::MAX));
        assert_eq!(exact_integer("-1e9223372036854775807"), Some(i128::MIN));
        assert_eq!(exact_integer("1e-9223372036854775808"), None);
        assert_eq!(exact_integer("1.5e-9223372036854775808"), None);
        // Only JSON's number grammar.
        for text in [
            "+5", "05", "5.", ".5", "1e", "1e+", "--1", "5 ", "0x5", "", "abc",
        ] {
            assert_eq!(exact_integer(text), None, "{text:?}");
        }
    }
}
