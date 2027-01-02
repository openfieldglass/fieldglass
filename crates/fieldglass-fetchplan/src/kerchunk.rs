//! Kerchunk reference documents: a chunk key in, a byte range out.
//!
//! A kerchunk reference document is what makes an archive that was never a Zarr
//! store readable as one. It maps every key a Zarr client would ask for onto
//! either the bytes themselves — the metadata documents, small enough to write
//! inline — or a `[url, offset, length]` triple pointing into some object that
//! already exists. The archive is untouched; the reference document is a few
//! hundred kilobytes beside it.
//!
//! That triple is this crate's output type already, which is why this belongs
//! beside the `.idx` and `.index` dialects rather than inside the codec crate:
//! it is a third spelling of "where are the bytes", not a fourth thing.
//!
//! [`KerchunkRefs`] carries a worked example.
//!
//! # How it is a [`Manifest`](crate::Manifest)
//!
//! Every chunk the document addresses is an item of the plan, and its
//! [`Address`](crate::Address) says which chunk of which array it is. The query
//! half of the GRIB dialects is not implemented: a reference document states no
//! parameter or level to match — it addresses as many objects as it likes,
//! which is the point of `templates`, and the only thing it can be asked is
//! which chunk of which array, in indices. So it is a
//! [`Manifest`](crate::Manifest) and not a
//! [`MessageManifest`](crate::MessageManifest), and
//! [`KerchunkRefs::chunk_at`] is how a request is asked (#685).
//!
//! # What is read, and what is refused by name
//!
//! Version 1 only, and of it the `refs` map and simple `{{name}}` substitution
//! against `templates`. A `gen` block generates references from jinja2
//! expressions over a dimension, which is a template language rather than a
//! manifest grammar; it is refused, naming itself, rather than half-read by
//! planning the `refs` beside it and silently omitting everything `gen` would
//! have produced.

use fieldglass_core::{ReaderAction, quoted};
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

use crate::error::{Dialect, FetchPlanError};
use crate::kerchunk_documents::Documents;
use crate::manifest::Manifest;
use crate::plan::{Address, Expectation, PlanItem, PlanRange};
use fieldglass_zarr::{
    ArrayMetadata, HeldIn, Passed, below_leaves, ignored_prefixes, listed_below_arrays,
    node_findings, node_findings_past, walk_stops_at,
};

/// The metadata document names a Zarr v2 array is stored under.
const V2_ARRAY_METADATA: &str = ".zarray";

/// And a v2 group's.
const V2_GROUP_METADATA: &str = ".zgroup";

/// And the attributes of either.
const V2_ATTRIBUTES: &str = ".zattrs";

/// And v3's, which is also a group's, so a match on it is checked by parsing.
const V3_METADATA: &str = "zarr.json";

/// One entry of a reference document.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Entry {
    /// The bytes, written into the document itself. The metadata documents
    /// arrive this way, which is what lets a client read the store's shape
    /// without fetching anything at all.
    Inline(Vec<u8>),
    /// A byte range of an object.
    Range {
        url: String,
        offset: u64,
        length: u64,
    },
    /// A whole object, which kerchunk writes as a one-element array.
    Whole { url: String },
}

/// A parsed kerchunk reference document.
///
/// Holds every key the document declares, with templates already substituted,
/// so nothing here reads the clock or the network and a resolved item carries a
/// URL a host can fetch as-is.
///
/// ```
/// use fieldglass_fetchplan::KerchunkRefs;
///
/// let doc = r#"{
///   "version": 1,
///   "templates": {"u": "s3://bucket/archive.nc"},
///   "refs": {
///     "temp/.zarray": "{\"zarr_format\":2,\"shape\":[4,6],\"chunks\":[2,3],\"dtype\":\"<f4\"}",
///     "temp/1.1": ["{{u}}", 4096, 24]
///   }
/// }"#;
/// let refs = KerchunkRefs::parse(doc)?;
/// let meta = refs.array("temp")?;
///
/// let item = refs.chunk_at("temp", &meta, &[1, 1])?.expect("a planned chunk");
/// assert_eq!(item.key, "s3://bucket/archive.nc");
/// assert_eq!(item.range.http_range_header()?.as_deref(), Some("bytes=4096-4119"));
/// # Ok::<(), fieldglass_fetchplan::FetchPlanError>(())
/// ```
#[derive(Debug, Clone)]
pub struct KerchunkRefs {
    entries: BTreeMap<String, Entry>,
    /// Array documents' names that sit under an array, so name none.
    under_arrays: BTreeSet<String>,
    /// Whether a walk reads nothing below the directory `/`, an array or a
    /// node it cannot read, so no directory under it either (#2415). Kept
    /// apart from `under_arrays`, where `/`'s name is the root's.
    below_slash: bool,
    /// What a walk reads as the store's nodes, worked out on the first call
    /// that needs it, so parsing a document costs no more for it (#2402).
    walked: std::sync::OnceLock<Walked>,
    /// What [`arrays`](Self::arrays) returns, worked out on its first call,
    /// as it reads every array's document (#2419).
    arrays: std::sync::OnceLock<Vec<String>>,
}

/// Two are equal when they hold the same entries: the rest is worked out
/// from them, some of it only when first asked for.
impl PartialEq for KerchunkRefs {
    fn eq(&self, other: &Self) -> bool {
        self.entries == other.entries
    }
}

impl Eq for KerchunkRefs {}

/// The nodes as a walk of the store reads them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Walked {
    /// The documents of the store's consolidated metadata, by the store key
    /// a walk reads each as, and what a walk says of that metadata itself,
    /// when a root `.zmetadata` or `zarr.json` written inline holds some a
    /// walk reads. The node documents are these, not the inline ones, as
    /// they are to a walk. Each is held as where its text is in the root
    /// document, not as parsed JSON, which takes several times the room
    /// (#2419).
    consolidated: Option<(Documents, Vec<fieldglass_core::Finding>)>,
    /// The prefixes (`t/`, `/t/`, `""`) of directories whose documents a
    /// walk does not read, and why: another directory names the same node
    /// once empty segments are dropped (`/t/` beside `t/`, #2402), or,
    /// renamed, it is below an array (`/t/u/` beside the array `t/`, #2415),
    /// or a `.zmetadata` lists it below an array, renamed or not (#2469).
    passed: BTreeMap<String, Pass>,
    /// The prefixes of directories a walk never reaches, as each is stored
    /// below a group whose path is past the depth limit, and a walk lists
    /// nothing below that group (#2479). Empty under consolidated metadata,
    /// where there is no walk.
    cut: BTreeSet<String>,
    /// Whether the root's documents are the ones under `/`, which a walk
    /// reads as the root's when they hold a `.zarray` or `.zgroup` and the
    /// root's own hold neither, or there are none of the root's own: a
    /// `.zmetadata` listing `/.zarray` and no `.zarray` (#2415).
    slash_root: bool,
}

