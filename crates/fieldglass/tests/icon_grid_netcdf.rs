//! An ICON grid NetCDF file as the coordinates of a §3.101 field (#1988,
//! ADR-0019 D1, D3).
//!
//! No MPI-M grid file is committed until its license is confirmed (D10), so
//! these run on a synthetic grid of 400 cells in the layout of the real ones
//! (`tools/build_icon_grid_netcdf_fixtures.py`, provenance in
//! `tests/fixtures/NOTICE.md`): a field on it, its CLAT and CLON packed at
//! 16 bits as DWD packs them, and the grid file with `clat` and `clon` in
//! radians beside vertices that must never be read. The last test checks the
//! real ICON-D2 grid file when one is on disk.

#![cfg(all(feature = "grib2", feature = "netcdf"))]

use std::borrow::Cow;
use std::sync::Arc;

use fieldglass::{DecodeOptions, GridGeometry, Placement, Session};
use fieldglass_core::FieldglassError;
use fieldglass_core::bytes::{ByteRange, ByteSource, SourceIdentity};
use fieldglass_core::testing::Recording;

const F: &str = "tests/fixtures/";
const CELLS: u32 = 400;

fn read(name: &str) -> Vec<u8> {
    let path = format!("{F}{name}");
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn field() -> Session {
    Session::open(read("icon_synthetic_t.grib2")).expect("the field opens")
}

fn grid_file() -> Vec<u8> {
    read("icon_synthetic_grid.nc")
}

/// The `(lat, lon)` of each cell of message 0's placed grid, in degrees.
fn centers(session: &Session) -> Vec<(f64, f64)> {
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("decodes");
    assert_eq!(field.georef.placement, Placement::Placed);
    let GridGeometry::Lookup(index) = &field.georef.geometry else {
        panic!("a placed ICON field is a lookup, not {}", field.georef.kind);
    };
    assert_eq!(index.dims(), (CELLS, 1), "one row of cells (#1986)");
    (0..CELLS)
        .map(|k| index.center(k, 0).expect("every cell has a center"))
        .collect()
}

/// A source the recording is shared out of, since `attach_grid_source` takes
/// its source by value and the test reads the recording afterwards.
struct Shared(Arc<Recording<Vec<u8>>>);

impl ByteSource for Shared {
    fn size(&self) -> u64 {
        self.0.size()
    }
    fn identity(&self) -> Option<SourceIdentity> {
        self.0.identity()
    }
    fn prefetch(&self, ranges: &[ByteRange]) -> Result<(), FieldglassError> {
        self.0.prefetch(ranges)
    }
    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
        self.0.read(range).map(|b| Cow::Owned(b.into_owned()))
    }
}

/// Where the grid file's header ends and each variable's values lie, from
/// its classic header.
struct Layout {
    header_end: u64,
    variables: Vec<(String, std::ops::Range<u64>)>,
}

fn layout(bytes: &[u8]) -> Layout {
    let reader = fieldglass_netcdf::NetcdfReader::from_bytes(bytes.to_vec()).expect("parses");
    let fieldglass_netcdf::NetcdfBacking::Classic(header) = reader.backing() else {
        panic!("the grid file is CDF-2, as the real ones are");
    };
    let variables: Vec<(String, std::ops::Range<u64>)> = header
        .variables
        .iter()
        .map(|v| (v.name.clone(), v.begin..v.begin + v.vsize))
        .collect();
    let header_end = variables.iter().map(|(_, r)| r.start).min().expect("vars");
    Layout {
        header_end,
        variables,
    }
}

/// The variables a read of `range` touches.
fn touched<'a>(layout: &'a Layout, range: &ByteRange) -> Vec<&'a str> {
    let (start, end) = (range.start, range.start + range.len);
    layout
        .variables
        .iter()
        .filter(|(_, r)| start < r.end && r.start < end)
        .map(|(name, _)| name.as_str())
        .collect()
}

