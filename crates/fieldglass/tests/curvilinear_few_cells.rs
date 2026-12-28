//! A curvilinear grid whose latitude masks some cells is drawn over the
//! extent of the cells that keep a position, and that window always encloses
//! an area (#2614).
//!
//! Each case is a classic netCDF file written here: a float `v(y, x)` on 2-D
//! float `lat` and `lon`, with an in-type `_FillValue` on `lat` masking the
//! cells a case names. It is opened through `Session`, decoded with
//! `decode_slice`, and drawn with `render::project`, which the Node addon
//! calls, and `Session::warp`, which the browser module calls.
//!
//! Two things went wrong before. A grid on two meridians reported every
//! meridian as its extent, so the 2 × 2 grid at 20°E and 21°E with one cell
//! masked was drawn over a band round the globe one degree tall. (The whole
//! grid escaped on master only by rounding: its longitudes are read back
//! from unit vectors, one of them an ulp off, and that split one meridian in
//! two. A split under 1e-9° is now one meridian.) And cells left on one meridian or one parallel have no extent across it,
//! so the window enclosed no area: the box targets took their raster from
//! `ni × nj`, a 720 × 720 square, and drew every pixel of it from the one
//! line of cells, while `Session::warp` refused the field. Such a window is
//! now widened to a square of its longer side, as a list of cells' window is
//! (#2083), and the window a draw reports is the widened one. A span under
//! 1e-9° counts as none, as cells on one meridian can come back an ulp
//! apart. A single cell with a position is found within about 0.7° of it,
//! the corners of its 1° square, so a world map no longer draws it over the
//! whole globe.

#![cfg(all(feature = "netcdf", feature = "render"))]

use fieldglass::{DecodeOptions, Field, Projection, RenderOptions, Resampling, Selection, Session};

/// The latitude fill value, a float as the variable is.
const FILL: f32 = -999.0;

/// The 2 × 2 grid of the issue: latitudes 37.5 to 36 down the cells, and the
/// columns at 20°E and 21°E.
const SLANTED: [f32; 4] = [37.5, 37.0, 36.5, 36.0];
const TWO_MERIDIANS: [f32; 4] = [20.0, 21.0, 20.0, 21.0];

/// A grid whose rows lie on the parallels 36°N and 37°N, and whose columns
/// are at 20°E and 22°E.
const ROWS_ON_PARALLELS: [f32; 4] = [36.0, 36.0, 37.0, 37.0];
const TWO_DEGREES_APART: [f32; 4] = [20.0, 22.0, 20.0, 22.0];

fn be32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

/// A netCDF name or character value: its length, its bytes, padded to 4.
fn padded(out: &mut Vec<u8>, bytes: &[u8]) {
    be32(out, bytes.len() as u32);
    out.extend_from_slice(bytes);
    out.resize(out.len().next_multiple_of(4), 0);
}

const NC_CHAR: u32 = 2;
const NC_FLOAT: u32 = 5;
const NC_DIMENSION: u32 = 0x0A;
const NC_VARIABLE: u32 = 0x0B;
const NC_ATTRIBUTE: u32 = 0x0C;

enum Attr<'a> {
    Text(&'a str, &'a str),
    Float(&'a str, f32),
}

