//! What attaching ICON coordinates costs (#2206, #2207).
//!
//! A grid NetCDF file names its cell count in a header, as a CLAT or CLON
//! message does in §3, so a small file can ask for a great deal: what it
//! stores does not bound what reading it builds, since a regular grid's
//! centers deflate to under a bit a cell. A host attaching a file nobody
//! chose gives a limit on what the coordinates are read into, and a grid
//! past it is refused from its headers, before any center is read. An
//! attach the user asked for has no limit, and reads what it is given.
//!
//! Once an attach completes a grid it has built the grid's index to check
//! it, and that index is the grid's placement: the first listing after it
//! builds nothing.
//!
//! A tracking global allocator records the peak of live bytes on this
//! thread while it is armed, so tests on other threads cannot add to it.

#![cfg(all(feature = "grib2", feature = "netcdf"))]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use fieldglass::{Error, GridAttachment, Placement, Session};

const G2: &str = "../fieldglass-grib2/tests/fixtures/";
const F: &str = "tests/fixtures/";

/// The cell count `icon_grid_declares_64mi_cells.nc` declares: the field
/// cap.
const CRAFTED_CELLS: u32 = 64 * 1024 * 1024;

struct Tracking;

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static LIVE: Cell<isize> = const { Cell::new(0) };
    static PEAK: Cell<isize> = const { Cell::new(0) };
}

fn note(delta: isize) {
    // `try_with`: the allocator also runs while thread-locals are torn down.
    let _ = ARMED.try_with(|armed| {
        if armed.get() {
            let _ = LIVE.try_with(|live| {
                live.set(live.get() + delta);
                let _ = PEAK.try_with(|peak| peak.set(peak.get().max(live.get())));
            });
        }
    });
}

