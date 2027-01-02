//! A reference document read as a store, through `ZarrStore` (#705, ADR-0010).
//!
//! `kerchunk_seam.rs` proves the halves meet: a range this crate plans holds a
//! chunk the decoder can turn into numbers. This proves the claim ADR-0010
//! actually makes — that a kerchunk document **is** an `ObjectSource`, so the
//! store walker reads an archive described by one **with no reader change**.
//! Nothing in `fieldglass-zarr` knows what a reference document is.
//!
//! The object is the same `temp.bin` the seam test uses: the store's four chunks
//! laid end to end with seven bytes of `0xa5` between them, because a real
//! reference document points into a file that was never a Zarr store. The gaps
//! are what make the stated offsets the only way to be right, and `0xa5` filler
//! means an off-by-one range fails to decode rather than yielding plausible
//! numbers.
//!
//! The oracle is the array the fixtures were written from, stated here rather
//! than read back through a second Zarr store: two stores sharing this crate's
//! decoder would agree with each other while both being wrong.

use fieldglass_core::FINDINGS_PER_RULE;
use fieldglass_core::FieldglassError;
use fieldglass_core::bytes::{ByteRange, ObjectSource};
use fieldglass_core::testing::{OneRange, Recording};
use fieldglass_fetchplan::{FetchPlanError, Finding, KerchunkObjects, KerchunkRefs, ReaderAction};
use fieldglass_zarr::{ArraySource, ZarrStore};

const URL: &str = "s3://example-bucket/temp.bin";

fn fixture(name: &str) -> Vec<u8> {
    let path = format!("tests/fixtures/zarr/{name}");
    std::fs::read(&path).unwrap_or_else(|e| panic!("reading {path}: {e}"))
}

fn refs() -> KerchunkRefs {
    let text = String::from_utf8(fixture("kerchunk_refs.json")).expect("the document is UTF-8");
    KerchunkRefs::parse(&text).expect("the document parses")
}

/// The array the fixtures were written from: `arange(24) * 0.5`, as 4x6.
///
/// A ramp of halves is exact in float32 and every value is distinct, so a chunk
/// read from the wrong offset is a wrong number and not a plausible one.
fn source_value(row: u64, column: u64) -> f64 {
    (row * 6 + column) as f64 * 0.5
}

/// The whole array, read through `ZarrStore` over a reference document.
#[test]
fn a_reference_document_reads_as_a_store() {
    let mut objects = KerchunkObjects::new(refs());
    // The document says which objects it needs before anything is fetched, which
    // is the property that lets a host fetch ahead.
    assert_eq!(objects.urls(), vec![URL.to_string()]);
    objects.insert(URL, fixture("temp.bin"));

    let store = ZarrStore::open(objects).expect("a reference document is a store");
    let source: &dyn ArraySource = &store;
    assert_eq!(
        source
            .group()
            .arrays_qualified()
            .into_iter()
            .map(|(name, _)| name)
            .collect::<Vec<_>>(),
        vec!["temp".to_string()],
        "the walker found the array through the document's inline metadata"
    );
    // The dimension names came from the inlined `.zattrs`, so the CF layer read
    // the document too and not only the chunks.
    let array = source.array("temp").expect("listed");
    assert_eq!(array.dimensions, vec!["y".to_string(), "x".to_string()]);
    assert!(store.left_out().is_empty(), "{:?}", store.left_out());

    let values = source
        .read_region("temp", &[0..4, 0..6])
        .expect("every chunk is addressed");
    let expected: Vec<Option<f64>> = (0..4)
        .flat_map(|row| (0..6).map(move |column| Some(source_value(row, column))))
        .collect();
    assert_eq!(values, expected, "the whole array, across all four chunks");
}

/// A region inside one chunk reads that chunk and no other.
///
/// The point of a reference document over a transport: a twenty-four-byte slice
/// of a multi-gigabyte archive costs the chunks it covers and nothing else.
#[test]
fn a_region_reads_only_the_chunks_it_covers() {
    let mut objects = KerchunkObjects::new(refs());
    let recording = Recording::new(fixture("temp.bin"));
    objects.insert(URL, &recording);

    let store = ZarrStore::open(&objects).expect("opens");
    recording.clear();

    // Chunks are 2x3, so rows 0..2 and columns 0..3 is chunk (0, 0) alone.
    let values = (&store as &dyn ArraySource)
        .read_region("temp", &[0..2, 0..3])
        .expect("one chunk");
    assert_eq!(
        values,
        (0..2)
            .flat_map(|row| (0..3).map(move |column| Some(source_value(row, column))))
            .collect::<Vec<_>>()
    );

    // One range, and it is the one the document states for that chunk: offset 0,
    // 33 bytes. Not the whole object, and not the three chunks beside it.
    assert_eq!(recording.reads(), [ByteRange::new(0, 33)]);
    assert_eq!(recording.prefetches(), [[ByteRange::new(0, 33)]]);
}

/// A chunk whose object the host did not bring is an error naming the range,
/// never a silent empty object.
///
/// The acceptance criterion, and the reason it matters: `ObjectSource::get`
/// answers `None` for an absent key because a sparse array's missing chunk is
/// its fill value. A *present* key the host failed to fetch is the opposite
/// case, and answering `None` there would put fill values on a screen and call
/// them data.
#[test]
fn an_unfetched_object_is_an_error_not_an_absent_chunk() {
    // No object is ever inserted, so the parameter is named rather than inferred.
    let objects: KerchunkObjects<Vec<u8>> = KerchunkObjects::new(refs());

    // The metadata is inline, so the store still opens with no object at all.
    let store = ZarrStore::open(&objects).expect("the structure is in the document");
    let err = (&store as &dyn ArraySource)
        .read_region("temp", &[0..2, 0..3])
        .expect_err("no object was given");
    let message = err.to_string();
    assert!(
        message.contains(URL),
        "the error must name the object: {message}"
    );
    assert!(
        message.contains("bytes=0-32") || message.contains("insert"),
        "and the range, or how to supply it: {message}"
    );

    // And directly through the seam, so the claim does not depend on the walker.
    // The host left out a source, so it is the caller's request that is
    // refused, not a damaged document (#2667).
    let err = objects.get("temp/0.0").expect_err("no object was given");
    assert!(
        matches!(err.kind(), FieldglassError::InvalidRequest { .. }),
        "{err:?}"
    );
    assert!(err.to_string().starts_with("invalid request: "), "{err}");
    // An absent key is still absent, not an error: the two cases stay distinct.
    assert!(
        objects
            .get("temp/9.9")
            .expect("absent, not broken")
            .is_none()
    );
    // Inline keys answer with no object.
    assert!(objects.get("temp/.zarray").expect("inline").is_some());
}

/// A host that fetched only one chunk's range reads that chunk and refuses the
/// others, rather than reading whatever happens to be at the offset.
#[test]
fn a_host_holding_one_range_reads_that_chunk_and_refuses_the_rest() {
    let mut objects = KerchunkObjects::new(refs());
    // `OneRange` reports the whole object's size and serves only what was
    // fetched, which is exactly what a host holding one HTTP range has.
    let held = ByteRange::new(0, 33);
    objects.insert(URL, OneRange::new(fixture("temp.bin"), held));

    let store = ZarrStore::open(&objects).expect("opens");
    let source: &dyn ArraySource = &store;

    assert_eq!(
        source.read_region("temp", &[0..2, 0..3]).expect("held"),
        (0..2)
            .flat_map(|row| (0..3).map(move |column| Some(source_value(row, column))))
            .collect::<Vec<_>>()
    );
    // Chunk (0, 1) is at offset 40, which was never fetched.
    let err = source
        .read_region("temp", &[0..2, 3..6])
        .expect_err("that range was never fetched");
    assert!(
        err.to_string().contains("never fetched"),
        "unexpected error: {err}"
    );
}

/// `prefetch` reports the ranges the document already plans, grouped per object.
///
/// This is what makes a reference document worth having over a transport: every
/// byte a read wants is known before any of it is asked for, so a remote source
/// issues one batch instead of one request per chunk.
#[test]
fn prefetch_states_the_ranges_the_document_plans() {
    let mut objects = KerchunkObjects::new(refs());
    let recording = Recording::new(fixture("temp.bin"));
    objects.insert(URL, &recording);

    objects
        .prefetch(&["temp/0.0", "temp/1.1", "temp/.zarray", "temp/9.9"])
        .expect("advisory");

    // One batch, holding the two ranged keys' ranges and nothing for the inline
    // document or the absent chunk.
    assert_eq!(
        recording.prefetches(),
        [[ByteRange::new(0, 33), ByteRange::new(120, 33)]],
        "one batch, the planned ranges, in document order"
    );
    assert!(
        recording.reads().is_empty(),
        "prefetch resolves; it does not read"
    );
}

