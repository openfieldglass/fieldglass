//! A node nested deep in a store's paths (#2473).
//!
//! A store's tree is a `Group` holding `Group`s, so every reader of it, this
//! crate's builder and core's walks among them, goes one call deeper per
//! level. One crafted key nested thousands of segments deep used to
//! overflow the stack while the tree was built, which aborts the process: a
//! host cannot catch it. The tree now stops at 128 segments. An array
//! deeper than that is left out, and a group is ignored with a
//! `fieldglass.zarr.depth-limit` finding, so the store still opens.
//!
//! A walk lists nothing below such a group, so a walked store thousands of
//! levels deep opens after reading 129 of them (#2479).
//!
//! The 10,000-deep cases run on the test harness's own thread, as a host
//! would call the reader, so on a build without the limit they abort the
//! test binary rather than fail one test.

use fieldglass_core::array::{ArraySource, Group, LeftOutCause};
use fieldglass_core::bytes::MemoryObjects;
use fieldglass_core::testing::Recording;
use fieldglass_zarr::ZarrStore;
use serde_json::{Map, Value, json};

/// The most segments a node's path may have and still be in the tree.
const LIMIT: usize = 128;

/// The rule a group past the limit is ignored under.
const DEPTH_LIMIT: &str = "fieldglass.zarr.depth-limit";

/// `name`, `depth` times over, joined by `/`: a path of `depth` segments.
fn chain(name: &str, depth: usize) -> String {
    vec![name; depth].join("/")
}

fn v3_array() -> Value {
    json!({"zarr_format": 3, "node_type": "array", "shape": [2], "data_type": "uint8",
        "chunk_grid": {"name": "regular", "configuration": {"chunk_shape": [2]}},
        "chunk_key_encoding": {"name": "default"}, "fill_value": 7,
        "codecs": [{"name": "bytes"}], "dimension_names": ["x"]})
}

fn v3_group() -> Value {
    json!({"zarr_format": 3, "node_type": "group", "attributes": {}})
}

fn v2_array() -> Value {
    json!({"zarr_format": 2, "shape": [2], "chunks": [2], "dtype": "|u1",
        "compressor": null, "fill_value": 7, "filters": null, "order": "C"})
}

fn v2_group() -> Value {
    json!({"zarr_format": 2})
}

/// A v3 store whose root `zarr.json` consolidates `entries`, by path.
fn v3_consolidated(entries: &[(String, Value)]) -> MemoryObjects {
    let metadata: Map<String, Value> = entries.iter().cloned().collect();
    let root = json!({"zarr_format": 3, "node_type": "group", "attributes": {},
        "consolidated_metadata": {"kind": "inline", "must_understand": false,
            "metadata": metadata}});
    MemoryObjects::from_iter([("zarr.json", root.to_string().into_bytes())])
}

/// A v2 store whose `.zmetadata` holds `entries`, by store key.
fn v2_consolidated(entries: &[(String, Value)]) -> MemoryObjects {
    let mut metadata: Map<String, Value> = entries.iter().cloned().collect();
    metadata.insert(".zgroup".into(), v2_group());
    let zmetadata = json!({"zarr_consolidated_format": 1, "metadata": metadata});
    MemoryObjects::from_iter([
        (".zgroup", v2_group().to_string().into_bytes()),
        (".zmetadata", zmetadata.to_string().into_bytes()),
    ])
}

/// A store holding `documents` as they are, by store key, to be walked.
fn listed(documents: &[(String, Value)]) -> MemoryObjects {
    MemoryObjects::from_iter(
        documents
            .iter()
            .map(|(key, value)| (key.clone(), value.to_string().into_bytes())),
    )
}

/// How many levels of groups the tree has below its root, counted without
/// recursing.
fn tree_depth(root: &Group) -> usize {
    let mut deepest = 0;
    let mut stack = vec![(root, 0)];
    while let Some((group, depth)) = stack.pop() {
        deepest = deepest.max(depth);
        stack.extend(group.groups.iter().map(|g| (g, depth + 1)));
    }
    deepest
}