/// The acceptance of #1988: a field placed by the grid file has its cells
/// where DWD's CLAT and CLON put them, to within the 16-bit packing those
/// store. The grid file is exact, and the CLAT and CLON step is the spread
/// of each over 2^16 - 1 at most (eccodes 2.34.1 `grib_ls -p min,max`:
/// latitudes 43.0187 to 57.9812, longitudes -4 to 19.9717).
#[test]
fn a_grid_file_places_the_cells_where_their_clat_and_clon_do() {
    let mut by_file = field();
    assert_eq!(
        by_file.message(0).expect("lists").placement,
        Placement::GridUnresolved
    );
    by_file
        .attach_grid(grid_file())
        .expect("the grid file attaches");
    let info = by_file.message(0).expect("lists");
    assert_eq!(info.placement, Placement::Placed);
    assert!(info.reprojectable);

    let mut by_messages = field();
    by_messages
        .attach_grid(read("icon_synthetic_clat_clon.grib2"))
        .expect("CLAT and CLON attach");

    let (exact, packed) = (centers(&by_file), centers(&by_messages));
    let lat_step = (57.9812 - 43.0187) / 65535.0;
    let lon_step = (19.9717 + 4.0) / 65535.0;
    let mut worst = (0.0f64, 0.0f64);
    for (k, ((lat, lon), (plat, plon))) in exact.iter().zip(&packed).enumerate() {
        let (dlat, dlon) = ((lat - plat).abs(), (lon - plon).abs());
        assert!(dlat <= lat_step, "cell {k}: latitude {lat} vs CLAT {plat}");
        assert!(dlon <= lon_step, "cell {k}: longitude {lon} vs CLON {plon}");
        worst = (worst.0.max(dlat), worst.1.max(dlon));
    }
    // The grid file's values are not the packed ones: a read of the wrong
    // variable, or a missed radian conversion, could not pass the bound
    // above, and a grid file that were only CLAT and CLON again would not
    // differ at all.
    assert!(worst.0 > 0.0 && worst.1 > 0.0, "{worst:?}");

    // The cells are the grid file's own: the first, in radians in the file
    // (`clat[0]` = 43.01875°, `clon[0]` = -4°).
    assert!((exact[0].0 - (43.0 + 15.0 * 0.5 / 400.0)).abs() < 1e-9);
    assert!((exact[0].1 + 4.0).abs() < 1e-9);
}

/// D1: only `clat` and `clon` are read, by range, never the whole file. The
/// header, then each of the two variables; never `cell_area` before them or
/// the vertices after them.
#[test]
fn a_grid_file_is_read_for_its_header_and_its_two_centers_only() {
    let bytes = grid_file();
    let layout = layout(&bytes);
    let recording = Arc::new(Recording::new(bytes.clone()));
    let mut session = field();
    session
        .attach_grid_source(Shared(Arc::clone(&recording)))
        .expect("attaches from a source");
    assert_eq!(
        session.message(0).expect("lists").placement,
        Placement::Placed
    );

    let mut read_vars = std::collections::BTreeSet::new();
    let mut total = 0;
    for range in &recording.reads() {
        total += range.len;
        let vars = touched(&layout, range);
        assert!(
            vars.iter()
                .all(|v| ["clat", "clon", "cell_area"].contains(v)),
            "{range:?} reads {vars:?}"
        );
        read_vars.extend(vars);
    }
    assert!(
        read_vars.contains("clat") && read_vars.contains("clon"),
        "both centers are read: {read_vars:?}"
    );
    let centers = u64::from(CELLS) * 8 * 2;
    assert!(
        total <= header_budget(&layout) + centers,
        "{total} bytes read of {}: header {} and centers {centers}: {:?}",
        bytes.len(),
        layout.header_end,
        recording.reads()
    );
    // Each center in one read, of exactly its values.
    for var in ["clat", "clon"] {
        let r = &layout
            .variables
            .iter()
            .find(|(n, _)| n == var)
            .expect(var)
            .1;
        let want = ByteRange {
            start: r.start,
            len: r.end - r.start,
        };
        assert!(recording.reads().contains(&want), "{var} read as {want:?}");
    }
}

/// What opening a classic file reads: its header states no length, so the
/// reader walks it in windows that double from 64 bytes (`FileCursor`),
/// under twice the power of two above its length in all, and the last may
/// run into the first variable's values (here `cell_area`, which is there
/// for that). Plus the eight bytes the format is detected from.
fn header_budget(layout: &Layout) -> u64 {
    2 * layout.header_end.next_power_of_two() + 8
}

/// D3: a grid file whose header matches no field is refused from the header,
/// before a value is read, naming what differs.
#[test]
fn a_grid_file_for_another_grid_is_refused_from_its_header() {
    for (name, differs) in [
        ("icon_synthetic_grid_other_uuid.nc", "uuidOfHGrid"),
        ("icon_synthetic_grid_other_count.nc", "numberOfDataPoints"),
    ] {
        let bytes = read(name);
        let layout = layout(&bytes);
        let recording = Arc::new(Recording::new(bytes));
        let mut session = field();
        let err = session
            .attach_grid_source(Shared(Arc::clone(&recording)))
            .expect_err(name);
        assert_eq!(err.code(), "invalid_option", "{name}: {}", err.message());
        assert!(
            err.message().contains(differs),
            "{name}: names what differs: {}",
            err.message()
        );
        let mut total = 0;
        for range in recording.reads() {
            total += range.len;
            let vars = touched(&layout, &range);
            assert!(
                vars.iter().all(|v| *v == "cell_area"),
                "{name}: {range:?} reads {vars:?}"
            );
        }
        assert!(
            total <= header_budget(&layout),
            "{name}: {total} bytes read"
        );
        assert_still_unresolved(&mut session);
    }
}