/// A classic (CDF-1) file of three float variables on `(y, x)`, 2 × 2: `lat`,
/// with `lats` and a `_FillValue` of [`FILL`], `lon` with `lons`, and `v`,
/// whose `coordinates` names them.
fn classic(lats: [f32; 4], lons: [f32; 4]) -> Vec<u8> {
    let vars: [(&str, Vec<Attr<'_>>, [f32; 4]); 3] = [
        (
            "lat",
            vec![
                Attr::Text("units", "degrees_north"),
                Attr::Float("_FillValue", FILL),
            ],
            lats,
        ),
        ("lon", vec![Attr::Text("units", "degrees_east")], lons),
        (
            "v",
            vec![Attr::Text("coordinates", "lat lon")],
            [1.0, 2.0, 3.0, 4.0],
        ),
    ];
    let header = |begins: &[u32]| {
        let mut h = b"CDF\x01".to_vec();
        be32(&mut h, 0); // numrecs
        be32(&mut h, NC_DIMENSION);
        be32(&mut h, 2);
        for dim in ["y", "x"] {
            padded(&mut h, dim.as_bytes());
            be32(&mut h, 2);
        }
        h.extend_from_slice(&[0; 8]); // no global attributes
        be32(&mut h, NC_VARIABLE);
        be32(&mut h, vars.len() as u32);
        for ((name, attrs, _), begin) in vars.iter().zip(begins) {
            padded(&mut h, name.as_bytes());
            be32(&mut h, 2);
            be32(&mut h, 0);
            be32(&mut h, 1);
            be32(&mut h, NC_ATTRIBUTE);
            be32(&mut h, attrs.len() as u32);
            for attr in attrs {
                match attr {
                    Attr::Text(name, text) => {
                        padded(&mut h, name.as_bytes());
                        be32(&mut h, NC_CHAR);
                        padded(&mut h, text.as_bytes());
                    }
                    Attr::Float(name, value) => {
                        padded(&mut h, name.as_bytes());
                        be32(&mut h, NC_FLOAT);
                        be32(&mut h, 1);
                        h.extend_from_slice(&value.to_be_bytes());
                    }
                }
            }
            be32(&mut h, NC_FLOAT);
            be32(&mut h, 16); // vsize
            be32(&mut h, *begin);
        }
        h
    };
    let start = header(&[0; 3]).len() as u32;
    let mut file = header(&[start, start + 16, start + 32]);
    for (_, _, values) in &vars {
        for value in values {
            file.extend_from_slice(&value.to_be_bytes());
        }
    }
    file
}

/// `lats` with the cells `masked` (row-major) set to the fill value.
fn masking(mut lats: [f32; 4], masked: &[usize]) -> [f32; 4] {
    for &k in masked {
        lats[k] = FILL;
    }
    lats
}

fn decode(lats: [f32; 4], lons: [f32; 4]) -> Field {
    let session = Session::open(classic(lats, lons)).expect("the file opens");
    let v = session
        .variables()
        .into_iter()
        .find(|v| v.name == "v")
        .expect("v is listed");
    let field = session
        .decode_slice(v.index, 0, 1, &Selection::new(), &DecodeOptions::default())
        .expect("v decodes");
    assert_eq!(field.georef.label, "curvilinear", "{:?}", field.georef);
    field
}

/// The equirectangular nearest draw: `(width, height)`, the window it
/// reports and its opaque pixel count.
fn draw(field: &Field) -> ((u32, u32), [f64; 4], usize) {
    let (dims, window, opaque) = draw_on(field, Projection::Equirectangular);
    (
        dims,
        window.expect("a box target reports its window"),
        opaque,
    )
}

/// A nearest draw on `projection`: `(width, height)`, the window it reports,
/// if any, and its opaque pixel count.
fn draw_on(field: &Field, projection: Projection) -> ((u32, u32), Option<[f64; 4]>, usize) {
    let cells: Vec<Option<f64>> = (0..field.mask.len())
        .map(|k| (field.mask[k] == 1).then(|| field.values.get(k)).flatten())
        .collect();
    let options = RenderOptions::new(projection, Resampling::Nearest);
    let drawn = fieldglass::render::project(&field.source(), &cells, &options).expect("draws");
    let opaque = drawn.mask.iter().filter(|&&m| m == 1).count();
    ((drawn.width, drawn.height), drawn.bounds, opaque)
}

fn assert_window(label: &str, got: [f64; 4], want: [f64; 4]) {
    assert!(
        got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-4),
        "{label}: window {got:?}, want {want:?}"
    );
}

/// The window `Session::warp` draws over, which is the browser module's.
/// It reads only the field, so any session draws it.
fn warp_window(field: &Field) -> [f64; 4] {
    let mut options = fieldglass::WarpOptions::default();
    options.resampling = Resampling::Nearest;
    let session = Session::open(classic(SLANTED, TWO_MERIDIANS)).expect("opens");
    session.warp(field, &options).expect("warps").bounds
}