/// The findings of [`KerchunkRefs::findings`] in the order they are met,
/// and how many of each rule's are not refusals, so that once a rule has
/// as many as are listed, its findings are counted and not built (#2419).
#[derive(Default)]
struct Met {
    found: Vec<fieldglass_core::Finding>,
    counts: Vec<(&'static fieldglass_core::Rule, usize)>,
    /// The rules that have as many as are listed.
    full: Vec<&'static fieldglass_core::Rule>,
    /// How many of each rule of `full` were met and not built.
    unbuilt: Vec<(&'static fieldglass_core::Rule, u64)>,
}

impl Met {
    fn extend(&mut self, findings: impl IntoIterator<Item = fieldglass_core::Finding>) {
        for finding in findings {
            // Refusals are capped apart, so they fill no rule here.
            if finding.action() != ReaderAction::Refused {
                let rule = finding.rule();
                let at = match self.counts.iter().position(|(r, _)| std::ptr::eq(*r, rule)) {
                    Some(at) => at,
                    None => {
                        self.counts.push((rule, 0));
                        self.counts.len() - 1
                    }
                };
                self.counts[at].1 += 1;
                if self.counts[at].1 == fieldglass_core::FINDINGS_PER_RULE {
                    self.full.push(rule);
                }
            }
            self.found.push(finding);
        }
    }

    fn unbuilt(&mut self, unbuilt: Vec<(&'static fieldglass_core::Rule, u64)>) {
        for (rule, n) in unbuilt {
            match self
                .unbuilt
                .iter_mut()
                .find(|(r, _)| std::ptr::eq(*r, rule))
            {
                Some((_, count)) => *count += n,
                None => self.unbuilt.push((rule, n)),
            }
        }
    }

    /// What [`fieldglass_core::capped`] makes of them, with the findings not
    /// built counted on the last listed of their rule, as it counts the
    /// ones it drops.
    fn capped(self) -> Vec<fieldglass_core::Finding> {
        let mut out = fieldglass_core::capped(self.found);
        for (rule, n) in self.unbuilt {
            let last = out
                .iter_mut()
                .rev()
                .find(|f| std::ptr::eq(f.rule(), rule) && f.action() != ReaderAction::Refused);
            if let Some(last) = last {
                *last = last.clone().with_unlisted(last.unlisted() + n);
            }
        }
        out
    }
}

/// Why a walk does not read a directory: [`Passed`], owned.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Pass {
    Taken,
    Below(String, bool),
}

impl Pass {
    fn passed(&self) -> Passed<'_> {
        match self {
            Pass::Taken => Passed::Taken,
            Pass::Below(node, unread) => Passed::Below(node, *unread),
        }
    }
}

/// A node document's bytes as JSON, or why they are not, in the words a
/// walk gives, and read as a walk reads them: an array's `fill_value` the
/// parser's double is not, such as 1e-400, kept as written (#2693).
fn read_document(key: &str, bytes: &[u8]) -> Result<Value, String> {
    fieldglass_zarr::read_document(key, bytes)
}

/// A reference document's text read as JSON. Python's bare `NaN`,
/// `Infinity` and `-Infinity` are read as a store reads them only inside an
/// inline document a `refs` entry writes as an object, as fsspec writes
/// such an entry out with Python's `json` (#2800). Anywhere else the
/// document is refused as before, with serde_json's words for it: a
/// version, a template, a URL, an offset or a length has no such value.
fn read_reference(text: &str) -> serde_json::Result<Value> {
    let error = match serde_json::from_str(text) {
        Ok(doc) => return Ok(doc),
        Err(error) => error,
    };
    let doc = fieldglass_zarr::read_json(text.as_bytes())?;
    let inline: usize = doc
        .get("refs")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(Map::values)
        .filter(|entry| entry.is_object())
        .map(fieldglass_zarr::non_finite_count)
        .sum();
    if inline == fieldglass_zarr::non_finite_count(&doc) {
        Ok(doc)
    } else {
        Err(error)
    }
}

impl KerchunkRefs {
    /// Read a version 1 reference document.
    pub fn parse(text: &str) -> Result<Self, FetchPlanError> {
        let mut doc: Value = read_reference(text).map_err(|e| FetchPlanError::Document {
            dialect: Dialect::Kerchunk,
            detail: e.to_string(),
        })?;

        // A version 0 document is a bare map of references with no wrapper at
        // all, so an absent `version` is a different document rather than a
        // malformed one, and saying so beats "required key missing".
        let Some(version) = doc.get("version") else {
            return Err(FetchPlanError::UnsupportedFeature {
                dialect: Dialect::Kerchunk,
                feature: "a document with no `version`, which is the version 0 \
                          layout; only version 1 is read",
            });
        };
        if version.as_u64() != Some(1) {
            return Err(FetchPlanError::UnsupportedKerchunkVersion {
                found: version.to_string(),
            });
        }

        // Refused rather than skipped. `gen` is the half of the document that
        // is a jinja2 program over a dimension, and reading the `refs` beside
        // it would return a plan that is short by every reference `gen` would
        // have produced — with nothing to say so.
        if doc
            .get("gen")
            .and_then(Value::as_array)
            .is_some_and(|entries| !entries.is_empty())
        {
            return Err(FetchPlanError::UnsupportedFeature {
                dialect: Dialect::Kerchunk,
                feature: "a `gen` block, which generates references from jinja2 \
                          expressions rather than stating them",
            });
        }

        let templates = match doc.get_mut("templates") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(map)) => std::mem::take(map),
            Some(_) => {
                return Err(FetchPlanError::BadFieldType {
                    dialect: Dialect::Kerchunk,
                    key: "templates",
                    expected: "an object mapping a name to a URL",
                });
            }
        };

