//! This host, run through the ADR-0006 conformance suite (#573).
//!
//! The suite lives in `fieldglass` as data (`conformance/suite.json`) and its
//! reference runner drives `Session`. This one drives **the `Handle` the
//! extension actually calls** — the same dispatch its JavaScript methods run,
//! through their Rust twins — and checks it produces the same observations.
//! That is the whole point of decision 3: a rule about "hosts are thin
//! bindings" is a rule about code review until a second implementation has to
//! agree with the first.
//!
//! # What this runner covers, and what it cannot yet
//!
//! Since #1073 this host's `Handle` has the browser module's shape for opening,
//! listing and decoding, so those ops are compared call for call:
//!
//! | suite op | napi call | compared |
//! |---|---|---|
//! | `open` | `open(bytes)`, `format()`, `addressing()`, `count()` | which format accepted the bytes, how it is addressed, and the message count |
//! | `message` | `message(i)` | the whole `MessageInfo`, key for key, as the addon hands it to JavaScript (#574) |
//! | `decode` | `decode(i, { dtype })` | width, raster shape, value count, mask sum, stats, the sampled cells |
//! | `render` | `renderGrid(i, …)` with `projection: "source"` | raster shape, RGBA length, opaque count, the sampled pixels, and the color range it reports (#1156) |
//! | `variables` | `variables()` | each variable's name, axes, element type and detected image axes, in order |
//! | `dimensions` | `metadata().dimensions` | every dimension's name and length |
//! | `left_out` | `leftOut()` | every array left out, with its reason and `cause` (#1073) |
//! | `undrawable` | `undrawable()` | every array no map is drawn from, with its reason and `cause` (#1073) |
//! | `decode_slice` | `decodeSlice({ variable, yDim, xDim, selection }, { dtype })` | as `decode` |
//! | `decode_line` | `decodeLine({ variable, alongDim, selection }, { dtype })` | the line's values, mask, labels, coordinates, their calendar, dates and vertical orientation, and stats; every key but `dtype` |
//! | `axis_values` | `axisValues(variable, dim)` | the whole `AxisValues`, key for key: coordinates, `units`, `calendar`, `dates`, `vertical` and `coordinatesWithGaps` (#1575, #1033, #2535) |
//! | `message_listing` | `messageListing(i)` | the whole `MessageListing`, key for key, with no projection (#811) |
//! | `vector_mismatch` | `vectorMismatch(u, v)` | the whole `VectorMismatch`, key for key, with no projection (#1140) |
//! | `find_messages` | `findMessages(filter)` | the indices it keeps, in order (#1071) |
//! | `variable` | `variable(name)` | the whole `VariableInfo`, key for key, with no projection, or the refusal's code (#1071) |
//! | `message_groups` | `messageGroups()` | every `MessageGroup`, key for key, with no projection (#2292) |
//! | `attach_grid` | `attachGrid(bytes)` of each attached file | the last one's whole `GridAttachment`, key for key, with no projection (#2282) |
//! | `decode_display` | `decodeDisplay(i, { reduction })` | raster shape, reduction, the derived `Georef`, value count, mask sum, the sampled cells (#1082) |
//! | `decode_display` with `truncate` | `decodeDisplayPrefix(bytes, { reduction })` | as `decode_display` (#1785) |
//! | `render_display` | `renderDisplayGrid(display, stats, …)` with `projection: "source"`, the stats `decode` returns | as `render` |
//! | `vectors` | `projectVectors(pair, …)` with `projection: "source"` | the frame the arrows were drawn in, what it rests on and the note on it, and their pairing, or the refusal of the pair (#2201); not the arrows, which this host draws in raster pixels and the suite records in degrees |
//! | the error cases | the same calls | that the call fails, and on the same input |
//!
//! The ops in `UNPROJECTED` are compared with no projection, as each answer
//! is the DTO whole: a key this host drops or adds, at any depth, is a
//! disagreement.
//!
//! `variables()` is the API's own `VariableInfo` list on both hosts since
//! #1073, compared whole, `index` and `units` included, and a slice case's
//! `variable` is that position on both: no translation between the two.
//!
//! The `decode` row is the one that has caught a real host divergence: the
//! GRIB decode used to take the raw path while every other call resolved, so a
//! spectral or HEALPix message failed here and answered everywhere else. It
//! resolves now (#580), and those cases are the first in the suite to pin the
//! synthesized grid across two bindings.
//!
//! `warp`, `palette`, `probe`, `probe_message`, `full_detail`, `contours`,
//! `combine`, `warp_display` and `palette_display` are **not** compared:
//!
//! * the probes — this host's `probePixel` reads an output *pixel*; the suite
//!   probes a geographic point. Two different questions, not two answers to
//!   one. The same holds for the combined-probe cases recorded beside the
//!   suite in `fieldglass/conformance/probe_combined.json` (#815), which this
//!   runner does not read. They stay beside the suite until a follow-up moves
//!   them into `Op`, because their arguments need a design choice: a second
//!   message and a second fixture, which `Case` and `Args` have no field for.
//!   This host's combined probe is `probePixel` over a
//!   combined target. It reads its full-detail value by the umbrella's
//!   `combine_full_detail`, the rule `Session::probe_combined` answers by.
//! * the rest — this host's pipeline does the warp and the palette inside
//!   `renderGrid`, returns contours as projected polylines, and combines inside
//!   the same call, so there is no warped raster, palette or combined *field*
//!   to compare. The characterization golden records `renderGrid`, `probePixel`
//!   and `projectContours` over combined targets across the whole corpus, and
//!   `combine::tests` in `fieldglass` pins the alignment gate itself.
//!
//! # A key this host leaves out
//!
//! The comparison projects the recording onto the keys this host answers, so
//! that a DTO this host answers in part is compared on what it does answer.
//! That projection would also hide a key the binding *dropped*. For the ops in
//! `ANSWERED_WHOLE`, every recorded key must be answered, less the ones that
//! table names, so a binding that loses `coordinateCalendar` or `calendar`
//! fails rather than being compared on less (#1575).
//!
//! The row `every_comparable_op_is_actually_compared` keeps that list honest:
//! it is the *only* place the skip is stated, so an op that becomes comparable
//! and is not added fails here.
//!
//! # Errors are compared with their code
//!
//! `Error::code()` is the stable half of the API contract. Every refusal this
//! `Handle` throws carries it (#1073, #1203), as the browser module's do. An
//! error observation is every property the thrown error carries, by the
//! function `throw` sets them from, less its prose: `detail` dropped, and
//! `hasMessage` and `hasHelp` for `message` and `help` (#2144). It is compared
//! whole, so a field a host drops or renders differently, such as the calls a
//! `wrong_addressing` refusal names, is a disagreement. A refusal that arrives
//! without a code is a disagreement, not a bare failure.