/// The objects of the store's depth-limit findings, and how many more each
/// last one counts.
fn deep_findings(store: &dyn ArraySource) -> (Vec<String>, u64) {
    let findings: Vec<_> = store
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == DEPTH_LIMIT)
        .collect();
    let unlisted = findings.last().map_or(0, |f| f.unlisted());
    let objects = findings.iter().map(about).collect();
    (objects, unlisted)
}

/// What a finding is about: its object, and for an entry of a v3 root's
/// `consolidated_metadata`, whose object is the root's `zarr.json`, the
/// entry's path as its message names it too, `zarr.json: d/d/...` (#2511).
/// So too for an entry of a v2 `.zmetadata`, which is its object, with the
/// entry's store key, `.zmetadata: d/d/.../.zgroup` (#2577).
fn about(finding: &fieldglass_core::Finding) -> String {
    let object = finding.object().unwrap_or_default();
    let message = finding.message();
    let entry = message
        .split_once("the consolidated_metadata entry \"")
        .and_then(|(_, rest)| rest.split_once("\" of \"zarr.json\""))
        .or_else(|| {
            message
                .split_once("the metadata entry \"")
                .and_then(|(_, rest)| rest.split_once("\" of \".zmetadata\""))
        });
    match entry {
        Some((path, _)) => format!("{object}: {path}"),
        None => object.to_string(),
    }
}

/// The names of the arrays the store leaves out for their depth.
fn left_out_deep(store: &dyn ArraySource) -> Vec<String> {
    store
        .left_out()
        .into_iter()
        .filter(|l| l.cause == LeftOutCause::Unsupported && l.reason.contains("deeper"))
        .map(|l| l.name)
        .collect()
}

/// A 10,000-deep key in consolidated metadata, an array's in one store and a
/// group's in another, opens in both editions, and so does a v2 group that
/// holds only a `.zattrs`. The array is left out by name,
/// the group is a finding, and the tree is the root alone.
#[test]
fn a_ten_thousand_deep_consolidated_key_opens() {
    let deep = chain("x", 10_000);
    let stores = [
        ("v3", v3_consolidated(&[(deep.clone(), v3_array())])),
        ("v3", v3_consolidated(&[(deep.clone(), v3_group())])),
        (
            "v2",
            v2_consolidated(&[(format!("{deep}/.zarray"), v2_array())]),
        ),
        (
            "v2",
            v2_consolidated(&[(format!("{deep}/.zgroup"), v2_group())]),
        ),
        // A v2 group may hold only a `.zattrs`.
        (
            "v2 .zattrs",
            v2_consolidated(&[(format!("{deep}/.zattrs"), json!({}))]),
        ),
    ];
    for (i, (edition, objects)) in stores.into_iter().enumerate() {
        // The first and third are arrays; the rest are groups.
        let store = ZarrStore::open(objects).unwrap_or_else(|e| panic!("{edition}: {e}"));
        let group = store.group();
        assert!(
            group.groups.is_empty() && group.arrays.is_empty(),
            "{edition}"
        );
        let (found, _) = deep_findings(&store);
        if i == 0 || i == 2 {
            assert_eq!(
                left_out_deep(&store),
                std::slice::from_ref(&deep),
                "{edition}"
            );
            assert!(found.is_empty(), "{edition}: {found:?}");
        } else {
            let key = match edition {
                "v3" => format!("zarr.json: {deep}"),
                "v2" => format!(".zmetadata: {deep}/.zgroup"),
                _ => format!(".zmetadata: {deep}/.zattrs"),
            };
            assert_eq!(found, [key], "{edition}");
            assert!(store.left_out().is_empty(), "{edition}");
        }
    }
}