        // Taken, not copied: the inline documents can be most of it.
        let refs = match doc.get_mut("refs") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(map)) => std::mem::take(map),
            Some(_) => {
                return Err(FetchPlanError::BadFieldType {
                    dialect: Dialect::Kerchunk,
                    key: "refs",
                    expected: "an object mapping a store key to data or a range",
                });
            }
        };

        let mut entries = BTreeMap::new();
        for (key, value) in refs {
            let entry = entry(&key, value, &templates)?;
            entries.insert(key, entry);
        }
        let mut refs = Self {
            entries,
            under_arrays: BTreeSet::new(),
            below_slash: false,
            walked: std::sync::OnceLock::new(),
            arrays: std::sync::OnceLock::new(),
        };
        refs.under_arrays = refs.names_under_arrays();
        // `consolidated` asked last, as in `names_under_arrays`, so the root
        // is not parsed for this unless `/` is a leaf (#2402).
        refs.below_slash = refs.root_edition().is_some_and(|edition| {
            refs.leaf("/", edition).is_some() && !refs.consolidated(edition)
        });
        Ok(refs)
    }

    /// The names of documents that sit under an array. An array has no
    /// children, so a walk of the store never reaches them (#2380). None for
    /// a store with no root, which cannot be walked, or with consolidated
    /// metadata, where the walk does not descend: what that lists below an
    /// array is passed over in [`Walked::passed`], or for v3 is not among
    /// its documents (#2469).
    fn names_under_arrays(&self) -> BTreeSet<String> {
        let mut under = BTreeSet::new();
        let Some(edition) = self.root_edition() else {
            return under;
        };
        let mut names = node_names(self.entries.keys(), edition);
        names.sort_unstable();
        names.dedup();
        for (i, name) in names.iter().enumerate() {
            // One under an array has had everything below it taken already.
            if under.contains(*name) {
                continue;
            }
            // Everything below `name` is one run of the sorted names, after
            // any that continue it with a byte below `/`, such as `name-2`.
            let rest = &names[i + 1..];
            let start = if name.is_empty() {
                0
            } else {
                rest.partition_point(|next| {
                    next.strip_prefix(name)
                        .and_then(|tail| tail.bytes().next())
                        .is_some_and(|byte| byte < b'/')
                })
            };
            let below = &rest[start..];
            // Asked only of a name with something under it, so a store that
            // nests nothing parses no document here.
            if below.first().is_some_and(|next| is_under(next, name))
                && self.is_array(name, edition)
            {
                under.extend(
                    below
                        .iter()
                        .take_while(|next| is_under(next, name))
                        .map(|next| (*next).to_string()),
                );
            }
        }
        // Asked last, so the root is not parsed for this when nothing is
        // under an array.
        if !under.is_empty() && self.consolidated(edition) {
            under.clear();
        }
        under
    }

    /// Whether the store's consolidated metadata says which nodes it has: a
    /// v2 `.zmetadata`, or a v3 root's `consolidated_metadata`, which is left
    /// unread on a group refused for its `zarr_format`.
    fn consolidated(&self, edition: u8) -> bool {
        if edition == 2 {
            return self.entries.contains_key(".zmetadata");
        }
        self.json(V3_METADATA).is_some_and(|root| {
            let read = root["node_type"] == "array"
                || root
                    .get("zarr_format")
                    .is_none_or(|v| v.as_f64() == Some(3.0));
            read && root["consolidated_metadata"]["metadata"].is_object()
        })
    }

    /// Whether a walk of a store of `edition` reads nothing below the node
    /// `name`: it has a `.zarray`, or a `zarr.json` of `node_type` `array`,
    /// or, below the root, one that is not JSON (#2415).
    fn is_array(&self, name: &str, edition: u8) -> bool {
        if edition == 2 {
            return self.entries.contains_key(&join(name, V2_ARRAY_METADATA));
        }
        self.leaf(&join(name, ""), 3).is_some()
    }

    /// Whether a walk of a store of `edition` reads nothing below the
    /// directory under `prefix`, as [`below_leaves`] takes it: `Some(false)`
    /// for an array, `Some(true)` for a v3 node below the root whose
    /// `zarr.json` is written inline and is not JSON.
    fn leaf(&self, prefix: &str, edition: u8) -> Option<bool> {
        if edition == 2 {
            let key = format!("{prefix}{V2_ARRAY_METADATA}");
            return self.entries.contains_key(&key).then_some(false);
        }
        let bytes = self.inline(&format!("{prefix}{V3_METADATA}"))?;
        // Read as the walk reads it, Python's bare NaN included (#2800).
        match fieldglass_zarr::read_json(bytes) {
            Ok(node) => (node["node_type"] == "array").then_some(false),
            Err(_) => (!prefix.is_empty()).then_some(true),
        }
    }

    /// An inline entry read as JSON.
    fn json(&self, key: &str) -> Option<Value> {
        fieldglass_zarr::read_json(self.inline(key)?).ok()
    }

    /// What a walk reads as the store's nodes: see [`Walked`].
    fn walked(&self) -> &Walked {
        self.walked.get_or_init(|| {
            let edition = self.root_edition();
            let consolidated = edition.and_then(|edition| {
                let root = if edition == 3 {
                    V3_METADATA
                } else {
                    ".zmetadata"
                };
                Documents::read(edition, self.inline(root)?)
            });
            let mut walked = Walked {
                consolidated,
                passed: BTreeMap::new(),
                cut: BTreeSet::new(),
                slash_root: false,
            };
            if let Some(edition) = edition {
                walked.cut = self.cut_prefixes(&walked, edition);
                walked.passed = self.passed_prefixes(&walked, edition);
                walked.slash_root = !walked.passed.contains_key("/")
                    && !self.reaches_no("/", edition)
                    && self
                        .node_keys(&walked)
                        .any(|key| dir_of(key, Some(edition)) == Some("/"));
            }
            walked
        })
    }

    /// The directories a walk never reaches below a group past the depth
    /// limit: see [`Walked::cut`].
    fn cut_prefixes(&self, walked: &Walked, edition: u8) -> BTreeSet<String> {
        let mut cut = BTreeSet::new();
        if walked.consolidated.is_some() {
            return cut;
        }
        // The directories a walk lists nothing below, as the walk decides
        // it. None is below another, so the one a prefix is below, if any, is
        // the last of them that sorts before it.
        let mut stops: BTreeSet<&str> = BTreeSet::new();
        // A walk meets a directory after every directory it is stored below.
        for prefix in self.walk_prefixes(walked, Some(edition)) {
            if self.reaches_no(prefix, edition) {
                continue;
            }
            let below = stops
                .range::<str, _>((
                    std::ops::Bound::Unbounded,
                    std::ops::Bound::Excluded(prefix),
                ))
                .next_back()
                .is_some_and(|stop| prefix.starts_with(stop));
            if below {
                cut.insert(prefix.to_string());
            } else if walk_stops_at(prefix, self.leaf(prefix, edition)) {
                stops.insert(prefix);
            }
        }
        cut
    }

    /// The directories a walk does not read, by prefix: see
    /// [`Walked::passed`].
    fn passed_prefixes(&self, walked: &Walked, edition: u8) -> BTreeMap<String, Pass> {
        let prefixes: Vec<&str> = self
            .walk_prefixes(walked, Some(edition))
            .into_iter()
            .filter(|prefix| !self.reaches_no(prefix, edition) && !walked.cut.contains(*prefix))
            .collect();
        let holds = |key: String| match &walked.consolidated {
            Some((documents, _)) => documents.contains_key(&key),
            None => self.entries.contains_key(&key),
        };
        let ignored = ignored_prefixes(prefixes.iter().map(|prefix| {
            let node = edition == 3
                || [V2_ARRAY_METADATA, V2_GROUP_METADATA]
                    .iter()
                    .any(|file| holds(format!("{prefix}{file}")));
            (*prefix, node)
        }));
        // A v3 root's consolidated metadata leaves out what it lists below
        // an array, as the walk does (#2469 note 2), so no prefix of it is
        // below one. A `.zmetadata` is read as the walk reads it, where a
        // plain prefix below an array is ignored too.
        let read = prefixes.iter().filter(|prefix| !ignored.contains(**prefix));
        let below = if self.consolidated(edition) {
            if edition == 2 {
                listed_below_arrays(
                    read.map(|prefix| (*prefix, holds(format!("{prefix}{V2_ARRAY_METADATA}")))),
                )
                .into_iter()
                .map(|(prefix, array)| (prefix, (array, false)))
                .collect()
            } else {
                BTreeMap::new()
            }
        } else {
            below_leaves(read.map(|prefix| (*prefix, self.leaf(prefix, edition))))
        };
        let mut passed: BTreeMap<String, Pass> = below
            .into_iter()
            .map(|(prefix, (node, unread))| (prefix, Pass::Below(node, unread)))
            .collect();
        passed.extend(ignored.into_iter().map(|prefix| (prefix, Pass::Taken)));
        passed
    }

    /// Whether a walk of a store of `edition` never reaches the directory
    /// under `prefix`, as it is stored below an array (#2380).
    fn reaches_no(&self, prefix: &str, edition: u8) -> bool {
        // `/` is the root's own child, so it is below a root array. Its name
        // is the root's, so the names below arrays cannot say so.
        if prefix == "/" {
            return !self.consolidated(edition) && self.is_array("", edition);
        }
        // And every directory under `/` is below `/`, which a walk does not
        // descend into when it is a leaf, though it reads it as no node of
        // its own beside the root's documents (#2415).
        if self.below_slash && prefix.starts_with('/') {
            return true;
        }
        self.under_arrays.contains(dir_name(prefix))
    }

    /// The prefixes of the directories there are node documents for, each
    /// once, in the order a walk of a store of `edition` meets them: a v3
    /// walk goes level by level, and a v2 store or consolidated metadata is
    /// read in the order of the names, `""` before `/`.
    fn walk_prefixes<'a>(&'a self, walked: &'a Walked, edition: Option<u8>) -> Vec<&'a str> {
        let mut prefixes: Vec<&str> = self
            .node_keys(walked)
            .filter_map(|key| dir_of(key, edition))
            .collect();
        if edition == Some(3) && !self.consolidated(3) {
            // Each prefix's level counted once, not at every comparison, so
            // a store thousands of levels deep sorts in time with its size.
            prefixes.sort_by_cached_key(|prefix| (prefix.matches('/').count(), *prefix));
        } else {
            prefixes.sort_unstable_by_key(|prefix| (dir_name(prefix), *prefix));
        }
        prefixes.dedup();
        prefixes
    }

    /// The prefix the documents of the node `name` are stored under: `t/`
    /// for `t`, and for the root `""`, or `/` when a walk reads that as the
    /// root's ([`Walked::slash_root`]).
    fn prefix_of(&self, walked: &Walked, name: &str) -> String {
        if name.is_empty() && walked.slash_root {
            "/".to_string()
        } else {
            join(name, "")
        }
    }

    /// The node document stored under `key`, as a walk reads it: from
    /// consolidated metadata when the store has some a walk reads, where a
    /// v3 root's own `zarr.json` is still the inline one, and otherwise the
    /// document written inline.
    fn node_document<'a>(&'a self, walked: &'a Walked, key: &str) -> Option<&'a [u8]> {
        match &walked.consolidated {
            Some((documents, _)) => self
                .inline(documents.root())
                .and_then(|root| documents.get(root, key))
                .or_else(|| (key == V3_METADATA).then(|| self.inline(key)).flatten()),
            None => self.inline(key),
        }
    }

    /// The keys of every node document there is, in sorted order: see
    /// [`node_document`](Self::node_document).
    fn node_keys<'a>(&'a self, walked: &'a Walked) -> Box<dyn Iterator<Item = &'a str> + 'a> {
        match &walked.consolidated {
            Some((documents, _)) => {
                // A v3 root's own document is not in its consolidated metadata.
                let root = self
                    .entries
                    .get_key_value(V3_METADATA)
                    .filter(|_| self.root_edition() == Some(3))
                    .map(|(key, _)| key.as_str());
                Box::new(root.into_iter().chain(documents.keys()))
            }
            None => Box::new(
                self.entries
                    .iter()
                    .filter(|(_, entry)| matches!(entry, Entry::Inline(_)))
                    .map(|(key, _)| key.as_str()),
            ),
        }
    }

    /// Every key the document declares, in sorted order.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    /// The keys that begin with `prefix`, in sorted order, from a range of
    /// the document's keys rather than a pass over all of them.
    pub(crate) fn keys_under(&self, prefix: &str) -> Vec<String> {
        self.entries
            .range::<str, _>((
                std::ops::Bound::Included(prefix),
                std::ops::Bound::Unbounded,
            ))
            .take_while(|(key, _)| key.starts_with(prefix))
            .map(|(key, _)| key.clone())
            .collect()
    }

    /// What [`ObjectSource::list_children`] returns over the document's
    /// keys, one lookup per child (#2479).
    ///
    /// [`ObjectSource::list_children`]: fieldglass_core::bytes::ObjectSource::list_children
    pub(crate) fn children_under(&self, prefix: &str) -> Vec<String> {
        fieldglass_core::bytes::sorted_children(&self.entries, prefix, |_| true)
    }

    /// The bytes of a key written into the document, if it was written inline.
    ///
    /// The metadata documents are what this answers in practice, and answering
    /// them without a fetch is the reason a reference document exists.
    pub fn inline(&self, key: &str) -> Option<&[u8]> {
        match self.entries.get(key) {
            Some(Entry::Inline(bytes)) => Some(bytes),
            _ => None,
        }
    }

    /// The fetch for one key, if the document addresses it as a range.
    ///
    /// `None` covers both "no such key" and "that key is inline": neither is a
    /// fetch, and a caller reaching for bytes should ask
    /// [`inline`](Self::inline) first.
    ///
    /// Addressed by the key itself, [`Address::Key`]: a lookup by key knows no
    /// array. [`chunk_at`](Self::chunk_at) and the plan
    /// [`items`](Manifest::items) returns say which chunk an entry is.
    pub fn range_of(&self, key: &str) -> Option<PlanItem> {
        self.fetch(
            key,
            Address::Key {
                key: key.to_string(),
            },
        )
    }

    /// The fetch for one entry, addressed as the caller already knows it to be.
    fn fetch(&self, key: &str, address: Address) -> Option<PlanItem> {
        let (url, range) = match self.entries.get(key)? {
            Entry::Inline(_) => return None,
            Entry::Range {
                url,
                offset,
                length,
            } => (
                url,
                PlanRange::Exact {
                    offset: *offset,
                    length: *length,
                },
            ),
            Entry::Whole { url } => (url, PlanRange::Whole),
        };
        Some(PlanItem {
            key: url.clone(),
            range,
            address,
            // A reference document promises nothing about the bytes beyond
            // where they are: no parameter, no level, and no GRIB envelope to
            // check, because what is in the range is a Zarr chunk.
            expectation: Expectation::default(),
        })
    }

    /// Every array the document carries metadata for, in sorted order.
    ///
    /// An array is a key ending in `.zarray` or `zarr.json`; the name is what
    /// precedes it. The root array of a store — metadata at `.zarray` with no
    /// prefix — comes back as the empty string, which is the name it has.
    /// So does one at `/.zarray` when a walk reads it as the root's, as
    /// [`array`](Self::array) says.
    /// A name under an array is left out, as [`array`](Self::array) says.
    /// When the store has consolidated metadata a walk reads, the keys are
    /// the ones it holds, as [`array`](Self::array) says, not the inline
    /// ones, and a name a walk ignores for another that names the same node
    /// is left out (#2402).
    pub fn arrays(&self) -> Vec<String> {
        self.arrays
            .get_or_init(|| {
                let mut out: Vec<String> = self
                    .node_keys(self.walked())
                    .filter_map(array_name)
                    .filter(|name| self.array(name).is_ok())
                    .map(str::to_string)
                    .collect();
                out.sort();
                out.dedup();
                out
            })
            .clone()
    }

    /// Read one array's metadata for addressing.
    ///
    /// The document is picked by the store's root, as a `ZarrStore` over the
    /// same objects picks it (#2370): `name`'s `zarr.json` under a root
    /// `zarr.json`, and its `.zarray` under a root `.zmetadata`, `.zgroup`
    /// or `.zarray`. With no root document both are looked for, `.zarray`
    /// first, and one that states the other edition's `zarr_format` gives
    /// way to the other document when there is one.
    ///
    /// When the root holds consolidated metadata that a walk reads, written
    /// inline (a `.zmetadata`, or `consolidated_metadata` in the root
    /// `zarr.json`), the document is the one it holds, as it is to a walk,
    /// and one written inline beside it is not read (#2402). A `.zmetadata`
    /// key is a store key, so `/t/.zarray` there is the array `/t`, as
    /// inline; a v3 consolidated path is a node's path, so `/v` is `v`.
    ///
    /// Of names that are one node once empty segments are dropped, such as
    /// `/t` beside `t`, only the one a walk reads is read; the others are
    /// [`FetchPlanError::NoSuchArray`] (#2402). The root's documents at `/`
    /// (`/.zarray`) are such a name: they are the root's, read when a walk
    /// reads them, as from a `.zmetadata` that lists `/.zarray` and no
    /// `.zarray`, and then its chunks are under `/`, as
    /// [`chunk_at`](Self::chunk_at) plans them (#2415).
    ///
    /// The document is held to the edition its key fixes, 2 for a `.zarray`
    /// and 3 for a `zarr.json`, through [`ArrayMetadata::parse_stored`], as
    /// the walk holds it (#2338). One that states no `zarr_format` is read
    /// as that edition, and [`findings`](Self::findings) lists the repair.
    /// One that states the other edition, or a v3 array that states no
    /// `node_type`, is refused, and not among [`arrays`](Self::arrays).
    ///
    /// An array has no children, so under a root document, a name below one
    /// that holds an array is [`FetchPlanError::NoSuchArray`], as a walk of
    /// the store does not reach it (#2380). With consolidated metadata
    /// (`.zmetadata`, or `consolidated_metadata` in the root `zarr.json`),
    /// a name it lists below an array it lists, or below a root array it
    /// lists, is `NoSuchArray` too, as a walk ignores it (#2469). Nor is a
    /// name read that is below an array only once its empty
    /// segments are dropped, such as `/t/u` beside the array `t`, as a walk
    /// ignores it (#2415). A v3 node whose `zarr.json` is written inline and
    /// is not JSON may be an array, and is treated as one here: a walk does
    /// not descend into it.
    pub fn array(&self, name: &str) -> Result<ArrayMetadata, FetchPlanError> {
        self.array_read(name).map(|(meta, _)| meta)
    }

    /// One array's metadata, and the repairs its document needed.
    fn array_read(
        &self,
        name: &str,
    ) -> Result<(ArrayMetadata, Vec<fieldglass_core::Finding>), FetchPlanError> {
        match self.stored(name)? {
            None => Err(FetchPlanError::NoSuchArray {
                name: name.to_string(),
            }),
            Some((_, Ok(read))) => Ok(read),
            Some((key, Err(e))) => Err(FetchPlanError::Metadata {
                key,
                detail: e.to_string(),
            }),
        }
    }

    /// The edition of the store's root document, as `ZarrStore::open` reads
    /// it: 3 for a `zarr.json`, else 2 for a `.zmetadata`, `.zgroup` or
    /// `.zarray`. `None` for a document with no root.
    fn root_edition(&self) -> Option<u8> {
        if self.entries.contains_key(V3_METADATA) {
            Some(3)
        } else if [".zmetadata", ".zgroup", V2_ARRAY_METADATA]
            .iter()
            .any(|key| self.entries.contains_key(*key))
        {
            Some(2)
        } else {
            None
        }
    }

    /// The document `name`'s metadata is read from (see
    /// [`array`](Self::array)): its key, and what
    /// [`ArrayMetadata::parse_stored`] made of it. `None` when there is none.
    fn stored(&self, name: &str) -> Result<Option<Stored>, FetchPlanError> {
        let walked = self.walked();
        let prefix = self.prefix_of(walked, name);
        let unreached = self
            .root_edition()
            .is_some_and(|edition| self.reaches_no(&prefix, edition));
        if unreached || self.under_arrays.contains(name) || walked.passed.contains_key(&prefix) {
            return Ok(None);
        }
        let documents: &[&str] = match self.root_edition() {
            Some(3) => &[V3_METADATA],
            Some(_) => &[V2_ARRAY_METADATA],
            None => &[V2_ARRAY_METADATA, V3_METADATA],
        };
        // A document that states the other edition is refused for it, and
        // gives way to the other document, which only a reference document
        // with no root looks for.
        let mut gave_way = None;
        for document in documents {
            let key = format!("{prefix}{document}");
            let Some(bytes) = self.node_document(walked, &key) else {
                continue;
            };
            let text = std::str::from_utf8(bytes).map_err(|e| FetchPlanError::Document {
                dialect: Dialect::ZarrMetadata,
                detail: format!("{key}: {e}", key = quoted(&key)),
            })?;
            // Parsed once, and read from text only to say why it is not JSON.
            let (read, other) = match read_document(&key, text.as_bytes()) {
                Ok(value) => {
                    let other = states_other_edition(Some(&value), document);
                    // A v3 node below the root read from consolidated
                    // metadata is its entry there, and is refused as one
                    // (#2579).
                    let entry = walked.consolidated.is_some() && !prefix.is_empty();
                    (ArrayMetadata::parse_stored_value(&key, value, entry), other)
                }
                Err(_) => (ArrayMetadata::parse_stored(&key, text), false),
            };
            if other {
                gave_way.get_or_insert((key, read));
                continue;
            }
            return Ok(Some((key, read)));
        }
        Ok(gave_way)
    }

    /// What a walk of the store lists for the metadata documents of this
    /// reference document, each with the rule it broke (ADR-0022), in the order the walk meets
    /// them. Repairs: a `.zarray` or `zarr.json`, or a `.zgroup` under a v2
    /// root with no `.zarray` beside it, that states no `zarr_format`, read
    /// as the edition its key fixes; and a v3 `zarr.json` whose `node_type`
    /// is left out or is one v3 does not have, read as a group. Ignored: a
    /// group whose stated version is refused, or under a v2 root whose
    /// `.zgroup` is not JSON, and attributes (a v3 `attributes`, or a
    /// `.zattrs` under a v2 root) that are not an object or not JSON (#2415).
    /// Also ignored, each of its documents, is a group whose path has more
    /// than 128 segments, which a walk leaves out of its tree (a reader
    /// limit, #2473). Ignored too, or for a float's bit pattern of another
    /// width read as written, is an array's `fill_value` that is no value
    /// of its data type (`zarr.metadata.fill-value`, #2619), which is
    /// repaired for a `float32` number read as the zero it rounds to
    /// (#2663). With no
    /// consolidated metadata a walk lists nothing
    /// below such a group, so nothing below it is listed here either, and
    /// its finding says so (#2479). Each names its key as its `object`, but
    /// one about an entry of a v2 `.zmetadata` read here, or its key, names
    /// the `.zmetadata` and the entry's key in its message (#2577), and one
    /// about an entry of a v3 root's `consolidated_metadata`, or its path,
    /// names the root's `zarr.json` and the path as written there in its
    /// message (#2511), as a walk does. One about an
    /// array's document is located at that array, as a walk places it, and
    /// one about the root's or a group's at no variable (#2476). That
    /// includes the `zarr.key.path` repair of a path in a v3 root's
    /// `consolidated_metadata`, such as `//v`, which is the array's when its
    /// document is (#2499). Worked out on each
    /// call by reading every such document again, so a caller that wants
    /// them more than once keeps the list.
    ///
    /// Consolidated metadata a walk reads is read here too, when it is
    /// written inline: its documents are the ones listed, and so is what a
    /// walk says of it, such as a `.zmetadata` with no
    /// `zarr_consolidated_format` (#2402). A key with a leading `/` or an
    /// empty segment is a `zarr.key.path` repair, as it is to a walk, and of
    /// keys that name one node once those are dropped (`/t/.zarray` beside
    /// `t/.zarray`) the one a walk reads is read here, and the others are
    /// listed as ignored, not read, and not among [`arrays`](Self::arrays).
    /// So is a key whose node is below an array once they are dropped
    /// (`/t/u/.zarray` beside `t/.zarray`), as a walk never reads an array
    /// below an array (#2415), and in consolidated metadata any key or path
    /// whose node is below an array it lists, or below a root array
    /// (#2469). A document under `/`, such as `/.zarray`,
    /// names the root: a walk reads those as the root's only when they hold
    /// a `.zarray` or `.zgroup` and the root's own documents hold neither,
    /// or there are none of the root's own, and otherwise ignores them, and
    /// so does this. Ignored, `/` is still a directory of the store: when it
    /// holds an array, or a `zarr.json` that is not JSON, nothing under it
    /// (`/a/.zarray`) is read, here or by a walk.
    ///
    /// Where this and a walk of the same objects differ:
    ///
    /// * Only documents written inline are read, not one given as a
    ///   reference to an object. A walk fetches a `.zmetadata` given so and
    ///   reads its documents; here the inline documents are read instead.
    ///   So too a group past the depth limit whose documents are all given
    ///   so: a walk reads them and lists nothing below the group (#2479),
    ///   where this lists what is below it.
    /// * A name keeps a stored key's empty segments: `a//zarr.json` is the
    ///   array `"a/"` here and `"a"` to a walk, and `/t/.zarray` is `"/t"`
    ///   here and `"t"` to a walk. Both look for its chunks under the key
    ///   the document has, `/t/0`. The name is kept because it is the prefix
    ///   [`chunk_at`](Self::chunk_at) joins a chunk's key to. A v3
    ///   consolidated path is a node's path, so `/v` there is `"v"` to both.
    ///   A finding about such an array's document is located at the walk's
    ///   name, not this one's, so both readers' findings are the same:
    ///   `/u/.zarray` is the array `"/u"` in [`arrays`](Self::arrays), and
    ///   its findings have `"u"` as their location's `variable` (#2476).
    /// * A walk refuses to open some stores, such as one whose root document
    ///   is not JSON. The other documents are still listed here. A document
    ///   below the root that is not JSON is the node's to answer for, to both
    ///   (#2415).
    /// * An array whose path has more than 128 segments is read here, and
    ///   left out of a walk's tree (#2473), or not reached by a walk at all
    ///   when it is below a group that deep (#2479). This builds no tree,
    ///   so it has no depth to keep to. Under a v2 root with no consolidated metadata,
    ///   a directory past that depth whose `.zarray` is a reference to an
    ///   object, not inline, and whose `.zattrs` is inline, is a group here,
    ///   since its `.zarray` is not read, so its `.zattrs` is listed as
    ///   ignored for the depth; a walk fetches the `.zarray` and leaves the
    ///   array out, with no finding.
    /// * With no root document there is no walk. Only repairs are listed,
    ///   for the document each array is read from
    ///   ([`array`](Self::array)), or a group's `zarr.json`.
    /// * The store's findings of how a v2 array's `fill_value` is read
    ///   beside its attributes, `zarr.attributes.fill-value` (#2692) and
    ///   `zarr.reference.fill-value` (#2777), are not listed here. A store
    ///   makes them after its walk, from each array's attributes and
    ///   chunks, not from its documents alone.
    ///
    /// Empty when no document has any of these. At most
    /// [`fieldglass_core::FINDINGS_PER_RULE`] of each rule are listed, the
    /// last counting the rest in
    /// [`Finding::unlisted`](fieldglass_core::Finding::unlisted).
    pub fn findings(&self) -> Vec<fieldglass_core::Finding> {
        let edition = self.root_edition();
        let walked = self.walked();
        let mut found = Met::default();
        // What a walk says of the consolidated metadata itself comes first,
        // after only a v3 root's own findings.
        let mut listed = walked.consolidated.as_ref().map(|(_, found)| found);
        if edition == Some(2)
            && let Some(listed) = listed.take()
        {
            found.extend(listed.iter().cloned());
        }
        for prefix in self.walk_prefixes(walked, edition) {
            let name = dir_name(prefix);
            if let Some(edition) = edition {
                if self.reaches_no(prefix, edition) || walked.cut.contains(prefix) {
                    continue;
                }
                // A directory with a `.zarray` is that array's even when the
                // document is in an object, and its `.zgroup` is not read.
                let array = format!("{prefix}{V2_ARRAY_METADATA}");
                let fetched = walked.consolidated.is_none()
                    && self.entries.contains_key(&array)
                    && self.inline(&array).is_none();
                let passed = walked.passed.get(prefix).map_or(Passed::Read, Pass::passed);
                let document = |key: &str| {
                    let hidden = fetched && key.ends_with(V2_GROUP_METADATA);
                    let document = self.node_document(walked, key).filter(|_| !hidden)?;
                    Some(read_document(key, document))
                };
                let walk = walked.consolidated.is_none();
                // A v3 node below the root read from the root's
                // `consolidated_metadata` is the entry there, as to a walk
                // (#2511), and so is every node read from a `.zmetadata`,
                // the root's included (#2577).
                let held = match &walked.consolidated {
                    Some((documents, _)) if edition == 3 && !prefix.is_empty() => {
                        HeldIn::Consolidated(documents.entry(name))
                    }
                    Some(_) if edition == 2 => HeldIn::Zmetadata,
                    _ => HeldIn::Store,
                };
                let (node, unbuilt) =
                    node_findings_past(prefix, edition, passed, document, &found.full, walk, held);
                found.extend(node);
                found.unbuilt(unbuilt);
                if prefix.is_empty()
                    && let Some(listed) = listed.take()
                {
                    found.extend(listed.iter().cloned());
                }
            } else if let Ok(Some((picked, _))) = self.stored(name) {
                // No root, so no walk: only the repairs, in the edition of
                // the document an array is read from. What a walk ignores
                // is worded for a store it has opened.
                let edition = if picked.ends_with(V3_METADATA) { 3 } else { 2 };
                let only = |key: &str| {
                    let bytes = self.inline(key).filter(|_| key == picked)?;
                    Some(read_document(key, bytes))
                };
                let repairs = node_findings(prefix, edition, Passed::Read, only)
                    .into_iter()
                    .filter(|f| f.action() == ReaderAction::Repaired);
                found.extend(repairs);
            }
        }
        found.extend(listed.into_iter().flatten().cloned());
        found.capped()
    }

    /// The fetch for one chunk of one array.
    ///
    /// The call a host makes: it has an array's metadata and the index of the
    /// chunk it wants, and this spells the key the way that array's edition
    /// does, prefixes it with the array's name, and looks it up.
    ///
    /// `Ok(None)` is a chunk the document does not address, which for a Zarr
    /// array is not an error: an absent chunk is the fill value, and a sparse
    /// array is a normal one.
    ///
    /// A chunk is named whatever it decodes to, since this crate links no
    /// codecs: one past the 256 MiB a chunk may decode to
    /// ([`MAX_CHUNK_BYTES`](fieldglass_core::array::MAX_CHUNK_BYTES)) is
    /// named here too, and `fieldglass-zarr`'s store refuses it when it is
    /// read (#2804, #2813).
    pub fn chunk_at(
        &self,
        array: &str,
        meta: &ArrayMetadata,
        index: &[u64],
    ) -> Result<Option<PlanItem>, FetchPlanError> {
        let key = meta
            .grid()
            .chunk_key(index, meta.key_encoding(), meta.separator())?;
        Ok(self.fetch(
            &format!("{}{key}", self.chunk_prefix(array)),
            Address::Chunk {
                array: array.to_string(),
                index: index.to_vec(),
            },
        ))
    }

    /// The prefix the chunks of `array` are stored under: its name and a
    /// `/`, or for the root, what [`prefix_of`](Self::prefix_of) says.
    /// Asked of a named array, nothing is worked out for it.
    fn chunk_prefix(&self, array: &str) -> String {
        if array.is_empty() {
            self.prefix_of(self.walked(), array)
        } else {
            join(array, "")
        }
    }

    /// The fetches for every chunk a region of an array touches, in row-major
    /// order, skipping the ones the document does not address.
    ///
    /// The region is checked as
    /// [`ChunkGrid::chunks_covering`](fieldglass_core::ChunkGrid::chunks_covering)
    /// checks it: a range that starts after it ends, on any axis, is
    /// [`FetchPlanError::Array`] holding
    /// [`ArrayError::RangeRunsBackward`](fieldglass_core::ArrayError::RangeRunsBackward)
    /// (#2748), and one that starts where it ends plans nothing.
    ///
    /// Each chunk is planned as [`chunk_at`](Self::chunk_at) plans it, so one
    /// past the 256 MiB a chunk may decode to
    /// ([`MAX_CHUNK_BYTES`](fieldglass_core::array::MAX_CHUNK_BYTES)) is
    /// planned too, and `fieldglass-zarr`'s store refuses it when it is read
    /// (#2804, #2829).
    pub fn chunks_covering(
        &self,
        array: &str,
        meta: &ArrayMetadata,
        region: &[std::ops::Range<u64>],
    ) -> Result<Vec<PlanItem>, FetchPlanError> {
        let mut out = Vec::new();
        for index in meta.grid().chunks_covering(region)? {
            if let Some(item) = self.chunk_at(array, meta, &index)? {
                out.push(item);
            }
        }
        Ok(out)
    }
}

