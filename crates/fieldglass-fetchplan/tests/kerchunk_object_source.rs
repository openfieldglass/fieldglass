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
    assert!(objects.get("temp/0.0").is_err());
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
        .map(|f| {
            (
                f.rule().id().to_string(),
                f.object().unwrap_or_default().to_string(),
            )
        })
        .collect()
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

/// `KerchunkRefs` and a `ZarrStore` over the same reference document agree
/// on which arrays there are and which edition each is (#2370). Both pick
/// an array's document by the root's edition, `zarr.json` under a v3 root
/// and `.zarray` under a v2 one, and hold it to that edition. A document
/// at odds with its file name, or a v3 array that states no `node_type`,
/// is refused by both with the same words. A repair made to a document that
/// is then refused is a finding of both, and nothing under an array is an
/// array to either, unless consolidated metadata lists it (#2380).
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
        if document.contains(r#""zarr_format":4"#) {
            // The walk refuses the group's version, which `KerchunkRefs`,
            // having no groups, does not.
            assert!(refs.findings.is_empty(), "{refs:?}");
        } else {
            assert_eq!(refs.findings, store.findings, "{document}");
            assert!(!refs.findings.is_empty(), "{document}");
        }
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

    // Consolidated metadata says which nodes there are, so what it lists
    // under an array stays listed by both.
    let zmetadata = format!(
        r#"{{"zarr_consolidated_format":1,"metadata":{{".zarray":{V2_ARRAY},"t/.zarray":{V2_ARRAY}}}}}"#
    );
    let (refs, store) = both(&[
        (".zmetadata", &zmetadata),
        (".zarray", V2_ARRAY),
        ("t/.zarray", V2_ARRAY),
    ]);
    assert_eq!(refs, store);
    assert_eq!(refs.arrays.len(), 2);
    let consolidated = format!(
        r#"{{"consolidated_metadata":{{"kind":"inline","must_understand":false,"metadata":{{"t":{V3_ARRAY}}}}},{}"#,
        &V3_ARRAY[1..]
    );
    let (refs, store) = both(&[("zarr.json", &consolidated), ("t/zarr.json", V3_ARRAY)]);
    assert_eq!(refs, store);
    assert_eq!(refs.arrays.len(), 2);
    // So it does from a group that states no `zarr_format`, and from a root
    // array refused for its version.
    let metadata =
        format!(r#""consolidated_metadata":{{"metadata":{{"t":{V3_ARRAY},"t/u":{V3_ARRAY}}}}}"#);
    let group = format!(r#"{{"node_type":"group",{metadata}}}"#);
    let array = format!(r#"{{"zarr_format":4,"node_type":"array",{metadata}}}"#);
    for root in [&group, &array] {
        let (refs, store) = both(&[
            ("zarr.json", root),
            ("t/zarr.json", V3_ARRAY),
            ("t/u/zarr.json", V3_ARRAY),
        ]);
        assert_eq!(refs.arrays.len(), 2, "{root}");
        assert_eq!(refs.arrays, store.arrays, "{root}");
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
