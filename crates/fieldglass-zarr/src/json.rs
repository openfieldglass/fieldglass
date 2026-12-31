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
//! So [`document`] reads the text as serde_json reads it, and then reads
//! again, as serde_json's own raw value, the `fill_value` text of each array
//! document whose fill is a double on an integer or `bool` type, which is
//! compared as written and named so in a finding (`1e2`, not `100.0`,
//! #2701), or a zero on a float type where the text may hold a number too
//! small for a double ([`tiny_number`]). It keeps the text in place of the
//! number on an integer or `bool` type, and on a float type where the zero
//! was written as a nonzero number. On a float type any other double is the
//! number as the type reads it: the fill is rounded to the type's nearest
//! value either way.
//! [`written`] gives the text back. Nothing else of a document changes,
//! and a document holding no such fill is read once, as before, and walked
//! without allocating.
//!
//! The text is kept as an object of one member, [`WRITTEN`], whose name no
//! writer produces; a document that writes such an object as its fill is
//! read as the number its text is, or as no value when it is none. Only
//! `metadata` reads a `fill_value`.
//!
//! **Why not serde_json's `arbitrary_precision`.** It keeps every number's
//! text, but it changes `serde_json::Value` in every crate of a build that
//! turns it on, as cargo unifies features, and this crate is built beside
//! every other reader. `raw_value` only adds a type, so turning it on here
//! changes no other crate's reading.

use std::collections::BTreeMap;

use serde_json::Value;
use serde_json::value::RawValue;

/// The one member of the object a `fill_value` written otherwise than its
/// double is kept as: its text.
pub(crate) const WRITTEN: &str = "\u{0}written";

/// How many objects down from a document's root an array document is looked
/// for: a v3 root's `consolidated_metadata` `metadata` entries are three
/// down, and a v2 `.zmetadata`'s two. Each object on the way is read again,
/// so a bound keeps a crafted document of many nested arrays from being read
/// once per level, and keeps an array's own `attributes` out.
const DEPTH: usize = 3;

/// `bytes` read as JSON, as serde_json reads it, with each array document's
/// `fill_value` kept as written where its double is not that number (see the
/// module doc).
///
/// # Errors
///
/// serde_json's, for bytes that are no JSON document.
pub(crate) fn document(bytes: &[u8]) -> serde_json::Result<Value> {
    let mut doc: Value = serde_json::from_slice(bytes)?;
    // A zero is the number written unless the text holds a negative
    // exponent (`1e-400`) or a long run of zeros (`0.000…01`), which nearly
    // every document does not, so nearly every document is read once and
    // walked without allocating. Scanned only for a document with a zero
    // fill.
    let scanned = std::cell::OnceCell::new();
    let tiny = || *scanned.get_or_init(|| tiny_number(bytes));
    let mut paths: Vec<Vec<String>> = Vec::new();
    let mut at = [""; DEPTH];
    doubtful(&doc, &mut at, 0, &tiny, &mut |path| {
        paths.push(path.iter().map(|name| (*name).to_string()).collect());
    });
    if !paths.is_empty() {
        let paths: Vec<&[String]> = paths.iter().map(Vec::as_slice).collect();
        // The text was read once already, so it reads again.
        if let Ok(text) = std::str::from_utf8(bytes) {
            keep(text, &mut doc, &paths);
        }
    }
    Ok(doc)
}

/// Whether `bytes` may hold a number too small for a double that is not
/// zero: a digit before a negative exponent, or a run of zeros as long as
/// a double's smallest exponent, 10^-323 being the smallest power of ten it
/// holds.
fn tiny_number(bytes: &[u8]) -> bool {
    let mut zeros = 0;
    for (at, &b) in bytes.iter().enumerate() {
        if b.is_ascii_digit()
            && matches!(bytes.get(at + 1), Some(b'e' | b'E'))
            && bytes.get(at + 2) == Some(&b'-')
        {
            return true;
        }
        if b == b'0' {
            zeros += 1;
            if zeros >= 300 {
                return true;
            }
        } else {
            zeros = 0;
        }
    }
    false
}

/// The text of a `fill_value` that [`document`] kept as written, `1e-400`.
pub(crate) fn written(value: &Value) -> Option<&str> {
    match value {
        Value::Object(members) if members.len() == 1 => members.get(WRITTEN)?.as_str(),
        _ => None,
    }
}

