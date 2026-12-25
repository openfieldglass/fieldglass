//! A variable this build cannot read is listed and marked, with the reason as
//! data (#1136).
//!
//! The owner's decision on #1136: an array whose codec chain, or HDF5 filter
//! pipeline, this build does not decode stays in `Session::variables` at its
//! own index, carries `unreadable` naming why, and is named by
//! `Session::undecodable` too. Reading it still fails, with the error
//! `unreadable.reason` gives. `variables` and `left_out` keep their meaning.
//!
//! Each case goes through `Session`, the path both hosts take: a Zarr v2 store
//! built here (a `bz2` compressor, an unknown v3 codec, one inside a shard's
//! inner chain, and a malformed filter), and the committed HDF5 fixtures
//! `fieldglass-netcdf` records for #1855 (a bzip2 and a scale-offset filter).

use fieldglass::Selection;
use fieldglass::{DecodeOptions, LeftOutCause, MemoryObjects, Session, VariableInfo};

/// `{"zarr_format": 2, ...}` for a 2 × 2 `<f4` array in one chunk, with
/// `compressor` and `filters` as given.
fn zarray(compressor: &str, filters: &str) -> Vec<u8> {
    format!(
        "{{\"zarr_format\":2,\"shape\":[2,2],\"chunks\":[2,2],\"dtype\":\"<f4\",\
         \"fill_value\":0.0,\"order\":\"C\",\"compressor\":{compressor},\
         \"filters\":{filters}}}"
    )
    .into_bytes()
}

/// A Zarr v3 2 × 2 `float32` array in one chunk, through `codecs`.
fn v3_array(codecs: &str) -> Vec<u8> {
    format!(
        "{{\"zarr_format\":3,\"node_type\":\"array\",\"shape\":[2,2],\"data_type\":\"float32\",\
         \"chunk_grid\":{{\"name\":\"regular\",\"configuration\":{{\"chunk_shape\":[2,2]}}}},\
         \"chunk_key_encoding\":{{\"name\":\"v2\",\"configuration\":{{\"separator\":\".\"}}}},\
         \"fill_value\":0.0,\"codecs\":{codecs},\"attributes\":{{}}}}"
    )
    .into_bytes()
}

fn f4(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// `[1, 2, 3, 4]` as `<f4`, through Python's `bz2.compress(..., 5)`, what
/// numcodecs' `BZ2(level=5)` writes.
const BZ2_CHUNK: [u8; 49] = [
    66, 90, 104, 53, 49, 65, 89, 38, 83, 89, 211, 3, 222, 248, 0, 0, 1, 204, 64, 64, 0, 0, 0, 192,
    0, 64, 0, 32, 0, 48, 205, 52, 25, 144, 13, 36, 192, 183, 139, 185, 34, 156, 40, 72, 105, 129,
    239, 124, 0,
];

const BYTES: &str = "{\"name\":\"bytes\",\"configuration\":{\"endian\":\"little\"}}";

/// A v2 store with one array of each kind, at the root, so each is listed
/// by its own name in name order: `a_bz` (bz2), `b_ok` (uncompressed),
/// `c_malformed` (a `shuffle` filter whose `elementsize` is not a number),
/// and `d_fsc` (`fixedscaleoffset` as the compressor, which is decoded only
/// as a filter).
fn v2_store() -> Session {
    Session::open_store(MemoryObjects::from_iter([
        (".zgroup".to_string(), b"{\"zarr_format\":2}".to_vec()),
        (
            "a_bz/.zarray".to_string(),
            zarray("{\"id\":\"bz2\",\"level\":5}", "null"),
        ),
        ("a_bz/0.0".to_string(), BZ2_CHUNK.to_vec()),
        ("b_ok/.zarray".to_string(), zarray("null", "null")),
        ("b_ok/0.0".to_string(), f4(&[1.0, 2.0, 3.0, 4.0])),
        (
            "c_malformed/.zarray".to_string(),
            zarray("null", "[{\"id\":\"shuffle\",\"elementsize\":\"four\"}]"),
        ),
        ("c_malformed/0.0".to_string(), f4(&[1.0, 2.0, 3.0, 4.0])),
        (
            "d_fsc/.zarray".to_string(),
            zarray(
                "{\"id\":\"fixedscaleoffset\",\"offset\":0,\"scale\":1,\"dtype\":\"<f4\"}",
                "null",
            ),
        ),
    ]))
    .expect("the store opens")
}

/// A v3 store whose `plain` array is readable, whose `unknown` array names a
/// codec this build does not decode, and whose `sharded` array names one
/// inside its shard's inner chain.
fn v3_store() -> Session {
    let sharded = format!(
        "[{{\"name\":\"sharding_indexed\",\"configuration\":{{\"chunk_shape\":[1,2],\
         \"codecs\":[{BYTES},{{\"name\":\"numcodecs.bz2\",\"configuration\":{{\"level\":1}}}}],\
         \"index_codecs\":[{BYTES}],\"index_location\":\"end\"}}}}]"
    );
    Session::open_store(MemoryObjects::from_iter([
        (
            "zarr.json".to_string(),
            b"{\"zarr_format\":3,\"node_type\":\"group\",\"attributes\":{}}".to_vec(),
        ),
        (
            "plain/zarr.json".to_string(),
            v3_array(&format!("[{BYTES}]")),
        ),
        ("plain/0.0".to_string(), f4(&[1.0, 2.0, 3.0, 4.0])),
        ("sharded/zarr.json".to_string(), v3_array(&sharded)),
        (
            "unknown/zarr.json".to_string(),
            v3_array(&format!(
                "[{BYTES},{{\"name\":\"numcodecs.lzma\",\"configuration\":{{}}}}]"
            )),
        ),
    ]))
    .expect("the store opens")
}

fn named<'v>(vars: &'v [VariableInfo], name: &str) -> &'v VariableInfo {
    vars.iter()
        .find(|v| v.name == name)
        .unwrap_or_else(|| panic!("{name} is listed: {vars:?}"))
}