/// A refused attach keeps nothing: the field is still unresolved, and the
/// right grid file still attaches afterwards.
fn assert_still_unresolved(session: &mut Session) {
    assert_eq!(
        session.message(0).expect("lists").placement,
        Placement::GridUnresolved
    );
    session
        .attach_grid(grid_file())
        .expect("the right grid file still attaches");
    assert_eq!(
        session.message(0).expect("lists").placement,
        Placement::Placed
    );
}

#[test]
fn a_netcdf_file_that_is_no_grid_file_is_refused() {
    for (name, code, says) in [
        ("icon_synthetic_grid_no_clon.nc", "invalid_option", "`clon`"),
        ("icon_synthetic_grid_ecmwf.nc", "unsupported", "center 98"),
        // A NetCDF file that is no grid file at all.
        (
            "../fieldglass-netcdf/tests/fixtures/ersst_v5_187001_cdf1.nc",
            "invalid_option",
            "`uuidOfHGrid`",
        ),
    ] {
        let bytes = if name.starts_with("../") {
            std::fs::read(name).expect(name)
        } else {
            read(name)
        };
        let mut session = field();
        let err = session.attach_grid(bytes).expect_err(name);
        assert_eq!(err.code(), code, "{name}: {}", err.message());
        assert!(err.message().contains(says), "{name}: {}", err.message());
        assert_still_unresolved(&mut session);
    }
}

/// Bytes of a third container are refused by its name in words, not by the
/// detection enum's variant name (#2485).
#[test]
fn coordinates_in_a_third_container_are_refused_by_its_name() {
    for (bytes, says) in [
        (
            b"II*\0\x08\0\0\0\0\0\0\0\0\0\0\0",
            "these bytes are a TIFF file",
        ),
        (
            b"PK\x03\x04\0\0\0\0\0\0\0\0\0\0\0\0",
            "these bytes are a ZIP archive",
        ),
    ] {
        let mut session = field();
        let err = session.attach_grid(bytes.to_vec()).expect_err(says);
        assert!(err.message().contains(says), "{}", err.message());
        assert_still_unresolved(&mut session);
    }
}

/// `bytes` with the one occurrence of `from` after `after` replaced by `to`,
/// of the same length: an edit of the classic header in place.
fn patched(bytes: &[u8], after: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    assert_eq!(from.len(), to.len());
    let find = |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).position(|w| w == needle);
    let start = if after.is_empty() {
        0
    } else {
        find(bytes, after).expect("the anchor") + after.len()
    };
    let at = start + find(&bytes[start..], from).expect("the bytes to change");
    let mut out = bytes.to_vec();
    out[at..at + to.len()].copy_from_slice(to);
    out
}

/// A classic name as its header stores it: the length, then the bytes.
fn name(text: &str) -> Vec<u8> {
    let mut out = u32::try_from(text.len())
        .expect("short")
        .to_be_bytes()
        .to_vec();
    out.extend_from_slice(text.as_bytes());
    out
}

/// Every check of the grid file's header and of its two variables, each on
/// the committed grid file with one header field changed in place.
#[test]
fn a_damaged_grid_file_is_refused_with_its_reason() {
    let good = grid_file();
    let cases: Vec<(&str, Vec<u8>, &str, &str)> = vec![
        (
            "no uuidOfHGrid",
            patched(&good, b"", &name("uuidOfHGrid"), &name("uuidOfHGriX")),
            "invalid_option",
            "`uuidOfHGrid` attribute",
        ),
        (
            "no number_of_grid_used",
            patched(
                &good,
                b"",
                &name("number_of_grid_used"),
                &name("number_of_grid_usex"),
            ),
            "invalid_option",
            "`number_of_grid_used` attribute",
        ),
        (
            "no clat",
            patched(&good, b"", &name("clat"), &name("claX")),
            "invalid_option",
            "`clat` variable",
        ),
        (
            "no centre",
            patched(&good, b"", &name("centre"), &name("centrX")),
            "unsupported",
            "no numeric `centre`",
        ),
        (
            "a uuid with a letter that is no hex digit",
            patched(&good, b"5e1f0a2b-", b"3c4d", b"3g4d"),
            "decode",
            "not a UUID",
        ),
        (
            // `u8::from_str_radix` would read "+c" as 12.
            "a uuid with a sign in it",
            patched(&good, b"5e1f0a2b-", b"3c4d", b"+c4d"),
            "decode",
            "not a UUID",
        ),
        (
            "a uuid one digit short",
            patched(&good, b"5e1f0a2b-", b"-4e5f", b"04e5f"),
            "decode",
            "not a UUID",
        ),
        (
            "a negative grid number",
            patched(
                &good,
                &name("number_of_grid_used"),
                &[0, 0, 3, 0x84],
                &[0xff, 0xff, 0xff, 0xff],
            ),
            "decode",
            "not a grid number",
        ),
        (
            // §3.101 holds the grid number in three octets (#2211).
            "a grid number past three octets",
            patched(
                &good,
                &name("number_of_grid_used"),
                &[0, 0, 3, 0x84],
                &16_777_216_i32.to_be_bytes(),
            ),
            "decode",
            "is 16777216, not a grid number from 0 to 16777215",
        ),
        (
            "clon on the vertices",
            // clon's one dimension id: `cell` (0) becomes `vertex` (1).
            patched(
                &good,
                &name("clon"),
                &[0, 0, 0, 1, 0, 0, 0, 0],
                &[0, 0, 0, 1, 0, 0, 0, 1],
            ),
            "decode",
            "not both on one dimension",
        ),
        (
            "clat in no unit",
            patched(&good, &name("clat"), &name("units"), &name("unitX")),
            "decode",
            "states no units",
        ),
        (
            "clat in an unknown unit",
            patched(&good, &name("clat"), b"radian", b"radiax"),
            "decode",
            "neither radians nor degrees",
        ),
    ];
    for (what, bytes, code, says) in cases {
        let mut session = field();
        let err = session.attach_grid(bytes).expect_err(what);
        assert_eq!(err.code(), code, "{what}: {}", err.message());
        assert!(err.message().contains(says), "{what}: {}", err.message());
        assert_still_unresolved(&mut session);
    }
}