impl Manifest for KerchunkRefs {
    /// Every entry the document addresses as a range, each named by what it
    /// is: array by array in name order, each array's chunks in row-major
    /// order, and then, by key, any ranged entry that is no chunk of an array
    /// the document describes.
    ///
    /// Row-major rather than the document's own key order, which sorts `1.10`
    /// before `1.2`. An entry counts as a chunk only when its array's own key
    /// encoding spells exactly that key for an index on the grid, so an object
    /// stored beside the chunks is never read as one of them.
    fn items(&self) -> Vec<PlanItem> {
        // Each array's metadata is read once here rather than once per entry.
        let arrays: Vec<(String, ArrayMetadata)> = self
            .arrays()
            .into_iter()
            .filter_map(|name| self.array(&name).ok().map(|meta| (name, meta)))
            .collect();
        let root = &self.chunk_prefix("");
        let mut chunks = Vec::new();
        let mut others = Vec::new();
        for (key, entry) in &self.entries {
            if matches!(entry, Entry::Inline(_)) {
                continue;
            }
            let address = chunk_address(&arrays, key, root)
                .unwrap_or_else(|| Address::Key { key: key.clone() });
            let Some(item) = self.fetch(key, address) else {
                continue;
            };
            if matches!(item.address, Address::Chunk { .. }) {
                chunks.push(item);
            } else {
                others.push(item);
            }
        }
        chunks.sort_by(|a, b| chunk_order(&a.address).cmp(&chunk_order(&b.address)));
        chunks.extend(others);
        chunks
    }
}