use super::*;
use fieldglass::Selection;
use fieldglass::conformance::{self, Args, Case, Op, RecordedCase, Tolerance, sample_indices};
use serde_json::{Value, json};

/// The suite ops this runner compares, and the ops it skips with the reason.
///
/// Every op in the suite must appear in exactly one of the two lists, which is
/// what stops an op quietly falling out of coverage.
const COMPARED: &[Op] = &[
    Op::Open,
    Op::Message,
    Op::Decode,
    Op::Render,
    Op::Variables,
    Op::Dimensions,
    Op::VectorPairing,
    Op::LeftOut,
    Op::Undrawable,
    Op::DecodeSlice,
    Op::DecodeLine,
    // One axis's coordinates (#1575): `axisValues`, compared whole.
    Op::AxisValues,
    // A message as a list shows it (#811), and whether a u and a v belong
    // together (#1140): both compared whole, with no projection.
    Op::MessageListing,
    Op::VectorMismatch,
    // Messages and variables found by name (#1071).
    Op::FindMessages,
    Op::Variable,
    // A GRIB file's messages grouped into hypercubes (#2292).
    Op::MessageGroups,
    // What an attach passed over (#2282).
    Op::AttachGrid,
    // A field decoded to draw (#1082): `decodeDisplay`, and its render through
    // `renderDisplayGrid` in the source projection.
    Op::DecodeDisplay,
    Op::RenderDisplay,
    // A view read from a document or a PNG, and written into one (#1528):
    // `readView`, `viewInPng` and `pngWithView`, compared whole.
    Op::ReadView,
    Op::ViewInPng,
    Op::PngWithView,
    // A BUFR file's reports and points (#1997): `reportMessages`, `report`,
    // `reportElements`, `featureTypes` and `points`, compared whole.
    Op::ReportMessages,
    Op::Report,
    Op::ReportElements,
    Op::FeatureTypes,
    Op::Points,
    // What the reader read past, a file validated, and the rule table
    // (#2004): `findings`, `validateGrib2` and `rules`, compared whole.
    Op::Findings,
    Op::ValidateGrib2,
    Op::Rules,
    // Arrows from two fields (#2201): `projectVectors`, compared on the frame,
    // its basis and note (#2199), the pairing and every refusal.
    Op::Vectors,
];

/// The ops this host answers with the API's own DTO, so the recording is
/// compared as it stands rather than projected onto this host's keys: a key
/// dropped or added at any depth is a disagreement.
const UNPROJECTED: &[Op] = &[
    Op::MessageListing,
    Op::VectorMismatch,
    Op::FindMessages,
    Op::Variable,
    Op::MessageGroups,
    Op::AttachGrid,
    Op::ReadView,
    Op::ViewInPng,
    Op::PngWithView,
    Op::ReportMessages,
    Op::Report,
    Op::ReportElements,
    Op::FeatureTypes,
    Op::Points,
    Op::Findings,
    Op::ValidateGrib2,
    Op::Rules,
];

/// The ops whose recorded keys this host answers every one of, each with the
/// keys it is excused from and why.
///
/// `projected` drops a recorded key the host does not answer, which is right
/// for an op this host answers in part and wrong for one it answers whole: a
/// binding that dropped a field would be compared on less and pass. So for
/// these, a recorded key missing from the observation is a failure.
const ANSWERED_WHOLE: &[(Op, &[&str])] = &[
    // `LineResult` reports no width: every line crosses as numbers.
    (Op::DecodeLine, &["dtype"]),
    (Op::AxisValues, &[]),
];

/// The recorded keys `observed` leaves out that its op is answered whole for,
/// one line each. Empty for an error recording, which is compared whole anyway.
fn unanswered(op: Op, reference: &Value, observed: &Value) -> Vec<String> {
    let Some((_, excused)) = ANSWERED_WHOLE.iter().find(|(o, _)| *o == op) else {
        return Vec::new();
    };
    let (Some(r), Some(o)) = (reference.as_object(), observed.as_object()) else {
        return Vec::new();
    };
    if r.contains_key("error") {
        return Vec::new();
    }
    r.keys()
        .filter(|k| !excused.contains(&k.as_str()) && !o.contains_key(*k))
        .map(|k| format!("$: this host does not answer `{k}`"))
        .collect()
}

/// Skipped ops and why — see the module docs for the long form.
const SKIPPED: &[(Op, &str)] = &[
    (Op::Warp, "napi has no warp-without-paint operation"),
    (Op::Palette, "napi has no palette-as-data operation"),
    (
        Op::Probe,
        "napi's `probePixel` reads a pixel, the suite probes a point",
    ),
    (
        Op::ProbeMessage,
        "napi's `probePixel` reads a pixel, the suite probes a point; its two-value spectral \
         probe (#637) is pinned by `lib.rs` tests and the characterization golden's T383 rows",
    ),
    (
        Op::FullDetail,
        "napi's `probePixel` reads a pixel, the suite probes a point; its full-detail value \
         rides on the pixel probe, pinned with `ProbeMessage`'s",
    ),
    (
        Op::Contours,
        "napi returns projected polylines, not grid-space isolines",
    ),
    (
        Op::Combine,
        "napi has no combine-without-render operation; `renderGrid` paints a combined target \
         in the same call (#574)",
    ),
    (
        Op::WarpDisplay,
        "napi has no warp-without-paint operation; `renderDisplayGrid` warps inline on a \
         reprojection target, as `renderGrid` does",
    ),
    (
        Op::PaletteDisplay,
        "napi has no palette-as-data operation, for a display grid or any other",
    ),
];

