//! kerchunk's `grib` codec at this crate's seam (#2065): the codec is read
//! in both editions, a store with no decoder lists the array as undecodable
//! naming the codec, and a store given one reads the chunk through it.
//!
//! The decoder here is a stand-in that hands back fixed numbers, so what is
//! checked is the store and the chain around it. The real GRIB decode, over
//! kerchunk's own references, is the `fieldglass` umbrella's
//! `tests/kerchunk_grib.rs`.
#![cfg(feature = "codecs")]

use std::borrow::Cow;
use std::sync::Arc;

use fieldglass_core::bytes::MemoryObjects;
use fieldglass_zarr::{
    ArraySource, ChunkDecoder, Codec, FieldglassError, GribDecode, GribDecoded, GribOutput,
    GribRequest, LeftOutCause, ObjectSource, RangeOrigin, ZarrStore,
};

/// Hands back `count` numbers, `0.1, 1.1, 2.1, ...` for values with the
/// third missing, and the output kind as the number for a coordinate, on a
/// grid it says is `rows` by `columns`. It checks it was asked for the
/// chunk's own grid, `(2, 3)`.
#[derive(Debug)]
struct Fixed {
    rows: usize,
    columns: usize,
    count: usize,
}

impl GribDecode for Fixed {
    fn decode(&self, request: GribRequest<'_>) -> Result<GribDecoded, FieldglassError> {
        assert_eq!(request.message(), b"GRIB message");
        assert_eq!(request.shape(), (2, 3));
        // The codec comes with the request, so a decoder can check the
        // message's parameter against `var`.
        assert_eq!(request.codec().output(), request.output());
        assert!(
            matches!(request.codec().var(), "t2m" | "latitude" | "longitude"),
            "{:?}",
            request.codec()
        );
        let values = (0..self.count)
            .map(|k| match request.output() {
                GribOutput::Values => (k != 2).then_some(k as f64 + 0.1),
                GribOutput::Latitudes => Some(-1.0),
                _ => Some(-2.0),
            })
            .collect();
        Ok(GribDecoded::new(values, self.rows, self.columns))
    }
}

/// The decoder of a message whose grid is the chunk's.
fn six() -> Arc<dyn GribDecode> {
    Arc::new(Fixed {
        rows: 2,
        columns: 3,
        count: 6,
    })
}

fn v2(filter: &str) -> MemoryObjects {
    MemoryObjects::from_iter([
        (".zgroup".to_string(), br#"{"zarr_format": 2}"#.to_vec()),
        (
            "t/.zarray".to_string(),
            format!(
                r#"{{"zarr_format": 2, "shape": [2, 3], "chunks": [2, 3], "dtype": "<f8",
                    "fill_value": null, "order": "C", "compressor": null,
                    "filters": [{filter}]}}"#
            )
            .into_bytes(),
        ),
        ("t/0.0".to_string(), b"GRIB message".to_vec()),
    ])
}

const T2M: &str = r#"{"id": "grib", "var": "t2m", "dtype": "float64"}"#;