// SAFETY: every method forwards to `System` unchanged; tracking touches only
// const-initialized thread-locals, which never allocate.
unsafe impl GlobalAlloc for Tracking {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note(layout.size() as isize);
        // SAFETY: the caller's contract for `alloc`, passed through.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note(layout.size() as isize);
        // SAFETY: as above.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note(new_size as isize - layout.size() as isize);
        // SAFETY: as above.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        note(-(layout.size() as isize));
        // SAFETY: as above.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Tracking = Tracking;

/// The most bytes live at once, counted from zero when `f` starts, while `f`
/// runs on this thread.
fn peak_while<R>(f: impl FnOnce() -> R) -> (isize, R) {
    LIVE.with(|l| l.set(0));
    PEAK.with(|p| p.set(0));
    ARMED.with(|a| a.set(true));
    let result = f();
    ARMED.with(|a| a.set(false));
    (PEAK.with(Cell::get), result)
}

fn read(path: String) -> Vec<u8> {
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The offset of section `number` of the one-message file `bytes`.
fn section(bytes: &[u8], number: u8) -> usize {
    let mut at = 16;
    while bytes[at + 4] != number {
        at += u32::from_be_bytes(bytes[at..at + 4].try_into().expect("4")) as usize;
    }
    at
}

/// DWD's ICON-D2 T_2M with §3's point count set to `points` and its values
/// one constant packed in zero bits (template 5.0, no bitmap): a field a few
/// hundred bytes long on ICON-D2's grid key with any number of cells.
fn t_2m_of(points: u32) -> Vec<u8> {
    let bytes = read(format!("{G2}icon_d2_t_2m.grib2"));
    let piece = |n: u8| {
        let at = section(&bytes, n);
        let len = u32::from_be_bytes(bytes[at..at + 4].try_into().expect("4")) as usize;
        bytes[at..at + len].to_vec()
    };
    let mut s3 = piece(3);
    s3[6..10].copy_from_slice(&points.to_be_bytes());
    let mut s5 = vec![0u8; 21];
    s5[0..4].copy_from_slice(&21u32.to_be_bytes());
    s5[4] = 5;
    s5[5..9].copy_from_slice(&points.to_be_bytes());
    s5[11..15].copy_from_slice(&280.0f32.to_be_bytes());
    let body = [
        piece(1),
        piece(2),
        s3,
        piece(4),
        s5,
        vec![0, 0, 0, 6, 6, 255],
        vec![0, 0, 0, 5, 7],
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

/// The issue's file, in small: a NetCDF-4 grid file on ICON-D2's grid key
/// that declares 64 Mi cells and writes one deflated chunk of each center,
/// 29 kB in all (`tools/build_icon_grid_netcdf_fixtures.py`). Under the
/// extension's 64 MiB, which its 64 Mi cells would be read into 16 times
/// over, it is refused from its header. Read, it built a 64 Mi-value buffer
/// for each center: the issue's 1 MB file took 2,127 MB and 7.8 s to be
/// refused, and a 40 MB one whose centers it could place, as much again.
#[test]
fn a_grid_file_past_the_decoded_limit_is_refused_before_its_centers_are_read() {
    let crafted = read(format!("{F}icon_grid_declares_64mi_cells.nc"));
    let mut session = Session::open(t_2m_of(CRAFTED_CELLS)).expect("the field opens");
    let (peak, refused) = peak_while(|| session.attach_grid_source_within(crafted, 64 << 20));
    match refused {
        Err(Error::Decode { detail, .. }) => assert!(
            detail.contains(&format!(
                "would be read into {} bytes, 8 for each value of its {CRAFTED_CELLS} points in \
                 each half, more than the {} bytes allowed here",
                u64::from(CRAFTED_CELLS) * 16,
                64 << 20
            )),
            "{detail}"
        ),
        other => panic!("expected a Decode refusal, got {other:?}"),
    }
    // The header, and the file the session was handed: well under one
    // coordinate of ICON-D2's real grid (4.3 MB).
    assert!(peak < 1 << 20, "attaching peaked at {peak} bytes");
    // Refused, it keeps nothing: the field still waits for its grid.
    assert_eq!(
        session.message_listing(0).expect("lists").placement,
        Placement::GridUnresolved
    );
}

/// A regular 512 by 512 grid as an ICON grid file: each center repeats, so
/// shuffled and deflated it stores under half a bit a cell, yet every cell
/// has a place of its own. Asked or within a limit it fits exactly, it
/// places its field; under one byte less it is refused, unread.
#[test]
fn a_regular_grid_whose_centers_deflate_below_a_bit_a_cell_places() {
    const CELLS: u32 = 512 * 512;
    let grid = read(format!("{F}icon_grid_regular_512_by_512.nc"));
    let placed = |attach: &dyn Fn(&mut Session) -> Result<GridAttachment, Error>| {
        let mut session = Session::open(t_2m_of(CELLS)).expect("the field opens");
        attach(&mut session)?;
        Ok::<_, Error>(session.message_listing(0).expect("lists").placement)
    };
    assert_eq!(
        placed(&|s| s.attach_grid(grid.clone())).expect("asked for, it attaches"),
        Placement::Placed
    );
    let exact = u64::from(CELLS) * 16;
    assert_eq!(
        placed(&|s| s.attach_grid_source_within(grid.clone(), exact)).expect("it fits"),
        Placement::Placed
    );
    let (peak, refused) =
        peak_while(|| placed(&|s| s.attach_grid_source_within(grid.clone(), exact - 1)));
    assert!(
        matches!(refused, Err(Error::Decode { .. })),
        "one byte short: {refused:?}"
    );
    // The field, the file's copy and its header: not the 4 MiB the centers
    // read into.
    assert!(peak < 1 << 20, "refusing peaked at {peak} bytes");
}

/// A CLAT message is held to the same limit, from its §3, before it is
/// decoded: ICON-D2's 542,040 points are read into 8.7 MB with the CLON's.
#[test]
fn a_clat_past_the_decoded_limit_is_refused_before_it_is_decoded() {
    let clat = read(format!("{G2}icon_d2_clat.grib2"));
    let mut session =
        Session::open(read(format!("{G2}icon_d2_t_2m.grib2"))).expect("the field opens");
    let (peak, refused) = peak_while(|| session.attach_grid_source_within(clat.clone(), 8 << 20));
    match refused {
        Err(Error::Decode { detail, .. }) => assert!(
            detail.contains("would be read into 8672640 bytes"),
            "{detail}"
        ),
        other => panic!("expected a Decode refusal, got {other:?}"),
    }
    assert!(peak < 1 << 20, "refusing peaked at {peak} bytes");
    session
        .attach_grid_source_within(clat, 8672640)
        .expect("within a limit it fits");
}

/// The attach that completes a grid builds its index to check that the pair
/// places it, and keeps it as the grid's placement, so the first listing
/// after it builds nothing (#2207). It used to drop that index and build it
/// again: on DWD's global grid that was 0.56 s of the 1.1 s a session spent.
#[test]
fn the_listing_after_an_attach_reuses_the_index_the_attach_built() {
    let mut session =
        Session::open(read(format!("{G2}icon_d2_t_2m.grib2"))).expect("the field opens");
    session
        .attach_grid(read(format!("{G2}icon_d2_clat.grib2")))
        .expect("CLAT attaches");
    session
        .attach_grid(read(format!("{G2}icon_d2_clon.grib2")))
        .expect("CLON attaches");
    let (peak, placement) = peak_while(|| session.message_listing(0).expect("lists").placement);
    assert_eq!(placement, Placement::Placed);
    // The index over ICON-D2's 542,040 cells is tens of MB; a listing that
    // looks it up holds a few kB.
    assert!(peak < 1 << 20, "the first listing peaked at {peak} bytes");

    // The placement kept is the one the same pair builds when listed from
    // the field's own file, cell for cell.
    let own = Session::open(
        [
            read(format!("{G2}icon_d2_clat.grib2")),
            read(format!("{G2}icon_d2_clon.grib2")),
            read(format!("{G2}icon_d2_t_2m.grib2")),
        ]
        .concat(),
    )
    .expect("opens");
    let (attached, in_file) = (
        session.place_message(0).expect("places").geometry,
        own.place_message(2).expect("places").geometry,
    );
    let (fieldglass::GridGeometry::Lookup(a), fieldglass::GridGeometry::Lookup(b)) =
        (&attached, &in_file)
    else {
        panic!("lookup grids");
    };
    assert_eq!(a.fingerprint(), b.fingerprint());
}

/// One call that gives both halves of a grid, as one file holding CLAT and
/// CLON does, and as every grid file does, builds the grid's index once.
/// Its peak is about that of the first listing of the same pair in the
/// field's own file, which decodes both halves and builds the index once
/// (24 MB for ICON-D2; the attach, 31 MB). Two builds, the first held while
/// the second is made, came to 47 MB.
#[test]
fn attaching_both_halves_at_once_builds_the_index_once() {
    let (clat, clon, t_2m) = (
        read(format!("{G2}icon_d2_clat.grib2")),
        read(format!("{G2}icon_d2_clon.grib2")),
        read(format!("{G2}icon_d2_t_2m.grib2")),
    );
    let own = Session::open([clat.clone(), clon.clone(), t_2m.clone()].concat()).expect("opens");
    let (listing, placement) = peak_while(|| own.message_listing(2).expect("lists").placement);
    assert_eq!(placement, Placement::Placed);

    let mut session = Session::open(t_2m).expect("the field opens");
    let both = [clat, clon].concat();
    let (attaching, attached) = peak_while(|| session.attach_grid(both));
    attached.expect("the pair attaches");
    assert!(
        attaching < listing + listing / 2,
        "attaching peaked at {attaching} bytes, listing the same pair at {listing}"
    );
}

/// A grid file whose centers give 4096 cells 4 latitudes and 4 longitudes,
/// 16 places, is refused once they are read, and the refusal names the grid
/// file's own `clat` and `clon`, not CLAT and CLON messages the host never
/// gave.
#[test]
fn a_grid_file_storing_a_few_bits_a_cell_is_read_and_refused_in_its_own_names() {
    let crafted = read(format!("{F}icon_grid_4_by_4_places.nc"));
    let mut session = Session::open(t_2m_of(4096)).expect("the field opens");
    match session.attach_grid(crafted) {
        Err(Error::Decode { detail, .. }) => assert!(
            detail.starts_with("the grid file's `clat` and `clon` of grid 47")
                && detail.contains(
                    "give 4096 points at most 4 latitudes and 4 longitudes, fewer than one \
                     place a point"
                ),
            "{detail}"
        ),
        other => panic!("expected a Decode refusal, got {other:?}"),
    }
}

/// The committed synthetic grid file places its field.
#[test]
fn a_grid_file_that_stores_its_centers_is_read() {
    let mut session =
        Session::open(read(format!("{F}icon_synthetic_t.grib2"))).expect("the field opens");
    session
        .attach_grid(read(format!("{F}icon_synthetic_grid.nc")))
        .expect("the grid file attaches");
    assert_eq!(
        session.message_listing(0).expect("lists").placement,
        Placement::Placed
    );
}
