//! The examples run (#1077).
//!
//! An example is the first code a new user copies, so one that stops building
//! or stops answering is a broken front door. Each is run here as a user would
//! run it, `cargo run --example`, over its committed fixture with no network,
//! and its output is checked for what it is meant to say. None needs eccodes.
//!
//! Each runs only when the features it is declared to need are on, as in
//! `Cargo.toml`'s `required-features`.

// WASI cannot spawn a process or read its id, so the wasm32 job has no way to
// run an example. The native jobs do.
#![cfg(not(target_family = "wasm"))]

#[cfg(any(feature = "grib2", feature = "zarr"))]
use std::process::{Command, Output};

#[cfg(any(feature = "grib2", feature = "zarr"))]
/// Every feature of this crate that takes part in a build, with whether this
/// test binary was built with it.
const FEATURES: [(&str, bool); 11] = [
    ("grib1", cfg!(feature = "grib1")),
    ("grib2", cfg!(feature = "grib2")),
    ("netcdf", cfg!(feature = "netcdf")),
    ("zarr", cfg!(feature = "zarr")),
    ("geotiff", cfg!(feature = "geotiff")),
    ("render", cfg!(feature = "render")),
    ("analysis", cfg!(feature = "analysis")),
    ("fetchplan", cfg!(feature = "fetchplan")),
    ("view", cfg!(feature = "view")),
    ("schema", cfg!(feature = "schema")),
    ("conformance", cfg!(feature = "conformance")),
];

#[cfg(any(feature = "grib2", feature = "zarr"))]
/// Runs `name` from `dir` (so a file it writes lands there) and returns what
/// it did.
fn run_raw(name: &str, dir: &std::path::Path, env: &[(&str, &str)]) -> Output {
    Command::new(env!("CARGO"))
        .args([
            "run",
            "--quiet",
            "--manifest-path",
            concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"),
            "--example",
            name,
        ])
        .args(features())
        .current_dir(dir)
        .envs(env.iter().copied())
        .output()
        .expect("cargo runs")
}

#[cfg(any(feature = "grib2", feature = "zarr"))]
/// [`run_raw`], failing the test when the example exits with an error.
fn run_example(name: &str, dir: &std::path::Path, env: &[(&str, &str)]) -> String {
    let output = run_raw(name, dir, env);
    assert!(
        output.status.success(),
        "{name} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("utf-8 output")
}

#[cfg(any(feature = "grib2", feature = "zarr"))]
/// The flags that make a nested `cargo run` build this crate with exactly the
/// features this test binary has: none by default, then each one on.
fn features() -> Vec<String> {
    let on: Vec<&str> = FEATURES
        .iter()
        .filter(|(_, enabled)| *enabled)
        .map(|(name, _)| *name)
        .collect();
    let mut flags = vec!["--no-default-features".to_string()];
    if !on.is_empty() {
        flags.push("--features".into());
        // `--features` takes one comma-separated value.
        flags.push(on.join(","));
    }
    flags
}

#[cfg(any(feature = "grib2", feature = "zarr"))]
fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("fieldglass-examples-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch directory");
    dir
}

/// Every example in `examples/` but the benchmark is one of the tests below,
/// so a new one cannot be added and skipped.
#[test]
fn every_example_has_a_test() {
    let tested = [
        "draw_it_as_a_picture",
        "find_it_by_name",
        "how_do_two_fields_compare",
        "open_a_zarr_directory",
        "what_is_in_this_file",
        "what_was_the_value_here",
    ];
    let mut found: Vec<String> =
        std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/examples"))
            .expect("the examples directory")
            .filter_map(|entry| {
                let path = entry.expect("an entry").path();
                (path.extension()? == "rs")
                    .then(|| path.file_stem().unwrap().to_string_lossy().into_owned())
            })
            .filter(|name| name != "bench_decode")
            .collect();
    found.sort();
    assert_eq!(
        found, tested,
        "an example has no test, or a test has no example"
    );
}

#[cfg(feature = "grib2")]
#[test]
fn inventory_lists_the_field() {
    let dir = scratch("inventory");
    let out = run_example("what_is_in_this_file", &dir, &[]);
    assert!(out.contains("field 0:"), "{out}");
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(feature = "grib2")]
#[test]
fn probe_reads_a_value_in_london() {
    let dir = scratch("probe");
    let out = run_example("what_was_the_value_here", &dir, &[]);
    assert!(out.contains("nearest grid point"), "{out}");
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(all(feature = "grib2", feature = "render"))]
#[test]
fn render_saves_a_picture() {
    let dir = scratch("render");
    run_example("draw_it_as_a_picture", &dir, &[]);
    let picture = std::fs::read(dir.join("field.bmp")).expect("the picture was saved");
    assert_eq!(&picture[..2], b"BM", "a BMP file");
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(all(feature = "grib2", feature = "analysis"))]
#[test]
fn compare_prints_a_difference_over_the_grid() {
    let dir = scratch("compare");
    let out = run_example("how_do_two_fields_compare", &dir, &[]);
    assert!(out.contains(" minus "), "{out}");
    assert!(out.contains("grid cells"), "{out}");
    assert!(!out.contains("NaN"), "a difference with a range: {out}");
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(feature = "grib2")]
#[test]
fn find_by_name_keeps_the_named_field_and_finds_nothing_for_an_unknown_name() {
    let dir = scratch("by-name");
    let out = run_example("find_it_by_name", &dir, &[]);
    assert!(out.contains("field(s) named"), "{out}");
    assert!(
        !out.contains("0 field(s)") && out.contains("field 0:"),
        "the first field is found by its own name: {out}"
    );
    let none = run_example(
        "find_it_by_name",
        &dir,
        &[("FIELDGLASS_NAME", "no_such_name")],
    );
    assert!(none.contains("0 field(s) named no_such_name"), "{none}");
    let _ = std::fs::remove_dir_all(dir);
}

/// The variable branch: a whole name is found, and the end of a name two
/// variables share is refused with both candidates rather than guessed.
#[cfg(all(feature = "grib2", feature = "netcdf"))]
#[test]
fn find_by_name_finds_a_variable_and_refuses_an_ambiguous_one() {
    const FILE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/netcdf4_same_name_in_groups.nc"
    );
    let dir = scratch("by-name-variable");
    let out = run_example(
        "find_it_by_name",
        &dir,
        &[
            ("FIELDGLASS_FILE", FILE),
            ("FIELDGLASS_NAME", "forecast/t2m"),
        ],
    );
    assert!(out.contains("forecast/t2m is variable"), "{out}");
    let refused = run_raw(
        "find_it_by_name",
        &dir,
        &[("FIELDGLASS_FILE", FILE), ("FIELDGLASS_NAME", "t2m")],
    );
    assert!(!refused.status.success(), "an ambiguous name is refused");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("analysis/t2m") && stderr.contains("forecast/t2m"),
        "the candidates are named: {stderr}"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(feature = "zarr")]
#[test]
fn zarr_directory_opens_and_reads() {
    let dir = scratch("zarr");
    let out = run_example("open_a_zarr_directory", &dir, &[]);
    assert!(
        out.contains("v3_bytes"),
        "the store is named for its folder: {out}"
    );
    assert!(out.contains("24 values"), "a 4 by 6 array: {out}");
    let _ = std::fs::remove_dir_all(dir);
}