/// A node whose path has 128 segments is read, and one with 129 is not:
/// the array is left out with why, and the group is ignored with a finding,
/// in either edition and whether the store is consolidated or walked.
/// Consolidated metadata lists every group below it, and each is a finding
/// too. A walk lists nothing below it, so a group there is not met, and the
/// finding says so (#2479).
#[test]
fn the_limit_is_128_segments() {
    let at = chain("a", LIMIT);
    let past = chain("b", LIMIT + 1);
    let group_at = chain("c", LIMIT);
    let group_past = chain("d", LIMIT + 1);
    let deeper = chain("d", LIMIT + 2);
    // A v2 group with only a `.zattrs`, past the limit.
    let attrs_past = chain("e", LIMIT + 1);

    // Every group above a node is stated, so a walked store has a document
    // in each directory it descends into.
    let ancestors = |leaf: &str, group: &dyn Fn(&str) -> (String, Value)| -> Vec<(String, Value)> {
        let segments: Vec<&str> = leaf.split('/').collect();
        (1..segments.len())
            .map(|n| group(&segments[..n].join("/")))
            .collect()
    };
    let v2_key = |path: &str| (format!("{path}/.zgroup"), v2_group());

    let mut v3: Vec<(String, Value)> = vec![
        (at.clone(), v3_array()),
        (past.clone(), v3_array()),
        (group_at.clone(), v3_group()),
        (group_past.clone(), v3_group()),
        (deeper.clone(), v3_group()),
    ];
    let mut v2: Vec<(String, Value)> = vec![
        (format!("{at}/.zarray"), v2_array()),
        (format!("{past}/.zarray"), v2_array()),
        (format!("{group_at}/.zgroup"), v2_group()),
        (format!("{group_past}/.zgroup"), v2_group()),
        (format!("{group_past}/.zattrs"), json!({})),
        (format!("{deeper}/.zgroup"), v2_group()),
        (format!("{attrs_past}/.zattrs"), json!({})),
    ];
    for leaf in [&at, &past, &group_at, &deeper] {
        v3.extend(ancestors(leaf, &|p| (p.to_string(), v3_group())));
        v2.extend(ancestors(leaf, &v2_key));
    }
    let walked_v3: Vec<(String, Value)> = v3
        .iter()
        .map(|(path, value)| (format!("{path}/zarr.json"), value.clone()))
        .chain([("zarr.json".to_string(), v3_group())])
        .collect();
    let walked_v2: Vec<(String, Value)> = v2
        .iter()
        .cloned()
        .chain([(".zgroup".to_string(), v2_group())])
        .collect();

    let cases = [
        (
            "v3 consolidated",
            v3_consolidated(&v3),
            "/zarr.json",
            false,
            false,
        ),
        ("v3 walked", listed(&walked_v3), "/zarr.json", false, true),
        (
            "v2 consolidated",
            v2_consolidated(&v2),
            "/.zgroup",
            true,
            false,
        ),
        ("v2 walked", listed(&walked_v2), "/.zgroup", true, true),
    ];
    for (what, objects, file, zattrs, walked) in cases {
        let store = ZarrStore::open(objects).unwrap_or_else(|e| panic!("{what}: {e}"));
        let names: Vec<String> = store
            .group()
            .arrays_qualified()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(names, std::slice::from_ref(&at), "{what}");
        assert_eq!(tree_depth(store.group()), LIMIT, "{what}");
        assert_eq!(left_out_deep(&store), std::slice::from_ref(&past), "{what}");
        let reason = &store.left_out()[0].reason;
        assert!(reason.contains("129 segments"), "{what}: {reason}");
        // A v3 consolidated group is an entry of the root's `zarr.json`,
        // and a v2 consolidated document an entry of the `.zmetadata`.
        let held = |key: String| match what {
            "v2 consolidated" => format!(".zmetadata: {key}"),
            _ => key,
        };
        let key = |path: &str| match what {
            "v3 consolidated" => format!("zarr.json: {path}"),
            _ => held(format!("{path}{file}")),
        };
        let mut expected = vec![key(&group_past)];
        if zattrs {
            expected.push(held(format!("{group_past}/.zattrs")));
            expected.push(held(format!("{attrs_past}/.zattrs")));
        }
        if !walked {
            expected.push(key(&deeper));
        }
        let (mut found, _) = deep_findings(&store);
        found.sort();
        expected.sort();
        assert_eq!(found, expected, "{what}");
        for finding in store.findings() {
            if finding.rule().id() == DEPTH_LIMIT {
                let says = finding.message().contains("so nothing below it is read");
                assert_eq!(says, walked, "{what}: {}", finding.message());
            }
        }
        // The group at the limit is in the tree, and has no groups below it.
        let mut group = store.group();
        for level in 0..LIMIT {
            group = group
                .groups
                .iter()
                .find(|g| g.name == "c")
                .unwrap_or_else(|| panic!("{what}: no c at level {level}"));
        }
        assert!(group.groups.is_empty(), "{what}");
    }
}