/// The largest grid number three octets hold is one: it gets past the
/// header's checks and is refused only for matching no field (#2211).
#[test]
fn a_grid_number_of_three_full_octets_is_a_grid_number() {
    let bytes = patched(
        &grid_file(),
        &name("number_of_grid_used"),
        &[0, 0, 3, 0x84],
        &16_777_215_i32.to_be_bytes(),
    );
    let mut session = field();
    let err = session.attach_grid(bytes).expect_err("matches no field");
    assert_eq!(err.code(), "invalid_option", "{}", err.message());
    assert!(
        !err.message().contains("not a grid number"),
        "{}",
        err.message()
    );
    assert_still_unresolved(&mut session);
}

/// A `NaN` in a grid file's `clat` that has no `_FillValue` is a cell with
/// no position, as a cell the variable's fill leaves out is (#2211): the
/// grid is placed, and that cell alone has no center.
#[test]
fn a_nan_in_a_grid_files_clat_is_a_cell_with_no_position() {
    let good = grid_file();
    let layout = layout(&good);
    let clat = &layout
        .variables
        .iter()
        .find(|(n, _)| n == "clat")
        .expect("clat")
        .1;
    let at = usize::try_from(clat.start).expect("fits") + 3 * 8;
    let mut bytes = good;
    bytes[at..at + 8].copy_from_slice(&f64::NAN.to_be_bytes());
    let mut session = field();
    session.attach_grid(bytes).expect("attaches");
    let decoded = session
        .decode(0, &DecodeOptions::default())
        .expect("decodes");
    assert_eq!(decoded.georef.placement, Placement::Placed);
    let GridGeometry::Lookup(index) = &decoded.georef.geometry else {
        panic!(
            "a placed ICON field is a lookup, not {}",
            decoded.georef.kind
        );
    };
    for k in 0..CELLS {
        assert_eq!(index.center(k, 0).is_some(), k != 3, "cell {k}");
    }
}

/// A grid file stated in degrees rather than radians places the same cells.
#[test]
fn a_grid_file_in_degrees_places_the_same_cells() {
    let good = grid_file();
    let mut radians = field();
    radians.attach_grid(good.clone()).expect("radians");
    // `clat` and `clon` in degrees: the units say so, and the values are
    // the radians times 180/π, written over the variables in place.
    let layout = layout(&good);
    let mut bytes = good.clone();
    for (unit, var) in [(b"degree" as &[u8], "clat"), (b"degree", "clon")] {
        bytes = patched(&bytes, &name(var), b"radian", unit);
        let range = &layout
            .variables
            .iter()
            .find(|(n, _)| n == var)
            .expect(var)
            .1;
        let (start, end) = (
            usize::try_from(range.start).expect("fits"),
            usize::try_from(range.end).expect("fits"),
        );
        for chunk in bytes[start..end].as_chunks_mut::<8>().0 {
            *chunk = f64::from_be_bytes(*chunk).to_degrees().to_be_bytes();
        }
    }
    let mut degrees = field();
    degrees.attach_grid(bytes).expect("degrees");
    for ((a, b), (c, d)) in centers(&radians).iter().zip(centers(&degrees)) {
        assert!((a - c).abs() < 1e-9 && (b - d).abs() < 1e-9);
    }
}

/// The grid file gives both halves at once, so it meets the rule CLAT and
/// CLON do: a session keeps the first coordinates it has, a call that would
/// replace any half with other values is refused whole, and the same file
/// again changes nothing (#1987 relies on this).
#[test]
fn a_grid_file_does_not_replace_coordinates_the_session_has() {
    let mut session = field();
    session.attach_grid(grid_file()).expect("first");
    let before = centers(&session);
    session
        .attach_grid(grid_file())
        .expect("the same file twice");
    assert_eq!(centers(&session), before, "nothing changed");
}

