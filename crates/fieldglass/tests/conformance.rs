//! The reference runner for the ADR-0006 conformance suite (#573).
//!
//! Three runners drive `conformance/suite.json`. This is the first and the
//! one that records it:
//!
//! | runner | binding under test | where |
//! |---|---|---|
//! | this file | `fieldglass::Session` itself | `cargo test --workspace`, and `cargo test --target wasm32-wasip1 -p fieldglass --features fieldglass/conformance` in CI |
//! | `fieldglass-napi`'s `conformance_host` module | the napi handles | `cargo test --workspace` |
//! | `crates/fieldglass-wasm/tests/node/conformance.mjs` | the built browser bundle, from Node | the `wasm32 build` CI job |
//!
//! The first two are Rust and the third is JavaScript, which is the point:
//! ADR-0006 decision 3 asks for expectations that live in the crate as *data*,
//! so a host in another language reads the same file rather than a translated
//! copy of it.
//!
//! # Recording
//!
//! ```sh
//! FIELDGLASS_UPDATE_CONFORMANCE=1 cargo test -p fieldglass --features conformance --no-fail-fast conformance
//! ```
//!
//! This file records `conformance/suite.json`, and the unit tests of
//! `src/conformance.rs` record the cases kept beside it, so the one
//! command records everything. `--test conformance` would record the suite
//! alone, and without `--no-fail-fast` cargo stops after the unit tests fail
//! and never reaches this file.
//!
//! The run fails afterwards on purpose: a run that re-recorded has verified
//! nothing, and an environment with the variable left set must not be able to
//! turn the suite into a no-op that re-baselines every diff it exists to catch.
//! Verify with `cargo test -p fieldglass --features conformance`, with no test
//! name filter: the filter above runs only one of this file's tests.

// `conformance` is off by default (#927). A run that forgot it stops here with
// the remedy, ahead of the unresolved import it also causes, and is never a
// skipped target that passes while checking nothing. `cargo test --workspace` has it on through
// `fieldglass-napi`'s dev-dependency.
//
// A build that declines one of the default features the suite drives has no
// suite to run, so this file is empty there and the rest of the crate's tests
// still build (#2382).
#![cfg(any(
    feature = "conformance",
    all(
        feature = "grib1",
        feature = "grib2",
        feature = "netcdf",
        feature = "geotiff",
        feature = "render",
        feature = "analysis",
        feature = "view"
    )
))]
#[cfg(not(feature = "conformance"))]
compile_error!(
    "the conformance suite needs the `conformance` feature: \
     `cargo test -p fieldglass --features conformance`"
);

use fieldglass::conformance::{
    self, Case, RecordedCase, Suite, Tolerance, cases, compare, error_codes, observe_attached,
};

/// Set to re-record rather than compare.
const UPDATE_ENV: &str = "FIELDGLASS_UPDATE_CONFORMANCE";

/// The recording, relative to this crate's manifest directory (which cargo
/// makes the working directory of a test).
const SUITE_PATH: &str = "conformance/suite.json";

/// Read a fixture named the way the suite names one: relative to `crates/`.
fn read(fixture: &str) -> Result<Vec<u8>, String> {
    let path = format!("../{fixture}");
    std::fs::read(&path).map_err(|e| format!("{path}: {e}"))
}

/// The shipped suite, parsed, with a message that says what to do when it is
/// the file rather than the code that is wrong.
fn shipped() -> Suite {
    conformance::suite().unwrap_or_else(|e| {
        panic!("{SUITE_PATH} does not parse as the current `Suite` type: {e}\nre-record with {UPDATE_ENV}=1")
    })
}

/// Rewrite the recording from a fresh run, then fail.
fn rerecord() {
    let suite = conformance::record(&read).expect("every fixture reads");
    let json = conformance::to_pretty_json(&suite).expect("the suite serializes");
    std::fs::write(SUITE_PATH, json).expect("the recording is writable");
    panic!(
        "{SUITE_PATH} rewritten from this run ({} cases). \
         Unset {UPDATE_ENV} and verify it with \
         `cargo test -p fieldglass --features conformance`, with no test name filter.",
        suite.cases.len()
    );
}

