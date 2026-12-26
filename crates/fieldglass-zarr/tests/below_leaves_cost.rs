//! What `below_leaves` costs as a name gets deeper (#2517).
//!
//! It used to look up every proper ancestor of each directory's name, so a
//! name `d` segments deep cost `d` lookups of up to `d` bytes each, and
//! four times the depth took sixteen times as long. `KerchunkRefs::findings`
//! calls it on a reference set, which has no bound on how many directories
//! it holds, so a document of a megabyte took over a second there. Each
//! directory now takes one lookup.
//!
//! The lookups allocate nothing, so only the time sees them. The check is
//! a ratio, the fastest of five runs at each depth, and reads no clock
//! against a fixed budget. The step is four times the depth, so linear
//! predicts 4 and quadratic 16, and the bound of 8 sits far from both. This
//! file has one test, so nothing in the same binary runs beside it.

use std::time::{Duration, Instant};

use fieldglass_zarr::below_leaves;

/// The fastest of five calls on what a walk of a reference set reads: 20
/// arrays below a chain of `depth` directories that hold no document, and
/// a group `/x/` whose prefix is not plain, so the lookup runs.
fn fastest(depth: usize) -> Duration {
    let chain = vec!["g"; depth].join("/");
    let mut dirs: Vec<(String, Option<bool>)> = vec![(String::new(), None), ("/x/".into(), None)];
    dirs.extend((0..20).map(|i| (format!("{chain}/a{i}/"), Some(false))));
    (0..5)
        .map(|_| {
            let start = Instant::now();
            let below = below_leaves(dirs.iter().map(|(prefix, leaf)| (prefix.as_str(), *leaf)));
            let took = start.elapsed();
            assert!(below.is_empty(), "{below:?}");
            took
        })
        .min()
        .expect("five runs")
}

#[test]
fn four_times_the_depth_takes_about_four_times_as_long() {
    let depth = 10_000;
    let (small, big) = (fastest(depth), fastest(4 * depth));
    // Linear is about 4; a lookup per ancestor is about 16.
    let ratio = big.as_secs_f64() / small.as_secs_f64().max(1e-9);
    println!("{small:?} at {depth} deep, {big:?} at four times that (x{ratio:.2})");
    assert!(
        ratio < 8.0,
        "{small:?} at {depth} deep and {big:?} at four times that (x{ratio:.2}), more than 8 times"
    );
}
