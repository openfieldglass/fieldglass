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
//! two. Two longitudes closer than a fiftieth of the grid's own nearest
//! spacing are now one meridian, #2630.) And cells left on one meridian or one parallel have
//! no extent across it,
//! so the window enclosed no area: the box targets took their raster from
//! `ni × nj`, a 720 × 720 square, and drew every pixel of it from the one
//! line of cells, while `Session::warp` refused the field. Such a window is
//! now widened to a square of its longer side, as a list of cells' window is
//! (#2083), and the window a draw reports is the widened one. A span under
//! a fiftieth of the grid's own nearest spacing, whatever its cutoff,
//! counts as none, so cells an `atan2` ulp or a float32 step off one
//! meridian are on it (#2630), while a grid whose cells really are that
//! close keeps its extent. Cells that nearly all share one position are
//! refused. A single cell with a position is found within about 0.7° of it,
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
        // napi golden's `#c` row records it. The whole grid's 1:1.5 window
        // is drawn 480 × 720: its aspect was rounded at the grid's own 2 × 2
        // before being scaled up, which drew it 360 × 720 (#2650).
        let want_dims = if masked.is_empty() {
            (480, 720)
        } else {
            (720, 720)
        };
        assert_eq!(dims, want_dims, "{label}");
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

/// `x` one float32 step up.
fn next_f32(x: f32) -> f32 {
    f32::from_bits(x.to_bits() + 1)
}

/// Cells on one meridian whose longitudes are a float32 step, or 1e-4°,
/// apart are widened as an exact column is (#2630). The window tolerance was
/// 1e-9° in absolute terms, which covers `atan2`'s rounding and not float32
/// storage: a column one float step wide came back as the window
/// [36, 37, 21.0, 21.0000019] and was drawn 360 × 720 with every pixel
/// opaque, which is #2614's stretched line.
#[test]
fn cells_on_a_meridian_a_float_step_apart_are_drawn_as_a_column() {
    let exact = decode(masking(SLANTED, &[0, 2]), TWO_MERIDIANS);
    let (exact_dims, exact_window, exact_opaque) = draw(&exact);
    for (label, east) in [
        ("a float32 step", next_f32(21.0)),
        ("1e-4°", 21.0001),
        ("1e-4° west", 20.9999),
    ] {
        let field = decode(masking(SLANTED, &[0, 2]), [20.0, 21.0, 20.0, east]);
        let center = (21.0 + f64::from(east)) / 2.0;
        let want = [36.0, 37.0, center - 0.5, center + 0.5];
        let (dims, window, opaque) = draw(&field);
        assert_window(label, window, want);
        assert_eq!(dims, exact_dims, "{label}");
        assert_eq!(opaque, exact_opaque, "{label}");
        assert_window(label, warp_window(&field), want);
        // The window is the geometry's own answer in core, so a host asking
        // `render_window` frames the draw it gets. The georef's bounds stay
        // where the data is.
        let framed = field.georef.geometry.render_window().expect("a window");
        assert_window(label, framed.to_array(), want);
        let [lat_min, lat_max, lon_min, lon_max] = field.georef.bounds_lonlat.expect("an extent");
        assert_eq!((lat_min, lat_max), (36.0, 37.0), "{label}");
        assert!(
            (lon_max - lon_min).abs() < 2e-4,
            "{label}: {lon_min}..{lon_max}"
        );
        // A world map does not read the window, and draws the column alike.
        let (_, _, world) = draw_on(&field, Projection::Mollweide);
        let (_, _, exact_world) = draw_on(&exact, Projection::Mollweide);
        assert!(world > 0, "{label}");
        assert!(
            world.abs_diff(exact_world) <= exact_world / 20,
            "{label}: {world} vs {exact_world}"
        );
    }
    assert_window("exact", exact_window, [36.0, 37.0, 20.5, 21.5]);
}

/// A row on a parallel a float32 step apart in latitude is widened as an
/// exact row is.
#[test]
fn cells_on_a_parallel_a_float_step_apart_are_drawn_as_a_row() {
    let lats = [FILL, FILL, 37.0, next_f32(37.0)];
    let field = decode(lats, TWO_DEGREES_APART);
    let (dims, window, _) = draw(&field);
    assert_window("row", window, [36.0, 38.0, 20.0, 22.0]);
    assert_eq!(dims, (720, 720));
    assert_window("row", warp_window(&field), [36.0, 38.0, 20.0, 22.0]);
}

/// Two cells 1° apart along a parallel and 0.001° apart across it are a row,
/// as the `cu` variable of `netcdf_nug_byte_classic.nc` places them: its
/// unsigned latitudes in steps of 0.001° leave 35.000°N at 20°E and
/// 35.001°N at 21°E. Master drew the window [35, 35.001, 20, 21] 720 × 360,
/// the 1,000:1 sliver stretched to 2:1 with every pixel opaque; the napi
/// golden's `#cu` row recorded that.
#[test]
fn two_cells_a_thousandth_of_their_spacing_off_a_parallel_are_a_row() {
    let field = decode([FILL, FILL, 35.0, 35.001], TWO_MERIDIANS);
    let want = [34.5005, 35.5005, 20.0, 21.0];
    let (dims, window, opaque) = draw(&field);
    assert_window("cu", window, want);
    assert_eq!((dims, opaque), ((720, 720), 720 * 720));
    assert_window("cu", warp_window(&field), want);
}