/// Call `found` with every path, by object member names from `doc` and
/// `depth` of them in `at`, to an array document ([`array_like`]) whose
/// `fill_value` is a double that may not be the number written: any on an
/// integer or `bool` type ([`integer_typed`]), and a zero when the text may
/// hold a nonzero number too small for a double ([`tiny_number`]).
fn doubtful<'a>(
    doc: &'a Value,
    at: &mut [&'a str; DEPTH],
    depth: usize,
    tiny: &dyn Fn() -> bool,
    found: &mut impl FnMut(&[&'a str]),
) {
    let Value::Object(members) = doc else {
        return;
    };
    let doubtful_fill = || {
        members
            .get("fill_value")
            .filter(|fill| fill.is_f64())
            .and_then(Value::as_f64)
            // A zero is the number written unless the text may hold a
            // nonzero number too small for a double.
            .is_some_and(|v| integer_typed(members) || (v == 0.0 && tiny()))
    };
    if array_like(members) && doubtful_fill() {
        found(&at[..depth]);
    }
    if depth >= DEPTH {
        return;
    }
    for (name, member) in members {
        if member.is_object() {
            at[depth] = name;
            doubtful(member, at, depth + 1, tiny, found);
        }
    }
}

/// Whether `members` are an array document's, as far as a `fill_value` is
/// concerned: a `shape` that is a list, and a data type (v2 `dtype`, v3
/// `data_type`). Nodes' attributes are rarely so, and an array's own are
/// below [`DEPTH`] in consolidated metadata.
fn array_like(members: &serde_json::Map<String, Value>) -> bool {
    members.get("shape").is_some_and(Value::is_array)
        && (members.contains_key("dtype") || members.contains_key("data_type"))
}

/// Whether `members`, an array document's, state an integer or `bool` data
/// type, where a fill's double was written with a fraction or an exponent
/// part, or as an integer past 64 bits or `-0`, and is compared, and named
/// in a finding, as written (#2701):
/// a v2 `dtype` of kind `i`, `u` or `b` (`<i2`, `|b1`), or a v3 `data_type`
/// such as `int16`, `uint8` or `bool`.
fn integer_typed(members: &serde_json::Map<String, Value>) -> bool {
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

/// Read the object `text`, which `doc` was read from, for the `fill_value`
/// text of each array document `paths` leads to, and keep it in `doc` where
/// the type is an integer or `bool` one, or where it is a nonzero number
/// serde_json read as zero. Each object on the way is read
/// once, for every path through it.
fn keep(text: &str, doc: &mut Value, paths: &[&[String]]) {
    let Ok(members) = serde_json::from_str::<BTreeMap<String, &RawValue>>(text) else {
        return;
    };
    let mut below: BTreeMap<&str, Vec<&[String]>> = BTreeMap::new();
    for path in paths {
        match path.split_first() {
            None => {
                let integer = doc.as_object().is_some_and(integer_typed);
                if let (Some(fill), Some(slot)) =
                    (members.get("fill_value"), doc.get_mut("fill_value"))
                    && let Some(double) = slot.as_f64()
                    && (integer || (double == 0.0 && nonzero(fill.get())))
                {
                    *slot = Value::Object(
                        [(WRITTEN.to_string(), Value::String(fill.get().to_string()))]
                            .into_iter()
                            .collect(),
                    );
                }
            }
            Some((first, rest)) => below.entry(first).or_default().push(rest),
        }
    }
    for (name, rest) in below {
        if let (Some(member), Some(slot)) = (members.get(name), doc.get_mut(name)) {
            keep(member.get(), slot, &rest);
        }
    }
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
/// one with a fraction, such as `1e-400` or `2.5`, and a value outside every
/// 64-bit range, `i128::MAX` or `i128::MIN` by its sign, for a whole number
/// too large for 128 bits.
pub(crate) fn exact_integer(text: &str) -> Option<i128> {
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
        document(json.as_bytes()).expect("JSON")["fill_value"].clone()
    }

    #[test]
    fn a_fill_its_double_is_not_is_kept_as_written() {
        let long = format!("0.{}1", "0".repeat(330));
        for text in ["1e-400", "-1e-400", "0.5e-400", "10e-401", long.as_str()] {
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
        // Only an array document's: no text kept without a `shape` list
        // and a data type.
        for doc in [
            r#"{"fill_value": 1e-400}"#,
            r#"{"shape": 1, "dtype": "<f8", "fill_value": 1e-400}"#,
            r#"{"shape": [1], "fill_value": 1e-400}"#,
        ] {
            assert_eq!(written(&fill(doc)), None, "{doc}");
        }
    }

    #[test]
    fn an_array_document_is_found_where_consolidated_metadata_holds_it() {
        let v2 = r#"{"metadata": {"a/.zarray": {"shape": [1], "dtype": "<f8", "fill_value": 1e-400},
            "a/.zattrs": {"shape": 1, "fill_value": 1e-400}}}"#;
        let doc = document(v2.as_bytes()).expect("JSON");
        assert_eq!(
            written(&doc["metadata"]["a/.zarray"]["fill_value"]),
            Some("1e-400")
        );
        assert_eq!(doc["metadata"]["a/.zattrs"]["fill_value"], 0.0);
        let v3 = r#"{"consolidated_metadata": {"metadata": {"a": {"shape": [1],
            "data_type": "float64", "fill_value": -1E-400, "attributes": {"shape": [1], "dtype": 1, "fill_value": 1e-999}}}}}"#;
        let doc = document(v3.as_bytes()).expect("JSON");
        let a = &doc["consolidated_metadata"]["metadata"]["a"];
        assert_eq!(written(&a["fill_value"]), Some("-1E-400"));
        // Past the depth an array document is looked for at.
        assert_eq!(a["attributes"]["fill_value"], 0.0);
        // A key written with an escape is the key it stands for, and the
        // last of two is the one read, as serde_json reads them.
        let doc = document(
            br#"{"shape": [1], "dtype": "<f8", "fill_value": 1e-400, "fill\u005fvalue": 2e-400}"#,
        )
        .expect("JSON");
        assert_eq!(written(&doc["fill_value"]), Some("2e-400"));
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
    }
}
