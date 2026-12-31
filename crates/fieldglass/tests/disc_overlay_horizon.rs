//! On the orthographic globe and the polar stereographic disc, a line that
//! leaves the visible part is drawn up to the rim, and never past it (#2671).
//!
//! A disc target's picture is the disc: the horizon on the globe, the equator
//! on the polar view. Nothing clips a line there, as the canvas clips one past
//! a box target's edge. A run used to stop at its last vertex before the rim,
//! up to a segment short of it: about 10 pixels for the bundled 1:110m borders
//! on a 720-pixel globe, 17 on the polar disc. Now it is carried to where its
//! great circle crosses the rim, the rule the source view already used for its
//! picture's edge (#1464).
//!
//! Each family of lines a host strokes is drawn through its real call: the
//! Natural Earth layers and the graticule through `render::overlay_polylines`
//! and `WarpMemo::overlay_polylines`, contours through
//! `render::contour_polylines`, and the BUFR station map's layers through
//! `render::points_overlay` over the stations of `synop_compressed.bufr`. The
//! vector arrows are left out: an arrow is never split, and one at a limb runs
//! off it, as `render::vector_polylines` documents.

#![cfg(all(feature = "grib2", feature = "render", feature = "analysis"))]

use std::sync::Arc;

use fieldglass::render::ProjectionPreset;
use fieldglass::render::{contour_polylines, overlay_polylines, points_overlay, project};
use fieldglass::{
    ContourOptions, DecodeOptions, Field, ProjectedPolylines, Projection, RenderOptions,
    Resampling, Session, WarpMemo,
};

/// NCEP GFS on a global 1° lat/lon grid.
const GFS: &[u8] = include_bytes!("../../fieldglass-grib2/tests/fixtures/gfs_c255_latlon.grib2");

/// ECMWF on a reduced Gaussian grid. Its rows miss the equator and its
/// columns differ row to row, so few contour vertices sit exactly on a rim.
const REDUCED_GAUSSIAN: &[u8] =
    include_bytes!("../../fieldglass-grib2/tests/fixtures/reduced_gaussian_pressure_level.grib2");

/// The values eccodes reads from `synop_compressed.bufr`, which hold its
/// thirteen Armenian stations' positions.
const SYNOP_VALUES: &str =
    include_str!("../../fieldglass-bufr/tests/fixtures/synop_compressed.bufr.values.json");

/// The Natural Earth layers the extension draws, embedded rather than read
/// from disk so the test runs where only the working directory is visible.
const LAYERS: [(&str, &str); 4] = [
    (
        "coastline",
        include_str!("../../../extension/media/coastline-110m.json"),
    ),
    (
        "borders",
        include_str!("../../../extension/media/borders-110m.json"),
    ),
    (
        "lakes",
        include_str!("../../../extension/media/lakes-110m.json"),
    ),
    (
        "rivers",
        include_str!("../../../extension/media/rivers-110m.json"),
    ),
];

/// Flat `[lat, lon, …]` and per-line vertex counts.
type Lines = (Vec<f64>, Vec<u32>);

/// A bundled asset's `[lon, lat, …]` lines, as `projectOverlay` takes them.
fn vector_layer(json: &str) -> Lines {
    let asset: serde_json::Value = serde_json::from_str(json).expect("the asset is JSON");
    let (mut latlon, mut rings) = (Vec::new(), Vec::new());
    for line in asset["lines"].as_array().expect("a lines array") {
        let coords: Vec<f64> = line
            .as_array()
            .expect("a line is an array")
            .iter()
            .map(|c| c.as_f64().expect("a coordinate is a number"))
            .collect();
        rings.push(u32::try_from(coords.len() / 2).expect("a line fits u32"));
        for &[lon, lat] in coords.as_chunks::<2>().0 {
            latlon.extend_from_slice(&[lat, lon]);
        }
    }
    (latlon, rings)
}

/// The extension's graticule at the station map's 30°, a vertex every 2°
/// (`buildGraticule`): meridians pole to pole, parallels all the way round.
fn graticule() -> Lines {
    let (mut latlon, mut rings) = (Vec::new(), Vec::new());
    for k in 0..12 {
        let lon = -180.0 + 30.0 * f64::from(k);
        for s in 0..=90 {
            latlon.extend_from_slice(&[-90.0 + 2.0 * f64::from(s), lon]);
        }
        rings.push(91);
    }
    for lat in [0.0, 30.0, -30.0, 60.0, -60.0] {
        for s in 0..=180 {
            latlon.extend_from_slice(&[lat, -180.0 + 2.0 * f64::from(s)]);
        }
        rings.push(181);
    }
    (latlon, rings)
}

