//! The bundled local tables, checked against the eccodes files they were
//! generated from (#2054).
//!
//! `tools/gen_bufr_local_tables.py` writes `src/tables/tables_local.rs` and
//! `fixtures/eccodes_local_tables.ref.json` from one pinned eccodes archive.
//! The oracle holds the source files themselves, as text, and the keys
//! eccodes builds to each directory. This test reads those files with its own
//! parser, independent of the generator's, and checks every key's
//! [`local_table`] against them over the whole descriptor space, so a hand
//! edit to the generated file, or a generator that no longer reads its
//! sources as eccodes does, fails here.
//!
//! Regenerate both with `python3 tools/gen_bufr_local_tables.py`; `--check`
//! says whether they are up to date.
#![cfg(feature = "wmo-tables")]

use std::collections::{BTreeMap, BTreeSet};

use fieldglass_bufr::tables::{Descriptor, LocalTable, ValueKind, local_table};
use serde_json::Value;

const ORACLE: &str = include_str!("fixtures/eccodes_local_tables.ref.json");

/// One element row: kind, scale, reference, width, name, unit.
type Row = (ValueKind, i32, i64, u32, String, String);

struct Source {
    elements: BTreeMap<u32, Row>,
    sequences: BTreeMap<u32, Vec<u32>>,
}

/// A local `element.table`: `code|key|type|name|unit|scale|reference|width`
/// and, in some files, three CREX columns after them.
fn parse_elements(text: &str) -> BTreeMap<u32, Row> {
    let mut out = BTreeMap::new();
    for line in text.lines() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let cells: Vec<&str> = line.split('|').collect();
        assert!(cells.len() == 8 || cells.len() == 11, "{line:?}");
        let kind = match cells[2] {
            "long" | "double" => ValueKind::Numeric,
            "table" => ValueKind::CodeTable,
            "flag" => ValueKind::FlagTable,
            "string" => ValueKind::Character,
            other => panic!("type {other:?} in {line:?}"),
        };
        let squash = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        let code: u32 = cells[0].trim().parse().unwrap();
        let row = (
            kind,
            cells[5].trim().parse().unwrap(),
            cells[6].trim().parse().unwrap(),
            cells[7].trim().parse().unwrap(),
            squash(cells[3]),
            squash(cells[4]),
        );
        assert!(out.insert(code, row).is_none(), "{code:06} twice");
    }
    out
}

/// A `sequence.def`: `"3XXYYY" = [ member, member, ... ]`, over any lines.
fn parse_sequences(text: &str) -> BTreeMap<u32, Vec<u32>> {
    let mut out = BTreeMap::new();
    let mut rest = text;
    while let Some(open) = rest.find('"') {
        let close = open + 1 + rest[open + 1..].find('"').unwrap();
        let code: u32 = rest[open + 1..close].parse().unwrap();
        let start = close + rest[close..].find('[').unwrap();
        let end = start + rest[start..].find(']').unwrap();
        let members = rest[start + 1..end]
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|m| !m.is_empty())
            .map(|m| m.parse().unwrap())
            .collect();
        assert!(out.insert(code, members).is_none(), "{code:06} twice");
        rest = &rest[end + 1..];
    }
    out
}

/// A key as eccodes keys a local table: master table version 19 apart,
/// local table version, center and sub-center.
type Key = (Option<u8>, u8, u16, u16);

