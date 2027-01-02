//! ICON fields placed by their CLAT and CLON (#420, ADR-0019 D2, D3, D9).
//!
//! DWD's ICON-D2 2 m temperature and the CLAT and CLON of its grid, committed
//! unchanged from opendata.dwd.de by #1985 (provenance in the GRIB2 fixtures'
//! `NOTICE.md`), through `Session`: the pair in the same file, the pair
//! attached from other files, and every way a pair is refused. The oracle for
//! positions and values is eccodes 2.34.1, through the committed
//! `.eccodes.ref.json` snapshots: the sampled points of the three files are
//! at the same indices, so the CLAT and CLON samples are the positions of the
//! temperature samples.

// A build without one of these leaves out the tests that read it, and so
// leaves some helpers and fixtures here unused (#2429).
#![cfg_attr(not(feature = "netcdf"), allow(dead_code, unused_imports))]

use fieldglass::Selection;
use fieldglass::{CombineOp, DecodeOptions, Placement, Session};

const G2: &str = "../fieldglass-grib2/tests/fixtures/";
const D2_CELLS: u32 = 542_040;

fn read(name: &str) -> Vec<u8> {
    let path = format!("{G2}{name}");
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn t_2m() -> Vec<u8> {
    read("icon_d2_t_2m.grib2")
}
fn clat() -> Vec<u8> {
    read("icon_d2_clat.grib2")
}
fn clon() -> Vec<u8> {
    read("icon_d2_clon.grib2")
}
/// D2's CLAT with every latitude a tenth of a degree further north: the same
/// grid key, other values. The reference value (§5 octets 12-15, IEEE
/// float) is raised.
fn other_clat() -> Vec<u8> {
    let mut lat = clat();
    let s5 = section(&lat, 5);
    let reference = f32::from_be_bytes(lat[s5 + 11..s5 + 15].try_into().expect("4"));
    lat[s5 + 11..s5 + 15].copy_from_slice(&(reference + 0.1).to_be_bytes());
    lat
}

/// The offset of section `number` of the one-message file `bytes`.
fn section(bytes: &[u8], number: u8) -> usize {
    let mut at = 16;
    while bytes[at + 4] != number {
        at += u32::from_be_bytes(bytes[at..at + 4].try_into().expect("4")) as usize;
    }
    at
}

/// The eccodes samples of a fixture's values: `(index, value)`, `None` where
/// the bitmap masks the point.
fn samples(name: &str) -> Vec<(usize, Option<f64>)> {
    let path = format!("{G2}{name}.eccodes.ref.json");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let json: serde_json::Value = serde_json::from_str(&text).expect("json");
    json["values"][0]["sample"]
        .as_array()
        .expect("samples")
        .iter()
        .map(|s| {
            (
                usize::try_from(s[0].as_u64().expect("index")).expect("fits"),
                s[1].as_f64(),
            )
        })
        .collect()
}

fn concat(parts: &[Vec<u8>]) -> Vec<u8> {
    parts.concat()
}

fn attached() -> Session {
    let mut session = Session::open(t_2m()).expect("opens");
    session.attach_grid(clat()).expect("CLAT attaches");
    session.attach_grid(clon()).expect("CLON attaches");
    session
}

/// What a placed D2 field reports: placed, a lookup grid over its 542,040
/// cells as one row, an extent over central Europe, and the grid it was
/// drawn with named beside the placement.
fn assert_placed(session: &Session, index: u32) {
    let info = session.message(index).expect("message");
    assert_eq!(info.placement, Placement::Placed);
    assert!(info.reprojectable);
    let grid = info.grid.as_ref().expect("grid");
    assert_eq!(grid.placement, Placement::Placed);
    assert_eq!(grid.kind, "lookup");
    assert_eq!(grid.label, "unstructured_grid");
    assert_eq!((grid.ni, grid.nj), (Some(D2_CELLS), Some(1)));
    let [lat_min, lat_max, lon_min, lon_max] = grid.bounds_lonlat.expect("an extent");
    // eccodes 2.34.1 `grib_ls -p min,max` on CLAT and CLON.
    assert!((42.0..44.0).contains(&lat_min) && (57.0..59.0).contains(&lat_max));
    assert!((-5.0..-3.0).contains(&lon_min) && (19.0..21.0).contains(&lon_max));
    // One row of cells: nothing that needs a neighbor across rows (#1986).
    assert!(!info.supports.contours && !info.supports.vectors);
    let id = info.unstructured_grid.as_ref().expect("names its grid");
    assert_eq!(id.uuid, "c6b12daa-91ad-6404-5b26-c1b6452a2a20");
    assert_eq!(id.number_of_grid_used, 47);
    assert_eq!(id.number_of_grid_in_reference, 1);
    assert_eq!(id.points, D2_CELLS);
    assert_eq!(id.model.as_deref(), Some("ICON-D2"));
    // The message list carries the grid's identity, never its 2 × 542,040
    // coordinates, which napi's JSON conversion refuses past a million.
    assert!(
        matches!(&grid.geometry, fieldglass::GridGeometry::Unstructured(g) if g.points() == D2_CELLS),
        "{:?}",
        grid.geometry.label()
    );
    let wire = serde_json::to_string(&info).expect("serializes");
    assert!(wire.len() < 10_000, "{} bytes", wire.len());
    assert_eq!(
        session.message_listing(index).expect("lists").placement,
        Placement::Placed
    );
    assert_eq!(
        session.place_message(index).expect("places").placement,
        Placement::Placed
    );
    let field = session
        .decode(index, &DecodeOptions::default())
        .expect("decodes");
    assert_eq!(field.georef.placement, Placement::Placed);
    assert_eq!(field.georef.kind, "lookup");
}

/// The documented exception on `Placement::of` and `Georef::kind`: a placed
/// §3.101 grid keeps its identity as `geometry`, so `geometry` alone answers
/// unresolved while the `Georef` says placed, `lookup`. A host reads the
/// `Georef`.
#[test]
fn a_placed_unstructured_grid_reports_placement_on_its_georef_not_its_geometry() {
    let session = attached();
    let grid = session.message(0).expect("message").grid.expect("grid");
    assert!(matches!(
        grid.geometry,
        fieldglass::GridGeometry::Unstructured(_)
    ));
    assert_eq!(grid.geometry.kind(), "unstructured");
    assert_eq!(Placement::of(&grid.geometry), Placement::GridUnresolved);
    assert_eq!(grid.placement, Placement::Placed);
    assert_eq!(grid.kind, "lookup");

    // Unplaced, the two agree.
    let session = Session::open(t_2m()).expect("opens");
    let grid = session.message(0).expect("message").grid.expect("grid");
    assert_eq!(Placement::of(&grid.geometry), grid.placement);
    assert_eq!(grid.kind, grid.geometry.kind());
}

/// D2 step 1: CLAT and CLON in the same file place every field on their
/// grid, themselves included, with nothing attached.
#[test]
fn clat_and_clon_in_the_same_file_place_the_field() {
    let session = Session::open(concat(&[clat(), clon(), t_2m()])).expect("opens");
    for index in 0..3 {
        assert_placed(&session, index);
    }
}

/// D2 step 2: attached from their own files, in either order. One half
/// alone places nothing.
#[test]
fn clat_and_clon_attached_place_the_field_in_either_order() {
    for (first, second) in [(clat(), clon()), (clon(), clat())] {
        let mut session = Session::open(t_2m()).expect("opens");
        session.attach_grid(first).expect("the first half attaches");
        assert_eq!(
            session.message(0).expect("message").placement,
            Placement::GridUnresolved,
            "one half places nothing"
        );
        session
            .attach_grid(second)
            .expect("the second half attaches");
        assert_placed(&session, 0);
    }
}

/// A half in the file and the other attached make a pair too.
#[test]
fn a_half_in_the_file_pairs_with_the_other_attached() {
    let mut session = Session::open(concat(&[clat(), t_2m()])).expect("opens");
    assert_eq!(
        session.message(1).expect("message").placement,
        Placement::GridUnresolved
    );
    session.attach_grid(clon()).expect("CLON attaches");
    assert_placed(&session, 1);
}

/// The acceptance's probe: at each position eccodes reads off CLAT and CLON,
/// the probe names that cell and reads eccodes' value of it.
#[test]
fn the_probe_names_the_cell_at_its_center_and_reads_the_eccodes_value() {
    let session = attached();
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("decodes");
    let lats = samples("icon_d2_clat.grib2");
    let lons = samples("icon_d2_clon.grib2");
    let values = samples("icon_d2_t_2m.grib2");
    let mut probed = 0;
    for ((k, lat), ((k2, lon), (k3, value))) in lats.iter().zip(lons.iter().zip(&values)) {
        assert_eq!(
            (k, k),
            (k2, k3),
            "the three snapshots sample the same points"
        );
        let (Some(lat), Some(lon)) = (lat, lon) else {
            continue;
        };
        let probe = session.probe(&field, *lat, *lon).expect("inside the grid");
        // The snapshot rounds positions to a thousandth of a degree, about
        // 100 m, against cells about 2 km across: the nearest center is the
        // sampled cell.
        assert_eq!((probe.i, probe.j), (*k as f64, 0.0), "cell {k}");
        match value {
            Some(v) => {
                let got = probe.value.expect("a value");
                assert!(
                    (got - v).abs() < 1e-3,
                    "cell {k}: {got} against eccodes {v}"
                );
            }
            None => assert_eq!(probe.value, None, "cell {k} is masked"),
        }
        probed += 1;
    }
    assert!(probed >= 15, "probed {probed} cells");
    // Outside the domain the grid's spacing allows, there is no cell.
    assert!(session.probe(&field, -30.0, 100.0).is_none());
}

/// How a warp of the attached field onto the oracle `name`'s window differs
/// from CDO 2.1.1 `remapnn` of the same field, placed by the same CLAT and
/// CLON, onto the same 0.1° nodes (`tools/build_icon_remapnn_oracle.py`,
/// provenance in this crate's `tests/fixtures/NOTICE.md`): each pixel that
/// differs, as `(row, column, ours, CDO's)`, `None` for no value.
fn against_cdo(session: &Session, name: &str) -> (u32, Vec<Pixel>) {
    let text = std::fs::read_to_string(format!("tests/fixtures/{name}")).expect("the CDO oracle");
    let oracle: serde_json::Value = serde_json::from_str(&text).expect("json");
    let rows = oracle["values"].as_array().expect("rows");
    let width = u32::try_from(oracle["width"].as_u64().expect("width")).expect("fits");
    let height = u32::try_from(oracle["height"].as_u64().expect("height")).expect("fits");
    let bounds: Vec<f64> = oracle["bounds"]
        .as_array()
        .expect("bounds")
        .iter()
        .map(|b| b.as_f64().expect("a number"))
        .collect();
    assert_eq!(rows.len(), height as usize);

    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("decodes");
    let mut options = fieldglass::WarpOptions::new(fieldglass::Resampling::Nearest);
    options.bounds = Some(bounds.try_into().expect("four"));
    options.width = Some(width);
    options.height = Some(height);
    let warped = session.warp(&field, &options).expect("warps");
    assert_eq!((warped.width, warped.height), (width, height));

    let mut differ = Vec::new();
    for (j, row) in rows.iter().enumerate() {
        for (i, want) in row.as_array().expect("row").iter().enumerate() {
            let k = j * width as usize + i;
            let got = (warped.mask[k] == 1).then(|| f64::from(warped.values[k]));
            let same = match (got, want.as_f64()) {
                (Some(g), Some(w)) => (g - w).abs() < 1e-3,
                (None, None) => true,
                _ => false,
            };
            if !same {
                differ.push((j, i, got, want.as_f64()));
            }
        }
    }
    (width * height, differ)
}

/// A pixel where a warp and CDO differ: row, column, ours, CDO's.
type Pixel = (usize, usize, Option<f64>, Option<f64>);

/// A placed field draws: the warp fills the D2 box, and a pixel's cell is the
/// nearest center to the pixel.
#[test]
fn a_placed_field_warps_onto_a_lat_lon_window_as_cdo_remapnn_does() {
    let session = attached();
    // Over 47-54° N, 6-15° E: every pixel is inside the domain and takes the
    // value of the same nearest cell as CDO's.
    let (pixels, differ) = against_cdo(&session, "icon_d2_t_2m.remapnn.json");
    assert!(
        differ.is_empty(),
        "{} of {pixels} pixels differ from CDO remapnn: {:?}",
        differ.len(),
        &differ[..differ.len().min(10)]
    );
}

/// The cells of a warp with data, and its size.
fn with_data(warped: &fieldglass::Warped) -> (u32, u32, usize) {
    let cells = warped.mask.iter().filter(|m| **m == 1).count();
    (warped.width, warped.height, cells)
}

/// A warp of a placed ICON field that names no size has data in it (#2083).
///
/// Its `ni × nj` is 542,040 × 1, a cell count by one, and a raster of that
/// shape (or any one or two rows tall) puts its rows on the edges of the
/// grid's extent and samples nothing inside it: 0 cells with data on master.
/// The default is as many pixels as it has cells, in the proportions of its
/// extent: 941 × 576 over 24.7° by 15.1°, and about as many in the
/// proportions of a named window.
#[test]
fn a_placed_list_of_cells_warps_with_no_size_at_its_cell_count_in_its_extent() {
    let session = attached();
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("decodes");
    for resampling in fieldglass::Resampling::ALL.iter().copied() {
        let options = fieldglass::WarpOptions::new(resampling);
        let (width, height, cells) = with_data(&session.warp(&field, &options).expect("warps"));
        assert_eq!((width, height), (941, 576), "{resampling:?}");
        let pixels = u64::from(width) * u64::from(height);
        assert!(pixels.abs_diff(u64::from(D2_CELLS)) < 1000, "{pixels}");
        // The extent's corners are off the domain, and its rim is masked.
        assert!(cells > 400_000, "{resampling:?}: {cells} cells with data");
    }
    // A window inside the domain: every pixel has a cell, and the raster
    // is about as many pixels as cells in the window's 9° by 7°.
    let mut options = fieldglass::WarpOptions::new(fieldglass::Resampling::Nearest);
    options.bounds = Some([47.0, 54.0, 6.0, 15.0]);
    let (width, height, cells) = with_data(&session.warp(&field, &options).expect("warps"));
    assert_eq!((width, height), (835, 649));
    assert_eq!(cells, 835 * 649, "every pixel inside the domain has data");
    // A size the caller names is the size, as for any grid.
    options.width = Some(37);
    options.height = Some(23);
    let (width, height, cells) = with_data(&session.warp(&field, &options).expect("warps"));
    assert_eq!((width, height, cells), (37, 23, 37 * 23));
}

/// A warp of a placed ICON field that names no size is held to 32,767 on a
/// side under a thin box, what a browser canvas takes (#2828), as the map
/// the render path draws of it is (#2792). As many pixels as cells in a
/// box's shape gave ICON-D2 360,679 × 2 under 50 to 50.0001°N by 4°W to
/// 20°E, 441,740 × 1 under 50 to 50.001°N round the world, and 2 × 275,473
/// under 44 to 58°N by 10 to 10.0001°E. Each is scaled by the limit over
/// its long edge, floored, and its short edge keeps one pixel. The pixels still
/// sample the field: every box crosses the domain.
#[test]
fn a_placed_list_of_cells_warps_with_no_size_within_a_canvas_edge() {
    let session = attached();
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("decodes");
    for (bounds, held) in [
        ([50.0, 50.0001, -4.0, 20.0], (32_767, 1)),
        // `441_740 · (32_767 / 441_740)` floors to 32,766, as on the map.
        ([50.0, 50.001, 0.0, 360.0], (32_766, 1)),
        ([44.0, 58.0, 10.0, 10.0001], (1, 32_767)),
    ] {
        let mut options = fieldglass::WarpOptions::new(fieldglass::Resampling::Nearest);
        options.bounds = Some(bounds);
        let warped = session.warp(&field, &options).expect("warps");
        let (width, height, cells) = with_data(&warped);
        assert_eq!((width, height), held, "{bounds:?}");
        assert_eq!(warped.values.len(), (width * height) as usize);
        assert!(cells > 0, "{bounds:?}: no pixel has data");
    }
}

/// A curvilinear grid with rows of its own keeps its `ni × nj` default: the
/// rule is for a list of cells, and only for one.
#[cfg(feature = "netcdf")]
#[test]
fn a_curvilinear_grid_with_rows_keeps_its_own_shape_by_default() {
    let bytes = std::fs::read("../fieldglass-netcdf/tests/fixtures/mirs_swath_n21.nc")
        .expect("the MiRS swath");
    let session = Session::open(bytes).expect("opens");
    let variable = session
        .variables()
        .into_iter()
        .find(|v| v.dims.len() >= 2)
        .expect("a variable to draw");
    let rank = u32::try_from(variable.dims.len()).expect("a handful of axes");
    let field = session
        .decode_slice(
            variable.index,
            rank - 2,
            rank - 1,
            &Selection::new(),
            &DecodeOptions::default(),
        )
        .expect("decodes");
    assert_eq!(field.georef.kind, "lookup");
    assert!(field.ni >= 2 && field.nj >= 2);
    let warped = session
        .warp(
            &field,
            &fieldglass::WarpOptions::new(fieldglass::Resampling::Nearest),
        )
        .expect("warps");
    assert_eq!((warped.width, warped.height), (field.ni, field.nj));
    assert_eq!(field.georef.supports.source_view, Some(true));
}

/// A placed ICON field's cells as stored are a list, not a picture: the
/// render, the `source` target of the Node addon's pipeline, and a probe or
/// an overlay on that target are refused as `unsupported`, and `supports`
/// says so beforehand (#2083). The map targets draw it, sized from its cell
/// count and extent rather than from 542,040 × 1.
#[test]
fn a_placed_list_of_cells_is_not_painted_as_stored() {
    use fieldglass::render::{RenderOptions, overlay_polylines, probe_pixel, project};

    let session = attached();
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("decodes");
    assert_eq!(field.georef.supports.source_view, Some(false));
    assert_eq!(
        session.message(0).expect("message").supports.source_view,
        Some(false)
    );
    let palette = fieldglass::PaletteOptions::default();
    let e = session
        .render(&field, &palette, fieldglass::Orientation::NorthUp)
        .expect_err("not a picture");
    assert_eq!(e.code(), "unsupported", "{e}");
    assert!(e.to_string().contains("warp it onto a map"), "{e}");

    let source = field.source();
    let values: Vec<Option<f64>> = (0..field.mask.len())
        .map(|k| (field.mask[k] == 1).then(|| field.values.get(k)).flatten())
        .collect();
    let on = |projection: fieldglass::Projection| {
        RenderOptions::new(projection, fieldglass::Resampling::Nearest)
    };
    let source_view = on(fieldglass::Projection::Source);
    let e = project(&source, &values, &source_view).expect_err("not a picture");
    assert_eq!(e.code(), "unsupported", "{e}");
    let e = probe_pixel(&source, &values, &source_view, 0, 0).expect_err("no picture to probe");
    assert_eq!(e.code(), "unsupported", "{e}");
    let e = overlay_polylines(&source, &source_view, &[50.0, 10.0, 51.0, 11.0], &[2])
        .expect_err("no picture to draw on");
    assert_eq!(e.code(), "unsupported", "{e}");

    // The map targets size from the grid's cell count and extent.
    let map = project(
        &source,
        &values,
        &on(fieldglass::Projection::Equirectangular),
    )
    .expect("draws on a map");
    assert_eq!((map.width, map.height), (941, 576));
    assert!(map.mask.iter().filter(|m| **m == 1).count() > 400_000);
    let world =
        project(&source, &values, &on(fieldglass::Projection::Mollweide)).expect("draws on a map");
    assert!(
        u64::from(world.width) * u64::from(world.height) < 4 * u64::from(D2_CELLS),
        "{} x {}: sized from the cells, not from 542,040 x 1",
        world.width,
        world.height
    );
}

/// Contours on a placed ICON field are refused, in grid space and on the
/// map, with one code and one reason: one row has no cells to join (#2083).
/// Grid space used to answer every level with no segment.
#[test]
fn contours_on_a_placed_list_of_cells_are_refused_in_grid_space_and_on_the_map() {
    let session = attached();
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("decodes");
    assert!(!field.georef.supports.contours);
    let options = fieldglass::ContourOptions::default();
    for levels in [&[][..], &[280.0, 285.0][..]] {
        let grid = session
            .contours(&field, levels, &options)
            .expect_err("refused in grid space");
        let map = session
            .contours_lonlat(&field, levels, &options)
            .expect_err("refused on the map");
        assert_eq!((grid.code(), map.code()), ("unsupported", "unsupported"));
        assert!(grid.to_string().contains("single row or column"), "{grid}");
        assert_eq!(grid.to_string(), map.to_string());
    }
}

/// Across the domain's northern rim, 56-59.5° N, 8-14° E, where the field
/// masks its boundary cells and the grid ends at 58.16° N.
///
/// The temperature matches CDO at every pixel: a pixel whose nearest cell is
/// masked has no value in both. Past the edge its nearest cell is always a
/// masked one, so it cannot show what either does off the grid; CLAT, which
/// masks nothing, does. CDO 2.1.1 `remapnn` searches the whole sphere and
/// gives every pixel north of the edge the value of the last row of cells;
/// a warp leaves a pixel farther than twice the grid's spacing from every
/// center empty, as for any grid placed by its coordinates, rather than
/// drawing the edge out across the map. That is the one difference, recorded
/// in this crate's `tests/fixtures/NOTICE.md`: CLAT matches at every pixel
/// on the grid, and differs at every pixel past it.
#[test]
fn across_the_rim_a_warp_matches_cdo_on_the_grid_and_stops_at_its_edge() {
    let (pixels, differ) = against_cdo(&attached(), "icon_d2_t_2m.remapnn_rim.json");
    assert!(
        differ.is_empty(),
        "{} of {pixels} pixels differ from CDO remapnn: {:?}",
        differ.len(),
        &differ[..differ.len().min(10)]
    );

    let session = Session::open(concat(&[clat(), clon()])).expect("opens");
    let (pixels, differ) = against_cdo(&session, "icon_d2_clat.remapnn_rim.json");
    // Rows run north first from 59.5° N at 0.1°: rows 0-13 are 59.5-58.2° N,
    // all north of the grid's last centers at 58.16° N.
    let width = 61;
    assert_eq!(pixels, width * 36);
    assert_eq!(
        differ.len(),
        14 * width as usize,
        "{:?}",
        &differ[..differ.len().min(10)]
    );
    for (j, i, ours, cdo) in &differ {
        assert!(*j < 14, "a pixel on the grid differs: row {j}, column {i}");
        assert!(ours.is_none(), "row {j}, column {i}: we draw {ours:?}");
        assert!(
            cdo.is_some_and(|lat| lat > 58.0),
            "row {j}, column {i}: CDO {cdo:?}"
        );
    }
}

/// Mutate one part of the match key in CLAT and attach it: refused, naming
/// that part, and the session keeps nothing (D3).
#[test]
fn coordinates_that_differ_in_any_part_of_the_key_are_refused() {
    let clat_bytes = clat();
    let s3 = section(&clat_bytes, 3);
    // §3 octets 7-10 the point count, 16-18 the grid number, 19 the
    // reference, 35 the last octet of the UUID (1-based, so offset - 1).
    type Mutation = Box<dyn Fn(&mut Vec<u8>)>;
    let cases: [(&str, Mutation); 4] = [
        ("uuidOfHGrid", Box::new(move |b| b[s3 + 34] ^= 0xff)),
        ("numberOfGridUsed", Box::new(move |b| b[s3 + 17] = 62)),
        ("numberOfGridInReference", Box::new(move |b| b[s3 + 18] = 3)),
        (
            "numberOfDataPoints",
            Box::new(move |b| b[s3 + 6..s3 + 10].copy_from_slice(&(D2_CELLS - 1).to_be_bytes())),
        ),
    ];
    for (part, mutate) in cases {
        let mut bytes = clat_bytes.clone();
        mutate(&mut bytes);
        let mut session = Session::open(t_2m()).expect("opens");
        let e = session
            .attach_grid(bytes)
            .expect_err("a different grid is refused");
        assert_eq!(e.code(), "invalid_option", "{part}: {e}");
        let text = e.to_string();
        assert!(
            text.contains(&format!("differs in {part}")),
            "{part}: {text}"
        );
        // And it kept nothing: the right CLAT still attaches.
        session.attach_grid(clat()).expect("CLAT still attaches");
        session.attach_grid(clon()).expect("CLON attaches");
        assert_placed(&session, 0);
    }
}

/// In the same file the key is asked too: CLON on another point set leaves
/// the field unresolved, with CLAT beside it.
#[test]
fn a_same_file_pair_on_another_point_set_places_nothing() {
    let mut lon = clon();
    let s3 = section(&lon, 3);
    lon[s3 + 18] = 3; // numberOfGridInReference: the edges, as ELAT is.
    let session = Session::open(concat(&[clat(), lon, t_2m()])).expect("opens");
    assert_eq!(
        session.message(2).expect("message").placement,
        Placement::GridUnresolved
    );
}

/// The key decides every pairing, not the center (owner decision on
/// #2256): a CLAT and CLON that say they are from ECMWF place DWD's field
/// when all four numbers agree, attached or in the same file.
#[test]
fn coordinates_from_another_center_place_a_field_whose_key_they_match() {
    let from_ecmwf = |mut bytes: Vec<u8>| {
        let s1 = section(&bytes, 1);
        // §1 octets 6-7, the originating center: ECMWF.
        bytes[s1 + 5..s1 + 7].copy_from_slice(&98u16.to_be_bytes());
        bytes
    };
    let mut session = Session::open(t_2m()).expect("opens");
    session
        .attach_grid(from_ecmwf(clat()))
        .expect("another center's CLAT attaches");
    session
        .attach_grid(from_ecmwf(clon()))
        .expect("and its CLON");
    assert_placed(&session, 0);
    let session =
        Session::open(concat(&[from_ecmwf(clat()), from_ecmwf(clon()), t_2m()])).expect("opens");
    assert_placed(&session, 2);
}

/// What else `attach_grid` refuses, each keeping nothing.
#[test]
fn attach_grid_refuses_what_is_no_coordinate_it_can_use() {
    let mut session = Session::open(t_2m()).expect("opens");
    // Not GRIB2.
    let e = session
        .attach_grid(b"not a grid".to_vec())
        .expect_err("refused");
    assert_eq!(e.code(), "unsupported_format", "{e}");
    // GRIB2 with no CLAT or CLON in it.
    let e = session.attach_grid(t_2m()).expect_err("refused");
    assert_eq!(e.code(), "invalid_option", "{e}");
    assert!(e.to_string().contains("no CLAT or CLON"), "{e}");
    // The same half twice in one file with other values: which to keep is
    // a guess, so neither (#2257).
    let e = session
        .attach_grid(concat(&[clat(), other_clat()]))
        .expect_err("refused");
    assert_eq!(e.code(), "invalid_option", "{e}");
    assert!(e.to_string().contains("the CLAT of grid 47"), "{e}");
    assert!(e.to_string().contains("twice, with other values"), "{e}");
    // A half the session already has, with other values.
    session.attach_grid(clat()).expect("attaches");
    let e = session.attach_grid(other_clat()).expect_err("refused");
    assert_eq!(e.code(), "invalid_option", "{e}");
    assert!(
        e.to_string()
            .contains("already has other values for the CLAT"),
        "{e}"
    );
    // Both halves in one call, one of which the session has with other
    // values: neither kept.
    let e = session
        .attach_grid(concat(&[clon(), other_clat()]))
        .expect_err("refused");
    assert_eq!(e.code(), "invalid_option", "{e}");
    assert_eq!(
        session.message(0).expect("message").placement,
        Placement::GridUnresolved,
        "the refused call kept its CLON"
    );
    // A session with no §3.101 message has nothing to place.
    let mut other = Session::open(read("regular_latlon_surface.grib2")).expect("opens");
    let e = other.attach_grid(clat()).expect_err("refused");
    assert_eq!(e.code(), "invalid_option", "{e}");
    assert!(e.to_string().contains("no message in this session"), "{e}");
}

/// A half the session already has, given again with the same values,
/// changes nothing and is not refused (owner decision on #1987): from a
/// second call, in a file with both halves, or matching the session's own
/// file. Other values for it are still refused, and the first kept.
#[test]
fn the_same_half_given_again_changes_nothing() {
    // The CLAT twice, then the CLON: placed.
    let mut session = Session::open(t_2m()).expect("opens");
    session.attach_grid(clat()).expect("CLAT");
    session.attach_grid(clat()).expect("the same CLAT again");
    assert_eq!(
        session.message(0).expect("message").placement,
        Placement::GridUnresolved
    );
    session.attach_grid(clon()).expect("CLON");
    assert_placed(&session, 0);
    let centers = |s: &Session| {
        let field = s.decode(0, &DecodeOptions::default()).expect("decodes");
        format!("{:?}", s.probe(&field, 50.0, 10.0).expect("probes"))
    };
    let first = centers(&session);
    // Both again in one file, once the grid is placed.
    session
        .attach_grid(concat(&[clon(), clat()]))
        .expect("both again");
    assert_placed(&session, 0);
    // Other values for a half it has: refused, and the first kept.
    let e = session.attach_grid(other_clat()).expect_err("other values");
    assert_eq!(e.code(), "invalid_option", "{e}");
    assert_eq!(first, centers(&session));

    // A half the session's own file has.
    let mut own = Session::open(concat(&[clat(), clon(), t_2m()])).expect("opens");
    own.attach_grid(clat()).expect("the file's own CLAT again");
    assert_placed(&own, 2);
    let e = own.attach_grid(other_clat()).expect_err("other values");
    assert_eq!(e.code(), "invalid_option", "{e}");
    assert!(e.to_string().contains("other values for the CLAT"), "{e}");
}

/// A latitude past a pole is no position: refused before it is kept.
#[test]
fn a_latitude_past_a_pole_is_refused() {
    // CLAT and CLON swapped in meaning: CLON's values, longitudes up to
    // 20.5°, are no latitudes past a pole, so shift them: the reference value
    // (§5 octets 12-15, IEEE float) raised by 100 degrees moves every value
    // past 90.
    let mut lat = clat();
    let s5 = section(&lat, 5);
    let reference = f32::from_be_bytes(lat[s5 + 11..s5 + 15].try_into().expect("4"));
    lat[s5 + 11..s5 + 15].copy_from_slice(&(reference + 100.0).to_be_bytes());
    let mut session = Session::open(t_2m()).expect("opens");
    let e = session.attach_grid(lat).expect_err("refused");
    assert_eq!(e.code(), "decode", "{e}");
    assert!(e.to_string().contains("past a pole"), "{e}");
}

/// D9: two unresolved fields line up only on one grid identity. The same
/// field with one octet of its UUID changed is another mesh with the same
/// point count, and is refused; once both are placed by their own
/// coordinates they are compared by those.
#[test]
fn fields_on_one_identity_combine_and_on_two_do_not() {
    let a = t_2m();
    let mut b = a.clone();
    let s3 = section(&b, 3);
    b[s3 + 34] ^= 0xff;
    let session = Session::open(concat(&[a.clone(), b, a])).expect("opens");
    let field = |i| {
        session
            .decode(i, &DecodeOptions::default())
            .expect("decodes")
    };
    let (f0, f1, f2) = (field(0), field(1), field(2));
    assert_eq!(f0.georef.kind, "unstructured");
    assert!(
        session.combine(&f0, &f2, CombineOp::Difference).is_ok(),
        "one identity"
    );
    let e = session
        .combine(&f0, &f1, CombineOp::Difference)
        .expect_err("two meshes");
    assert_eq!(e.code(), "unsupported", "{e}");
    // The refusal names the part of the key that differs and both grids,
    // not "unstructured_grid" twice.
    let text = e.to_string();
    assert!(text.contains("their uuidOfHGrid differs"), "{text}");
    assert!(
        text.contains("(A: grid 47, reference 1, 542040 points, UUID c6b12daa-"),
        "{text}"
    );
}

/// The refusal to draw an unresolved field names the grid it needs (D7).
#[test]
fn the_refusal_names_the_grid_it_needs() {
    let session = Session::open(t_2m()).expect("opens");
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("decodes");
    let e = session
        .warp(&field, &fieldglass::WarpOptions::default())
        .expect_err("refused");
    let text = e.to_string();
    assert!(
        text.contains(
            "grid 47, reference 1, 542040 points, UUID c6b12daa-91ad-6404-5b26-c1b6452a2a20"
        ),
        "{text}"
    );
}

/// The placement is built once per grid and shared: a second field on it,
/// and a second ask, get the same cell centers, not a copy of them (D5).
#[test]
fn every_field_on_a_grid_shares_one_index() {
    let session = Session::open(concat(&[clat(), clon(), t_2m()])).expect("opens");
    let geometry = |i| session.place_message(i).expect("places").geometry;
    let (a, b) = (geometry(2), geometry(0));
    let (fieldglass::GridGeometry::Lookup(x), fieldglass::GridGeometry::Lookup(y)) = (&a, &b)
    else {
        panic!("lookup grids");
    };
    assert_eq!(x.fingerprint(), y.fingerprint());
    assert!(fieldglass::same_grid(&a, &b));
}

/// `name` with its §3 point count set to `points` and its values replaced by
/// one constant, `reference`, packed in zero bits (template 5.0): a few
/// hundred bytes whose header declares any number of cells.
fn constant(name: &str, points: u32, reference: f32) -> Vec<u8> {
    rebuilt(name, points, simple(points, reference, 0, 0), None, &[])
}

/// A §5 of template 5.0 (simple packing): `present` values, each
/// `reference + X · 2^exponent` for an `X` of `bits` bits.
fn simple(present: u32, reference: f32, exponent: i16, bits: u8) -> Vec<u8> {
    let mut s5 = vec![0u8; 21];
    s5[0..4].copy_from_slice(&21u32.to_be_bytes());
    s5[4] = 5;
    s5[5..9].copy_from_slice(&present.to_be_bytes());
    s5[11..15].copy_from_slice(&reference.to_be_bytes());
    // GRIB2 signed integers: a sign bit, then the magnitude.
    let e = exponent.unsigned_abs() | if exponent < 0 { 0x8000 } else { 0 };
    s5[15..17].copy_from_slice(&e.to_be_bytes());
    s5[19] = bits;
    s5
}

/// `name` with its §3 point count set to `points` and §5 to §7 replaced:
/// `s5` as given, a §6 with `bitmap` (one bit a point, set for present) or
/// none, and a §7 of `data`.
fn rebuilt(name: &str, points: u32, s5: Vec<u8>, bitmap: Option<&[bool]>, data: &[u8]) -> Vec<u8> {
    let bytes = read(name);
    let piece = |n: u8| {
        let at = section(&bytes, n);
        let len = u32::from_be_bytes(bytes[at..at + 4].try_into().expect("4")) as usize;
        bytes[at..at + len].to_vec()
    };
    let mut s3 = piece(3);
    s3[6..10].copy_from_slice(&points.to_be_bytes());
    let s6 = match bitmap {
        None => vec![0, 0, 0, 6, 6, 255],
        Some(bits) => {
            let mut packed = vec![0u8; bits.len().div_ceil(8)];
            for (k, _) in bits.iter().enumerate().filter(|(_, b)| **b) {
                packed[k / 8] |= 0x80 >> (k % 8);
            }
            let len = 6 + packed.len() as u32;
            [len.to_be_bytes().to_vec(), vec![6, 0], packed].concat()
        }
    };
    let s7 = [
        (5 + data.len() as u32).to_be_bytes().to_vec(),
        vec![7],
        data.to_vec(),
    ]
    .concat();
    let body = [
        piece(1),
        piece(2),
        s3,
        piece(4),
        s5,
        s6,
        s7,
        b"7777".to_vec(),
    ]
    .concat();
    let total = 16 + body.len() as u64;
    [
        b"GRIB\0\0\0\x02".to_vec(),
        total.to_be_bytes().to_vec(),
        body,
    ]
    .concat()
}

/// `name` on a grid of `values.len()` points holding `values`, `None` masked
/// by a bitmap: 24-bit simple packing at a step of 2^-10.
fn coordinate(name: &str, values: &[Option<f64>]) -> Vec<u8> {
    let present: Vec<f64> = values.iter().flatten().copied().collect();
    let reference = present.iter().copied().fold(f64::INFINITY, f64::min) as f32;
    let data: Vec<u8> = present
        .iter()
        .flat_map(|v| {
            let x = ((v - f64::from(reference)) * 1024.0).round() as u32;
            x.to_be_bytes()[1..].to_vec()
        })
        .collect();
    let mask: Vec<bool> = values.iter().map(Option::is_some).collect();
    let bitmap = values
        .iter()
        .any(Option::is_none)
        .then_some(mask.as_slice());
    let s5 = simple(present.len() as u32, reference, -10, 24);
    rebuilt(name, values.len() as u32, s5, bitmap, &data)
}

/// `name` on a grid of `points` points, every one masked.
fn all_masked(name: &str, points: u32) -> Vec<u8> {
    let none = vec![false; points as usize];
    rebuilt(name, points, simple(0, 50.0, 0, 8), Some(&none), &[])
}

/// A small grid of `n` points spread over central Europe, a different
/// place for each.
fn spread(n: usize) -> (Vec<Option<f64>>, Vec<Option<f64>>) {
    (0..n)
        .map(|k| (Some(45.0 + k as f64 * 0.5), Some(5.0 + k as f64 * 0.25)))
        .unzip()
}

/// A CLAT and CLON packed at zero bits a value hold one constant, which is
/// no position a point, and are refused before anything is sized from their
/// header. Before the check, listing a 507-byte file like this one took
/// 4.5 GB.
#[test]
fn coordinates_stored_in_less_than_a_bit_a_point_are_refused_before_decoding() {
    let points = 64 * 1024 * 1024;
    let lat = constant("icon_d2_clat.grib2", points, 50.0);
    let lon = constant("icon_d2_clon.grib2", points, 10.0);
    let field = constant("icon_d2_t_2m.grib2", points, 280.0);

    // In the file: passed over, so the field stays unresolved.
    let session = Session::open(concat(&[lat.clone(), lon, field.clone()])).expect("opens");
    assert_eq!(
        session.message_listing(2).expect("lists").placement,
        Placement::GridUnresolved
    );

    // Attached: refused, saying why.
    let mut session = Session::open(field).expect("opens");
    let e = session.attach_grid(lat).expect_err("refused");
    assert_eq!(e.code(), "decode", "{e}");
    assert!(e.to_string().contains("zero bits a value"), "{e}");
}

/// The bit count is asked of the points the bitmap marks present, not of the
/// bitmap's own bits: a 2 MiB bitmap of 16 Mi present points beside a §7 of
/// none took 735 MB and 31 s to list. And a bitmap that marks no point
/// present gives no position.
#[test]
fn a_bitmap_does_not_count_as_stored_positions() {
    let points: u32 = 16 * 1024 * 1024;
    let all = vec![true; points as usize];
    // Eight bits a value, with §7 holding one byte for 16 Mi present points.
    let s5 = |r| simple(points, r, 0, 8);
    let lat = rebuilt("icon_d2_clat.grib2", points, s5(50.0), Some(&all), &[0]);
    let lon = rebuilt("icon_d2_clon.grib2", points, s5(10.0), Some(&all), &[0]);
    let field = constant("icon_d2_t_2m.grib2", points, 280.0);
    let session = Session::open(concat(&[lat.clone(), lon, field.clone()])).expect("opens");
    assert_eq!(
        session.message_listing(2).expect("lists").placement,
        Placement::GridUnresolved
    );
    let mut session = Session::open(field).expect("opens");
    let e = session.attach_grid(lat).expect_err("refused");
    assert_eq!(e.code(), "decode", "{e}");
    assert!(e.to_string().contains("less than one a point"), "{e}");

    // Zero bits a value under the same bitmap: one constant for all.
    let lat = rebuilt(
        "icon_d2_clat.grib2",
        points,
        simple(points, 50.0, 0, 0),
        Some(&all),
        &[0; 8],
    );
    let e = session.attach_grid(lat).expect_err("refused");
    assert!(e.to_string().contains("zero bits a value"), "{e}");

    // A bitmap marking nothing present.
    let masked = all_masked("icon_d2_clat.grib2", 16);
    let mut session = Session::open(constant("icon_d2_t_2m.grib2", 16, 280.0)).expect("opens");
    let e = session.attach_grid(masked).expect_err("refused");
    assert!(e.to_string().contains("marks none"), "{e}");
}

/// F1 of the #2049 review: a pair in the file that decodes but places
/// nothing together (no point has both, as when the masks do not overlap)
/// is passed over, and a half attached afterwards is taken.
#[test]
fn an_in_file_pair_that_places_nothing_together_gives_way_to_an_attached_half() {
    let (lat, lon) = spread(16);
    let half = |v: &[Option<f64>], first: bool| -> Vec<Option<f64>> {
        v.iter()
            .enumerate()
            .map(|(k, x)| if (k < 8) == first { *x } else { None })
            .collect()
    };
    let in_lat = coordinate("icon_d2_clat.grib2", &half(&lat, true));
    let in_lon = coordinate("icon_d2_clon.grib2", &half(&lon, false));
    let field = constant("icon_d2_t_2m.grib2", 16, 280.0);
    let mut session = Session::open(concat(&[in_lat, in_lon, field])).expect("opens");
    assert_eq!(
        session.message_listing(2).expect("lists").placement,
        Placement::GridUnresolved
    );
    session
        .attach_grid(coordinate("icon_d2_clat.grib2", &lat))
        .expect("a CLAT that pairs with the file's CLON is taken");
    assert_eq!(
        session.message(2).expect("message").placement,
        Placement::Placed
    );
}

/// An all-masked CLAT in the file gives no position and gives way too.
#[test]
fn an_all_masked_half_in_the_file_gives_way_to_an_attached_half() {
    let (lat, lon) = spread(16);
    let masked = all_masked("icon_d2_clat.grib2", 16);
    let field = constant("icon_d2_t_2m.grib2", 16, 280.0);
    let in_lon = coordinate("icon_d2_clon.grib2", &lon);
    let mut session = Session::open(concat(&[masked, in_lon, field])).expect("opens");
    assert_eq!(
        session.message(2).expect("message").placement,
        Placement::GridUnresolved
    );
    session
        .attach_grid(coordinate("icon_d2_clat.grib2", &lat))
        .expect("taken in place of the masked one");
    assert_eq!(
        session.message(2).expect("message").placement,
        Placement::Placed
    );
}

/// F4: a longitude past a full turn is no position, and points that all
/// share one place measure no spacing: both refused with the reason.
#[test]
fn a_longitude_off_the_sphere_and_a_grid_of_one_place_are_refused() {
    let (lat, lon) = spread(16);
    let field = constant("icon_d2_t_2m.grib2", 16, 280.0);
    let mut session = Session::open(field.clone()).expect("opens");
    let far = vec![Some(1e30); 16];
    let e = session
        .attach_grid(coordinate("icon_d2_clon.grib2", &far))
        .expect_err("refused");
    assert_eq!(e.code(), "decode", "{e}");
    assert!(e.to_string().contains("full turn"), "{e}");

    let one_lat = vec![Some(50.0); 16];
    let one_lon = vec![Some(10.0); 16];
    session
        .attach_grid(coordinate("icon_d2_clat.grib2", &one_lat))
        .expect("half alone is kept");
    let e = session
        .attach_grid(coordinate("icon_d2_clon.grib2", &one_lon))
        .expect_err("refused");
    assert_eq!(e.code(), "decode", "{e}");
    assert!(
        e.to_string().contains("fewer than one place a point"),
        "{e}"
    );
    assert_eq!(
        session.message(0).expect("message").placement,
        Placement::GridUnresolved
    );

    // Two latitudes and two longitudes for 16 points, as a 1-bit packing
    // gives: four places, refused before an index is built.
    let two = |a: f64, b: f64| {
        (0..16)
            .map(|k| Some(if k % 2 == 0 { a } else { b }))
            .collect::<Vec<_>>()
    };
    let mut session = Session::open(field.clone()).expect("opens");
    session
        .attach_grid(coordinate("icon_d2_clat.grib2", &two(50.0, 51.0)))
        .expect("half alone is kept");
    let e = session
        .attach_grid(coordinate("icon_d2_clon.grib2", &two(10.0, 11.0)))
        .expect_err("refused");
    assert!(
        e.to_string().contains("2 latitudes and 2 longitudes"),
        "{e}"
    );

    // Eight places, each held by two points: enough different values, but
    // every point shares its place, so the points measure no spacing.
    let pairs = |base: f64| {
        (0..16)
            .map(|k| Some(base + (k / 2) as f64))
            .collect::<Vec<_>>()
    };
    let mut session = Session::open(field.clone()).expect("opens");
    session
        .attach_grid(coordinate("icon_d2_clat.grib2", &pairs(45.0)))
        .expect("half alone is kept");
    let e = session
        .attach_grid(coordinate("icon_d2_clon.grib2", &pairs(5.0)))
        .expect_err("refused");
    assert!(e.to_string().contains("share their position"), "{e}");
    // The same in the file places nothing.
    let session = Session::open(concat(&[
        coordinate("icon_d2_clat.grib2", &one_lat),
        coordinate("icon_d2_clon.grib2", &one_lon),
        field,
    ]))
    .expect("opens");
    assert_eq!(
        session.message(2).expect("message").placement,
        Placement::GridUnresolved
    );
    // And a spread grid of the same size does place, so the refusals above
    // are about the values.
    let session = Session::open(concat(&[
        coordinate("icon_d2_clat.grib2", &lat),
        coordinate("icon_d2_clon.grib2", &lon),
        constant("icon_d2_t_2m.grib2", 16, 280.0),
    ]))
    .expect("opens");
    assert_eq!(
        session.message(2).expect("message").placement,
        Placement::Placed
    );
}

/// F7: two CLATs with other values for one grid in the session's own file
/// are a guess, as two in one attached file are, so neither is used; an
/// attached one is taken.
#[test]
fn two_of_one_half_in_the_file_are_a_guess() {
    let mut session =
        Session::open(concat(&[clat(), other_clat(), clon(), t_2m()])).expect("opens");
    assert_eq!(
        session.message(3).expect("message").placement,
        Placement::GridUnresolved
    );
    session.attach_grid(clat()).expect("taken");
    assert_placed(&session, 3);
}

/// A CLAT in the file that gives no positions is passed over, and one
/// attached takes its place (ADR-0019 D2), rather than leaving the field
/// unresolved with nothing the user can do.
#[test]
fn a_broken_half_in_the_file_is_passed_over_for_one_attached() {
    let mut lat = clat();
    let s5 = section(&lat, 5);
    let reference = f32::from_be_bytes(lat[s5 + 11..s5 + 15].try_into().expect("4"));
    lat[s5 + 11..s5 + 15].copy_from_slice(&(reference + 100.0).to_be_bytes());
    let mut session = Session::open(concat(&[lat, clon(), t_2m()])).expect("opens");
    assert_eq!(
        session.message_listing(2).expect("lists").placement,
        Placement::GridUnresolved
    );
    session
        .attach_grid(clat())
        .expect("a good CLAT takes the place of the one past a pole");
    assert_placed(&session, 2);
}

/// `name` with its §3 grid number set to `number`, its reference number to
/// `reference` and its point count to `points`, one constant for its values.
fn on_grid(name: &str, number: u32, reference: u8, points: u32) -> Vec<u8> {
    let mut bytes = constant(name, points, 280.0);
    // §3.101 after §3's 14-byte header: the shape of the Earth, then the
    // grid number in three octets and the reference number in one.
    let s3 = section(&bytes, 3);
    bytes[s3 + 15..s3 + 18].copy_from_slice(&number.to_be_bytes()[1..]);
    bytes[s3 + 18] = reference;
    bytes
}

/// What message 0 of `bytes` names its grid's model as.
fn model_of(bytes: Vec<u8>) -> Option<String> {
    let session = Session::open(bytes).expect("opens");
    let listed = session.message_listing(0).expect("lists");
    let grid = listed
        .unstructured_grid
        .expect("a §3.101 message names its grid");
    grid.model
}

/// #2209: the six ICON grids DWD publishes, each named by its grid number
/// and the cell count read from section 3 of one CLAT in each model's folder
/// on opendata.dwd.de on 2026-12-17. A number with another cell count is
/// another grid and is not named; another point set of a named grid is.
#[test]
fn each_icon_grid_dwd_publishes_is_named_by_its_number_and_cell_count() {
    let t = "icon_d2_t_2m.grib2";
    for (number, cells, model) in [
        (26, 2_949_120, "ICON"),
        (39, 1_310_720, "ICON-EPS"),
        (47, 542_040, "ICON-D2"),
        (61, 1_013_404, "ICON-ART-EU"),
        (62, 768_608, "ICON-EU"),
        (63, 342_428, "ICON-EU-EPS"),
    ] {
        assert_eq!(
            model_of(on_grid(t, number, 1, cells)).as_deref(),
            Some(model),
            "grid {number}"
        );
        assert_eq!(
            model_of(on_grid(t, number, 1, cells + 1)),
            None,
            "grid {number}"
        );
        assert_eq!(
            model_of(on_grid(t, number, 2, cells / 2 + 2)).as_deref(),
            Some(model),
            "grid {number}'s vertices"
        );
    }
    // A number DWD publishes no grid on, and a named one from another center.
    assert_eq!(model_of(on_grid(t, 40, 1, 1_310_720)), None);
    assert_eq!(model_of(from_centre(on_grid(t, 47, 1, D2_CELLS), 98)), None);
}

/// `bytes` with §1's originating center set to `centre`.
fn from_centre(mut bytes: Vec<u8>, centre: u16) -> Vec<u8> {
    let s1 = section(&bytes, 1);
    bytes[s1 + 5..s1 + 7].copy_from_slice(&centre.to_be_bytes());
    bytes
}

/// #2256: MeteoSwiss's two ICON grids, each named by its grid number and the
/// cell count read from section 3 of the CLAT in its horizontal constants on
/// 2026-12-17. The same numbers from DWD name nothing, and DWD's numbers
/// from MeteoSwiss name nothing.
#[test]
fn each_icon_grid_meteoswiss_publishes_is_named_by_its_number_and_cell_count() {
    let t = "icon_d2_t_2m.grib2";
    for (number, cells, model) in [(1, 1_147_980, "ICON-CH1"), (2, 283_876, "ICON-CH2")] {
        let named =
            |reference, points| model_of(from_centre(on_grid(t, number, reference, points), 215));
        assert_eq!(named(1, cells).as_deref(), Some(model), "grid {number}");
        assert_eq!(named(1, cells + 1), None, "grid {number}");
        assert_eq!(
            named(3, cells * 3 / 2).as_deref(),
            Some(model),
            "grid {number}'s edges"
        );
        assert_eq!(
            model_of(on_grid(t, number, 1, cells)),
            None,
            "grid {number} from DWD"
        );
    }
    assert_eq!(
        model_of(from_centre(on_grid(t, 47, 1, D2_CELLS), 215)),
        None
    );
}

/// #2211: a longitude a full turn from the prime meridian either way is a
/// position, and one a step past it is not. The values are exact in the
/// 2^-10 step `coordinate` packs at.
#[test]
fn a_longitude_of_a_full_turn_is_taken_and_one_past_it_refused() {
    let (lat, lon) = spread(16);
    let field = || Session::open(constant("icon_d2_t_2m.grib2", 16, 280.0)).expect("opens");
    let step = 1.0 / 1024.0;
    for edge in [360.0, -360.0] {
        let mut at = lon.clone();
        at[3] = Some(edge);
        let mut session = field();
        session
            .attach_grid(coordinate("icon_d2_clat.grib2", &lat))
            .expect("CLAT attaches");
        session
            .attach_grid(coordinate("icon_d2_clon.grib2", &at))
            .unwrap_or_else(|e| panic!("a longitude of {edge} is taken: {e}"));
        assert_eq!(
            session.message(0).expect("message").placement,
            Placement::Placed
        );

        let past = edge + f64::copysign(step, edge);
        at[3] = Some(past);
        let e = field()
            .attach_grid(coordinate("icon_d2_clon.grib2", &at))
            .expect_err("refused");
        assert_eq!(e.code(), "decode", "{e}");
        assert!(
            e.to_string().contains(&format!(
                "point 3 a longitude of {past}, more than a full turn"
            )),
            "{e}"
        );
    }
}

/// #2211: a `NaN` in an IEEE-packed (template 5.4) CLAT is a point with no
/// position, as a masked point is, in the session's own file and attached:
/// the grid is placed, and that cell alone has no center, so the field's
/// value there is never drawn.
#[test]
fn a_nan_coordinate_in_a_message_is_a_point_with_no_position() {
    let (mut lat, lon) = spread(16);
    lat[3] = Some(f64::NAN);
    let in_lat = ieee("icon_d2_clat.grib2", &lat);
    let field = || constant("icon_d2_t_2m.grib2", 16, 280.0);
    let in_file = Session::open(concat(&[
        in_lat.clone(),
        coordinate("icon_d2_clon.grib2", &lon),
        field(),
    ]))
    .expect("opens");
    let mut attached = Session::open(field()).expect("opens");
    attached.attach_grid(in_lat).expect("CLAT attaches");
    attached
        .attach_grid(coordinate("icon_d2_clon.grib2", &lon))
        .expect("CLON attaches");
    for (session, index) in [(in_file, 2), (attached, 0)] {
        let decoded = session
            .decode(index, &DecodeOptions::default())
            .expect("decodes");
        assert_eq!(decoded.georef.placement, Placement::Placed);
        let fieldglass::GridGeometry::Lookup(cells) = &decoded.georef.geometry else {
            panic!(
                "a placed ICON field is a lookup, not {}",
                decoded.georef.kind
            );
        };
        for k in 0..16 {
            assert_eq!(cells.center(k, 0).is_some(), k != 3, "cell {k}");
        }
    }

    // An infinity is no gap but a value off the sphere, refused as such.
    for (name, values, says) in [
        ("icon_d2_clat.grib2", &lat, "past a pole"),
        ("icon_d2_clon.grib2", &lon, "more than a full turn"),
    ] {
        let mut off = values.clone();
        off[5] = Some(f64::NEG_INFINITY);
        let e = Session::open(field())
            .expect("opens")
            .attach_grid(ieee(name, &off))
            .expect_err("refused");
        assert_eq!(e.code(), "decode", "{e}");
        assert!(e.to_string().contains(says), "{e}");
    }
}

/// `name` on a grid of `values.len()` points holding `values` as IEEE 32-bit
/// floats (template 5.4, precision 1), with no bitmap.
fn ieee(name: &str, values: &[Option<f64>]) -> Vec<u8> {
    #[allow(clippy::cast_possible_truncation)]
    let data: Vec<u8> = values
        .iter()
        .flat_map(|v| (v.expect("every point") as f32).to_be_bytes())
        .collect();
    let n = values.len() as u32;
    let mut s5 = vec![0, 0, 0, 12, 5, 0, 0, 0, 0, 0, 4, 1];
    s5[5..9].copy_from_slice(&n.to_be_bytes());
    rebuilt(name, n, s5, None, &data)
}

/// A list of cells has no axes for u and v to run along, so nothing is said
/// beside its arrows about which way they run, as on a grid whose axes run
/// east and north (#2299). The pair still reports that the file states no
/// frame. A curvilinear grid with rows has axes, and keeps its note.
#[cfg(feature = "netcdf")]
#[test]
fn a_list_of_cells_puts_no_frame_note_beside_its_arrows() {
    use fieldglass::{FrameBasis, GridField, VectorPair};

    // Placed by its CLAT and CLON, through the call a host makes.
    let session = attached();
    let pair = VectorPair::new(GridField::message(0), GridField::message(0));
    let resolved = session.resolve_vector_pair(&pair).expect("resolves");
    assert_eq!(resolved.frame_basis(), FrameBasis::Unstated);
    assert_eq!(resolved.frame_note(), None);

    // Not placed, on the grid's identity alone.
    let alone = Session::open(t_2m()).expect("opens");
    let frame = alone.vector_frame(0, 0, None).expect("a frame");
    assert_eq!(frame.basis(), FrameBasis::Unstated);
    let info = alone.message(0).expect("message");
    let geometry = &info.grid.as_ref().expect("grid").geometry;
    assert!(matches!(
        geometry,
        fieldglass::GridGeometry::Unstructured(_)
    ));
    assert_eq!(frame.note_on(geometry), None);

    // A swath on 2-D coordinates is a lookup grid too, with rows.
    let bytes = std::fs::read("../fieldglass-netcdf/tests/fixtures/mirs_swath_n21.nc")
        .expect("the MiRS swath");
    let swath = Session::open(bytes).expect("opens");
    let variable = swath
        .variables()
        .into_iter()
        .find(|v| v.dims.len() >= 2)
        .expect("a variable to draw");
    let rank = u32::try_from(variable.dims.len()).expect("a handful of axes");
    let placed = swath
        .place_slice(variable.index, rank - 2, rank - 1)
        .expect("places");
    assert!(matches!(
        placed.geometry(),
        fieldglass::GridGeometry::Lookup(_)
    ));
    let frame = swath
        .vector_frame(variable.index, variable.index, None)
        .expect("a frame");
    assert_eq!(frame.basis(), FrameBasis::Unstated);
    let said = frame
        .note_on(placed.geometry())
        .expect("a note on a grid with axes");
    assert!(said.contains("along the grid's axes"), "{said}");
}

/// `bytes`, a one-message file on product template 4.0, as one member of an
/// ensemble: template 4.1, which is 4.0 and three octets more, the type of
/// ensemble forecast (code table 4.6, 3: a positively perturbed forecast),
/// the perturbation number `member` and the number of members, 40. That is
/// how two ICON-EPS members' CLATs differ (#2257): one octet of §4.
fn member(bytes: &[u8], member: u8) -> Vec<u8> {
    let s4 = section(bytes, 4);
    let len = u32::from_be_bytes(bytes[s4..s4 + 4].try_into().expect("4")) as usize;
    assert_eq!(
        u16::from_be_bytes([bytes[s4 + 7], bytes[s4 + 8]]),
        0,
        "template 4.0"
    );
    let mut four = bytes[s4..s4 + len].to_vec();
    four[7..9].copy_from_slice(&1u16.to_be_bytes());
    four.extend_from_slice(&[3, member, 40]);
    four[0..4].copy_from_slice(&((len + 3) as u32).to_be_bytes());
    let mut out = [&bytes[..s4], &four[..], &bytes[s4 + len..]].concat();
    let total = out.len() as u64;
    out[8..16].copy_from_slice(&total.to_be_bytes());
    out
}

/// #2257: DWD publishes a CLAT and a CLON for each ICON-EPS member, which
/// differ only in the member's number. A file of T_2M and two members' CLAT
/// and CLON is placed, opened or attached: copies of one half that agree
/// are one.
#[test]
fn two_members_clat_and_clon_in_one_file_place_the_field() {
    let members = || {
        concat(&[
            member(&clat(), 1),
            member(&clon(), 1),
            member(&clat(), 39),
            member(&clon(), 39),
        ])
    };
    let opened = Session::open(concat(&[members(), t_2m()])).expect("opens");
    assert_placed(&opened, 4);

    let single = attached();
    let mut session = Session::open(t_2m()).expect("opens");
    let attachment = session
        .attach_grid(members())
        .expect("two members' coordinates attach");
    assert!(attachment.skipped.is_empty(), "{attachment:?}");
    assert_placed(&session, 0);
    // The members agree bit for bit with the CLAT and CLON alone, so the
    // cells are where the single pair puts them.
    let center = |s: &Session| {
        let field = s.decode(0, &DecodeOptions::default()).expect("decodes");
        format!("{:?}", s.probe(&field, 50.0, 10.0).expect("probes"))
    };
    assert_eq!(center(&session), center(&single));
}

/// #2257: two copies of one half whose values differ by more than their
/// packings store are still a guess, in the session's own file and in an
/// attached one, and the attach keeps nothing.
#[test]
fn two_copies_of_one_half_with_other_values_are_still_a_guess() {
    let session = Session::open(concat(&[
        member(&clat(), 1),
        member(&clon(), 1),
        member(&other_clat(), 39),
        t_2m(),
    ]))
    .expect("opens");
    assert_eq!(
        session.message(3).expect("message").placement,
        Placement::GridUnresolved
    );
    let mut session = Session::open(t_2m()).expect("opens");
    let e = session
        .attach_grid(concat(&[clat(), clon(), other_clat()]))
        .expect_err("refused");
    assert_eq!(e.code(), "invalid_option", "{e}");
    assert!(
        e.to_string()
            .contains("these bytes hold the CLAT of grid 47, reference 1"),
        "{e}"
    );
    assert!(e.to_string().contains("twice, with other values"), "{e}");
    assert_eq!(
        session.message(0).expect("message").placement,
        Placement::GridUnresolved,
        "the refused call kept its CLON"
    );
}

/// `values`, one coordinate of a grid of their count, packed by simple
/// packing at a step of `2^exponent`: each value rounded to the nearest
/// step from the smallest, in 24 bits.
fn packed(name: &str, values: &[f64], exponent: i16) -> Vec<u8> {
    let reference = values.iter().copied().fold(f64::INFINITY, f64::min) as f32;
    let step = 2f64.powi(i32::from(exponent));
    let data: Vec<u8> = values
        .iter()
        .flat_map(|v| {
            let x = ((v - f64::from(reference)) / step).round() as u32;
            x.to_be_bytes()[1..].to_vec()
        })
        .collect();
    let s5 = simple(values.len() as u32, reference, exponent, 24);
    rebuilt(name, values.len() as u32, s5, None, &data)
}

/// A grid of 4 × 4 cells 0.004° apart, finer than the fixed 0.01° limit,
/// as MeteoSwiss's ICON-CH1 (0.006°) is: its latitudes and longitudes.
fn fine_grid() -> (Vec<f64>, Vec<f64>) {
    (0..16)
        .map(|k| {
            (
                46.0 + f64::from(k / 4) * 0.004,
                8.0 + f64::from(k % 4) * 0.004,
            )
        })
        .unzip()
}

/// #2257: on a grid finer than 0.01°, two copies of one half agree only to
/// within half the grid's spacing as well as their steps. A copy packed at
/// 2^-7° (0.0078°) that puts every cell a whole cell, 0.004°, further north
/// is within the two steps, and was taken as the same before the spacing
/// bounded it; it is other values. The same positions packed at 2^-10° are
/// within half a cell, so they agree.
#[test]
fn a_coarse_copy_a_cell_off_on_a_fine_grid_is_other_values() {
    let (lat, lon) = fine_grid();
    let north: Vec<f64> = lat.iter().map(|v| v + 0.004).collect();
    let fine = || packed("icon_d2_clat.grib2", &lat, -16);
    let a_cell_off = || packed("icon_d2_clat.grib2", &north, -7);
    let coarse = || packed("icon_d2_clat.grib2", &lat, -10);
    let lons = || packed("icon_d2_clon.grib2", &lon, -16);
    let field = || constant("icon_d2_t_2m.grib2", 16, 280.0);

    // Attached after the grid is placed.
    let mut session = Session::open(field()).expect("opens");
    session.attach_grid(fine()).expect("CLAT");
    session.attach_grid(lons()).expect("CLON");
    assert_eq!(
        session.message(0).expect("message").placement,
        Placement::Placed
    );
    let e = session
        .attach_grid(a_cell_off())
        .expect_err("a cell off is other values");
    assert!(e.to_string().contains("other values for the CLAT"), "{e}");
    session
        .attach_grid(coarse())
        .expect("within half a cell, the same CLAT");

    // Attached before the CLON, with both halves in one call: the spacing
    // is measured over what the call brings.
    let mut session = Session::open(field()).expect("opens");
    session.attach_grid(fine()).expect("CLAT");
    let e = session
        .attach_grid(concat(&[lons(), a_cell_off()]))
        .expect_err("a cell off is other values");
    assert!(e.to_string().contains("other values for the CLAT"), "{e}");

    // Two copies in one attached file, and in the session's own.
    let mut session = Session::open(field()).expect("opens");
    let e = session
        .attach_grid(concat(&[fine(), lons(), a_cell_off()]))
        .expect_err("a guess");
    assert!(e.to_string().contains("twice, with other values"), "{e}");
    session
        .attach_grid(concat(&[fine(), lons(), coarse()]))
        .expect("copies within half a cell are one");
    assert_eq!(
        session.message(0).expect("message").placement,
        Placement::Placed
    );
    let unresolved =
        Session::open(concat(&[fine(), a_cell_off(), lons(), field()])).expect("opens");
    assert_eq!(
        unresolved.message(3).expect("message").placement,
        Placement::GridUnresolved
    );
    let placed = Session::open(concat(&[fine(), coarse(), lons(), field()])).expect("opens");
    assert_eq!(
        placed.message(3).expect("message").placement,
        Placement::Placed
    );
}

/// `bytes` on the grid's point set `reference` (§3 octet 19): DWD's edge
/// midpoints are 3, and ECMWF numbers its ocean grids' point sets 1 to 7.
fn on_reference(mut bytes: Vec<u8>, reference: u8) -> Vec<u8> {
    let s3 = section(&bytes, 3);
    bytes[s3 + 18] = reference;
    bytes
}

/// #2282: a file of coordinates for several of a grid's point sets, as
/// ECMWF's ocean grids have, attaches the ones a field here is on and
/// names the others, rather than refusing them all. Only a file none of
/// whose coordinates match is refused.
#[test]
fn coordinates_for_a_point_set_no_field_is_on_are_skipped_and_named() {
    let file = || concat(&[clat(), clon(), on_reference(clat(), 3)]);
    let mut session = Session::open(t_2m()).expect("opens");
    let attached = session
        .attach_grid(file())
        .expect("the matching pair attaches");
    assert_placed(&session, 0);
    assert_eq!(attached.skipped.len(), 1, "{attached:?}");
    let skipped = &attached.skipped[0];
    assert_eq!(skipped.message, 2);
    assert_eq!(skipped.grid.number_of_grid_used, 47);
    assert_eq!(skipped.grid.number_of_grid_in_reference, 3);
    assert_eq!(skipped.grid.points, D2_CELLS);
    assert_eq!(skipped.grid.originating_centre_code, 78);
    assert!(
        skipped.reason.contains("grid 47, reference 3")
            && skipped
                .reason
                .contains("no message in this session is on that grid")
            && skipped
                .reason
                .contains("differs in numberOfGridInReference"),
        "{}",
        skipped.reason
    );
    // The same bytes in the field's own file place it too.
    assert_placed(&Session::open(concat(&[file(), t_2m()])).expect("opens"), 3);

    // Both halves of the other point set, in either order with the pair.
    let mut session = Session::open(t_2m()).expect("opens");
    let attached = session
        .attach_grid(concat(&[
            on_reference(clon(), 3),
            clat(),
            on_reference(clat(), 3),
            clon(),
        ]))
        .expect("attaches");
    assert_placed(&session, 0);
    let skipped: Vec<u32> = attached.skipped.iter().map(|s| s.message).collect();
    assert_eq!(skipped, [0, 2]);

    // Attached again, the pair changes nothing, and the rest is still named.
    let again = session.attach_grid(file()).expect("again");
    assert_eq!(again.skipped.len(), 1);

    // None matching: refused, naming the first, and nothing kept.
    let mut session = Session::open(t_2m()).expect("opens");
    let e = session
        .attach_grid(concat(&[on_reference(clat(), 3), on_reference(clon(), 3)]))
        .expect_err("none matches");
    assert_eq!(e.code(), "invalid_option", "{e}");
    assert!(e.to_string().contains("grid 47, reference 3"), "{e}");
    // A refusal of what does match still keeps nothing, the skipped ones
    // included: the matching CLAT with other values for one it has.
    session.attach_grid(clat()).expect("CLAT");
    let e = session
        .attach_grid(concat(&[on_reference(clat(), 3), other_clat()]))
        .expect_err("other values");
    assert!(e.to_string().contains("other values for the CLAT"), "{e}");
}

/// A file of a great many coordinates for grids no field is on lists the
/// first of them and counts the rest, so a host is handed a list a person
/// can read, and each grid's reason is worked out once (#2282 review).
#[test]
fn a_great_many_skipped_coordinates_are_listed_in_part_and_counted() {
    const FIXTURES: &str = "tests/fixtures/";
    let read = |name: &str| std::fs::read(format!("{FIXTURES}{name}")).expect("fixture");
    let pair = read("icon_synthetic_clat_clon.grib2");
    // The point set the field is not on: the last two messages.
    let other = read("icon_synthetic_two_point_sets.grib2")[pair.len()..].to_vec();
    let mut file = pair.clone();
    for _ in 0..300 {
        file.extend_from_slice(&other);
    }
    let mut session = Session::open(read("icon_synthetic_t.grib2")).expect("opens");
    let attached = session.attach_grid(file).expect("the pair attaches");
    assert_eq!(
        session.message(0).expect("message").placement,
        Placement::Placed
    );
    assert_eq!(attached.skipped_count, 600);
    assert_eq!(attached.skipped.len(), 256);
    let messages: Vec<u32> = attached.skipped.iter().map(|s| s.message).collect();
    assert_eq!(messages, (2..258).collect::<Vec<u32>>());
    assert!(
        attached
            .skipped
            .iter()
            .all(|s| s.reason == attached.skipped[0].reason && s.grid == attached.skipped[0].grid),
        "{:?}",
        attached.skipped[0]
    );
}

/// #2259: a latitude may read up to 0.01° past a pole, for the packing
/// error of a pole cell, and no further, at either pole.
#[test]
fn a_latitude_just_past_a_pole_is_taken_and_one_past_the_slack_refused() {
    let (lat, lon) = spread(16);
    let field = || Session::open(constant("icon_d2_t_2m.grib2", 16, 280.0)).expect("opens");
    // Either side of 90.01 on the packing's steps of 2^-10.
    let (within, past) = (90.0 + 10.0 / 1024.0, 90.0 + 11.0 / 1024.0);
    for pole in [1.0, -1.0] {
        let mut at = lat.clone();
        at[3] = Some(pole * within);
        let mut session = field();
        session
            .attach_grid(coordinate("icon_d2_clat.grib2", &at))
            .unwrap_or_else(|e| panic!("a latitude of {} is taken: {e}", pole * within));
        session
            .attach_grid(coordinate("icon_d2_clon.grib2", &lon))
            .expect("CLON attaches");
        assert_eq!(
            session.message(0).expect("message").placement,
            Placement::Placed
        );

        at[3] = Some(pole * past);
        let e = field()
            .attach_grid(coordinate("icon_d2_clat.grib2", &at))
            .expect_err("refused");
        assert_eq!(e.code(), "decode", "{e}");
        assert!(
            e.to_string().contains(&format!(
                "point 3 a latitude of {}, which is past a pole",
                pole * past
            )),
            "{e}"
        );
    }
}

/// `name` on a grid of `points` points in 1-bit simple packing: each present
/// point is `reference` or one more, as its bit of `data` says.
fn one_bit(
    name: &str,
    points: u32,
    reference: f32,
    bitmap: Option<&[bool]>,
    data: &[u8],
) -> Vec<u8> {
    let present = bitmap.map_or(points, |b| {
        b.iter().take(points as usize).filter(|p| **p).count() as u32
    });
    rebuilt(name, points, simple(present, reference, 0, 1), bitmap, data)
}

/// #2259: a pair that §5 and §6 already say places nothing is refused before
/// it is decoded only when it would be its grid's only pair. A session that
/// has coordinates for the grid, in its own file or attached, is asked what
/// it keeps first, so the same pair is refused as other values for them.
#[test]
fn a_crowded_pair_for_a_grid_with_coordinates_is_refused_as_other_values() {
    // One bit a value: at most 2 latitudes and 2 longitudes for 16 points.
    let crowded = concat(&[
        one_bit("icon_d2_clat.grib2", 16, 50.0, None, &[0x55, 0x55]),
        one_bit("icon_d2_clon.grib2", 16, 10.0, None, &[0x33, 0x33]),
    ]);
    let (lat, lon) = spread(16);
    let own = concat(&[
        coordinate("icon_d2_clat.grib2", &lat),
        coordinate("icon_d2_clon.grib2", &lon),
    ]);
    let field = constant("icon_d2_t_2m.grib2", 16, 280.0);

    let mut bare = Session::open(field.clone()).expect("opens");
    let e = bare.attach_grid(crowded.clone()).expect_err("refused");
    assert_eq!(e.code(), "decode", "{e}");
    assert!(
        e.to_string().contains("fewer than one place a point"),
        "{e}"
    );

    let in_file = Session::open(concat(&[own.clone(), field.clone()])).expect("opens");
    let mut attached = Session::open(field).expect("opens");
    attached.attach_grid(own).expect("attaches");
    for mut session in [in_file, attached] {
        let e = session.attach_grid(crowded.clone()).expect_err("refused");
        assert_eq!(e.code(), "invalid_option", "{e}");
        assert!(
            e.to_string()
                .contains("already has other values for the CLAT"),
            "{e}"
        );
    }
}

/// #2259: the bits that pad a bitmap to a whole octet are no points, even
/// when a file sets them: they neither make a message with no present point
/// give one, nor count towards the points a pair must tell apart.
#[test]
fn a_bitmaps_padding_bits_are_no_points() {
    // Twelve points, so four padding bits, all set.
    let padding = |k: usize| k >= 12;
    let field = constant("icon_d2_t_2m.grib2", 12, 280.0);

    let none: Vec<bool> = (0..16).map(padding).collect();
    let masked = rebuilt(
        "icon_d2_clat.grib2",
        12,
        simple(0, 50.0, 0, 8),
        Some(&none),
        &[],
    );
    let e = Session::open(field.clone())
        .expect("opens")
        .attach_grid(masked)
        .expect_err("refused");
    assert_eq!(e.code(), "decode", "{e}");
    assert!(e.to_string().contains("marks none"), "{e}");

    // Four present points at one bit a value have four places, one each.
    let four: Vec<bool> = (0..16).map(|k| k < 4 || padding(k)).collect();
    let pair = concat(&[
        one_bit("icon_d2_clat.grib2", 12, 50.0, Some(&four), &[0x50]),
        one_bit("icon_d2_clon.grib2", 12, 10.0, Some(&four), &[0x30]),
    ]);
    let mut session = Session::open(field).expect("opens");
    session.attach_grid(pair).expect("four points, four places");
    assert_eq!(
        session.message(0).expect("message").placement,
        Placement::Placed
    );
}

/// The cell count of the #2316 repro: ICON-D2's §3 at 4 Mi points, the most
/// the extension's 64 MiB decoded limit lets a grid have (16 bytes a point).
const REUSE_POINTS: u32 = 4 * 1024 * 1024;

/// The 64 MiB decoded limit the extension attaches files beside the one open
/// under.
const SCAN_LIMIT: u64 = 64 * 1024 * 1024;

/// One GRIB2 message of `name` on `REUSE_POINTS` cells (#2316): a first field
/// whose own bitmap marks two points present, then `copies` repeats of §4 to
/// §7 that reuse that bitmap (§6 indicator 254), each two 8-bit values at a
/// step of 2^-20 from `reference`. A copy is 70 bytes and states a decode
/// of every cell. `data(k)` is copy `k`'s §7 values; the first's are
/// `[0, 1]`.
fn reusing_copies(
    name: &str,
    reference: f32,
    copies: usize,
    data: impl Fn(usize) -> [u8; 2],
) -> Vec<u8> {
    let mut bits = vec![false; REUSE_POINTS as usize];
    bits[0] = true;
    bits[1] = true;
    let s5 = || simple(2, reference, -20, 8);
    let first = rebuilt(name, REUSE_POINTS, s5(), Some(&bits), &[0, 1]);
    let s4 = {
        let at = section(&first, 4);
        let len = u32::from_be_bytes(first[at..at + 4].try_into().expect("4")) as usize;
        first[at..at + len].to_vec()
    };
    let mut repeats = Vec::new();
    for k in 0..copies {
        repeats.extend_from_slice(&s4);
        repeats.extend(s5());
        repeats.extend_from_slice(&[0, 0, 0, 6, 6, 254]);
        repeats.extend_from_slice(&[0, 0, 0, 7, 7]);
        repeats.extend_from_slice(&data(k));
    }
    let end = first.len() - 4;
    let mut out = [&first[..end], &repeats[..], b"7777"].concat();
    let total = out.len() as u64;
    out[8..16].copy_from_slice(&total.to_be_bytes());
    out
}

/// A CLON on `REUSE_POINTS` cells with its own bitmap marking the same two
/// points as `reusing_copies`, at 10° and 11°.
fn two_point_clon() -> Vec<u8> {
    let mut bits = vec![false; REUSE_POINTS as usize];
    bits[0] = true;
    bits[1] = true;
    rebuilt(
        "icon_d2_clon.grib2",
        REUSE_POINTS,
        simple(2, 10.0, 0, 8),
        Some(&bits),
        &[0, 1],
    )
}

/// A field on `REUSE_POINTS` cells, one constant.
fn reuse_field() -> Vec<u8> {
    constant("icon_d2_t_2m.grib2", REUSE_POINTS, 280.0)
}

/// Every copy the same as the first, and every other copy a step off it,
/// which still agrees but is no longer encoded the same.
fn alike(_: usize) -> [u8; 2] {
    [0, 1]
}
fn a_step_off(k: usize) -> [u8; 2] {
    if k.is_multiple_of(2) { [0, 1] } else { [0, 2] }
}

/// #2316: copies of a CLAT that reuse one bitmap each stated a decode of
/// all 4 Mi cells in 70 bytes, and nothing bounded the total: 400 copies
/// took 17 s to attach in a release build, and as long to open and list. Copies encoded as the
/// first agree without being decoded; copies that need a decode are charged
/// at the cells their own bytes do not pay for, and refused past a budget.
#[test]
fn copies_that_reuse_a_bitmap_attach_or_are_refused_at_what_their_bytes_pay_for() {
    let mut session = Session::open(reuse_field()).expect("opens");
    session
        .attach_grid_source_within(
            reusing_copies("icon_d2_clat.grib2", 50.0, 400, alike),
            SCAN_LIMIT,
        )
        .expect("400 copies encoded as the first are one CLAT");
    session
        .attach_grid(two_point_clon())
        .expect("the CLON completes the grid");
    assert_eq!(
        session.message(0).expect("message").placement,
        Placement::Placed
    );

    let mut session = Session::open(reuse_field()).expect("opens");
    let e = session
        .attach_grid_source_within(
            reusing_copies("icon_d2_clat.grib2", 50.0, 400, a_step_off),
            SCAN_LIMIT,
        )
        .expect_err("copies that each need a decode the bytes don't pay for");
    assert_eq!(e.code(), "decode", "{e}");
    let text = e.to_string();
    assert!(
        text.contains("the CLAT message uses an earlier message's bitmap"),
        "{e}"
    );
    assert!(text.contains("16 of the 4194304 points"), "{e}");
    assert!(
        text.contains("unpaid points this reader reads in one attach"),
        "{e}"
    );
    session
        .attach_grid(two_point_clon())
        .expect("the refused call kept nothing to disagree with");
    assert_eq!(
        session.message(0).expect("message").placement,
        Placement::GridUnresolved,
        "the refused call kept no CLAT"
    );

    // A few copies a step off still agree, and attach.
    let mut session = Session::open(reuse_field()).expect("opens");
    session
        .attach_grid(reusing_copies("icon_d2_clat.grib2", 50.0, 4, a_step_off))
        .expect("two decodes past the first are within the budget");
}

/// #2316 in the session's own file: copies encoded as the first are one
/// CLAT, and copies that each need an unpaid decode leave the grid
/// unresolved once the file's budget is spent, as a half that does not
/// decode does.
#[test]
fn copies_in_the_file_that_reuse_a_bitmap_cost_what_their_bytes_pay_for() {
    let session = Session::open(concat(&[
        reusing_copies("icon_d2_clat.grib2", 50.0, 400, alike),
        two_point_clon(),
        reuse_field(),
    ]))
    .expect("opens");
    assert_eq!(session.count(), 403);
    assert_eq!(
        session.message_listing(402).expect("lists").placement,
        Placement::Placed
    );

    let session = Session::open(concat(&[
        reusing_copies("icon_d2_clat.grib2", 50.0, 400, a_step_off),
        two_point_clon(),
        reuse_field(),
    ]))
    .expect("opens");
    assert_eq!(
        session.message_listing(402).expect("lists").placement,
        Placement::GridUnresolved
    );
    let session = Session::open(concat(&[
        reusing_copies("icon_d2_clat.grib2", 50.0, 4, a_step_off),
        two_point_clon(),
        reuse_field(),
    ]))
    .expect("opens");
    assert_eq!(
        session.message_listing(6).expect("lists").placement,
        Placement::Placed
    );
}

/// Section `number` of the one-message file `bytes`, whole.
fn piece_of(bytes: &[u8], number: u8) -> Vec<u8> {
    let at = section(bytes, number);
    let len = u32::from_be_bytes(bytes[at..at + 4].try_into().expect("4")) as usize;
    bytes[at..at + len].to_vec()
}

/// One GRIB2 message of the coordinates of `grids` grids of `REUSE_POINTS`
/// cells, numbered 47 up (#2316's cousin): the first grid's CLAT with its
/// own bitmap of two present points, then for each grid a CLAT and a CLON
/// that reuse that bitmap (§6 indicator 254), the first grid's CLAT
/// excepted. With `clon` false, only the CLATs.
fn grids_reusing_one_bitmap(grids: u32, clon: bool) -> Vec<u8> {
    let first = reusing_copies("icon_d2_clat.grib2", 50.0, 0, alike);
    let s3 = piece_of(&first, 3);
    let lat4 = piece_of(&first, 4);
    let lon4 = piece_of(&read("icon_d2_clon.grib2"), 4);
    let reuse = |s4: &[u8], reference: f32| {
        [
            s4.to_vec(),
            simple(2, reference, 0, 8),
            vec![0, 0, 0, 6, 6, 254],
            vec![0, 0, 0, 7, 7, 0, 1],
        ]
        .concat()
    };
    let mut out = first[..first.len() - 4].to_vec();
    if clon {
        out.extend(reuse(&lon4, 10.0));
    }
    for k in 1..grids {
        let mut s3 = s3.clone();
        // §3.101's grid number, three octets after the shape of the Earth.
        s3[15..18].copy_from_slice(&(47 + k).to_be_bytes()[1..]);
        out.extend(s3);
        out.extend(reuse(&lat4, 50.0));
        if clon {
            out.extend(reuse(&lon4, 10.0));
        }
    }
    out.extend_from_slice(b"7777");
    let total = out.len() as u64;
    out[8..16].copy_from_slice(&total.to_be_bytes());
    out
}

/// #2316's cousin, older than #2305: many grids of one point count, each
/// with coordinates that reuse the first grid's bitmap, cost a decode of
/// every cell a grid. The budget is one for the call, or for the session's
/// own file, not one a grid.
#[test]
fn distinct_grids_that_reuse_one_bitmap_share_one_budget() {
    const GRIDS: u32 = 100;
    let fields: Vec<u8> = (0..GRIDS)
        .flat_map(|k| on_grid("icon_d2_t_2m.grib2", 47 + k, 1, REUSE_POINTS))
        .collect();

    let mut session = Session::open(fields.clone()).expect("opens");
    let e = session
        .attach_grid_source_within(grids_reusing_one_bitmap(GRIDS, false), SCAN_LIMIT)
        .expect_err("a hundred unpaid decodes are past one call's budget");
    assert_eq!(e.code(), "decode", "{e}");
    assert!(
        e.to_string()
            .contains("unpaid points this reader reads in one attach"),
        "{e}"
    );

    // In the file: the first grids asked about are placed, until the file's
    // one budget is spent, and the rest are left unresolved.
    let session =
        Session::open(concat(&[grids_reusing_one_bitmap(GRIDS, true), fields])).expect("opens");
    let coordinates = (2 * GRIDS) as usize;
    let placement = |k: u32| {
        session
            .message_listing(coordinates as u32 + k)
            .expect("lists")
            .placement
    };
    let placed: Vec<u32> = (0..GRIDS)
        .filter(|&k| placement(k) == Placement::Placed)
        .collect();
    // The first grid's CLAT pays for its bitmap. Every other half is read
    // twice unpaid, by the check of §5 and §6 and by the decode: 2 × 4 Mi
    // points for the first grid and 4 × 4 Mi for the next are within the
    // 32 Mi budget, and the third grid's decode passes it.
    assert_eq!(placed, [0, 1], "asked in order, the first grids are placed");
}

/// #2324: a placement canceled partway gives back what it charged to the
/// file's budget. Two grids that reuse one bitmap, as above: placing the
/// first spends 8 Mi of the 32 Mi budget and the second 16 Mi. A second
/// grid's build canceled in its first decode has charged 12 Mi by then
/// (§5 and §6 of both halves, then the CLAT's decode), so had it kept them
/// the retry's 16 Mi would pass the budget and leave the grid unresolved.
#[test]
fn a_canceled_placement_gives_back_what_it_charged_to_the_budget() {
    use fieldglass::cancel::{self, CancelFlag};
    let fields: Vec<u8> = (0..2)
        .flat_map(|k| on_grid("icon_d2_t_2m.grib2", 47 + k, 1, REUSE_POINTS))
        .collect();
    let bytes = concat(&[grids_reusing_one_bitmap(2, true), fields]);
    // The coordinates are four messages, then a field on each grid. The
    // second grid's build passes a check as each half's decode starts and
    // one in each decode's values; a flag set at each of them cancels it.
    for at in 0.. {
        let session = Session::open(bytes.clone()).expect("opens");
        assert_eq!(
            session.message_listing(4).expect("lists").placement,
            Placement::Placed
        );
        match cancel::scope(&CancelFlag::after_checks(at), || session.message_listing(5)) {
            Ok(listed) => {
                assert!(at >= 2, "the build passes a check in each half's decode");
                assert_eq!(listed.placement, Placement::Placed);
                break;
            }
            Err(e) => assert_eq!(e.code(), "canceled", "at check {at}: {e}"),
        }
        assert_eq!(
            session.message_listing(5).expect("lists").placement,
            Placement::Placed,
            "at check {at}: the canceled build spent nothing"
        );
    }
}

/// #2316 review: two CLATs with the same §5 and §7, whose bitmaps of their
/// own mark other points, are other values: a copy is skipped only when its
/// bitmap is the first's too.
#[test]
fn copies_with_the_same_values_on_other_points_are_other_values() {
    let points = 16;
    let marked =
        |from: usize| -> Vec<bool> { (0..16).map(|k| (from..from + 4).contains(&k)).collect() };
    // Four 16-bit values at a step of 2^-10 from 50°.
    let data = [0, 0, 0, 1, 0, 2, 0, 3];
    let lat = |from: usize| {
        rebuilt(
            "icon_d2_clat.grib2",
            points,
            simple(4, 50.0, -10, 16),
            Some(&marked(from)),
            &data,
        )
    };
    let (_, lons) = spread(16);
    let lon = coordinate("icon_d2_clon.grib2", &lons);
    let field = constant("icon_d2_t_2m.grib2", points, 280.0);

    let mut session = Session::open(field.clone()).expect("opens");
    let e = session
        .attach_grid(concat(&[lat(0), lat(4)]))
        .expect_err("the same values on other points");
    assert_eq!(e.code(), "invalid_option", "{e}");
    assert!(e.to_string().contains("twice, with other values"), "{e}");

    let session = Session::open(concat(&[lat(0), lat(4), lon, field])).expect("opens");
    assert_eq!(
        session.message_listing(3).expect("lists").placement,
        Placement::GridUnresolved
    );
}

/// `bytes`, one message on §3.101, with its grid number set to `number`.
fn renumbered(mut bytes: Vec<u8>, number: u32) -> Vec<u8> {
    let s3 = section(&bytes, 3);
    bytes[s3 + 15..s3 + 18].copy_from_slice(&number.to_be_bytes()[1..]);
    bytes
}

/// #2316 review: a bitmap of a message's own that is far shorter than its
/// grid cost a pass over all of §3's points in the check of §5 and §6, before
/// the decode refuses it. A CLAT and CLON of one-byte bitmaps on 2^32 - 8
/// points, with a field, are about half a kilobyte; 50 such grids took 21 s
/// to list in a release build. The check now walks only the bitmaps' own
/// bytes, and none when neither half has a bitmap.
#[test]
fn a_bitmap_far_shorter_than_its_grid_costs_its_own_bytes() {
    let points = u32::MAX - 7;
    let started = std::time::Instant::now();
    let two = [true, true, false, false, false, false, false, false];
    let half = |name: &str, number: u32, reference: f32, bitmap: Option<&[bool]>| {
        renumbered(
            rebuilt(
                name,
                points,
                simple(2, reference, 0, 16),
                bitmap,
                &[0, 0, 0, 1],
            ),
            number,
        )
    };
    // Fifty grids whose halves carry a one-byte bitmap, then fifty with none.
    let file: Vec<u8> = (0..100)
        .flat_map(|k| {
            let bitmap = (k < 50).then_some(&two[..]);
            concat(&[
                half("icon_d2_clat.grib2", 100 + k, 50.0, bitmap),
                half("icon_d2_clon.grib2", 100 + k, 10.0, bitmap),
                on_grid("icon_d2_t_2m.grib2", 100 + k, 1, points),
            ])
        })
        .collect();
    let session = Session::open(file).expect("opens");
    for k in 0..100 {
        assert_eq!(
            session.message_listing(3 * k + 2).expect("lists").placement,
            Placement::GridUnresolved
        );
    }
    // In an unoptimized build, and the grids with a bitmap alone took 21 s
    // in an optimized one before the fix.
    assert!(started.elapsed().as_secs() < 10, "{:?}", started.elapsed());
}

/// Every check `work` passes on a fresh `session()`, each in turn: a flag
/// set at it fails the work as `canceled`, and `after` then holds of the
/// session, as of one never canceled (#2324). Returns how many checks the
/// work passes.
fn canceled_at_each_check<T>(
    session: impl Fn() -> Session,
    work: impl Fn(&mut Session) -> Result<T, fieldglass::Error>,
    after: impl Fn(&mut Session),
) -> usize {
    use fieldglass::cancel::{self, CancelFlag};
    for at in 0.. {
        let mut s = session();
        match cancel::scope(&CancelFlag::after_checks(at), || work(&mut s)) {
            Ok(_) => {
                after(&mut s);
                return at;
            }
            Err(e) => assert_eq!(e.code(), "canceled", "at check {at}: {e}"),
        }
        after(&mut s);
    }
    unreachable!()
}

/// `n` points on rows of 128, an eighth of a degree apart each way, a
/// different place for each, at values a 2^-10 step stores exactly.
fn rows_of_cells(n: usize) -> (Vec<Option<f64>>, Vec<Option<f64>>) {
    (0..n)
        .map(|k| {
            let (row, column) = (k / 128, k % 128);
            (Some(40.0 + row as f64 * 0.125), Some(column as f64 * 0.125))
        })
        .unzip()
}

/// #2324: a cancel while the file's two copies of a CLON are compared, in
/// the second copy's decode or in measuring the grid's spacing for the
/// comparison (which decodes the CLAT and the CLON again), keeps nothing:
/// the field is placed after it. The copy is stored as IEEE floats a
/// 2^-11° off the first's packed values, so it is decoded, and the two
/// agree only within the measured cap. The longitudes are read after the
/// latitudes, so the comparison holds the build's last checks, and a
/// cancel there is the one no later check would catch.
#[test]
fn a_cancel_while_copies_in_the_file_are_compared_keeps_nothing() {
    const N: usize = 3 * 4096;
    let (lats, lons) = rows_of_cells(N);
    let off: Vec<Option<f64>> = lons.iter().map(|v| v.map(|v| v + 1.0 / 2048.0)).collect();
    let bytes = concat(&[
        coordinate("icon_d2_clat.grib2", &lats),
        coordinate("icon_d2_clon.grib2", &lons),
        ieee("icon_d2_clon.grib2", &off),
        constant("icon_d2_t_2m.grib2", N as u32, 280.0),
    ]);
    let checks = canceled_at_each_check(
        || Session::open(bytes.clone()).expect("opens"),
        |s| s.decode(3, &DecodeOptions::default()),
        |s| {
            assert_eq!(
                s.message_listing(3).expect("lists").placement,
                Placement::Placed
            );
        },
    );
    // A check as each decode starts, and one every 4096 values of the IEEE
    // copy: the CLAT, the CLON, its copy, the CLAT and the CLON again for
    // the cap, and the field.
    assert_eq!(checks, 1 + 1 + (1 + 3) + 1 + 1 + 1);
}

/// #2324: a cancel in an attach, while it reads a half the session's own
/// file holds, fails the attach as `canceled` and keeps nothing; the same
/// attach after it places the field, or, for a half the file already
/// holds, changes nothing. The file's half is stored as IEEE floats, and
/// its decode is the attach's last.
#[test]
fn a_canceled_attach_keeps_nothing() {
    const N: usize = 3 * 4096;
    let (lats, lons) = rows_of_cells(N);
    let field = constant("icon_d2_t_2m.grib2", N as u32, 280.0);
    // The file holds the CLAT, and the CLON completes the grid.
    let file = concat(&[ieee("icon_d2_clat.grib2", &lats), field.clone()]);
    let clon = coordinate("icon_d2_clon.grib2", &lons);
    let checks = canceled_at_each_check(
        || Session::open(file.clone()).expect("opens"),
        |s| s.attach_grid(clon.clone()),
        |s| {
            s.attach_grid(clon.clone()).expect("attaches");
            assert_eq!(
                s.message_listing(1).expect("lists").placement,
                Placement::Placed
            );
        },
    );
    // The CLON attached, then the file's CLAT.
    assert_eq!(checks, 1 + (1 + 3));
    // The file holds the CLON already, and the same values attached are
    // passed over.
    let file = concat(&[ieee("icon_d2_clon.grib2", &lons), field]);
    let checks = canceled_at_each_check(
        || Session::open(file.clone()).expect("opens"),
        |s| s.attach_grid(clon.clone()),
        |s| {
            s.attach_grid(clon.clone()).expect("the same values again");
            assert_eq!(
                s.message_listing(1).expect("lists").placement,
                Placement::GridUnresolved
            );
        },
    );
    // The CLON attached, then the file's.
    assert_eq!(checks, 1 + (1 + 3));
}
