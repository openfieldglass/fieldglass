//! A 64-bit integer array's sentinels mask only their own value (#2772).
//!
//! Widened to `f64`, `i64::MAX` and `i64::MAX - 1` are both 2^63, and
//! `u64::MAX` and `u64::MAX - 1` are both 2^64. A CF rule compares in `f64`,
//! so before #2772 a `missing_value` of `i64::MAX` masked the value below it
//! too. A physical read now compares each stored integer with the integer
//! the sentinel states, a JSON integer or a text one, and a chunk the store
//! never wrote with its `fill_value` read the same way. netCDF4-python
//! 1.7.4 compares so; xarray 2026.7.0 masks both neighbors, a known
//! difference `tests/fixtures/NOTICE.md` records.
//!
//! The stores are `tests/fixtures/zips/wide_sentinel_v2.zarr.zip` and
//! `wide_sentinel_v3.zarr.zip`, written by zarr-python 3.3.0
//! (`tools/build_wide_sentinel_fixtures.py`). Every array is 8 elements in
//! chunks of 4, the second chunk never written; an `int64` holds
//! `[i64::MIN, i64::MAX, i64::MAX - 1, 0]` and a `uint64`
//! `[0, u64::MAX, u64::MAX - 1, 1]`.
#![cfg(feature = "zip")]
// A region of one axis is one range.
#![allow(clippy::single_range_in_vec_init)]
// The stored integers, widened as a read widens them.
#![allow(clippy::cast_precision_loss)]

use fieldglass_core::ReaderAction;
use fieldglass_core::array::ArraySource;
use fieldglass_zarr::{ZarrStore, ZipObjects};

const V2: &[u8] = include_bytes!("fixtures/zips/wide_sentinel_v2.zarr.zip");
const V3: &[u8] = include_bytes!("fixtures/zips/wide_sentinel_v3.zarr.zip");

type Store = ZarrStore<ZipObjects<Vec<u8>>>;

fn store(bytes: &[u8]) -> Store {
    ZarrStore::open(ZipObjects::new(bytes.to_vec()).expect("an archive")).expect("opens")
}

fn physical(store: &Store, name: &str) -> Vec<Option<f64>> {
    store.read_region_physical(name, &[0..8]).expect("reads")
}

const I64: [i64; 4] = [i64::MIN, i64::MAX, i64::MAX - 1, 0];
const U64: [u64; 4] = [0, u64::MAX, u64::MAX - 1, 1];

/// The stored `int64` cells, each kept unless `masked`, then four cells of
/// `unwritten`.
fn ints(masked: &[usize], unwritten: Option<i64>) -> Vec<Option<f64>> {
    let mut out: Vec<Option<f64>> = I64
        .iter()
        .enumerate()
        .map(|(at, &v)| (!masked.contains(&at)).then_some(v as f64))
        .collect();
    out.extend([unwritten.map(|v| v as f64); 4]);
    out
}

/// [`ints`] for the `uint64` cells.
fn uints(masked: &[usize], unwritten: Option<u64>) -> Vec<Option<f64>> {
    let mut out: Vec<Option<f64>> = U64
        .iter()
        .enumerate()
        .map(|(at, &v)| (!masked.contains(&at)).then_some(v as f64))
        .collect();
    out.extend([unwritten.map(|v| v as f64); 4]);
    out
}

#[test]
fn a_64_bit_sentinel_masks_its_own_value_and_not_the_neighbor_one_f64_away() {
    // The premise: the two neighbors are one `f64`.
    assert_eq!(i64::MAX as f64, (i64::MAX - 1) as f64);
    assert_eq!(u64::MAX as f64, (u64::MAX - 1) as f64);
    let v2 = store(V2);
    // v2, `fill_value` null, so an unwritten chunk is missing.
    for name in ["i64_text", "i64_number"] {
        assert_eq!(physical(&v2, name), ints(&[1], None), "v2 {name}");
    }
    for name in ["u64_text", "u64_number"] {
        assert_eq!(physical(&v2, name), uints(&[1], None), "v2 {name}");
    }
    // v3, `fill_value` the value below the maximum, which is no sentinel
    // of a v3 array: an unwritten chunk reads as it.
    let v3 = store(V3);
    for name in ["i64_text", "i64_number"] {
        assert_eq!(
            physical(&v3, name),
            ints(&[1], Some(i64::MAX - 1)),
            "v3 {name}"
        );
    }
    for name in ["u64_text", "u64_number"] {
        assert_eq!(
            physical(&v3, name),
            uints(&[1], Some(u64::MAX - 1)),
            "v3 {name}"
        );
    }
    // The raw read masks nothing.
    for store in [&v2, &v3] {
        let raw = store.read_region("i64_number", &[0..4]).expect("reads");
        assert_eq!(raw, ints(&[], None)[..4]);
    }
}

