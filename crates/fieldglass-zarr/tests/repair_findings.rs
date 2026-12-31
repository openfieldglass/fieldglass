//! What the Zarr reader repairs, through `ArraySource::findings` (ADR-0022,
//! #2338): the two hand-built archives of `tools/build_zarr_repair_fixtures.py`,
//! each repair a finding with its rule, and every committed store and archive
//! written by a real writer, none of which gives a finding.
//!
//! Paths are relative for the reason `real_stores.rs` gives: the suite also
//! runs under `wasmtime --dir=. --dir=..`.
#![cfg(all(feature = "zip", feature = "codecs"))]
// A one-dimensional region is one range, which is what the lint reads as a
// mistaken `Vec` of a range.
#![allow(clippy::single_range_in_vec_init)]

use std::path::Path;

use fieldglass_core::array::ArraySource;
use fieldglass_core::bytes::MemoryObjects;
use fieldglass_zarr::{RULES, ZarrStore, ZipObjects};

const FIXTURES: &str = "tests/fixtures";

fn zipped(name: &str) -> ZarrStore<ZipObjects<Vec<u8>>> {
    let path = format!("{FIXTURES}/zips/{name}.zarr.zip");
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let objects = ZipObjects::new(bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
    ZarrStore::open(objects).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// A committed directory store as the objects a host hands over.
fn directory(dir: &Path) -> ZarrStore<MemoryObjects> {
    fn walk(root: &Path, dir: &Path, out: &mut MemoryObjects) {
        for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{dir:?}: {e}")) {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let key = path
                    .strip_prefix(root)
                    .expect("under the root")
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                out.insert(key, std::fs::read(&path).expect("read"));
            }
        }
    }
    let mut objects = MemoryObjects::new();
    walk(dir, dir, &mut objects);
    ZarrStore::open(objects).unwrap_or_else(|e| panic!("{dir:?}: {e}"))
}

/// Each finding as `(rule, action, object)`.
fn found(store: &dyn ArraySource) -> Vec<(String, String, String)> {
    store
        .findings()
        .iter()
        .map(|f| {
            (
                f.rule().id().to_string(),
                f.action().name().to_string(),
                f.object().unwrap_or_default().to_string(),
            )
        })
        .collect()
}

fn row(rule: &str, action: &str, object: &str) -> (String, String, String) {
    (rule.to_string(), action.to_string(), object.to_string())
}

/// A consolidated v2 store with every v2 repair, in a ZIP archive whose names
/// use `\`: each is a finding, the archive's first, and the store still
/// reads the array as written. The archive holds only the `.zmetadata`, so
/// each finding about an entry of it names it, and the entry's store key in
/// its message (#2577).
#[test]
fn every_v2_repair_is_a_finding() {
    let store = zipped("repairs_v2");
    assert_eq!(
        found(&store),
        [
            row("zip.name.separator", "repaired", "/t/0"),
            row("zarr.consolidated.format", "repaired", ".zmetadata"),
            row("zarr.metadata.zarr-format", "repaired", ".zmetadata"),
            row("zarr.key.path", "repaired", ".zmetadata"),
            row("zarr.metadata.zarr-format", "repaired", ".zmetadata"),
            row("zarr.metadata.zarr-format", "ignored", ".zmetadata"),
            row("zarr.attributes.object", "ignored", ".zmetadata"),
        ]
    );
    let said: Vec<String> = store
        .findings()
        .iter()
        .skip(2)
        .map(|f| f.message().to_string())
        .collect();
    assert_eq!(
        said,
        [
            "the metadata entry \".zgroup\" of \".zmetadata\" states no zarr_format; read as 2, \
             the only edition that writes a .zgroup",
            "read the .zmetadata key \"/t/.zarray\" as \"t/.zarray\": a store path does not \
             begin with `/`",
            "the metadata entry \"/t/.zarray\" of \".zmetadata\" states no zarr_format; read as \
             2, the only edition that writes a .zarray",
            "the metadata entry \"g/.zgroup\" of \".zmetadata\" is not read (this .zgroup states \
             zarr_format 3, not 2), so the group is listed without its attributes",
            "the attributes in the metadata entry \"h/.zattrs\" of \".zmetadata\" are a list, \
             not an object, so none of them were read",
        ]
    );
    assert_eq!(
        store.read_region("t", &[0..4]).unwrap(),
        [Some(1.0), Some(2.0), Some(3.0), Some(4.0)]
    );
    let groups: Vec<&str> = store
        .group()
        .groups
        .iter()
        .map(|g| g.name.as_str())
        .collect();
    assert_eq!(groups, ["g", "h"]);
    assert!(store.group().groups.iter().all(|g| g.attributes.is_empty()));
}