/// Read a fixture the way the suite names one: relative to `crates/`.
fn read(fixture: &str) -> Vec<u8> {
    let path = format!("../{fixture}");
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The suite's palette knobs, as this host's `RenderOptions` states them.
///
/// Every field is written out, matching the suite's own rule: a case whose
/// meaning moved when a default moved would fail on the wrong commit.
fn render_options(args: &Args) -> RenderOptions {
    RenderOptions {
        projection: "source".to_string(),
        projection_preset: None,
        center_lat: None,
        center_lon: None,
        resampling: "nearest".to_string(),
        orientation: Some(args.orientation.unwrap_or_default().as_str().to_string()),
        range_min: args.range_min,
        range_max: args.range_max,
        range_center: None,
        bounds_lat_min: None,
        bounds_lat_max: None,
        bounds_lon_min: None,
        bounds_lon_max: None,
        colormap: args.colormap.clone(),
        colormap_table: args.colormap_table.clone(),
        reverse_colormap: args.reversed,
        scale_mode: args.scale.map(|s| s.as_str().to_string()),
        width: None,
        height: None,
    }
}

/// `decode`'s options for a case, as JavaScript would send them.
fn decode_options(args: &Args) -> Option<Value> {
    Some(
        args.decode_options
            .clone()
            .unwrap_or_else(|| json!({ "dtype": args.dtype })),
    )
}

/// `decodeDisplay`'s options for a case, as JavaScript would send them.
fn display_options(args: &Args) -> Option<Value> {
    Some(json!({ "reduction": args.reduction.unwrap_or(0), "dtype": args.dtype }))
}

/// A decoded field in the shape `fieldglass::conformance`'s field observation
/// takes, for the keys this host's object answers.
fn decoded_value(grid: &DecodedGrid) -> Value {
    let values: Vec<f64> = match &grid.values {
        napi::Either::A(v) => v.iter().map(|&x| f64::from(x)).collect(),
        napi::Either::B(v) => v.to_vec(),
    };
    let mask: &[u8] = &grid.mask;
    let samples: Vec<Value> = sample_indices(values.len())
        .into_iter()
        .map(|i| {
            let present = mask.get(i).copied().unwrap_or(0) == 1;
            json!({
                "i": i,
                // A masked cell's value is not data; read the mask first, the
                // way the DTO's own doc tells a host to.
                "v": present.then(|| values[i]),
                "m": usize::from(present),
            })
        })
        .collect();
    json!({
        "dtype": grid.dtype,
        "len": values.len(),
        "maskLen": mask.len(),
        "maskOnes": mask.iter().filter(|&&m| m == 1).count(),
        "ni": grid.ni,
        "nj": grid.nj,
        "stats": grid.stats,
        "samples": samples,
    })
}

/// A painted raster in the suite's render observation shape.
fn raster_value(raster: &RenderedGrid) -> Value {
    let rgba: &[u8] = &raster.rgba;
    let pixels: Vec<Value> = sample_indices(rgba.len() / 4)
        .into_iter()
        .map(|p| json!({ "i": p, "rgba": rgba[p * 4..p * 4 + 4].to_vec() }))
        .collect();
    json!({
        "width": raster.width,
        "height": raster.height,
        "rgbaLen": rgba.len(),
        "opaque": rgba.as_chunks::<4>().0.iter().filter(|p| p[3] == 255).count(),
        "pixels": pixels,
        // The range the render reports (#1156), which the browser host reports
        // too: in the source projection a pixel is a cell, so the counts are
        // the source grid's, as `Session::render`'s are.
        "range": raster.range,
    })
}

/// What this host answers for one case, in the suite's own observation shape.
///
/// `None` means "this op is not comparable through this binding"; a failure
/// becomes the error observation, exactly as the reference runner's does.
fn observe(case: &Case) -> Option<Value> {
    if !COMPARED.contains(&case.op) || !asks_the_same_question(case) {
        return None;
    }
    let bytes = read(&case.fixture);
    let bytes = match case.args.truncate {
        Some(n) => &bytes[..n.min(bytes.len())],
        None => &bytes[..],
    };
    // The start of a message streaming in (#1785): there is no handle to open
    // on it, so the field comes from the module's prefix decode.
    if case.op == Op::DecodeDisplay && case.args.truncate.is_some() {
        let observed = crate::decode_display_prefix(bytes.to_vec(), display_options(&case.args))
            .and_then(|display| display_value(&display));
        return Some(observed.unwrap_or_else(|e| refusal(&e)));
    }

    // A file validated, and the rule table (#2004): the module's own
    // functions, with no handle opened.
    match case.op {
        Op::ValidateGrib2 => {
            return Some(crate::validate_grib2(bytes.to_vec()).unwrap_or_else(|e| refusal(&e)));
        }
        Op::Rules => return Some(crate::rules().unwrap_or_else(|e| refusal(&e))),
        _ => {}
    }

    // A view document or a PNG (#1528): the module's own functions, with no
    // handle opened.
    let view = match case.op {
        Op::ReadView => Some(crate::view_of_text(&String::from_utf8_lossy(bytes))),
        Op::ViewInPng => Some(crate::view_of_png(bytes).map(|view| json!({ "view": view }))),
        Op::PngWithView => {
            let sent = case.args.view.clone().unwrap_or(Value::Null);
            Some(crate::with_view(bytes, &sent).and_then(|png| {
                Ok(json!({ "length": png.len(), "view": crate::view_of_png(&png)? }))
            }))
        }
        _ => None,
    };
    if let Some(observed) = view {
        return Some(observed.unwrap_or_else(|e| refusal(&e)));
    }

    let handle = match crate::Handle::from_vec(bytes.to_vec()) {
        Ok(handle) => handle,
        Err(e) => return Some(refusal(&e)),
    };
    // The files the case attaches, in order, as a host hands over a grid's
    // CLAT and CLON (#420).
    // What the last returns, as the addon hands it to JavaScript (#2282).
    let mut last_attached = Value::Null;
    for more in case.args.attach.iter().flatten() {
        match handle.attach_grid(read(more)) {
            Ok(attached) => last_attached = attached,
            Err(e) => return Some(refusal(&e)),
        }
    }
    // A call on a handle the caller closed (#1203).
    if case.args.closed == Some(true) {
        handle.close();
    }
    let args = &case.args;

    let observed = match case.op {
        Op::Open => (|| -> Result<Value, RenderError> {
            Ok(json!({
                "format": handle.format()?,
                "addressing": handle.addressing()?,
                "count": handle.count()?,
            }))
        })(),
        Op::Message => handle.message(args.index).map(|mut info| {
            // The suite leaves `geometry` out of every `Georef` it records: it
            // is `core`'s tagged enum and outside the host contract.
            if let Some(grid) = info.get_mut("grid").and_then(Value::as_object_mut) {
                grid.remove("geometry");
            }
            info
        }),
        Op::Decode => handle
            .decode(args.index, decode_options(args))
            .map(|grid| decoded_value(&grid)),
        Op::Render => handle
            .render_grid(json!(args.index), render_options(args))
            .map(|raster| raster_value(&raster)),
        Op::Variables => handle
            .variables()
            .and_then(|variables| to_js(serde_json::to_value(variables))),
        Op::Dimensions => handle.dimensions(),
        Op::VectorPairing => handle.vector_pairing(args.index, args.index_v),
        Op::LeftOut => handle.left_out(),
        Op::Findings => handle.findings(),
        Op::Undrawable => handle.undrawable(),
        Op::DecodeSlice => {
            let variable = args.variable;
            handle
                .decode_slice(
                    json!({
                        "variable": variable,
                        "yDim": args.y_dim,
                        "xDim": args.x_dim,
                        "selection": args.selection,
                    }),
                    decode_options(args),
                )
                .map(|grid| decoded_value(&grid))
        }
        Op::DecodeLine => {
            let variable = args.variable;
            handle
                .decode_line(
                    json!({
                        "variable": variable,
                        "alongDim": args.along_dim,
                        "selection": args.selection,
                    }),
                    decode_options(args),
                )
                .map(|line| line_value(&line))
        }
        // The `AxisValues` exactly as the addon hands it to JavaScript, so a
        // key the binding drops is missing here too.
        Op::AxisValues => handle.axis_values(
            args.variable
                .expect("an axisValues case names its variable"),
            args.along_dim.expect("an axisValues case names its axis"),
        ),
        // Both exactly as the addon hands them to JavaScript.
        Op::MessageListing => handle.message_listing(args.index),
        Op::VectorMismatch => handle.vector_mismatch(args.index, args.index_v),
        // The filter as JavaScript sends it, and the name.
        Op::FindMessages => handle
            .find_messages(serde_json::to_value(&args.filter).expect("a filter serializes"))
            .map(|kept| json!(kept)),
        Op::Variable => handle.variable(args.name.as_deref().expect("a variable case names it")),
        // Exactly as the addon hands it to JavaScript (#2292).
        Op::MessageGroups => handle.message_groups(),
        Op::AttachGrid => Ok(last_attached),
        // A BUFR file's (#1997), each exactly as the addon hands it to
        // JavaScript, and the points request as JavaScript sends it.
        Op::ReportMessages => handle.report_messages(),
        Op::Report => handle.report(
            args.index,
            args.subset.expect("a report case names its subset"),
        ),
        Op::ReportElements => handle.report_elements(),
        Op::FeatureTypes => handle.feature_types(),
        Op::Points => handle.points(args.points.clone().unwrap_or(Value::Null)),
        // The pair as JavaScript sends it, drawn on the source projection;
        // the observation is the keys this host and the suite share.
        Op::Vectors => {
            let pair = args
                .vector_pair
                .as_ref()
                .expect("a vectors case names its pair");
            let json = |v| serde_json::to_value(v).expect("a field serializes");
            handle
                .project_vectors(
                    crate::handle::VectorPair {
                        u: json(pair.u()),
                        v: json(pair.v()),
                        over: pair.over().map(json),
                        spacing: pair.spacing(),
                        component_frame: pair.component_frame().map(|f| {
                            serde_json::to_value(f)
                                .ok()
                                .and_then(|v| v.as_str().map(str::to_string))
                                .expect("a frame is a name")
                        }),
                    },
                    render_options(args),
                )
                .map(|arrows| {
                    json!({
                        "componentFrame": arrows.component_frame,
                        "frameBasis": arrows.frame_basis,
                        "frameNote": arrows.frame_note,
                        "pairing": arrows.pairing,
                    })
                })
        }
        Op::DecodeDisplay => handle
            .decode_display(args.index, display_options(args))
            .and_then(|display| display_value(&display)),
        Op::RenderDisplay => (|| -> Result<Value, RenderError> {
            let display = handle.decode_display(args.index, display_options(args))?;
            // The stats a caller holds from its own full decode: `decode`'s.
            let stats = if args.full_stats == Some(false) {
                None
            } else {
                Some(handle.decode(args.index, decode_options(args))?.stats)
            };
            let raster = handle.render_display_grid(&display, stats, &render_options(args))?;
            Ok(raster_value(&raster))
        })(),
        // `COMPARED` gates the entry, so only these reach here.
        Op::Warp
        | Op::Palette
        | Op::Probe
        | Op::ProbeMessage
        | Op::FullDetail
        | Op::Contours
        | Op::Combine
        | Op::WarpDisplay
        | Op::PaletteDisplay => return None,
        // `Op` is `#[non_exhaustive]`, so the compiler no longer lists a new op
        // for us. The `COMPARED` check at the top returns `None` for any op not
        // listed there, so this arm is reached only by an op that is in
        // `COMPARED` but has no adapter above. Fail loudly rather than skip it.
        // An op listed in neither `COMPARED` nor `SKIPPED` is caught by
        // `every_comparable_op_is_actually_compared`.
        other => panic!(
            "{other:?} is in COMPARED but has no adapter in `observe`: add an arm \
             above, or move it to SKIPPED with a reason"
        ),
    };
    Some(observed.unwrap_or_else(|e| refusal(&e)))
}

/// The error observation for a refusal: its code, compared with the suite's.
///
/// A refusal that is not an API error has no code, and is recorded with a
/// `null` one, which no recorded case has, so it is a disagreement (#1203).
fn refusal(e: &RenderError) -> Value {
    match e.api() {
        Some(api) => {
            // What the thrown error carries, by the function `throw` sets it
            // from, with the prose reduced as the suite records it (#2144):
            // `detail` dropped, and whether there is a `message` and a `help`.
            let (message, mut error) = thrown(api);
            error.remove("detail");
            let help = error.remove("help").unwrap_or(Value::Null);
            error.insert("hasMessage".to_string(), json!(!message.is_empty()));
            error.insert("hasHelp".to_string(), json!(!help.is_null()));
            json!({ "error": error })
        }
        None => json!({ "error": { "code": null, "hasMessage": !e.reason().is_empty() } }),
    }
}

/// A line in `fieldglass::conformance::line_value`'s shape, less `dtype`: this
/// host hands every line back as numbers and reports no width, so it has no
/// honest answer to give. The library and browser runners still hold `dtype`
/// to the recording. Every other field is compared, values and coordinates
/// included.
fn line_value(line: &LineResult) -> Value {
    let real = |v: Option<f64>| match v {
        None => Value::Null,
        Some(x) if x.is_finite() => json!(x),
        Some(_) => json!("nonFinite"),
    };
    let points: Vec<Value> = line
        .values
        .iter()
        .zip(&line.mask)
        .map(|(&v, &m)| real((m == 1).then_some(v)))
        .collect();
    let valid = line.mask.iter().filter(|&&m| m == 1).count();
    json!({
        "len": line.values.len(),
        "maskLen": line.mask.len(),
        "maskOnes": valid,
        "variable": line.variable,
        "units": line.units,
        "dimension": line.dimension,
        "coordinates": line
            .coordinates
            .as_ref()
            .map(|c| c.iter().map(|&x| real(Some(x))).collect::<Vec<_>>()),
        "coordinateUnits": line.coordinate_units,
        "coordinateCalendar": line.coordinate_calendar,
        "coordinateVertical": line.coordinate_vertical,
        "coordinateNotDated": line.coordinate_not_dated,
        "coordinateCalendarNotDated": line.coordinate_calendar_not_dated,
        "coordinateDates": line.coordinate_dates,
        "coordinatesWithGaps": line.coordinates_with_gaps,
        "stats": { "min": line.min, "max": line.max, "validCount": valid },
        "points": points,
    })
}

/// A display grid in the suite's display observation shape.
fn display_value(display: &DisplayGrid) -> Result<Value, RenderError> {
    let samples: Vec<Value> = sample_indices(display.values.len())
        .into_iter()
        .map(|i| {
            let v = display.values[i];
            json!({ "i": i, "v": v, "m": usize::from(v.is_some()) })
        })
        .collect();
    let mut georef = display.grid()?;
    if let Some(obj) = georef.as_object_mut() {
        obj.remove("geometry");
    }
    Ok(json!({
        "len": display.values.len(),
        "maskOnes": display.values.iter().flatten().count(),
        "ni": display.ni()?,
        "nj": display.nj()?,
        "reduction": display.reduction()?,
        "georef": georef,
        "samples": samples,
    }))
}

/// Whether this host's call is an answer to the *same question* the case asks.
///
/// **A short-serving source (#707, #709).** A case with `short_read` set opens
/// through `Session::open_source` over a source that serves fewer bytes than it
/// was asked for. This host's `open` takes the bytes — the addon reads the file
/// itself — so it has no transport and cannot be in a truncated-transfer state
/// at all; asking it that question would compare a whole-file decode with a
/// truncated one and call the difference a divergence. When this host gains a
/// source-taking open (#114's large files), the case becomes comparable and
/// this check should go.
///
/// Every other case is the same question since #1073: `decode`,
/// `decodeSlice` and `decodeDisplay` take the suite's `dtype`.
fn asks_the_same_question(case: &Case) -> bool {
    case.args.short_read.is_none()
}

/// Reduce a reference observation to the keys this runner produces, so the two
/// are compared on exactly the ground they share.
///
/// An error observation on the reference side is kept whole, code included.
/// Everything else is projected key by key — a key this host does not answer is dropped, and a
/// key it answers that the reference does not is a *failure*, not a skip.
///
/// Recursive, and through arrays element by element: a variable list is an
/// array of objects, and this host answers fewer keys on each element than the
/// API does (see the module docs). Arrays of different lengths are left whole,
/// so the comparison reports the length rather than a projection of it.
fn projected(reference: &Value, observed: &Value) -> Value {
    if reference.get("error").is_some() {
        // Compared whole, code included: a host that answered without the
        // code, or answered at all, is a disagreement.
        return reference.clone();
    }
    match (reference, observed) {
        (Value::Array(r), Value::Array(o)) if r.len() == o.len() => {
            Value::Array(r.iter().zip(o).map(|(r, o)| projected(r, o)).collect())
        }
        (Value::Object(r), Value::Object(o)) => {
            let mut out = serde_json::Map::new();
            for (key, observed) in o {
                if let Some(v) = r.get(key) {
                    out.insert(key.clone(), projected(v, observed));
                }
            }
            Value::Object(out)
        }
        _ => reference.clone(),
    }
}

/// Every call a `wrong_addressing` refusal names is a method on this `Handle`
/// (#2144): the call made, and the call to make instead.
///
/// The suite records the calls the browser module names, so the comparison
/// above already holds this host to the same names; this holds both to names
/// a caller of this `Handle` can call. Before #2144 the refusals that reached
/// `Session` named its Rust methods, `find_messages` and `variable`.
#[test]
fn every_call_a_wrong_addressing_refusal_names_is_a_handle_method() {
    let methods = handle_methods();
    // The parse below found the methods, not an empty list.
    for known in [
        "close",
        "decode",
        "decodeSlice",
        "findMessages",
        "runOffThread",
    ] {
        assert!(methods.contains(known), "{known} not in {methods:?}");
    }
    let suite = conformance::suite().expect("the shipped suite parses");
    let mut checked = Vec::new();
    for RecordedCase { case, expect, .. } in &suite.cases {
        if expect["error"]["code"] != "wrong_addressing" {
            continue;
        }
        let Some(observed) = observe(case) else {
            continue;
        };
        let error = &observed["error"];
        assert_eq!(error["code"], "wrong_addressing", "{}: {observed}", case.id);
        let called = error["called"].as_str().unwrap_or_default();
        assert!(
            methods.contains(called),
            "{}: `{called}` is not a method of this Handle: {observed}",
            case.id
        );
        if let Some(instead) = error["instead"].as_str() {
            assert!(
                methods.contains(instead),
                "{}: `{instead}` is not a method of this Handle: {observed}",
                case.id
            );
        }
        checked.push(case.id.clone());
    }
    // Four of them BUFR's (#1997): a message and a decode call on a file of
    // reports, and a report and a points call on a message stream. One is
    // `messageGroups` on a NetCDF file (#2292).
    assert_eq!(
        checked.len(),
        13,
        "the wrong_addressing cases reached: {checked:?}"
    );
}

/// A refusal of a call both hosts have reads the same from this host as from
/// `Session`, which the browser module throws as `Error::in_javascript` words
/// it: the same calls and the same hint after them (#2144).
///
/// A message stream refuses `decodeLine` and `decodeLineCombined` here before
/// `Session` is asked, so the two refusals are worded twice.
#[test]
fn a_wrong_addressing_refusal_reads_the_same_as_the_sessions() {
    let bytes = read("fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2");
    let handle = crate::Handle::from_vec(bytes.clone()).expect("opens");
    let session = fieldglass::Session::open(bytes).expect("opens");
    let options = fieldglass::DecodeOptions::default();
    let line = fieldglass::LineRequest::new(0, 0, fieldglass::Selection::new());
    let pairs: Vec<(&str, RenderError, fieldglass::Error)> = vec![
        (
            "decodeLine",
            handle
                .decode_line(
                    json!({ "variable": 0, "alongDim": 0, "selection": {} }),
                    None,
                )
                .unwrap_err(),
            session
                .decode_line(0, 0, &fieldglass::Selection::new(), &options)
                .unwrap_err(),
        ),
        (
            "decodeLineCombined",
            handle
                .decode_line_combined(
                    json!({
                        "a": { "variable": 0, "alongDim": 0, "selection": {} },
                        "b": { "variable": 0, "alongDim": 0, "selection": {} },
                        "op": "a_minus_b",
                        "readB": "along",
                    }),
                    None,
                )
                .unwrap_err(),
            session
                .decode_line_combined(
                    &line,
                    &line,
                    fieldglass::ReadB::Along,
                    fieldglass::CombineOp::Difference,
                    &options,
                )
                .unwrap_err(),
        ),
        (
            "decodeSlice",
            handle
                .decode_slice(
                    json!({ "variable": 0, "yDim": 0, "xDim": 1, "selection": {} }),
                    None,
                )
                .unwrap_err(),
            session
                .decode_slice(0, 0, 1, &fieldglass::Selection::new(), &options)
                .unwrap_err(),
        ),
    ];
    for (what, ours, theirs) in pairs {
        let ours = thrown(ours.api().expect("a coded refusal")).0;
        let theirs = theirs.in_javascript();
        assert_eq!(theirs.code(), "wrong_addressing", "{what}");
        assert_eq!(ours, theirs.message(), "{what}");
    }
}

/// The same through each refusal this `Handle` raises before `Session` could,
/// and the two that reach `Session` past it, `variable` on a GRIB file and
/// `findMessages` on a Zarr store (#2144). Each names the calls by this
/// `Handle`'s names, as fields and in its message, through the function
/// `throw` sets them from.
#[test]
fn every_refusal_this_handle_raises_names_its_methods() {
    use crate::netcdf_slice_tests::opts;
    let methods = handle_methods();
    let fixture = |path: &str| crate::Handle::from_vec(read(path)).expect("opens");
    let grib = fixture("fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2");
    let netcdf = fixture("fieldglass-netcdf/tests/fixtures/ersst_v5_187001_cdf1.nc");
    let zarr = fixture("fieldglass-zarr/tests/fixtures/zips/v3_nested.zarr.zip");
    let slice = json!({ "variable": 0, "yDim": 2, "xDim": 3, "selection": {} });
    let line = json!({ "variable": 0, "alongDim": 0, "selection": {} });
    let axes = SliceAxes {
        variable: 0,
        y_dim: 0,
        x_dim: 1,
    };
    let refusals: Vec<(&str, RenderError, &str, Option<&str>)> = vec![
        (
            "message",
            netcdf.message(0).unwrap_err(),
            "message",
            Some("variables"),
        ),
        (
            "messageListing",
            netcdf.message_listing(0).unwrap_err(),
            "messageListing",
            Some("variables"),
        ),
        (
            "decodeDisplay",
            netcdf.decode_display(0, None).unwrap_err(),
            "decodeDisplay",
            Some("decodeSlice"),
        ),
        (
            "decode",
            netcdf.decode(0, None).unwrap_err(),
            "decode",
            Some("decodeSlice"),
        ),
        (
            "findMessages (NetCDF)",
            netcdf.find_messages(json!({})).unwrap_err(),
            "findMessages",
            Some("variable"),
        ),
        (
            "findMessages (Zarr)",
            zarr.find_messages(json!({})).unwrap_err(),
            "findMessages",
            Some("variable"),
        ),
        (
            "messageGroups (NetCDF)",
            netcdf.message_groups().unwrap_err(),
            "messageGroups",
            Some("variables"),
        ),
        (
            "messageGroups (Zarr)",
            zarr.message_groups().unwrap_err(),
            "messageGroups",
            Some("variables"),
        ),
        (
            "variable (GRIB)",
            grib.variable("t2m").unwrap_err(),
            "variable",
            Some("findMessages"),
        ),
        (
            "decodeSlice",
            grib.decode_slice(slice.clone(), None).unwrap_err(),
            "decodeSlice",
            Some("decode"),
        ),
        (
            "decodeLine",
            grib.decode_line(line, None).unwrap_err(),
            "decodeLine",
            Some("decode"),
        ),
        (
            "sliceGrid",
            grib.slice_grid(&axes).unwrap_err(),
            "sliceGrid",
            Some("message"),
        ),
        (
            "axisValues",
            grib.axis_values(0, 0).unwrap_err(),
            "axisValues",
            Some("message"),
        ),
        (
            "renderGrid (a slice of a GRIB file)",
            grib.render_grid(slice, opts("source")).unwrap_err(),
            "renderGrid",
            None,
        ),
        (
            "renderGrid (a message of a NetCDF file)",
            netcdf.render_grid(json!(0), opts("source")).unwrap_err(),
            "renderGrid",
            None,
        ),
        (
            "attachGrid",
            netcdf
                .attach_grid(read("fieldglass-grib2/tests/fixtures/icon_d2_clat.grib2"))
                .unwrap_err(),
            "attachGrid",
            None,
        ),
    ];
    for (what, e, called, instead) in refusals {
        let api = e
            .api()
            .unwrap_or_else(|| panic!("{what}: not an API error: {e}"));
        assert_eq!(api.code(), "wrong_addressing", "{what}: {e}");
        let (message, fields) = thrown(api);
        assert_eq!(fields["called"], called, "{what}: {message}");
        assert_eq!(fields["instead"], json!(instead), "{what}: {message}");
        // The hint a refusal carries beside its calls, kept through `throw`.
        let hint = match what {
            w if w.starts_with("renderGrid") => Some("{ variable, yDim, xDim, selection }"),
            "sliceGrid" => Some("read its grid"),
            "decodeLine" | "axisValues" => Some("a message has no axes to read along"),
            "attachGrid" => Some("this session holds none"),
            _ => None,
        };
        if let Some(hint) = hint {
            assert!(message.contains(hint), "{what}: {message}");
        }
        let quoted: Vec<&str> = message.split('`').skip(1).step_by(2).collect();
        assert!(!quoted.is_empty(), "{what}: {message}");
        for name in quoted {
            assert!(
                methods.contains(name),
                "{what}: `{name}` is no method: {message}"
            );
        }
    }
}

/// The JavaScript names of this `Handle`'s methods, read from the `#[napi]`
/// `impl Handle` blocks of the source: a `js_name`, or the camelCase of the
/// method's name, as napi-rs names it.
fn handle_methods() -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    for source in [include_str!("handle.rs"), include_str!("off_thread.rs")] {
        for block in source.split("#[napi]\nimpl Handle {").skip(1) {
            let block = block.split("\n}\n").next().unwrap_or_default();
            // `Some` after a method's own `#[napi…]` line, holding its
            // `js_name` when it has one.
            let mut pending: Option<Option<String>> = None;
            // A method's `#[napi(…)]` written over several lines, so far.
            let mut attribute: Option<String> = None;
            for line in block.lines().map(str::trim) {
                let whole = match attribute.take() {
                    Some(mut open) => {
                        open.push_str(line);
                        if line.ends_with(']') {
                            Some(open)
                        } else {
                            attribute = Some(open);
                            continue;
                        }
                    }
                    None if line.starts_with("#[napi") && line.ends_with(']') => {
                        Some(line.to_string())
                    }
                    None if line == "#[napi(" => {
                        attribute = Some(line.to_string());
                        continue;
                    }
                    None => None,
                };
                if let Some(whole) = whole {
                    pending = Some(
                        whole
                            .split("js_name = \"")
                            .nth(1)
                            .and_then(|rest| rest.split('"').next())
                            .map(str::to_string),
                    );
                } else if let Some(rest) = line.strip_prefix("pub fn ")
                    && let Some(js_name) = pending.take()
                {
                    let rust = rest.split(['(', '<']).next().unwrap_or_default();
                    out.insert(js_name.unwrap_or_else(|| camel_case(rust)));
                }
            }
        }
    }
    out
}

