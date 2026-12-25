//! Each format crate, used the way a downstream crate would use it: as the
//! only Fieldglass dependency in the manifest.
//!
//! Every core type these tests name is reached through the format crate's own
//! re-export. `use fieldglass_core::…` does not compile here at all — the
//! crate is not a dependency — so a re-export that goes missing breaks the
//! build rather than quietly pushing `fieldglass-core = "…"` back into a
//! consumer's manifest, where forgetting `default-features = false` re-enables
//! `render` and `fs` for the whole graph (#537).

use std::borrow::Cow;
use std::cell::Cell;
use std::path::PathBuf;

// Aliased per crate rather than imported once: they all name the same type,
// and importing it from one crate would let a re-export dropped from any of
// the others still compile.
use fieldglass_geotiff::{Block, FieldglassError as GeotiffError, Tiff};
use fieldglass_grib1::{FieldglassError as Grib1Error, Grib1Reader, GridGeometry as Grib1Geometry};
use fieldglass_grib2::{
    FieldglassError as Grib2Error, Grib2Reader, GridGeometry as Grib2Geometry, GridTemplate,
};
use fieldglass_netcdf::{
    ByteRange, ByteSource, FieldglassError as NetcdfError, NetcdfBacking, NetcdfReader, array,
};
use fieldglass_zarr::{ChunkDecoder, FieldglassError as ZarrError};

