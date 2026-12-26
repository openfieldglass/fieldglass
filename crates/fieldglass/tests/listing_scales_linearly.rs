//! Listing a container's variables costs about the same per variable however
//! many there are (#2495).
//!
//! `Session::variables` on a classic file of 200,000 variables took 824 s:
//! each variable's notes looked up its arrays by searching the group's in
//! turn, and asked for its 2-D coordinate pair through a function that read
//! the whole tree each time. The files here are classic headers built in
//! the test, of `n` 2-D fields that share 1-D degree axes, or that share a
//! 2-D coordinate pair.
//!
//! Two more shapes since #2504. Fields on 1-D axes whose latitudes are no
//! degrees are each placed, to learn whether something ahead of the axes
//! places them, and each placement walked the tree and read the axes again;
//! a classic read walked every variable's header. And fields that each have
//! their own 1-D axes read each axis through a function that walked the
//! tree, by a read that searched every variable for its name.
//!
//! Two checks, neither of which reads a clock against a fixed budget:
//!
//! - the allocations of a listing of `2n` fields are about twice those of
//!   `n`: a step that rebuilds something the size of the tree for each
//!   variable makes them four times as many;
//! - the time a listing of `4n` fields takes is about four times that of
//!   `n`, the best of three runs each: a search of every array for each
//!   lookup allocates nothing, so only the time sees it, and makes it
//!   sixteen times as long.
//!
//! A tracking global allocator counts the allocations this thread makes
//! while it is armed, so tests on other threads cannot add to it.

#![cfg(feature = "netcdf")]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::time::{Duration, Instant};

use fieldglass::Session;

struct Counting;

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<u64> = const { Cell::new(0) };
}

// SAFETY: every call is forwarded unchanged to `System`; the only addition
// is a thread-local counter, which allocates nothing.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if ARMED.with(Cell::get) {
            COUNT.with(|c| c.set(c.get() + 1));
        }
        // SAFETY: the caller's obligations are `System`'s.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `alloc` above, which is `System`'s.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if ARMED.with(Cell::get) {
            COUNT.with(|c| c.set(c.get() + 1));
        }
        // SAFETY: as for `dealloc`.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// How the fields of a test file are placed.
#[derive(Clone, Copy, Debug)]
enum Fields {
    /// On 1-D `lat` and `lon` axes in degrees.
    OnAxes,
    /// On a 2-D `plat` and `plon` pair their `coordinates` attribute names.
    OnPair,
    /// On 1-D `lat` and `lon` axes, `lat` holding 200 and 201, which no
    /// latitude can (#2504).
    PastThePoles,
    /// Each on its own 1-D `y<i>` and `x<i>` axes in degrees (#2504).
    OwnAxes,
}

/// A variable of a test file: its name, dimension ids, text attributes and
/// stored values.
type Var = (
    String,
    Vec<usize>,
    Vec<(&'static str, &'static str)>,
    Vec<u8>,
);

