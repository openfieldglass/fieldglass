//! A variable whose HDF5 filter pipeline a read cannot undo is named, with
//! the refusal the read gives, in `AttributesNotRead::undecodable` (#1855).
//!
//! Before, the listing never looked at the pipeline: HDF5's scale-offset
//! filter (id 6) was listed as an ordinary variable, offered for drawing, and
//! every read of it failed. It is still listed, as 0.6.1 promised
//! (`Hdf5Metadata::variables` is every variable in the file), and is now
//! named beside the listing so a host can decline it. The committed fixtures:
//!
//! - `hdf5_szip2_cross_le.h5`, the HDF5 repository's `le_data.h5`, with 12
//!   `Scale_offset_*` datasets beside the two szip ones it was committed for
//!   (#820).
//! - `hdf5_scale_offset_listing.h5`, built by
//!   `tools/build_hdf5_scale_offset_listing_fixture.py`: a coordinate
//!   variable under scale-offset, and two scale-offset datasets a read never
//!   runs the filter on, which still read.
//!
//! - `hdf5_optional_filter_listing.h5`, built by
//!   `tools/build_hdf5_optional_filter_fixture.py`: two datasets of four
//!   chunks, every chunk of which skipped its one filter.
//! - `hdf5_lz4_chunks.h5` and `netcdf4_bzip2_chunks.nc`, built by
//!   `tools/build_hdf5_plugin_filters_ran_fixtures.py`: an optional
//!   third-party filter that ran on every chunk.
//! - `hdf5_lz4_first_chunk_skipped.h5`, built by the same script: the same
//!   filter skipped on the first chunk alone.
//!
//! See `tests/fixtures/NOTICE.md` for each.

mod hdf5_support;

use fieldglass_core::array::ArraySource;
use fieldglass_core::array::LeftOutCause;
use fieldglass_netcdf::NetcdfArrays;
use fieldglass_netcdf::NetcdfReader;
use hdf5_support::dataset_index;

const CROSS_LE: &[u8] = include_bytes!("fixtures/hdf5_szip2_cross_le.h5");
const LISTING: &[u8] = include_bytes!("fixtures/hdf5_scale_offset_listing.h5");
const OPTIONAL: &[u8] = include_bytes!("fixtures/hdf5_optional_filter_listing.h5");
const LZ4: &[u8] = include_bytes!("fixtures/hdf5_lz4_chunks.h5");
const FIRST_SKIPPED: &[u8] = include_bytes!("fixtures/hdf5_lz4_first_chunk_skipped.h5");
const BZIP2: &[u8] = include_bytes!("fixtures/netcdf4_bzip2_chunks.nc");

fn reader(bytes: &[u8]) -> NetcdfReader {
    NetcdfReader::from_bytes(bytes.to_vec()).expect("recognized HDF5")
}

/// Each root dataset's decode index, the position `decode_variable_raw` reads
/// it by.
fn decode_index(r: &NetcdfReader, _bytes: &[u8], name: &str) -> usize {
    dataset_index(r, name)
}

/// The names `undecodable` gives, in its order.
fn undecodable_names(r: &NetcdfReader) -> Vec<String> {
    let (_, unread) = r.hdf5_metadata_with_unread().expect("resolves");
    unread
        .undecodable()
        .iter()
        .map(|u| u.name.clone())
        .collect()
}

/// The issue's acceptance: the 12 scale-offset datasets are named as
/// undecodable, each with the reason a read of it gives, which names filter
/// 6. They are still listed as variables, at the decode index they read by,
/// and `unsupported` is as in 0.6.1: the two n-bit datasets only.
#[test]
fn scale_offset_datasets_are_named_undecodable_with_the_reads_reason() {
    let r = reader(CROSS_LE);
    let (meta, unread) = r.hdf5_metadata_with_unread().expect("resolves");
    let want: Vec<String> = ["char", "double", "float", "int", "long_long", "short"]
        .iter()
        .flat_map(|t| ["be", "le"].map(|e| format!("Scale_offset_{t}_data_{e}")))
        .collect();
    let got: Vec<&str> = unread
        .undecodable()
        .iter()
        .map(|u| u.name.as_str())
        .collect();
    assert_eq!(got, want, "in name order");

    for u in unread.undecodable() {
        let v = meta
            .variables
            .iter()
            .find(|v| v.name == u.name)
            .unwrap_or_else(|| panic!("{} is still a variable", u.name));
        assert_eq!(v.decode_index, decode_index(&r, CROSS_LE, &u.name));
        let read = r
            .decode_variable_raw(v.decode_index)
            .expect_err("a read still refuses it");
        assert_eq!(u.reason, read.to_string(), "{}", u.name);
        assert!(
            u.reason.contains("HDF5 filter id 6"),
            "{}: {}",
            u.name,
            u.reason
        );
        assert_eq!(
            u.cause,
            LeftOutCause::unsupported_codec("scaleoffset"),
            "{}",
            u.name
        );
    }
    let declined: Vec<&str> = meta.unsupported.iter().map(|u| u.name.as_str()).collect();
    assert_eq!(declined, ["Nbit_float_data_be", "Nbit_float_data_le"]);
    assert_eq!(meta.variables.len(), 22);
    assert!(unread.is_empty(), "no attribute was lost");
}