/// A `dtype` that is no float is refused in words, not as the enum that
/// holds it.
#[test]
fn an_integer_dtype_is_refused_in_words() {
    let store =
        ZarrStore::open(v2(r#"{"id": "grib", "var": "t2m", "dtype": "int32"}"#)).expect("opens");
    let left = store.undecodable();
    assert_eq!(left.len(), 1, "{left:?}");
    let reason = &left[0].reason;
    assert!(
        reason.contains("4-byte signed integer elements"),
        "{reason}"
    );
    assert!(!reason.contains(" Int "), "{reason}");
}

#[test]
fn a_store_without_a_decoder_names_the_codec() {
    let store = ZarrStore::open(v2(T2M)).expect("opens");
    let left = store.undecodable();
    assert_eq!(left.len(), 1);
    assert!(
        matches!(&left[0].cause, LeftOutCause::UnsupportedCodec { codec, .. } if codec == "grib"),
        "{left:?}"
    );
    let err = store.read_region("t", &[0..2, 0..3]).expect_err("refused");
    assert!(err.to_string().contains("no GRIB decoder"), "{err}");
}

#[test]
fn a_store_with_a_decoder_reads_through_it() {
    let store = ZarrStore::open(v2(T2M))
        .expect("opens")
        .with_grib_decoder(six());
    assert!(store.undecodable().is_empty());
    assert_eq!(
        store.read_region("t", &[0..2, 1..3]).expect("reads"),
        vec![Some(1.1), None, Some(4.1), Some(5.1)]
    );
}

#[test]
fn a_coordinate_var_asks_for_coordinates() {
    let lat = r#"{"id": "grib", "var": "latitude", "dtype": "float64"}"#;
    let store = ZarrStore::open(v2(lat))
        .expect("opens")
        .with_grib_decoder(six());
    assert_eq!(
        store.read_region("t", &[0..1, 0..1]).expect("reads"),
        vec![Some(-1.0)]
    );
    let lon = r#"{"id": "grib", "var": "longitude"}"#;
    let store = ZarrStore::open(v2(lon))
        .expect("opens")
        .with_grib_decoder(six());
    assert_eq!(
        store.read_region("t", &[0..1, 0..1]).expect("reads"),
        vec![Some(-2.0)]
    );
}

#[test]
fn a_message_of_the_wrong_size_is_refused() {
    let five = Arc::new(Fixed {
        rows: 2,
        columns: 3,
        count: 5,
    });
    let store = ZarrStore::open(v2(T2M))
        .expect("opens")
        .with_grib_decoder(five);
    let err = store.read_region("t", &[0..2, 0..3]).expect_err("refused");
    assert!(err.to_string().contains("gave 5 numbers"), "{err}");
}

/// A grid of the chunk's count but another shape, such as a message's
/// columns read as rows, would put every point in the wrong place.
#[test]
fn a_message_of_the_same_count_and_another_shape_is_refused() {
    let transposed = Arc::new(Fixed {
        rows: 3,
        columns: 2,
        count: 6,
    });
    let store = ZarrStore::open(v2(T2M))
        .expect("opens")
        .with_grib_decoder(transposed);
    let err = store.read_region("t", &[0..2, 0..3]).expect_err("refused");
    assert!(err.to_string().contains("3 rows by 2 columns"), "{err}");
}

/// The store's objects, each key read from a range of one file, as a
/// kerchunk reference reads it.
#[derive(Debug)]
struct Referenced(MemoryObjects);

impl ObjectSource for Referenced {
    fn get(&self, key: &str) -> Result<Option<Cow<'_, [u8]>>, FieldglassError> {
        self.0.get(key)
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>, FieldglassError> {
        self.0.list(prefix)
    }

    fn list_children(&self, prefix: &str) -> Result<Vec<String>, FieldglassError> {
        self.0.list_children(prefix)
    }

    fn range_origin(&self, key: &str) -> Option<RangeOrigin> {
        (key == "t/0.0").then(|| RangeOrigin::new("f.grib2", 1000, Some(12)))
    }
}

/// The two refusals of what a third-party decoder gave, a grid of another
/// shape and a count other than the grid's, name the chunk and where its
/// source read it from, as a refusal of the decoder's own does (#2398).
#[test]
fn a_refusal_of_what_the_decoder_gave_names_the_chunk() {
    let cases = [
        (
            Fixed {
                rows: 3,
                columns: 2,
                count: 6,
            },
            "parse error: the GRIB message is a grid of 3 rows by 2 columns, and the chunk's \
             shape 2 × 3 is 2 by 3",
        ),
        (
            Fixed {
                rows: 2,
                columns: 3,
                count: 5,
            },
            "parse error: the GRIB decoder gave 5 numbers for a grid of 2 rows by 3 columns",
        ),
    ];
    for (decoder, said) in cases {
        let decoder: Arc<dyn GribDecode> = Arc::new(decoder);
        let referenced = ZarrStore::open(Referenced(v2(T2M)))
            .expect("opens")
            .with_grib_decoder(Arc::clone(&decoder));
        let err = referenced
            .read_region("t", &[0..2, 0..3])
            .expect_err("refused");
        assert!(matches!(err, FieldglassError::Parse(_)), "{err:?}");
        assert_eq!(
            err.to_string(),
            format!("{said} (in chunk \"t/0.0\", read from byte 1000 of \"f.grib2\")")
        );
        // A source of whole objects has nothing to say of where; the key
        // is still named.
        let plain = ZarrStore::open(v2(T2M))
            .expect("opens")
            .with_grib_decoder(Arc::clone(&decoder));
        let err = plain.read_region("t", &[0..2, 0..3]).expect_err("refused");
        assert_eq!(err.to_string(), format!("{said} (in chunk \"t/0.0\")"));
        // Decoded alone, the chunk has no key to name.
        let chunk = ChunkDecoder::from_v2_metadata(&format!(
            r#"{{"zarr_format": 2, "shape": [2, 3], "chunks": [2, 3], "dtype": "<f8",
                "fill_value": null, "order": "C", "compressor": null,
                "filters": [{T2M}]}}"#
        ))
        .expect("the metadata reads");
        let err = chunk
            .decode_grib(b"GRIB message", decoder.as_ref())
            .expect_err("refused");
        assert_eq!(err.to_string(), format!("{said} (in this chunk)"));
    }
}

