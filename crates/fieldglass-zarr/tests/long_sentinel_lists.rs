//! A `_FillValue` or `missing_value` of many entries costs a search per
//! cell and per entry, not a scan of every entry (#2789).
//!
//! The store is a Zarr v2 store built here, uncompressed, on one chunk of N
//! elements:
//!
//! - `i`, `int32` 0 to N - 1 with a `missing_value` of -1 to -N, so no cell
//!   matches: the CF rule of the physical read compared each cell with
//!   every entry (`CfUnpacking::is_fill`).
//! - `w`, `int64` 0 to N - 1 with a `missing_value` of the N integers above
//!   `i64::MIN`, which no `f64` holds exactly, so each is kept as stated
//!   and looked up by its position, once per entry (`ExactStated::entry`).
//! - `s`, `int16` 0 to N - 1 modulo 30000, with a `fill_value` of 7 and a
//!   `_FillValue` of N values past the type, descending: the open compared each entry
//!   of the rule with each one past the type (`stated_fill_findings`).
//!
//! At N = 100,000 each of these took tens of seconds in a debug build. The
//! bound is loose, several times what the search costs in a debug build
//! under load.
// A region of one axis is one range.
#![allow(clippy::single_range_in_vec_init)]

use std::time::{Duration, Instant};

use fieldglass_core::array::ArraySource;
use fieldglass_core::bytes::MemoryObjects;
use fieldglass_zarr::ZarrStore;

const BOUND: Duration = Duration::from_secs(5);

fn zarray(dtype: &str, n: usize, fill_value: &str) -> Vec<u8> {
    format!(
        r#"{{"zarr_format": 2, "shape": [{n}], "chunks": [{n}], "dtype": "{dtype}",
            "compressor": null, "fill_value": {fill_value}, "order": "C",
            "filters": null}}"#
    )
    .into_bytes()
}

fn list<T: ToString>(values: impl Iterator<Item = T>) -> String {
    values.map(|v| v.to_string()).collect::<Vec<_>>().join(", ")
}