/// Which chunk of which array `key` is, when it is one.
///
/// The owning array is the longest described name the key sits under, so a
/// chunk of a nested `group/temp` is not mistaken for part of `group`, and the
/// unnamed root owns only what no named array does. The rest of the key is
/// read with that array's own encoding and accepted only if the grid spells it
/// back exactly — which also refuses an index off the grid.
fn chunk_address(arrays: &[(String, ArrayMetadata)], key: &str, root: &str) -> Option<Address> {
    let (name, meta, rest) = arrays
        .iter()
        .filter_map(|(name, meta)| {
            let rest = if name.is_empty() {
                key.strip_prefix(root)
            } else {
                key.strip_prefix(name.as_str())
                    .and_then(|rest| rest.strip_prefix('/'))
            };
            rest.map(|rest| (name, meta, rest))
        })
        .max_by_key(|(name, _, _)| name.len())?;
    let (encoding, separator) = (meta.key_encoding(), meta.separator());
    let index = encoding.index_of(rest, separator, meta.grid().rank())?;
    let spelled = meta.grid().chunk_key(&index, encoding, separator).ok()?;
    (spelled == rest).then(|| Address::Chunk {
        array: name.clone(),
        index,
    })
}

/// The order chunks are planned in: by array name, then row-major.
fn chunk_order(address: &Address) -> (&str, &[u64]) {
    match address {
        Address::Chunk { array, index } => (array, index),
        _ => ("", &[]),
    }
}