/// The error a slice of `variable` returns, on the one line a host shows.
fn read_error(session: &Session, variable: &VariableInfo) -> String {
    session
        .decode_slice(
            variable.index,
            variable.default_y_dim,
            variable.default_x_dim,
            &Selection::new(),
            &DecodeOptions::default(),
        )
        .expect_err("a read still fails")
        .message()
}

/// The acceptance on `bz2`: listed, at its own index, marked with the codec,
/// and a read fails with the error the mark gives. The readable array beside
/// it is not marked, and reads.
#[test]
fn a_bz2_array_is_listed_and_marked_with_its_codec() {
    let session = v2_store();
    let vars = session.variables();
    let names: Vec<&str> = vars.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(names, ["a_bz", "b_ok", "c_malformed", "d_fsc"]);

    let bz = named(&vars, "a_bz");
    assert_eq!(bz.index, 0, "it keeps its place");
    let unreadable = bz.unreadable.as_ref().expect("a_bz is marked");
    assert_eq!(
        unreadable.cause,
        LeftOutCause::UnsupportedCodec {
            codec: "bz2".to_string()
        }
    );
    assert!(unreadable.reason.contains("bz2"), "{}", unreadable.reason);
    let read = read_error(&session, bz);
    assert!(
        read.contains(&unreadable.reason),
        "the read fails with the error the mark gives: {read}"
    );

    let ok = named(&vars, "b_ok");
    assert_eq!(ok.unreadable, None);
    let field = session
        .decode_slice(ok.index, 0, 1, &Selection::new(), &DecodeOptions::default())
        .expect("b_ok reads");
    assert_eq!(field.ni * field.nj, 4);
}

/// What is not an unknown codec is still marked, with the reason the read
/// gives: a malformed filter is metadata that does not parse, and a codec
/// decoded only as a filter, used as the compressor, is unsupported.
#[test]
fn a_chain_that_does_not_build_is_marked_with_the_reads_refusal() {
    let session = v2_store();
    let vars = session.variables();
    for (name, cause) in [
        // Named by the document it is in (#2389).
        ("c_malformed", LeftOutCause::unreadable_document(".zarray")),
        ("d_fsc", LeftOutCause::Unsupported),
    ] {
        let v = named(&vars, name);
        let unreadable = v.unreadable.as_ref().expect("marked");
        assert_eq!(unreadable.cause, cause, "{name}");
        let read = read_error(&session, v);
        assert!(read.contains(&unreadable.reason), "{name}: {read}");
    }
}

/// A v3 codec name this build does not decode is named as the document
/// spells it, at the top of the chain and inside a shard's inner chain.
#[test]
fn a_v3_codec_is_named_where_it_sits() {
    let session = v3_store();
    let vars = session.variables();
    assert_eq!(named(&vars, "plain").unreadable, None);
    for (name, codec) in [("unknown", "numcodecs.lzma"), ("sharded", "numcodecs.bz2")] {
        let v = named(&vars, name);
        let unreadable = v.unreadable.as_ref().expect("marked");
        assert_eq!(
            unreadable.cause,
            LeftOutCause::UnsupportedCodec {
                codec: codec.to_string()
            },
            "{name}"
        );
        let read = read_error(&session, v);
        assert!(read.contains(&unreadable.reason), "{name}: {read}");
    }
}

/// `variables`, `undecodable` and `left_out` agree: every marked variable is
/// named undecodable with the same reason and code, every unmarked one is
/// not, and none of them is left out.
#[test]
fn the_mark_and_the_undecodable_list_agree() {
    for session in [v2_store(), v3_store()] {
        let undecodable = session.undecodable();
        let left_out = session.left_out();
        for v in session.variables() {
            let named = undecodable.iter().find(|u| u.name == v.name);
            match (&v.unreadable, named) {
                (None, None) => {}
                (Some(mark), Some(u)) => {
                    assert_eq!(mark.reason, u.reason, "{}", v.name);
                    assert_eq!(mark.cause, u.cause, "{}", v.name);
                }
                (mark, u) => panic!("{}: marked {mark:?}, named {u:?}", v.name),
            }
            assert!(
                !left_out.iter().any(|l| l.name == v.name),
                "{} is not left out",
                v.name
            );
        }
    }
}

