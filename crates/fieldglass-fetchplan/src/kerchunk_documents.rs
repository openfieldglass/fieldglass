//! The documents of consolidated metadata written inline in a reference
//! document, held as where each one's text is (#2419).
//!
//! A `.zmetadata` of many arrays parsed into JSON values takes several times
//! its own size, and a reference document keeps the `.zmetadata` itself as
//! well. So each document is held as the range of the inline bytes it is
//! written in, and parsed when it is asked for. Read so, a document is the
//! same JSON value a walk reads, as it is the same text read by the same
//! parser.

use std::collections::BTreeMap;
use std::ops::Range;

use serde::de::{self, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};

use fieldglass_core::Finding;
use fieldglass_zarr::consolidated_documents;

/// The documents of a store's consolidated metadata, by the store key a walk
/// reads each as.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Documents {
    /// The edition of the root document these were read from, which fixes
    /// its key.
    zarr_format: u8,
    /// The documents' text when it is not the root's own, as compact JSON.
    written: Option<String>,
    /// Each document's store key and where its text is, sorted by key: in
    /// `written`, or else in the root document they were read from.
    spans: Vec<(String, Range<usize>)>,
    /// For a v3 node whose path in `consolidated_metadata` is written
    /// otherwise than its name, the path as written, by the name: `//v`
    /// for `v` (#2511). Empty for nearly every store.
    paths: BTreeMap<String, String>,
}

/// Where a document is, in the members of each object down from the root:
/// a v2 `.zmetadata`'s `metadata`, and a v3 root `zarr.json`'s
/// `consolidated_metadata` `metadata`.
fn path_of(zarr_format: u8) -> &'static [&'static str] {
    if zarr_format == 2 {
        &["metadata"]
    } else {
        &["consolidated_metadata", "metadata"]
    }
}

impl Documents {
    /// What [`consolidated_documents`] reads of `root`, with each document
    /// held as where it is in `root` rather than as a value.
    ///
    /// `root` is read once as JSON, as [`consolidated_documents`] reads it,
    /// but with every document only checked to be JSON a value would read,
    /// and replaced by its number. Then that outline, which holds the rest of
    /// the root and every document's key, is given to
    /// [`consolidated_documents`], so the keys a walk reads and what it says
    /// of them are its own. Last, `root` is scanned for where each document
    /// is.
    ///
    /// A v3 document that is an array's, its `node_type` `"array"`, is kept
    /// as that one member beside its number, and nothing else of it is
    /// (#2499): a walk places a repaired path's finding at the array, and
    /// ignores a node below an array, so it needs to know which are.
    ///
    /// A `root` that writes Python's bare `NaN`, `Infinity` or `-Infinity`
    /// is read as a walk reads it (#2800): its text as rewritten is kept in
    /// [`written`](Self::written), and each document is held in that.
    pub(crate) fn read(zarr_format: u8, root: &[u8]) -> Option<(Self, Vec<Finding>)> {
        Self::read_text(zarr_format, root).or_else(|| {
            let text = String::from_utf8(fieldglass_zarr::standard_json(root)?).ok()?;
            let (mut documents, found) = Self::read_text(zarr_format, text.as_bytes())?;
            if documents.written.is_none() {
                documents.written = Some(text);
            }
            Some((documents, found))
        })
    }

    /// [`read`](Self::read) of a `root` serde_json reads as it is.
    fn read_text(zarr_format: u8, root: &[u8]) -> Option<(Self, Vec<Finding>)> {
        let path = path_of(zarr_format);
        let mut de = serde_json::Deserializer::from_slice(root);
        let mut numbered = 0;
        let outline = Outline {
            rest: path,
            numbered: &mut numbered,
            arrays: zarr_format == 3,
        }
        .deserialize(&mut de)
        .ok()?;
        de.end().ok()?;
        let outline = serde_json::to_vec(&outline).ok()?;
        let (numbers, found, paths) = consolidated_documents(zarr_format, &outline)?;
        let held = scan(root, path)
            .filter(|spans| spans.len() == numbered)
            .and_then(|spans| {
                numbers
                    .into_iter()
                    .map(|(key, number)| {
                        let at = usize::try_from(number_of(&number)?).ok()?;
                        Some((key, spans.get(at)?.clone()))
                    })
                    .collect::<Option<Vec<_>>>()
            });
        match held {
            Some(spans) => Some((
                Self {
                    zarr_format,
                    written: None,
                    spans,
                    paths,
                },
                found,
            )),
            // The scan reads what the parser read, so this is not reached;
            // if it were, the documents are written out from the values.
            None => {
                debug_assert!(false, "the scan of consolidated metadata disagrees");
                let (documents, found, paths) = consolidated_documents(zarr_format, root)?;
                Some((Self::written(zarr_format, documents, paths), found))
            }
        }
    }