/// The view and the array seam say the same. The view's `unsupported` and
/// the seam's `left_out` are as in 0.6.1, every array is still in the group,
/// and `NetcdfArrays::undecodable` names the 12.
#[test]
fn the_view_and_the_array_seam_name_them_too() {
    let r = reader(CROSS_LE);
    let (view, unread) = r.view_with_unread().expect("view");
    assert_eq!(unread.undecodable().len(), 12);
    assert_eq!(view.unsupported.len(), 2);
    assert!(
        view.vars
            .iter()
            .any(|v| v.name() == "Scale_offset_int_data_le")
    );
    let arrays = NetcdfArrays::open(r).expect("view resolves");
    let undecodable: Vec<String> = arrays.undecodable().into_iter().map(|l| l.name).collect();
    assert_eq!(undecodable, undecodable_names(arrays.reader()));
    assert!(
        arrays
            .left_out()
            .iter()
            .all(|l| !l.name.starts_with("Scale_offset_")),
        "left_out is the arrays not in the group"
    );
    for name in &undecodable {
        assert!(
            arrays.group().arrays.iter().any(|a| &a.name == name),
            "{name} is still in the group"
        );
    }
}

/// The two szip datasets in the same file still list and read: 0.33333,
/// 0.66667 and 1.0 at grid (0, 0), (1, 0) and (2, 0).
#[test]
fn the_szip_datasets_beside_them_still_read() {
    let r = reader(CROSS_LE);
    let undecodable = undecodable_names(&r);
    let meta = r.hdf5_metadata().expect("resolves");
    for name in ["Szip_float_data_be", "Szip_float_data_le"] {
        assert!(!undecodable.iter().any(|n| n == name), "{name}");
        let v = meta
            .variables
            .iter()
            .find(|v| v.name == name)
            .unwrap_or_else(|| panic!("{name} listed"));
        let values = r.decode_variable_raw(v.decode_index).expect("reads");
        let first: Vec<f64> = values[..3].iter().map(|v| v.expect("a value")).collect();
        for (got, want) in first.iter().zip([1.0 / 3.0, 2.0 / 3.0, 1.0]) {
            assert!((got - want).abs() < 1e-5, "{name}: {first:?}");
        }
    }
}

/// A float that is not IEEE (the n-bit datasets' 20-bit precision) is named
/// in words, not in the reader's debug form, which the page cut short.
#[test]
fn a_non_ieee_float_is_declined_in_words() {
    let meta = reader(CROSS_LE).hdf5_metadata().expect("resolves");
    let nbit = meta
        .unsupported
        .iter()
        .find(|u| u.name == "Nbit_float_data_le")
        .expect("declined");
    assert_eq!(
        nbit.reason,
        "unsupported: HDF5 floating-point datatype with a non-IEEE layout: \
         a float of 20 bits in a 32-bit element, with an exponent of 6 bits, a \
         mantissa of 13 bits and exponent bias 31"
    );
}

/// A coordinate variable stored under scale-offset is named undecodable,
/// and is still its dimension and still listed, so the variables on that
/// axis keep its name.
#[test]
fn a_coordinate_variable_under_scale_offset_is_still_its_dimension() {
    let r = reader(LISTING);
    assert_eq!(undecodable_names(&r), ["packed", "x"]);
    let meta = r.hdf5_metadata().expect("resolves");
    assert!(meta.unsupported.is_empty(), "{:?}", meta.unsupported);
    let x = meta
        .dimensions
        .iter()
        .find(|d| d.name == "x")
        .expect("x is still a dimension");
    assert_eq!(x.length, 6);
    let listed: Vec<&str> = meta.variables.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(
        listed,
        ["field", "packed", "skipped", "unwritten", "x", "y"]
    );
    let field = meta
        .variables
        .iter()
        .find(|v| v.name == "field")
        .expect("field listed");
    assert_eq!(field.dimensions, ["y", "x"]);
    let values = r.decode_variable_raw(field.decode_index).expect("reads");
    assert_eq!(values[..3], [Some(0.0), Some(0.25), Some(0.5)]);
    assert!(
        r.decode_variable_raw(decode_index(&r, LISTING, "x"))
            .is_err(),
        "x's values are still not read"
    );
}