/// Every key and the directory it resolves to, and each directory's files.
fn oracle() -> (Vec<(Key, String)>, BTreeMap<String, Source>) {
    let oracle: Value = serde_json::from_str(ORACLE).unwrap();
    let keys = oracle["keys"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| {
            let n = |name: &str| k[name].as_u64().unwrap();
            (
                (
                    k["master"].as_u64().map(|m| u8::try_from(m).unwrap()),
                    u8::try_from(n("local")).unwrap(),
                    u16::try_from(n("centre")).unwrap(),
                    u16::try_from(n("sub_centre")).unwrap(),
                ),
                k["directory"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    let sources = oracle["directories"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(name, files)| {
            let text = |file: &str| files.get(file).and_then(Value::as_str).unwrap_or("");
            (
                name.clone(),
                Source {
                    elements: parse_elements(text("element.table")),
                    sequences: parse_sequences(text("sequence.def")),
                },
            )
        })
        .collect();
    (keys, sources)
}

/// Every descriptor with this `F`.
fn descriptors(f: u8) -> impl Iterator<Item = Descriptor> {
    (0..64u8).flat_map(move |x| (0..=255u8).map(move |y| Descriptor::new(f, x, y).unwrap()))
}

fn lookup(key: (Option<u8>, u8, u16, u16)) -> Option<&'static LocalTable> {
    let (master, version, centre, sub_centre) = key;
    local_table(master.unwrap_or(36), version, centre, sub_centre)
}

#[test]
fn every_key_reads_its_source_files() {
    let (keys, sources) = oracle();
    assert!(keys.len() > 40, "only {} keys", keys.len());
    for (key, directory) in &keys {
        let source = &sources[directory];
        let table = lookup(*key).unwrap_or_else(|| panic!("{key:?} ({directory}) has no table"));
        for descriptor in descriptors(0) {
            let shipped = table.element(descriptor).map(|e| {
                (
                    e.kind(),
                    e.scale(),
                    e.reference(),
                    e.width(),
                    e.name().to_owned(),
                    e.unit().to_owned(),
                )
            });
            assert_eq!(
                shipped.as_ref(),
                source.elements.get(&descriptor.fxxyyy()),
                "{key:?} ({directory}): element {descriptor}"
            );
            if let Some(element) = table.element(descriptor) {
                assert!(element.is_local(), "{key:?}: {descriptor}");
                assert_eq!(element.descriptor(), descriptor);
            }
        }
        for descriptor in descriptors(3) {
            let shipped = table
                .sequence(descriptor)
                .map(|m| m.iter().map(|d| d.fxxyyy()).collect::<Vec<_>>());
            assert_eq!(
                shipped.as_ref(),
                source.sequences.get(&descriptor.fxxyyy()),
                "{key:?} ({directory}): sequence {descriptor}"
            );
        }
        assert_eq!(table.elements().len(), source.elements.len());
        assert_eq!(table.sequences().count(), source.sequences.len());
    }
}

/// No key outside the oracle's finds a table: every local table version,
/// both master cases, the bundled centers and their neighbors, and every
/// sub-center up to 300.
#[test]
fn no_other_key_finds_a_table() {
    let (keys, _) = oracle();
    let known: BTreeSet<_> = keys.iter().map(|(k, _)| *k).collect();
    for master in [None, Some(19)] {
        for version in 0..=u8::MAX {
            for centre in [0, 7, 34, 74, 77, 78, 79, 97, 98, 99, 254, 255, 65535] {
                for sub_centre in (0..300).chain([65535]) {
                    let key = (master, version, centre, sub_centre);
                    assert_eq!(lookup(key).is_some(), known.contains(&key), "{key:?}");
                }
            }
        }
    }
}

/// eccodes keys a local table by the master table version only at 19: the
/// directory `19-1` is master version 19's, and `1` every other version's.
#[test]
fn master_table_version_19_has_its_own_local_tables() {
    let ecmwf_19 = local_table(19, 1, 98, 0).unwrap();
    let ecmwf_1 = local_table(18, 1, 98, 0).unwrap();
    assert_ne!(ecmwf_19, ecmwf_1);
    assert_eq!(local_table(20, 1, 98, 0), Some(ecmwf_1));
    // DWD has no `19-N` directory, so at master version 19 it has none.
    assert!(local_table(31, 8, 78, 0).is_some());
    assert!(local_table(19, 8, 78, 0).is_none());
}

/// The DWD SYNOP's own key: center 78, sub-center 0, local table version 8,
/// which defines 0 20 237 to 0 20 239.
#[test]
fn dwd_local_table_8_defines_the_synop_visibility_elements() {
    let table = local_table(31, 8, 78, 0).unwrap();
    for y in 237..=239 {
        let element = table.element(Descriptor::new(0, 20, y).unwrap()).unwrap();
        assert_eq!((element.width(), element.unit()), (18, "m"));
    }
}