/// kerchunk's combined references stack messages along leading axes, each
/// chunk one message: a leading axis of one is read through, a chunk of two
/// grids is refused when the store opens.
#[test]
fn a_chunk_is_one_grid_after_leading_axes_of_one() {
    let objects = |chunks: &str| {
        MemoryObjects::from_iter([
            (".zgroup".to_string(), br#"{"zarr_format": 2}"#.to_vec()),
            (
                "t/.zarray".to_string(),
                format!(
                    r#"{{"zarr_format": 2, "shape": [2, 2, 3], "chunks": {chunks}, "dtype": "<f8",
                        "fill_value": null, "order": "C", "compressor": null,
                        "filters": [{T2M}]}}"#
                )
                .into_bytes(),
            ),
            ("t/1.0.0".to_string(), b"GRIB message".to_vec()),
        ])
    };
    let store = ZarrStore::open(objects("[1, 2, 3]"))
        .expect("opens")
        .with_grib_decoder(six());
    assert_eq!(
        store.read_region("t", &[1..2, 1..2, 0..2]).expect("reads"),
        vec![Some(3.1), Some(4.1)]
    );
    let store = ZarrStore::open(objects("[2, 1, 3]"))
        .expect("opens")
        .with_grib_decoder(six());
    let left = store.undecodable();
    assert_eq!(left.len(), 1, "{left:?}");
    assert!(
        left[0]
            .reason
            .contains("a chunk of shape 2 × 1 × 3 is not one grid"),
        "{left:?}"
    );
}

#[test]
fn the_v3_spelling_reads_too() {
    let objects = MemoryObjects::from_iter([
        (
            "zarr.json".to_string(),
            br#"{"zarr_format": 3, "node_type": "group"}"#.to_vec(),
        ),
        (
            "t/zarr.json".to_string(),
            br#"{"zarr_format": 3, "node_type": "array", "shape": [2, 3],
                "data_type": "float32",
                "chunk_grid": {"name": "regular", "configuration": {"chunk_shape": [2, 3]}},
                "chunk_key_encoding": {"name": "default"}, "fill_value": 0,
                "codecs": [{"name": "grib",
                            "configuration": {"var": "t2m", "dtype": "float32"}}]}"#
                .to_vec(),
        ),
        ("t/c/0/0".to_string(), b"GRIB message".to_vec()),
    ]);
    let store = ZarrStore::open(objects)
        .expect("opens")
        .with_grib_decoder(six());
    assert_eq!(
        store.read_region("t", &[0..1, 0..2]).expect("reads"),
        // Cast to float32, as kerchunk casts.
        vec![Some(f64::from(0.1f32)), Some(f64::from(1.1f32))]
    );
}

#[test]
fn the_chain_lists_the_codec() {
    let decoder = ChunkDecoder::from_v2_metadata(
        r#"{"zarr_format": 2, "shape": [2, 3], "chunks": [2, 3], "dtype": "<f8",
            "fill_value": null, "order": "C", "compressor": null,
            "filters": [{"id": "grib", "var": "t2m", "dtype": "float64"}]}"#,
    )
    .expect("builds");
    let [Codec::Grib(codec)] = decoder.chain().steps() else {
        panic!("{:?}", decoder.chain());
    };
    assert_eq!((codec.var(), codec.output()), ("t2m", GribOutput::Values));
    // Without a decoder, the plain decode refuses rather than reading the
    // message's bytes as numbers.
    let err = decoder.decode(b"GRIB message").expect_err("refused");
    assert!(err.to_string().contains("decode_grib"), "{err}");
}