/// The CLAT and CLON and the grid file are the same cell centers, packed at
/// 16 bits and stated exactly: either after the other is the same
/// coordinates again, so it is taken and changes nothing, and the session
/// keeps the first it was given (#2208).
#[test]
fn a_grid_file_and_its_clat_and_clon_agree_in_either_order() {
    let messages = || read("icon_synthetic_clat_clon.grib2");
    for (first, then) in [(messages(), grid_file()), (grid_file(), messages())] {
        let mut session = field();
        session.attach_grid(first).expect("first");
        let before = centers(&session);
        session
            .attach_grid(then)
            .expect("the same centers from the other source");
        assert_eq!(centers(&session), before, "the first are kept");
    }
}

/// The offset of each message of the GRIB2 file `bytes`, and of section
/// `number` in the message at `at`.
fn message_starts(bytes: &[u8]) -> Vec<usize> {
    let mut starts = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        starts.push(at);
        at += usize::try_from(u64::from_be_bytes(
            bytes[at + 8..at + 16].try_into().expect("8"),
        ))
        .expect("fits");
    }
    starts
}

fn section_at(bytes: &[u8], at: usize, number: u8) -> usize {
    let mut s = at + 16;
    while bytes[s + 4] != number {
        s += u32::from_be_bytes(bytes[s..s + 4].try_into().expect("4")) as usize;
    }
    s
}

/// `icon_synthetic_clat_clon.grib2` with decimal scale factor `d` in both
/// messages and each reference value times `10^d`, so the values keep their
/// first one and their steps are `2^E·10^-d`.
fn messages(d: i16) -> Vec<u8> {
    let mut bytes = read("icon_synthetic_clat_clon.grib2");
    for at in message_starts(&bytes) {
        let s5 = section_at(&bytes, at, 5);
        let r = f32::from_be_bytes(bytes[s5 + 11..s5 + 15].try_into().expect("4"));
        let scaled = (f64::from(r) * 10f64.powi(i32::from(d))) as f32;
        bytes[s5 + 11..s5 + 15].copy_from_slice(&scaled.to_be_bytes());
        let sign_magnitude = if d < 0 {
            0x8000 | d.unsigned_abs()
        } else {
            d.unsigned_abs()
        };
        bytes[s5 + 17..s5 + 19].copy_from_slice(&sign_magnitude.to_be_bytes());
    }
    bytes
}

/// Message `n` of `bytes`, a CLAT and CLON file in simple packing (template
/// 5.0) at 16 bits with no bitmap, as its packing stores it: the values in
/// degrees, `(R + X·2^E)·10^-D`, and one step of the stored integers,
/// `2^E·10^-D`.
fn packed(bytes: &[u8], n: usize) -> (Vec<f64>, f64) {
    let at = message_starts(bytes)[n];
    let s5 = section_at(bytes, at, 5);
    assert_eq!(
        u16::from_be_bytes([bytes[s5 + 9], bytes[s5 + 10]]),
        0,
        "template 5.0"
    );
    assert_eq!(bytes[s5 + 19], 16, "16 bits");
    let sign_magnitude = |x: u16| {
        if x & 0x8000 == 0 {
            i32::from(x)
        } else {
            -i32::from(x & 0x7fff)
        }
    };
    let reference = f64::from(f32::from_be_bytes(
        bytes[s5 + 11..s5 + 15].try_into().expect("4"),
    ));
    let e = sign_magnitude(u16::from_be_bytes([bytes[s5 + 15], bytes[s5 + 16]]));
    let d = sign_magnitude(u16::from_be_bytes([bytes[s5 + 17], bytes[s5 + 18]]));
    let (binary, decimal) = (2f64.powi(e), 10f64.powi(-d));
    let s7 = section_at(bytes, at, 7);
    let values = bytes[s7 + 5..s7 + 5 + 2 * CELLS as usize]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|x| (reference + f64::from(u16::from_be_bytes(*x)) * binary) * decimal)
        .collect();
    (values, binary * decimal)
}

/// The grid file with its `clat` and `clon` set to `centers`, cell by cell,
/// in radians.
fn with_centers(centers: [&[f64]; 2]) -> Vec<u8> {
    let mut bytes = grid_file();
    let layout = layout(&bytes);
    for (var, degrees) in ["clat", "clon"].into_iter().zip(centers) {
        let range = &layout
            .variables
            .iter()
            .find(|(n, _)| n == var)
            .expect(var)
            .1;
        let start = usize::try_from(range.start).expect("fits");
        for (k, v) in degrees.iter().enumerate() {
            bytes[start + 8 * k..start + 8 * k + 8].copy_from_slice(&v.to_radians().to_be_bytes());
        }
    }
    bytes
}