/// Join an array name to a key below it, tolerating the unnamed root.
fn join(name: &str, key: &str) -> String {
    if name.is_empty() {
        key.to_string()
    } else {
        format!("{name}/{key}")
    }
}

/// The prefix of the directory the node document `key` sits in, in a store
/// of `edition` (`None` for no root, where only array documents are read):
/// `t/` for `t/.zarray`, `/` for `/.zarray`, and `""` for the root's own.
fn dir_of(key: &str, edition: Option<u8>) -> Option<&str> {
    let files: &[&str] = match edition {
        Some(2) => &[V2_ARRAY_METADATA, V2_GROUP_METADATA, V2_ATTRIBUTES],
        Some(_) => &[V3_METADATA],
        None => &[V2_ARRAY_METADATA, V3_METADATA],
    };
    files.iter().find_map(|file| {
        let prefix = key.strip_suffix(file)?;
        (prefix.is_empty() || prefix.ends_with('/')).then_some(prefix)
    })
}

/// The name of the node in the directory under `prefix`, as this reads
/// it: the prefix without its last `/`, keeping any other empty segment.
fn dir_name(prefix: &str) -> &str {
    prefix.strip_suffix('/').unwrap_or(prefix)
}

/// The names of the nodes `keys` hold documents for in a store of `edition`:
/// array documents, and under a v2 root a `.zgroup` or `.zattrs` too.
fn node_names<'a>(keys: impl Iterator<Item = &'a String>, edition: u8) -> Vec<&'a str> {
    keys.filter_map(|key| {
        array_name(key).or_else(|| (edition == 2).then(|| group_name(key)).flatten())
    })
    .collect()
}

/// The directory a `.zgroup` or `.zattrs` key belongs to, or `None` if the
/// key is neither.
fn group_name(key: &str) -> Option<&str> {
    [V2_GROUP_METADATA, V2_ATTRIBUTES]
        .into_iter()
        .find_map(|document| {
            if key == document {
                return Some("");
            }
            key.strip_suffix(document)?.strip_suffix('/')
        })
}