/// A walked store thousands of directories deep opens, as the walk allows
/// up to 4,096 directories that hold no document: the group there is a
/// finding, nothing below it is read, and nothing is added to the tree.
/// Hundreds deep with a group at every level, the walk stops at the first
/// group past the limit, which is the one finding (#2479), and the tree
/// stops at the limit.
#[test]
fn a_walked_store_thousands_deep_opens() {
    let deep = chain("g", 3_000);
    let documents = [
        ("zarr.json".to_string(), v3_group()),
        (format!("{deep}/zarr.json"), v3_group()),
        (format!("{deep}/t/zarr.json"), v3_array()),
    ];
    let store = ZarrStore::open(listed(&documents)).expect("opens");
    assert!(store.group().groups.is_empty());
    assert_eq!(deep_findings(&store).0, [format!("{deep}/zarr.json")]);
    assert!(store.left_out().is_empty(), "{:?}", store.left_out());

    let depth = 400;
    let mut documents = vec![("zarr.json".to_string(), v3_group())];
    for level in 1..=depth {
        documents.push((format!("{}/zarr.json", chain("g", level)), v3_group()));
    }
    let store = ZarrStore::open(listed(&documents)).expect("opens");
    assert_eq!(tree_depth(store.group()), LIMIT);
    let (found, unlisted) = deep_findings(&store);
    assert_eq!(found, [format!("{}/zarr.json", chain("g", LIMIT + 1))]);
    assert_eq!(unlisted, 0);
}

/// A walked store 5,000 directories deep, with a group at every level, opens
/// in either edition: the walk lists the root and each group to the limit,
/// 129 directories, and stops at the first group past it, the one
/// depth-limit finding. Before #2479 it listed 4,096 and refused the store
/// as `WrongLayout`. An array below the stop is not read.
#[test]
fn a_walk_stops_at_the_first_group_past_the_limit() {
    let depth = 5_000;
    for (root, file, group, array, array_file) in [
        (
            "zarr.json",
            "zarr.json",
            v3_group(),
            v3_array(),
            "zarr.json",
        ),
        (".zgroup", ".zgroup", v2_group(), v2_array(), ".zarray"),
    ] {
        let mut documents = vec![(root.to_string(), group.clone())];
        let mut path = String::new();
        for _ in 0..depth {
            if !path.is_empty() {
                path.push('/');
            }
            path.push('g');
            documents.push((format!("{path}/{file}"), group.clone()));
        }
        documents.push((format!("{path}/t/{array_file}"), array));
        let objects = Recording::new(listed(&documents));
        let store = ZarrStore::open(&objects).unwrap_or_else(|e| panic!("{file}: {e}"));
        assert_eq!(objects.listings().len(), LIMIT + 1, "{file}");
        assert_eq!(tree_depth(store.group()), LIMIT, "{file}");
        let stop = format!("{}/{file}", chain("g", LIMIT + 1));
        assert_eq!(deep_findings(&store), (vec![stop], 0), "{file}");
        assert!(store.left_out().is_empty(), "{file}");
    }
}

/// Many groups side by side, each with an array, are each in the tree once,
/// in name order: building the tree takes each group's children from an
/// index rather than from a scan of every group.
#[test]
fn many_groups_side_by_side_are_each_listed_once() {
    let entries: Vec<(String, Value)> = (0..2_000)
        .flat_map(|i| {
            [
                (format!("g{i:04}"), v3_group()),
                (format!("g{i:04}/t"), v3_array()),
            ]
        })
        .collect();
    let store = ZarrStore::open(v3_consolidated(&entries)).expect("opens");
    let groups = &store.group().groups;
    assert_eq!(groups.len(), 2_000);
    assert!(groups.windows(2).all(|w| w[0].name < w[1].name));
    assert!(
        groups
            .iter()
            .all(|g| g.arrays.len() == 1 && g.groups.is_empty())
    );
}