/// An unconsolidated v3 store with every v3 repair.
#[test]
fn every_v3_repair_is_a_finding() {
    let store = zipped("repairs_v3");
    assert_eq!(
        found(&store),
        [
            row("zarr.metadata.zarr-format", "repaired", "zarr.json"),
            row("zarr.metadata.node-type", "repaired", "a/zarr.json"),
            row("zarr.metadata.zarr-format", "repaired", "b/zarr.json"),
        ]
    );
    assert_eq!(
        store.read_region("b", &[0..4]).unwrap(),
        [Some(1.0), Some(2.0), Some(3.0), Some(4.0)]
    );
    // Every finding cites a rule this crate lists.
    for f in store.findings() {
        assert!(RULES.iter().any(|r| std::ptr::eq(*r, f.rule())));
    }
}

/// Every store and archive a real writer made (zarr-python, xarray, or a
/// copy of one) gives no finding: the repairs are for metadata that breaks
/// the specification, and none of these does.
#[test]
fn no_committed_store_written_by_a_writer_gives_a_finding() {
    let mut checked = 0;
    for parent in ["stores", "windows", "."] {
        let parent = Path::new(FIXTURES).join(parent);
        for entry in std::fs::read_dir(&parent).expect("fixtures") {
            let path = entry.expect("entry").path();
            let is_store = ["zarr.json", ".zmetadata", ".zgroup", ".zarray"]
                .iter()
                .any(|marker| path.join(marker).is_file());
            if !path.is_dir() || !is_store {
                continue;
            }
            let store = directory(&path);
            // `v2_problems` is zarr-python's, with two arrays that give `x`
            // 3 and 5 values on purpose: the shorter is read 5 long, which
            // is a convention's repair, not the specification's (#2694).
            let want: Vec<(String, String, String)> = if path.ends_with("v2_problems") {
                vec![(
                    "zarr.dimension.length".to_string(),
                    "repaired".to_string(),
                    ".zmetadata".to_string(),
                )]
            } else {
                Vec::new()
            };
            assert_eq!(found(&store), want, "{path:?}");
            checked += 1;
        }
    }
    for entry in std::fs::read_dir(Path::new(FIXTURES).join("zips")).expect("zips") {
        let path = entry.expect("entry").path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let Some(name) = name.strip_suffix(".zarr.zip") else {
            continue;
        };
        // The hand-built archives that break the specification on purpose:
        // the repairs, and a consolidated store with damaged entries (#2511).
        // And one whose byte bounds of 255 are no byte, each a finding, which
        // `crates/fieldglass/tests/reads_as.rs` holds (#2632). And the
        // dimension-length archives, whose short arrays are each a finding,
        // which `tests/dimension_clash.rs` holds (#2694).
        if name.starts_with("repairs_")
            || name.starts_with("clash_")
            || name == "left_out_consolidated_v3"
            || name == "reads_as_v2"
        {
            continue;
        }
        assert_eq!(found(&zipped(name)), [], "{name}");
        checked += 1;
    }
    // The stores, windows and codec stores, and the nine zipped archives.
    assert!(checked > 40, "{checked}");
}