fn store(n: usize) -> MemoryObjects {
    let n32 = i32::try_from(n).unwrap();
    let n64 = i64::try_from(n).unwrap();
    let wide = (1..=n64).map(|k| i64::MIN + k);
    // Descending, so a lookup that did not sort them would miss.
    let past = (0..n).rev().map(|k| 40_000 + k);
    MemoryObjects::from_iter([
        (".zgroup", br#"{"zarr_format": 2}"#.to_vec()),
        ("i/.zarray", zarray("<i4", n, "null")),
        (
            "i/.zattrs",
            format!(r#"{{"missing_value": [{}]}}"#, list((1..=n32).map(|k| -k))).into_bytes(),
        ),
        ("i/0", (0..n32).flat_map(i32::to_le_bytes).collect()),
        ("w/.zarray", zarray("<i8", n, "null")),
        (
            "w/.zattrs",
            format!(r#"{{"missing_value": [{}]}}"#, list(wide)).into_bytes(),
        ),
        ("w/0", (0..n64).flat_map(i64::to_le_bytes).collect()),
        ("s/.zarray", zarray("<i2", n, "7")),
        (
            "s/.zattrs",
            format!(r#"{{"_FillValue": [{}]}}"#, list(past)).into_bytes(),
        ),
        (
            "s/0",
            (0..n)
                .flat_map(|k| i16::try_from(k % 30_000).unwrap().to_le_bytes())
                .collect(),
        ),
    ])
}

#[test]
fn a_hundred_thousand_entries_over_as_many_cells_read_in_a_search_per_cell() {
    let n = 100_000;
    let objects = store(n);
    let start = Instant::now();
    let store = ZarrStore::open(&objects).expect("the store opens");
    let findings = store.findings();
    let took = start.elapsed();
    assert!(took < BOUND, "the open took {took:?}");
    // `s`'s entries are past the type, which their own finding says; none
    // is a value of it, so none disagrees with the `fill_value`.
    let ids: Vec<&str> = findings.iter().map(|f| f.rule().id()).collect();
    assert!(ids.contains(&"cf.attribute.value-of-type"), "{ids:?}");
    assert!(!ids.contains(&"zarr.attributes.fill-value"), "{ids:?}");
    for (name, modulus) in [("i", n), ("w", n), ("s", 30_000)] {
        let start = Instant::now();
        let raw = store.read_region(name, &[0..n as u64]).expect("reads");
        let physical = store
            .read_region_physical(name, &[0..n as u64])
            .expect("reads");
        let took = start.elapsed();
        for values in [&raw, &physical] {
            assert!(
                values
                    .iter()
                    .enumerate()
                    .all(|(k, v)| *v == Some((k % modulus) as f64)),
                "{name}: a cell was masked or changed"
            );
        }
        assert!(took < BOUND, "{name}: the reads took {took:?}");
    }
}

/// The entries of a long 64-bit list are masked exactly, each at its own
/// integer and not at the `f64` neighbor beside it.
#[test]
fn every_entry_of_a_long_64_bit_list_is_masked_at_its_own_integer() {
    let n = 1000;
    let n64 = i64::try_from(n).unwrap();
    // The entries are `i64::MIN` + 1 to + n; the values run from `i64::MIN`
    // to + n + 4, so both ends of the list and the values past each are
    // read.
    let values: Vec<i64> = (0..n64 + 5).map(|k| i64::MIN + k).collect();
    let objects = MemoryObjects::from_iter([
        (".zgroup", br#"{"zarr_format": 2}"#.to_vec()),
        ("w/.zarray", zarray("<i8", values.len(), "null")),
        (
            "w/.zattrs",
            format!(
                r#"{{"missing_value": [{}]}}"#,
                list((1..=n64).map(|k| i64::MIN + k))
            )
            .into_bytes(),
        ),
        ("w/0", values.iter().flat_map(|v| v.to_le_bytes()).collect()),
    ]);
    let store = ZarrStore::open(&objects).expect("the store opens");
    let physical = store
        .read_region_physical("w", &[0..values.len() as u64])
        .expect("reads");
    for (k, v) in physical.iter().enumerate() {
        assert_eq!(v.is_none(), (1..=n).contains(&k), "i64::MIN + {k}: {v:?}");
    }
}

/// A v2 `fill_value` past 2^53 presented as the `_FillValue` of an array
/// that states a long `missing_value` is looked up beside its entries and
/// masks its own integer; the neighbor an `f64` does not tell from it is
/// data.
#[test]
fn a_presented_wide_fill_beside_a_long_list_masks_its_own_integer() {
    let values: Vec<i64> = (0..8).map(|k| i64::MAX - k).chain([0]).collect();
    let objects = MemoryObjects::from_iter([
        (".zgroup", br#"{"zarr_format": 2}"#.to_vec()),
        (
            "w/.zarray",
            zarray("<i8", values.len(), &i64::MAX.to_string()),
        ),
        (
            "w/.zattrs",
            format!(
                r#"{{"missing_value": [{}]}}"#,
                list((2..=4).map(|k| i64::MAX - k))
            )
            .into_bytes(),
        ),
        ("w/0", values.iter().flat_map(|v| v.to_le_bytes()).collect()),
    ]);
    let store = ZarrStore::open(&objects).expect("the store opens");
    assert!(store.presents_attribute("w", "_FillValue"));
    let physical = store
        .read_region_physical("w", &[0..values.len() as u64])
        .expect("reads");
    let masked: Vec<bool> = physical.iter().map(Option::is_none).collect();
    // `i64::MAX`, the fill, and `i64::MAX` - 2 to - 4; not - 1 or - 5 on.
    assert_eq!(
        masked,
        [true, false, true, true, true, false, false, false, false],
        "{physical:?}"
    );
}