/// A scale-offset dataset a read never runs the filter on is not named and
/// still reads: one nothing was written to reads as its fill value, and one
/// whose single chunk skipped the filter (its mask bit set) reads as stored.
#[test]
fn a_dataset_whose_read_runs_no_refused_filter_is_not_named() {
    let r = reader(LISTING);
    let undecodable = undecodable_names(&r);
    assert!(
        !undecodable
            .iter()
            .any(|n| n == "unwritten" || n == "skipped"),
        "{undecodable:?}"
    );
    let meta = r.hdf5_metadata().expect("resolves");
    let read = |name: &str| {
        let v = meta
            .variables
            .iter()
            .find(|v| v.name == name)
            .unwrap_or_else(|| panic!("{name} listed"));
        r.decode_variable_raw(v.decode_index).expect("reads")
    };
    assert_eq!(read("unwritten"), vec![Some(-1.0); 24]);
    let want: Vec<Option<f64>> = (0..24).map(|k| Some(200.0 + 0.25 * f64::from(k))).collect();
    assert_eq!(read("skipped"), want);
}

/// Of several chunks, the first chunk's filter mask decides, as for a single
/// chunk: every chunk of both datasets skipped its filter, so neither is
/// named, and both read. `plugin_optional` is a third-party codec libhdf5
/// lacked at write; `mandatory_skipped` is scale-offset every chunk was
/// written past (#1855).
#[test]
fn of_several_chunks_a_filter_every_chunk_skipped_is_not_named() {
    let r = reader(OPTIONAL);
    assert!(
        undecodable_names(&r).is_empty(),
        "{:?}",
        undecodable_names(&r)
    );
    let meta = r.hdf5_metadata().expect("resolves");
    let want: Vec<Option<f64>> = (0..24).map(|k| Some(0.25 * f64::from(k))).collect();
    for name in ["plugin_optional", "mandatory_skipped"] {
        let v = meta
            .variables
            .iter()
            .find(|v| v.name == name)
            .unwrap_or_else(|| panic!("{name} listed"));
        assert_eq!(
            r.decode_variable_raw(v.decode_index).expect("reads"),
            want,
            "{name}"
        );
    }
}

/// A third-party filter that ran is named, though h5py with hdf5plugin, and
/// netCDF-C, write it optional: the flag says libhdf5 may skip it, and the
/// chunk mask says it did not (#1855). Each is named with the refusal a read
/// of it gives. LZ4 is read through a fixed array, a version-1 B-tree and an
/// extensible array, each also with its first chunk alone skipping it.
#[test]
fn of_several_chunks_an_optional_filter_that_ran_is_named() {
    for (bytes, names, id, codec) in [
        (
            LZ4,
            &["lz4", "lz4_btree", "lz4_unlimited"][..],
            "32004",
            "LZ4",
        ),
        (BZIP2, &["bz"][..], "307", "BZIP2"),
        // The first chunk skipped LZ4, as libhdf5 skips an optional filter
        // on a chunk it fails on, and the other three ran it: a filter that
        // ran on any chunk of the index's first block is named.
        (
            FIRST_SKIPPED,
            &["bt_first_skipped", "ea_first_skipped", "fa_first_skipped"][..],
            "32004",
            "LZ4",
        ),
    ] {
        let r = reader(bytes);
        let (meta, unread) = r.hdf5_metadata_with_unread().expect("resolves");
        let got: Vec<&str> = unread
            .undecodable()
            .iter()
            .map(|u| u.name.as_str())
            .collect();
        assert_eq!(got, names);
        for u in unread.undecodable() {
            let v = meta
                .variables
                .iter()
                .find(|v| v.name == u.name)
                .expect("still listed");
            let err = r
                .decode_variable_raw(v.decode_index)
                .expect_err("the read refuses it");
            assert_eq!(u.reason, err.to_string(), "{}", u.name);
            assert!(u.reason.contains(id), "{}: {}", u.name, u.reason);
            // The filter by its registered name, as data (#1136).
            assert_eq!(
                u.cause,
                LeftOutCause::unsupported_codec(codec),
                "{}",
                u.name
            );
        }
    }
}