#[test]
fn an_unknown_v3_option_is_refused_by_name() {
    let err = ChunkDecoder::from_v3_metadata(
        r#"{"zarr_format": 3, "node_type": "array", "shape": [2, 3],
            "data_type": "float64",
            "chunk_grid": {"name": "regular", "configuration": {"chunk_shape": [2, 3]}},
            "chunk_key_encoding": {"name": "default"}, "fill_value": 0,
            "codecs": [{"name": "grib",
                        "configuration": {"var": "t2m", "dtype": "float64", "id": "grib"}}]}"#,
    )
    .expect_err("refused");
    assert!(err.to_string().contains("\"id\""), "{err}");
}

/// Stated as the compressor rather than a filter, the codec is still the one
/// step of the chain, and zarr-python decodes it the same way.
#[test]
fn the_codec_as_the_compressor_reads_too() {
    let objects = MemoryObjects::from_iter([
        (".zgroup".to_string(), br#"{"zarr_format": 2}"#.to_vec()),
        (
            "t/.zarray".to_string(),
            format!(
                r#"{{"zarr_format": 2, "shape": [2, 3], "chunks": [2, 3], "dtype": "<f8",
                    "fill_value": null, "order": "C", "compressor": {T2M},
                    "filters": null}}"#
            )
            .into_bytes(),
        ),
        ("t/0.0".to_string(), b"GRIB message".to_vec()),
    ]);
    let store = ZarrStore::open(objects)
        .expect("opens")
        .with_grib_decoder(six());
    assert!(store.undecodable().is_empty());
    assert_eq!(
        store.read_region("t", &[0..1, 0..2]).expect("reads"),
        vec![Some(0.1), Some(1.1)]
    );
}

/// A message on a grid of one row.
#[derive(Debug)]
struct OneRow;

impl GribDecode for OneRow {
    fn decode(&self, request: GribRequest<'_>) -> Result<GribDecoded, FieldglassError> {
        assert_eq!(request.shape(), (1, 3), "a one-axis chunk is one row");
        Ok(GribDecoded::new(
            vec![Some(7.0), Some(8.0), Some(9.0)],
            1,
            3,
        ))
    }
}

/// A one-axis chunk is asked for as one row of its length.
#[test]
fn a_one_axis_chunk_is_one_row() {
    let objects = MemoryObjects::from_iter([
        (".zgroup".to_string(), br#"{"zarr_format": 2}"#.to_vec()),
        (
            "t/.zarray".to_string(),
            format!(
                r#"{{"zarr_format": 2, "shape": [3], "chunks": [3], "dtype": "<f8",
                    "fill_value": null, "order": "C", "compressor": null,
                    "filters": [{T2M}]}}"#
            )
            .into_bytes(),
        ),
        ("t/0".to_string(), b"GRIB message".to_vec()),
    ]);
    let store = ZarrStore::open(objects)
        .expect("opens")
        .with_grib_decoder(Arc::new(OneRow));
    assert_eq!(
        store
            .read_region("t", std::slice::from_ref(&(1..3)))
            .expect("reads"),
        vec![Some(8.0), Some(9.0)]
    );
}

/// Two `grib` codecs in one chain leave nothing else to name, so the refusal
/// names the second one.
#[test]
fn a_second_grib_codec_is_named() {
    let err = ChunkDecoder::from_v2_metadata(&format!(
        r#"{{"zarr_format": 2, "shape": [2, 3], "chunks": [2, 3], "dtype": "<f8",
            "fill_value": null, "order": "C", "compressor": null,
            "filters": [{T2M}, {T2M}]}}"#
    ))
    .expect_err("refused");
    assert!(
        matches!(
            &err,
            FieldglassError::UnsupportedSection(said) if said ==
                "kerchunk's `grib` codec is decoded only as the one codec of its array, and \
                 this array also states a second `grib` (a v2 `order` of `F` counts as a \
                 `transpose`)"
        ),
        "{err}"
    );
    // Beside another codec as well, both are named.
    let err = ChunkDecoder::from_v2_metadata(&format!(
        r#"{{"zarr_format": 2, "shape": [2, 3], "chunks": [2, 3], "dtype": "<f8",
            "fill_value": null, "order": "C", "compressor": {{"id": "zlib"}},
            "filters": [{T2M}, {T2M}]}}"#
    ))
    .expect_err("refused");
    assert!(
        err.to_string()
            .contains("also states a second `grib`, `zlib` (a v2"),
        "{err}"
    );
}

/// `n` values as a message stores them, each the index it is stored at.
fn stored(n: usize) -> Vec<Option<f64>> {
    (0..n).map(|k| Some(k as f64)).collect()
}