/// Every layer the extension draws, by name.
fn layers() -> Vec<(&'static str, Lines)> {
    let mut layers: Vec<_> = LAYERS
        .iter()
        .map(|&(name, json)| (name, vector_layer(json)))
        .collect();
    layers.push(("graticule", graticule()));
    layers
}

/// The GFS field, decoded.
fn gfs() -> Field {
    let session = Session::open(GFS.to_vec()).expect("the fixture opens");
    session
        .decode(0, &DecodeOptions::default())
        .expect("the fixture decodes")
}

/// The field's values, `None` where masked.
fn values(field: &Field) -> Vec<Option<f64>> {
    (0..field.values.len())
        .map(|k| (field.mask[k] == 1).then(|| field.values.get(k)).flatten())
        .collect()
}

/// The disc views checked: the globe from the stations, from the equator
/// (its poles on the rim) and from a pole, and both polar aspects. Each with
/// the point it faces, whose hemisphere is what the disc shows: the center of
/// the globe, or the pole of the polar view, whose rim is the equator.
fn disc_views() -> Vec<(String, RenderOptions, (f64, f64))> {
    let ortho = RenderOptions::new(Projection::Orthographic, Resampling::Nearest);
    let polar = RenderOptions::new(Projection::PolarStereographic, Resampling::Nearest);
    vec![
        (
            "orthographic 40.3N 44.9E".into(),
            ortho.clone().with_center_lat(40.3).with_center_lon(44.9),
            (40.3, 44.9),
        ),
        (
            "orthographic atlantic".into(),
            ortho
                .clone()
                .with_projection_preset(ProjectionPreset::Atlantic),
            (0.0, 0.0),
        ),
        (
            "orthographic south_pole".into(),
            ortho.with_projection_preset(ProjectionPreset::SouthPole),
            (-90.0, 0.0),
        ),
        (
            "polar north".into(),
            polar
                .clone()
                .with_projection_preset(ProjectionPreset::North),
            (90.0, 0.0),
        ),
        (
            "polar south".into(),
            polar
                .with_projection_preset(ProjectionPreset::South)
                .with_center_lon(-60.0),
            (-90.0, 0.0),
        ),
    ]
}

/// A square disc picture's center and rim radius in drawn pixels: the disc
/// spans the outer pixels' middles, drawn half a pixel on.
fn disc(side: u32) -> ((f64, f64), f64) {
    let center = f64::from(side) / 2.0;
    ((center, center), f64::from(side - 1) / 2.0)
}

/// How far a drawn point may sit past the rim, or off it and still be on it.
const TOL: f64 = 1e-6;

/// How far inside the rim an end is checked: a run that stopped at its last
/// vertex before the rim ended up to a segment short of it, and every such
/// stop the old code made on these layers was within this of the rim.
const NEAR_RIM: f64 = 20.0;

/// The runs of a projection, as vertex lists.
fn runs(out: &ProjectedPolylines) -> Vec<&[[f64; 2]]> {
    let vertices = out.xy.as_chunks::<2>().0;
    let mut start = 0usize;
    out.seg_lengths
        .iter()
        .map(|&n| {
            let run = &vertices[start..start + n as usize];
            start += n as usize;
            run
        })
        .collect()
}

/// Where the lines' own ends are drawn, for those on the disc: each line's
/// first vertex and last, each projected as a one-segment line of its own.
/// A run may end there, short of the rim, because the line does.
fn own_ends(
    project: &dyn Fn(&[f64], &[u32]) -> ProjectedPolylines,
    lines: &Lines,
) -> Vec<[f64; 2]> {
    let (latlon, rings) = lines;
    let mut ends = Vec::new();
    let mut start = 0usize;
    for &n in rings {
        let n = n as usize;
        for k in [start, start + n - 1] {
            let point = [latlon[2 * k], latlon[2 * k + 1]];
            let out = project(&[point, point].concat(), &[2]);
            ends.extend(out.xy.as_chunks::<2>().0.first().copied());
        }
        start += n;
    }
    ends
}

/// No drawn point is past the rim, and every run that ends near it, other
/// than at its line's own end, ends on it. With `exempt` of `None` every
/// line is one segment, each end its own, and only the first holds. Returns
/// how many run ends are on the rim, so a caller can say the case reached it
/// at all.
fn assert_clipped_at_rim(
    what: &str,
    out: &ProjectedPolylines,
    side: u32,
    exempt: Option<&[[f64; 2]]>,
) -> usize {
    let ((cx, cy), radius) = disc(side);
    let from_center = |[x, y]: [f64; 2]| (x - cx).hypot(y - cy);
    for &p in out.xy.as_chunks::<2>().0 {
        let d = from_center(p);
        assert!(
            d <= radius + TOL,
            "{what}: {p:?} is drawn {} px past the rim",
            d - radius
        );
    }
    let mut on_rim = 0;
    for run in runs(out) {
        for end in [run[0], run[run.len() - 1]] {
            let short = radius - from_center(end);
            if short <= TOL {
                on_rim += 1;
                continue;
            }
            let Some(exempt) = exempt else {
                continue;
            };
            let own = exempt
                .iter()
                .any(|e| (e[0] - end[0]).abs() < TOL && (e[1] - end[1]).abs() < TOL);
            assert!(
                own || short > NEAR_RIM,
                "{what}: a run ends at {end:?}, {short} px inside the rim"
            );
        }
    }
    on_rim
}