    /// `documents` written out as compact JSON, each reading back as the
    /// value it was written from.
    fn written(
        zarr_format: u8,
        documents: BTreeMap<String, Value>,
        paths: BTreeMap<String, String>,
    ) -> Self {
        let mut text = Vec::new();
        let mut spans = Vec::with_capacity(documents.len());
        for (key, value) in documents {
            let start = text.len();
            // Writing a value into memory does not fail.
            serde_json::to_writer(&mut text, &value).expect("a JSON value writes out");
            spans.push((key, start..text.len()));
        }
        Self {
            zarr_format,
            written: Some(String::from_utf8(text).expect("serde_json writes UTF-8")),
            spans,
            paths,
        }
    }

    /// The path a v3 root's `consolidated_metadata` gives the node `name`
    /// under, as written there: [`paths`](Self::paths)' entry, or else the
    /// name itself.
    pub(crate) fn entry<'a>(&'a self, name: &'a str) -> &'a str {
        self.paths.get(name).map_or(name, String::as_str)
    }

    /// The key of the root document these were read from: `.zmetadata`, or
    /// a v3 root's `zarr.json`.
    pub(crate) fn root(&self) -> &'static str {
        if self.zarr_format == 2 {
            ".zmetadata"
        } else {
            "zarr.json"
        }
    }

    /// The text of the document under `key`, from `root`, the text of the
    /// document [`root`](Self::root) names.
    pub(crate) fn get<'a>(&'a self, root: &'a [u8], key: &str) -> Option<&'a [u8]> {
        let at = self
            .spans
            .binary_search_by(|(held, _)| held.as_str().cmp(key))
            .ok()?;
        let text = self.written.as_ref().map_or(root, String::as_bytes);
        text.get(self.spans[at].1.clone())
    }

    pub(crate) fn contains_key(&self, key: &str) -> bool {
        self.spans
            .binary_search_by(|(held, _)| held.as_str().cmp(key))
            .is_ok()
    }

    /// The keys, in sorted order.
    pub(crate) fn keys(&self) -> impl Iterator<Item = &str> {
        self.spans.iter().map(|(key, _)| key.as_str())
    }
}

/// A JSON value read as [`Value`] reads it, except that below the members
/// `rest` names, each member of the object there is only checked and is
/// replaced by its number, counted in `numbered`. When `arrays`, one whose
/// `node_type` is `"array"` is replaced by an object of that member and its
/// number ([`NUMBER`]).
struct Outline<'p> {
    rest: &'p [&'p str],
    numbered: &'p mut usize,
    arrays: bool,
}

/// The member of a kept array's outline that holds its number. Not
/// `node_type`, so the array is read as one.
const NUMBER: &str = "number";

/// The number a document's outline holds ([`Outline`]).
fn number_of(outline: &Value) -> Option<u64> {
    outline.as_u64().or_else(|| outline.get(NUMBER)?.as_u64())
}