#[test]
fn a_presented_fill_value_masks_its_own_value_and_an_unwritten_chunk() {
    let v2 = store(V2);
    // `i64_fill`: `fill_value` `i64::MAX - 1`, presented as `_FillValue`.
    // The stored `i64::MAX` is data, and the unwritten chunk, which holds
    // the fill, is missing.
    assert!(v2.presents_attribute("i64_fill", "_FillValue"));
    assert_eq!(physical(&v2, "i64_fill"), ints(&[2], None));
    // `i64_mismatch`: `fill_value` `i64::MAX - 1` and `_FillValue`
    // `i64::MAX`. The attribute masks its value, and the unwritten chunk
    // holds the fill, which is data.
    assert_eq!(
        physical(&v2, "i64_mismatch"),
        ints(&[1], Some(i64::MAX - 1))
    );
}

#[test]
fn a_fill_value_beside_a_fill_value_attribute_one_f64_away_is_said() {
    let v2 = store(V2);
    let findings: Vec<_> = v2
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == "zarr.attributes.fill-value")
        .collect();
    let [finding] = &findings[..] else {
        panic!("one finding, not {findings:?}");
    };
    assert_eq!(finding.location().variable.as_deref(), Some("i64_mismatch"));
    assert_eq!(finding.action(), ReaderAction::ReadAsWritten);
    assert_eq!(finding.found(), Some("9223372036854775806"));
    assert_eq!(finding.used(), Some("9223372036854775807"));
    assert!(
        finding
            .message()
            .contains("the fill_value 9223372036854775806 ")
            && finding
                .message()
                .contains("_FillValue attribute, 9223372036854775807;"),
        "{}",
        finding.message()
    );
}

#[test]
fn a_sentinel_past_the_type_masks_nothing_and_says_so_as_stated() {
    for (edition, bytes, unwritten) in [(2, V2, None), (3, V3, Some(i64::MAX - 1))] {
        let store = store(bytes);
        // `i64_past`: `missing_value` the JSON 9223372036854775808, which is
        // held as 2^63, the `f64` of `i64::MAX`, and is no `int64`.
        assert_eq!(
            physical(&store, "i64_past"),
            ints(&[], unwritten),
            "v{edition}"
        );
        let findings = store.findings();
        let of = |name: &str| -> Vec<_> {
            findings
                .iter()
                .filter(|f| {
                    f.rule().id() == "cf.attribute.value-of-type"
                        && f.location().variable.as_deref() == Some(name)
                })
                .collect()
        };
        let [past] = &of("i64_past")[..] else {
            panic!("v{edition}: one finding for i64_past, not {findings:?}");
        };
        assert_eq!(past.action(), ReaderAction::Ignored);
        assert_eq!(past.found(), Some("9223372036854775808"));
        assert_eq!(
            past.message(),
            "missing_value 9223372036854775808 on the int64 \"i64_past\" is no value of its \
             type, so no stored value matches it"
        );
        // `i64_text`: the text is read as its two numbers and repaired, and
        // the second, past the type, is shown as the text states it, not
        // as 9.223372036854776e18.
        let text = of("i64_text");
        let [repair, past] = &text[..] else {
            panic!("v{edition}: two findings for i64_text, not {text:?}");
        };
        assert_eq!(repair.action(), ReaderAction::Repaired);
        assert_eq!(past.action(), ReaderAction::Ignored);
        assert_eq!(past.found(), Some("9223372036854775808"));
        assert_eq!(
            past.message(),
            "missing_value 9223372036854775808 on the int64 \"i64_text\" is no value of its \
             type, so no stored value matches it"
        );
        // The sentinels that are values of the type say nothing.
        for name in ["i64_number", "u64_number", "u64_text"] {
            assert!(
                of(name).iter().all(|f| f.action() != ReaderAction::Ignored),
                "{name}"
            );
        }
    }
}