/// A CDF-1 file of `n` float fields `v0`, `v1`, ... laid out as `fields`
/// says, every axis 2 long.
fn classic(n: usize, fields: Fields) -> Vec<u8> {
    fn u32_be(b: &mut Vec<u8>, v: usize) {
        b.extend_from_slice(&u32::try_from(v).expect("small").to_be_bytes());
    }
    fn name(b: &mut Vec<u8>, name: &str) {
        u32_be(b, name.len());
        b.extend_from_slice(name.as_bytes());
        while !b.len().is_multiple_of(4) {
            b.push(0);
        }
    }
    let floats =
        |values: &[f32]| -> Vec<u8> { values.iter().flat_map(|v| v.to_be_bytes()).collect() };
    let axes = |lat: f32| -> Vec<Var> {
        vec![
            (
                "lat".into(),
                vec![0],
                vec![("units", "degrees_north")],
                floats(&[lat, lat + 1.0]),
            ),
            (
                "lon".into(),
                vec![1],
                vec![("units", "degrees_east")],
                floats(&[20.0, 21.0]),
            ),
        ]
    };
    let coordinates: Vec<Var> = match fields {
        Fields::OnAxes => axes(10.0),
        Fields::PastThePoles => axes(200.0),
        Fields::OnPair => vec![
            (
                "plat".into(),
                vec![0, 1],
                vec![("units", "degrees_north")],
                floats(&[10.0, 10.0, 11.0, 11.0]),
            ),
            (
                "plon".into(),
                vec![0, 1],
                vec![("units", "degrees_east")],
                floats(&[20.0, 21.0, 20.0, 21.0]),
            ),
        ],
        Fields::OwnAxes => (0..n)
            .flat_map(|i| {
                [
                    (
                        format!("y{i}"),
                        vec![2 * i],
                        vec![("units", "degrees_north")],
                        floats(&[10.0, 11.0]),
                    ),
                    (
                        format!("x{i}"),
                        vec![2 * i + 1],
                        vec![("units", "degrees_east")],
                        floats(&[20.0, 21.0]),
                    ),
                ]
            })
            .collect(),
    };
    let attributes: Vec<(&str, &str)> = match fields {
        Fields::OnPair => vec![("coordinates", "plat plon")],
        _ => vec![("units", "K")],
    };
    // The coordinates last, where a search of the variables in turn for
    // them goes past every field.
    let mut vars: Vec<_> = (0..n)
        .map(|i| {
            let dims = match fields {
                Fields::OwnAxes => vec![2 * i, 2 * i + 1],
                _ => vec![0, 1],
            };
            (format!("v{i}"), dims, attributes.clone(), vec![0; 16])
        })
        .collect();
    vars.extend(coordinates);
    let dims: Vec<String> = match fields {
        Fields::OnPair => vec!["j".into(), "i".into()],
        Fields::OwnAxes => (0..n)
            .flat_map(|i| [format!("y{i}"), format!("x{i}")])
            .collect(),
        _ => vec!["lat".into(), "lon".into()],
    };

    let mut b = b"CDF\x01".to_vec();
    u32_be(&mut b, 0); // numrecs
    u32_be(&mut b, 0x0A); // NC_DIMENSION
    u32_be(&mut b, dims.len());
    for d in &dims {
        name(&mut b, d);
        u32_be(&mut b, 2);
    }
    u32_be(&mut b, 0); // global attributes ABSENT
    u32_be(&mut b, 0);
    u32_be(&mut b, 0x0B); // NC_VARIABLE
    u32_be(&mut b, vars.len());
    let mut begins = Vec::new();
    for (var, dims, attrs, data) in &vars {
        name(&mut b, var);
        u32_be(&mut b, dims.len());
        for &d in dims {
            u32_be(&mut b, d);
        }
        u32_be(&mut b, 0x0C); // NC_ATTRIBUTE
        u32_be(&mut b, attrs.len());
        for (key, value) in attrs {
            name(&mut b, key);
            u32_be(&mut b, 2); // NC_CHAR
            name(&mut b, value);
        }
        u32_be(&mut b, 5); // NC_FLOAT
        u32_be(&mut b, data.len()); // vsize
        begins.push(b.len());
        u32_be(&mut b, 0);
    }
    for (at, (_, _, _, data)) in begins.into_iter().zip(&vars) {
        let begin = u32::try_from(b.len()).expect("small").to_be_bytes();
        b[at..at + 4].copy_from_slice(&begin);
        b.extend_from_slice(data);
    }
    b
}

/// Every shape of file the checks build.
const ALL: [Fields; 4] = [
    Fields::OnAxes,
    Fields::OnPair,
    Fields::PastThePoles,
    Fields::OwnAxes,
];

fn open(n: usize, fields: Fields) -> Session {
    let session = Session::open(classic(n, fields)).expect("the file opens");
    // The fields, and not the coordinates: so every one of them was listed.
    let listed = session.variables();
    assert_eq!(listed.len(), n, "{fields:?}");
    // The fields past the poles are the ones placed to learn why not, and
    // say so; the others place without a note.
    let noted = listed.iter().filter(|v| v.not_placed.is_some()).count();
    let expected = match fields {
        Fields::PastThePoles => n,
        _ => 0,
    };
    assert_eq!(noted, expected, "{fields:?}");
    session
}

/// The allocations one listing of `session` makes.
fn allocations(session: &Session) -> u64 {
    COUNT.with(|c| c.set(0));
    ARMED.with(|a| a.set(true));
    let listed = session.variables();
    ARMED.with(|a| a.set(false));
    drop(listed);
    COUNT.with(Cell::get)
}

/// The fastest of three listings of `session`.
fn fastest(session: &Session) -> Duration {
    (0..3)
        .map(|_| {
            let start = Instant::now();
            let listed = session.variables();
            let took = start.elapsed();
            drop(listed);
            took
        })
        .min()
        .expect("three runs")
}

#[test]
fn twice_the_fields_make_about_twice_the_allocations() {
    for fields in ALL {
        let (small, large) = (open(400, fields), open(800, fields));
        let (a, b) = (allocations(&small), allocations(&large));
        // Linear is a little under 2.0 with the fixed part; rebuilding
        // anything the size of the tree per field is near 4.0.
        let ratio = b as f64 / a as f64;
        assert!(
            ratio < 2.5,
            "{fields:?}: {a} allocations for 400 fields, {b} for 800 (x{ratio:.2})"
        );
        assert!(b > a, "{fields:?}: the larger listing allocated no more");
    }
}

#[test]
fn four_times_the_fields_take_about_four_times_as_long() {
    for fields in ALL {
        let (small, large) = (open(2_000, fields), open(8_000, fields));
        let (a, b) = (fastest(&small), fastest(&large));
        // Linear is about 4; a search of every array per lookup is about 16.
        let ratio = b.as_secs_f64() / a.as_secs_f64().max(1e-9);
        assert!(
            ratio < 9.0,
            "{fields:?}: {a:?} for 2,000 fields, {b:?} for 8,000 (x{ratio:.1})"
        );
    }
}