/// The tolerance is one step of the CLAT's or CLON's stored integers, from
/// its §5 (`2^E·10^-D`, so with a decimal scale factor too), and no more: a
/// grid file whose centers each lie just inside a step from the packed ones
/// agrees with them, and one cell just past a step is another position,
/// which is refused whole and keeps the first coordinates, in either order
/// (#2208).
#[test]
fn a_grid_file_agrees_with_clat_and_clon_to_within_one_step_and_no_further() {
    for d in [0, 1] {
        let clat_clon = messages(d);
        let both = [packed(&clat_clon, 0).0, packed(&clat_clon, 1).0];
        for (n, var) in [(0, "clat"), (1, "clon")] {
            let (values, step) = packed(&clat_clon, n);
            // The other half as the messages pack it.
            let grid = |half: &[f64]| {
                let mut centers = [both[0].as_slice(), both[1].as_slice()];
                centers[n] = half;
                with_centers(centers)
            };
            assert!(step > 0.0 && step < 1e-3, "a 16-bit step: {step}");
            let inside: Vec<f64> = values.iter().map(|v| v + 0.99 * step).collect();
            let mut outside = inside.clone();
            outside[123] = values[123] - 1.01 * step;
            for grid_first in [false, true] {
                let attach = |grid: Vec<u8>| {
                    let mut session = field();
                    let (first, then) = if grid_first {
                        (grid, clat_clon.clone())
                    } else {
                        (clat_clon.clone(), grid)
                    };
                    session.attach_grid(first).expect("first");
                    let before = centers(&session);
                    let then = session.attach_grid(then);
                    assert_eq!(centers(&session), before, "the first are kept");
                    then
                };
                let case = format!("{var}, D = {d}, grid file first: {grid_first}");
                attach(grid(&inside))
                    .unwrap_or_else(|e| panic!("{case}: 0.99 of a step off is refused: {e}"));
                let err = attach(grid(&outside))
                    .expect_err(&format!("{case}: 1.01 steps off at one cell is taken"));
                assert_eq!(err.code(), "invalid_option", "{}", err.message());
                let axis = if n == 0 { "CLAT" } else { "CLON" };
                assert!(
                    err.message().contains(&format!(
                        "already has other values for the {axis} of grid 900"
                    )),
                    "{}",
                    err.message()
                );
            }
        }
    }
}

/// A coordinate packed coarser than a hundredth of a degree agrees with
/// another only to within that: a crafted CLAT whose binary scale factor is
/// 1000 and whose reference value and integers are all 0 is the equator at
/// every point, with a step of `2^1000` degrees, and does not agree with
/// every latitude a grid file could give (#2208).
#[test]
fn a_coarse_step_agrees_only_to_within_a_hundredth_of_a_degree() {
    let bytes = read("icon_synthetic_clat_clon.grib2");
    let at = message_starts(&bytes)[1];
    let mut clat = bytes[..at].to_vec();
    let s5 = section_at(&clat, 0, 5);
    clat[s5 + 11..s5 + 15].copy_from_slice(&0f32.to_be_bytes());
    clat[s5 + 15..s5 + 17].copy_from_slice(&1000u16.to_be_bytes());
    let s7 = section_at(&clat, 0, 7);
    let len = u32::from_be_bytes(clat[s7..s7 + 4].try_into().expect("4")) as usize;
    clat[s7 + 5..s7 + len].fill(0);
    let mut session = field();
    session
        .attach_grid(clat)
        .expect("one latitude is still a CLAT");
    let err = session
        .attach_grid(grid_file())
        .expect_err("the grid file's latitudes are other values");
    assert_eq!(err.code(), "invalid_option", "{}", err.message());
    assert!(
        err.message()
            .contains("already has other values for the CLAT"),
        "{}",
        err.message()
    );
}

/// Any other format is refused after its first bytes: an HDF5 signature
/// search past them and the detection window, which a message after other
/// bytes may sit in (#2245), at most, and no reader built.
#[test]
fn bytes_that_are_neither_grib2_nor_netcdf_are_refused_from_their_first_bytes() {
    let junk = vec![0x42u8; 1 << 16];
    let recording = Arc::new(Recording::new(junk));
    let err = field()
        .attach_grid_source(Shared(Arc::clone(&recording)))
        .expect_err("junk");
    assert_eq!(err.code(), "unsupported_format", "{}", err.message());
    let total: u64 = recording.reads().iter().map(|r| r.len).sum();
    let most = 64 + fieldglass_core::DETECT_WINDOW as u64;
    assert!(total <= most, "{total} bytes read of junk");
}