#[test]
fn every_layer_on_a_disc_is_drawn_to_the_rim_and_not_past_it() {
    // The Natural Earth layers and the graticule, through both host calls.
    let field = gfs();
    let source = field.source();
    let values = values(&field);
    let geometry = Arc::new((*source.geometry.as_ref().expect("placed")).clone());
    let memo = WarpMemo::new();
    for (view, options, _) in disc_views() {
        let picture = project(&source, &values, &options).expect("the field renders");
        assert_eq!(picture.width, picture.height, "{view}: a disc is square");
        let side = picture.width;
        let project = |latlon: &[f64], rings: &[u32]| {
            let free = overlay_polylines(&source, &options, latlon, rings).expect("projects");
            let kept = memo
                .overlay_polylines(&geometry, &source, &options, latlon, rings)
                .expect("projects");
            assert_eq!(kept, free, "{view}: WarpMemo and render disagree");
            free
        };
        for (layer, lines) in layers() {
            let what = format!("{view} {layer}");
            let out = project(&lines.0, &lines.1);
            assert!(!out.seg_lengths.is_empty(), "{what}: the layer draws");
            let exempt = own_ends(&project, &lines);
            let reached = assert_clipped_at_rim(&what, &out, side, Some(&exempt));
            if matches!(layer, "coastline" | "graticule") {
                assert!(reached > 0, "{what}: no run reaches the rim");
            }
        }
    }
}

/// How close a run's end must be to the exact crossing. The globe counts a
/// point up to `1e-9` past the horizon (in the cosine of its distance from
/// the center) as on it, which on a segment that grazes the rim moves the
/// crossing by about `1e-6` px. Halving the segment 32 times leaves it under
/// `1e-8` px out; 12 times, `1e-3` px on these segments.
const CROSSING_TOL: f64 = 1e-4;