/// `snake_case` as napi-rs spells a method that names no `js_name`.
fn camel_case(snake: &str) -> String {
    let mut parts = snake.split('_');
    let mut out = parts.next().unwrap_or_default().to_string();
    for part in parts {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    out
}

/// Every comparable case, through this host's own binding.
#[test]
fn this_host_agrees_with_the_conformance_suite() {
    let suite = conformance::suite().expect("the shipped suite parses");
    let mut compared = 0usize;
    let mut failures = Vec::new();
    let mut reached = std::collections::BTreeMap::new();

    for RecordedCase { case, expect, .. } in &suite.cases {
        let Some(observed) = observe(case) else {
            continue;
        };
        compared += 1;
        for line in unanswered(case.op, expect, &observed) {
            failures.push(format!("{}: {line}", case.id));
        }
        let reference = if UNPROJECTED.contains(&case.op) {
            expect.clone()
        } else {
            projected(expect, &observed)
        };
        // The reference side has already been reduced to this host's keys, so
        // any remaining difference is a real disagreement about a value both
        // bindings answer.
        for line in conformance::compare(&reference, &observed, suite.tolerance) {
            failures.push(format!("{}: {line}", case.id));
        }
        *reached.entry(format!("{:?}", case.op)).or_insert(0usize) += 1;
    }

    // The ops moved into the suite from files of their own (#1683), each with
    // its exact count, so a case that stops reaching this host is noticed by
    // op as well as in the total below.
    for (op, want) in [
        ("AxisValues", 22),
        ("MessageListing", 24),
        ("VectorMismatch", 41),
        ("FindMessages", 29),
        ("Variable", 13),
        ("MessageGroups", 4),
        ("AttachGrid", 1),
    ] {
        assert_eq!(
            reached.get(op).copied().unwrap_or(0),
            want,
            "{op} cases compared through this host"
        );
    }

    // The exact number, derived from the suite rather than a floor: a case
    // that stops reaching this binding — because `COMPARED` shrank, or because
    // `asks_the_same_question` narrowed — is a coverage loss, and a floor with
    // slack in it is how that goes unnoticed.
    let comparable = suite
        .cases
        .iter()
        .filter(|r| COMPARED.contains(&r.case.op) && asks_the_same_question(&r.case))
        .count();
    assert_eq!(
        compared, comparable,
        "the runner reached {compared} of the {comparable} comparable cases"
    );
    assert!(
        comparable >= 30,
        "only {comparable} of the suite's cases are comparable through this \
         binding, which means the adapter stopped rather than that the suite shrank"
    );
    assert!(
        failures.is_empty(),
        "{} disagreement(s) between this host and the conformance suite:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// Every op in the suite is either compared here or skipped with a reason, and
/// no op is in both lists.
///
/// The check that keeps the table in the module docs from drifting into
/// fiction: an op added to the suite and to neither list fails here.
#[test]
fn every_comparable_op_is_actually_compared() {
    let suite = conformance::suite().expect("the shipped suite parses");
    let skipped: Vec<Op> = SKIPPED.iter().map(|(op, _)| *op).collect();
    for RecordedCase { case, .. } in &suite.cases {
        let in_compared = COMPARED.contains(&case.op);
        let in_skipped = skipped.contains(&case.op);
        assert!(
            in_compared != in_skipped,
            "{:?} (case {}) is in {} of the two lists",
            case.op,
            case.id,
            if in_compared { "both" } else { "neither" }
        );
    }
    for (op, reason) in SKIPPED {
        assert!(!reason.is_empty(), "{op:?} is skipped with no reason");
    }
}

/// The comparison would notice if this host's numbers moved.
///
/// `projected` drops keys, which is exactly the operation that could quietly
/// reduce the runner to comparing nothing. This asserts it keeps the shared
/// keys, drops only the unshared ones, and that a perturbed value still fails.
#[test]
fn the_projection_keeps_what_both_hosts_answer() {
    let reference = json!({"width": 4, "height": 5, "rgbaLen": 80, "extra": 1});
    let observed = json!({"width": 4, "height": 5, "rgbaLen": 80});
    let kept = projected(&reference, &observed);
    assert_eq!(kept, observed, "a shared key must survive the projection");

    let moved = json!({"width": 4, "height": 6, "rgbaLen": 80});
    assert_eq!(
        conformance::compare(&kept, &moved, Tolerance::default()).len(),
        1,
        "a moved raster height must be a disagreement"
    );

    // An error on the reference side is kept whole. A host that *succeeded*
    // where the API failed, or failed without the code, or with another one,
    // is a disagreement rather than a silent pass (#1203).
    let errored = json!({"error": {"code": "unsupported", "hasMessage": true}});
    assert_eq!(projected(&errored, &observed), errored);
    assert!(!conformance::compare(&errored, &observed, Tolerance::default()).is_empty());
    for wrong in [
        json!({"error": {"code": null, "hasMessage": true}}),
        json!({"error": {"code": "decode", "hasMessage": true}}),
    ] {
        assert!(
            !conformance::compare(&projected(&errored, &wrong), &wrong, Tolerance::default())
                .is_empty(),
            "{wrong} must not agree with an `unsupported` refusal"
        );
    }
    assert!(
        conformance::compare(
            &projected(&errored, &errored),
            &errored,
            Tolerance::default()
        )
        .is_empty()
    );

    // Through an array of objects, element by element: the unshared key goes,
    // a moved shared value still fails, and a list of a different length is
    // not projected down to agreement.
    let reference = json!([{"name": "sst", "units": "K"}, {"name": "ice", "units": "%"}]);
    let observed = json!([{"name": "sst"}, {"name": "ice"}]);
    assert_eq!(projected(&reference, &observed), observed);
    let renamed = json!([{"name": "sst"}, {"name": "ssta"}]);
    assert_eq!(
        conformance::compare(
            &projected(&reference, &renamed),
            &renamed,
            Tolerance::default()
        )
        .len(),
        1,
        "a moved element value must be a disagreement"
    );
    let shorter = json!([{"name": "sst"}]);
    assert!(
        !conformance::compare(
            &projected(&reference, &shorter),
            &shorter,
            Tolerance::default()
        )
        .is_empty(),
        "a shorter list must not project down to agreement"
    );
}

/// A key this host drops is a failure for an op it answers whole, and the
/// projection alone would have hidden it (#1575).
#[test]
fn a_dropped_key_is_a_failure_where_the_host_answers_whole() {
    let reference = json!({"calendar": "360_day", "units": "days", "dtype": "f32"});
    let dropped = json!({"units": "days", "dtype": "f32"});
    // What the projection makes of it: agreement.
    assert!(
        conformance::compare(
            &projected(&reference, &dropped),
            &dropped,
            Tolerance::default()
        )
        .is_empty()
    );
    // What `unanswered` makes of it, for both ops answered whole.
    for op in [Op::AxisValues, Op::DecodeLine] {
        assert_eq!(
            unanswered(op, &reference, &dropped),
            ["$: this host does not answer `calendar`"],
            "{op:?}"
        );
    }
    // A line's `dtype` is excused, an axis's is not, and an op answered in part
    // and an error recording are left to the projection and the comparison.
    let no_dtype = json!({"calendar": "360_day", "units": "days"});
    assert!(unanswered(Op::DecodeLine, &reference, &no_dtype).is_empty());
    assert_eq!(unanswered(Op::AxisValues, &reference, &no_dtype).len(), 1);
    assert!(unanswered(Op::Variables, &reference, &dropped).is_empty());
    let errored = json!({"error": {"code": "decode", "hasMessage": true}});
    assert!(unanswered(Op::AxisValues, &errored, &dropped).is_empty());
}

/// A refused slice request reads the same from this host as from `Session`,
/// which the browser module throws word for word (#1804).
///
/// The suite records a refusal's code and only whether it has a message, so a
/// reword is not a disagreement there. This compares the message too, for the
/// suite's own slice refusals and for requests wrong in two ways at once,
/// which only the message tells apart: each is refused for the first check it
/// fails, the axis pair, then the selection's names, then the held indices.
#[test]
fn a_refused_slice_reads_the_same_as_the_sessions() {
    let suite = conformance::suite().expect("the shipped suite parses");
    let mut requests: Vec<(String, String, Args)> = suite
        .cases
        .iter()
        .map(|r| &r.case)
        .filter(|c| c.op == Op::DecodeSlice && asks_the_same_question(c))
        .map(|c| (c.id.clone(), c.fixture.clone(), c.args.clone()))
        .collect();
    let ersst = suite
        .cases
        .iter()
        .find(|r| r.case.id == "ersst/decode_slice/same_axis")
        .map(|r| r.case.fixture.clone())
        .expect("the same-axis case");
    // `Args` is `#[non_exhaustive]`, so it is built from its default.
    let slice = |y_dim: u32, x_dim: u32, selection: Selection| {
        let mut args = Args::default();
        args.variable = Some(0);
        args.y_dim = Some(y_dim);
        args.x_dim = Some(x_dim);
        args.selection = Some(selection);
        args
    };
    let typo = || Selection::new().with_index("tme", 0);
    let past = || Selection::new().with_index("lev", 1);
    // `sst(time, lev, lat, lon)`, and `lev` has one level.
    for (id, args) in [
        ("a name it lacks and one axis twice", slice(3, 3, typo())),
        ("a name it lacks and past the rank", slice(9, 3, typo())),
        ("one axis twice and an index past", slice(3, 3, past())),
        ("past the rank and an index past", slice(2, 9, past())),
        (
            "a name it lacks and an index past",
            slice(2, 3, typo().with_index("lev", 1)),
        ),
    ] {
        requests.push((id.to_string(), ersst.clone(), args));
    }

    let mut refusals = Vec::new();
    let mut failures = Vec::new();
    for (id, fixture, args) in &requests {
        let (Some(variable), Some(y_dim), Some(x_dim), Some(selection)) = (
            args.variable,
            args.y_dim,
            args.x_dim,
            args.selection.as_ref(),
        ) else {
            continue;
        };
        let bytes = read(fixture);
        let Ok(session) = fieldglass::Session::open(bytes.clone()) else {
            continue;
        };
        let options = fieldglass::DecodeOptions::default();
        let Err(theirs) = session.decode_slice(variable, y_dim, x_dim, selection, &options) else {
            continue;
        };
        // The slice request's own refusals. A message stream's addressing
        // refusal and a variable index past the list are each host's own.
        if !matches!(theirs.code(), "invalid_option" | "unsupported") {
            continue;
        }
        let handle = crate::Handle::from_vec(bytes).expect("the session opened it");
        let request = json!({
            "variable": variable,
            "yDim": y_dim,
            "xDim": x_dim,
            "selection": selection,
        });
        let ours = match handle.decode_slice(request, None) {
            Ok(_) => {
                failures.push(format!("{id}: this host decoded what the session refused"));
                continue;
            }
            Err(e) => e,
        };
        let Some(ours) = ours.api() else {
            failures.push(format!("{id}: this host refused without a code"));
            continue;
        };
        if (ours.code(), ours.message()) != (theirs.code(), theirs.message()) {
            failures.push(format!(
                "{id}: this host said {}: {:?}, the session {}: {:?}",
                ours.code(),
                ours.message(),
                theirs.code(),
                theirs.message()
            ));
        }
        refusals.push((id.clone(), theirs.message()));
    }

    assert!(
        failures.is_empty(),
        "{} slice refusal(s) worded differently:\n{}",
        failures.len(),
        failures.join("\n")
    );
    let said = |id: &str| {
        refusals
            .iter()
            .find(|(i, _)| i == id)
            .map(|(_, m)| m.clone())
            .unwrap_or_else(|| panic!("{id} was not compared: {refusals:?}"))
    };
    for id in [
        "ersst/decode_slice/no_such_dimension",
        "ersst/decode_slice/drawn_dimension",
        "ersst/decode_slice/same_axis",
        "ersst/decode_slice/axis_out_of_range",
        "ersst/decode_slice/index_past_axis",
        "geotiff_scaled/decode_slice/band_left_out",
        "geotiff_scaled/decode_slice/band_by_value",
        "empty_record_axis/decode_slice",
    ] {
        said(id);
    }
    // The order: a request wrong two ways is refused for the first check.
    assert_eq!(
        said("a name it lacks and one axis twice"),
        said("ersst/decode_slice/same_axis"),
        "the axis pair is checked before the names"
    );
    assert!(said("a name it lacks and past the rank").starts_with("dimension 9 is out of bounds"));
    assert_eq!(
        said("one axis twice and an index past"),
        said("ersst/decode_slice/same_axis"),
        "the axis pair is checked before the held indices"
    );
    assert!(said("past the rank and an index past").starts_with("dimension 9 is out of bounds"));
    assert_eq!(
        said("a name it lacks and an index past"),
        said("ersst/decode_slice/no_such_dimension"),
        "the names are checked before the held indices"
    );
}