impl<'de> DeserializeSeed<'de> for Outline<'_> {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Outline<'_> {
    type Value = Value;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("any JSON value")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Value, E> {
        Ok(Value::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Value, E> {
        Ok(Value::Number(value.into()))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Value, E> {
        Ok(Value::Number(value.into()))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Value, E> {
        Ok(Number::from_f64(value).map_or(Value::Null, Value::Number))
    }

    fn visit_str<E>(self, value: &str) -> Result<Value, E> {
        Ok(Value::String(value.to_owned()))
    }

    fn visit_string<E>(self, value: String) -> Result<Value, E> {
        Ok(Value::String(value))
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut out = Vec::new();
        while let Some(value) = seq.next_element()? {
            out.push(value);
        }
        Ok(Value::Array(out))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut out = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            let value = match self.rest.split_first() {
                None => {
                    let array = if self.arrays {
                        map.next_value::<IsArray>()?.0
                    } else {
                        map.next_value::<Checked>()?;
                        false
                    };
                    let number = Value::from(*self.numbered);
                    *self.numbered += 1;
                    if array {
                        let mut kept = Map::new();
                        kept.insert("node_type".to_string(), Value::from("array"));
                        kept.insert(NUMBER.to_string(), number);
                        Value::Object(kept)
                    } else {
                        number
                    }
                }
                Some((first, rest)) if *first == key => map.next_value_seed(Outline {
                    rest,
                    numbered: &mut *self.numbered,
                    arrays: self.arrays,
                })?,
                Some(_) => map.next_value()?,
            };
            out.insert(key, value);
        }
        Ok(Value::Object(out))
    }
}

/// A JSON value checked as [`Value`] reads it, and not kept: the same
/// parser reads the same tokens, nested no deeper than a value may be.
struct Checked;

impl<'de> de::Deserialize<'de> for Checked {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(Checked)
    }
}

impl<'de> Visitor<'de> for Checked {
    type Value = Checked;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("any JSON value")
    }

    fn visit_bool<E>(self, _: bool) -> Result<Self, E> {
        Ok(Checked)
    }

    fn visit_i64<E>(self, _: i64) -> Result<Self, E> {
        Ok(Checked)
    }

    fn visit_u64<E>(self, _: u64) -> Result<Self, E> {
        Ok(Checked)
    }

    fn visit_f64<E>(self, _: f64) -> Result<Self, E> {
        Ok(Checked)
    }

    fn visit_str<E>(self, _: &str) -> Result<Self, E> {
        Ok(Checked)
    }

    fn visit_unit<E>(self) -> Result<Self, E> {
        Ok(Checked)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self, A::Error> {
        while seq.next_element::<Checked>()?.is_some() {}
        Ok(Checked)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self, A::Error> {
        // A key is read as a string, as a value's key is.
        while map.next_key::<StringKey>()?.is_some() {
            map.next_value::<Checked>()?;
        }
        Ok(Checked)
    }
}

/// A JSON value checked as [`Checked`] checks it, and whether it is an
/// object whose `node_type` is `"array"`, the last of that name read, as a
/// value keeps the last.
struct IsArray(bool);

impl<'de> de::Deserialize<'de> for IsArray {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(IsArrayVisitor)
    }
}

struct IsArrayVisitor;

impl<'de> Visitor<'de> for IsArrayVisitor {
    type Value = IsArray;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("any JSON value")
    }

    fn visit_bool<E>(self, _: bool) -> Result<IsArray, E> {
        Ok(IsArray(false))
    }

    fn visit_i64<E>(self, _: i64) -> Result<IsArray, E> {
        Ok(IsArray(false))
    }

    fn visit_u64<E>(self, _: u64) -> Result<IsArray, E> {
        Ok(IsArray(false))
    }

    fn visit_f64<E>(self, _: f64) -> Result<IsArray, E> {
        Ok(IsArray(false))
    }

    fn visit_str<E>(self, _: &str) -> Result<IsArray, E> {
        Ok(IsArray(false))
    }

    fn visit_unit<E>(self) -> Result<IsArray, E> {
        Ok(IsArray(false))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<IsArray, A::Error> {
        Checked.visit_seq(seq).map(|_| IsArray(false))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<IsArray, A::Error> {
        let mut array = false;
        while let Some(NodeTypeKey(named)) = map.next_key()? {
            if named {
                array = map.next_value::<ArrayString>()?.0;
            } else {
                map.next_value::<Checked>()?;
            }
        }
        Ok(IsArray(array))
    }
}

/// A map key, read as a string, and whether it is `node_type`.
struct NodeTypeKey(bool);

impl<'de> de::Deserialize<'de> for NodeTypeKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_str(NodeTypeKeyVisitor)
    }
}

struct NodeTypeKeyVisitor;

impl Visitor<'_> for NodeTypeKeyVisitor {
    type Value = NodeTypeKey;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a string")
    }

    fn visit_str<E>(self, key: &str) -> Result<NodeTypeKey, E> {
        Ok(NodeTypeKey(key == "node_type"))
    }
}