/// A point's unit vector.
fn unit(lat: f64, lon: f64) -> [f64; 3] {
    let (p, l) = (lat.to_radians(), lon.to_radians());
    [p.cos() * l.cos(), p.cos() * l.sin(), p.sin()]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Where the great circle from `inside` to `outside` crosses the rim of the
/// hemisphere facing `facing`, as `(lat, lon)`, a billionth of the segment
/// inside it so the map still places it. Along `normalize(a (1 - t) + b t)`,
/// the side of the rim is the sign of `a·f (1 - t) + b·f t`, which is linear in
/// `t`, so the crossing is exact rather than searched for.
fn rim_crossing(inside: [f64; 3], outside: [f64; 3], facing: [f64; 3]) -> (f64, f64) {
    let (di, d_o) = (dot(inside, facing), dot(outside, facing));
    let t = di / (di - d_o) * (1.0 - 1e-9);
    let m = [0, 1, 2].map(|k| inside[k] * (1.0 - t) + outside[k] * t);
    let norm = dot(m, m).sqrt();
    (
        (m[2] / norm).asin().to_degrees(),
        m[1].atan2(m[0]).to_degrees(),
    )
}

#[test]
fn contours_on_a_disc_are_drawn_to_the_rim_and_not_past_it() {
    // Each contour segment is a line of its own, one grid cell long, so
    // every run ends on a vertex of its own except where it crosses the rim.
    // One that crossed used to be dropped whole, leaving a gap of up to a
    // cell inside the rim. Now each segment that straddles the rim gives
    // a run that ends where the segment's great circle crosses it.
    //
    // The segments are the ones `Session::contours_lonlat` traces, the same
    // levels and lines `contour_polylines` projects (a segment it cuts on the
    // ±180° meridian comes back as two, of which at most one straddles the
    // rim). Each crossing is worked out here exactly and placed on its own.
    let session = Session::open(REDUCED_GAUSSIAN.to_vec()).expect("the fixture opens");
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("the fixture decodes");
    let source = field.source();
    let values = values(&field);
    let geometry = Arc::new((*source.geometry.as_ref().expect("placed")).clone());
    let isolines = session
        .contours_lonlat(&field, &[], &ContourOptions::default())
        .expect("contours");
    let mut crossed = Vec::new();
    for (view, options, (lat0, lon0)) in disc_views() {
        let what = format!("{view} contours");
        let picture = project(&source, &values, &options).expect("the field renders");
        let out = contour_polylines(&source, &values, &options, None).expect("contours");
        let kept = WarpMemo::new()
            .contour_polylines(&geometry, &source, &values, &options, None)
            .expect("contours");
        assert_eq!(kept, out, "{view}: WarpMemo and render disagree");
        assert!(!out.seg_lengths.is_empty(), "{what}: contours draw");
        assert_clipped_at_rim(&what, &out, picture.width, None);

        let ends: Vec<[f64; 2]> = runs(&out)
            .iter()
            .flat_map(|run| [run[0], run[run.len() - 1]])
            .collect();
        let facing = unit(lat0, lon0);
        let mut straddles = 0;
        for &[lon_a, lat_a, lon_b, lat_b] in isolines.iter().flat_map(|l| &l.segments) {
            let (a, b) = (unit(lat_a, lon_a), unit(lat_b, lon_b));
            let (da, db) = (dot(a, facing), dot(b, facing));
            // An end on the rim itself, as a vertex on the equator row is on
            // the polar rim, is not a crossing.
            if da.abs() < 1e-9 || db.abs() < 1e-9 || (da > 0.0) == (db > 0.0) {
                continue;
            }
            let (inside, outside) = if da > 0.0 { (a, b) } else { (b, a) };
            let (lat, lon) = rim_crossing(inside, outside, facing);
            let at = overlay_polylines(&source, &options, &[lat, lon, lat, lon], &[2])
                .expect("projects");
            let want = [at.xy[0], at.xy[1]];
            assert!(
                ends.iter()
                    .any(|e| (e[0] - want[0]).hypot(e[1] - want[1]) < CROSSING_TOL),
                "{what}: the segment {lat_a},{lon_a} to {lat_b},{lon_b} crosses the rim at \
                 {want:?}, and no run ends there (nearest {:?})",
                ends.iter()
                    .map(|e| (e[0] - want[0]).hypot(e[1] - want[1]))
                    .fold(f64::INFINITY, f64::min)
            );
            straddles += 1;
        }
        crossed.push((view, straddles));
    }
    // From 0°N 0°E the rim is the ±90° meridians, where every row of this
    // grid has a column, so contour vertices sit on the rim and no segment
    // straddles it. Each other view has crossings.
    for (view, straddles) in crossed {
        assert_eq!(
            straddles == 0,
            view == "orthographic atlantic",
            "{view}: {straddles} contour segments cross the rim"
        );
    }
}

/// `synop_compressed.bufr`'s station positions, from eccodes' reading.
fn synop_stations() -> (Vec<f64>, Vec<f64>) {
    let doc: serde_json::Value = serde_json::from_str(SYNOP_VALUES).expect("JSON");
    let (mut lat, mut lon) = (Vec::new(), Vec::new());
    for message in doc["messages"].as_array().expect("messages") {
        for subset in message["subsets"].as_array().expect("subsets") {
            let first = |code: i64| {
                subset
                    .as_array()
                    .expect("a subset is a list")
                    .iter()
                    .find(|e| e[0].as_i64() == Some(code))
                    .and_then(|e| e[1].as_f64())
                    .expect("a position")
            };
            lat.push(first(5001));
            lon.push(first(6001));
        }
    }
    (lat, lon)
}

#[test]
fn the_station_maps_layers_are_drawn_to_the_rim_and_not_past_it() {
    // The case from the manual pass: synop_compressed's station map on the
    // globe, which centers itself on the stations. Brazil's eastern tip and
    // northern Australia are a degree or two inside the horizon there, and
    // on the old code each of their runs stopped short of it.
    let (lat, lon) = synop_stations();
    assert_eq!(lat.len(), 13, "the fixture's stations");
    let ortho = RenderOptions::new(Projection::Orthographic, Resampling::Nearest);
    let polar = RenderOptions::new(Projection::PolarStereographic, Resampling::Nearest);
    for (view, options) in [("orthographic", ortho), ("polar_stereographic", polar)] {
        let map = fieldglass::render::points_map(&lat, &lon, &vec![Some(1.0); lat.len()], &options)
            .expect("the stations are drawn");
        assert_eq!(map.width(), map.height(), "{view}: a disc is square");
        let project = |latlon: &[f64], rings: &[u32]| {
            points_overlay(&lat, &lon, &options, latlon, rings).expect("projects")
        };
        for (layer, lines) in layers() {
            let what = format!("stations {view} {layer}");
            let out = project(&lines.0, &lines.1);
            let exempt = own_ends(&project, &lines);
            let reached = assert_clipped_at_rim(&what, &out, map.width(), Some(&exempt));
            if matches!(layer, "coastline" | "graticule") {
                assert!(reached > 0, "{what}: no run reaches the rim");
            }
        }
    }
}