/// The same rule for HDF5 filters: a variable stored through a filter this
/// build does not undo is marked with the filter's registered name, beside
/// the reason the read gives, which names its id.
#[cfg(feature = "netcdf")]
#[test]
fn an_hdf5_filter_is_named_too() {
    // Relative, so the suite also runs under `wasmtime --dir=..`.
    let fixtures = "../fieldglass-netcdf/tests/fixtures/";
    for (file, name, codec, id) in [
        ("netcdf4_bzip2_chunks.nc", "bz", "BZIP2", "307"),
        ("hdf5_scale_offset_listing.h5", "packed", "scaleoffset", "6"),
        ("hdf5_lz4_chunks.h5", "lz4", "LZ4", "32004"),
    ] {
        let bytes = std::fs::read(format!("{fixtures}{file}")).expect("the fixture");
        let session = Session::open(bytes).expect("opens");
        let vars = session.variables();
        let v = named(&vars, name);
        let unreadable = v.unreadable.as_ref().expect("marked");
        assert_eq!(
            unreadable.cause,
            LeftOutCause::UnsupportedCodec {
                codec: codec.to_string()
            },
            "{file}"
        );
        assert!(
            unreadable.reason.contains(&format!("HDF5 filter id {id} ")),
            "{file}: {}",
            unreadable.reason
        );
        let read = read_error(&session, v);
        assert!(read.contains(&unreadable.reason), "{file}: {read}");
        for other in vars.iter().filter(|o| o.unreadable.is_none()) {
            assert!(
                !session.undecodable().iter().any(|u| u.name == other.name),
                "{file}: {} is unmarked and not undecodable",
                other.name
            );
        }
    }
}

/// A Zarr v3 `float32` array of `shape` on `dims`, through `codecs`.
fn v3_on(shape: &str, dims: &str, codecs: &str, attrs: &str) -> Vec<u8> {
    format!(
        "{{\"zarr_format\":3,\"node_type\":\"array\",\"shape\":{shape},\"data_type\":\"float32\",\
         \"chunk_grid\":{{\"name\":\"regular\",\"configuration\":{{\"chunk_shape\":{shape}}}}},\
         \"chunk_key_encoding\":{{\"name\":\"default\",\"configuration\":{{\"separator\":\"/\"}}}},\
         \"fill_value\":0.0,\"codecs\":{codecs},\"dimension_names\":{dims},\"attributes\":{attrs}}}"
    )
    .into_bytes()
}

/// A Zarr coordinate a read cannot decode is now named undecodable, so a
/// field on it is placed as if it were absent, as an HDF5 one is (#1855):
/// the field is not marked, decodes, and says why it is not placed.
#[test]
fn a_field_on_an_unreadable_zarr_coordinate_still_decodes() {
    let plain = format!("[{BYTES}]");
    let lzma = format!("[{BYTES},{{\"name\":\"numcodecs.lzma\",\"configuration\":{{}}}}]");
    let session = Session::open_store(MemoryObjects::from_iter([
        (
            "zarr.json".to_string(),
            b"{\"zarr_format\":3,\"node_type\":\"group\",\"attributes\":{}}".to_vec(),
        ),
        (
            "lat/zarr.json".to_string(),
            v3_on("[2]", "[\"lat\"]", &lzma, "{\"units\":\"degrees_north\"}"),
        ),
        ("lat/c/0".to_string(), f4(&[10.0, 20.0])),
        (
            "lon/zarr.json".to_string(),
            v3_on("[2]", "[\"lon\"]", &plain, "{\"units\":\"degrees_east\"}"),
        ),
        ("lon/c/0".to_string(), f4(&[0.0, 90.0])),
        (
            "t/zarr.json".to_string(),
            v3_on("[2,2]", "[\"lat\",\"lon\"]", &plain, "{}"),
        ),
        ("t/c/0/0".to_string(), f4(&[1.0, 2.0, 3.0, 4.0])),
    ]))
    .expect("the store opens");
    let undecodable: Vec<String> = session.undecodable().into_iter().map(|u| u.name).collect();
    assert_eq!(undecodable, ["lat"]);
    let vars = session.variables();
    let t = named(&vars, "t");
    assert_eq!(t.unreadable, None);
    assert!(
        t.not_placed
            .as_deref()
            .is_some_and(|n| n.contains("\"lat\" cannot be decoded")),
        "{:?}",
        t.not_placed
    );
    let field = session
        .decode_slice(t.index, 0, 1, &Selection::new(), &DecodeOptions::default())
        .expect("t decodes, placed without lat");
    assert_eq!(field.ni * field.nj, 4);
}