/// A 2 × 2 grid whose rows really are 1e-3° apart keeps its own extent: its
/// cells are that close, so the narrow window is the grid, not a line. It is
/// drawn in its window's shape, 720 × 1, and every pixel is answered: its
/// cutoff followed the 1e-3° rows, so a pixel between its columns found no
/// cell, and the 720 × 360 it was drawn at had 1,440 opaque pixels, 0.56%
/// (#2650).
#[test]
fn a_genuinely_narrow_grid_keeps_its_own_extent() {
    let field = decode([37.0, 37.0, 37.001, 37.001], [20.0, 21.0, 20.0, 21.0]);
    let (dims, window, opaque) = draw(&field);
    assert_window("narrow", window, [37.0, 37.001, 20.0, 21.0]);
    assert_eq!(dims, (720, 1), "the window's shape");
    assert_eq!(opaque, 720, "every pixel is answered");
    assert_window("narrow", warp_window(&field), [37.0, 37.001, 20.0, 21.0]);
    assert_eq!(
        warp_answered(&field),
        (4096, 4096),
        "every warp point is answered"
    );
}

/// The points a 64 × 64 `Session::warp` of `field` over its own window
/// answers, and how many it asks.
fn warp_answered(field: &Field) -> (usize, usize) {
    let mut options = fieldglass::WarpOptions::default();
    options.resampling = Resampling::Nearest;
    options.width = Some(64);
    options.height = Some(64);
    let session = Session::open(classic(SLANTED, TWO_MERIDIANS)).expect("opens");
    let warped = session.warp(field, &options).expect("warps");
    let answered = warped.mask.iter().filter(|&&m| m == 1).count();
    (answered, warped.mask.len())
}

/// A 2 × 2 grid whose rows are much closer than its columns, or its columns
/// than its rows, is drawn with no hole inside it, through both hosts'
/// paths (#2650). The cutoff followed the finer spacing, so a point halfway
/// between the coarser pair found no cell: with rows 0.1° apart under
/// columns 1° apart at 37°N, the draw left most of its window empty.
#[test]
fn a_grid_of_any_aspect_is_drawn_with_no_hole() {
    for apart in [1.0f32, 0.25, 0.1, 0.01] {
        for (label, lats, lons) in [
            (
                "rows close",
                [37.0, 37.0, 37.0 + apart, 37.0 + apart],
                [20.0, 21.0, 20.0, 21.0],
            ),
            (
                "columns close",
                [37.0, 37.0, 38.0, 38.0],
                [20.0, 20.0 + apart, 20.0, 20.0 + apart],
            ),
        ] {
            let field = decode(lats, lons);
            let ((w, h), _, opaque) = draw(&field);
            assert_eq!(
                opaque,
                (w * h) as usize,
                "{label} {apart}°: {opaque} of {w} × {h}"
            );
            let (answered, points) = warp_answered(&field);
            assert_eq!(answered, points, "{label} {apart}°, warp");
        }
    }
}

/// Two cells with a position at the same place measure no spacing, so a
/// nearest-cell lookup over them finds a cell only at that exact point, and
/// the draw was a 720 × 720 raster with no opaque pixel, saying nothing
/// (#2630). It is refused with the reason, through both hosts' paths, and
/// with bounds named too.
#[test]
fn cells_that_share_one_position_are_refused_with_a_reason() {
    let field = decode([37.0, 37.0, FILL, FILL], [21.0, 21.0, 20.0, 20.0]);
    let cells: Vec<Option<f64>> = (0..field.mask.len())
        .map(|k| (field.mask[k] == 1).then(|| field.values.get(k)).flatten())
        .collect();
    for projection in [
        Projection::Equirectangular,
        Projection::WebMercator,
        Projection::Mollweide,
    ] {
        let options = RenderOptions::new(projection, Resampling::Nearest);
        let refused = fieldglass::render::project(&field.source(), &cells, &options)
            .expect_err("cells at one place are refused");
        assert!(
            refused.to_string().contains("share their position"),
            "{projection:?}: {refused}"
        );
    }
    let session = Session::open(classic(SLANTED, TWO_MERIDIANS)).expect("opens");
    for bounds in [None, Some([36.0, 38.0, 20.0, 22.0])] {
        let mut options = fieldglass::WarpOptions::default();
        options.bounds = bounds;
        let refused = session.warp(&field, &options).expect_err("refused");
        assert!(
            refused.to_string().contains("share their position"),
            "{refused}"
        );
    }
    // One of the two alone is drawn over its square, as a single cell is.
    let one = decode([37.0, FILL, FILL, FILL], [21.0, 21.0, 20.0, 20.0]);
    let (_, window, opaque) = draw(&one);
    assert_window("one cell", window, [36.5, 37.5, 20.5, 21.5]);
    assert_eq!(opaque, 720 * 720);
}