/// A chunk index the read refuses before it meets a filter is the read's to
/// report, so the listing does not name the variable for a filter (#2291).
/// That is a fixed or extensible array whose header or first block states a
/// version above the one the specification defines, a client id other than
/// 0 or 1, or a data block whose client id disagrees with its header, and a
/// version-1 B-tree whose node is not of raw data chunks or that never
/// reaches a leaf. Before, the probe read past the version and the block's
/// client id as if they were right, and fell back to "every filter ran" on
/// the rest, so the listing named the variable with a filter refusal the
/// read never gives.
#[test]
fn an_index_the_read_refuses_is_left_to_it() {
    use fieldglass_core::FieldglassError;
    // `LZ4`'s chunk indexes: the fixed array (`lz4`) header at 447 and data
    // block at 475, the extensible array (`lz4_unlimited`) header at 2476 and
    // index block at 2548, each with its version after the signature and its
    // client id after that; and the B-tree (`lz4_btree`) node at 4704, with
    // its node type at +4, its level at +5, and its first child's address
    // at 4760.
    let newer = |version: u8| -> FieldglassError {
        FieldglassError::UnsupportedSection(format!("version {version}"))
    };
    let damage = || FieldglassError::Parse(String::new());
    // Each row: the variable, the bytes to patch (offset, what is there, what
    // goes there), the refusal's kind, and what its text names.
    let byte = |at: usize, was: u8, now: u8| (at, vec![was], vec![now]);
    let rows = [
        ("lz4", vec![byte(451, 0, 1)], newer(1), "Fixed Array header"),
        (
            "lz4",
            vec![byte(451, 0, 255)],
            newer(255),
            "Fixed Array header",
        ),
        (
            "lz4",
            vec![byte(479, 0, 1)],
            newer(1),
            "Fixed Array data block",
        ),
        (
            "lz4",
            vec![byte(479, 0, 255)],
            newer(255),
            "Fixed Array data block",
        ),
        ("lz4", vec![byte(452, 1, 2)], damage(), "client id"),
        (
            "lz4",
            vec![byte(480, 1, 0)],
            damage(),
            "client id disagrees",
        ),
        (
            "lz4_unlimited",
            vec![byte(2480, 0, 1)],
            newer(1),
            "Extensible Array header",
        ),
        (
            "lz4_unlimited",
            vec![byte(2552, 0, 1)],
            newer(1),
            "Extensible Array index block",
        ),
        (
            "lz4_unlimited",
            vec![byte(2481, 1, 2)],
            damage(),
            "client id",
        ),
        ("lz4_btree", vec![byte(4708, 1, 0)], damage(), "node type"),
        // The node at level 1, its own first child: a tree that never
        // reaches a leaf.
        (
            "lz4_btree",
            vec![
                byte(4709, 0, 1),
                (
                    4760,
                    7320u64.to_le_bytes().to_vec(),
                    4704u64.to_le_bytes().to_vec(),
                ),
            ],
            damage(),
            "",
        ),
    ];
    for (name, patches, want, says) in rows {
        let mut file = LZ4.to_vec();
        for (at, was, now) in &patches {
            assert_eq!(
                &file[*at..*at + was.len()],
                &was[..],
                "{name}: the bytes at {at}"
            );
            // An array block is re-checksummed, so its field, not its
            // checksum, is what the read refuses (#2518). The B-tree node
            // is version 1, which has none.
            let block = (at.saturating_sub(64)..=*at).rev().find(|&b| {
                [b"FAHD", b"FADB", b"EAHD", b"EAIB", b"TREE"]
                    .iter()
                    .any(|sig| file[b..].starts_with(*sig))
            });
            match block {
                Some(b) if !file[b..].starts_with(b"TREE") => {
                    hdf5_support::patch_resealed(&mut file, b, *at, now);
                }
                _ => file[*at..*at + now.len()].copy_from_slice(now),
            }
        }
        let r = reader(&file);
        let named = undecodable_names(&r);
        let others: Vec<&str> = ["lz4", "lz4_btree", "lz4_unlimited"]
            .into_iter()
            .filter(|n| *n != name)
            .collect();
        assert_eq!(named, others, "{name} {patches:?}");
        let err = r
            .decode_variable_raw(decode_index(&r, &file, name))
            .expect_err("the read refuses it");
        assert_eq!(
            std::mem::discriminant(&err),
            std::mem::discriminant(&want),
            "{name} {patches:?}: {err:?}"
        );
        let wanted = match &want {
            FieldglassError::UnsupportedSection(m) => format!("{says} {m}"),
            _ => says.to_string(),
        };
        assert!(
            err.to_string().contains(&wanted),
            "{name} {patches:?}: {err}"
        );
    }
}