/// The suite, case by case, against `fieldglass::Session`.
///
/// This is the recording run as well: with `FIELDGLASS_UPDATE_CONFORMANCE` set
/// it rewrites the file and then fails, so re-recording can never be mistaken
/// for a green run.
#[test]
fn every_conformance_case_matches_its_recording() {
    if std::env::var_os(UPDATE_ENV).is_some() {
        rerecord();
    }
    let suite = shipped();
    assert!(
        !suite.cases.is_empty(),
        "the conformance suite is empty — it would pass while checking nothing"
    );

    let mut failures = Vec::new();
    for RecordedCase { case, expect, .. } in &suite.cases {
        let bytes = read(&case.fixture).expect("fixture");
        let attached: Vec<Vec<u8>> = case
            .args
            .attach
            .iter()
            .flatten()
            .map(|f| read(f).expect("attached fixture"))
            .collect();
        let observed = observe_attached(&bytes, &attached, case);
        for line in compare(expect, &observed, suite.tolerance) {
            failures.push(format!("{}: {line}", case.id));
        }
    }
    assert!(
        failures.is_empty(),
        "{} conformance disagreement(s):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// A case run without the files it attaches is refused, and the refusal fails
/// the comparison (#2086).
///
/// Run bare, an `icon_attached` case observes an ICON field with no grid, and
/// some of those observations agree with the recording by chance: `open`
/// counts the same messages either way. So a host that replayed the suite
/// through `observe` passed cases it never ran. Each case that attaches files
/// goes through `observe`, then through `observe_attached` one file short;
/// a case that attaches none is given a file it does not name.
#[test]
fn a_case_is_refused_without_exactly_the_files_it_attaches() {
    let suite = shipped();
    let refusal = |id: &str, expect: &serde_json::Value, observed: &serde_json::Value| {
        assert!(
            !compare(expect, observed, suite.tolerance).is_empty(),
            "{id}: run without its files, it matched its recording: {observed}"
        );
        let text = observed
            .get("refused")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_else(|| panic!("{id}: ran rather than refused: {observed}"));
        assert!(
            text.contains("observe_attached"),
            "{id}: the refusal does not name `observe_attached`: {text}"
        );
    };

    let mut attaching = Vec::new();
    for RecordedCase { case, expect, .. } in &suite.cases {
        let bytes = read(&case.fixture).expect("fixture");
        let names: Vec<Vec<u8>> = case
            .args
            .attach
            .iter()
            .flatten()
            .map(|f| read(f).expect("attached fixture"))
            .collect();
        if names.is_empty() {
            continue;
        }
        refusal(&case.id, expect, &conformance::observe(&bytes, case));
        let short = &names[..names.len() - 1];
        refusal(&case.id, expect, &observe_attached(&bytes, short, case));
        attaching.push(case.id.as_str());
    }
    // Both groups that attach: the ICON field placed by its grid, and the
    // `attach_grid` refusals, which open cleanly when run bare.
    for group in ["icon_attached/", "attach_grid/"] {
        assert!(
            attaching.iter().any(|id| id.starts_with(group)),
            "no `{group}` case was checked: {attaching:?}"
        );
    }

    // Files given to a case that names none.
    let RecordedCase { case, expect, .. } = suite
        .cases
        .iter()
        .find(|r| r.case.args.attach.is_none())
        .expect("a case that attaches nothing");
    let bytes = read(&case.fixture).expect("fixture");
    refusal(
        &case.id,
        expect,
        &observe_attached(&bytes, std::slice::from_ref(&bytes), case),
    );

    // The refusal can only fail if no recording holds its key.
    let holding: Vec<&str> = suite
        .cases
        .iter()
        .filter(|r| r.expect.get("refused").is_some())
        .map(|r| r.case.id.as_str())
        .collect();
    assert!(
        holding.is_empty(),
        "these recordings hold a `refused` observation: {holding:?}"
    );
}

/// The file must still describe exactly the cases the code names, in order.
///
/// Without this, adding a case and forgetting to re-record would leave the new
/// case simply absent — the suite would stay green while covering less, which
/// is the failure mode a data-driven gate is most prone to.
#[test]
fn the_recording_covers_exactly_the_cases_the_code_names() {
    let suite = shipped();
    let recorded: Vec<Case> = suite.cases.iter().map(|r| r.case.clone()).collect();
    let named = cases();
    assert_eq!(
        recorded.len(),
        named.len(),
        "the recording holds {} cases and the code names {} — re-record with {UPDATE_ENV}=1",
        recorded.len(),
        named.len()
    );
    for (r, n) in recorded.iter().zip(&named) {
        assert_eq!(r, n, "recorded case differs from the one the code names");
    }
}

/// Every code in the shipped list is produced by a real call in the suite, and
/// every code a suite case produced is in the list.
///
/// This is what "`Error::code()` values are pinned by the suite" means in
/// practice. A list on its own would pass while naming codes nothing can
/// reach; the cases on their own would pass while a variant quietly stopped
/// being reachable at all.
#[test]
fn every_error_code_is_both_listed_and_reachable() {
    let suite = shipped();
    assert_eq!(
        suite.error_codes,
        error_codes(),
        "the recorded error codes differ from this build's — re-record with {UPDATE_ENV}=1"
    );

    let mut seen: Vec<String> = suite
        .cases
        .iter()
        .filter_map(|r| {
            r.expect
                .get("error")
                .and_then(|e| e.get("code"))
                .and_then(|c| c.as_str())
                .map(str::to_string)
        })
        .collect();
    // `not_fetched` needs a store whose source holds part of it, and every
    // suite subject is a file a host opens from its bytes, which hold all of
    // it. So it is proved reachable through `Session` by
    // `tests/zarr_window.rs` and `tests/structured_errors.rs`, and through the
    // browser module by `crates/fieldglass-wasm/tests/node/zarr.mjs`, rather
    // than here (#1171). Named, so the exemption cannot quietly grow; when the
    // suite gains a store subject, the entry goes and a case covers it.
    const CODES_NEEDING_A_STORE: [&str; 1] = ["not_fetched"];
    seen.extend(CODES_NEEDING_A_STORE.map(str::to_string));
    // `canceled` needs a call run under a cancel flag that another thread
    // sets, which no suite case does: a case is one call, run to its end.
    // It is proved reachable through `Session` by `tests/cancel.rs`, and
    // through the addon by `fieldglass-napi`'s `off_thread.rs` tests (#1527).
    const CODES_NEEDING_A_CANCEL: [&str; 1] = ["canceled"];
    seen.extend(CODES_NEEDING_A_CANCEL.map(str::to_string));
    // `busy` needs a host call that changes a handle while an `*Async` call
    // made on it has not settled, and a `Session` has no such state: its one
    // change takes `&mut`. It is proved reachable through the addon by
    // `extension/src/test/suite/async-variants.test.ts` and through the
    // browser module by `conformance.mjs`'s `abortCalls` block (#2329).
    const CODES_NEEDING_A_PENDING_CALL: [&str; 1] = ["busy"];
    seen.extend(CODES_NEEDING_A_PENDING_CALL.map(str::to_string));
    seen.sort();
    seen.dedup();
    assert_eq!(
        seen,
        error_codes(),
        "every error code must be produced by at least one conformance case"
    );
}

/// Exactly these cases record a failure; every other one produced an answer.
///
/// The five `error/…` cases exist to prove each [`fieldglass::Error`] code is
/// reachable. The five beside them are the `degenerate` subject — a §3.20 grid
/// stating `Dx = Dy = 0`, which decodes fine and places no point, which is why
/// that fixture is in the suite. All five of its warps are refused.
///
/// `degenerate/warp/window` and `degenerate/warp/sized_window` used to answer:
/// a *manual* window gave the warp a box, and it warped through an inverse map
/// that places nothing, so both recorded a raster with every cell masked
/// (`maskOnes: 0`) and no word about why. A window says where to look, not
/// where the grid is, so they are now refused as the render path refuses the
/// grid, with the same message (#843).
///
/// `degenerate/warp/sized` says one more thing: a caller-named output raster
/// (#465) does not conjure a placement either. A size says how many pixels,
/// never where they are.
///
/// `error/unsupported` is that same refusal, on purpose: since #580 no fixture
/// in the corpus produces `unsupported` at `decode`, because both families that
/// used to — spectral and HEALPix — are synthesized onto a lat/lon grid now.
/// It is kept as a named case rather than left to `degenerate/warp/bilinear`
/// so that the code's reachability is proved by a case whose whole job that is.
///
/// The last four are the variable addressing mode's refusals (#679):
/// `error/wrong_addressing` asks a NetCDF file the message question and
/// `latlon/decode_slice` asks a GRIB file the variable one, and the `ersst`
/// slices are a selection the variable refuses and a variable past the end of
/// the list.
const CASES_THAT_RECORD_A_FAILURE: &[&str] = &[
    // Every refusal of `attach_grid`, one case each (#2083): GRIB2 with no
    // coordinates, coordinates for no field here, one half twice in a file,
    // other values for a half already attached (the same half again is no
    // refusal, #1987), bytes that are no coordinates (junk, GRIB1, a
    // NetCDF file that is no grid file), coordinates that place nothing, and
    // a session over a container of variables (NetCDF, GeoTIFF). The
    // `grid_file_*` cases are an ICON grid NetCDF file's (#1988): one for
    // another grid, one with no `clon`, one of a center other than DWD's,
    // which a grid file alone is refused for (#2256).
    "attach_grid/geotiff_session",
    "attach_grid/grib1",
    "attach_grid/grid_file_another_center",
    "attach_grid/grid_file_no_clon",
    "attach_grid/grid_file_other_grid",
    "attach_grid/junk_bytes",
    "attach_grid/netcdf",
    "attach_grid/netcdf_session",
    "attach_grid/no_coordinates",
    "attach_grid/no_matching_field",
    "attach_grid/one_half_attached_twice_with_other_values",
    "attach_grid/one_half_twice_in_a_file_with_other_values",
    "attach_grid/places_nothing",
    // BUFR (#1997): a message or field call on a session of reports, and a
    // report call on a GRIB one; a points request with a key no host
    // knows, a rank of 0, a sequence for an element, a text element, or a
    // message past the file; and a report past the file or its message.
    "bufr/error/decode_on_reports",
    "bufr/error/message_on_reports",
    "bufr/error/points/no_such_message",
    "bufr/error/points/not_an_element",
    "bufr/error/points/rank_0",
    "bufr/error/points/text",
    "bufr/error/points/unknown_key",
    "bufr/error/points_on_messages",
    "bufr/error/report/no_such_message",
    "bufr/error/report/no_such_subset",
    "bufr/error/report_messages_on_messages",
    // A pair refused because its frames differ, which says that one
    // component's GRIB_uvRelativeToGrid was not read (#2199).
    "cfgrib_lambert_winds/vectors/two_frames_flag_not_read",
    // A call on a closed handle (#1203).
    "closed/decode",
    "closed/variables",
    "degenerate/warp/bilinear",
    "degenerate/warp/nearest",
    "degenerate/warp/sized",
    "degenerate/warp/sized_window",
    "degenerate/warp/window",
    // A slice across an axis of length 0 has no cells to decode (#1425).
    "empty_record_axis/decode_slice",
    "error/decode",
    // A message with no coarse field, whole or cut short (#1785), and a display
    // range with no full-field stats to take its automatic end from (#1082).
    "error/display_prefix_without_a_pyramid",
    "error/display_without_a_pyramid",
    "error/display_without_full_stats",
    // A filter condition with nothing to compare, a filter asked of a file
    // addressed by variable, and the variable lookup's three refusals: a name
    // in two groups, a name no variable has, and a message stream (#1071).
    "error/find_messages/empty_value",
    // A level that is not a number, a step that is not a step, and a
    // typeOfLevel eccodes never gives (#2053).
    "error/find_messages/level_not_a_number",
    "error/find_messages/no_values",
    "error/find_messages/step_not_a_step",
    "error/find_messages/unknown_type_of_level",
    "error/find_messages/wrong_addressing",
    "error/invalid_option",
    // A decode options object with a key it does not read (#1075): refused,
    // where it used to decode at the file's own width.
    "error/invalid_option_decode_key",
    // A decode options object no host can read (#1073): refused with the
    // code, on every host.
    "error/invalid_option_dtype",
    // An inverted color range, refused with its `rangeRefusal` by the three
    // operations that take one (#1193).
    "error/invalid_option_range/contours",
    "error/invalid_option_range/palette",
    "error/invalid_option_range/render",
    // A colormap table sent beside a colormap name (#236): refused rather than
    // choosing one, by every host.
    "error/invalid_option_table_and_name",
    "error/message_groups/wrong_addressing",
    // A listing's two refusals (#811): an index past the end, and a file
    // addressed by variable.
    "error/message_listing/no_such_message",
    "error/message_listing/wrong_addressing",
    "error/no_such_message",
    // A truncated transfer, which is a different answer from a truncated file
    // (`error/decode` above) and the one a host can retry (#707). Reachable only
    // through `Session::open_source`, which is why it arrived with #709.
    "error/short_read",
    "error/unsupported",
    "error/unsupported_format",
    "error/unsupported_template",
    "error/variable/ambiguous",
    "error/variable/left_out_unsupported_type",
    "error/variable/no_such_variable",
    "error/variable/not_at_the_root",
    "error/variable/wrong_addressing",
    "error/wrong_addressing",
    // One decode per message of the built error-class files (#2155): damage
    // is `decode`, a valid message this build does not read `unsupported`.
    "error_class/grib1/bits_per_value_33",
    "error_class/grib1/no_grid_255",
    "error_class/grib1/no_grid_7",
    "error_class/grib2/bits_per_value_33",
    "error_class/grib2/reserved_missing_value_management",
    "error_class/grib2/reserved_spatial_differencing_order",
    "error_class/grib2/reserved_under_tables_37",
    "error_class/grib2/reserved_under_tables_38",
    // A line's refusals (#172): the ones a slice has, plus an axis to read
    // along that the variable does not have, or names in its selection, and
    // a coordinate value no step has (#1075).
    "ersst/decode_line/along_dimension_named",
    "ersst/decode_line/no_such_axis",
    "ersst/decode_line/no_such_variable",
    "ersst/decode_line/value_off_the_axis",
    "ersst/decode_slice/axis_out_of_range",
    "ersst/decode_slice/drawn_dimension",
    "ersst/decode_slice/index_past_axis",
    "ersst/decode_slice/no_such_dimension",
    "ersst/decode_slice/no_such_variable",
    "ersst/decode_slice/same_axis",
    "ersst/vector_mismatch/past_the_end",
    "ersst/vector_pairing/past_the_end",
    // A held axis of more than one step left out of a selection, and one
    // picked by a value it has no coordinate array to find (#1075).
    "geotiff_scaled/decode_line/band_left_out",
    "geotiff_scaled/decode_slice/band_by_value",
    "geotiff_scaled/decode_slice/band_left_out",
    // A GRIB2 field whose bitmap is short of its grid: `decode`, with the
    // rule its check enforces in `rule` (#2004).
    "grib2_rule/0/decode",
    // A GRIB2 grid past the point cap: `unsupported`, with the reader limit
    // the validator reports it under in `rule` (#2573).
    "grib2_rule/unsupported/decode",
    // A HEALPix message whose placement is refused: two damaged (`decode`)
    // and one this build does not place (`unsupported`) (#2119).
    "healpix_refused/0/decode",
    "healpix_refused/1/decode",
    "healpix_refused/2/decode",
    // An ICON field with no coordinates attached (#1985): its values decode,
    // and nothing places a cell, so it is not drawn, warped or contoured
    // (ADR-0019 D7); a probe answers `null`.
    "icon/contours/auto",
    "icon/contours/explicit",
    "icon/render/flipped",
    "icon/render/north_up",
    "icon/warp/bilinear",
    "icon/warp/nearest",
    "icon/warp/sized",
    "icon/warp/sized_window",
    "icon/warp/window",
    // The same field placed by its CLAT and CLON (#2083): one row of cells is
    // a list, so its cells as stored are no picture and it has no cells to
    // join. It warps (`icon_attached/warp/*`) and probes.
    "icon_attached/contours/auto",
    "icon_attached/contours/explicit",
    "icon_attached/render/flipped",
    "icon_attached/render/north_up",
    // The same field placed by its grid's NetCDF file instead (#1988), for
    // the same reason.
    "icon_grid_file/contours/auto",
    "icon_grid_file/contours/explicit",
    "icon_grid_file/render/flipped",
    "icon_grid_file/render/north_up",
    "latlon/decode_line",
    "latlon/decode_slice",
    // A slice over a 1-D coordinate holding NaN places nothing and is refused
    // as `decode` (#1172), both when every value is NaN and when one sits
    // between finite ends, or one is infinite, as one masked at its own fill
    // value is.
    "non_finite_coordinates/decode_slice/all_nan",
    "non_finite_coordinates/decode_slice/hole",
    "non_finite_coordinates/decode_slice/infinite_end",
    "non_finite_coordinates/decode_slice/masked",
    // A slice of a variable stored through a filter this build does not
    // decode, which its `unreadable` names (#1136).
    "unreadable/decode_slice",
    // Arrows refused (#2201): a pair on two grids, a u off the map's grid, and
    // a pair in two frames, asked for one or not; the NetCDF pair's two are
    // below, in order.
    "uv_frames_grib2/vectors/over_refused",
    "uv_frames_grib2/vectors/two_frames",
    "uv_frames_grib2/vectors/two_frames_asked_one",
    "uv_frames_grib2/vectors/two_grids",
    "uv_grib1/vector_pairing/past_the_end",
    "uv_grib1/vector_pairing/u_past_the_end",
    "uv_grib2/vector_pairing/past_the_end",
    "uv_grib2/vector_pairing/u_past_the_end",
    "uv_lambert/vectors/over_refused",
    "uv_lambert/vectors/two_frames",
    // A vector mismatch asked past the end of either file, on either side
    // (#1140).
    "uv_mismatch_grib1/vector_mismatch/past_the_end",
    "uv_mismatch_grib2/vector_mismatch/past_the_end",
    "uv_mismatch_grib2/vector_mismatch/u_past_the_end",
    // A view document or PNG each host must refuse alike (#1528): newer,
    // version 1, a name no list holds, an identity that does not say which
    // field, a newer writer's name, a manual window with only some of its
    // edges or none of longitude (#2791), a cut document, a cut or foreign PNG, a
    // view chunk damaged, doubled, compressed or not UTF-8, and a view
    // refused on its way into a PNG.
    "view/error/png/bad_crc",
    "view/error/png/compressed",
    "view/error/png/not_a_png",
    "view/error/png/not_utf8",
    "view/error/png/truncated",
    "view/error/png/two_views",
    "view/error/png/write_refused",
    "view/error/read/arrows_elsewhere",
    "view/error/read/blank_uri",
    "view/error/read/empty_axis",
    "view/error/read/empty_surface",
    "view/error/read/equal_range",
    "view/error/read/equal_window",
    "view/error/read/identity_wrong_type",
    "view/error/read/inverted_range",
    "view/error/read/inverted_window",
    "view/error/read/newer",
    "view/error/read/newer_writer",
    "view/error/read/not_json",
    "view/error/read/partial_surface",
    "view/error/read/partial_window",
    "view/error/read/record_v1",
    "view/error/read/short_identity",
    "view/error/read/turn_lon_window",
    "view/error/read/unknown_target",
    "zarr/left_out_v3/variable_chunk_grid",
    "zarr/left_out_v3/variable_damaged",
];

/// A case that stopped exercising its operation records a failure instead, and
/// passes for ever after.
///
/// This is the hole in a recorded suite: [`conformance::observe`] turns *any* failure into an
/// observation, so an argument dropped in a refactor, a fixture that no longer
/// decodes, or an option an operation newly rejects re-records as
/// `{"error": …}` and nothing says so. The recording still matches, the case
/// count is still right, and `every_error_code_is_both_listed_and_reachable` is
/// satisfied by the deliberate cases whatever else joins them.
///
/// Asserted in both directions, because half of it would be the same fail-open:
/// a case that starts failing has to be added here on purpose, and one that
/// stops failing — a refusal quietly becoming an answer — is a change to the
/// contract too.
#[test]
fn exactly_the_expected_cases_record_a_failure() {
    let suite = shipped();
    let mut failing: Vec<&str> = suite
        .cases
        .iter()
        .filter(|r| r.expect.get("error").is_some())
        .map(|r| r.case.id.as_str())
        .collect();
    failing.sort_unstable();
    assert_eq!(
        failing, CASES_THAT_RECORD_A_FAILURE,
        "a case that records a failure proves nothing about the operation it \
         names; add it here deliberately or find out why it stopped answering"
    );
}

/// The recorded tolerance is the one this build chose.
///
/// It is read out of the JSON and used by all three runners, so editing that
/// one line to `1e-1` would loosen every comparison in the suite at once and
/// leave nothing red — including the perturbation check below, which is
/// supposed to be the thing that proves the numbers are pinned.
#[test]
fn the_recorded_tolerance_is_the_one_this_build_chose() {
    assert_eq!(
        shipped().tolerance,
        Tolerance::default(),
        "the suite's tolerance has been edited away from this build's"
    );
}

/// The comparator rejects a recording perturbed by more than its tolerance —
/// for every case that has a real-valued leaf to perturb.
///
/// Without this the suite could be green because the comparison is loose rather
/// than because the answers agree.
#[test]
fn the_suite_would_notice_if_the_answers_moved() {
    let suite = shipped();
    // The suite's own tolerance, not this build's default: a recording that
    // widened it has to fail *here*, which is what the test above pins.
    let tol = suite.tolerance;

    // Perturb every real-valued leaf of every recorded observation by a
    // thousand times the tolerance and check each case notices.
    let mut unmoved = Vec::new();
    for RecordedCase { case, expect, .. } in &suite.cases {
        let mut perturbed = expect.clone();
        let moved = perturb(&mut perturbed);
        if !moved {
            // A case whose observation is entirely discrete (an error code, a
            // count) is pinned by exact comparison already; nothing to check.
            continue;
        }
        if compare(expect, &perturbed, tol).is_empty() {
            unmoved.push(case.id.clone());
        }
    }
    assert!(
        unmoved.is_empty(),
        "these cases accept a perturbed recording, so their numbers are not pinned: {unmoved:?}"
    );
}

/// Move every real-valued leaf well outside the tolerance. Returns whether
/// anything moved.
fn perturb(value: &mut serde_json::Value) -> bool {
    match value {
        serde_json::Value::Number(n) if n.is_f64() => {
            let Some(x) = n.as_f64() else { return false };
            let bumped = x + 1e-6 + x.abs() * 1e-6;
            match serde_json::Number::from_f64(bumped) {
                Some(m) => {
                    *n = m;
                    true
                }
                None => false,
            }
        }
        // A plain loop rather than `any`, which short-circuits: every leaf has
        // to move, or the check would only prove the *first* number is pinned.
        serde_json::Value::Array(a) => {
            let mut moved = false;
            for v in a {
                moved |= perturb(v);
            }
            moved
        }
        serde_json::Value::Object(o) => {
            let mut moved = false;
            for (_, v) in o {
                moved |= perturb(v);
            }
            moved
        }
        _ => false,
    }
}

/// Every field of a `Line` and an `AxisValues` is in its recorded observation
/// (#1575).
///
/// The observation is what every host is compared on, so a DTO field it leaves
/// out is a field a host binding can drop unnoticed. That is how `Line`'s
/// `coordinate_calendar` and `coordinate_vertical` went unobserved: the line
/// observation names its keys one by one, and nothing said it had to grow when
/// `Line` did. This compares the keys of the DTO each recorded case returns
/// with the keys recorded for it, so a field added to either type fails here
/// until the observation carries it.
///
/// A line's `values` and `mask` are recorded under other names, as `dtype`,
/// `len` and `points`, and `maskLen` and `maskOnes`.
#[test]
fn every_line_and_axis_field_is_observed() {
    use conformance::Op;

    let mut checked = [0usize; 2];
    for RecordedCase { case, expect, .. } in &shipped().cases {
        let (Op::DecodeLine | Op::AxisValues) = case.op else {
            continue;
        };
        if expect.get("error").is_some() {
            continue;
        }
        let session = fieldglass::Session::open(read(&case.fixture).expect("the fixture reads"))
            .expect("a case that recorded an answer opens");
        let args = &case.args;
        let (variable, dim) = (
            args.variable.expect("the case names a variable"),
            args.along_dim.expect("the case names an axis"),
        );
        let (dto, renamed): (serde_json::Value, &[&str]) = if case.op == Op::DecodeLine {
            checked[0] += 1;
            let line = session
                .decode_line(
                    variable,
                    dim,
                    args.selection
                        .as_ref()
                        .expect("the case holds its selection"),
                    &fieldglass::DecodeOptions::new(fieldglass::Dtype::Auto),
                )
                .expect("a case that recorded a line reads one");
            (
                serde_json::to_value(line).expect("a line serializes"),
                &["values", "mask"],
            )
        } else {
            checked[1] += 1;
            let axis = session
                .axis_values(variable, dim)
                .expect("a case that recorded an axis reads one");
            (serde_json::to_value(axis).expect("an axis serializes"), &[])
        };
        let unobserved: Vec<&String> = dto
            .as_object()
            .expect("the DTO is an object")
            .keys()
            .filter(|k| !renamed.contains(&k.as_str()) && expect.get(k.as_str()).is_none())
            .collect();
        assert!(
            unobserved.is_empty(),
            "{}: the observation leaves out {unobserved:?}, so no host is held to them",
            case.id
        );
    }
    // Both kinds, and the lines that carry a calendar and an orientation.
    assert!(
        checked[0] >= 8 && checked[1] == 22,
        "{checked:?} lines and axes were checked: at least 8 lines and the 22 axis cases"
    );
}

// ---------------------------------------------------------------------------
// The per-grid answers agree with the operations (#945)
// ---------------------------------------------------------------------------

/// The field's values, masked cells as `None`, in raster order.
fn optional_values(field: &fieldglass::Field) -> Vec<Option<f64>> {
    let dense: Vec<f64> = match &field.values {
        fieldglass::Values::F64(v) => v.clone(),
        fieldglass::Values::F32(v) => v.iter().map(|&x| f64::from(x)).collect(),
        other => panic!("a values width this test does not read: {other:?}"),
    };
    field
        .mask
        .iter()
        .zip(dense)
        .map(|(&m, v)| (m == 1).then_some(v))
        .collect()
}

/// Each of [`fieldglass::GridSupport`]'s answers for `field`, against what
/// the operation it describes does with the field.
///
/// Contours and arrows are asked on the source view and on two maps, because a
/// host offers the toggle once for every target. The arrows pair the field with
/// itself, which lines up by construction, so a refusal can only be the grid's.
fn assert_support_agrees(session: &fieldglass::Session, field: &fieldglass::Field, what: &str) {
    use fieldglass::render::{
        RenderOptions, VectorOptions, contour_polylines, vector_polylines, zonal_mean,
    };

    let supports = field.georef.supports;
    let source = field.source();
    let values = optional_values(field);
    for projection in ["source", "equirectangular", "mollweide"] {
        if projection != "source" && !field.georef.reprojectable {
            // The projection picker offers no map for this grid.
            continue;
        }
        let mut options = RenderOptions::default();
        options.projection = projection.parse().expect("a projection");
        let contours = contour_polylines(&source, &values, &options, None);
        assert_eq!(
            supports.contours,
            contours.is_ok(),
            "{what}: supports.contours = {} but contour_polylines on {projection} gave {contours:?}",
            supports.contours,
        );
        let arrows = vector_polylines(
            &source,
            &values,
            &source,
            &values,
            &options,
            &VectorOptions::default(),
        );
        assert_eq!(
            supports.vectors,
            arrows.is_ok(),
            "{what}: supports.vectors = {} but vector_polylines on {projection} gave {:?}",
            supports.vectors,
            arrows.as_ref().err(),
        );
    }
    let long = session.field_csv(&source, &values, fieldglass::CsvFormat::Long);
    assert_eq!(
        supports.long_csv,
        long.is_ok(),
        "{what}: supports.long_csv = {} but the long CSV gave {:?}",
        supports.long_csv,
        long.as_ref().err(),
    );
    let zonal = zonal_mean(&source, &values, None, None);
    assert_eq!(
        supports.zonal_mean,
        zonal.is_ok(),
        "{what}: supports.zonal_mean = {} but zonal_mean gave {:?}",
        supports.zonal_mean,
        zonal.as_ref().err(),
    );
    assert_bilinear_agrees(&source, &values, field, what);
    // The cells as stored, through the session and through the pipeline the
    // Node addon paints its `source` target with (#2083).
    let painted = session.render(
        field,
        &fieldglass::PaletteOptions::default(),
        fieldglass::Orientation::NorthUp,
    );
    assert_eq!(
        supports.source_view,
        Some(painted.is_ok()),
        "{what}: supports.source_view = {:?} but render gave {:?}",
        supports.source_view,
        painted.as_ref().err(),
    );
    if field.georef.check_drawable().is_ok() {
        let projected = fieldglass::render::project(
            &source,
            &values,
            &fieldglass::render::RenderOptions::default(),
        );
        assert_eq!(
            supports.source_view,
            Some(projected.is_ok()),
            "{what}: supports.source_view = {:?} but the source target gave {:?}",
            supports.source_view,
            projected.as_ref().err(),
        );
    }
}

/// `supports.bilinear` says whether choosing bilinear changes the map (#1225):
/// the warp's summary names the method it used, and the picture differs from
/// nearest's exactly when it blends. A grid that does not reproject has no warp
/// and takes no Resampling choice.
///
/// Drawn on Mollweide, not Equirectangular: a global lat/lon grid on an
/// equirectangular raster of its own shape puts every pixel on a cell center,
/// where a blend is that cell, so the two pictures can agree there for a
/// reason that is the target's, not the grid's.
fn assert_bilinear_agrees(
    source: &fieldglass::render::Source<'_>,
    values: &[Option<f64>],
    field: &fieldglass::Field,
    what: &str,
) {
    use fieldglass::render::{RenderOptions, project};

    let supports = field.georef.supports;
    if !field.georef.reprojectable {
        // Asked of the geometry alone, not the scan: a lat/lon grid scanned
        // east to west keeps `bilinear` and a host reads `reprojectable` too.
        // A geometry that places nothing never warps.
        if matches!(
            field.georef.geometry,
            fieldglass::GridGeometry::Unsupported { .. }
        ) {
            assert!(
                !supports.bilinear,
                "{what}: no warp, so nothing to resample"
            );
        }
        return;
    }
    let draw = |resampling: &str| {
        let mut options = RenderOptions::default();
        options.projection = fieldglass::Projection::Mollweide;
        options.resampling = resampling.parse().expect("a resampling");
        project(source, values, &options)
            .unwrap_or_else(|e| panic!("{what}: a reprojectable grid warps: {e}"))
    };
    let (nearest, bilinear) = (draw("nearest"), draw("bilinear"));
    assert_eq!(
        bilinear.summary.ends_with("(bilinear)"),
        supports.bilinear,
        "{what}: supports.bilinear = {} but the warp said {:?}",
        supports.bilinear,
        bilinear.summary,
    );
    let same = nearest.values == bilinear.values && nearest.mask == bilinear.mask;
    assert_eq!(
        !same,
        supports.bilinear,
        "{what}: supports.bilinear = {} but bilinear {} the picture",
        supports.bilinear,
        if same { "left unchanged" } else { "changed" },
    );
}

/// Every field the conformance suite addresses: its `GridSupport` says what
/// the four operations do with it, and a message's answer before decoding is
/// the decoded field's (#945).
///
/// The suite is the set every host is held to, so this is "the flag agrees
/// with `projectContours` for every recorded case". It is not vacuous: the
/// suite holds a grid that takes all four (lat/lon), one that takes no zonal
/// mean (rotated lat/lon), and one that takes none (the degenerate polar
/// stereographic grid), and the tallies below say so. Bilinear has both sides
/// too: the MiRS swath is a list of cell centers, which the warp draws nearest
/// (#1225).
#[test]
fn grid_support_agrees_with_the_operations_for_every_field_in_the_suite() {
    use conformance::Op;

    let mut seen = std::collections::BTreeSet::new();
    let mut tally = [[0usize; 2]; 6];
    for case in cases() {
        // The corrupt-input cases address a field that does not open.
        if case.args.truncate.is_some() || case.args.short_read.is_some() {
            continue;
        }
        let Ok(bytes) = read(&case.fixture) else {
            continue;
        };
        let Ok(mut session) = fieldglass::Session::open(bytes) else {
            continue;
        };
        // The files a case attaches place its field (#420), and a case that
        // attaches none of its own grid is the unplaced field's.
        let mut attached = String::new();
        for more in case.args.attach.iter().flatten() {
            attached.push_str(&format!("+{more}"));
            if session
                .attach_grid(read(more).expect("an attached fixture"))
                .is_err()
            {
                attached.push('!');
            }
        }
        let options = fieldglass::DecodeOptions::new(fieldglass::Dtype::F64);
        let (key, field) = match case.op {
            Op::DecodeSlice => {
                let (Some(variable), Some(y), Some(x), Some(selection)) = (
                    case.args.variable,
                    case.args.y_dim,
                    case.args.x_dim,
                    case.args.selection.clone(),
                ) else {
                    continue;
                };
                let key = format!("{}#{variable}/{y}/{x}/{selection:?}", case.fixture);
                (
                    key,
                    session.decode_slice(variable, y, x, &selection, &options),
                )
            }
            _ if session.addressing() == fieldglass::Addressing::Messages => {
                let key = format!("{}{attached}#{}", case.fixture, case.args.index);
                (key, session.decode(case.args.index, &options))
            }
            _ => continue,
        };
        // A field that does not decode has no grid to ask about.
        let Ok(field) = field else { continue };
        if !seen.insert(key.clone()) {
            continue;
        }
        if session.addressing() == fieldglass::Addressing::Messages {
            let info = session
                .message(case.args.index)
                .expect("a decoded message has its info");
            assert_eq!(
                info.supports, field.georef.supports,
                "{key}: the message list's answer is the decoded field's"
            );
        }
        assert_support_agrees(&session, &field, &key);
        let s = field.georef.supports;
        for (k, on) in [
            s.contours,
            s.vectors,
            s.long_csv,
            s.zonal_mean,
            s.bilinear,
            s.source_view == Some(true),
        ]
        .into_iter()
        .enumerate()
        {
            tally[k][usize::from(on)] += 1;
        }
    }
    assert!(
        seen.len() >= 12,
        "only {} fields in the suite decoded",
        seen.len()
    );
    for (k, name) in [
        "contours",
        "vectors",
        "long_csv",
        "zonal_mean",
        "bilinear",
        "source_view",
    ]
    .iter()
    .enumerate()
    {
        assert!(
            tally[k][0] > 0 && tally[k][1] > 0,
            "the suite should hold a field that takes {name} and one that does not: {:?}",
            tally[k]
        );
    }
}

/// A space view is placed and reprojects, and takes none of the four, because
/// the library has no forward map for the family yet, whatever the extent
/// (#945, #979). Every committed space view is a sector wholly on the Earth, so
/// the reason is the family gate and not missing positions, and the three
/// refusals below say so.
#[test]
fn a_space_view_is_placed_and_takes_no_point_operation() {
    for file in [
        "fieldglass-netcdf/tests/fixtures/goes_geostationary.nc",
        "fieldglass-netcdf/tests/fixtures/goes_geostationary_classic.nc",
        "fieldglass-netcdf/tests/fixtures/goes_geostationary_metres.nc",
        "fieldglass-netcdf/tests/fixtures/goes16_abi_cmip.nc",
    ] {
        let session = fieldglass::Session::open(read(file).expect("fixture")).expect("opens");
        // The image is the last two axes (`y`, `x`) of the first variable with
        // two: a satellite file carries no CF axis hint for a scan angle.
        let variable = session
            .variables()
            .into_iter()
            .find(|v| v.dims.len() >= 2)
            .unwrap_or_else(|| panic!("{file} has a variable to draw"));
        let rank = u32::try_from(variable.dims.len()).expect("a handful of axes");
        let (y, x) = (rank - 2, rank - 1);
        let indices = fieldglass::Selection::from_indices(
            &variable.dims,
            &[y, x],
            &vec![0; variable.dims.len()],
        )
        .expect("one index per axis");
        let field = session
            .decode_slice(
                variable.index,
                y,
                x,
                &indices,
                &fieldglass::DecodeOptions::new(fieldglass::Dtype::F64),
            )
            .expect("decodes");
        assert_eq!(field.georef.kind, "space_view", "{file}");
        assert_eq!(
            field.georef.placement,
            fieldglass::Placement::Placed,
            "{file}"
        );
        assert!(field.georef.reprojectable, "{file}");
        // None of the four point operations. Its warp still blends: a space
        // view is a formula grid, not a list of cell centers (#1225).
        let mut blends_only = fieldglass::GridSupport::default();
        blends_only.bilinear = true;
        // And it paints as stored, in its own scan angles.
        blends_only.source_view = Some(true);
        assert_eq!(field.georef.supports, blends_only, "{file}");
        assert_support_agrees(&session, &field, file);
        assert_refusals_name_the_family(&session, &field, file);
    }
}

/// What a host's note says for a placed grid that takes no point operation
/// must be what the operation itself says (#979): the family is not supported
/// yet, not that some of the grid's points have no position. Every committed
/// space view is a sector wholly on the Earth, so a "no position" reason would
/// be false for all of them.
fn assert_refusals_name_the_family(
    session: &fieldglass::Session,
    field: &fieldglass::Field,
    what: &str,
) {
    use fieldglass::render::{RenderOptions, VectorOptions, contour_polylines, vector_polylines};

    let source = field.source();
    let values = optional_values(field);
    let options = RenderOptions::default();
    let contours = contour_polylines(&source, &values, &options, None)
        .expect_err("a space view takes no contours")
        .message();
    let arrows = vector_polylines(
        &source,
        &values,
        &source,
        &values,
        &options,
        &VectorOptions::default(),
    )
    .expect_err("a space view takes no arrows")
    .message();
    let long = session
        .field_csv(&source, &values, fieldglass::CsvFormat::Long)
        .expect_err("a space view takes no long CSV")
        .message();
    for (op, message) in [
        ("contours", contours),
        ("arrows", arrows),
        ("long CSV", long),
    ] {
        assert!(
            message.contains("\"space_view\"") && message.contains("(only "),
            "{what}: the {op} refusal should name the family: {message}"
        );
        assert!(
            !message.contains("no position"),
            "{what}: the {op} refusal should not blame missing positions: {message}"
        );
    }
}