/// Fixtures live with the crate that owns them; this package borrows them
/// rather than committing a second copy of a real operational field.
fn fixture(relative: &str) -> Vec<u8> {
    let path: PathBuf = [env!("CARGO_MANIFEST_DIR"), "..", "..", relative]
        .iter()
        .collect();
    std::fs::read(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
}

/// The gate that would otherwise fail open. Every other test in this file is
/// vacuous the moment `fieldglass-core` becomes a dependency of this package,
/// because the re-exported names would resolve through it instead.
#[test]
fn the_manifest_names_no_direct_core_dependency() {
    let manifest = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
        .expect("this package has a manifest");
    // Comments stripped first, so the substring search catches every spelling
    // a dependency can take — `[dependencies.fieldglass-core]` and
    // `fieldglass-core.workspace = true` as well as the plain one — without
    // tripping over the manifest's own prose about why it is absent.
    for (n, line) in manifest.lines().enumerate() {
        let code = line.split('#').next().unwrap_or("");
        assert!(
            !code.contains("fieldglass-core"),
            "Cargo.toml:{}: this package must not depend on fieldglass-core — \
             its absence is what every other test in this file rests on",
            n + 1
        );
    }
}

#[test]
fn every_format_crate_re_exports_one_error_type() {
    // Assigning across the aliases only compiles if they are the same type —
    // separate error enums per crate would be an API split, not a re-export.
    let from_grib2: Grib1Error = Grib2Error::out_of_range(1, 0);
    let from_netcdf: Grib1Error = NetcdfError::out_of_range(1, 0);
    let from_zarr: Grib1Error = ZarrError::out_of_range(1, 0);
    let from_geotiff: Grib1Error = GeotiffError::out_of_range(1, 0);
    assert!(matches!(from_geotiff, Grib1Error::OutOfRange { .. }));
    assert!(matches!(from_grib2, Grib1Error::OutOfRange { .. }));
    assert!(matches!(from_netcdf, Grib1Error::OutOfRange { .. }));
    assert!(matches!(from_zarr, Grib1Error::OutOfRange { .. }));

    let grib2_geometry: Grib1Geometry = Grib2Geometry::Unsupported {
        label: "spherical_harmonics".into(),
        declared: None,
    };
    assert_eq!(grib2_geometry.kind(), "unsupported");
}

// ── GRIB1 ────────────────────────────────────────────────────────────────────

#[test]
fn grib1_errors_are_matchable() {
    let whole = fixture("crates/fieldglass-grib1/tests/fixtures/reduced_gg_n32.grib1");

    // A message whose declared length runs past the end of the file, behind
    // the place the reader found it (`kind`, #1072). `let …
    // else` rather than `expect_err`: the reader derives `Debug` (#555), and
    // that `Debug` prints the whole file's bytes.
    let Err(truncated) = Grib1Reader::from_bytes(whole[..40].to_vec()) else {
        panic!("a truncated message must not parse");
    };
    match truncated.kind() {
        Grib1Error::Parse(message) => assert!(message.contains("bytes remain"), "{message}"),
        other => panic!("expected a parse error, got {other:?}"),
    }

    let reader = Grib1Reader::from_bytes(whole).expect("the whole fixture parses");
    match reader.decode_message_values(reader.message_count()) {
        Err(Grib1Error::OutOfRange { .. }) => {}
        Err(other) => panic!("expected an out-of-range error, got {other:?}"),
        Ok(_) => panic!("decoding past the last message must not succeed"),
    }
}

#[test]
fn grib1_reduced_grid_decodes_and_places() {
    let reader = Grib1Reader::from_bytes(fixture(
        "crates/fieldglass-grib1/tests/fixtures/reduced_gg_n32.grib1",
    ))
    .expect("the fixture parses");
    let gds = reader.messages()[0]
        .gds()
        .expect("a reduced Gaussian message carries a GDS");

    let (ni, nj) = gds.dimensions().expect("a reduced grid reports its raster");
    let raster = reader.decode_message_raster(0).expect("the raster decodes");
    assert_eq!(raster.len(), ni as usize * nj as usize);

    // The `From` impl is the crate's public API, so `GridGeometry` is a name a
    // consumer has to be able to write.
    match Grib1Geometry::from(gds) {
        Grib1Geometry::Gaussian(params) => {
            assert_eq!((params.ni, params.nj), (ni, nj));
            // Not the `Lo2` the message declares: a reduced grid's east edge is
            // the one its widened rows reach (#543).
            assert_eq!(
                params.lon_last,
                gds.raster_bounds()
                    .expect("a placed grid has bounds")
                    .lon_last
            );
        }
        other => panic!("expected a Gaussian geometry, got {other:?}"),
    }
}

// ── GRIB2 ────────────────────────────────────────────────────────────────────

#[test]
fn grib2_errors_are_matchable() {
    let whole = fixture("crates/fieldglass-grib2/tests/fixtures/octahedral_gaussian_o32.grib2");

    // A message whose declared length runs past the end of the file, behind
    // the place the reader found it (`kind`, #1072). `let …
    // else` rather than `expect_err`: the reader derives `Debug` (#555), and
    // that `Debug` prints the whole file's bytes.
    let Err(truncated) = Grib2Reader::from_bytes(whole[..40].to_vec()) else {
        panic!("a truncated message must not parse");
    };
    match truncated.kind() {
        Grib2Error::Parse(message) => assert!(
            message.contains("bytes are left from its start"),
            "{message}"
        ),
        other => panic!("expected a parse error, got {other:?}"),
    }

    let reader = Grib2Reader::from_bytes(whole).expect("the whole fixture parses");
    match reader.decode_message_values(reader.message_count()) {
        Err(Grib2Error::OutOfRange { .. }) => {}
        Err(other) => panic!("expected an out-of-range error, got {other:?}"),
        Ok(_) => panic!("decoding past the last message must not succeed"),
    }
}

#[test]
fn grib2_octahedral_grid_decodes_and_places() {
    let reader = Grib2Reader::from_bytes(fixture(
        "crates/fieldglass-grib2/tests/fixtures/octahedral_gaussian_o32.grib2",
    ))
    .expect("the fixture parses");
    let gds = reader.messages()[0].gds();

    let (ni, nj) = gds.dimensions().expect("a reduced grid reports its raster");
    let raster = reader.decode_message_raster(0).expect("the raster decodes");
    assert_eq!(raster.len(), ni as usize * nj as usize);

    match Grib2Geometry::from(gds) {
        Grib2Geometry::Gaussian(params) => {
            assert_eq!((params.ni, params.nj), (ni, nj));
            assert_eq!(
                params.lon_last,
                gds.raster_bounds()
                    .expect("a placed grid has bounds")
                    .lon_last
            );
        }
        other => panic!("expected a Gaussian geometry, got {other:?}"),
    }
}

/// Three §3 templates hand back a `core` parameter struct by value, so a
/// consumer that stores or forwards one has to be able to write the type.
/// These signatures are the claim; the fixtures below make one of each real.
fn azimuthal_ni(params: &fieldglass_grib2::LambertAzimuthalParams) -> u32 {
    params.ni
}

fn transverse_ni(params: &fieldglass_grib2::TransverseMercatorParams) -> u32 {
    params.ni
}

fn space_view_columns(params: &fieldglass_grib2::GeostationaryParams) -> u32 {
    params.ni
}

#[test]
fn grib2_projection_parameters_are_nameable() {
    let reader = Grib2Reader::from_bytes(fixture(
        "crates/fieldglass-grib2/tests/fixtures/lambert_azimuthal_efas.grib2",
    ))
    .expect("the fixture parses");
    let GridTemplate::LambertAzimuthal(template) = &reader.messages()[0].gds().template else {
        panic!("the fixture is a §3.140 grid");
    };
    let (ni, _) = reader.messages()[0]
        .gds()
        .dimensions()
        .expect("a placed grid");
    assert_eq!(azimuthal_ni(&template.projection_params()), ni);

    let reader = Grib2Reader::from_bytes(fixture(
        "crates/fieldglass-grib2/tests/fixtures/transverse_mercator_ukv.grib2",
    ))
    .expect("the fixture parses");
    let GridTemplate::TransverseMercator(template) = &reader.messages()[0].gds().template else {
        panic!("the fixture is a §3.12 grid");
    };
    let (ni, _) = reader.messages()[0]
        .gds()
        .dimensions()
        .expect("a placed grid");
    assert_eq!(transverse_ni(&template.projection_params()), ni);

    // No §3.90 fixture is committed, so the space-view parameters are proven
    // by the signature above and by naming the type here rather than by a
    // decode. `scan_grid` is `Option`: a template with no `Nr` has no grid.
    let no_grid: Option<fieldglass_grib2::GeostationaryParams> = None;
    assert!(no_grid.as_ref().map(space_view_columns).is_none());
}

// ── The shared WMO tables ────────────────────────────────────────────────────

#[test]
fn both_editions_read_center_and_sub_center_from_one_module() {
    // C-1 and C-11 give each edition its own center table; C-12 keys the
    // sub-center on the pair and is shared, so it lives in core. A consumer
    // rendering a message header needs both halves and should not have to know
    // which crate each one came from.
    assert_eq!(
        fieldglass_grib1::lookup_centre(7),
        Some("US National Weather Service - National Centres for Environmental Prediction (NCEP)")
    );
    assert_eq!(
        fieldglass_grib1::lookup_sub_centre(7, 4),
        Some("Environmental Modeling Center")
    );
    assert_eq!(
        fieldglass_grib2::lookup_sub_centre(7, 4),
        fieldglass_grib1::lookup_sub_centre(7, 4)
    );
}

// ── NetCDF ───────────────────────────────────────────────────────────────────

#[test]
fn netcdf_errors_are_matchable() {
    let Err(err) = NetcdfReader::from_bytes(b"neither CDF nor HDF5".to_vec()) else {
        panic!("garbage must not parse as NetCDF");
    };
    match err {
        NetcdfError::InvalidMagic { .. } => {}
        other => panic!("expected an invalid-magic error, got {other:?}"),
    }
}

/// A source that owns its bytes but refuses to hand out a borrow, the shape
/// ADR-0005 says a cache-backed remote source is forced into. Written here to
/// prove the trait is implementable from outside the workspace's own crates.
struct CountingSource {
    bytes: Vec<u8>,
    prefetched: Cell<usize>,
    reads: Cell<usize>,
}

impl ByteSource for CountingSource {
    fn size(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn prefetch(&self, ranges: &[ByteRange]) -> Result<(), NetcdfError> {
        self.prefetched.set(self.prefetched.get() + ranges.len());
        Ok(())
    }

    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, NetcdfError> {
        self.reads.set(self.reads.get() + 1);
        let end = range
            .end()
            .and_then(|e| usize::try_from(e).ok())
            .filter(|&e| e <= self.bytes.len())
            .ok_or_else(|| NetcdfError::out_of_range(0, self.bytes.len()))?;
        let start = usize::try_from(range.start)
            .map_err(|_| NetcdfError::out_of_range(0, self.bytes.len()))?;
        Ok(Cow::Owned(self.bytes[start..end].to_vec()))
    }
}

#[test]
fn netcdf_classic_decodes_through_a_caller_supplied_byte_source() {
    let bytes = fixture("crates/fieldglass-netcdf/tests/fixtures/ersst_v5_187001_cdf1.nc");
    let source = CountingSource {
        bytes: bytes.clone(),
        prefetched: Cell::new(0),
        reads: Cell::new(0),
    };
    let reader = NetcdfReader::from_source(source).expect("the fixture is a classic CDF file");

    // The reader's own backing is reachable without naming a core type, and
    // the variable is picked by name so the test does not depend on the
    // fixture's declaration order.
    let NetcdfBacking::Classic(header) = reader.backing() else {
        panic!("a classic backing");
    };
    let var_index = header
        .variables
        .iter()
        .position(|v| v.name == "sst")
        .expect("the fixture declares an `sst` variable");

    // Opening read the header; the decode reads the variable's runs, batched
    // into one prefetch, through the caller's source.
    reader.source().prefetched.set(0);
    reader.source().reads.set(0);
    let through_source = reader
        .decode_variable_raw(var_index)
        .expect("decode through the source");
    assert!(reader.source().prefetched.get() > 0);
    assert!(reader.source().reads.get() > 0);
    let shape = reader.variable_shape(var_index).expect("a shape");
    assert_eq!(
        through_source.len() as u64,
        shape.iter().product::<u64>(),
        "one value per element of sst"
    );

    // Same answer as the in-memory path, which is the only claim that makes
    // the seam worth having.
    let direct = NetcdfReader::from_bytes(bytes)
        .expect("the fixture parses")
        .decode_variable_raw(var_index)
        .expect("in-memory decode");
    assert_eq!(direct, through_source);
}

/// The dataset view is made of core's array model (#684), and every type it
/// hands back can be named through `fieldglass_netcdf::array`.
#[test]
fn netcdf_view_names_the_array_model_through_the_format_crate() {
    let bytes = fixture("crates/fieldglass-netcdf/tests/fixtures/ersst_v5_187001_cdf1.nc");
    let view = NetcdfReader::from_bytes(bytes)
        .expect("the fixture parses")
        .view()
        .expect("a classic file always has a view");

    let group: array::Group = view.group();
    let dimensions: &[array::Dimension] = &view.dims;
    assert_eq!(group.dimensions, dimensions);

    let sst: &array::ArrayDescription = &view
        .vars
        .iter()
        .find(|v| v.name() == "sst")
        .expect("the fixture declares an `sst` variable")
        .array;
    assert_eq!(sst.element_type, array::ElementType::Float(32));

    let title: &array::Attribute = view
        .global_attrs
        .iter()
        .find(|a| a.name == "title")
        .expect("the fixture carries a title");
    assert!(matches!(title.value, array::AttributeValue::Text(_)));
}

// ── Zarr ─────────────────────────────────────────────────────────────────────

#[test]
fn zarr_decodes_a_chunk_through_its_own_re_exports() {
    // The metadata document and the chunk both come from the fixture store, so
    // this is the whole consumer-facing path: metadata in, decoder out, chunk
    // in, values out — with `fieldglass-zarr` as the only dependency naming it.
    let zarray = String::from_utf8(fixture("crates/fieldglass-zarr/tests/fixtures/raw/.zarray"))
        .expect("a .zarray is UTF-8 JSON");
    let decoder = ChunkDecoder::from_v2_metadata(&zarray).expect("the fixture's metadata parses");

    let chunk = fixture("crates/fieldglass-zarr/tests/fixtures/raw/0.0");
    let values = decoder
        .decode_raw_values(&chunk)
        .expect("the chunk decodes");

    // 2x3 chunk of the 0.5-step ramp the fixtures are built from.
    assert_eq!(values, vec![0.0, 0.5, 1.0, 3.0, 3.5, 4.0]);
}

#[test]
fn zarr_errors_are_matchable() {
    let Err(refused) = ChunkDecoder::from_v2_metadata("{ not json") else {
        panic!("malformed metadata must not parse");
    };
    match refused {
        ZarrError::Parse(message) => assert!(message.contains("not JSON"), "{message}"),
        other => panic!("expected a parse error, got {other:?}"),
    }
}

// ── GeoTIFF ──────────────────────────────────────────────────────────────────

/// A caller's own source, written against `fieldglass-geotiff`'s re-exports
/// alone: the trait, the range and the error.
struct GeotiffSource {
    bytes: Vec<u8>,
    prefetched: Cell<usize>,
}

impl fieldglass_geotiff::ByteSource for GeotiffSource {
    fn size(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn prefetch(&self, ranges: &[fieldglass_geotiff::ByteRange]) -> Result<(), GeotiffError> {
        self.prefetched.set(self.prefetched.get() + ranges.len());
        Ok(())
    }

    fn read(&self, range: fieldglass_geotiff::ByteRange) -> Result<Cow<'_, [u8]>, GeotiffError> {
        let start = usize::try_from(range.start).map_err(|_| GeotiffError::out_of_range(0, 0))?;
        let end = range
            .end()
            .and_then(|e| usize::try_from(e).ok())
            .filter(|&e| e <= self.bytes.len())
            .ok_or_else(|| GeotiffError::out_of_range(0, self.bytes.len()))?;
        Ok(Cow::Owned(self.bytes[start..end].to_vec()))
    }
}

#[test]
fn geotiff_reads_through_a_caller_supplied_byte_source() {
    let source = GeotiffSource {
        bytes: fixture("crates/fieldglass-geotiff/tests/fixtures/cog_f32_deflate_overviews.tif"),
        prefetched: Cell::new(0),
    };
    let tiff = Tiff::read(&source).expect("the COG fixture reads");
    assert!(
        source.prefetched.get() > 0,
        "the reader announces its reads"
    );
    let image = &tiff.images()[0];
    assert_eq!(image.overviews().len(), 2);
    let ifd = &tiff.ifds()[image.ifd()];
    let Some(Block::At(range)) = ifd.blocks().get(0) else {
        panic!("the first block is stored");
    };
    let _: fieldglass_geotiff::ByteRange = range;
    // Its samples decode through the same source (#1977).
    let samples = ifd
        .read_region(&source, &[0..1, 0..ifd.height(), 0..ifd.width()])
        .expect("the COG's samples decode");
    assert!(matches!(samples, fieldglass_geotiff::Samples::F32(ref v) if v.len() == 64 * 48));
}

/// The arrays view, through `ArraySource` and the types it hands back, all
/// named from `fieldglass-geotiff` (#2056).
#[test]
fn geotiff_arrays_list_read_and_place_through_the_crate_alone() {
    use fieldglass_geotiff::{
        ArrayDescription, ArraySource, BAND_DATA, GeoTiffArrays, GridGeometry, SlicePlacement,
    };
    let bytes = fixture("crates/fieldglass-geotiff/tests/fixtures/crs/chirps_4326.tif");
    let arrays = GeoTiffArrays::open(bytes).expect("the CHIRPS fixture opens");
    let array: &ArrayDescription = arrays
        .array(BAND_DATA)
        .expect("the first image is an array");
    assert_eq!(array.dimensions, ["band", "y", "x"]);
    let ifd = arrays.ifd(BAND_DATA).expect("its IFD");
    let region = [0..1, 0..ifd.height(), 0..ifd.width()];
    let values = arrays
        .read_region_physical(BAND_DATA, &region)
        .expect("the band decodes");
    assert_eq!(values.len() as u64, ifd.height() * ifd.width());
    let placement: SlicePlacement = arrays
        .stated_placement(BAND_DATA, 1, 2)
        .expect("the image's tags place it")
        .expect("EPSG:4326 is placed");
    assert!(
        matches!(placement.geometry, GridGeometry::LatLon(_)),
        "{:?}",
        placement.geometry
    );
    assert!(arrays.undecodable().is_empty());
}

#[test]
fn geotiff_errors_are_matchable() {
    match Tiff::read(&b"GIF89a\0\0"[..]) {
        Err(GeotiffError::InvalidMagic { .. }) => {}
        other => panic!("expected InvalidMagic, got {other:?}"),
    }
}