/// The deepest tree the limit allows, a group at 128 segments with an array
/// at 128 beside it, can be listed in full, copied, compared, printed and
/// dropped on a stack much smaller than any host gives: wasm's default is
/// 1 MiB and a thread's 2 MiB. Each of those recurses one level per group.
#[cfg(not(target_family = "wasm"))]
#[test]
fn a_tree_at_the_limit_fits_a_small_stack() {
    let group_path = chain("a", LIMIT);
    let array_path = format!("{}/t", chain("a", LIMIT - 1));
    let objects = v3_consolidated(&[
        (group_path.clone(), v3_group()),
        (array_path.clone(), v3_array()),
    ]);
    let run = move || {
        let store = ZarrStore::open(objects).expect("opens");
        let source: &dyn ArraySource = &store;
        let group = source.group();
        assert_eq!(tree_depth(group), LIMIT);
        let variables = group.arrays_qualified();
        assert_eq!(variables.len(), 1);
        assert_eq!(variables[0].0, array_path);
        assert_eq!(group.dimensions_qualified().len(), 1);
        assert!(group.array_qualified(&array_path).is_some());
        assert!(source.findings().is_empty());
        assert!(source.left_out().is_empty());
        assert!(source.undecodable().is_empty());
        let copy = group.clone();
        assert_eq!(&copy, group);
        assert!(format!("{copy:?}").contains("\"t\""));
        assert!(format!("{store:?}").len() > LIMIT);
        drop(copy);
        drop(store);
    };
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(run)
        .expect("a thread")
        .join()
        .expect("fits");
}

/// A v3 node past the limit whose `zarr.json` is not JSON, met by the plain
/// walk (every directory spelled plainly): it may be an array, so it is left
/// out for its document, not ignored as a group, and nothing is added to the
/// tree for it.
#[test]
fn an_unreadable_node_past_the_limit_on_the_plain_walk() {
    let unreadable = chain("f", LIMIT + 1);
    let documents = [
        ("zarr.json".to_string(), v3_group().to_string().into_bytes()),
        (format!("{unreadable}/zarr.json"), b"not json".to_vec()),
    ];
    let store = ZarrStore::open(MemoryObjects::from_iter(documents)).expect("opens");
    assert!(store.group().groups.is_empty());
    assert!(deep_findings(&store).0.is_empty());
    let left_out = store.left_out();
    assert_eq!(left_out.len(), 1, "{left_out:?}");
    assert_eq!(left_out[0].name, unreadable);
    assert!(matches!(
        left_out[0].cause,
        LeftOutCause::UnreadableDocument { .. }
    ));
}

/// The same in a walked v3 store that also holds a renamed directory, which
/// the walk reads by holding every document first, and for a node past the
/// limit whose `zarr.json` is not JSON: it is left out for that, and adds no
/// group past the limit to the tree. The walk stops at the group past the
/// limit there too, so the group below it is not met (#2479).
#[test]
fn a_renamed_or_unreadable_node_past_the_limit() {
    let mut documents: Vec<(String, Vec<u8>)> = vec![
        ("zarr.json".into(), v3_group().to_string().into_bytes()),
        ("/r/zarr.json".into(), v3_group().to_string().into_bytes()),
    ];
    for depth in 1..=LIMIT + 2 {
        let key = format!("{}/zarr.json", chain("d", depth));
        documents.push((key, v3_group().to_string().into_bytes()));
    }
    // Under directories that hold no document, so the walk reaches it.
    let unreadable = chain("u", LIMIT + 1);
    documents.push((format!("{unreadable}/zarr.json"), b"not json".to_vec()));
    let store = ZarrStore::open(MemoryObjects::from_iter(documents)).expect("opens");
    assert_eq!(tree_depth(store.group()), LIMIT);
    let (found, _) = deep_findings(&store);
    assert_eq!(found, [format!("{}/zarr.json", chain("d", LIMIT + 1))]);
    let left_out = store.left_out();
    assert_eq!(left_out.len(), 1, "{left_out:?}");
    assert_eq!(left_out[0].name, unreadable);
    assert!(matches!(
        left_out[0].cause,
        LeftOutCause::UnreadableDocument { .. }
    ));
    // The renamed directory is read, as `r`, with its repair.
    assert!(store.group().groups.iter().any(|g| g.name == "r"));
    assert!(
        store
            .findings()
            .iter()
            .any(|f| f.rule().id() == "zarr.key.path")
    );
}