/// A v2 `.zarray`, stating 2.
const V2_ARRAY: &str = r#"{"zarr_format":2,"shape":[4],"chunks":[2],"dtype":"<f4","compressor":null,"fill_value":null,"filters":null,"order":"C"}"#;
/// A v3 array `zarr.json`, stating 3.
const V3_ARRAY: &str = r#"{"zarr_format":3,"node_type":"array","shape":[4],"data_type":"float32","chunk_grid":{"name":"regular","configuration":{"chunk_shape":[2]}},"chunk_key_encoding":{"name":"default"},"fill_value":0,"codecs":[{"name":"bytes","configuration":{"endian":"little"}}]}"#;
const V2_ROOT: (&str, &str) = (".zgroup", r#"{"zarr_format":2}"#);
const V3_ROOT: (&str, &str) = ("zarr.json", r#"{"zarr_format":3,"node_type":"group"}"#);

/// A reference document whose inline entries are `documents`.
fn inline_refs(documents: &[(&str, &str)]) -> KerchunkRefs {
    let refs: serde_json::Map<String, serde_json::Value> = documents
        .iter()
        .map(|(key, body)| ((*key).to_string(), (*body).into()))
        .collect();
    let doc = serde_json::json!({ "version": 1, "refs": refs });
    KerchunkRefs::parse(&doc.to_string()).expect("the document parses")
}

/// What one reader makes of a store: the arrays it lists, with the edition
/// each was read as; the arrays it refuses, with why; and its findings,
/// whole, so the readers' actions, words and fields are compared.
#[derive(Debug, PartialEq)]
struct Reading {
    arrays: Vec<(String, u8)>,
    refused: Vec<(String, String)>,
    findings: Vec<Finding>,
}

/// Each finding as `(rule, object)`.
fn ids(findings: &[Finding]) -> Vec<(String, String)> {
    findings
        .iter()
        .map(|f| (f.rule().id().to_string(), about(f)))
        .collect()
}

/// What a finding is about: its object, and for a path in a v3 root's
/// `consolidated_metadata`, whose object is the root's `zarr.json`, the path
/// as its message names it too, `zarr.json: //v` (#2511). So too for a key
/// of a v2 `.zmetadata`, which is the object, `.zmetadata: t/.zarray`
/// (#2577).
fn about(finding: &Finding) -> String {
    let object = finding.object().unwrap_or_default();
    let path = [
        "consolidated_metadata entry \"",
        "consolidated_metadata key \"",
        "the metadata entry \"",
        ".zmetadata key \"",
    ]
    .iter()
    .find_map(|lead| finding.message().split_once(lead))
    .and_then(|(_, rest)| rest.split_once('"'));
    match path {
        Some((path, _)) => format!("{object}: {path}"),
        None => object.to_string(),
    }
}

/// `refs` read as `KerchunkRefs` does: each array-document name `array`
/// reads or refuses.
fn as_refs(refs: &KerchunkRefs, names: &[&str]) -> Reading {
    let arrays = refs
        .arrays()
        .into_iter()
        .map(|name| {
            let format = refs.array(&name).unwrap().zarr_format();
            (name, format)
        })
        .collect();
    let refused = names
        .iter()
        .filter_map(|name| match refs.array(name) {
            Ok(_) | Err(FetchPlanError::NoSuchArray { .. }) => None,
            Err(e) => Some(((*name).to_string(), e.to_string())),
        })
        .collect();
    let findings = refs.findings();
    Reading {
        arrays,
        refused,
        findings,
    }
}

/// `refs` read as a `ZarrStore` over the same objects does.
fn as_store(refs: KerchunkRefs) -> Reading {
    let store = ZarrStore::open(KerchunkObjects::<Vec<u8>>::new(refs)).expect("the store opens");
    let source: &dyn ArraySource = &store;
    let arrays = source
        .group()
        .arrays_qualified()
        .into_iter()
        .map(|(name, _)| {
            // v3's default chunk key encoding spells chunk 0 `c/0`, v2's `0`.
            let keys = store
                .chunk_keys(&name, std::slice::from_ref(&(0..1)))
                .expect("listed");
            let format = if keys[0].1.ends_with("c/0") { 3 } else { 2 };
            (name, format)
        })
        .collect();
    let refused = source
        .left_out()
        .into_iter()
        .map(|left| (left.name, left.reason))
        .collect();
    let findings = source.findings();
    Reading {
        arrays,
        refused,
        findings,
    }
}

/// A v3 array read from the root's `consolidated_metadata` is refused as its
/// entry, by both readers and in the same words: the store holds no `zarr.json`
/// of its own for it (#2579).
#[test]
fn both_readers_refuse_a_consolidated_entry_as_the_entry() {
    let other = V3_ARRAY.replace(r#""zarr_format":3"#, r#""zarr_format":2"#);
    let untyped = V3_ARRAY.replace(r#""node_type":"array","#, "");
    let unstated = V3_ARRAY.replace("data_type", "kind");
    for (entry, words) in [
        (&other, "this entry states zarr_format 2, not 3"),
        (
            &untyped,
            "its entry in the root's consolidated_metadata describes an array but states no \
             node_type, so it is read as a group",
        ),
        (&unstated, "this entry states no `data_type`"),
    ] {
        let root = format!(
            r#"{{"zarr_format":3,"node_type":"group","consolidated_metadata":{{"kind":"inline","must_understand":false,"metadata":{{"t":{entry}}}}}}}"#
        );
        let refs = inline_refs(&[("zarr.json", &root)]);
        let (refs, store) = (as_refs(&refs, &["t"]), as_store(refs));
        assert_eq!(store.refused.len(), 1, "{store:?}");
        assert!(store.refused[0].1.ends_with(words), "{store:?}");
        assert!(refs.refused[0].1.ends_with(words), "{refs:?}");
        assert_eq!(refs.findings, store.findings, "{words}");
    }

    // A root array is no entry: its own document holds the consolidated
    // metadata.
    let root = V3_ARRAY.replace(
        r#""data_type""#,
        r#""consolidated_metadata":{"kind":"inline","must_understand":false,"metadata":{}},"kind""#,
    );
    let refs = inline_refs(&[("zarr.json", &root)]);
    let (refs, store) = (as_refs(&refs, &[""]), as_store(refs));
    let words = "Zarr v3 zarr.json states no `data_type`";
    assert!(refs.refused[0].1.ends_with(words), "{refs:?}");
    assert!(store.refused[0].1.ends_with(words), "{store:?}");

    // A group asked for as an array.
    let root = r#"{"zarr_format":3,"node_type":"group","consolidated_metadata":{"kind":"inline","must_understand":false,"metadata":{"g":{"zarr_format":3,"node_type":"group"}}}}"#;
    let refs = as_refs(&inline_refs(&[("zarr.json", root)]), &["g"]);
    assert!(
        refs.refused[0]
            .1
            .ends_with("this entry describes a group, not an array"),
        "{refs:?}"
    );
}

/// `KerchunkRefs` and a `ZarrStore` over the same reference document agree
/// on which arrays there are and which edition each is (#2370). Both pick
/// an array's document by the root's edition, `zarr.json` under a v3 root
/// and `.zarray` under a v2 one, and hold it to that edition. A document
/// at odds with its file name, or a v3 array that states no `node_type`,
/// is refused by both with the same words. A repair made to a document that
/// is then refused is a finding of both, and nothing under an array is an
/// array to either (#2380). Consolidated metadata that lists one has it
/// ignored by both, with the same finding (#2469 note 2).
#[test]
fn both_readers_agree_on_each_arrays_document() {
    let no_node_type = V3_ARRAY.replace(r#""node_type":"array","#, "");
    let both = |documents: &[(&str, &str)]| {
        let refs = inline_refs(documents);
        (as_refs(&refs, &["t"]), as_store(refs))
    };
    let listed = |format| vec![("t".to_string(), format)];

    // A v3 root reads `zarr.json`, whatever a `.zarray` beside it says.
    for zarray in [V3_ARRAY, V2_ARRAY] {
        let (refs, store) = both(&[V3_ROOT, ("t/.zarray", zarray), ("t/zarr.json", V3_ARRAY)]);
        assert_eq!(refs.arrays, listed(3), "{zarray}");
        assert_eq!(store.arrays, listed(3), "{zarray}");
        assert!(
            refs.refused.is_empty() && refs.findings.is_empty(),
            "{refs:?}"
        );
    }
    // A v2 root reads `.zarray`, and a lone `zarr.json` is no array of it.
    let (refs, store) = both(&[V2_ROOT, ("t/zarr.json", V3_ARRAY)]);
    assert!(
        refs.arrays.is_empty() && store.arrays.is_empty(),
        "{refs:?} {store:?}"
    );
    let (refs, store) = both(&[V2_ROOT, ("t/.zarray", V2_ARRAY), ("t/zarr.json", V3_ARRAY)]);
    assert_eq!((refs.arrays, store.arrays), (listed(2), listed(2)));

    // A `.zarray` that states 3 is at odds with its file name: refused by
    // both, in the same words.
    let (refs, store) = both(&[V2_ROOT, ("t/.zarray", V3_ARRAY)]);
    let refusal = "this .zarray states zarr_format 3, not 2";
    assert!(refs.arrays.is_empty() && store.arrays.is_empty());
    assert!(refs.refused[0].1.contains(refusal), "{refs:?}");
    assert!(store.refused[0].1.contains(refusal), "{store:?}");

    // A v3 array with no `node_type`: the walk reads the node as a group,
    // so neither lists it. Both name it, with the walk's words and a
    // finding of the rule it breaks.
    let (refs, store) = both(&[V3_ROOT, ("t/zarr.json", &no_node_type)]);
    assert!(
        refs.arrays.is_empty() && store.arrays.is_empty(),
        "{refs:?} {store:?}"
    );
    let words =
        "its zarr.json describes an array but states no node_type, so it is read as a group";
    assert_eq!(store.refused, [("t".to_string(), words.to_string())]);
    assert!(refs.refused[0].1.contains(words), "{refs:?}");
    let finding = vec![(
        "zarr.metadata.node-type".to_string(),
        "t/zarr.json".to_string(),
    )];
    assert_eq!(refs.findings, store.findings);
    assert_eq!(ids(&refs.findings), finding);
    let f = &refs.findings[0];
    assert_eq!(f.action(), ReaderAction::Repaired);
    assert_eq!(
        (f.expected(), f.used(), f.found()),
        (Some("array or group"), Some("group"), None)
    );
    assert_eq!(
        f.message(),
        "\"t/zarr.json\" states no node_type; read as a group"
    );

    // So for a `node_type` v3 does not have, and for a node with no array
    // keys, which is a group to the walk and no array to either.
    for document in [
        no_node_type.replace(r#""shape""#, r#""node_type":"table","shape""#),
        no_node_type.replace(r#""shape""#, r#""node_type":5,"shape""#),
        r#"{"zarr_format":3}"#.to_string(),
        r#"{"zarr_format":3,"node_type":"table"}"#.to_string(),
        "{}".to_string(),
        // A version neither reads: no word about its `node_type`.
        r#"{"zarr_format":4,"shape":[4]}"#.to_string(),
    ] {
        let (refs, store) = both(&[V3_ROOT, ("t/zarr.json", &document)]);
        assert!(
            refs.arrays.is_empty() && store.arrays.is_empty(),
            "{document}"
        );
        assert_eq!(refs.findings, store.findings, "{document}");
        assert!(!refs.findings.is_empty(), "{document}");
    }

    // The same array stating no `zarr_format` either: the repair made before
    // the refusal is still a finding, ahead of the refusal's (#2380).
    let repair = |object: &str| ("zarr.metadata.zarr-format".to_string(), object.to_string());
    let neither = no_node_type.replace(r#""zarr_format":3,"#, "");
    let (refs, store) = both(&[V3_ROOT, ("t/zarr.json", &neither)]);
    let findings = vec![repair("t/zarr.json"), finding[0].clone()];
    assert_eq!(refs.findings, store.findings);
    assert_eq!(ids(&refs.findings), findings);

    // Likewise for a refusal that cites no rule, under either edition, and
    // for a group's document, which is no array to either reader.
    let shapeless = |array: &str| {
        array
            .replace(r#""shape":[4]"#, r#""shape":"four""#)
            .replace(r#""zarr_format":2,"#, "")
            .replace(r#""zarr_format":3,"#, "")
    };
    for (root, key, document) in [
        (V2_ROOT, "t/.zarray", shapeless(V2_ARRAY)),
        (V3_ROOT, "t/zarr.json", shapeless(V3_ARRAY)),
        (
            V3_ROOT,
            "t/zarr.json",
            r#"{"node_type":"group"}"#.to_string(),
        ),
    ] {
        let (refs, store) = both(&[root, (key, &document)]);
        assert!(
            refs.arrays.is_empty() && store.arrays.is_empty(),
            "{refs:?} {store:?}"
        );
        assert_eq!(refs.findings, store.findings, "{document}");
        assert_eq!(ids(&refs.findings), [repair(key)], "{document}");
    }

    // A root array has no children: a `t` under it is not an array, and its
    // document is not read, so it is no finding and no refusal (#2380).
    let child_v2 = V2_ARRAY.replace(r#""zarr_format":2,"#, "");
    let child_v3 = V3_ARRAY.replace(r#""zarr_format":3,"#, "");
    let root_only = |format| vec![(String::new(), format)];
    for (documents, format) in [
        ([(".zarray", V2_ARRAY), ("t/.zarray", child_v2.as_str())], 2),
        ([("zarr.json", V3_ARRAY), ("t/zarr.json", &child_v3)], 3),
    ] {
        let refs = inline_refs(&documents);
        assert!(matches!(
            refs.array("t"),
            Err(FetchPlanError::NoSuchArray { .. })
        ));
        let (refs, store) = both(&documents);
        assert_eq!(refs, store);
        assert_eq!(refs.arrays, root_only(format));
        assert!(refs.findings.is_empty(), "{refs:?}");
    }

    // Nor has any other array, at any depth. `t-u` only shares a prefix.
    let (refs, store) = both(&[
        V2_ROOT,
        ("t/.zarray", V2_ARRAY),
        ("t-u/.zarray", V2_ARRAY),
        ("t/u/.zarray", V2_ARRAY),
        ("t/v/w/.zarray", V2_ARRAY),
    ]);
    assert_eq!(refs, store);
    let names: Vec<&str> = refs.arrays.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["t", "t-u"]);

    // A v3 node that is not typed as an array is a group, and has children.
    let (refs, store) = both(&[
        V3_ROOT,
        ("t/zarr.json", &no_node_type),
        ("t/u/zarr.json", V3_ARRAY),
    ]);
    assert_eq!(refs.arrays, [("t/u".to_string(), 3)]);
    assert_eq!(store.arrays, refs.arrays);

    // Nor is a v2 node with only a `zarr.json`, which v2 does not read.
    let (refs, store) = both(&[
        V2_ROOT,
        ("t/zarr.json", V3_ARRAY),
        ("t/u/.zarray", V2_ARRAY),
    ]);
    assert_eq!(refs.arrays, [("t/u".to_string(), 2)]);
    assert_eq!(store.arrays, refs.arrays);

    // An array has no children in consolidated metadata either: what it
    // lists under an array, a root array included, is ignored by both, with
    // the same finding.
    let below = |object: &str| ("zarr.key.path".to_string(), object.to_string());
    let zmetadata = format!(
        r#"{{"zarr_consolidated_format":1,"metadata":{{".zarray":{V2_ARRAY},"t/.zarray":{V2_ARRAY}}}}}"#
    );
    let (refs, store) = both(&[
        (".zmetadata", &zmetadata),
        (".zarray", V2_ARRAY),
        ("t/.zarray", V2_ARRAY),
    ]);
    assert_eq!(refs, store);
    assert_eq!(refs.arrays, root_only(2));
    assert_eq!(ids(&refs.findings), [below(".zmetadata: t/.zarray")]);
    let consolidated = format!(
        r#"{{"consolidated_metadata":{{"kind":"inline","must_understand":false,"metadata":{{"t":{V3_ARRAY}}}}},{}"#,
        &V3_ARRAY[1..]
    );
    let (refs, store) = both(&[("zarr.json", &consolidated), ("t/zarr.json", V3_ARRAY)]);
    assert_eq!(refs, store);
    assert_eq!(refs.arrays, root_only(3));
    assert_eq!(ids(&refs.findings), [below("zarr.json: t")]);
    // So it is from a group that states no `zarr_format`, and from a root
    // array refused for its version, which is still an array.
    let metadata =
        format!(r#""consolidated_metadata":{{"metadata":{{"t":{V3_ARRAY},"t/u":{V3_ARRAY}}}}}"#);
    let group = format!(r#"{{"node_type":"group",{metadata}}}"#);
    let array = format!(r#"{{"zarr_format":4,"node_type":"array",{metadata}}}"#);
    for (root, arrays, ignored) in [
        (&group, listed(3), vec![below("zarr.json: t/u")]),
        (
            &array,
            vec![],
            vec![below("zarr.json: t"), below("zarr.json: t/u")],
        ),
    ] {
        let (refs, store) = both(&[
            ("zarr.json", root),
            ("t/zarr.json", V3_ARRAY),
            ("t/u/zarr.json", V3_ARRAY),
        ]);
        assert_eq!(refs.arrays, arrays, "{root}");
        assert_eq!(refs.arrays, store.arrays, "{root}");
        assert_eq!(refs.findings, store.findings, "{root}");
        let ids: Vec<_> = ids(&refs.findings)
            .into_iter()
            .filter(|(rule, _)| rule == "zarr.key.path")
            .collect();
        assert_eq!(ids, ignored, "{root}");
    }
    // A root group refused for its version has its consolidated metadata
    // left unread, so the arrays are walked, and stop at an array.
    let refused_root =
        r#"{"zarr_format":4,"node_type":"group","consolidated_metadata":{"metadata":{}}}"#;
    let (refs, store) = both(&[
        ("zarr.json", refused_root),
        ("t/zarr.json", V3_ARRAY),
        ("t/u/zarr.json", V3_ARRAY),
    ]);
    assert_eq!(refs.arrays, listed(3));
    assert_eq!(store.arrays, listed(3));
}

/// With no root document there is no edition to choose by, and no store to
/// open. `.zarray` is tried first, and one that states the other edition
/// gives way to a `zarr.json` beside it (#2370).
#[test]
fn with_no_root_a_document_of_the_other_edition_gives_way() {
    let refs = inline_refs(&[("t/.zarray", V3_ARRAY), ("t/zarr.json", V3_ARRAY)]);
    assert_eq!(refs.arrays(), ["t"]);
    assert_eq!(refs.array("t").unwrap().zarr_format(), 3);
    // Alone, it is refused for its edition.
    let refs = inline_refs(&[("t/.zarray", V3_ARRAY)]);
    let err = refs.array("t").expect_err("held to its key");
    assert!(
        err.to_string()
            .contains("this .zarray states zarr_format 3, not 2"),
        "{err}"
    );
    // And a `.zarray` refused for anything else does not give way.
    let damaged = V2_ARRAY.replace(r#""shape":[4]"#, r#""shape":"four""#);
    let refs = inline_refs(&[("t/.zarray", &damaged), ("t/zarr.json", V3_ARRAY)]);
    assert!(refs.array("t").is_err());
}

/// Where a reference reads a key from (#2375, #2398): a byte range of its
/// URL with the length it gives, or the whole of the URL with none. An
/// inline key and one the document lacks are read from no other object.
#[test]
fn a_reference_says_which_bytes_of_which_object_it_reads() {
    use fieldglass_core::bytes::RangeOrigin;
    let refs = KerchunkRefs::parse(
        r#"{"version": 1, "refs": {
            ".zgroup": "{\"zarr_format\": 2}",
            "t/0": ["s3://b/ranged.bin", 1000, 24],
            "t/1": ["s3://b/whole.bin"]
        }}"#,
    )
    .expect("the document parses");
    // No object is needed: where a key is read from is the document's.
    let objects = KerchunkObjects::<Vec<u8>>::new(refs);
    let ranged = objects.range_origin("t/0").expect("a range of an object");
    assert_eq!(
        ranged,
        RangeOrigin::new("s3://b/ranged.bin", 1000, Some(24))
    );
    assert_eq!(
        (ranged.object(), ranged.offset(), ranged.length()),
        ("s3://b/ranged.bin", 1000, Some(24))
    );
    let whole = objects.range_origin("t/1").expect("the whole of an object");
    assert_eq!(whole, RangeOrigin::whole("s3://b/whole.bin"));
    assert_eq!((whole.offset(), whole.length()), (0, None));
    assert_eq!(objects.range_origin(".zgroup"), None, "inline");
    assert_eq!(objects.range_origin("t/2"), None, "not in the document");
}

/// With no root there is no walk, and only repairs are listed (#2387).
#[test]
fn with_no_root_only_repairs_are_listed() {
    let refs = inline_refs(&[
        ("g/zarr.json", r#"{"node_type":"group","attributes":[]}"#),
        ("h/zarr.json", r#"{"zarr_format":4,"node_type":"group"}"#),
        ("t/.zarray", V2_ARRAY),
        ("t/.zattrs", "[]"),
    ]);
    assert_eq!(
        ids(&refs.findings()),
        [(
            "zarr.metadata.zarr-format".to_string(),
            "g/zarr.json".to_string()
        )]
    );
    // Only the document an array is read from: a `.zgroup` beside a
    // `.zarray`, even one that is not JSON, is not.
    let refs = inline_refs(&[("t/.zarray", "not json"), ("t/.zgroup", "{}")]);
    assert_eq!(ids(&refs.findings()), []);
}

/// Over a reference, a v2 `fill_value` of 0, or -0, read as the
/// `_FillValue` is listed when the reference reads a chunk of the array out
/// of part of another object, whichever chunk that is (#2777, #2785), or
/// holds the array's chunks inline and reads some other key out of part of
/// an object, as kerchunk inlines a short chunk of an HDF5 file. One that
/// only rounds to 0, such as 1e-46, is said once, by the walk (#2663). A
/// whole object, `[url]`, as kerchunk's `single_zarr` refers to a Zarr
/// store's chunks, reads as that store does, and so does an inline chunk
/// of a reference with no range, as `MultiZarrToZarr` writes over those.
/// An array whose chunks the reference does not hold is read as one it
/// holds inline (#2803).
#[test]
fn a_reference_fill_of_zero_is_said_once() {
    // The rules listed for the array `a`, whose chunks are `chunks`, beside
    // the keys `beside`.
    let rules = |fill: &str,
                 chunks: &[(&str, serde_json::Value)],
                 beside: &[(&str, serde_json::Value)]|
     -> Vec<&'static str> {
        let document = V2_ARRAY.replace(r#""fill_value":null"#, &format!(r#""fill_value":{fill}"#));
        let mut refs = serde_json::json!({ V2_ROOT.0: V2_ROOT.1, "a/.zarray": document });
        for (key, value) in chunks {
            refs[format!("a/{key}")] = value.clone();
        }
        for (key, value) in beside {
            refs[*key] = value.clone();
        }
        let doc = serde_json::json!({ "version": 1, "refs": refs });
        as_store(KerchunkRefs::parse(&doc.to_string()).expect("the document parses"))
            .findings
            .iter()
            .map(|f| f.rule().id())
            .collect()
    };
    let ranged = || serde_json::json!(["file.nc", 100, 8]);
    let inline = || serde_json::json!("base64:AAAAAAAAgD8=");
    let whole = || serde_json::json!(["store.zarr/a/0"]);
    // Another array, `b`, whose one chunk is a range of the file.
    let other: [(&str, serde_json::Value); 2] = [
        ("b/.zarray", V2_ARRAY.into()),
        ("b/0", serde_json::json!(["file.nc", 200, 8])),
    ];
    let said = ["zarr.reference.fill-value"];
    let none = Vec::<&str>::new();
    assert_eq!(rules("0", &[("0", ranged())], &[]), said);
    assert_eq!(rules("-0.0", &[("0", ranged())], &[]), said);
    // The first chunk unwritten, as kerchunk leaves out an HDF5 chunk no
    // one wrote, and the second a range (#2785).
    assert_eq!(rules("0", &[("1", ranged())], &[]), said);
    // A range among whole objects is still part of a file.
    assert_eq!(rules("0", &[("0", whole()), ("1", ranged())], &[]), said);
    // Inline, beside a range of the file, as kerchunk inlines a short chunk
    // of an HDF5 dataset, but not with no range in the reference at all.
    assert_eq!(rules("0", &[("0", inline())], &other), said);
    assert_eq!(
        rules("0", &[("0", inline()), ("1", inline())], &other),
        said
    );
    assert_eq!(rules("0", &[("0", inline())], &[]), none);
    // A whole object is a Zarr store's chunk, with or without a range
    // beside it, and so is an inline chunk beside one.
    assert_eq!(rules("0", &[("0", whole())], &[]), none);
    assert_eq!(rules("0", &[("0", whole())], &other), none);
    assert_eq!(rules("0", &[("0", inline()), ("1", whole())], &other), none);
    // No chunk held: only the array's documents, which are inline. Beside
    // a range it is read as all inline, as kerchunk writes no key for an
    // HDF5 chunk no one wrote (#2803).
    assert_eq!(rules("0", &[], &[]), none);
    assert_eq!(rules("0", &[], &other), said);
    assert_eq!(
        rules("1e-46", &[("0", ranged())], &[]),
        ["zarr.metadata.fill-value"]
    );
    assert_eq!(rules("1", &[("0", ranged())], &[]), none);

    // A coordinate is listed too: placement and its axis values keep its
    // zeros (#1305, #2796), but its own read masks them. `a` is one when named after its own
    // dimension.
    let on = |dims: &str| {
        (
            "a/.zattrs",
            serde_json::json!(format!(r#"{{"_ARRAY_DIMENSIONS":{dims}}}"#)),
        )
    };
    assert_eq!(rules("0", &[("0", ranged())], &[on(r#"["a"]"#)]), said);
    assert_eq!(rules("0", &[("0", ranged())], &[on(r#"["t"]"#)]), said);
}

/// A coordinate has a `zarr.reference.fill-value` finding as any array
/// does (#2785): placement and its axis values keep its zeros (#1305,
/// #2796), but its own read masks them. The root's `x` and `g/y` are
/// coordinates, and `g/x` is on the root's `x` (#2751).
#[test]
fn a_reference_fill_of_zero_on_a_coordinate_is_listed() {
    let on_x = r#"{"_ARRAY_DIMENSIONS":["x"]}"#;
    let refs = serde_json::json!({
        V2_ROOT.0: V2_ROOT.1,
        "g/.zgroup": V2_ROOT.1,
        "x/.zarray": V2_ARRAY.replace(r#""fill_value":null"#, r#""fill_value":0"#),
        "x/.zattrs": on_x,
        "x/0": ["file.nc", 100, 8],
        "g/x/.zarray": V2_ARRAY.replace(r#""fill_value":null"#, r#""fill_value":0"#),
        "g/x/.zattrs": on_x,
        "g/x/0": ["file.nc", 200, 8],
        "g/y/.zarray": V2_ARRAY.replace(r#""fill_value":null"#, r#""fill_value":0"#),
        "g/y/.zattrs": r#"{"_ARRAY_DIMENSIONS":["y"]}"#,
        "g/y/0": ["file.nc", 300, 8],
    });
    let doc = serde_json::json!({ "version": 1, "refs": refs });
    let listed: Vec<_> = as_store(KerchunkRefs::parse(&doc.to_string()).expect("parses"))
        .findings
        .iter()
        .map(|f| (f.rule().id(), f.location().variable.clone()))
        .collect();
    let named = |n: &str| ("zarr.reference.fill-value", Some(n.to_string()));
    assert_eq!(listed, [named("g/x"), named("g/y"), named("x")]);
}

/// The documents, under one root, that state no `zarr_format` in `names`.
fn unstated(root: (&str, &str), file: &str, body: &str, names: &[String]) -> Vec<(String, String)> {
    std::iter::once((root.0.to_string(), root.1.to_string()))
        .chain(
            names
                .iter()
                .map(|name| (format!("{name}/{file}"), body.to_string())),
        )
        .collect()
}

/// Both readers' findings for `documents`, which must be the same, in the
/// same order, but for the store's of how an array's `fill_value` is read
/// beside its attributes, which it makes after the walk (#2692, #2777).
fn agreed_findings(documents: &[(String, String)]) -> Vec<Finding> {
    let documents: Vec<(&str, &str)> = documents
        .iter()
        .map(|(key, body)| (key.as_str(), body.as_str()))
        .collect();
    let refs = inline_refs(&documents);
    let found = refs.findings();
    let walked: Vec<Finding> = as_store(refs)
        .findings
        .into_iter()
        .filter(|f| {
            !["zarr.attributes.fill-value", "zarr.reference.fill-value"].contains(&f.rule().id())
        })
        .collect();
    assert_eq!(found, walked);
    found
}

/// The findings of many documents come in the walk's order, a v3 walk's
/// level by level, so both readers keep the same ones past the cap (#2380).
#[test]
fn both_readers_list_many_findings_in_one_order() {
    let names = |names: &[&str]| -> Vec<String> { names.iter().map(|n| (*n).into()).collect() };
    let mixed = names(&["a/b", "b", "a-b/c", "a", "a-b", "b/c/d", "a.b"]);
    let group = r#"{"node_type":"group"}"#;
    let found = agreed_findings(&unstated(V3_ROOT, "zarr.json", group, &mixed));
    let objects: Vec<&str> = found.iter().filter_map(Finding::object).collect();
    let level_by_level =
        ["a-b", "a.b", "a", "b", "a-b/c", "a/b", "b/c/d"].map(|name| format!("{name}/zarr.json"));
    assert_eq!(objects, level_by_level);
    // A v2 store is read in the order of its names.
    agreed_findings(&unstated(V2_ROOT, ".zgroup", "{}", &mixed));
    // And so is consolidated metadata.
    let nodes: Vec<String> = mixed
        .iter()
        .map(|name| format!(r#""{name}":{group}"#))
        .collect();
    let root = format!(
        r#"{{"zarr_format":3,"node_type":"group","consolidated_metadata":{{"metadata":{{{}}}}}}}"#,
        nodes.join(",")
    );
    agreed_findings(&unstated(("zarr.json", &root), "zarr.json", group, &mixed));

    // More than a rule's cap: 120 deeper nodes that sort first, and 120
    // shallower ones that sort after them.
    let many: Vec<String> = (0..120)
        .flat_map(|i| [format!("a/x{i:03}"), format!("b{i:03}")])
        .collect();
    let found = agreed_findings(&unstated(V3_ROOT, "zarr.json", group, &many));
    assert_eq!(found.len(), FINDINGS_PER_RULE);
    assert_eq!(found[0].object(), Some("b000/zarr.json"));
    assert_eq!(found.last().map(Finding::unlisted), Some(140));
    agreed_findings(&unstated(V2_ROOT, ".zgroup", "{}", &many));
}

/// A v2 `.zgroup` that states no `zarr_format` is a finding of both readers,
/// at the root and below it, where the walk reads it (#2380).
#[test]
fn both_readers_list_a_repaired_zgroup() {
    let objects = |documents: &[(&str, &str)]| {
        let documents: Vec<(String, String)> = documents
            .iter()
            .map(|(key, body)| ((*key).into(), (*body).into()))
            .collect();
        agreed_findings(&documents)
            .iter()
            .filter_map(|f| f.object().map(str::to_string))
            .collect::<Vec<_>>()
    };
    assert_eq!(objects(&[(".zgroup", "{}")]), [".zgroup"]);
    assert_eq!(objects(&[V2_ROOT, ("g/.zgroup", "{}")]), ["g/.zgroup"]);
    // A directory with a `.zarray` is an array, and its `.zgroup` not read.
    assert!(objects(&[V2_ROOT, ("t/.zgroup", "{}"), ("t/.zarray", V2_ARRAY)]).is_empty());
    // Nothing under an array is read.
    assert!(objects(&[V2_ROOT, ("t/.zarray", V2_ARRAY), ("t/g/.zgroup", "{}")]).is_empty());
    assert!(objects(&[(".zarray", V2_ARRAY), ("g/.zgroup", "{}")]).is_empty());
    // A name that sorts before `/` is under the root array too.
    assert!(objects(&[(".zarray", V2_ARRAY), ("-g/.zgroup", "{}")]).is_empty());
    // A directory's `.zarray` given as a reference to an object, which is
    // not read here, is still its array's.
    let refs = r#"{"version":1,"refs":{".zgroup":"{\"zarr_format\":2}",
        "t/.zgroup":"{}","t/.zarray":["s3://b/o",0,4]}}"#;
    assert!(KerchunkRefs::parse(refs).unwrap().findings().is_empty());
    // A v3 store reads no `.zgroup`.
    assert!(objects(&[V3_ROOT, ("g/.zgroup", "{}")]).is_empty());
}

/// The findings of both readers for `documents`, which must be the same, as
/// `(rule, action, object)`.
fn listed(documents: &[(&str, &str)]) -> Vec<(String, ReaderAction, String)> {
    let documents: Vec<(String, String)> = documents
        .iter()
        .map(|(key, body)| ((*key).into(), (*body).into()))
        .collect();
    agreed_findings(&documents)
        .iter()
        .map(|f| (f.rule().id().to_string(), f.action(), about(f)))
        .collect()
}

/// Both readers place a finding the same way (#2476): one about an array's
/// document at that array, and one about a group's or the root's at none.
#[test]
fn both_readers_place_a_finding_at_its_array() {
    let unstated = V2_ARRAY.replace(r#""zarr_format":2,"#, "");
    let placed = |documents: &[(&str, &str)]| -> Vec<(String, Option<String>)> {
        let documents: Vec<(String, String)> = documents
            .iter()
            .map(|(key, body)| ((*key).into(), (*body).into()))
            .collect();
        agreed_findings(&documents)
            .iter()
            .map(|f| (about(f), f.location().variable.clone()))
            .collect()
    };
    let at = |key: &str, array: Option<&str>| (key.to_string(), array.map(str::to_string));
    assert_eq!(
        placed(&[
            (".zgroup", "{}"),
            ("g/.zgroup", "{}"),
            ("g/t/.zarray", &unstated),
            ("g/t/.zattrs", "[]"),
            ("/u/.zarray", V2_ARRAY),
            ("h/.zgroup", "{}"),
            ("h/.zattrs", "[]"),
        ]),
        [
            at(".zgroup", None),
            at("/u/.zarray", Some("u")),
            at("g/.zgroup", None),
            at("g/t/.zarray", Some("g/t")),
            at("g/t/.zattrs", Some("g/t")),
            at("h/.zgroup", None),
            at("h/.zattrs", None),
        ]
    );
    let array = V3_ARRAY.replace(r#""zarr_format":3,"#, "");
    assert_eq!(
        placed(&[
            ("zarr.json", r#"{"node_type":"group"}"#),
            ("a/zarr.json", &array),
            ("/b/zarr.json", V3_ARRAY),
        ]),
        [
            at("zarr.json", None),
            at("a/zarr.json", Some("a")),
            at("/b/zarr.json", Some("b")),
        ]
    );
    // A repaired path in v3 consolidated metadata is the array's when its
    // document is (#2499). A group's, and a node whose `node_type` is not
    // one v3 has, which is read as a group, are at none.
    let root = format!(
        r#"{{"zarr_format":3,"node_type":"group","consolidated_metadata":{{"kind":"inline","must_understand":false,"metadata":{{"//v":{V3_ARRAY},"//g":{{"zarr_format":3,"node_type":"group"}},"//u":{{"zarr_format":3,"node_type":"Array"}},"//w":{{"node_type":["array"]}}}}}}}}"#
    );
    // Each names the root's `zarr.json`, and the path as written (#2511).
    assert_eq!(
        placed(&[("zarr.json", &root)]),
        [
            at("zarr.json: //g", None),
            at("zarr.json: //u", None),
            at("zarr.json: //v", Some("v")),
            at("zarr.json: //w", None),
            at("zarr.json: //u", None),
            at("zarr.json: //w", None),
            at("zarr.json: //w", None),
        ]
    );
}

/// What v3 consolidated metadata lists below an array is ignored by both
/// readers, with the same findings, which `KerchunkRefs` works out from
/// each document's `node_type` alone (#2469 note 2, #2499). That is the
/// last `node_type` written, however it is spelled, as a JSON value reads
/// it.
#[test]
fn both_readers_ignore_what_v3_consolidated_metadata_lists_below_an_array() {
    let untyped = V3_ARRAY.replace(r#""node_type":"array","#, "");
    let array = &untyped[1..];
    let root = |v: &str| {
        format!(
            r#"{{"zarr_format":3,"node_type":"group","consolidated_metadata":{{"kind":"inline","must_understand":false,"metadata":{{"v":{v},"v/w":{V3_ARRAY},"/v/x":{V3_ARRAY},"v-y":{V3_ARRAY}}}}}}}"#
        )
    };
    for (v, arrays) in [
        (V3_ARRAY.to_string(), vec!["v", "v-y"]),
        // An escaped name is `node_type` too, and the last is read.
        (
            format!(r#"{{"node_type":"group","node\u005ftype":"array",{array}"#),
            vec!["v", "v-y"],
        ),
        // So a `node_type` that is not the last is not read.
        (
            format!(r#"{{"node\u005ftype":"array","node_type":"group",{array}"#),
            vec!["v-y", "v/w", "v/x"],
        ),
    ] {
        let root = root(&v);
        let documents = [("zarr.json", root.as_str())];
        let (refs, store) = readings(&documents, &[]);
        let names: Vec<&str> = refs.arrays.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, arrays, "{v}");
        assert_eq!(refs.arrays, store.arrays, "{v}");
        assert_eq!(refs.findings, store.findings, "{v}");
    }
    // The document of `v` is all `KerchunkRefs` holds of it, as written.
    let root = root(V3_ARRAY);
    let refs = inline_refs(&[("zarr.json", root.as_str())]);
    assert!(matches!(
        refs.array("v/w"),
        Err(FetchPlanError::NoSuchArray { .. })
    ));
    assert_eq!(refs.array("v").unwrap().zarr_format(), 3);
}

/// A group refused for its `zarr_format` is a finding of both readers, in
/// the same words (#2387).
#[test]
fn both_readers_list_a_refused_group() {
    let one = |rule: &str, object: &str| {
        vec![(rule.to_string(), ReaderAction::Ignored, object.to_string())]
    };
    let damaged = "zarr.metadata.zarr-format";
    let limit = "fieldglass.zarr.edition-limit";
    for (stated, rule) in [
        ("4", limit),
        ("0", damaged),
        ("1", damaged),
        ("2", damaged),
        (r#""3""#, damaged),
        ("null", damaged),
    ] {
        let group = format!(r#"{{"zarr_format":{stated},"node_type":"group"}}"#);
        assert_eq!(
            listed(&[("zarr.json", &group), ("t/zarr.json", V3_ARRAY)]),
            one(rule, "zarr.json"),
            "{stated}"
        );
        assert_eq!(
            listed(&[V3_ROOT, ("g/zarr.json", &group)]),
            one(rule, "g/zarr.json"),
            "{stated}"
        );
    }
    for (stated, rule) in [
        ("4", limit),
        ("0", damaged),
        ("3", damaged),
        ("2.5", damaged),
    ] {
        let group = format!(r#"{{"zarr_format":{stated}}}"#);
        // Its `.zattrs` is not read, so what is wrong in it is not listed.
        assert_eq!(
            listed(&[(".zgroup", &group), (".zattrs", "[]")]),
            one(rule, ".zgroup"),
            "{stated}"
        );
        assert_eq!(
            listed(&[V2_ROOT, ("g/.zgroup", &group), ("g/.zattrs", "[]")]),
            one(rule, "g/.zgroup"),
            "{stated}"
        );
    }
    // A `.zgroup` that is not an object states no version.
    assert_eq!(
        listed(&[V2_ROOT, ("g/.zgroup", "[1]")]),
        one(damaged, "g/.zgroup")
    );
}

/// Attributes that are not an object are a finding of both readers, for a
/// group, an array and a directory with no other document (#2387).
#[test]
fn both_readers_list_attributes_that_are_not_an_object() {
    let rule = "zarr.attributes.object";
    let one = |object: &str| vec![(rule.to_string(), ReaderAction::Ignored, object.to_string())];
    for value in ["[]", "null", "5", r#""units""#, "true"] {
        let group = format!(r#"{{"zarr_format":3,"node_type":"group","attributes":{value}}}"#);
        let array = V3_ARRAY.replacen('{', &format!(r#"{{"attributes":{value},"#), 1);
        assert_eq!(
            listed(&[("zarr.json", &group)]),
            one("zarr.json"),
            "{value}"
        );
        assert_eq!(
            listed(&[V3_ROOT, ("g/zarr.json", &group)]),
            one("g/zarr.json"),
            "{value}"
        );
        assert_eq!(
            listed(&[V3_ROOT, ("t/zarr.json", &array)]),
            one("t/zarr.json"),
            "{value}"
        );
        assert_eq!(listed(&[(".zattrs", value), V2_ROOT]), one(".zattrs"));
        assert_eq!(
            listed(&[
                V2_ROOT,
                ("g/.zgroup", "{\"zarr_format\":2}"),
                ("g/.zattrs", value)
            ]),
            one("g/.zattrs"),
            "{value}"
        );
        assert_eq!(
            listed(&[V2_ROOT, ("t/.zarray", V2_ARRAY), ("t/.zattrs", value)]),
            one("t/.zattrs"),
            "{value}"
        );
        // A directory with only a `.zattrs` is a node too.
        assert_eq!(
            listed(&[V2_ROOT, ("g/.zattrs", value)]),
            one("g/.zattrs"),
            "{value}"
        );
    }
    // An array refused for something else keeps the finding.
    let refused = V2_ARRAY.replace(r#""shape":[4]"#, r#""shape":"four""#);
    assert_eq!(
        listed(&[V2_ROOT, ("t/.zarray", &refused), ("t/.zattrs", "[]")]),
        one("t/.zattrs")
    );
    let refused = V3_ARRAY.replacen(
        r#""zarr_format":3"#,
        r#""attributes":[],"zarr_format":4"#,
        1,
    );
    assert_eq!(
        listed(&[V3_ROOT, ("t/zarr.json", &refused)]),
        one("t/zarr.json")
    );
    // Nothing under an array is read, and a v3 store reads no `.zattrs`.
    assert!(listed(&[V2_ROOT, ("t/.zarray", V2_ARRAY), ("t/g/.zattrs", "[]")]).is_empty());
    assert!(listed(&[(".zarray", V2_ARRAY), ("g/.zattrs", "[]")]).is_empty());
    assert!(listed(&[V3_ROOT, ("g/.zattrs", "[]")]).is_empty());
    // Both repairs and the loss, in the walk's order.
    let found = listed(&[V3_ROOT, ("g/zarr.json", r#"{"attributes":[]}"#)]);
    let rules: Vec<&str> = found.iter().map(|(rule, ..)| rule.as_str()).collect();
    assert_eq!(
        rules,
        ["zarr.metadata.zarr-format", "zarr.metadata.node-type", rule]
    );
}

/// The group and attributes findings of consolidated metadata whose
/// documents are also written inline (#2387).
#[test]
fn both_readers_agree_on_groups_under_consolidated_metadata() {
    let group = r#"{"zarr_format":4}"#;
    let zmetadata = format!(
        r#"{{"zarr_consolidated_format":1,"metadata":{{".zgroup":{{"zarr_format":2}},".zattrs":[],"g/.zgroup":{group}}}}}"#
    );
    let found = listed(&[
        (".zmetadata", &zmetadata),
        (".zgroup", r#"{"zarr_format":2}"#),
        (".zattrs", "[]"),
        ("g/.zgroup", group),
    ]);
    assert_eq!(found.len(), 2, "{found:?}");
    let node = r#"{"zarr_format":4,"node_type":"group"}"#;
    let root = format!(
        r#"{{"zarr_format":3,"node_type":"group","attributes":[],"consolidated_metadata":{{"metadata":{{"g":{node}}}}}}}"#
    );
    let found = listed(&[("zarr.json", &root), ("g/zarr.json", node)]);
    assert_eq!(found.len(), 2, "{found:?}");
}

/// Past the cap, each rule keeps the same findings for both readers.
#[test]
fn both_readers_cap_group_findings_alike() {
    let names: Vec<String> = (0..120)
        .flat_map(|i| [format!("a/x{i:03}"), format!("b{i:03}")])
        .collect();
    let group = r#"{"zarr_format":4,"node_type":"group"}"#;
    let found = agreed_findings(&unstated(V3_ROOT, "zarr.json", group, &names));
    assert_eq!(found.len(), FINDINGS_PER_RULE);
    assert_eq!(found[0].object(), Some("b000/zarr.json"));
    let found = agreed_findings(&unstated(V2_ROOT, ".zattrs", "[]", &names));
    assert_eq!(found.len(), FINDINGS_PER_RULE);
    assert_eq!(found[0].object(), Some("a/x000/.zattrs"));
}

/// Where `KerchunkRefs` and the walk still differ, as `findings` and
/// `array` document (#2387, #2402, #2415).
#[test]
fn where_the_readers_differ() {
    // A name keeps an empty segment: `/t` here is `t` to a walk. Both look
    // for its chunks under the same key.
    let refs = KerchunkRefs::parse(
        r#"{"version":1,"refs":{".zgroup":"{\"zarr_format\":2}",
        "/t/.zarray":"{\"zarr_format\":2,\"shape\":[2],\"chunks\":[2],\"dtype\":\"|u1\",\"compressor\":null,\"fill_value\":7,\"filters\":null,\"order\":\"C\"}",
        "/t/0":["s3://b/o",0,2]}}"#,
    )
    .unwrap();
    assert_eq!(refs.arrays(), ["/t"]);
    let meta = refs.array("/t").unwrap();
    let item = refs
        .chunk_at("/t", &meta, &[0])
        .unwrap()
        .expect("addressed");
    assert_eq!(item.key, "s3://b/o");
    let store = ZarrStore::open(KerchunkObjects::<Vec<u8>>::new(refs)).unwrap();
    let keys = store
        .chunk_keys("t", std::slice::from_ref(&(0..2)))
        .unwrap();
    assert_eq!(keys, [(vec![0], "/t/0".to_string())]);
    let refs = inline_refs(&[V3_ROOT, ("a//zarr.json", V3_ARRAY)]);
    assert_eq!(refs.arrays(), ["a/"]);
    assert_eq!(as_store(refs).arrays, [("a".to_string(), 3)]);

    // A walk refuses a store whose root document is not JSON; the other
    // documents are still read here.
    for documents in [
        [(".zgroup", "not json"), ("t/.zarray", V2_ARRAY)],
        [("zarr.json", "not json"), ("t/zarr.json", V3_ARRAY)],
    ] {
        let refs = inline_refs(&documents);
        assert_eq!(refs.arrays(), ["t"]);
        assert!(ZarrStore::open(KerchunkObjects::<Vec<u8>>::new(refs)).is_err());
    }

    // Only inline documents are read: a `.zmetadata` given as a reference
    // to an object is the walk's to fetch, and here the inline documents are
    // read instead.
    let refs = KerchunkRefs::parse(
        r#"{"version":1,"refs":{".zmetadata":["s3://b/zmetadata"],
        "t/.zarray":"{\"shape\":[4],\"chunks\":[2],\"dtype\":\"<f4\",\"compressor\":null,\"fill_value\":null,\"filters\":null,\"order\":\"C\"}"}}"#,
    )
    .unwrap();
    assert_eq!(refs.arrays(), ["t"]);
    assert_eq!(ids(&refs.findings()).len(), 1);
}

/// A v2 `.zarray` of two `|u1` values, one chunk, fill 7.
const V2_BYTES: &str = r#"{"zarr_format":2,"shape":[2],"chunks":[2],"dtype":"|u1","compressor":null,"fill_value":7,"filters":null,"order":"C"}"#;
/// A v3 `zarr.json` of two `uint8` values, one chunk, fill 7.
const V3_BYTES: &str = r#"{"zarr_format":3,"node_type":"array","shape":[2],"data_type":"uint8","chunk_grid":{"name":"regular","configuration":{"chunk_shape":[2]}},"chunk_key_encoding":{"name":"default"},"fill_value":7,"codecs":[{"name":"bytes"}]}"#;

/// What a walk of `documents` reads from its one array, by the name the walk
/// gives it.
fn walked_values(documents: &[(&str, &str)]) -> (String, Vec<Option<f64>>) {
    let store = ZarrStore::open(KerchunkObjects::<Vec<u8>>::new(inline_refs(documents)))
        .expect("the store opens");
    let names = store.group().arrays_qualified();
    assert_eq!(names.len(), 1, "{names:?}");
    let name = names[0].0.clone();
    let values = store
        .read_region(&name, std::slice::from_ref(&(0..2)))
        .expect("reads");
    (name, values)
}

/// A walk finds an array's chunks under the prefix it found the array's
/// document under, while the name it shows has no empty segment (#2402).
/// With the chunks missing it reads the fill value, so a lookup under the
/// repaired name would read `[7, 7]`.
#[test]
fn a_walk_reads_chunks_under_the_stored_prefix() {
    let data = [Some(65.0), Some(66.0)];
    for (root, document, file, chunk) in [
        (V2_ROOT, V2_BYTES, ".zarray", "0"),
        (V3_ROOT, V3_BYTES, "zarr.json", "c/0"),
    ] {
        for prefix in ["", "/", "a/", "a//", "//a/"] {
            let name = prefix
                .split('/')
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>();
            let name = name.join("/");
            let key = format!("{prefix}t/{file}");
            let chunk = format!("{prefix}t/{chunk}");
            let read = walked_values(&[root, (&key, document), (&chunk, "AB")]);
            let want = if name.is_empty() {
                "t".to_string()
            } else {
                format!("{name}/t")
            };
            assert_eq!(read, (want, data.to_vec()), "{key}");
        }
    }
}

/// The repair a renamed key is listed as, by both readers, names keys the
/// store holds: the document as stored, and what it was read as (#2402).
#[test]
fn both_readers_list_a_renamed_key_as_stored() {
    let repaired = |object: &str| {
        (
            "zarr.key.path".to_string(),
            ReaderAction::Repaired,
            object.to_string(),
        )
    };
    let attrs = |object: &str| {
        (
            "zarr.attributes.object".to_string(),
            ReaderAction::Ignored,
            object.to_string(),
        )
    };
    let found = listed(&[V2_ROOT, ("a//.zarray", V2_BYTES), ("a//.zattrs", "[]")]);
    assert_eq!(
        found,
        [
            repaired("a//.zarray"),
            repaired("a//.zattrs"),
            attrs("a//.zattrs")
        ]
    );
    let found = listed(&[V2_ROOT, ("/t/.zarray", V2_BYTES), ("/g/.zgroup", "{}")]);
    assert_eq!(
        found,
        [
            repaired("/g/.zgroup"),
            (
                "zarr.metadata.zarr-format".to_string(),
                ReaderAction::Repaired,
                "/g/.zgroup".to_string()
            ),
            repaired("/t/.zarray"),
        ]
    );
    let v3_attrs = V3_BYTES.replace(r#""codecs""#, r#""attributes":[],"codecs""#);
    for key in ["a//zarr.json", "/t/zarr.json"] {
        let found = listed(&[V3_ROOT, (key, &v3_attrs)]);
        assert_eq!(found, [repaired(key), attrs(key)]);
    }
    // What the finding says it read the key as.
    let refs = inline_refs(&[V2_ROOT, ("/t/.zarray", V2_BYTES)]);
    let f = &refs.findings()[0];
    assert_eq!(
        (f.found(), f.used()),
        (Some("/t/.zarray"), Some("t/.zarray"))
    );
    // Doubled slashes name the same array in either edition.
    let (v2, _) = walked_values(&[V2_ROOT, ("a//.zarray", V2_BYTES)]);
    let (v3, _) = walked_values(&[V3_ROOT, ("a//zarr.json", V3_BYTES)]);
    assert_eq!((v2.as_str(), v3.as_str()), ("a", "a"));
}

/// A second leading `/` in a v3 consolidated path is a repair to both
/// readers, and the spec's `/v` is the one read beside it (#2467).
#[test]
fn both_readers_repair_a_second_leading_slash_in_a_v3_path() {
    let root = |metadata: &str| {
        format!(
            r#"{{"zarr_format":3,"node_type":"group","consolidated_metadata":{{"metadata":{{{metadata}}}}}}}"#
        )
    };
    let key = |action: ReaderAction, object: &str| {
        ("zarr.key.path".to_string(), action, object.to_string())
    };
    let alone = root(&format!(r#""//v":{V3_ARRAY}"#));
    assert_eq!(
        listed(&[("zarr.json", &alone)]),
        [key(ReaderAction::Repaired, "zarr.json: //v")]
    );
    let beside = root(&format!(r#""//v":{V3_ARRAY},"/v":{V3_ARRAY}"#));
    assert_eq!(
        listed(&[("zarr.json", &beside)]),
        [key(ReaderAction::Ignored, "zarr.json: //v")]
    );
    let refs = inline_refs(&[("zarr.json", &beside)]);
    assert_eq!(refs.arrays(), ["v"]);
}

/// Under consolidated metadata both readers read the documents it holds,
/// not those written inline beside it, in either direction (#2402).
#[test]
fn both_readers_read_the_consolidated_documents() {
    let unstated = V2_ARRAY.replace(r#""zarr_format":2,"#, "");
    let zmetadata = |zarray: &str| {
        format!(
            r#"{{"zarr_consolidated_format":1,"metadata":{{".zgroup":{{"zarr_format":2}},"t/.zarray":{zarray}}}}}"#
        )
    };
    let format = |object: &str| {
        (
            "zarr.metadata.zarr-format".to_string(),
            ReaderAction::Repaired,
            object.to_string(),
        )
    };
    // Consolidated states none and inline states 2: both list the repair.
    let found = listed(&[
        (".zmetadata", &zmetadata(&unstated)),
        V2_ROOT,
        ("t/.zarray", V2_ARRAY),
    ]);
    assert_eq!(found, [format(".zmetadata: t/.zarray")]);
    // The other way round: neither does.
    let found = listed(&[
        (".zmetadata", &zmetadata(V2_ARRAY)),
        V2_ROOT,
        ("t/.zarray", &unstated),
    ]);
    assert_eq!(found, []);
    // An array is planned from the consolidated document too.
    let longer = V2_ARRAY.replace(r#""shape":[4]"#, r#""shape":[6]"#);
    let refs = inline_refs(&[(".zmetadata", &zmetadata(&longer)), ("t/.zarray", V2_ARRAY)]);
    assert_eq!(refs.array("t").unwrap().grid().shape(), [6]);
    let (refs, store) = (as_refs(&refs, &["t"]), as_store(refs));
    assert_eq!(refs, store);
    // One that consolidated metadata leaves out is no array to either.
    let refs = inline_refs(&[
        (".zmetadata", &zmetadata(V2_ARRAY)),
        ("a/t/.zarray", V2_ARRAY),
    ]);
    assert_eq!(refs.arrays(), ["t"]);
    // The consolidated document's own repairs are both readers'.
    let found = listed(&[(".zmetadata", r#"{"metadata":{"/t/.zarray":{}}}"#)]);
    assert_eq!(
        found
            .iter()
            .map(|(rule, ..)| rule.as_str())
            .collect::<Vec<_>>(),
        [
            "zarr.consolidated.format",
            "zarr.key.path",
            "zarr.metadata.zarr-format"
        ]
    );
    // And a v3 root's consolidated metadata.
    let node = |stated: &str| format!(r#"{{{stated}"node_type":"group"}}"#);
    let root = |stated: &str| {
        format!(
            r#"{{"zarr_format":3,"node_type":"group","consolidated_metadata":{{"metadata":{{"g":{}}}}}}}"#,
            node(stated)
        )
    };
    let found = listed(&[
        ("zarr.json", &root("")),
        ("g/zarr.json", &node(r#""zarr_format":3,"#)),
    ]);
    assert_eq!(found, [format("zarr.json: g")]);
    let found = listed(&[
        ("zarr.json", &root(r#""zarr_format":3,"#)),
        ("g/zarr.json", &node("")),
    ]);
    assert_eq!(found, []);
    // Its keys' repairs come after the root's own findings, and an empty
    // segment is read without it, where the leading `/` of a v3 path is the
    // spec's spelling.
    let root = format!(
        r#"{{"zarr_format":3,"node_type":"group","attributes":[],"consolidated_metadata":{{"metadata":{{"/a//g":{},"/h":{}}}}}}}"#,
        node(""),
        node(r#""zarr_format":3,"#)
    );
    let found = listed(&[("zarr.json", &root)]);
    let rules: Vec<(&str, &str)> = found
        .iter()
        .map(|(rule, _, object)| (rule.as_str(), object.as_str()))
        .collect();
    assert_eq!(
        rules,
        [
            ("zarr.attributes.object", "zarr.json"),
            ("zarr.key.path", "zarr.json: /a//g"),
            ("zarr.metadata.zarr-format", "zarr.json: /a//g"),
        ]
    );
    // And a doubled slash in a `.zmetadata` key.
    let zmetadata = r#"{"zarr_consolidated_format":1,"metadata":{"a//t/.zarray":{}}}"#;
    let found = listed(&[(".zmetadata", zmetadata)]);
    let rules: Vec<(&str, &str)> = found
        .iter()
        .map(|(rule, _, object)| (rule.as_str(), object.as_str()))
        .collect();
    assert_eq!(
        rules,
        [
            ("zarr.key.path", ".zmetadata: a//t/.zarray"),
            ("zarr.metadata.zarr-format", ".zmetadata: a//t/.zarray")
        ]
    );
}

/// A `.zmetadata` key is a store key, copied from the store as it is, so an
/// array it lists under `/t/` has its chunks there, to both readers (#2402).
#[test]
fn both_readers_find_a_consolidated_arrays_chunks_where_it_was_stored() {
    let zmetadata = format!(
        r#"{{"zarr_consolidated_format":1,"metadata":{{".zgroup":{{"zarr_format":2}},"/t/.zarray":{V2_BYTES}}}}}"#
    );
    let doc = serde_json::json!({"version": 1, "refs": {
        ".zmetadata": zmetadata,
        "/t/.zarray": V2_BYTES,
        "/t/0": ["s3://b/o", 0, 2],
    }});
    let refs = KerchunkRefs::parse(&doc.to_string()).unwrap();
    assert_eq!(refs.arrays(), ["/t"]);
    let meta = refs.array("/t").unwrap();
    let item = refs.chunk_at("/t", &meta, &[0]).unwrap().expect("planned");
    assert_eq!(
        (
            item.key.as_str(),
            item.range.http_range_header().unwrap().as_deref()
        ),
        ("s3://b/o", Some("bytes=0-1"))
    );
    let found = ids(&refs.findings());
    let mut objects = KerchunkObjects::new(refs);
    objects.insert("s3://b/o", b"AB".to_vec());
    let store = ZarrStore::open(objects).unwrap();
    assert_eq!(store.group().arrays_qualified()[0].0, "t");
    let values = store
        .read_region("t", std::slice::from_ref(&(0..2)))
        .unwrap();
    assert_eq!(values, [Some(65.0), Some(66.0)]);
    assert_eq!(ids(&store.findings()), found);
    assert_eq!(
        found,
        [(
            "zarr.key.path".to_string(),
            ".zmetadata: /t/.zarray".to_string()
        )]
    );
}

/// Of keys that name one node once empty segments are dropped, both readers
/// read the same one and ignore the rest, each document with a finding: a
/// node's document before a lone `.zattrs`, then a plain key, then the first
/// (`ZarrStore`'s module docs say which that is) (#2402).
#[test]
fn both_readers_read_one_of_keys_that_name_one_node() {
    let ignored = |object: &str| {
        (
            "zarr.key.path".to_string(),
            ReaderAction::Ignored,
            object.to_string(),
        )
    };
    let repaired = |object: &str| {
        (
            "zarr.key.path".to_string(),
            ReaderAction::Repaired,
            object.to_string(),
        )
    };
    // A plain key wins.
    let documents = [V2_ROOT, ("t/.zarray", V2_ARRAY), ("/t/.zarray", V2_ARRAY)];
    assert_eq!(listed(&documents), [ignored("/t/.zarray")]);
    let refs = inline_refs(&documents);
    assert_eq!(refs.arrays(), ["t"]);
    assert!(matches!(
        refs.array("/t"),
        Err(FetchPlanError::NoSuchArray { .. })
    ));
    assert_eq!(as_store(refs).arrays, [("t".to_string(), 2)]);
    let documents = [
        V3_ROOT,
        ("t/zarr.json", V3_ARRAY),
        ("/t/zarr.json", V3_ARRAY),
    ];
    assert_eq!(listed(&documents), [ignored("/t/zarr.json")]);
    assert_eq!(inline_refs(&documents).arrays(), ["t"]);
    // Of two renamed v3 directories a walk reads the shallower.
    let documents = [
        V3_ROOT,
        ("//t/zarr.json", V3_ARRAY),
        ("/t/zarr.json", V3_ARRAY),
    ];
    assert_eq!(
        listed(&documents),
        [repaired("/t/zarr.json"), ignored("//t/zarr.json")]
    );
    assert_eq!(inline_refs(&documents).arrays(), ["/t"]);
    // An array's document beats a directory holding only a `.zattrs`.
    let documents = [
        V2_ROOT,
        ("a/.zattrs", "{}"),
        ("/a/.zarray", V2_BYTES),
        ("/a/0", "AB"),
    ];
    assert_eq!(
        listed(&documents),
        [repaired("/a/.zarray"), ignored("a/.zattrs")]
    );
    assert_eq!(inline_refs(&documents).arrays(), ["/a"]);
    assert_eq!(
        walked_values(&documents),
        ("a".to_string(), vec![Some(65.0), Some(66.0)])
    );
    // Keys of only slashes name the root, which is read.
    let documents = [
        V2_ROOT,
        (".zattrs", "{}"),
        ("//.zattrs", "[]"),
        ("///.zgroup", "{}"),
    ];
    assert_eq!(
        listed(&documents),
        [ignored("//.zattrs"), ignored("///.zgroup")]
    );
    let documents = [V3_ROOT, ("//zarr.json", V3_ARRAY)];
    assert_eq!(listed(&documents), [ignored("//zarr.json")]);
    let refs = inline_refs(&documents);
    assert!(refs.arrays().is_empty());
    assert!(as_store(refs).arrays.is_empty());
}

/// Both readers' readings of `documents`, with `names` asked for by name.
fn readings(documents: &[(&str, &str)], names: &[&str]) -> (Reading, Reading) {
    let refs = inline_refs(documents);
    (as_refs(&refs, names), as_store(refs))
}

/// What serde says of `not json`, which both readers quote.
const NOT_JSON: &str = "expected ident at line 1 column 2";

/// The names of the arrays `reading` lists, sorted.
fn named(reading: &Reading) -> Vec<String> {
    let mut names: Vec<String> = reading
        .arrays
        .iter()
        .map(|(name, _)| name.clone())
        .collect();
    names.sort();
    names
}

/// A store over `documents`, which must open.
fn opened(documents: &[(&str, &str)]) -> ZarrStore<KerchunkObjects<Vec<u8>>> {
    ZarrStore::open(KerchunkObjects::<Vec<u8>>::new(inline_refs(documents))).expect("opens")
}

/// An array whose metadata does not parse is named by the document the
/// reference document gives its bytes under (#2469): the array's own
/// `.zarray` entry, or the `.zmetadata` entry that holds it.
#[test]
fn an_unreadable_document_is_the_entry_its_bytes_came_from() {
    let undated = V2_ARRAY.replace(r#""<f4""#, r#""<M8[]""#);
    let cause = |documents: &[(&str, &str)]| opened(documents).left_out()[0].cause.clone();
    assert_eq!(
        cause(&[V2_ROOT, ("t/.zarray", &undated)]),
        fieldglass_core::array::LeftOutCause::unreadable_document(".zarray")
    );
    let zmetadata = format!(
        r#"{{"zarr_consolidated_format":1,"metadata":{{".zgroup":{{"zarr_format":2}},"t/.zarray":{undated}}}}}"#
    );
    assert_eq!(
        cause(&[V2_ROOT, (".zmetadata", &zmetadata)]),
        fieldglass_core::array::LeftOutCause::unreadable_document(".zmetadata")
    );
    // `KerchunkRefs` names the key a walk reads the document as.
    let refs = inline_refs(&[V2_ROOT, (".zmetadata", &zmetadata)]);
    assert!(matches!(
        refs.array("t"),
        Err(FetchPlanError::Metadata { key, .. }) if key == "t/.zarray"
    ));
}

/// Both readers leave out the node `a` of `documents`, whose `file` is not
/// JSON, with the walk's reason, and read `b` beside it; neither has a
/// finding (#2415).
fn left_out_for_its_document(documents: &[(&str, &str)], file: &str) {
    let (refs, store) = readings(documents, &["a", "a/t", "b"]);
    assert_eq!(
        (named(&refs), named(&store)),
        (vec!["b".into()], vec!["b".into()])
    );
    let reason = format!(
        "its {file} is not JSON ({NOT_JSON}), so the node and anything under it were not read"
    );
    assert_eq!(store.refused, [("a".to_string(), reason)]);
    assert_eq!(refs.refused.len(), 1, "{refs:?}");
    assert_eq!(refs.refused[0].0, "a");
    assert!(refs.refused[0].1.contains(NOT_JSON), "{refs:?}");
    assert_eq!(refs.findings, store.findings);
    assert!(store.findings.is_empty(), "{store:?}");
    let cause = &opened(documents).left_out()[0].cause;
    // The code names the document (#2389).
    assert_eq!(
        *cause,
        fieldglass_core::array::LeftOutCause::unreadable_document(file)
    );
}

/// A v2 `.zarray` below the root that is not JSON leaves its array out,
/// with the reason, and the rest of the store opens (#2415).
#[test]
fn a_zarray_that_is_not_json_leaves_its_array_out() {
    left_out_for_its_document(
        &[V2_ROOT, ("a/.zarray", "not json"), ("b/.zarray", V2_ARRAY)],
        ".zarray",
    );
    // Renamed, the repair is said as well.
    let documents = [V2_ROOT, ("/a/.zarray", "not json"), ("b/.zarray", V2_ARRAY)];
    let (refs, store) = readings(&documents, &["/a"]);
    assert_eq!(refs.findings, store.findings);
    assert_eq!(
        ids(&store.findings),
        [("zarr.key.path".to_string(), "/a/.zarray".to_string())]
    );
    assert_eq!(store.refused[0].0, "a");
}

/// A v3 `zarr.json` below the root that is not JSON leaves its node out,
/// with the reason, and nothing under it is read, as it may be an array;
/// the rest of the store opens (#2415).
#[test]
fn a_zarr_json_that_is_not_json_leaves_its_node_out() {
    left_out_for_its_document(
        &[
            V3_ROOT,
            ("a/zarr.json", "not json"),
            ("a/t/zarr.json", V3_ARRAY),
            ("b/zarr.json", V3_ARRAY),
        ],
        "zarr.json",
    );
    let documents = [V3_ROOT, ("/a/zarr.json", "not json")];
    let (refs, store) = readings(&documents, &["/a"]);
    assert_eq!(refs.findings, store.findings);
    assert_eq!(
        ids(&store.findings),
        [("zarr.key.path".to_string(), "/a/zarr.json".to_string())]
    );
    assert_eq!(store.refused[0].0, "a");
}

/// A v2 `.zattrs` below the root that is not JSON reads its node without
/// its attributes, with a finding, as one that is not an object does, beside
/// an array, a group, and an array refused for its `.zarray` (#2415).
#[test]
fn a_zattrs_that_is_not_json_reads_its_node_without_attributes() {
    let attributes = |object: &str| {
        (
            "zarr.attributes.object".to_string(),
            ReaderAction::Ignored,
            object.to_string(),
        )
    };
    let documents = [
        V2_ROOT,
        ("a/.zarray", V2_ARRAY),
        ("a/.zattrs", "not json"),
        ("b/.zarray", V2_ARRAY),
        ("g/.zgroup", r#"{"zarr_format":2}"#),
        ("g/.zattrs", "not json"),
    ];
    let (refs, store) = readings(&documents, &["a", "b"]);
    assert_eq!(refs, store);
    assert_eq!(named(&store), ["a", "b"]);
    assert_eq!(
        listed(&documents),
        [attributes("a/.zattrs"), attributes("g/.zattrs")]
    );
    let f = &store.findings[0];
    let message = format!(
        "the attributes in \"a/.zattrs\" are not JSON ({NOT_JSON}), so none of them were read"
    );
    assert_eq!(
        (f.found(), f.expected(), f.message()),
        (Some("not JSON"), Some("an object"), message.as_str())
    );
    let note =
        format!("its .zattrs is not JSON ({NOT_JSON}), so none of the attributes in it were read");
    assert_eq!(opened(&documents).attributes_not_read("a"), Some(note));
    // An array refused for its `.zarray` keeps its `.zattrs` finding.
    let documents = [
        V2_ROOT,
        ("a/.zarray", "not json"),
        ("a/.zattrs", "not json"),
    ];
    assert_eq!(listed(&documents), [attributes("a/.zattrs")]);
}

/// A v2 `.zgroup` below the root that is not JSON lists its group without
/// its attributes, with a finding, and the arrays under it are read. Beside
/// a `.zarray` it is not read at all (#2415).
#[test]
fn a_zgroup_that_is_not_json_reads_its_group_without_attributes() {
    let documents = [
        V2_ROOT,
        ("g/.zgroup", "not json"),
        ("g/.zattrs", r#"{"units":"K"}"#),
        ("g/t/.zarray", V2_ARRAY),
        ("b/.zarray", V2_ARRAY),
        ("u/.zgroup", "not json"),
        ("u/.zarray", V2_ARRAY),
    ];
    let (refs, mut store) = readings(&documents, &["b", "g/t", "u"]);
    store.arrays.sort();
    assert_eq!(refs, store);
    assert_eq!(named(&store), ["b", "g/t", "u"]);
    assert_eq!(
        listed(&documents),
        [(
            "zarr.metadata.zarr-format".to_string(),
            ReaderAction::Ignored,
            "g/.zgroup".to_string()
        )]
    );
    let opened = opened(&documents);
    let group = &opened.group().groups[0];
    assert_eq!(group.name, "g");
    assert!(group.attributes.is_empty(), "{group:?}");
    assert!(opened.global_attributes_not_read().is_none());
}

/// A root document that is not JSON still fails the store, in either
/// edition, walked or consolidated (#2415).
#[test]
fn a_root_document_that_is_not_json_fails_the_store() {
    for documents in [
        vec![("zarr.json", "not json"), ("b/zarr.json", V3_ARRAY)],
        vec![(".zgroup", "not json"), ("b/.zarray", V2_ARRAY)],
        vec![(".zarray", "not json")],
        vec![V2_ROOT, (".zattrs", "not json"), ("b/.zarray", V2_ARRAY)],
        vec![(".zmetadata", "not json"), V2_ROOT],
    ] {
        let objects = KerchunkObjects::<Vec<u8>>::new(inline_refs(&documents));
        let err = ZarrStore::open(objects).expect_err("refused");
        let key = documents
            .iter()
            .find(|(_, body)| *body == "not json")
            .map(|(key, _)| *key)
            .unwrap();
        assert!(
            err.to_string().contains(&format!("\"{key}\" is not JSON")),
            "{err}"
        );
    }
}

/// Under consolidated metadata the documents a walk reads are the ones it
/// holds, so one written inline beside it that is not JSON is not read by
/// either reader (#2415).
#[test]
fn both_readers_pass_over_a_document_consolidated_metadata_replaces() {
    let zmetadata = format!(
        r#"{{"zarr_consolidated_format":1,"metadata":{{".zgroup":{{"zarr_format":2}},"a/.zarray":{V2_ARRAY}}}}}"#
    );
    let documents = [
        (".zmetadata", zmetadata.as_str()),
        V2_ROOT,
        ("a/.zarray", "not json"),
        ("a/.zattrs", "not json"),
    ];
    let (refs, store) = readings(&documents, &["a"]);
    assert_eq!(refs, store);
    assert_eq!(store.arrays, [("a".to_string(), 2)]);
    assert!(store.findings.is_empty(), "{store:?}");
    let root = format!(
        r#"{{"zarr_format":3,"node_type":"group","consolidated_metadata":{{"metadata":{{"a":{V3_ARRAY}}}}}}}"#
    );
    let documents = [("zarr.json", root.as_str()), ("a/zarr.json", "not json")];
    let (refs, store) = readings(&documents, &["a"]);
    assert_eq!(refs, store);
    assert_eq!(store.arrays, [("a".to_string(), 3)]);
}

/// A walk never reads an array below an array (#2380), and that holds once a
/// directory is renamed: `/t/u/` is `t/u`, below the array `t`, so it is
/// ignored with a finding, by both readers, in either edition and whichever
/// is met first (#2415).
#[test]
fn both_readers_ignore_a_node_renamed_below_an_array() {
    let ignored = |object: &str| {
        (
            "zarr.key.path".to_string(),
            ReaderAction::Ignored,
            object.to_string(),
        )
    };
    let repaired = |object: &str| {
        (
            "zarr.key.path".to_string(),
            ReaderAction::Repaired,
            object.to_string(),
        )
    };
    for (documents, read, found) in [
        (
            vec![V2_ROOT, ("t/.zarray", V2_ARRAY), ("/t/u/.zarray", V2_ARRAY)],
            "t",
            vec![ignored("/t/u/.zarray")],
        ),
        (
            vec![V2_ROOT, ("/t/.zarray", V2_ARRAY), ("t/u/.zarray", V2_ARRAY)],
            "/t",
            vec![repaired("/t/.zarray"), ignored("t/u/.zarray")],
        ),
        (
            vec![
                V3_ROOT,
                ("t/zarr.json", V3_ARRAY),
                ("/t/u/zarr.json", V3_ARRAY),
            ],
            "t",
            vec![ignored("/t/u/zarr.json")],
        ),
        // The array is met after the node below it, at a deeper level.
        (
            vec![
                V3_ROOT,
                ("///t/zarr.json", V3_ARRAY),
                ("t/u/zarr.json", V3_ARRAY),
            ],
            "///t",
            vec![ignored("t/u/zarr.json"), repaired("///t/zarr.json")],
        ),
        // Below a group it is read.
        (
            vec![
                V3_ROOT,
                ("t/zarr.json", r#"{"zarr_format":3,"node_type":"group"}"#),
                ("/t/u/zarr.json", V3_ARRAY),
            ],
            "/t/u",
            vec![repaired("/t/u/zarr.json")],
        ),
    ] {
        assert_eq!(listed(&documents), found, "{documents:?}");
        let refs = inline_refs(&documents);
        assert_eq!(refs.arrays(), [read], "{documents:?}");
        let (refs, store) = readings(&documents, &[]);
        assert_eq!((refs.arrays.len(), store.arrays.len()), (1, 1));
        assert_eq!(refs.findings, store.findings);
    }
    let refs = inline_refs(&[V2_ROOT, ("t/.zarray", V2_ARRAY), ("/t/u/.zarray", V2_ARRAY)]);
    assert!(matches!(
        refs.array("/t/u"),
        Err(FetchPlanError::NoSuchArray { .. })
    ));
    let message = refs.findings()[0].message().to_string();
    assert_eq!(
        message,
        "ignored the store key \"/t/u/.zarray\": read as \"t/u/.zarray\", it is below the \
         array \"t\", and an array has no children"
    );
    // The array named is the shallowest the node is below.
    let documents = [
        V2_ROOT,
        ("t/.zarray", V2_ARRAY),
        ("/t/u/.zarray", V2_ARRAY),
        ("//t/u/v/.zarray", V2_ARRAY),
    ];
    let refs = inline_refs(&documents);
    let found = refs.findings();
    assert_eq!(found, as_store(refs).findings);
    assert_eq!(found.len(), 2);
    assert!(
        found
            .iter()
            .all(|f| f.message().contains("the array \"t\",")),
        "{found:?}"
    );
    // Below a node whose `zarr.json` is not JSON, nothing is read either.
    let documents = [
        V3_ROOT,
        ("t/zarr.json", "not json"),
        ("/t/u/zarr.json", V3_ARRAY),
    ];
    let found = agreed_findings(
        &documents
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect::<Vec<_>>(),
    );
    assert_eq!(
        found[0].message(),
        "ignored the store key \"/t/u/zarr.json\": read as \"t/u/zarr.json\", it is below \
         \"t\", whose zarr.json is not JSON, so nothing under it is read"
    );
    // Consolidated metadata is read the same way, for a renamed key and a
    // plain one (#2469 note 2).
    for key in ["/t/u/.zarray", "t/u/.zarray"] {
        let zmetadata = format!(
            r#"{{"zarr_consolidated_format":1,"metadata":{{".zgroup":{{"zarr_format":2}},"t/.zarray":{V2_ARRAY},"{key}":{V2_ARRAY}}}}}"#
        );
        let documents = [(".zmetadata", zmetadata.as_str())];
        assert_eq!(
            listed(&documents),
            [(
                "zarr.key.path".to_string(),
                ReaderAction::Ignored,
                format!(".zmetadata: {key}")
            )]
        );
        let (refs, store) = readings(&documents, &[]);
        assert_eq!((refs.arrays.len(), store.arrays.len()), (1, 1));
        assert_eq!(refs.findings, store.findings);
    }
}

/// A key whose directory is a single `/` names the root. Where a walk reads
/// it as the root's, as from a `.zmetadata` that lists `/.zarray` and no
/// `.zarray`, both readers read the root array from it, with its chunks
/// under `/`; where a walk ignores it beside the root's own documents, both
/// list it as ignored (#2415).
#[test]
fn both_readers_read_a_root_stored_under_a_slash() {
    let zmetadata = |extra: &str| {
        format!(r#"{{"zarr_consolidated_format":1,"metadata":{{{extra}"/.zarray":{V2_BYTES}}}}}"#)
    };
    for extra in ["", r#"".zattrs":{"units":"K"},"#] {
        let zmetadata = zmetadata(extra);
        let doc = serde_json::json!({"version": 1, "refs": {
            ".zmetadata": zmetadata,
            "/0": ["s3://b/o", 0, 2],
        }});
        let refs = KerchunkRefs::parse(&doc.to_string()).unwrap();
        assert_eq!(refs.arrays(), [""]);
        let meta = refs.array("").unwrap();
        let item = refs.chunk_at("", &meta, &[0]).unwrap().expect("planned");
        assert_eq!(
            (
                item.key.as_str(),
                item.range.http_range_header().unwrap().as_deref()
            ),
            ("s3://b/o", Some("bytes=0-1"))
        );
        let planned = fieldglass_fetchplan::Manifest::items(&refs);
        assert_eq!(planned.len(), 1);
        assert_eq!(
            planned[0].address,
            fieldglass_fetchplan::Address::Chunk {
                array: String::new(),
                index: vec![0]
            }
        );
        let found = refs.findings();
        let mut objects = KerchunkObjects::new(refs);
        objects.insert("s3://b/o", b"AB".to_vec());
        let store = ZarrStore::open(objects).unwrap();
        let values = store
            .read_region("", std::slice::from_ref(&(0..2)))
            .unwrap();
        assert_eq!(values, [Some(65.0), Some(66.0)]);
        assert_eq!(found, store.findings(), "{extra}");
    }
    // Beside the root's own document a walk ignores it, and both say so.
    let ignored = |object: &str| {
        (
            "zarr.key.path".to_string(),
            ReaderAction::Ignored,
            object.to_string(),
        )
    };
    for documents in [
        vec![V2_ROOT, ("/.zarray", V2_ARRAY)],
        vec![V2_ROOT, ("/.zattrs", "[]")],
    ] {
        let found = listed(&documents);
        assert_eq!(found, [ignored(documents[1].0)]);
        let (refs, store) = readings(&documents, &[""]);
        assert_eq!(refs, store);
        assert!(store.arrays.is_empty());
    }
    assert_eq!(
        listed(&[V3_ROOT, ("/zarr.json", V3_ARRAY)]),
        [ignored("/zarr.json")]
    );
    // Below a root array a walk does not reach it at all.
    assert!(listed(&[(".zarray", V2_ARRAY), ("/.zgroup", "{}")]).is_empty());
    assert!(listed(&[("zarr.json", V3_ARRAY), ("/zarr.json", "{}")]).is_empty());
}

/// A v3 store reads no `.zarray`, so one does not take a node's name from a
/// `zarr.json` that renames to it.
#[test]
fn a_v3_walk_names_no_node_for_a_zarray() {
    let documents = [V3_ROOT, ("t/.zarray", V2_ARRAY), ("/t/zarr.json", V3_ARRAY)];
    assert_eq!(
        listed(&documents),
        [(
            "zarr.key.path".to_string(),
            ReaderAction::Repaired,
            "/t/zarr.json".to_string()
        )]
    );
    let (refs, store) = readings(&documents, &["t", "/t"]);
    assert_eq!(refs.arrays, [("/t".to_string(), 3)]);
    assert_eq!(store.arrays, [("t".to_string(), 3)]);
}

/// The directory `/` is the root's child, and a walk that meets an array
/// there, or a `zarr.json` it cannot read, ignores it beside the root and
/// reads nothing below it. Neither does `KerchunkRefs` (#2415).
#[test]
fn both_readers_read_nothing_below_a_slash_leaf() {
    let ignored = |object: &str| {
        (
            "zarr.key.path".to_string(),
            ReaderAction::Ignored,
            object.to_string(),
        )
    };
    for documents in [
        [
            V3_ROOT,
            ("/zarr.json", V3_ARRAY),
            ("/a/zarr.json", V3_ARRAY),
        ],
        [
            V3_ROOT,
            ("/zarr.json", "not json"),
            ("/a/zarr.json", V3_ARRAY),
        ],
        [V2_ROOT, ("/.zarray", V2_ARRAY), ("/a/.zarray", V2_ARRAY)],
        [V2_ROOT, ("/.zarray", "not json"), ("/a/.zarray", V2_ARRAY)],
    ] {
        assert_eq!(
            listed(&documents),
            [ignored(documents[1].0)],
            "{documents:?}"
        );
        let (refs, store) = readings(&documents, &["/a"]);
        assert_eq!(refs, store, "{documents:?}");
        assert!(store.arrays.is_empty(), "{documents:?}");
    }
    // Below a group there it is read.
    let documents = [
        V3_ROOT,
        ("/zarr.json", r#"{"zarr_format":3,"node_type":"group"}"#),
        ("/a/zarr.json", V3_ARRAY),
    ];
    let (refs, store) = readings(&documents, &["/a"]);
    assert_eq!(refs.findings, store.findings);
    assert_eq!((refs.arrays.len(), store.arrays.len()), (1, 1));
}

/// A reference key `/` is an object named by the directory `/`, not a
/// directory below it, so a walk does not descend `/` again and again until
/// it gives up on the store (#2415).
#[test]
fn a_key_that_ends_in_its_directory_is_not_walked_into() {
    for documents in [
        [V2_ROOT, ("/", "x"), ("a/.zarray", V2_ARRAY)],
        [V3_ROOT, ("/", "x"), ("a/zarr.json", V3_ARRAY)],
        [V2_ROOT, ("//", "x"), ("a/.zarray", V2_ARRAY)],
        [V3_ROOT, ("a/zarr.json/", "x"), ("a/zarr.json", V3_ARRAY)],
    ] {
        let (refs, store) = readings(&documents, &["a"]);
        assert_eq!(refs, store, "{documents:?}");
        assert_eq!(named(&store), ["a"], "{documents:?}");
    }
}

/// The branches that tell the directory `/` from the root (#2415).
#[test]
fn both_readers_tell_the_slash_directory_from_the_root() {
    let ignored = |object: &str| {
        (
            "zarr.key.path".to_string(),
            ReaderAction::Ignored,
            object.to_string(),
        )
    };
    let longer = V2_ARRAY.replace(r#""shape":[4]"#, r#""shape":[6]"#);
    // A `.zmetadata` with both a root `.zarray` and `/.zarray`: the root's
    // own is read, and `/` is ignored, not read as the root.
    let zmetadata = format!(
        r#"{{"zarr_consolidated_format":1,"metadata":{{".zarray":{V2_ARRAY},"/.zarray":{longer}}}}}"#
    );
    let documents = [(".zmetadata", zmetadata.as_str())];
    assert_eq!(listed(&documents), [ignored(".zmetadata: /.zarray")]);
    let refs = inline_refs(&documents);
    assert_eq!(refs.array("").unwrap().grid().shape(), [4]);
    // Under consolidated metadata `/` is listed even when the root, written
    // inline, is an array: no walk descends here.
    let zmetadata = format!(
        r#"{{"zarr_consolidated_format":1,"metadata":{{".zarray":{V2_ARRAY},"/.zattrs":[]}}}}"#
    );
    let documents = [(".zmetadata", zmetadata.as_str()), (".zarray", V2_ARRAY)];
    assert_eq!(listed(&documents), [ignored(".zmetadata: /.zattrs")]);
    // Nor is anything under `/` unreached when the `/` beside `.zmetadata`
    // is an array: `/` is ignored for the root's own `.zgroup`, so `/a` is
    // below no array.
    let zmetadata = format!(
        r#"{{"zarr_consolidated_format":1,"metadata":{{".zgroup":{{"zarr_format":2}},"/.zarray":{V2_ARRAY},"/a/.zarray":{V2_ARRAY}}}}}"#
    );
    let documents = [(".zmetadata", zmetadata.as_str()), ("/.zarray", V2_ARRAY)];
    assert_eq!(inline_refs(&documents).arrays(), ["/a"]);
    let (refs, store) = readings(&documents, &["/a"]);
    assert_eq!(refs.findings, store.findings);
    assert_eq!(named(&store), ["a"]);
    // A key that only ends in a document's name is in no directory of it.
    let documents = [V3_ROOT, ("xzarr.json", "{}"), ("a/zarr.json", V3_ARRAY)];
    assert!(listed(&documents).is_empty());
    let (refs, store) = readings(&documents, &["a"]);
    assert_eq!(refs, store);
    // A directory ignored for another of its name is not an array to the
    // names below it: `/t/` gives way to the group `t/`, and `t/u` is read.
    let documents = [
        V2_ROOT,
        ("t/.zgroup", r#"{"zarr_format":2}"#),
        ("/t/.zarray", V2_ARRAY),
        ("t/u/.zarray", V2_ARRAY),
    ];
    assert_eq!(listed(&documents), [ignored("/t/.zarray")]);
    let (refs, store) = readings(&documents, &["t/u"]);
    assert_eq!(refs, store);
    assert_eq!(named(&store), ["t/u"]);
}

/// The most segments a node's path may have and still be in a walk's tree
/// (#2473).
const DEPTH_LIMIT: usize = 128;

/// `name`, `depth` times over, joined by `/`.
fn chain(name: &str, depth: usize) -> String {
    vec![name; depth].join("/")
}

/// Each depth-limit finding's object.
fn too_deep(findings: &[Finding]) -> Vec<String> {
    findings
        .iter()
        .filter(|f| f.rule().id() == "fieldglass.zarr.depth-limit")
        .map(about)
        .collect()
}

/// A key 10,000 segments deep in a reference document opens as a store,
/// under consolidated metadata of either edition (#2473): the array there
/// is left out by name, and the group is a finding of both readers.
/// `KerchunkRefs` still addresses the array, as it builds no tree.
#[test]
fn a_ten_thousand_deep_key_opens_and_both_readers_agree() {
    let deep = chain("x", 10_000);
    let group = chain("y", 10_000);
    let zmetadata = format!(
        r#"{{"zarr_consolidated_format":1,"metadata":{{".zgroup":{{"zarr_format":2}},"{deep}/.zarray":{V2_ARRAY},"{group}/.zgroup":{{"zarr_format":2}}}}}}"#
    );
    let v3_root = format!(
        r#"{{"zarr_format":3,"node_type":"group","consolidated_metadata":{{"metadata":{{"{deep}":{V3_ARRAY},"{group}":{{"zarr_format":3,"node_type":"group"}}}}}}}}"#
    );
    let cases = [
        (
            vec![(".zmetadata", zmetadata.as_str()), V2_ROOT],
            format!(".zmetadata: {group}/.zgroup"),
        ),
        (
            vec![("zarr.json", v3_root.as_str())],
            format!("zarr.json: {group}"),
        ),
    ];
    for (documents, ignored) in cases {
        let found = listed(&documents);
        assert_eq!(found.len(), 1, "{found:?}");
        let (refs, store) = readings(&documents, &[&deep]);
        assert_eq!(too_deep(&store.findings), [ignored]);
        assert!(store.arrays.is_empty());
        assert_eq!(store.refused.len(), 1);
        assert_eq!(store.refused[0].0, deep);
        assert!(store.refused[0].1.contains("10000 segments"));
        assert_eq!(named(&refs), std::slice::from_ref(&deep));
    }

    // Walked, the store is refused, as a walk lists at most 4,096
    // directories that are not arrays, and does not abort.
    let key = format!("{deep}/.zarray");
    let refs = inline_refs(&[V2_ROOT, (&key, V2_ARRAY)]);
    let refused = ZarrStore::open(KerchunkObjects::<Vec<u8>>::new(refs));
    assert!(refused.is_err());
}

/// Walked, past the limit, both readers ignore the group with the same
/// finding in the same place, and read nothing below it, as the walk
/// lists nothing there (#2479). An array past the limit that is not below
/// such a group is left out of the tree, with no finding.
#[test]
fn both_readers_ignore_a_group_past_the_depth_limit() {
    let past = chain("a", DEPTH_LIMIT + 1);
    for (root, file, array) in [
        (V2_ROOT, ".zgroup", V2_ARRAY),
        (V3_ROOT, "zarr.json", V3_ARRAY),
    ] {
        let group = if file == ".zgroup" {
            r#"{"zarr_format":2}"#
        } else {
            r#"{"zarr_format":3,"node_type":"group"}"#
        };
        let array_file = if file == ".zgroup" {
            ".zarray"
        } else {
            "zarr.json"
        };
        // A group at every level to the limit and one past it, the one past
        // it with no zarr_format, and a group, an array and a document that
        // is not JSON below that. Beside it, an array past the limit.
        let mut documents: Vec<(String, String)> = vec![(root.0.into(), root.1.into())];
        for depth in 1..=DEPTH_LIMIT + 2 {
            let body = if depth > DEPTH_LIMIT { "{}" } else { group };
            documents.push((format!("{}/{file}", chain("a", depth)), body.into()));
        }
        documents.push((format!("{past}/b/{array_file}"), array.into()));
        documents.push((format!("{past}/c/{array_file}"), "not json".into()));
        let beside = format!("{}/t", chain("a", DEPTH_LIMIT));
        documents.push((format!("{beside}/{array_file}"), array.into()));
        let found = agreed_findings(&documents);
        assert_eq!(too_deep(&found), [format!("{past}/{file}")], "{file}");
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].message().ends_with("so nothing below it is read"),
            "{}",
            found[0].message()
        );
        let documents: Vec<(&str, &str)> = documents
            .iter()
            .map(|(key, body)| (key.as_str(), body.as_str()))
            .collect();
        let store = opened(&documents);
        assert!(store.group().arrays_qualified().is_empty());
        let left_out: Vec<String> = store.left_out().into_iter().map(|l| l.name).collect();
        assert_eq!(left_out, [beside], "{file}");
    }
}

/// A walked reference set 5,000 directories deep, with a group at every
/// level and an array at the bottom, opens as a store in either edition,
/// and both readers give the one finding at the first group past the
/// limit, where the walk stops (#2479). Before, the walk listed 4,096
/// directories and refused the store.
#[test]
fn both_readers_stop_a_walk_at_the_first_group_past_the_depth_limit() {
    for (root, file, group, array, array_file) in [
        (
            V2_ROOT,
            ".zgroup",
            r#"{"zarr_format":2}"#,
            V2_ARRAY,
            ".zarray",
        ),
        (
            V3_ROOT,
            "zarr.json",
            r#"{"zarr_format":3,"node_type":"group"}"#,
            V3_ARRAY,
            "zarr.json",
        ),
    ] {
        let mut documents: Vec<(String, String)> = vec![(root.0.into(), root.1.into())];
        let mut path = String::new();
        for _ in 0..5_000 {
            if !path.is_empty() {
                path.push('/');
            }
            path.push('a');
            documents.push((format!("{path}/{file}"), group.into()));
        }
        documents.push((format!("{path}/t/{array_file}"), array.into()));
        let found = agreed_findings(&documents);
        let stop = format!("{}/{file}", chain("a", DEPTH_LIMIT + 1));
        assert_eq!(too_deep(&found), [stop], "{file}");
        assert_eq!(found.len(), 1, "{file}: {found:?}");
    }
}

/// What a walk never reaches below the group it stops at takes no part in
/// which of two keys naming one node is read, in both readers (#2479). A
/// group below the stop would have been read over the same node's renamed
/// key, which is now read, past the limit, as a group of its own. A
/// renamed group beside the stop that names the stop's node is ignored as
/// before.
#[test]
fn both_readers_leave_what_is_below_the_stop_out_of_the_renaming() {
    for (root, file, group) in [
        (V2_ROOT, ".zgroup", r#"{"zarr_format":2}"#),
        (
            V3_ROOT,
            "zarr.json",
            r#"{"zarr_format":3,"node_type":"group"}"#,
        ),
    ] {
        let mut documents: Vec<(String, String)> = vec![(root.0.into(), root.1.into())];
        for depth in 1..=DEPTH_LIMIT + 1 {
            documents.push((format!("{}/{file}", chain("a", depth)), group.into()));
        }
        let stop = chain("a", DEPTH_LIMIT + 1);
        let below = format!("{stop}/x/{file}");
        // Under `/`, whose directories hold no document, so it is reached.
        let renamed = format!("/{stop}/x/{file}");
        // Beside the stop, under a directory that holds no document.
        let beside = format!("{}//a/{file}", chain("a", DEPTH_LIMIT));
        for key in [&below, &renamed, &beside] {
            documents.push((key.clone(), group.into()));
        }
        let found = agreed_findings(&documents);
        let mut deep = too_deep(&found);
        deep.sort();
        let mut expected = vec![format!("{stop}/{file}"), renamed.clone()];
        expected.sort();
        assert_eq!(deep, expected, "{file}: {found:?}");
        let ignored: Vec<&str> = found
            .iter()
            .filter(|f| f.rule().id() == "zarr.key.path")
            .map(|f| f.object().unwrap_or_default())
            .collect();
        assert_eq!(ignored, [beside.as_str()], "{file}: {found:?}");
    }
}

/// A reference document goes through the store's own walk, read as a
/// reference: a dimension is as long as its longest axis, a coordinate's
/// included, and an array shorter than it is on it at its length (#2694,
/// #2746), where a directory lists the longer arrays on anonymous axes
/// (#2459). A name in the group `g` that the root declares at another
/// length is `g`'s own, as a directory reads it, so `g/r`'s 9 values are on
/// a `g/x` of 9 and the root's `x` stays 5 (#2751, #2776). Only `twice`,
/// which names `z` for axes of two lengths, is on anonymous axes.
/// Each reads its own values. The document is `tests/fixtures/zarr/clash_v2.kerchunk.json`,
/// of `fieldglass-zarr`'s `clash_v2` store, written by
/// `tools/build_zarr_dimension_clash_fixtures.py`, every chunk inline, so no
/// object is fetched.
#[test]
fn an_array_on_a_dimension_of_another_length_is_listed_on_its_own_axes() {
    let text = include_str!("fixtures/zarr/clash_v2.kerchunk.json");
    let objects: KerchunkObjects<Vec<u8>> =
        KerchunkObjects::new(KerchunkRefs::parse(text).expect("the document parses"));
    assert!(objects.urls().is_empty(), "every chunk is inline");
    let store = ZarrStore::open(objects).expect("a reference document is a store");
    assert!(store.left_out().is_empty(), "{:?}", store.left_out());
    // Every chunk inline, with no range in the document: a Zarr store's
    // chunks, which read as the store's own read reads them, so a
    // `fill_value` of 0 is no file's default (#2785).
    assert!(
        store
            .findings()
            .iter()
            .all(|f| f.rule().id() != "zarr.reference.fill-value"),
        "{:?}",
        store.findings()
    );
    let note = |clause: &str| {
        format!("attribute \"_ARRAY_DIMENSIONS\" not read: {clause}, so its axes are unnamed.")
    };
    // (array, axes, note, base of its values)
    let cases = [
        ("a", vec!["x"], None, 10),
        ("x", vec!["x"], None, 0),
        (
            "twice",
            vec!["phony_dim_1", "phony_dim_2"],
            Some(note(
                r#"it names its dimension "z" for axes of 2 and 3 values"#,
            )),
            300,
        ),
        ("wide", vec!["x", "y"], None, 400),
        ("g/q", vec!["t"], None, 600),
        ("grid", vec!["x", "y"], None, 100),
        ("g/p", vec!["t"], None, 500),
        ("g/r", vec!["x"], None, 700),
        ("phony_named", vec!["phony_dim_0"], None, 200),
    ];
    let mut dims: Vec<_> = store
        .group()
        .dimensions
        .iter()
        .map(|d| (d.name.as_str(), d.length))
        .collect();
    dims.sort_unstable();
    assert_eq!(
        dims,
        [
            ("phony_dim_0", 7),
            ("phony_dim_1", 2),
            ("phony_dim_2", 3),
            ("x", 5),
            ("y", 6)
        ]
    );
    let tree = store.group().dimensions_qualified();
    let g_x = tree.iter().find(|(name, _)| name == "g/x");
    assert_eq!(g_x.map(|(_, d)| d.length), Some(9), "{tree:?}");
    for (name, axes, want, base) in cases {
        let array = store.array(name).expect("listed");
        assert_eq!(array.dimensions, axes, "{name}");
        assert_eq!(store.attributes_not_read(name), want, "{name}");
        // Its own shape, which a short one's chunk grid keeps: `grid` is
        // 3 x 4 there, listed 5 x 6, `x` 3, listed 5, and `g/p` 2, listed 4.
        let shape = array.chunk_grid.as_ref().expect("chunked").shape().to_vec();
        let region: Vec<_> = shape.iter().map(|n| 0..*n).collect();
        let count: u64 = shape.iter().product();
        let expected: Vec<Option<f64>> = (0..count).map(|i| Some((base + i) as f64)).collect();
        assert_eq!(
            store
                .read_region(name, &region)
                .expect("every chunk is inline"),
            expected,
            "{name}"
        );
    }
}

/// A finding about an entry of a v2 `.zmetadata`, or its key, names the
/// `.zmetadata` as its object to both readers, with the entry's store key in
/// its message, whether the store holds only the `.zmetadata` or each
/// document under its own key too, which neither reads (#2577). With no
/// `.zmetadata`, each finding names the document's own key.
#[test]
fn both_readers_name_the_zmetadata_for_its_entries() {
    let unstated = V2_ARRAY.replace(r#""zarr_format":2,"#, "");
    let deep = format!("{}/.zgroup", chain("d", 129));
    let entries: Vec<(String, String)> = [
        (".zgroup", "{}"),
        ("a/.zarray", unstated.as_str()),
        ("g/.zgroup", r#"{"zarr_format":2}"#),
        ("g/.zattrs", "5"),
        ("v/.zgroup", r#"{"zarr_format":3}"#),
        ("/t/.zarray", V2_ARRAY),
        ("t/u/.zarray", V2_ARRAY),
        ("x/.zarray", V2_ARRAY),
        ("x//.zarray", V2_ARRAY),
        (deep.as_str(), r#"{"zarr_format":2}"#),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    let metadata: Vec<String> = entries
        .iter()
        .map(|(k, v)| format!("{}:{v}", serde_json::to_string(k).unwrap()))
        .collect();
    let zmetadata = format!(r#"{{"metadata":{{{},"//":{{}}}}}}"#, metadata.join(","));
    let only = vec![(".zmetadata".to_string(), zmetadata)];
    let found = agreed_findings(&only);
    let at = |rule: &str, about: &str| (rule.to_string(), about.to_string());
    let entry = |rule: &str, key: &str| at(rule, &format!(".zmetadata: {key}"));
    assert_eq!(
        ids(&found),
        [
            at("zarr.consolidated.format", ".zmetadata"),
            entry("zarr.key.path", "//"),
            entry("zarr.metadata.zarr-format", ".zgroup"),
            entry("zarr.key.path", "/t/.zarray"),
            entry("zarr.metadata.zarr-format", "a/.zarray"),
            entry("fieldglass.zarr.depth-limit", &deep),
            entry("zarr.attributes.object", "g/.zattrs"),
            entry("zarr.key.path", "t/u/.zarray"),
            entry("zarr.metadata.zarr-format", "v/.zgroup"),
            entry("zarr.key.path", "x//.zarray"),
        ]
    );
    assert!(
        found.iter().all(|f| f.object() == Some(".zmetadata")),
        "{found:?}"
    );

    let mut both = only.clone();
    both.extend(entries.iter().cloned());
    assert_eq!(agreed_findings(&both), found);

    let walked: Vec<(String, String)> = entries[..4].to_vec();
    assert_eq!(
        ids(&agreed_findings(&walked)),
        [
            at("zarr.metadata.zarr-format", ".zgroup"),
            at("zarr.metadata.zarr-format", "a/.zarray"),
            at("zarr.attributes.object", "g/.zattrs"),
        ]
    );
}

/// A `fill_value` that is no value of the array's data type is a
/// `zarr.metadata.fill-value` finding to both readers, named as the walk
/// names the document (#2619): its own key, the `.zmetadata`, or a v3
/// root's `zarr.json` with the entry's path as written there.
#[test]
fn both_readers_find_a_fill_value_of_no_value_of_its_type() {
    let bad = V2_ARRAY.replace(r#""dtype":"<f4""#, r#""dtype":"<i2""#);
    let bad = bad.replace(r#""fill_value":null"#, r#""fill_value":40000"#);
    let v3_bad = V3_ARRAY
        .replace(r#""data_type":"float32""#, r#""data_type":"int16""#)
        .replace(r#""fill_value":0"#, r#""fill_value":40000"#);
    let fill = |documents: &[(&str, &str)]| -> Vec<(String, String)> {
        let documents: Vec<(String, String)> = documents
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        agreed_findings(&documents)
            .into_iter()
            .filter(|f| f.rule().id() == "zarr.metadata.fill-value")
            .map(|f| {
                (
                    f.object().unwrap_or_default().to_string(),
                    f.message().to_string(),
                )
            })
            .collect()
    };
    let walked = fill(&[V2_ROOT, ("a/.zarray", &bad)]);
    assert_eq!(walked.len(), 1);
    assert_eq!(walked[0].0, "a/.zarray");
    let v3 = fill(&[V3_ROOT, ("a/zarr.json", &v3_bad)]);
    assert_eq!(v3.len(), 1);
    assert_eq!(v3[0].0, "a/zarr.json");
    let zmetadata = format!(
        r#"{{"zarr_consolidated_format":1,"metadata":{{".zgroup":{{"zarr_format":2}},"a/.zarray":{bad}}}}}"#
    );
    let consolidated = fill(&[(".zmetadata", &zmetadata)]);
    assert_eq!(consolidated.len(), 1);
    assert_eq!(consolidated[0].0, ".zmetadata");
    let root = format!(
        r#"{{"zarr_format":3,"node_type":"group","consolidated_metadata":{{"kind":"inline","must_understand":false,"metadata":{{"/a":{v3_bad}}}}}}}"#
    );
    let entry = fill(&[("zarr.json", &root)]);
    assert_eq!(entry.len(), 1);
    assert_eq!(entry[0].0, "zarr.json");
    assert!(
        entry[0].1.contains(r#"entry "/a" of "zarr.json""#),
        "{entry:?}"
    );
    // An array the walk leaves out, its `shape` no list, has none.
    let unreadable = v3_bad.replace(r#""shape":[4]"#, r#""shape":"x""#);
    assert_ne!(unreadable, v3_bad);
    assert!(fill(&[V3_ROOT, ("a/zarr.json", &unreadable)]).is_empty());
    // A `float32` fill read as the zero it rounds to (#2663), which masks
    // every stored zero as a v2 array's `_FillValue`, and is said only
    // then, not when a `.zattrs` states one of its own; and a string fill,
    // written in its quotes.
    let tiny = V2_ARRAY.replace(r#""fill_value":null"#, r#""fill_value":1e-46"#);
    let zeroed = fill(&[V2_ROOT, ("a/.zarray", &tiny)]);
    assert_eq!(zeroed.len(), 1);
    assert!(
        zeroed[0].1.ends_with(
            "rounds to 0 in its data type, so it is read as 0, and as the \
             array's _FillValue it masks every stored zero in a physical read"
        ),
        "{zeroed:?}"
    );
    let own = fill(&[
        V2_ROOT,
        ("a/.zarray", &tiny),
        ("a/.zattrs", r#"{"_FillValue":2}"#),
    ]);
    // Its own `_FillValue` takes the fill's place, so 0 hides nothing.
    assert!(own.is_empty(), "{own:?}");
    let text = v3_bad.replace(r#""fill_value":40000"#, r#""fill_value":"100""#);
    let quoted = fill(&[V3_ROOT, ("a/zarr.json", &text)]);
    assert!(
        quoted[0].1.starts_with(r#"the fill_value "100" in"#),
        "{quoted:?}"
    );
    // A fill too small for a double, 1e-400, read as 0 and said as written,
    // from a node's own document and from a `.zmetadata` alike (#2693); and
    // a v3 integer fill written with an exponent, said as written (#2701).
    let underflow = V2_ARRAY
        .replace(r#""dtype":"<f4""#, r#""dtype":"<f8""#)
        .replace(r#""fill_value":null"#, r#""fill_value":1e-400"#);
    let starts = "the fill_value 1e-400 in";
    let own = fill(&[V2_ROOT, ("a/.zarray", &underflow)]);
    assert_eq!(own.len(), 1);
    assert!(own[0].1.starts_with(starts), "{own:?}");
    let zmetadata = format!(
        r#"{{"zarr_consolidated_format":1,"metadata":{{".zgroup":{{"zarr_format":2}},"a/.zarray":{underflow}}}}}"#
    );
    let consolidated = fill(&[(".zmetadata", &zmetadata)]);
    assert_eq!(consolidated.len(), 1);
    assert!(consolidated[0].1.starts_with(starts), "{consolidated:?}");
    let refs = inline_refs(&[V2_ROOT, ("a/.zarray", &underflow)]);
    assert_eq!(refs.array("a").expect("listed").fill_value(), Some(0.0));
    let exponent = v3_bad.replace(r#""fill_value":40000"#, r#""fill_value":1e2"#);
    let respelled = fill(&[V3_ROOT, ("a/zarr.json", &exponent)]);
    assert_eq!(respelled.len(), 1);
    assert!(
        respelled[0].1.starts_with("the fill_value 1e2 in")
            && respelled[0].1.ends_with("it is read as 100"),
        "{respelled:?}"
    );
    let root = format!(
        r#"{{"zarr_format":3,"node_type":"group","consolidated_metadata":{{"kind":"inline","must_understand":false,"metadata":{{"a":{exponent}}}}}}}"#
    );
    let entry = fill(&[("zarr.json", &root)]);
    assert_eq!(entry.len(), 1);
    assert!(entry[0].1.starts_with("the fill_value 1e2 in"), "{entry:?}");
    // On an integer type, 1e-400 is a fraction, no value of it.
    let tiny = v3_bad.replace(r#""fill_value":40000"#, r#""fill_value":1e-400"#);
    let refs = inline_refs(&[V3_ROOT, ("a/zarr.json", &tiny)]);
    assert_eq!(refs.array("a").expect("listed").fill_value(), None);
}

/// A region with an empty axis gives an array read at a longer shape than
/// its own the answer any other array gives (#2694): the axes are checked in
/// order and the first empty one makes the region empty, so an axis past
/// the end after it is not refused. `grid` is read 3 x 6 over its own
/// 3 x 4; `wide` is on its own axes.
#[test]
fn an_empty_axis_reads_the_same_on_an_array_read_longer() {
    let text = include_str!("fixtures/zarr/clash_v2.kerchunk.json");
    let objects: KerchunkObjects<Vec<u8>> =
        KerchunkObjects::new(KerchunkRefs::parse(text).expect("the document parses"));
    let store = ZarrStore::open(objects).expect("a reference document is a store");
    for region in [[1..1, 0..99], [0..3, 2..2], [5..5, 0..99]] {
        let read = |name: &str| {
            store
                .read_region(name, &region)
                .map_err(|e| e.to_string())
                .map(|values| values.len())
        };
        let keys = |name: &str| {
            store
                .chunk_keys(name, &region)
                .map_err(|e| e.to_string())
                .map(|keys| keys.len())
        };
        assert_eq!(read("grid"), read("wide"), "{region:?}");
        assert_eq!(keys("grid"), keys("wide"), "{region:?}");
    }
    let region = [1..1, 0..99];
    assert_eq!(store.read_region("grid", &region).unwrap(), []);
    assert!(store.chunk_keys("grid", &region).unwrap().is_empty());
}

/// A range that starts after it ends, on any axis, is refused as the
/// caller's request by every entry of a store over a reference document that
/// takes a region (#2748): on an array read longer than its own shape,
/// whose region is checked against the longer one, and on one read at its
/// own. The plans of a document's own `chunks_covering` refuse it too, as
/// the chunk grid does. A range that starts where it ends is still empty.
#[test]
#[allow(clippy::reversed_empty_ranges)]
fn a_range_that_runs_backward_is_refused_on_any_axis() {
    use fieldglass_core::array::ArrayError;
    let text = include_str!("fixtures/zarr/clash_v2.kerchunk.json");
    let refs = KerchunkRefs::parse(text).expect("the document parses");
    let objects: KerchunkObjects<Vec<u8>> = KerchunkObjects::new(refs.clone());
    let store = ZarrStore::open(objects).expect("a reference document is a store");
    let every = |name: &str, region: &[std::ops::Range<u64>]| {
        vec![
            ("read_region", store.read_region(name, region).map(drop)),
            (
                "read_region_physical",
                store.read_region_physical(name, region).map(drop),
            ),
            ("chunk_keys", store.chunk_keys(name, region).map(drop)),
            ("shard_indexes", store.shard_indexes(name, region).map(drop)),
            (
                "inner_chunk_ranges",
                store.inner_chunk_ranges(name, region).map(drop),
            ),
            ("unfetched_for", store.unfetched_for(name, region).map(drop)),
            (
                "unfetched_keys_for",
                store.unfetched_keys_for(name, region).map(drop),
            ),
        ]
    };
    // `grid` is read 3 x 6 over its own 3 x 4; `wide` is on its own axes.
    for name in ["grid", "wide"] {
        for (region, axis) in [
            ([2..1, 0..4], 0),
            ([0..3, 3..1], 1),
            ([1..1, 3..1], 1),
            ([0..3, 9..8], 1),
        ] {
            let range = &region[axis];
            let said = format!(
                "the range {}..{} on axis {axis} runs backward",
                range.start, range.end
            );
            for (entry, answer) in every(name, &region) {
                let err = answer.expect_err(&format!("{entry} {name} {region:?}"));
                match err.kind() {
                    FieldglassError::InvalidRequest { detail, .. } => {
                        assert!(detail.contains(&said), "{entry}: {detail}");
                    }
                    other => panic!("{entry} {name} {region:?}: {other:?}"),
                }
            }
        }
        for region in [[1..1, 0..4], [0..3, 2..2]] {
            for (entry, answer) in every(name, &region) {
                answer.unwrap_or_else(|e| panic!("{entry} {name} {region:?}: {e}"));
            }
            assert!(store.read_region(name, &region).unwrap().is_empty());
        }
    }
    let meta = refs.array("wide").expect("the array's metadata is inline");
    match refs.chunks_covering("wide", &meta, &[0..3, 3..1]) {
        Err(FetchPlanError::Array(ArrayError::RangeRunsBackward {
            axis, start, end, ..
        })) => assert_eq!((axis, start, end), (1, 3, 1)),
        other => panic!("not RangeRunsBackward: {other:?}"),
    }
    assert!(
        refs.chunks_covering("wide", &meta, &[0..3, 2..2])
            .unwrap()
            .is_empty()
    );
}

/// Each `zarr.metadata.json` finding's object, variable and found (#2800).
fn non_finite(found: &[Finding]) -> Vec<(String, Option<String>, String)> {
    found
        .iter()
        .filter(|f| f.rule().id() == "zarr.metadata.json")
        .map(|f| {
            (
                f.object().unwrap_or_default().to_string(),
                f.location().variable.clone(),
                f.found().unwrap_or_default().to_string(),
            )
        })
        .collect()
}

/// The attribute `name` of the array `array` a store over `refs` lists, as
/// text a test can compare, NaN included.
fn attribute(refs: KerchunkRefs, array: &str, name: &str) -> String {
    let store = ZarrStore::open(KerchunkObjects::<Vec<u8>>::new(refs)).expect("the store opens");
    let listed = store.group().arrays_qualified();
    let (_, described) = listed
        .iter()
        .find(|(n, _)| n == array)
        .unwrap_or_else(|| panic!("{array} is listed"));
    let value = described
        .attributes
        .iter()
        .find(|a| a.name == name)
        .map(|a| format!("{:?}", a.value));
    value.unwrap_or_else(|| panic!("{array} has {name}"))
}

/// Python's bare `NaN`, `Infinity` and `-Infinity` in an inline document are
/// read as a store reads them, by both readers, whichever document holds
/// them: a node's own, a v2 `.zmetadata`, or a v3 root's
/// `consolidated_metadata` (#2800). Each document that writes one is named.
#[test]
fn both_readers_read_a_bare_nan_in_any_inline_document() {
    let attrs = r#"{"_ARRAY_DIMENSIONS":["x"],"missing_value":[-999.0,NaN],"t":"NaN"}"#;
    let v3_array = V3_ARRAY.replace(
        r#""fill_value":0"#,
        r#""fill_value":0,"attributes":{"valid_max":Infinity}"#,
    );
    // Unconsolidated: each node's own document.
    let v2 = [V2_ROOT, ("a/.zarray", V2_ARRAY), ("a/.zattrs", attrs)];
    let found = agreed_findings(&v2.map(|(k, b)| (k.to_string(), b.to_string())));
    assert_eq!(
        non_finite(&found),
        [("a/.zattrs".into(), Some("a".into()), "NaN".into())]
    );
    let v3 = [V3_ROOT, ("a/zarr.json", v3_array.as_str())];
    let found = agreed_findings(&v3.map(|(k, b)| (k.to_string(), b.to_string())));
    assert_eq!(
        non_finite(&found),
        [("a/zarr.json".into(), Some("a".into()), "Infinity".into())]
    );
    assert_eq!(
        attribute(inline_refs(&v3), "a", "valid_max"),
        "Numbers([inf])"
    );

    // A node renamed below the array is ignored, below an array, by either
    // reader: the planner reads the array's inline `zarr.json` as the walk
    // does, not as a document that is no JSON.
    let group = r#"{"zarr_format":3,"node_type":"group"}"#;
    let below = [
        V3_ROOT,
        ("a/zarr.json", v3_array.as_str()),
        ("/a/b/zarr.json", group),
    ];
    let found = agreed_findings(&below.map(|(k, b)| (k.to_string(), b.to_string())));
    assert_eq!(
        non_finite(&found),
        [("a/zarr.json".into(), Some("a".into()), "Infinity".into())]
    );
    assert!(
        found
            .iter()
            .any(|f| f.object() == Some("/a/b/zarr.json") && f.message().contains("array")),
        "{found:?}"
    );

    // A v2 `.zmetadata`, whose entries a planner holds as text.
    let zmetadata = format!(
        r#"{{"zarr_consolidated_format":1,"metadata":{{".zgroup":{{"zarr_format":2}},
            "a/.zarray":{V2_ARRAY},"a/.zattrs":{attrs}}}}}"#
    );
    let consolidated = [
        V2_ROOT,
        (".zmetadata", zmetadata.as_str()),
        ("a/.zarray", V2_ARRAY),
    ];
    let found = agreed_findings(&consolidated.map(|(k, b)| (k.to_string(), b.to_string())));
    assert_eq!(
        non_finite(&found),
        [(".zmetadata".into(), Some("a".into()), "NaN".into())]
    );
    assert_eq!(
        attribute(inline_refs(&consolidated), "a", "missing_value"),
        "Numbers([-999.0, NaN])"
    );
    assert_eq!(
        attribute(inline_refs(&consolidated), "a", "t"),
        "Text(\"NaN\")"
    );

    // A v3 root's `consolidated_metadata`: the root writes none of its own.
    let root = format!(
        r#"{{"zarr_format":3,"node_type":"group","consolidated_metadata":{{"kind":"inline",
            "must_understand":false,"metadata":{{"a":{v3_array}}}}}}}"#
    );
    let consolidated = [("zarr.json", root.as_str()), ("a/zarr.json", V3_ARRAY)];
    let found = agreed_findings(&consolidated.map(|(k, b)| (k.to_string(), b.to_string())));
    assert_eq!(
        non_finite(&found),
        [("zarr.json".into(), Some("a".into()), "Infinity".into())]
    );
    // Its `consolidated_metadata` says which nodes there are, for both
    // readers, so a key below the array is no node of either.
    let stray = [
        ("zarr.json", root.as_str()),
        ("a/zarr.json", V3_ARRAY),
        ("a/b/zarr.json", group),
    ];
    let found = agreed_findings(&stray.map(|(k, b)| (k.to_string(), b.to_string())));
    assert!(
        found.iter().all(|f| f.object() != Some("a/b/zarr.json")),
        "{found:?}"
    );
    assert_eq!(
        attribute(inline_refs(&consolidated), "a", "valid_max"),
        "Numbers([inf])"
    );
}

/// A `refs` entry written as an object, as fsspec writes one out with
/// Python's `json`, may hold a bare `NaN`; anywhere else in the reference
/// document one is refused, as before (#2800).
#[test]
fn a_reference_reads_a_bare_nan_only_inside_an_inline_document() {
    let written = format!(
        r#"{{"version":1,"refs":{{".zgroup":{{"zarr_format":2}},"a/.zarray":{V2_ARRAY},
            "a/.zattrs":{{"_ARRAY_DIMENSIONS":["x"],"missing_value":NaN}}}}}}"#
    );
    let refs = KerchunkRefs::parse(&written).expect("parses");
    let found = refs.findings();
    assert_eq!(
        non_finite(&found),
        [("a/.zattrs".into(), Some("a".into()), "NaN".into())]
    );
    assert_eq!(attribute(refs, "a", "missing_value"), "Numbers([NaN])");

    for (what, doc) in [
        ("a version", r#"{"version":NaN,"refs":{}}"#),
        ("a URL", r#"{"version":1,"refs":{"a/0":[NaN]}}"#),
        ("an offset", r#"{"version":1,"refs":{"a/0":["u",NaN,4]}}"#),
        ("an entry", r#"{"version":1,"refs":{"a/0":NaN}}"#),
        (
            "a template",
            r#"{"version":1,"templates":{"u":NaN},"refs":{}}"#,
        ),
    ] {
        let refused = KerchunkRefs::parse(doc);
        assert!(
            matches!(&refused, Err(FetchPlanError::Document { detail, .. })
                if detail.contains("expected value")),
            "{what}: {refused:?}"
        );
    }
}