/// The real ICON-D2 grid (MPI-M's `icon_grid_0047_R19B07_L.nc`, 342 MB),
/// which is not committed (ADR-0019 D10), against DWD's CLAT and CLON for
/// the same grid. Run with the file's path in `FIELDGLASS_ICON_D2_GRID`.
#[test]
#[ignore = "needs the real ICON-D2 grid file; set FIELDGLASS_ICON_D2_GRID to its path"]
fn the_real_d2_grid_file_agrees_with_dwds_clat_and_clon() {
    use std::io::{Read as _, Seek as _, SeekFrom};

    // A file read by range: seek and read, which every target has.
    struct File(std::sync::Mutex<std::fs::File>, u64);
    impl ByteSource for File {
        fn size(&self) -> u64 {
            self.1
        }
        fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
            let mut out = vec![0; usize::try_from(range.len).expect("fits")];
            let mut file = self.0.lock().expect("not poisoned");
            file.seek(SeekFrom::Start(range.start))
                .and_then(|_| file.read_exact(&mut out))
                .map_err(|e| FieldglassError::Parse(e.to_string()))?;
            Ok(Cow::Owned(out))
        }
    }
    let path = std::env::var("FIELDGLASS_ICON_D2_GRID")
        .expect("FIELDGLASS_ICON_D2_GRID names the grid file");
    let file = std::fs::File::open(&path).expect("opens");
    let size = file.metadata().expect("metadata").len();
    let file = std::sync::Mutex::new(file);
    let read_bytes = Arc::new(std::sync::atomic::AtomicU64::new(0));
    struct Counted(File, Arc<std::sync::atomic::AtomicU64>);
    impl ByteSource for Counted {
        fn size(&self) -> u64 {
            self.0.size()
        }
        fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
            let out = self.0.read(range)?;
            self.1
                .fetch_add(range.len, std::sync::atomic::Ordering::Relaxed);
            Ok(out)
        }
    }

    const G2: &str = "../fieldglass-grib2/tests/fixtures/";
    let g2 = |n: &str| std::fs::read(format!("{G2}{n}")).expect(n);
    let mut by_file = Session::open(g2("icon_d2_t_2m.grib2")).expect("opens");
    let started = std::time::Instant::now();
    by_file
        .attach_grid_source(Counted(File(file, size), Arc::clone(&read_bytes)))
        .expect("the D2 grid file attaches");
    let took = started.elapsed();
    let mut by_messages = Session::open(g2("icon_d2_t_2m.grib2")).expect("opens");
    by_messages
        .attach_grid(g2("icon_d2_clat.grib2"))
        .expect("CLAT");
    by_messages
        .attach_grid(g2("icon_d2_clon.grib2"))
        .expect("CLON");

    let lookup = |s: &Session| {
        let field = s.decode(0, &DecodeOptions::default()).expect("decodes");
        let GridGeometry::Lookup(index) = field.georef.geometry else {
            panic!("a lookup");
        };
        index
    };
    let (exact, packed) = (lookup(&by_file), lookup(&by_messages));
    let mut worst = (0.0f64, 0.0f64);
    let mut both = 0;
    for k in 0..542_040 {
        // A cell DWD's CLAT and CLON leave out has no packed center.
        if let (Some((a, b)), Some((c, d))) = (exact.center(k, 0), packed.center(k, 0)) {
            worst = (worst.0.max((a - c).abs()), worst.1.max((b - d).abs()));
            both += 1;
        }
    }
    eprintln!(
        "D2 grid file: {} of {size} bytes read in {took:?}; {both} cells compared; worst \
         |Δlat| {:.3e}°, |Δlon| {:.3e}°",
        read_bytes.load(std::sync::atomic::Ordering::Relaxed),
        worst.0,
        worst.1
    );
    // 16-bit CLAT over 43.04..58.16 and CLON over -4.16..20.54 (the extent
    // eccodes 2.34.1 reports): one step each at most.
    assert!(worst.0 <= (58.17 - 43.04) / 65535.0, "{worst:?}");
    assert!(worst.1 <= (20.55 + 4.17) / 65535.0, "{worst:?}");
    assert!(
        read_bytes.load(std::sync::atomic::Ordering::Relaxed) < size / 10,
        "read {} of {size}",
        read_bytes.load(std::sync::atomic::Ordering::Relaxed)
    );
}

/// The bytes a classic header stores a text attribute in: its name, the
/// `NC_CHAR` type, the length, and the text padded to four octets.
fn text_attribute(attribute: &str, value: &str) -> Vec<u8> {
    let mut out = name(attribute);
    out.resize(out.len().next_multiple_of(4), 0);
    out.extend_from_slice(&2u32.to_be_bytes());
    out.extend_from_slice(&name(value));
    out.resize(out.len().next_multiple_of(4), 0);
    out
}