#[test]
fn a_grid_on_two_meridians_is_drawn_over_its_own_arc() {
    // Master drew the masked one over -180 to 180: 720 × 360, a band one
    // degree tall, and 4,309 pixels.
    for (label, masked, want) in [
        ("whole", &[][..], [36.0, 37.5, 20.0, 21.0]),
        ("one cell masked", &[0][..], [36.0, 37.0, 20.0, 21.0]),
    ] {
        let field = decode(masking(SLANTED, masked), TWO_MERIDIANS);
        assert_window(label, field.georef.bounds_lonlat.expect("an extent"), want);
        let (dims, window, _) = draw(&field);
        assert_window(label, window, want);
        assert_window(label, warp_window(&field), want);
        // The masked case's window is square, and so is its raster, as the
        // napi golden's `#c` row records it. (The whole grid's 1:1.5 window
        // is drawn 360 × 720, the box targets rounding its aspect at the
        // grid's own 2 × 2 before scaling it up; that is not pinned here.)
        if !masked.is_empty() {
            assert_eq!(dims, (720, 720), "{label}");
        }
    }
}

#[test]
fn two_cells_on_a_row_or_a_diagonal_draw_over_their_own_extent() {
    // Already right on master, kept as the guard: the two cells' extent is a
    // 2:1 window, drawn 720 × 360, and every pixel of it is nearer one of
    // the two cells than the cells' own spacing.
    for (label, masked, want) in [
        ("row", [0, 1], [36.0, 36.5, 20.0, 21.0]),
        ("diagonal", [0, 3], [36.5, 37.0, 20.0, 21.0]),
    ] {
        let field = decode(masking(SLANTED, &masked), TWO_MERIDIANS);
        let (dims, window, opaque) = draw(&field);
        assert_window(label, window, want);
        assert_eq!(dims, (720, 360), "{label}");
        assert_eq!(opaque, 720 * 360, "{label}");
        assert_window(label, warp_window(&field), want);
    }
}

#[test]
fn cells_left_on_one_meridian_are_drawn_over_a_square_around_them() {
    // Cells 0 and 2 masked leave 37°N and 36°N on 21°E. Master drew them
    // over a window from 21°E to 21°E, at the 720 × 720 its 2 × 2 shape
    // gives, and `Session::warp` refused them.
    let field = decode(masking(SLANTED, &[0, 2]), TWO_MERIDIANS);
    let (dims, window, opaque) = draw(&field);
    let want = [36.0, 37.0, 20.5, 21.5];
    assert_window("column", window, want);
    assert_eq!(dims, (720, 720), "a square window");
    assert!(opaque > 0, "the two cells are drawn");
    assert_window("column", warp_window(&field), want);
}

#[test]
fn cells_left_on_one_parallel_are_drawn_over_a_square_around_them() {
    // Row 0 masked leaves 37°N at 20°E and 22°E. Master drew them over a
    // window from 37°N to 37°N, at 720 × 720, every pixel from the one row.
    let field = decode(masking(ROWS_ON_PARALLELS, &[0, 1]), TWO_DEGREES_APART);
    let (dims, window, _) = draw(&field);
    let want = [36.0, 38.0, 20.0, 22.0];
    assert_window("row", window, want);
    assert_eq!(dims, (720, 720), "a square window");
    assert_window("row", warp_window(&field), want);
    // The control: the whole grid is drawn over its own 2:1 extent.
    let whole = decode(ROWS_ON_PARALLELS, TWO_DEGREES_APART);
    let (dims, window, _) = draw(&whole);
    assert_window("whole", window, [36.0, 37.0, 20.0, 22.0]);
    assert_eq!(dims, (720, 360));
}