/// Whether the node `name` is below `parent` in the hierarchy.
fn is_under(name: &str, parent: &str) -> bool {
    if parent.is_empty() {
        return !name.is_empty();
    }
    name.strip_prefix(parent)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// An array document's key, and what [`ArrayMetadata::parse_stored`] made
/// of it: the metadata and its repairs, or the refusal.
type Stored = (
    String,
    Result<(ArrayMetadata, Vec<fieldglass_core::Finding>), fieldglass_core::FieldglassError>,
);

/// Whether `doc`, stored under a key ending in `document`, states the
/// other edition's `zarr_format`: 3 under `.zarray`, 2 under `zarr.json`.
fn states_other_edition(doc: Option<&Value>, document: &str) -> bool {
    let other = if document == V3_METADATA { 2.0 } else { 3.0 };
    doc.and_then(|doc| doc.get("zarr_format")?.as_f64()) == Some(other)
}

/// The array a metadata key belongs to, or `None` if the key is not one.
fn array_name(key: &str) -> Option<&str> {
    for document in [V2_ARRAY_METADATA, V3_METADATA] {
        if key == document {
            return Some("");
        }
        if let Some(prefix) = key.strip_suffix(document)
            && let Some(name) = prefix.strip_suffix('/')
        {
            return Some(name);
        }
    }
    None
}

/// One `refs` value, in the three shapes the spec allows.
fn entry(key: &str, value: Value, templates: &Map<String, Value>) -> Result<Entry, FetchPlanError> {
    match value {
        Value::String(text) => match text.strip_prefix("base64:") {
            Some(encoded) => fieldglass_zarr::base64::decode(encoded)
                .map(Entry::Inline)
                .ok_or_else(|| FetchPlanError::BadReference {
                    key: key.to_string(),
                    detail: "the `base64:` value is not valid standard base64".to_string(),
                }),
            // Not UTF-8 validated on the way in: an inline value is data, and
            // the metadata documents that arrive this way are checked when they
            // are read as JSON. A caller getting bytes back is the honest shape.
            None => Ok(Entry::Inline(text.into_bytes())),
        },
        Value::Array(parts) => match parts.as_slice() {
            [url] => Ok(Entry::Whole {
                url: resolve(key, url, templates)?,
            }),
            [url, offset, length] => {
                let url = resolve(key, url, templates)?;
                let offset = count(key, offset, "offset")?;
                let length = count(key, length, "length")?;
                // A zero length has no `Range` header and an overflowing end no
                // server offset; both are refused here rather than at the fetch.
                if let Some(fault) = crate::plan::exact_fault(offset, length) {
                    return Err(FetchPlanError::BadReference {
                        key: key.to_string(),
                        detail: format!("offset {offset} and length {length}: {fault}"),
                    });
                }
                Ok(Entry::Range {
                    url,
                    offset,
                    length,
                })
            }
            other => Err(FetchPlanError::BadReference {
                key: key.to_string(),
                detail: format!(
                    "a reference array has one element (a whole object) or three \
                     (url, offset, length), found {}",
                    other.len()
                ),
            }),
        },
        // The spec allows an object, meaning "this key's data is this JSON".
        // Rendering it back to text is the one reading that does not invent
        // anything, and it is how a `.zattrs` sometimes arrives.
        Value::Object(map) => Ok(Entry::Inline(Value::Object(map).to_string().into_bytes())),
        other => Err(FetchPlanError::BadReference {
            key: key.to_string(),
            detail: format!(
                "a reference is data, a one-element array or a three-element \
                 array, found {other}"
            ),
        }),
    }
}

/// A `refs` offset or length: a non-negative integer.
///
/// Kerchunk writes these as JSON numbers, and a document produced by a tool
/// that stringified them is common enough to accept — but only if the string is
/// itself an integer, which is a parse rather than a cast.
fn count(key: &str, value: &Value, field: &'static str) -> Result<u64, FetchPlanError> {
    let parsed = match value {
        Value::Number(_) => value.as_u64(),
        Value::String(text) => text.parse().ok(),
        _ => None,
    };
    parsed.ok_or_else(|| FetchPlanError::BadReference {
        key: key.to_string(),
        detail: format!("{field} is not a non-negative integer: {value}"),
    })
}

/// Substitute `{{name}}` against the document's templates.
///
/// Only a bare name is read. The spec's templates are jinja2, so a value may in
/// principle be an expression or a call with arguments; those are refused by
/// name rather than approximated, because a URL built by guessing at a template
/// language fetches the wrong object and reports success.
fn resolve(
    key: &str,
    url: &Value,
    templates: &Map<String, Value>,
) -> Result<String, FetchPlanError> {
    let url = url.as_str().ok_or_else(|| FetchPlanError::BadReference {
        key: key.to_string(),
        detail: format!("a reference's URL must be a string, found {url}"),
    })?;

    let mut out = String::with_capacity(url.len());
    let mut rest = url;
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let after = &rest[open + 2..];
        let close = after
            .find("}}")
            .ok_or_else(|| FetchPlanError::BadReference {
                key: key.to_string(),
                detail: format!(
                    "the URL {url} has a `{{{{` with no closing `}}}}`",
                    url = quoted(url)
                ),
            })?;
        let name = after[..close].trim();

        if !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            || name.is_empty()
        {
            return Err(FetchPlanError::UnsupportedTemplate {
                expression: name.to_string(),
            });
        }
        let value = templates.get(name).and_then(Value::as_str).ok_or_else(|| {
            FetchPlanError::UnknownTemplate {
                name: name.to_string(),
            }
        })?;
        out.push_str(value);
        rest = &after[close + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ZARRAY: &str =
        r#"{\"zarr_format\":2,\"shape\":[4,6],\"chunks\":[2,3],\"dtype\":\"<f4\"}"#;

    fn document(body: &str) -> String {
        format!(r#"{{"version": 1, "refs": {{"temp/.zarray": "{ZARRAY}", {body}}}}}"#)
    }

    /// The three shapes a `refs` value takes, each reaching the right one of
    /// the two answers a caller can get: bytes, or a fetch.
    #[test]
    fn the_three_reference_shapes_each_resolve() {
        let refs = KerchunkRefs::parse(&document(
            r#""temp/0.0": ["s3://b/o.bin", 10, 24],
               "temp/0.1": ["s3://b/whole.bin"],
               "temp/1.0": "raw bytes""#,
        ))
        .unwrap();

        let ranged = refs.range_of("temp/0.0").unwrap();
        assert_eq!(ranged.key, "s3://b/o.bin");
        // A lookup by key knows no array, and says so rather than guessing.
        assert_eq!(
            ranged.address,
            Address::Key {
                key: "temp/0.0".into()
            }
        );
        assert_eq!(
            ranged.range,
            PlanRange::Exact {
                offset: 10,
                length: 24
            }
        );

        let whole = refs.range_of("temp/0.1").unwrap();
        assert_eq!(whole.key, "s3://b/whole.bin");
        assert_eq!(whole.range, PlanRange::Whole);
        // A whole-object range sends no `Range` header at all.
        assert_eq!(whole.range.http_range_header(), Ok(None));

        // Inline data is bytes, and is not a fetch.
        assert_eq!(refs.inline("temp/1.0").unwrap(), b"raw bytes");
        assert!(refs.range_of("temp/1.0").is_none());

        // A key the document does not carry is not a fetch either.
        assert!(refs.range_of("temp/9.9").is_none());
        assert!(refs.inline("temp/9.9").is_none());
    }

    /// A template is substituted, so the item a host receives carries a URL it
    /// can fetch rather than one it has to finish.
    #[test]
    fn a_template_is_substituted_into_the_url() {
        let doc = r#"{
            "version": 1,
            "templates": {"u": "s3://bucket/archive.nc"},
            "refs": {"temp/0.0": ["{{u}}", 0, 24], "temp/0.1": ["{{ u }}/part", 0, 24]}
        }"#;
        let refs = KerchunkRefs::parse(doc).unwrap();
        assert_eq!(
            refs.range_of("temp/0.0").unwrap().key,
            "s3://bucket/archive.nc"
        );
        // Substitution is textual, so a template inside a longer URL works and
        // the surrounding text survives.
        assert_eq!(
            refs.range_of("temp/0.1").unwrap().key,
            "s3://bucket/archive.nc/part"
        );
    }

    /// Everything the crate will not read is refused by name, and nothing is
    /// half-read: a `gen` document does not come back holding only its `refs`.
    #[test]
    fn what_is_not_read_is_refused_by_name() {
        let generated = r#"{"version": 1, "refs": {"a": "b"},
            "gen": [{"key": "t/{{i}}", "url": "{{u}}", "dimensions": {"i": {"stop": 2}}}]}"#;
        assert!(matches!(
            KerchunkRefs::parse(generated).unwrap_err(),
            FetchPlanError::UnsupportedFeature { .. }
        ));

        // An empty `gen` generates nothing, so there is nothing to refuse.
        assert!(KerchunkRefs::parse(r#"{"version": 1, "gen": [], "refs": {}}"#).is_ok());

        let v0 = r#"{"a": "b", "c": ["s3://bucket/o", 0, 4]}"#;
        assert!(matches!(
            KerchunkRefs::parse(v0).unwrap_err(),
            FetchPlanError::UnsupportedFeature { .. }
        ));

        let future = r#"{"version": 2, "refs": {}}"#;
        assert!(matches!(
            KerchunkRefs::parse(future).unwrap_err(),
            FetchPlanError::UnsupportedKerchunkVersion { .. }
        ));

        // A jinja2 expression is not a name, and is refused rather than
        // substituted as if it were one.
        let expression = r#"{"version": 1, "templates": {"u": "s3://b/o"},
            "refs": {"a": ["{{u}}_{{i * 2}}", 0, 4]}}"#;
        assert!(matches!(
            KerchunkRefs::parse(expression).unwrap_err(),
            FetchPlanError::UnsupportedTemplate { .. }
        ));

        let unknown = r#"{"version": 1, "refs": {"a": ["{{nope}}", 0, 4]}}"#;
        assert!(matches!(
            KerchunkRefs::parse(unknown).unwrap_err(),
            FetchPlanError::UnknownTemplate { name } if name == "nope"
        ));
    }

    /// A malformed reference is refused with the key that carried it, because
    /// a document has thousands and "an offset is not an integer" alone does
    /// not say which.
    #[test]
    fn a_malformed_reference_names_its_key() {
        for body in [
            r#""temp/0.0": ["s3://b/o", -1, 24]"#,
            r#""temp/0.0": ["s3://b/o", 0, 24, 7]"#,
            r#""temp/0.0": ["s3://b/o", 1.5, 24]"#,
            r#""temp/0.0": ["s3://b/o", 0]"#,
            r#""temp/0.0": [7, 0, 24]"#,
            r#""temp/0.0": 42"#,
        ] {
            let err = KerchunkRefs::parse(&document(body)).unwrap_err();
            assert!(
                matches!(&err, FetchPlanError::BadReference { key, .. } if key == "temp/0.0"),
                "{body} gave {err:?}"
            );
        }
    }

    /// A zero length has no `Range` header and an end past `u64::MAX` has no
    /// server offset. Both are refused at parse time, naming the key, so a host
    /// never reads a missing header as "fetch the whole object" and nothing
    /// overflows in `http_range_header` (#1344).
    #[test]
    fn a_reference_with_no_fetchable_range_is_refused() {
        for (body, why) in [
            (r#""a/0.0": ["s3://b/o", 10, 0]"#, "zero"),
            (r#""a/0.0": ["s3://b/o", "10", "0"]"#, "zero"),
            (
                r#""a/0.0": ["s3://b/o", 18446744073709551615, 2]"#,
                "64 bits",
            ),
            (
                r#""a/0.0": ["s3://b/o", 1, 18446744073709551615]"#,
                "64 bits",
            ),
        ] {
            let err = KerchunkRefs::parse(&document(body)).unwrap_err();
            assert!(
                matches!(&err, FetchPlanError::BadReference { key, detail }
                    if key == "a/0.0" && detail.contains(why)),
                "{body} gave {err:?}"
            );
        }
        // The edge that fits: the last byte of the address space.
        let refs = KerchunkRefs::parse(&document(
            r#""a/0.0": ["s3://b/o", 18446744073709551614, 1]"#,
        ))
        .unwrap();
        assert!(
            refs.range_of("a/0.0")
                .unwrap()
                .range
                .http_range_header()
                .is_ok()
        );
    }

    /// The seam this type exists for, without a store: metadata in, a chunk
    /// key spelled by the array's own edition, a range out.
    #[test]
    fn an_array_index_becomes_the_range_holding_that_chunk() {
        let refs = KerchunkRefs::parse(&document(
            r#""temp/0.0": ["s3://b/o", 0, 24],
               "temp/0.1": ["s3://b/o", 40, 24],
               "temp/1.0": ["s3://b/o", 80, 24],
               "temp/1.1": ["s3://b/o", 120, 24]"#,
        ))
        .unwrap();

        assert_eq!(refs.arrays(), vec!["temp".to_string()]);
        let meta = refs.array("temp").unwrap();

        let item = refs.chunk_at("temp", &meta, &[1, 0]).unwrap().unwrap();
        assert_eq!(
            item.range,
            PlanRange::Exact {
                offset: 80,
                length: 24
            }
        );
        assert_eq!(
            item.address,
            Address::Chunk {
                array: "temp".into(),
                index: vec![1, 0]
            }
        );

        // The region walk goes through the same spelling, and asks for exactly
        // the chunks the region touches.
        let plan = refs.chunks_covering("temp", &meta, &[0..4, 0..3]).unwrap();
        assert_eq!(plan.len(), 2);
        assert_eq!(plan[0].range.offset(), 0);
        assert_eq!(plan[1].range.offset(), 80);

        // An unaddressed chunk is a sparse array's fill value, not an error.
        let sparse = KerchunkRefs::parse(&document(r#""temp/0.0": ["s3://b/o", 0, 24]"#)).unwrap();
        assert!(sparse.chunk_at("temp", &meta, &[1, 1]).unwrap().is_none());

        // An index off the grid is a caller error and is refused.
        assert!(refs.chunk_at("temp", &meta, &[2, 0]).is_err());
    }

    /// As a manifest, every ranged entry is in the plan and named by the chunk
    /// it is, in row-major order: the document's key order would put `0.10`
    /// and `0.11` before `0.2`. A ranged entry that is no chunk of the array
    /// is kept, by key, after the chunks.
    #[test]
    fn as_a_manifest_every_chunk_is_named_in_row_major_order() {
        let zarray = r#"{\"zarr_format\":2,\"shape\":[1,12],\"chunks\":[1,1],\"dtype\":\"<f4\"}"#;
        let chunks: String = (0..12)
            .map(|i| format!(r#", "t/0.{i}": ["s3://b/o", {}, 4]"#, i * 4))
            .collect();
        let doc = format!(
            r#"{{"version": 1, "refs": {{"t/.zarray": "{zarray}"{chunks},
                "t/.zattrs": ["s3://b/attrs", 0, 9]}}}}"#
        );
        let refs = KerchunkRefs::parse(&doc).unwrap();
        let items = refs.items();
        assert_eq!(items.len(), 13);
        for (i, item) in items[..12].iter().enumerate() {
            assert_eq!(
                item.address,
                Address::Chunk {
                    array: "t".into(),
                    index: vec![0, i as u64]
                }
            );
            assert_eq!(item.range.offset(), i as u64 * 4);
        }
        assert_eq!(
            items[12].address,
            Address::Key {
                key: "t/.zattrs".into()
            }
        );
        // Chunks are not messages, so there are no siblings to collapse.
        assert_eq!(refs.messages(), items);
    }

    /// A chunk of a nested array belongs to that array and not to the group
    /// above it, which is itself an array here. Only a document with no root,
    /// which no walk reads, lists an array under an array: a walk does not
    /// descend into one, and consolidated metadata that lists one has it
    /// ignored (#2380, #2469).
    #[test]
    fn a_chunk_belongs_to_the_longest_array_name_it_sits_under() {
        let one = r#"{\"zarr_format\":2,\"shape\":[2],\"chunks\":[1],\"dtype\":\"<f4\"}"#;
        let doc = format!(
            r#"{{"version": 1, "refs": {{
                "a/.zarray": "{one}", "a/g/.zarray": "{one}", "a/g/t/.zarray": "{one}",
                "a/0": ["s3://b/o", 0, 4], "a/g/1": ["s3://b/o", 4, 4],
                "a/g/t/0": ["s3://b/o", 8, 4]
            }}}}"#
        );
        let refs = KerchunkRefs::parse(&doc).unwrap();
        assert_eq!(refs.arrays(), ["a", "a/g", "a/g/t"]);
        let addresses: Vec<Address> = refs.items().into_iter().map(|item| item.address).collect();
        let chunk = |array: &str, i: u64| Address::Chunk {
            array: array.into(),
            index: vec![i],
        };
        assert_eq!(
            addresses,
            vec![chunk("a", 0), chunk("a/g", 1), chunk("a/g/t", 0)]
        );

        // Under a `.zmetadata` that lists them, the root array is the only
        // one, to both readers, and the keys under it are no chunks of it.
        let doc = format!(
            r#"{{"version": 1, "refs": {{
                ".zmetadata": "{{\"zarr_consolidated_format\":1,\"metadata\":{{\".zarray\":{one},\"g/.zarray\":{one},\"g/t/.zarray\":{one}}}}}",
                ".zarray": "{one}", "g/.zarray": "{one}", "g/t/.zarray": "{one}",
                "0": ["s3://b/o", 0, 4], "g/1": ["s3://b/o", 4, 4], "g/t/0": ["s3://b/o", 8, 4]
            }}}}"#
        );
        let refs = KerchunkRefs::parse(&doc).unwrap();
        let store =
            fieldglass_zarr::ZarrStore::open(crate::KerchunkObjects::<Vec<u8>>::new(refs.clone()))
                .unwrap();
        assert_eq!(
            fieldglass_zarr::ArraySource::group(&store)
                .arrays_qualified()
                .len(),
            1
        );
        assert_eq!(refs.arrays(), [""]);
        assert_eq!(
            refs.findings(),
            fieldglass_zarr::ArraySource::findings(&store)
        );
        let addresses: Vec<Address> = refs.items().into_iter().map(|item| item.address).collect();
        let key = |key: &str| Address::Key { key: key.into() };
        assert_eq!(addresses, vec![chunk("", 0), key("g/1"), key("g/t/0")]);
    }

    /// An inline `zarr.json` or `.zarray` that states no `zarr_format` is read
    /// as the edition its key fixes, as a store over the same objects reads
    /// it, and `findings` names the repair (#2338). One that states it is no
    /// repair.
    #[test]
    fn an_inline_document_with_no_version_is_its_keys_edition() {
        let v3 = r#"{\"node_type\":\"array\",\"shape\":[4],\"data_type\":\"float32\",\"chunk_grid\":{\"name\":\"regular\",\"configuration\":{\"chunk_shape\":[2]}},\"codecs\":[]}"#;
        let v2 = r#"{\"shape\":[4],\"chunks\":[2],\"dtype\":\"<f4\"}"#;
        let ok = r#"{\"zarr_format\":2,\"shape\":[4],\"chunks\":[2],\"dtype\":\"<f4\"}"#;
        let doc = format!(
            r#"{{"version": 1, "refs": {{"a/zarr.json": "{v3}", "b/.zarray": "{v2}",
                "c/.zarray": "{ok}"}}}}"#
        );
        let refs = KerchunkRefs::parse(&doc).unwrap();
        assert_eq!(refs.arrays(), ["a", "b", "c"]);
        assert_eq!(refs.array("a").unwrap().zarr_format(), 3);
        assert_eq!(refs.array("b").unwrap().zarr_format(), 2);
        let findings = refs.findings();
        let found: Vec<_> = findings
            .iter()
            .map(|f| (f.rule().id(), f.object(), f.used()))
            .collect();
        assert_eq!(
            found,
            [
                ("zarr.metadata.zarr-format", Some("a/zarr.json"), Some("3")),
                ("zarr.metadata.zarr-format", Some("b/.zarray"), Some("2")),
            ]
        );

        // One that states the other edition is held to its key, as the walk
        // holds it, and not listed as an array (#2370).
        let doc = format!(
            r#"{{"version": 1, "refs": {{"d/.zarray": "{v3_stated}", "e/zarr.json": "{ok}"}}}}"#,
            v3_stated = v3.replacen('{', r#"{\"zarr_format\":3,"#, 1)
        );
        let refs = KerchunkRefs::parse(&doc).unwrap();
        assert!(refs.arrays().is_empty(), "{:?}", refs.arrays());
        for (name, refusal) in [
            ("d", "this .zarray states zarr_format 3, not 2"),
            ("e", "this zarr.json states zarr_format 2, not 3"),
        ] {
            let err = refs.array(name).expect_err(name);
            assert!(err.to_string().contains(refusal), "{name}: {err}");
        }
        assert!(refs.findings().is_empty());

        // Past the cap the rest are counted, not listed.
        let many: Vec<String> = (0..fieldglass_core::FINDINGS_PER_RULE + 5)
            .map(|i| format!(r#""a{i}/.zarray": "{v2}""#))
            .collect();
        let doc = format!(r#"{{"version": 1, "refs": {{{}}}}}"#, many.join(","));
        let findings = KerchunkRefs::parse(&doc).unwrap().findings();
        assert_eq!(findings.len(), fieldglass_core::FINDINGS_PER_RULE);
        assert_eq!(findings.last().unwrap().unlisted(), 5);
        assert!(
            findings[..findings.len() - 1]
                .iter()
                .all(|f| f.unlisted() == 0)
        );
    }

    /// A v3 array spells its chunks `c/1/0` with the default encoding, and the
    /// plan reads those back to indices too. A key spelled like a chunk but off
    /// the grid is not one, and stays a key.
    #[test]
    fn a_v3_arrays_chunk_keys_read_back_to_indices() {
        let zarr_json = r#"{\"zarr_format\":3,\"node_type\":\"array\",\"shape\":[4,6],\"data_type\":\"float32\",\"chunk_grid\":{\"name\":\"regular\",\"configuration\":{\"chunk_shape\":[2,3]}},\"chunk_key_encoding\":{\"name\":\"default\",\"configuration\":{\"separator\":\"/\"}},\"fill_value\":0.0,\"codecs\":[{\"name\":\"bytes\",\"configuration\":{\"endian\":\"little\"}}]}"#;
        let doc = format!(
            r#"{{"version": 1, "refs": {{"v/zarr.json": "{zarr_json}",
                "v/c/1/0": ["s3://b/o", 24, 24], "v/c/0/1": ["s3://b/o", 0, 24],
                "v/c/9/9": ["s3://b/o", 48, 24]}}}}"#
        );
        let refs = KerchunkRefs::parse(&doc).unwrap();
        let addresses: Vec<Address> = refs.items().into_iter().map(|i| i.address).collect();
        assert_eq!(
            addresses,
            vec![
                Address::Chunk {
                    array: "v".into(),
                    index: vec![0, 1]
                },
                Address::Chunk {
                    array: "v".into(),
                    index: vec![1, 0]
                },
                Address::Key {
                    key: "v/c/9/9".into()
                },
            ]
        );
    }

    /// A base64 value decodes to bytes, and a corrupt one is refused rather
    /// than truncated into plausible data.
    #[test]
    fn base64_values_decode_strictly() {
        // The decoder's own edge cases are `fieldglass_zarr::base64`'s tests;
        // what is checked here is that a reference document goes through it.
        let refs = KerchunkRefs::parse(&document(r#""temp/0.0": "base64:aGVsbG8=""#)).unwrap();
        assert_eq!(refs.inline("temp/0.0").unwrap(), b"hello");

        let bad = KerchunkRefs::parse(&document(r#""temp/0.0": "base64:!!!!""#)).unwrap_err();
        assert!(matches!(bad, FetchPlanError::BadReference { key, .. } if key == "temp/0.0"));
    }

    /// A metadata key whose inline bytes are not UTF-8 is named in double
    /// quotes, as the other store-key messages are (#1648).
    #[test]
    fn inline_metadata_that_is_not_utf8_names_its_key_in_double_quotes() {
        // `base64:/w==` is the single byte 0xFF.
        let body = r#""bad/.zarray": "base64:/w==""#;
        let refs = KerchunkRefs::parse(&document(body)).unwrap();
        let err = refs.array("bad").unwrap_err();
        assert!(err.to_string().contains("\"bad/.zarray\": "), "{err}");
    }

    /// The root array of a store has no name, and asking for one that is not
    /// there says so rather than answering an empty plan.
    #[test]
    fn the_unnamed_root_array_is_addressable() {
        let doc = format!(
            r#"{{"version": 1, "refs": {{".zarray": "{ZARRAY}", "0.0": ["s3://b/o", 0, 24]}}}}"#
        );
        let refs = KerchunkRefs::parse(&doc).unwrap();
        assert_eq!(refs.arrays(), vec![String::new()]);

        let meta = refs.array("").unwrap();
        let item = refs.chunk_at("", &meta, &[0, 0]).unwrap().unwrap();
        assert_eq!(item.range.offset(), 0);

        assert!(matches!(
            refs.array("nope").unwrap_err(),
            FetchPlanError::NoSuchArray { name } if name == "nope"
        ));
    }
}