/// `bytes` with each `(after, attribute, from, to)` text attribute rewritten.
/// The values may change length, but the header as a whole may not, so every
/// variable stays where the header says it is.
fn retexted(bytes: &[u8], edits: &[(&str, &str, &str, &str)]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    for (after, attribute, from, to) in edits {
        let find = |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).position(|w| w == needle);
        let start = if after.is_empty() {
            0
        } else {
            find(&out, &name(after)).expect("the anchor")
        };
        let old = text_attribute(attribute, from);
        let at = start + find(&out[start..], &old).expect("the attribute");
        out.splice(at..at + old.len(), text_attribute(attribute, to));
    }
    assert_eq!(out.len(), bytes.len(), "the variables have not moved");
    out
}

/// The grid file with the `units` of `clat` and `clon` set to `lat` and
/// `lon`, each at most 16 characters. Their `standard_name`, which is not
/// read, takes up the difference.
fn with_units(bytes: &[u8], lat: &str, lon: &str) -> Vec<u8> {
    let mut out = bytes.to_vec();
    for (var, standard, units) in [
        ("clat", "grid_latitude", lat),
        ("clon", "grid_longitude", lon),
    ] {
        // "radian" and either standard name take 8 and 16 padded octets.
        let spare = "x".repeat(24 - units.len().next_multiple_of(4));
        out = retexted(
            &out,
            &[
                (var, "units", "radian", units),
                (var, "standard_name", standard, &spare),
            ],
        );
    }
    out
}

/// #2259: each name of degrees and of radians the reader takes is read as it,
/// the CF `degrees_north` and `degrees_east` among them.
#[test]
fn a_grid_file_is_read_in_every_spelling_of_degrees_and_radians() {
    let good = grid_file();
    let mut radians = field();
    radians.attach_grid(good.clone()).expect("radians");
    let want = centers(&radians);
    let layout = layout(&good);
    let mut in_degrees = good.clone();
    for var in ["clat", "clon"] {
        let range = &layout
            .variables
            .iter()
            .find(|(n, _)| n == var)
            .expect(var)
            .1;
        let (start, end) = (
            usize::try_from(range.start).expect("fits"),
            usize::try_from(range.end).expect("fits"),
        );
        for chunk in in_degrees[start..end].as_chunks_mut::<8>().0 {
            *chunk = f64::from_be_bytes(*chunk).to_degrees().to_be_bytes();
        }
    }
    for (values, lat, lon) in [
        (&in_degrees, "degree", "degree"),
        (&in_degrees, "degrees", "degrees"),
        (&in_degrees, "degree_north", "degree_east"),
        (&in_degrees, "degrees_north", "degrees_east"),
        (&good, "radian", "radian"),
        (&good, "radians", "radians"),
        (&good, "rad", "rad"),
    ] {
        let mut session = field();
        session
            .attach_grid(with_units(values, lat, lon))
            .unwrap_or_else(|e| panic!("{lat}, {lon}: {e}"));
        for (k, ((a, b), (c, d))) in want.iter().zip(centers(&session)).enumerate() {
            assert!(
                (a - c).abs() < 1e-9 && (b - d).abs() < 1e-9,
                "{lat}, {lon}: cell {k} at ({c}, {d}), not ({a}, {b})"
            );
        }
    }
}

/// #2259: a `number_of_grid_used` with a fraction is no grid number, and is
/// not cut down to the whole number that would match the field.
#[test]
fn a_grid_number_with_a_fraction_is_refused() {
    // The attribute as a float rather than an int: type, one value, bytes.
    let as_float = |number: f32| {
        let int = [[0, 0, 0, 4], [0, 0, 0, 1], 900_i32.to_be_bytes()].concat();
        let float = [[0, 0, 0, 5], [0, 0, 0, 1], number.to_be_bytes()].concat();
        patched(&grid_file(), &name("number_of_grid_used"), &int, &float)
    };
    let mut session = field();
    let err = session.attach_grid(as_float(900.5)).expect_err("refused");
    assert_eq!(err.code(), "decode", "{}", err.message());
    assert!(
        err.message()
            .contains("is 900.5, not a grid number from 0 to 16777215"),
        "{}",
        err.message()
    );
    assert_still_unresolved(&mut session);
    // A whole number stored as a float is one.
    field()
        .attach_grid(as_float(900.0))
        .expect("900.0 is grid 900");
}

/// #2259: white space around the `uuidOfHGrid` text is not part of the UUID.
#[test]
fn a_uuid_with_white_space_around_it_is_read() {
    let uuid = "5e1f0a2b-3c4d-4e5f-8a9b-0c1d2e3f4a5b";
    let institution = "synthetic, for Fieldglass tests";
    let padded = format!(" {uuid}\t\r\n");
    // `institution`, which is not read, gives up the four octets.
    let bytes = retexted(
        &grid_file(),
        &[
            ("", "uuidOfHGrid", uuid, &padded),
            ("", "institution", institution, &institution[..27]),
        ],
    );
    let mut session = field();
    session.attach_grid(bytes).expect("attaches");
    assert_eq!(
        session.message(0).expect("lists").placement,
        Placement::Placed
    );
}