#[test]
fn a_single_cell_with_a_position_is_drawn_over_a_degree_around_it() {
    let field = decode(masking(ROWS_ON_PARALLELS, &[0, 1, 2]), TWO_DEGREES_APART);
    let (dims, window, opaque) = draw(&field);
    let want = [36.5, 37.5, 21.5, 22.5];
    assert_window("one cell", window, want);
    assert_eq!(dims, (720, 720));
    assert!(opaque > 0, "the cell is drawn");
    assert_window("one cell", warp_window(&field), want);
}

/// Cells on one meridian whose longitude `atan2` reads back with a one-ulp
/// span are widened as if the span were none (#2614). At 1.3884242°E the
/// window came back [36.5, 37.5, 1.3884241580963135, 1.3884241580963137]
/// and was drawn 360 × 720, every pixel from the one meridian.
#[test]
fn cells_on_a_meridian_that_rounds_are_drawn_over_a_square_around_them() {
    for lon in [1.388_424_2_f32, 2.850_424] {
        let lons = [lon; 4];
        let field = decode(masking(SLANTED, &[1, 3]), lons);
        let (dims, window, _) = draw(&field);
        let lon = f64::from(lon);
        let want = [36.5, 37.5, lon - 0.5, lon + 0.5];
        assert_window("rounded meridian", window, want);
        assert_eq!(dims, (720, 720), "{lon}");
        assert_window("rounded meridian", warp_window(&field), want);
    }
    // Every longitude a float holds in steps across the turn: `Session::warp`
    // draws each one over a 1° wide window. Its default raster is the
    // grid's own 2 × 2, so the sweep is cheap.
    for k in 0..1440 {
        let lon = -180.0 + 0.25 * k as f32 + 0.000_123_4;
        let field = decode(masking(SLANTED, &[1, 3]), [lon; 4]);
        let [_, _, lon_min, lon_max] = warp_window(&field);
        assert!(
            (lon_max - lon_min - 1.0).abs() < 1e-6,
            "{lon}: {lon_min}..{lon_max}"
        );
    }
}

/// Cells on one parallel either side of the antimeridian are drawn over a
/// square across it, on every box target and through `Session::warp`.
/// Master's window there enclosed no area, which Web Mercator and
/// `Session::warp` refused.
#[test]
fn a_row_across_the_antimeridian_is_drawn_over_a_square_across_it() {
    let field = decode(
        masking([36.0, 36.0, 37.0, 37.0], &[2, 3]),
        [179.5, -179.5, 179.5, -179.5],
    );
    let want = [35.5, 36.5, -180.5, -179.5];
    let (dims, window, opaque) = draw(&field);
    assert_window("equirectangular", window, want);
    assert_eq!(dims, (720, 720));
    assert!(opaque > 0);
    let (_, mercator, opaque) = draw_on(&field, Projection::WebMercator);
    let mercator = mercator.expect("Web Mercator reports its window");
    assert_window(
        "web mercator",
        [want[0], want[1], mercator[2], mercator[3]],
        want,
    );
    assert!(opaque > 0, "Web Mercator draws the cells");
    assert_window("warp", warp_window(&field), want);
}

/// One positioned cell is drawn on a world map within about 0.7° of it, the
/// corners of the 1° square a lat/lon map draws it over (#2614). Its cutoff
/// was infinite, so Mollweide drew it over the whole disc (202,676 pixels)
/// and Robinson over the whole map (225,712).
#[test]
fn a_single_cell_is_drawn_near_it_on_a_world_map() {
    let field = decode(masking(ROWS_ON_PARALLELS, &[0, 1, 2]), TWO_DEGREES_APART);
    for projection in [Projection::Mollweide, Projection::Robinson] {
        let (dims, _, opaque) = draw_on(&field, projection);
        // A pixel of a 720-wide world map is about half a degree, so a disc
        // 1.4° across covers a handful of them.
        assert!(
            opaque > 0 && opaque < 40,
            "{projection:?} {dims:?}: {opaque} pixels"
        );
    }
    // The lat/lon map still fills the cell's square, corners included.
    let (_, _, opaque) = draw(&field);
    assert_eq!(opaque, 720 * 720);
}