/// A JSON value checked as [`Checked`] checks it, and whether it is the
/// string `"array"`.
struct ArrayString(bool);

impl<'de> de::Deserialize<'de> for ArrayString {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ArrayStringVisitor)
    }
}

struct ArrayStringVisitor;

impl<'de> Visitor<'de> for ArrayStringVisitor {
    type Value = ArrayString;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("any JSON value")
    }

    fn visit_bool<E>(self, _: bool) -> Result<ArrayString, E> {
        Ok(ArrayString(false))
    }

    fn visit_i64<E>(self, _: i64) -> Result<ArrayString, E> {
        Ok(ArrayString(false))
    }

    fn visit_u64<E>(self, _: u64) -> Result<ArrayString, E> {
        Ok(ArrayString(false))
    }

    fn visit_f64<E>(self, _: f64) -> Result<ArrayString, E> {
        Ok(ArrayString(false))
    }

    fn visit_str<E>(self, value: &str) -> Result<ArrayString, E> {
        Ok(ArrayString(value == "array"))
    }

    fn visit_unit<E>(self) -> Result<ArrayString, E> {
        Ok(ArrayString(false))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<ArrayString, A::Error> {
        Checked.visit_seq(seq).map(|_| ArrayString(false))
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<ArrayString, A::Error> {
        Checked.visit_map(map).map(|_| ArrayString(false))
    }
}

/// A map key, read as a string and not kept.
struct StringKey;

impl<'de> de::Deserialize<'de> for StringKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_str(StringKey)
    }
}

impl Visitor<'_> for StringKey {
    type Value = StringKey;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a string")
    }

    fn visit_str<E>(self, _: &str) -> Result<Self, E> {
        Ok(StringKey)
    }
}

/// Where each member of the object `path` names is, in the order they are
/// written, in `text`, which is JSON [`Outline`] has read. `None` if it is
/// not that.
fn scan(text: &[u8], path: &[&str]) -> Option<Vec<Range<usize>>> {
    let mut scan = Scan { text, at: 0 };
    let mut out = Vec::new();
    scan.object(path, &mut out)?;
    Some(out)
}

/// A position in JSON text.
struct Scan<'a> {
    text: &'a [u8],
    at: usize,
}