/// A chunk-index block whose checksum no longer matches is the read's to
/// refuse, so the listing does not name its variable for a filter (#2518).
/// Each field changed here is one the listing's probe does not need, so
/// before #2518 the probe read past it, named the variable for LZ4, and the
/// read decoded it. `LZ4`'s blocks are as [`an_index_the_read_refuses_is_left_to_it`]
/// gives them: the fixed array's page bits, its data block's first stored
/// chunk size, the extensible array's first statistic and its index block's
/// first stored chunk size.
#[test]
fn an_index_block_that_fails_its_checksum_is_left_to_the_read() {
    for (name, at, bump, block) in [
        ("lz4", 447 + 7, 1, "Fixed Array header"),
        ("lz4", 475 + 14 + 8, 1, "Fixed Array data block"),
        ("lz4_unlimited", 2476 + 12, 1, "Extensible Array header"),
        (
            "lz4_unlimited",
            2548 + 14 + 8,
            1,
            "Extensible Array index block",
        ),
    ] {
        let mut file = LZ4.to_vec();
        file[at] = file[at].wrapping_add(bump);
        let r = reader(&file);
        let others: Vec<&str> = ["lz4", "lz4_btree", "lz4_unlimited"]
            .into_iter()
            .filter(|n| *n != name)
            .collect();
        assert_eq!(undecodable_names(&r), others, "{name} at {at}");
        let err = r
            .decode_variable_raw(decode_index(&r, &file, name))
            .expect_err("the read refuses it");
        assert!(
            err.to_string()
                .contains(&format!("{block} checksum mismatch")),
            "{name} at {at}: {err}"
        );
    }
}

/// A field on an axis whose coordinate a read cannot decode is placed as if
/// the axis had no coordinate when the host passes the listing's undecodable
/// names: source-only, so it still renders (#1855). The coordinate asked of
/// and answered absent is `x`, and only `x`.
#[test]
fn a_field_on_an_undecodable_coordinate_is_placed_source_only() {
    let r = reader(LISTING);
    let view = r.view().expect("resolves");
    let field = view
        .renderable_variables()
        .into_iter()
        .find(|v| v.name == "field")
        .expect("field is renderable");
    let undecodable = undecodable_names(&r);
    let skipped = std::cell::RefCell::new(Vec::new());
    let absent = |name: &str| {
        let hit = undecodable.iter().any(|u| u == name);
        if hit {
            skipped.borrow_mut().push(name.to_owned());
        }
        hit
    };
    let placement = r
        .slice_placement_with_absent(&view, &field, 0, 1, absent)
        .expect("placed, not refused");
    assert_eq!(placement.geometry.label(), fieldglass_core::cf::SOURCE_ONLY);
    assert_eq!(*skipped.borrow(), ["x"]);
    assert_eq!(
        r.curvilinear_index_with_absent(&view, &field, 0, 1, |n| undecodable
            .iter()
            .any(|u| u == n))
            .expect("no error"),
        None
    );
}

/// The 0.6.1 entry points keep their documented errors: a coordinate that
/// cannot be read is one, and here it is the filter's refusal (#1855).
#[test]
fn the_entry_points_without_absent_still_refuse_the_coordinate() {
    let r = reader(LISTING);
    let view = r.view().expect("resolves");
    let field = view
        .renderable_variables()
        .into_iter()
        .find(|v| v.name == "field")
        .expect("field is renderable");
    let x = undecodable_names(&r)
        .iter()
        .position(|n| n == "x")
        .expect("x is named");
    let (_, unread) = r.hdf5_metadata_with_unread().expect("resolves");
    let reason = &unread.undecodable()[x].reason;
    for err in [
        r.slice_placement(&view, &field, 0, 1).map(|_| ()),
        r.slice_geometry(&view, &field, 0, 1).map(|_| ()),
    ] {
        let err = err.expect_err("the 0.6.1 error");
        assert!(
            matches!(err, fieldglass_core::FieldglassError::UnsupportedSection(_)),
            "{err:?}"
        );
        assert_eq!(&err.to_string(), reason);
    }
    let source = NetcdfArrays::new(&r, &view);
    let err =
        fieldglass_core::cf::slice_placement(&source, "field", 0, 1).expect_err("the 0.6.1 error");
    assert_eq!(&err.to_string(), reason);
}