/// The stored indices `order` names, as values.
fn numbered(order: &[usize]) -> Vec<Option<f64>> {
    order.iter().map(|&k| Some(k as f64)).collect()
}

/// Points stored column by column (Flag Table 3.4 bit 3) are read back into
/// rows: a grid of 2 rows by 3 columns stored as its three columns of two.
#[test]
fn from_scan_order_reads_columns_into_rows() {
    let decoded = GribDecoded::from_scan_order(stored(6), 2, 3, 0x20).expect("ordered");
    assert_eq!(decoded.shape(), (2, 3));
    assert_eq!(decoded.values(), numbered(&[0, 2, 4, 1, 3, 5]));
}

/// Alternate rows scanned in opposite directions (bit 4) come back with
/// every row running the way the first does.
#[test]
fn from_scan_order_turns_every_second_row_around() {
    let decoded = GribDecoded::from_scan_order(stored(9), 3, 3, 0x10).expect("ordered");
    assert_eq!(decoded.values(), numbered(&[0, 1, 2, 5, 4, 3, 6, 7, 8]));
}

/// eccodes' coordinates of an alternate-row message already run every row
/// one way, so only the column-major order is undone for them.
#[test]
fn coordinates_from_scan_order_turns_no_row_around() {
    let decoded = GribDecoded::coordinates_from_scan_order(stored(9), 3, 3, 0x10).expect("ordered");
    assert_eq!(decoded.values(), stored(9));
    let decoded = GribDecoded::coordinates_from_scan_order(stored(6), 2, 3, 0x20).expect("ordered");
    assert_eq!(decoded.values(), numbered(&[0, 2, 4, 1, 3, 5]));
    let err = GribDecoded::coordinates_from_scan_order(stored(6), 2, 3, 0x30).expect_err("refused");
    assert!(
        matches!(err, FieldglassError::UnsupportedSection(_)),
        "{err}"
    );
}

/// The direction bits change where the grid starts, not the order its
/// values are in, so they are left alone; a mode of 0 changes nothing.
#[test]
fn from_scan_order_leaves_the_directions() {
    for mode in [0x00, 0x80, 0x40, 0xC0] {
        let decoded = GribDecoded::from_scan_order(stored(6), 2, 3, mode).expect("ordered");
        assert_eq!(decoded.values(), stored(6), "mode {mode:#04x}");
    }
}

/// Both order bits together, and a count that is not the grid's, are
/// refused rather than ordered some way.
#[test]
fn from_scan_order_refuses_what_it_cannot_order() {
    let err = GribDecoded::from_scan_order(stored(6), 2, 3, 0x30).expect_err("refused");
    assert!(
        matches!(&err, FieldglassError::UnsupportedSection(said) if said.contains("bit 3")),
        "{err}"
    );
    for (n, rows, columns) in [(5, 2, 3), (7, 2, 3), (0, 2, 3), (2, usize::MAX, 2)] {
        let err =
            GribDecoded::from_scan_order(stored(n), rows, columns, 0x20).expect_err("refused");
        assert!(
            matches!(&err, FieldglassError::Parse(said) if said.contains("do not fill")),
            "{n}: {err}"
        );
    }
}

/// A `grib` chunk is one GRIB message, decoded whole to values, so it is
/// held to the field cap; the refusal names the chunk's count, not the
/// region's, which here is one value, and the decoder is never asked
/// (#2813).
#[test]
fn a_grib_chunk_past_the_field_cap_names_the_chunk() {
    let objects = MemoryObjects::from_iter([
        (".zgroup".to_string(), br#"{"zarr_format": 2}"#.to_vec()),
        (
            "t/.zarray".to_string(),
            format!(
                r#"{{"zarr_format": 2, "shape": [8200, 8192], "chunks": [8200, 8192],
                    "dtype": "<f8", "fill_value": null, "order": "C", "compressor": null,
                    "filters": [{T2M}]}}"#
            )
            .into_bytes(),
        ),
        ("t/0.0".to_string(), b"GRIB message".to_vec()),
    ]);
    let store = ZarrStore::open(objects)
        .expect("opens")
        .with_grib_decoder(six());
    let err = store.read_region("t", &[0..1, 0..1]).expect_err("refused");
    assert_eq!(
        err.to_string(),
        "a chunk of 67174400 values is decoded whole, more than the 67108864 one field \
         may hold. The file may be fine, or it may be damaged."
    );
}