impl Scan<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.get(self.at).copied()
    }

    /// Past JSON's whitespace.
    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\n' | b'\t' | b'\r')) {
            self.at += 1;
        }
    }

    /// The string here, quotes and all.
    fn string(&mut self) -> Option<Range<usize>> {
        let start = self.at;
        (self.peek()? == b'"').then_some(())?;
        self.at += 1;
        loop {
            match self.peek()? {
                b'"' => {
                    self.at += 1;
                    return Some(start..self.at);
                }
                b'\\' => self.at += 2,
                _ => self.at += 1,
            }
        }
    }

    /// The value here, which is skipped.
    fn value(&mut self) -> Option<Range<usize>> {
        self.space();
        let start = self.at;
        match self.peek()? {
            b'"' => {
                self.string()?;
            }
            b'{' | b'[' => {
                let mut depth = 0usize;
                loop {
                    match self.peek()? {
                        b'"' => {
                            self.string()?;
                            continue;
                        }
                        b'{' | b'[' => depth += 1,
                        b'}' | b']' => {
                            depth = depth.checked_sub(1)?;
                            if depth == 0 {
                                self.at += 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                    self.at += 1;
                }
            }
            _ => {
                while !matches!(
                    self.peek(),
                    None | Some(b',' | b'}' | b']' | b' ' | b'\n' | b'\t' | b'\r')
                ) {
                    self.at += 1;
                }
            }
        }
        Some(start..self.at)
    }

    /// The value here, read as [`Outline`] reads it: in an object, the value
    /// of a member `path` names is read on, and below the last name each
    /// member's place is kept in `out`.
    fn object(&mut self, path: &[&str], out: &mut Vec<Range<usize>>) -> Option<()> {
        self.space();
        if self.peek()? != b'{' {
            self.value()?;
            return Some(());
        }
        self.at += 1;
        self.space();
        if self.peek()? == b'}' {
            self.at += 1;
            return Some(());
        }
        loop {
            self.space();
            let key = self.string()?;
            self.space();
            (self.peek()? == b':').then_some(())?;
            self.at += 1;
            match path.split_first() {
                None => {
                    let value = self.value()?;
                    out.push(value);
                }
                Some((first, rest)) if names(&self.text[key], first) => self.object(rest, out)?,
                Some(_) => {
                    self.value()?;
                }
            }
            self.space();
            match self.peek()? {
                b',' => self.at += 1,
                b'}' => {
                    self.at += 1;
                    return Some(());
                }
                _ => return None,
            }
        }
    }
}

/// Whether the JSON string `literal`, quotes and all, is `name`.
fn names(literal: &[u8], name: &str) -> bool {
    match literal.get(1..literal.len() - 1) {
        Some(inner) if !inner.contains(&b'\\') => inner == name.as_bytes(),
        _ => serde_json::from_slice::<String>(literal).is_ok_and(|key| key == name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What both readings make of `root`: the documents by key, as values.
    fn both(zarr_format: u8, root: &str) -> Option<BTreeMap<String, Value>> {
        let whole = consolidated_documents(zarr_format, root.as_bytes());
        let held = Documents::read(zarr_format, root.as_bytes());
        assert_eq!(
            whole.as_ref().map(|(_, found, _)| found),
            held.as_ref().map(|(_, found)| found),
            "{root}"
        );
        let (whole, _, _) = whole?;
        let (held, _) = held.expect("both read it");
        assert_eq!(held.written, None, "{root}");
        let read: BTreeMap<String, Value> = held
            .keys()
            .map(|key| {
                let text = held.get(root.as_bytes(), key).expect("held");
                (key.to_string(), serde_json::from_slice(text).expect("JSON"))
            })
            .collect();
        assert_eq!(read, whole, "{root}");
        Some(read)
    }

    #[test]
    fn each_document_reads_as_the_whole_reads_it() {
        let read = both(
            2,
            // Each of JSON's four whitespace bytes, around the tokens.
            concat!(
                " {\t\"zarr_consolidated_format\" :\r\n1 ,\t\"metadata\"\r: {\t\r\n",
                r#"   "a/.zarray" : { "s" : "a \" } ] \\" , "n" : [ 1 , { } , [ ] ] } ,
                "b/.zattrs" : "text" , "c/.zattrs" : -1.5e3 , "d/.zattrs":null,
                "e/.zattrs":true, "a/.zarray": {"again": 1}, "//": {} } } "#
            ),
        )
        .expect("consolidated");
        // The last of a key written twice is read, as a value reads it.
        assert_eq!(read["a/.zarray"], serde_json::json!({"again": 1}));
        assert!(!read.contains_key("//"));
        // A member name written with escapes is still the one it spells.
        assert!(both(2, r#"{"meta\u0064ata": {"x/.zarray": [1]}}"#).is_some());
        // Members of the same name are read as a value reads them, the last
        // kept, and so are other members around them.
        let read = both(
            2,
            r#"{"metadata": {"x/.zarray": 1}, "other": {"metadata": 2}, "metadata": {"y/.zarray": 2}}"#,
        )
        .expect("consolidated");
        assert_eq!(read.keys().collect::<Vec<_>>(), ["y/.zarray"]);
        let read = both(
            3,
            r#"{"zarr_format":3,"node_type":"group","consolidated_metadata":{"kind":"inline","must_understand":false,"metadata":{"/v":{"node_type":"array"},"w":{"a":[1,2]}}}}"#,
        )
        .expect("consolidated");
        assert_eq!(
            read.keys().collect::<Vec<_>>(),
            ["v/zarr.json", "w/zarr.json"]
        );
        // An array's `node_type` is kept, the last of that name however it
        // is spelled, so a node below it is ignored and an array's repair
        // placed as the whole reads them (#2499). Nothing else of it is.
        let root = r#"{"zarr_format":3,"node_type":"group","consolidated_metadata":{"metadata":{
            "v":{"node_type":"group","node\u005ftype":"array","n":[1]},"v/w":{},
            "//x":{"node_type":"array"},"y":{"node_type":"array","node_type":["array"]},
            "y/z":{},"u":"array","u/t":{}}}}"#;
        let read = both(3, root).expect("consolidated");
        assert_eq!(
            read.keys().collect::<Vec<_>>(),
            [
                "u/t/zarr.json",
                "u/zarr.json",
                "v/zarr.json",
                "x/zarr.json",
                "y/z/zarr.json",
                "y/zarr.json"
            ]
        );
        let (outline, found) = {
            let mut numbered = 0;
            let mut de = serde_json::Deserializer::from_str(root);
            let outline = Outline {
                rest: path_of(3),
                numbered: &mut numbered,
                arrays: true,
            }
            .deserialize(&mut de)
            .unwrap();
            let found = consolidated_documents(3, &serde_json::to_vec(&outline).unwrap())
                .unwrap()
                .1;
            (outline, found)
        };
        let metadata = &outline["consolidated_metadata"]["metadata"];
        assert_eq!(
            metadata["v"],
            serde_json::json!({"node_type": "array", "number": 0})
        );
        assert_eq!(metadata["y"], serde_json::json!(3));
        assert_eq!(metadata["u"], serde_json::json!(5));
        // Each names the root's `zarr.json`, and the path is its `found`
        // (#2511).
        let at: Vec<_> = found
            .iter()
            .map(|f| (f.object(), f.found(), f.location().variable.as_deref()))
            .collect();
        assert_eq!(
            at,
            [
                (Some("zarr.json"), Some("v/w"), None),
                (Some("zarr.json"), Some("//x"), Some("x"))
            ]
        );
    }

    #[test]
    fn what_a_value_does_not_read_is_not_read() {
        // A number past `f64`, a lone surrogate, a document nested past the
        // parser's depth, a key that is not a string, trailing text: each
        // makes the whole not JSON, so neither reads it.
        let deep = |n: usize| {
            format!(
                r#"{{"metadata":{{"a/.zarray":{}{}}}}}"#,
                "[".repeat(n),
                "]".repeat(n)
            )
        };
        for root in [
            r#"{"metadata":{"a/.zarray":{"x":1e400}}}"#.to_string(),
            r#"{"metadata":{"a/.zarray":"\ud800"}}"#.to_string(),
            r#"{"metadata":{"a/.zarray":{1:2}}}"#.to_string(),
            r#"{"metadata":{"a/.zarray":{}}} x"#.to_string(),
            r#"{"metadata":{"a/.zarray":{},}}"#.to_string(),
            deep(126),
        ] {
            assert_eq!(both(2, &root), None, "{root}");
        }
        // One level less is read.
        assert!(both(2, &deep(125)).is_some());
        // A `metadata` that is not an object holds no documents.
        assert_eq!(both(2, r#"{"metadata":[1]}"#), None);
        assert_eq!(both(2, "[1]"), None);
    }

    #[test]
    fn documents_written_out_read_back_as_their_values() {
        let documents: BTreeMap<String, Value> = [
            (
                "a/.zarray".to_string(),
                serde_json::json!({"x": [1.5, "\u{1}"]}),
            ),
            ("b/.zattrs".to_string(), serde_json::json!("y")),
        ]
        .into();
        let held = Documents::written(2, documents.clone(), BTreeMap::new());
        for (key, value) in &documents {
            let text = held.get(b"", key).expect("held");
            assert_eq!(&serde_json::from_slice::<Value>(text).unwrap(), value);
        }
        assert!(held.contains_key("b/.zattrs"));
        assert!(!held.contains_key("c/.zattrs"));
    }
}
