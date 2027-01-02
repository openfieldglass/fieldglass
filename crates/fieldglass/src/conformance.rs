//! The ADR-0006 conformance suite: one contract, satisfied by every host.
//!
//! ADR-0006 decision 3 asks for "fixtures and expected outputs for every
//! `Session` operation … in the `fieldglass` crate as data", with each host
//! running its own binding through them. This module is that data plus the two
//! pieces of machinery a runner needs: what each case *observes* about an
//! operation, and how an observation is compared with the recording.
//!
//! # What this is not
//!
//! It is not a second copy of `fieldglass-napi`'s characterization golden
//! (#570). That golden pins *this build's* display output byte for byte over
//! the whole committed corpus, and it stays where it is, because it drives the
//! napi handles the extension actually calls. This suite pins the **contract
//! two bindings must both satisfy**: the wire shape of every DTO, the discrete
//! answers, the geolocated numbers to a tolerance, and the [`Error::code`] a
//! failing call reports. A host passes it by producing the same observations
//! through its own binding, in its own language.
//!
//! So the two differ in what a red run means. A diff in the golden says the
//! display path changed. A failure here says a *host* disagrees with the API,
//! or the API's wire shape moved.
//!
//! [`Error::code`]: crate::Error::code
//!
//! # The cases live in code, the expectations in data
//!
//! [`cases`] builds the case list; `conformance/suite.json` holds it together
//! with the observation each case produced when it was recorded. A runner
//! checks both halves — that the file still describes the cases the code names,
//! and that every observation still matches — so a case added without
//! re-recording fails rather than being silently skipped.
//!
//! # The key set grows between compatible releases
//!
//! [`compare`] requires an object to have exactly the recorded key set. An
//! output DTO may gain a field in a compatible release (ADR-0018), and the
//! recording gains its key at the same time. Since 0.6.0, for example, the
//! `*/message` cases gained `originatingCentreCode`, and since 0.7.0
//! `subCentreCode`. So a
//! host that replays the suite through its own DTO layer must forward every
//! field the DTO carries, new ones included, or it fails on upgrade. That
//! failure is the suite doing its job: it says the host drops data the API
//! now returns.
//!
//! # Exact and approximate, and why the split is where it is
//!
//! ADR-0009 measured cross-target agreement: `x86_64` glibc and
//! `wasm32-wasip1` disagree on 186 of 323,620 projected results and never by
//! more than 9.3 × 10⁻¹⁴ grid cells, while **every discrete decision agrees
//! exactly**. [`compare`] follows that finding rather than weakening
//! everything to a tolerance:
//!
//! * JSON integers — counts, lengths, raster dimensions, mask sums, RGBA bytes
//!   — are compared for equality.
//! * Strings, booleans and `null` are compared for equality, which is what
//!   pins every error code, every DTO field name and every `Some`/`None`-shaped
//!   answer.
//! * Only real-valued leaves take [`Tolerance`], and the default is eight
//!   orders of magnitude tighter than ADR-0009's own 10⁻⁵ grid cells.
//!
//! An observation is therefore built so that anything discrete crosses as a
//! JSON integer. A count emitted as `3.0` would be compared loosely, which is
//! the mistake this note exists to prevent.
//!
//! # Recording
//!
//! ```sh
//! FIELDGLASS_UPDATE_CONFORMANCE=1 cargo test -p fieldglass --features conformance --no-fail-fast conformance
//! ```
//!
//! That one command records everything: `suite.json`, through
//! `tests/conformance.rs`, and `probe_combined.json`, the cases kept beside
//! it, through this module's unit tests. `--test conformance` would record the
//! suite alone, and without `--no-fail-fast` cargo stops after the unit tests
//! fail and never records the suite. The run fails on purpose after writing,
//! for the reason the characterization golden does: a run that re-recorded
//! has verified nothing.
//!
//! Verify a recording with `cargo test -p fieldglass --features conformance`,
//! with no test name filter. Run again with the filter above, it would check
//! only the tests whose names contain `conformance`, which leaves out most of
//! `tests/conformance.rs`.

use fieldglass_core::error::counted;
use serde_json::{Value, json};

use fieldglass_core::FieldglassError;
use fieldglass_core::bytes::{ByteRange, ByteSource};
use std::borrow::Cow;

use crate::api::{AxisValues, DisplayField, Dtype, Field, Line, Stats};
use crate::error::Error;
use crate::session::{
    ContourOptions, DecodeOptions, DisplayDecodeOptions, KeyCondition, MessageFilter,
    PaletteOptions, Selection, Session, WarpOptions,
};

/// The recorded suite, as it ships in the crate.
///
/// A host that cannot link Rust reads this file directly — the wasm host's Node
/// runner does — so the format is plain JSON with no Rust in the loop.
pub const SUITE_JSON: &str = include_str!("../conformance/suite.json");

/// How close two real-valued leaves have to be.
///
/// `|observed - expected| <= absolute + relative * |expected|`. Both numbers
/// are recorded in the suite file so a host in another language reads the same
/// contract rather than inventing its own epsilon.
///
/// `#[non_exhaustive]`, so a later release can add a bound without breaking a
/// host. Build one with [`Tolerance::new`]; a struct literal does not compile
/// outside this crate.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Tolerance {
    /// The relative bound: scale-free, applied to `|expected|`.
    pub relative: f64,
    /// The absolute bound: a floor, for expectations at or near zero.
    pub absolute: f64,
}

impl Tolerance {
    /// A tolerance with these two bounds: `relative` is applied to
    /// `|expected|`, `absolute` is the floor added to it.
    #[must_use]
    pub const fn new(relative: f64, absolute: f64) -> Self {
        Self { relative, absolute }
    }
}

impl Default for Tolerance {
    /// ADR-0009 measured 9.3 × 10⁻¹⁴ grid cells of spread and set the planar
    /// golden's bound at 10⁻⁵ cells. This is tighter again by four orders of
    /// magnitude, which the measurement says the *discrete* half does not need
    /// at all and the continuous half clears comfortably. Tight on purpose: a
    /// loose tolerance here would hide a host that rounded, truncated, or lost
    /// a `f64` to a `f32` on the way across its boundary.
    fn default() -> Self {
        Self::new(1e-9, 1e-9)
    }
}

/// Which operation a case exercises.
///
/// The list is `Session`'s, minus the operations no second host binds:
/// `fieldglass::render`'s pixel probe, overlay projection and CSV are called by
/// `fieldglass-napi` alone, so a suite case over them would have one runner and
/// prove nothing about agreement. The characterization golden covers those.
///
/// `#[non_exhaustive]`: a release that adds an operation adds a variant, so a
/// host's `match` needs a wildcard arm. Make that arm fail or skip with a
/// reason; an arm that passes would hide an operation the host never ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub enum Op {
    /// [`Session::open`] plus `format`, `count` and `addressing`.
    Open,
    /// [`Session::message`].
    Message,
    /// [`Session::decode`].
    Decode,
    /// [`Session::warp`].
    Warp,
    /// [`Session::palette`].
    Palette,
    /// [`Session::render`].
    Render,
    /// [`Session::probe`].
    Probe,
    /// [`Session::probe_message`], with [`Args::index`], [`Args::lat`] and
    /// [`Args::lon`]: the decoded field's value at a point and, for a
    /// band-limited spectral message, the full-detail value beside it (#637).
    ProbeMessage,
    /// [`Session::probe_full_detail`], with [`Args::index`], [`Args::lat`] and
    /// [`Args::lon`]: the full-detail value alone, `null` for every message but
    /// a band-limited spectral one, and off the grid (#637, #818). A host binds
    /// it separately from `probe_message` (the browser's `fullDetail`), so it
    /// is a case of its own: a binding that swapped the point's axes, or
    /// answered `undefined` for `null`, would otherwise pass.
    FullDetail,
    /// [`Session::contours`], and [`Session::contours_lonlat`] over the same
    /// levels: its segment count per level and its first segment, both
    /// `null` when the grid has no position on a map (#1750).
    Contours,
    /// [`Session::combine`].
    Combine,
    /// [`Session::variables`]: what a variable-addressed container offers to
    /// slice, each with its axes and the image axes detected on it (#679).
    Variables,
    /// [`Session::dimensions`]: the shared dimensions a page builds one slider
    /// from, bound as `dimensions()` on both hosts (#1205).
    Dimensions,
    /// [`Session::vector_pairing`] of [`Args::index`] (u) with
    /// [`Args::index_v`] (v), bound as `vectorPairing(u, v)` on both hosts
    /// (#1205). The answer is the wire string; an index past the end is
    /// `no_such_message`.
    VectorPairing,
    /// [`Session::left_out`]: the arrays a container holds and this build will
    /// not read, each with its reason and `cause` (#709, #1129). Both hosts bind
    /// it as `leftOut()`, for every format (#1073).
    LeftOut,
    /// [`Session::undrawable`]: the arrays a container reads that no map can be
    /// drawn from (#1129), bound as `undrawable()` on both hosts (#1073).
    Undrawable,
    /// [`Session::decode_slice`], with [`Args::variable`], [`Args::y_dim`],
    /// [`Args::x_dim`] and [`Args::selection`].
    DecodeSlice,
    /// [`Session::decode_line`], with [`Args::variable`], [`Args::along_dim`]
    /// and [`Args::selection`] (#172).
    DecodeLine,
    /// [`Session::decode_display`] at [`Args::reduction`] (#1082): the field to
    /// draw, on the derived grid.
    ///
    /// With [`Args::truncate`] set, [`Session::decode_display_prefix`] of the
    /// fixture's leading bytes, the start of a message streaming in (#1785).
    /// There is no session to open on them, so a host calls its prefix
    /// binding instead of opening a handle.
    DecodeDisplay,
    /// [`Session::render_display`] of a [`Op::DecodeDisplay`] field, with the
    /// full field's stats passed back unless [`Args::full_stats`] is `false`.
    RenderDisplay,
    /// [`Session::warp_display`], which takes no stats.
    WarpDisplay,
    /// [`Session::palette_display`], with the full stats as for
    /// [`Op::RenderDisplay`].
    PaletteDisplay,
    /// [`Session::axis_values`] of [`Args::variable`] along [`Args::along_dim`]:
    /// one axis's coordinates, with the `units`, `calendar` and vertical
    /// orientation a host labels and orders it by (#1575).
    AxisValues,
    /// [`Session::message_listing`] of [`Args::index`]: the `MessageInfo` a
    /// list shows, without the grid's per-row counts and engine geometry
    /// (#811). Both hosts bind it as `messageListing(index)`.
    MessageListing,
    /// [`Session::vector_mismatch`] of [`Args::index`] (u) with
    /// [`Args::index_v`] (v): whether the two are at one level and time, from
    /// one run and one ensemble member (#1140). Both hosts bind it as
    /// `vectorMismatch(u, v)`.
    VectorMismatch,
    /// [`Session::find_messages`] with [`Args::filter`]: the indices of every
    /// message the filter keeps, in file order (#1071). Both hosts bind it as
    /// `findMessages(filter)`.
    FindMessages,
    /// [`Session::variable`] of [`Args::name`]: the variable a name finds,
    /// or the refusal naming its candidates (#1071). Both hosts bind it as
    /// `variable(name)`.
    Variable,
    /// [`Session::message_groups`]: the file's messages grouped into
    /// hypercubes, each group whole (#2292). Both hosts bind it as
    /// `messageGroups()`.
    MessageGroups,
    /// [`Session::attach_grid`] of each file of [`Args::attach`], in order:
    /// what the last returns, whole, its passed-over coordinates included
    /// (#2282). `null` for a case that attaches nothing. Both hosts bind it
    /// as `attachGrid(bytes)`.
    AttachGrid,
    /// [`Session::findings`]: what the reader found wrong in the file and
    /// read anyway, each with its rule, place and what the reader did
    /// (ADR-0022, #2003). Bound as `findings()` on both hosts (#2004).
    Findings,
    /// [`crate::validate_grib2`] of the fixture: every finding a GRIB2 file
    /// gives, read past each message the reader refuses (#2004). No session
    /// is opened. Bound as `validateGrib2(bytes)` on both hosts.
    ValidateGrib2,
    /// [`crate::rules`]: every rule a finding can cite (ADR-0022). The
    /// fixture is not read. Bound as `rules()` on both hosts (#2004).
    Rules,
    /// [`crate::read_view`] of the fixture, a view document (#1528): the
    /// view as the reader returns it, every key present, or its refusal. No
    /// session is opened. [`Args::truncate`] cuts the document first.
    ReadView,
    /// [`crate::view_in_png`] of the fixture, a PNG: `{ "view": … }`, `null`
    /// when it carries none, or the refusal. No session is opened.
    ViewInPng,
    /// [`crate::png_with_view`] of the fixture, a PNG, with [`Args::view`]:
    /// the length of the PNG written and the view [`crate::view_in_png`] reads
    /// back from it, or the refusal. No session is opened.
    PngWithView,
    /// [`Session::report_messages`]: every message of a BUFR file as sections
    /// 0 to 3 describe it (#1997). Bound as `reportMessages()` on both hosts.
    ReportMessages,
    /// [`Session::report`] of message [`Args::index`], subset
    /// [`Args::subset`]: one report's entries (#1997). Bound as
    /// `report(message, subset)` on both hosts.
    Report,
    /// [`Session::report_elements`]: each element the reports carry, by
    /// descriptor and rank (#1997). Bound as `reportElements()`.
    ReportElements,
    /// [`Session::feature_types`]: which feature types the session presents
    /// (#1997). Bound as `featureTypes()`.
    FeatureTypes,
    /// [`Session::points`] of [`Args::points`], the request as a host sends
    /// it: one element at every report with a position (#1997). Bound as
    /// `points(request)`.
    Points,
    /// [`Session::vectors_lonlat`] of [`Args::vector_pair`]: arrows from two
    /// fields over an optional third, with the frame they were read in, what
    /// it rests on and the note on it (#2199), and their pairing, or the
    /// refusal of a pair on two grids, a `u` off the map's grid, or a pair in
    /// two frames (#2201). Bound as `vectorsLonLat(pair)` in the browser; the
    /// Node addon draws the same pair with `projectVectors`, and is compared
    /// on its frame, its basis and note, pairing and refusals.
    Vectors,
}

/// Everything a runner needs to reproduce one call.
///
/// The suite's own cases state every knob and never lean on a default: a case
/// whose meaning changed when a `Default` moved would fail on the wrong commit.
///
/// `#[non_exhaustive]`, so a later release can add an argument. A host reads the
/// fields, or starts from [`Args::default`] and assigns the ones it sets.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[non_exhaustive]
pub struct Args {
    /// Message index for the operations that take one.
    pub index: u32,
    /// Fixtures, relative to `crates/` as [`Case::fixture`] is, whose bytes
    /// are attached to the session with `Session::attach_grid` (`attachGrid`
    /// in the JavaScript hosts), in this order, after it opens and before the
    /// call (#420): an ICON field placed by the CLAT and CLON from their own
    /// files. `None` attaches nothing.
    pub attach: Option<Vec<String>>,
    /// The second index of [`Op::VectorPairing`] and [`Op::VectorMismatch`],
    /// the v component to [`Args::index`]'s u. Read by no other operation.
    pub index_v: u32,
    /// Keep only this many leading bytes of the fixture before opening it.
    /// `None` opens the whole file. The corrupt-input cases use it, so the
    /// suite needs no committed broken fixture.
    ///
    /// The one exception is [`Op::DecodeDisplay`]: with `truncate` set, the
    /// leading bytes are not opened. The host passes them to its prefix decode,
    /// [`Session::decode_display_prefix`] (`decodeDisplayPrefix` in the
    /// JavaScript hosts), with [`Args::reduction`] and [`Args::dtype`], and the
    /// observation is that call's field or error (#1785).
    pub truncate: Option<usize>,
    /// Open through a source that serves one byte fewer than it was asked for,
    /// for every read at or after this offset — a truncated *transfer*, as
    /// against `truncate`'s truncated *file* (#707).
    ///
    /// The two are genuinely different answers and that is the point: a short
    /// file is `decode`, because the bytes that are there are malformed, and a
    /// short transfer is `short_read`, because the bytes are fine and there are
    /// fewer of them than were asked for. A host retries one and reports the
    /// other. Only a source can produce the second, which is why this arrives
    /// through `Session::open_source` and why the code was unreachable until
    /// that existed (#709).
    pub short_read: Option<u64>,
    /// Which width to decode into. Typed rather than a loose string so a typo
    /// in a case fails to *parse* the suite; a runner input that came back as
    /// `Error::InvalidOption` would be indistinguishable from the API refusing
    /// a caller's option, which is a code the suite claims to have proved
    /// reachable.
    pub dtype: Option<Dtype>,
    /// [`WarpOptions::resampling`].
    pub resampling: Option<crate::Resampling>,
    /// [`WarpOptions::bounds`], and the render window of nothing else.
    pub bounds: Option<[f64; 4]>,
    /// [`WarpOptions::width`] — the caller's output raster (#465), read only by
    /// [`Op::Warp`].
    pub width: Option<u32>,
    /// [`WarpOptions::height`], the other half of [`Args::width`].
    pub height: Option<u32>,
    /// [`PaletteOptions::colormap`].
    pub colormap: Option<String>,
    /// [`PaletteOptions::colormap_table`]: 768 bytes when set.
    pub colormap_table: Option<Vec<u8>>,
    /// [`PaletteOptions::reversed`].
    pub reversed: Option<bool>,
    /// [`PaletteOptions::scale`].
    pub scale: Option<crate::ScaleMode>,
    /// [`PaletteOptions::min`].
    pub range_min: Option<f64>,
    /// [`PaletteOptions::max`].
    pub range_max: Option<f64>,
    /// The `orientation` argument of [`Session::render`].
    pub orientation: Option<crate::Orientation>,
    /// Latitude for [`Session::probe`].
    pub lat: Option<f64>,
    /// Longitude for [`Session::probe`].
    pub lon: Option<f64>,
    /// Explicit contour levels; empty asks for the automatic set.
    pub levels: Option<Vec<f64>>,
    /// Which combination [`Session::combine`] runs. Typed for the reason
    /// [`Args::dtype`] is.
    ///
    /// There is no second index beside it. `combine` takes two fields and every
    /// case here hands it [`Args::index`] twice, because every GRIB fixture in
    /// the committed corpus holds exactly one message — so an `index_b` would
    /// be `0` in all 40 cases, a knob no case moves and therefore no case
    /// checks. It comes back the day a fixture has a second message to point
    /// it at.
    pub combine_op: Option<crate::combine::CombineOp>,
    /// Which variable [`Op::DecodeSlice`] decodes: the `index` a
    /// [`Session::variables`] entry carries, which is a position in that list
    /// and not anything the file numbers.
    pub variable: Option<u32>,
    /// The variable's own dimension that runs down the rows of the slice.
    pub y_dim: Option<u32>,
    /// The variable's own dimension that runs across the columns.
    pub x_dim: Option<u32>,
    /// The step on each held axis of the variable, by name (#1075): every
    /// axis but the two a slice draws, or the one a line reads along. A held
    /// axis left out is a case of its own, because it is refused.
    pub selection: Option<Selection>,
    /// The axis [`Op::DecodeLine`] reads along, as a position in the variable's
    /// own dimensions (#172), and the axis [`Op::AxisValues`] reads the
    /// coordinates of (#1575). One field for both rather than a second one
    /// beside it, since both name one of the variable's own axes.
    pub along_dim: Option<u32>,
    /// [`DisplayDecodeOptions::reduction`] for the display ops (#1082).
    pub reduction: Option<u8>,
    /// Whether a display drawing op passes the full field's stats back, as a
    /// host would from its own full decode. `None` and `true` pass them, from
    /// `decode` of the same message; `false` passes none, which only a case
    /// with both range ends manual survives.
    pub full_stats: Option<bool>,
    /// The decode options object exactly as a host sends it, in place of
    /// [`Args::dtype`] (#1073). `dtype` is typed so a typo cannot slip into a
    /// case; this is how a case pins what a host does with an option it cannot
    /// read, which is `invalid_option` on every host.
    pub decode_options: Option<Value>,
    /// Close the handle after opening it and before the call (#1203). Every
    /// host that has a `close()` refuses the call with `closed`. The library
    /// has no such state, so the reference runner records the refusal itself:
    /// this case pins what a host does, not something `Session` can do.
    pub closed: Option<bool>,
    /// The filter [`Op::FindMessages`] applies, as a host sends it (#1071).
    pub filter: Option<MessageFilter>,
    /// The name [`Op::Variable`] looks up (#1071).
    pub name: Option<String>,
    /// The view [`Op::PngWithView`] writes into the PNG, as a host sends it
    /// (#1528). Left out of a recorded case that sends none, so the eight
    /// hundred cases before it are recorded as they were.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view: Option<Value>,
    /// The subset of message [`Args::index`] that [`Op::Report`] reads
    /// (#1997). Left out of a case that reads none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subset: Option<u32>,
    /// The request [`Op::Points`] sends, as a host sends it (#1997), so a
    /// case can pin what every host does with a key it doesn't know. Left
    /// out of a case that sends none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub points: Option<Value>,
    /// The pair [`Op::Vectors`] draws (#2201). Left out of a case that draws
    /// none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vector_pair: Option<crate::VectorPair>,
}

/// One case: an operation on a fixture, and what it produced.
///
/// `#[non_exhaustive]`: hosts read cases from the suite and do not build them.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Case {
    /// Unique, stable, and readable in a failure message.
    pub id: String,
    /// The fixture, relative to `crates/`. A Rust runner prefixes `../`, the
    /// Node runner prefixes `crates/`; neither has to know where the other
    /// runs from.
    pub fixture: String,
    /// Which operation.
    pub op: Op,
    /// The call's inputs.
    pub args: Args,
}

/// A case together with the observation recorded for it.
///
/// `#[non_exhaustive]`: read from the suite, so a pattern over it ends in `..`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct RecordedCase {
    /// The case itself.
    #[serde(flatten)]
    pub case: Case,
    /// What [`observe`] answered when this was recorded.
    pub expect: Value,
}

/// The suite as `conformance/suite.json` holds it.
///
/// `#[non_exhaustive]`: read from the suite, so a pattern over it ends in `..`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Suite {
    /// How close a real-valued leaf has to be.
    pub tolerance: Tolerance,
    /// Every [`crate::Error`] code this build can report, sorted.
    ///
    /// Pinned here rather than only inside the cases so that a variant added,
    /// renamed or removed in `Error` is a diff in the shipped contract. The
    /// cases below then prove each of these codes is actually reachable
    /// through a host binding.
    pub error_codes: Vec<String>,
    /// The recorded cases.
    pub cases: Vec<RecordedCase>,
}

/// The shipped suite, parsed.
///
/// # Errors
///
/// When `conformance/suite.json` is not valid JSON for [`Suite`], which means
/// the recording and this build's types have diverged.
pub fn suite() -> Result<Suite, serde_json::Error> {
    serde_json::from_str(SUITE_JSON)
}

// ---------------------------------------------------------------------------
// The cases
// ---------------------------------------------------------------------------

/// GRIB2 fixtures, relative to `crates/`.
const G2: &str = "fieldglass-grib2/tests/fixtures/";
/// GRIB1 fixtures, relative to `crates/`.
const G1: &str = "fieldglass-grib1/tests/fixtures/";

/// The fixtures every operation is run over, and why each is here.
///
/// One per *answer shape* rather than one per file: the point is that two
/// bindings agree about each shape, not that the corpus is enumerated (the
/// characterization golden enumerates it). Between them these cover a
/// degrees-affine grid and a metres-affine one, a family with no row spacing at
/// all, a periodic grid whose contour seam nonetheless does not wrap, a grid
/// stored south-to-north, both synthesized grids, a grid whose declared family
/// is not the family of the raster it is decoded onto, and a grid that cannot
/// be placed.
const SUBJECTS: &[(&str, &str)] = &[
    // Plain lat/lon, simple packing: the ordinary case, and the one every
    // other answer is read against.
    ("latlon", "regular_latlon_surface.grib2"),
    // Gaussian rows are not uniformly spaced, so `dy` is absent. A host that
    // invented one would misplace every row but the middle.
    ("gaussian", "regular_gaussian_f32.grib2"),
    // The one subject whose `label` is not its `kind`. Its rows are widened
    // onto a regular raster before anything reads them, so the geometry — and
    // therefore `kind` — is `gaussian`, while the file calls it `reduced_gg`
    // and every host's grid-type column says `reduced_gaussian`. A host that
    // read the family off the geometry instead of off the message would match
    // every other subject here and fail only this one (#645).
    ("reduced_gaussian", "reduced_gaussian_pressure_level.grib2"),
    // A projected family: `affine.units` is metres and the affine is in the
    // projection plane, not in degrees. Also `jScansPositively` — it and
    // `grib1_polar` are the two subjects whose render cases pin the row flip
    // `Session::render` composes (#573).
    ("lambert", "eta_lambert_msg0.grib2"),
    // The second projected family, and the one whose inverse is least like
    // Lambert's.
    ("tmerc", "transverse_mercator_ukv.grib2"),
    // Periodic in x, but its contour seam does not wrap and its rows are small
    // circles — the three-answers-not-one case #571 fixed.
    ("rotated", "rotated_latlon_surface.grib2"),
    // Dx = Dy = 0: the geometry places no point, so this is the refusal shape.
    // Decode still succeeds; it is warp and probe that have nothing to say.
    ("degenerate", "polar_stereographic_surface.grib2"),
    // The first of the two synthesized families (#580). Spectral coefficients
    // are not values on a grid, so `decode` evaluates them onto the global
    // 720×361 grid `fieldglass_core::global_grid` pins and hands back an
    // ordinary `"latlon"` georef — which is the contract worth pinning across
    // hosts, because getting the wrap column wrong doubles the field at the
    // antimeridian and nothing else in the suite would notice.
    ("spectral", "spectral_simple_t63.grib2"),
    // The second, and it reaches its grid by a different rule: HEALPix is
    // *sampled*, so the grid comes from `Nside` (26 × 14 here) rather than
    // being pinned, and a host that used the spectral rule for both would be
    // red on this subject alone. RING ordering; the NESTED fixtures differ only
    // in a permutation the reader undoes.
    ("healpix", "healpix_n4_ring.grib2"),
    // DWD's ICON-D2 2 m temperature on §3.101 (#1985): a grid that names
    // itself and carries no coordinates, with none attached. Its placement is
    // `grid_unresolved`, its values decode as one row of 542,040 cells under a
    // §6 bitmap, and every operation that needs a position refuses it. A host
    // that mapped the new placement onto `unsupported`, or that tried to
    // place the row as a raster, is red on this subject alone.
    ("icon", "icon_d2_t_2m.grib2"),
];

/// GRIB2 subjects whose session is given more files before each call, by
/// `Session::attach_grid` (#420): the subject's tag, its fixture, and the
/// fixtures attached, in order, each relative to `crates/`.
const SUBJECTS_ATTACHED: &[(&str, &str, &[&str])] = &[
    // The same ICON-D2 field as `icon`, with its grid's CLAT and CLON attached
    // from their own files, as DWD publishes them (ADR-0019 D2 step 2). Its
    // placement is `placed` on a lookup grid of 542,040 cells by one row,
    // which is a list of cells rather than a raster (#2083). It probes and
    // combines like any curvilinear grid, and warps, with no size named, to
    // 941 × 576: as many pixels as it has cells, in its extent's
    // proportions. Its render (the cells as stored) and its contours (one row
    // has no cells to join) are refused as `unsupported`. A host that did not forward the
    // attachment, or attached it and listed the message from before, is red
    // on this subject alone.
    (
        "icon_attached",
        "fieldglass-grib2/tests/fixtures/icon_d2_t_2m.grib2",
        &[
            "fieldglass-grib2/tests/fixtures/icon_d2_clat.grib2",
            "fieldglass-grib2/tests/fixtures/icon_d2_clon.grib2",
        ],
    ),
    // A synthetic §3.101 field of 400 cells with the ICON grid NetCDF of
    // its grid attached (#1988), in the layout of the real grid files:
    // `clat` and `clon` in radians, vertices beside them
    // (`tools/build_icon_grid_netcdf_fixtures.py`). Placed like
    // `icon_attached`, from a NetCDF file rather than GRIB2 messages. A host
    // built without the NetCDF reader, or one that checked the attached
    // bytes for GRIB2 itself, is red on this subject alone.
    (
        "icon_grid_file",
        "fieldglass/tests/fixtures/icon_synthetic_t.grib2",
        &["fieldglass/tests/fixtures/icon_synthetic_grid.nc"],
    ),
];

/// GRIB1 subjects, kept separate because the fixture directory differs.
const SUBJECTS_G1: &[(&str, &str)] = &[
    // GRIB1, and a message whose points are stored `j`-consecutive. The
    // decoder transposes it, so the raster is row-major by the time a host
    // sees it and `scan.jConsecutive` says so: it is `false` here although the
    // message sets the bit (#792).
    ("grib1_jcons", "j_consecutive_latlon.grib1"),
    // GRIB1 polar stereographic with real spacings: the projected family that
    // is not Lambert, the one `decode_and_color` already geolocates, and the
    // second `jScansPositively` subject (see `lambert` above).
    ("grib1_polar", "cmc_wind_300_2010052400_p012.grib"),
];

/// NetCDF fixtures, relative to `crates/`.
const NC: &str = "fieldglass-netcdf/tests/fixtures/";

/// The variable-addressed subjects (#679), with how many variables each offers
/// to slice, and a `lat × lon` cell where the first variable holds data, which
/// the lines along time and the level stand at (#1575).
///
/// One per backing, because the two reach a variable by entirely different
/// code: a classic header states every offset, and an HDF5 file is an object
/// graph walked to find one. Both are `time × level × lat × lon`, so a slice
/// holds two axes fixed rather than none, and both offer two variables, so a
/// host that ignored `variable` would answer the wrong field for one of them.
const SUBJECTS_NC: &[(&str, &str, u32, [u32; 2], &str)] = &[
    // Classic CDF-1: `float`, land masked by `_FillValue`, and latitude stored
    // south to north, which is a row order a host has to read off the georef
    // rather than assume.
    ("ersst", "ersst_v5_187001_cdf1.nc", 2, [44, 90], "lev"),
    // NetCDF-4 / HDF5, chunked and deflated, and packed: `int16` with
    // `scale_factor` and `add_offset`, so the slice crosses in physical units
    // only if the CF rule ran. Its two variables mask different cells.
    ("oisst", "oisst_avhrr_v2.nc", 2, [21, 5], "zlev"),
];

/// GeoTIFF fixtures, relative to `crates/`.
const TIF: &str = "fieldglass-geotiff/tests/fixtures/";

/// Zipped Zarr stores, relative to `crates/`.
const ZIPS: &str = "fieldglass-zarr/tests/fixtures/zips/";

/// The GeoTIFF subjects (#1980), with how many bands the first image holds.
/// Each is one variable, `band_data` on `(band, y, x)`, placed by the file's
/// own tags.
const SUBJECTS_TIF: &[(&str, &str, u32)] = &[
    // Three Int16 bands, each with its own scale, offset and units in
    // `GDAL_METADATA`, and no-data -9999: a band crosses in physical units
    // only if its own rule ran, and a host that ignored the band would answer
    // band 0's values three times.
    ("geotiff_scaled", "scaled_i16_3band.tif", 3),
    // One Float32 band whose no-data is NaN, masked by the NaN fill rule.
    ("geotiff_nan", "nodata_nan_f32.tif", 1),
];

/// The arguments of one slice: `variable` on its `lat × lon` plane, which is
/// positions 2 and 3 of both NetCDF subjects' axes, held at `selection`.
///
/// The axes are stated rather than read from the file, because `cases` does no
/// I/O. The `variables` case of each subject records the detected axes, so a
/// detection that moved disagrees there first.
fn slice(variable: u32, selection: Selection) -> Args {
    Args {
        dtype: Some(Dtype::Auto),
        variable: Some(variable),
        y_dim: Some(2),
        x_dim: Some(3),
        selection: Some(selection),
        ..Args::default()
    }
}

/// The arguments of one line: `variable` read along its dimension `along`,
/// held at `selection` everywhere else (#172).
fn line(variable: u32, along: u32, selection: Selection) -> Args {
    Args {
        dtype: Some(Dtype::Auto),
        variable: Some(variable),
        along_dim: Some(along),
        selection: Some(selection),
        ..Args::default()
    }
}

/// The four geographic points every field is probed at.
///
/// Chosen so that each of the subjects above answers at least one of them with
/// a hit and at least one with a miss: `null` from `probe` is a recorded result
/// here, not an untested path. The two poles are included because they are
/// where a conformal inverse is least well conditioned.
const PROBE_POINTS: [(f64, f64); 4] = [(0.0, 0.0), (45.0, -100.0), (89.5, 10.0), (-89.5, -170.0)];

/// Every case the suite runs, in the order it records them.
///
/// Built in code rather than read from the file so that adding a case is a
/// source change a reviewer sees, and so a recording that has lost one fails
/// the case-list check instead of quietly covering less.
#[must_use]
pub fn cases() -> Vec<Case> {
    let mut out = Vec::new();
    let subjects: Vec<(String, String, Option<Vec<String>>)> = SUBJECTS
        .iter()
        .map(|(tag, file)| ((*tag).to_string(), format!("{G2}{file}"), None))
        .chain(
            SUBJECTS_G1
                .iter()
                .map(|(tag, file)| ((*tag).to_string(), format!("{G1}{file}"), None)),
        )
        .chain(SUBJECTS_ATTACHED.iter().map(|(tag, file, attach)| {
            (
                (*tag).to_string(),
                (*file).to_string(),
                Some(attach.iter().map(|a| (*a).to_string()).collect()),
            )
        }))
        .collect();

    for (tag, fixture, attach) in &subjects {
        let mut push = |suffix: &str, op: Op, args: Args| {
            out.push(Case {
                id: format!("{tag}/{suffix}"),
                fixture: fixture.clone(),
                op,
                args: Args {
                    attach: attach.clone(),
                    ..args
                },
            });
        };

        push("open", Op::Open, Args::default());
        push("message", Op::Message, Args::default());

        // All three dtypes: `auto` is the contract's own rule (narrow only
        // what survives the round trip), and the two explicit widths are the
        // downcast a host asks for by name.
        for (name, dtype) in [
            ("auto", Dtype::Auto),
            ("f32", Dtype::F32),
            ("f64", Dtype::F64),
        ] {
            push(
                &format!("decode/{name}"),
                Op::Decode,
                Args {
                    dtype: Some(dtype),
                    ..Args::default()
                },
            );
        }

        // Both resamplings, and a window that is not the grid's own extent.
        for resampling in crate::Resampling::ALL.iter().copied() {
            push(
                &format!("warp/{}", resampling.as_str()),
                Op::Warp,
                Args {
                    resampling: Some(resampling),
                    ..Args::default()
                },
            );
        }
        push(
            "warp/window",
            Op::Warp,
            Args {
                resampling: Some(crate::Resampling::Bilinear),
                bounds: Some([-20.0, 40.0, -30.0, 60.0]),
                ..Args::default()
            },
        );
        // The caller's own raster (#465). Two cases, because the two halves of
        // "this window at W × H pixels" fail differently: a size alone proves
        // the raster is the caller's rather than the source's, and a size with
        // a window proves the two compose — a host that applied one and dropped
        // the other would still match the case above.
        //
        // Non-square, and neither edge a multiple of the source's, so a host
        // that quietly kept `ni × nj`, or scaled one axis and not the other,
        // reports different dimensions and different samples rather than the
        // same ones by luck.
        push(
            "warp/sized",
            Op::Warp,
            Args {
                resampling: Some(crate::Resampling::Bilinear),
                width: Some(37),
                height: Some(23),
                ..Args::default()
            },
        );
        push(
            "warp/sized_window",
            Op::Warp,
            Args {
                resampling: Some(crate::Resampling::Bilinear),
                bounds: Some([-20.0, 40.0, -30.0, 60.0]),
                width: Some(37),
                height: Some(23),
                ..Args::default()
            },
        );

        push(
            "palette/viridis",
            Op::Palette,
            Args {
                colormap: Some("viridis".to_string()),
                reversed: Some(false),
                scale: Some(crate::ScaleMode::Linear),
                ..Args::default()
            },
        );
        // A reversed ramp over a manual range under the log scale: the three
        // knobs that transform the domain, all moved off their defaults at
        // once so a host that dropped one cannot match by accident.
        push(
            "palette/log_reversed_ranged",
            Op::Palette,
            Args {
                colormap: Some("plasma".to_string()),
                reversed: Some(true),
                scale: Some(crate::ScaleMode::Log10),
                range_min: Some(1.0),
                range_max: Some(1000.0),
                ..Args::default()
            },
        );

        // Both orientations. North up is the default a host gets for free;
        // flipped composes with the message's own `jScansPositively` flag.
        for flip in crate::Orientation::ALL.iter().copied() {
            push(
                &format!("render/{}", flip.as_str()),
                Op::Render,
                Args {
                    colormap: Some("viridis".to_string()),
                    reversed: Some(false),
                    scale: Some(crate::ScaleMode::Linear),
                    orientation: Some(flip),
                    ..Args::default()
                },
            );
        }

        for (lat, lon) in PROBE_POINTS {
            push(
                &format!("probe/{lat}_{lon}"),
                Op::Probe,
                Args {
                    lat: Some(lat),
                    lon: Some(lon),
                    ..Args::default()
                },
            );
        }

        push(
            "contours/auto",
            Op::Contours,
            Args {
                levels: Some(Vec::new()),
                ..Args::default()
            },
        );
        push(
            "contours/explicit",
            Op::Contours,
            Args {
                levels: Some(vec![250.0, 275.0, 300.0]),
                ..Args::default()
            },
        );

        // Every combination, of the field with **itself**.
        //
        // Not a degenerate case: `a_minus_b` is zero everywhere present,
        // `a_plus_b` is `2A`, `mean` is `A` again, `ratio` is `1` except where
        // `A` is zero and the divide drops the cell, and `b_minus_a` is the sign
        // mirror of the first — five distinct recordings, so a host that ignored
        // `op` could match at most one of them. The dtype the result narrows to
        // differs per op as well, which is what pins the `Dtype::Auto` rule on
        // a *computed* field rather than only on a decoded one.
        //
        // A pair would be better, and there is no pair to be had: every GRIB
        // fixture in the committed corpus holds exactly one message, so a
        // second index would be out of range. The **refusal** therefore has no
        // case here — it is unit-tested in `combine.rs` (one case per property
        // the gate compares) and in `fieldglass-napi`.
        for op in fieldglass_core::CombineOp::ALL.iter().copied() {
            push(
                &format!("combine/{}", op.as_str()),
                Op::Combine,
                Args {
                    dtype: Some(Dtype::Auto),
                    combine_op: Some(op),
                    ..Args::default()
                },
            );
        }
    }

    // ---- The variable-addressed subjects (#679) ----------------------------
    //
    // `open` records `addressing`, `variables` and `dimensions` are the listing
    // a host builds its picker from, and one slice per variable is the field it
    // then decodes: first time step, first level, the whole `lat × lon` plane.
    for (tag, file, variables, [y, x], level) in SUBJECTS_NC {
        let fixture = format!("{NC}{file}");
        let mut push = |suffix: &str, op: Op, args: Args| {
            out.push(Case {
                id: format!("{tag}/{suffix}"),
                fixture: fixture.clone(),
                op,
                args,
            });
        };
        push("open", Op::Open, Args::default());
        push("variables", Op::Variables, Args::default());
        push("dimensions", Op::Dimensions, Args::default());
        // What the listing leaves out, and why: both hosts' `leftOut()` and
        // `undrawable()` (#1073). Neither subject leaves an array out, and both
        // hold coordinate arrays no map is drawn from, so between them and the
        // `unsupported_type` subject below every list is pinned empty and not.
        push("left_out", Op::LeftOut, Args::default());
        push("undrawable", Op::Undrawable, Args::default());
        for variable in 0..*variables {
            push(
                &format!("decode_slice/{variable}"),
                Op::DecodeSlice,
                slice(
                    variable,
                    Selection::new().with_index("time", 0).with_index(*level, 0),
                ),
            );
            // Along latitude, position 2 of both subjects' axes: the one axis
            // long enough in both files to make a line worth the name, where
            // `time` and `lev` are a single step.
            push(
                &format!("decode_line/{variable}"),
                Op::DecodeLine,
                line(
                    variable,
                    2,
                    Selection::new()
                        .with_index("time", 0)
                        .with_index(*level, 0)
                        .with_index("lon", 0),
                ),
            );
        }
        // Along time and along the level, one step each, at a cell holding
        // data: the lines whose `coordinateCalendar` and `coordinateVertical`
        // are not `null` (#1575). ERSST's time is on the `360_day` calendar and
        // OISST's states none, and both levels are depths, `positive = "down"`.
        // A host that always answered `null` for either key would pass the
        // latitude lines above, where both are `null`.
        let cell = Selection::new().with_index("lat", *y).with_index("lon", *x);
        push(
            "decode_line/time",
            Op::DecodeLine,
            line(0, 0, cell.clone().with_index(*level, 0)),
        );
        push(
            "decode_line/level",
            Op::DecodeLine,
            line(0, 1, cell.with_index("time", 0)),
        );
    }

    // ---- The GeoTIFF subjects (#1980) --------------------------------------
    //
    // The listing a host builds its picker from, each band of the first image
    // as a slice on `(y, x)`, a line across it, and every axis's coordinates.
    for (tag, file, bands) in SUBJECTS_TIF {
        let fixture = format!("{TIF}{file}");
        let mut push = |suffix: &str, op: Op, args: Args| {
            out.push(Case {
                id: format!("{tag}/{suffix}"),
                fixture: fixture.clone(),
                op,
                args,
            });
        };
        push("open", Op::Open, Args::default());
        push("variables", Op::Variables, Args::default());
        push("dimensions", Op::Dimensions, Args::default());
        push("left_out", Op::LeftOut, Args::default());
        push("undrawable", Op::Undrawable, Args::default());
        // Neither subject has a problem the reader read past, so both answer
        // an empty list; `geotiff_predictor_ignored/findings` below is the
        // one that is not (ADR-0022).
        push("findings", Op::Findings, Args::default());
        for band in 0..*bands {
            push(
                &format!("decode_slice/{band}"),
                Op::DecodeSlice,
                Args {
                    dtype: Some(Dtype::Auto),
                    variable: Some(0),
                    y_dim: Some(1),
                    x_dim: Some(2),
                    selection: Some(Selection::new().with_index("band", band)),
                    ..Args::default()
                },
            );
        }
        // Along `x`, in the last band, on the tenth row.
        push(
            "decode_line/x",
            Op::DecodeLine,
            line(
                0,
                2,
                Selection::new()
                    .with_index("band", bands - 1)
                    .with_index("y", 9),
            ),
        );
        for dim in 0..3 {
            push(
                &format!("axis_values/{dim}"),
                Op::AxisValues,
                Args {
                    variable: Some(0),
                    along_dim: Some(dim),
                    ..Args::default()
                },
            );
        }
    }

    // ---- The coordinates of each axis (#1575) ------------------------------
    //
    // Every axis of the first variable of each NetCDF subject, the coordinates
    // a host labels a cross-section with: time with its calendar, the level
    // with its orientation, and the two horizontal axes with neither.
    let axis = |variable: u32, dim: u32| Args {
        variable: Some(variable),
        along_dim: Some(dim),
        ..Args::default()
    };
    for (tag, file, _, _, _) in SUBJECTS_NC {
        for dim in 0..4 {
            out.push(Case {
                id: format!("{tag}/axis_values/{dim}"),
                fixture: format!("{NC}{file}"),
                op: Op::AxisValues,
                args: axis(0, dim),
            });
        }
    }
    // Axes whose attributes were not read (#1687), each with its `notDated`:
    // `pr`'s `step`, whose calendar was read only in part, and the `y` and `x`
    // that lost their units.
    for dim in 0..3 {
        out.push(Case {
            id: format!("unread_axes/axis_values/{dim}"),
            fixture: format!("{NC}netcdf4_unread_axes.nc"),
            op: Op::AxisValues,
            args: axis(0, dim),
        });
    }
    // Times whose `calendar` is a number (#1645), each with its
    // `calendarNotDated`: `t`'s, one number, and `u`'s, a list. `v`'s is empty,
    // noted in `notDated` instead.
    for (id, variable) in [("t", 0), ("u", 1), ("v", 2)] {
        out.push(Case {
            id: format!("numeric_calendar/axis_values/{id}"),
            fixture: format!("{NC}netcdf_numeric_calendar.nc"),
            op: Op::AxisValues,
            args: axis(variable, 0),
        });
    }

    // A time axis missing some of its coordinates (#2535), the one axis here
    // with `coordinatesWithGaps`: a NetCDF-4 `time` written for 2 of the 5
    // records its unlimited dimension holds.
    out.push(Case {
        id: "unlimited_gaps/axis_values/time".to_string(),
        fixture: format!("{NC}netcdf4_unlimited_longer_variable.nc"),
        op: Op::AxisValues,
        args: axis(0, 0),
    });
    // A line along it (#2559), the one line here with `coordinatesWithGaps`:
    // `b`, written for all 5 records.
    out.push(Case {
        id: "unlimited_gaps/decode_line/time".to_string(),
        fixture: format!("{NC}netcdf4_unlimited_longer_variable.nc"),
        op: Op::DecodeLine,
        args: line(1, 0, Selection::new().with_index("y", 0).with_index("x", 0)),
    });

    // A pressure coordinate stated in `Pa` (#2440), the one axis here that
    // `Vertical.pascals` is true of: read on its own, and along a line, the
    // only one of the two the browser module binds.
    let pressure = "fieldglass/tests/fixtures/pressure_levels.nc".to_string();
    out.push(Case {
        id: "pressure_pa/axis_values/0".to_string(),
        fixture: pressure.clone(),
        op: Op::AxisValues,
        args: axis(0, 0),
    });
    out.push(Case {
        id: "pressure_pa/decode_line/level".to_string(),
        fixture: pressure,
        op: Op::DecodeLine,
        args: line(
            0,
            0,
            Selection::new().with_index("lat", 0).with_index("lon", 0),
        ),
    });

    // ---- A message as a list shows it (#811) -------------------------------
    //
    // Message 0 of every GRIB subject, so the reduced Gaussian one is among
    // them; the band-limited spectral message; two derived forecasts; then an
    // index past the end and a variable-addressed file. Each listing is also
    // held to its subject's `message` case (`tests::every_listing_is_its_message`).
    let listing = |id: String, fixture: String, index: u32| Case {
        id,
        fixture,
        op: Op::MessageListing,
        args: Args {
            index,
            ..Args::default()
        },
    };
    out.extend(
        SUBJECTS
            .iter()
            .map(|(tag, file)| (tag, format!("{G2}{file}")))
            .chain(
                SUBJECTS_G1
                    .iter()
                    .map(|(tag, file)| (tag, format!("{G1}{file}"))),
            )
            .map(|(tag, fixture)| listing(format!("{tag}/message_listing"), fixture, 0)),
    );
    out.extend(SUBJECTS_ATTACHED.iter().map(|(tag, file, attach)| {
        let mut case = listing(format!("{tag}/message_listing"), (*file).to_string(), 0);
        case.args.attach = Some(attach.iter().map(|a| (*a).to_string()).collect());
        case
    }));
    out.extend([
        listing(
            "spectral_truncated/message_listing".to_string(),
            format!("{G2}spectral_simple_t383.grib2"),
            0,
        ),
        // A derived forecast, and one whose kind is coded missing, so a host is
        // seen to send `derivedForecast` with a value (#1850).
        listing(
            "uv_derived_grib2/message_listing/spread".to_string(),
            "fieldglass/tests/fixtures/uv_derived.grib2".to_string(),
            3,
        ),
        listing(
            "uv_derived_grib2/message_listing/missing".to_string(),
            "fieldglass/tests/fixtures/uv_derived.grib2".to_string(),
            4,
        ),
        listing(
            "error/message_listing/no_such_message".to_string(),
            format!("{G2}regular_latlon_surface.grib2"),
            9_999,
        ),
        listing(
            "error/message_listing/wrong_addressing".to_string(),
            format!("{NC}ersst_v5_187001_cdf1.nc"),
            0,
        ),
    ]);

    // ---- Whether u and v belong together (#1140) ---------------------------
    //
    // Message 0, the u at 10 m, with each v of the two files (see
    // `tools/build_conformance_uv_fixtures.py` for what each is), and the
    // 850 hPa v as u; then an index past the end of each file; the pairs that
    // need their own u (one height in two spellings, one layer, one named
    // level, two ensemble members); a derived forecast against a member and
    // against another derived forecast; and the first two ERSST variables.
    let mismatch = |id: String, fixture: &str, (u, v): (u32, u32)| Case {
        id,
        fixture: fixture.to_string(),
        op: Op::VectorMismatch,
        args: Args {
            index: u,
            index_v: v,
            ..Args::default()
        },
    };
    let uv2 = "fieldglass/tests/fixtures/uv_mismatch.grib2";
    let uv1 = "fieldglass/tests/fixtures/uv_mismatch.grib1";
    let ersst = format!("{NC}ersst_v5_187001_cdf1.nc");
    for (tag, fixture, names) in [
        (
            "uv_mismatch_grib2",
            uv2,
            &[
                "same",
                "level",
                "time",
                "level_and_time",
                "same_height_rescaled",
                "same_valid_time_other_run",
                "tenths_of_a_metre",
                "tenths_rescaled",
                "named_surface",
                "missing_surface",
                "missing_value",
                "layer_to_the_ground",
                "layer_to_the_ground_other_octets",
            ][..],
        ),
        (
            "uv_mismatch_grib1",
            uv1,
            &[
                "same",
                "level",
                "time",
                "level_and_time",
                "named_level",
                "named_level_other_octets",
                "missing_level",
            ][..],
        ),
    ] {
        for (v, name) in (1..).zip(names) {
            out.push(mismatch(
                format!("{tag}/vector_mismatch/{name}"),
                fixture,
                (0, v),
            ));
        }
        let end = 1 + u32::try_from(names.len()).expect("a few");
        out.push(mismatch(
            format!("{tag}/vector_mismatch/past_the_end"),
            fixture,
            (0, end),
        ));
    }
    out.push(mismatch(
        "uv_mismatch_grib2/vector_mismatch/level_other_way_round".to_string(),
        uv2,
        (2, 0),
    ));
    out.push(mismatch(
        "uv_mismatch_grib2/vector_mismatch/u_past_the_end".to_string(),
        uv2,
        (14, 0),
    ));
    // One height in two spellings, and one layer with two ground values, each
    // pair asked of its own u.
    out.push(mismatch(
        "uv_mismatch_grib2/vector_mismatch/tenths_two_spellings".to_string(),
        uv2,
        (7, 8),
    ));
    out.push(mismatch(
        "uv_mismatch_grib2/vector_mismatch/one_layer_two_ground_values".to_string(),
        uv2,
        (12, 13),
    ));
    out.push(mismatch(
        "uv_mismatch_grib1/vector_mismatch/one_named_level_two_octets".to_string(),
        uv1,
        (5, 6),
    ));
    let members = "fieldglass/tests/fixtures/uv_members.grib2";
    out.push(mismatch(
        "uv_members_grib2/vector_mismatch/same_member".to_string(),
        members,
        (0, 1),
    ));
    out.push(mismatch(
        "uv_members_grib2/vector_mismatch/two_members".to_string(),
        members,
        (0, 2),
    ));
    // GRIB1 members, from ECMWF's local definition 1 and NCEP's ensemble
    // extension (#1793).
    let members1 = "fieldglass/tests/fixtures/uv_members.grib1";
    for (name, pair) in [
        ("same_member", (0, 1)),
        ("two_members", (0, 2)),
        ("two_ncep_members", (3, 4)),
    ] {
        out.push(mismatch(
            format!("uv_members_grib1/vector_mismatch/{name}"),
            members1,
            pair,
        ));
    }
    // And the member on the wire: `ensembleMember` 7 from ECMWF's octet 50,
    // and 5 from NCEP's identification number.
    for (name, index) in [("ecmwf", 2), ("ncep", 4)] {
        out.push(Case {
            id: format!("uv_members_grib1/message/{name}"),
            fixture: members1.to_string(),
            op: Op::Message,
            args: Args {
                index,
                ..Args::default()
            },
        });
    }
    // A derived forecast against a member and against another derived
    // forecast (#1794).
    let derived = "fieldglass/tests/fixtures/uv_derived.grib2";
    for (name, pair) in [
        ("mean_against_mean", (0, 1)),
        ("mean_against_member", (0, 2)),
        ("mean_against_spread", (0, 3)),
        ("mean_against_missing", (0, 4)),
        ("mean_against_4_12_mean", (0, 5)),
        ("member_against_4_12_mean", (6, 5)),
        ("two_members", (6, 2)),
    ] {
        out.push(mismatch(
            format!("uv_derived_grib2/vector_mismatch/{name}"),
            derived,
            pair,
        ));
    }
    out.push(mismatch(
        "ersst/vector_mismatch/variables".to_string(),
        &ersst,
        (0, 1),
    ));
    out.push(mismatch(
        "ersst/vector_mismatch/past_the_end".to_string(),
        &ersst,
        (0, 9),
    ));

    // ---- Messages and variables found by name (#1071) ---------------------
    //
    // The filter over the GRIB1 file whose keys agree with eccodes', with the
    // where-clauses `tests/find_by_name.rs` replays from `grib_ls -w`; GRIB2
    // levels as numbers, a surface by its name, and `missing`; the members
    // and derived forecasts a filter cannot tell apart; and the refusals.
    // Then the variable lookup: a name in two groups, each by its whole name,
    // a root name that also ends a nested one, the end of a nested name, a
    // name no variable has, and a message stream.
    out.extend(find_cases());

    // ---- A GRIB file's messages grouped into hypercubes (#2292) ------------
    //
    // The GFS cut, whose groups have level, forecast and reference-time
    // dimensions and are sparse; GRIB2 members;
    // GRIB1 members read from NCEP's extension; and a variable container's
    // refusal.
    out.extend(group_cases());

    // ---- A colormap sent as a table (#236) ---------------------------------
    //
    // How an imported color table reaches the painter. One fixture is enough:
    // what is under test is that every host carries the 768 bytes to `core`
    // intact and in order, which the palette's sampled entries and the render's
    // sampled pixels both show. The ramp is no registry map's, and its three
    // channels run in different directions, so a table read back to front, or
    // with its channels rotated, cannot match.
    let table: Vec<u8> = (0..=255u8)
        .flat_map(|i| [i, 255 - i, i.wrapping_mul(37)])
        .collect();
    // ---- A spectral field past what the synthesis grid carries (#637) -------
    //
    // T383 against the 0.5° grid's T359: the map is band-limited and labeled,
    // and `probe_message` reads both the value the map shows and the full sum
    // beside it. Four cases rather than a subject with its 23: every host binds
    // the same routing for this fixture as for the T63 one, and what is new is
    // only the label and the two-value probe. The probed point is a node of the
    // synthesis grid, so both hosts evaluate at the same point.
    let truncated = format!("{G2}spectral_simple_t383.grib2");
    for (id, op, args) in [
        ("spectral_truncated/message", Op::Message, Args::default()),
        (
            "spectral_truncated/decode",
            Op::Decode,
            Args {
                dtype: Some(Dtype::Auto),
                ..Args::default()
            },
        ),
        (
            "spectral_truncated/probe_message",
            Op::ProbeMessage,
            Args {
                lat: Some(45.5),
                lon: Some(120.0),
                ..Args::default()
            },
        ),
        // The full-detail value at the same node, asked for on its own. The
        // point is not symmetric under a swap: latitude 120 is off the grid,
        // so a binding that passed `(lon, lat)` answers `null` here.
        (
            "spectral_truncated/full_detail",
            Op::FullDetail,
            Args {
                lat: Some(45.5),
                lon: Some(120.0),
                ..Args::default()
            },
        ),
        // A second node, in the southern hemisphere and just west of the
        // meridian, so a sign or wrap error in either coordinate lands on
        // another cell. It is one of the points
        // `spectral_simple_t383.truncation.oracle.json` evaluates independently
        // (as longitude 359.5), so the recording has an oracle beside it.
        (
            "spectral_truncated/full_detail_south_west",
            Op::FullDetail,
            Args {
                lat: Some(-30.0),
                lon: Some(-0.5),
                ..Args::default()
            },
        ),
    ] {
        out.push(Case {
            id: id.to_string(),
            fixture: truncated.clone(),
            op,
            args,
        });
    }
    // ---- A message's level coordinate (#2565) --------------------------------
    //
    // The kinds the subjects above do not reach: `other` (a sigma level in
    // each edition, and a GRIB1 code no table names), a GRIB1 isobaric
    // surface in pascals (type 210), and `null` (a GRIB1 layer and a GRIB2
    // whole-atmosphere surface). `message` records `levelCoordinate` with
    // the rest of the message.
    for (id, file, index) in [
        ("level_coordinate/grib1_layer", "message_filter.grib1", 3),
        ("level_coordinate/grib1_sigma", "message_filter.grib1", 5),
        ("level_coordinate/grib1_pascals", "message_filter.grib1", 8),
        ("level_coordinate/grib1_unnamed", "message_filter.grib1", 9),
        ("level_coordinate/grib2_sigma", "message_filter.grib2", 7),
        (
            "level_coordinate/grib2_atmosphere",
            "message_filter.grib2",
            11,
        ),
    ] {
        out.push(Case {
            id: id.to_string(),
            fixture: format!("fieldglass/tests/fixtures/{file}"),
            op: Op::Message,
            args: Args {
                index,
                ..Args::default()
            },
        });
    }
    // And below the limit, where `probe_message` is `probe` of the decoded
    // field with no second value, and `full_detail` is `null`: the field
    // already holds every wavenumber the file does.
    for (id, op) in [
        ("spectral/probe_message", Op::ProbeMessage),
        ("spectral/full_detail", Op::FullDetail),
    ] {
        out.push(Case {
            id: id.to_string(),
            fixture: format!("{G2}spectral_simple_t63.grib2"),
            op,
            args: Args {
                lat: Some(45.5),
                lon: Some(120.0),
                ..Args::default()
            },
        });
    }

    // A HEALPix grid whose `Lo` is not 45° is drawn turned, and its message
    // says so in `gridTurned` (#2103): Lo 0 with the sentence about the
    // eccodes sample, Lo 100.5 without it. The `healpix` subject's own
    // `message` case is the standard grid, which says nothing. A host that
    // dropped the key is red here alone.
    for (id, file) in [
        ("healpix_lo0", "healpix_n4_ring_lo0.grib2"),
        ("healpix_lo100p5", "healpix_n2_nested_lo100p5.grib2"),
    ] {
        for (op, name) in [
            (Op::Message, "message"),
            (Op::MessageListing, "message_listing"),
        ] {
            out.push(Case {
                id: format!("{id}/{name}"),
                fixture: format!("{G2}{file}"),
                op,
                args: Args::default(),
            });
        }
    }

    // A HEALPix message whose placement is refused (#2119): message 0 codes
    // `Lo` missing and message 1 states a grid point position code table 3.8
    // reserves, so both are `refused`; message 2 states position 0, which the
    // table defines and this build does not place, so it is `unsupported`.
    // Each carries `placementRefusal`, and `decode` refuses each with it. A
    // host that dropped the key, or did not pass `refused` through, is red
    // here.
    for index in 0..3u32 {
        for (op, name) in [
            (Op::Message, "message"),
            (Op::MessageListing, "message_listing"),
            (Op::Decode, "decode"),
        ] {
            out.push(Case {
                id: format!("healpix_refused/{index}/{name}"),
                fixture: format!("{G2}healpix_n4_ring_refused.grib2"),
                op,
                args: Args {
                    index,
                    dtype: (op == Op::Decode).then_some(Dtype::Auto),
                    ..Args::default()
                },
            });
        }
    }

    // A GRIB2 field whose bitmap is shorter than its grid (#2004): `decode`
    // refuses it as `decode`, and the error's `rule` names the rule its
    // check enforces, `grib2.bitmap.length`. A host that dropped the key is
    // red here.
    out.push(Case {
        id: "grib2_rule/0/decode".to_string(),
        fixture: "fieldglass-grib2/tests/validator_fixtures/bitmap_short.grib2".to_string(),
        op: Op::Decode,
        args: Args {
            dtype: Some(Dtype::Auto),
            ..Args::default()
        },
    });
    // A GRIB2 grid past the points one field may hold (#2556): `decode`
    // refuses it as `unsupported`, and its `rule` names the reader limit
    // `validate_grib2` reports it under, `fieldglass.grib2.point-limit`
    // (#2573). Every other `unsupported` case records `rule: null`.
    out.push(Case {
        id: "grib2_rule/unsupported/decode".to_string(),
        fixture: "fieldglass-grib2/tests/validator_fixtures/point_limit.grib2".to_string(),
        op: Op::Decode,
        args: Args {
            dtype: Some(Dtype::Auto),
            ..Args::default()
        },
    });

    let latlon = format!("{G2}regular_latlon_surface.grib2");
    // The range a render and a palette report (#1156), off the automatic
    // default: both ends inside the data, so cells clamp at each end and the
    // counts are not zero, and one end alone, so the other comes from the
    // data. The field runs 270.47..311.10.
    //
    // Two more pin the counting where it can part from the painting: a field
    // with masked cells (complex packing with missing values, 46 of its 496
    // cells absent), so `present` is below `total`, and each width a host can
    // decode to, since `palette_range` counts an `f32` field by widening it
    // cell by cell rather than through the painter's copy.
    let mvm = format!("{G2}complex_mvm1_regular_latlon.grib2");
    for (id, op, fixture, dtype, min, max) in [
        (
            "render/range_clamped",
            Op::Render,
            &latlon,
            None,
            Some(280.0),
            Some(300.0),
        ),
        (
            "palette/range_clamped",
            Op::Palette,
            &latlon,
            None,
            Some(280.0),
            Some(300.0),
        ),
        (
            "render/range_min_only",
            Op::Render,
            &latlon,
            None,
            Some(290.0),
            None,
        ),
        (
            "palette/range_min_only",
            Op::Palette,
            &latlon,
            None,
            Some(290.0),
            None,
        ),
        (
            "render/range_masked",
            Op::Render,
            &mvm,
            None,
            Some(280.0),
            Some(300.0),
        ),
        (
            "palette/range_masked",
            Op::Palette,
            &mvm,
            None,
            Some(280.0),
            Some(300.0),
        ),
        (
            "render/range_masked_f32",
            Op::Render,
            &mvm,
            Some(Dtype::F32),
            Some(280.0),
            Some(300.0),
        ),
        (
            "palette/range_masked_f32",
            Op::Palette,
            &mvm,
            Some(Dtype::F32),
            Some(280.0),
            Some(300.0),
        ),
        (
            "render/range_masked_f64",
            Op::Render,
            &mvm,
            Some(Dtype::F64),
            Some(280.0),
            Some(300.0),
        ),
        (
            "palette/range_masked_f64",
            Op::Palette,
            &mvm,
            Some(Dtype::F64),
            Some(280.0),
            Some(300.0),
        ),
    ] {
        out.push(Case {
            id: id.to_string(),
            fixture: fixture.clone(),
            op,
            args: Args {
                dtype,
                colormap: Some("viridis".to_string()),
                reversed: Some(false),
                scale: Some(crate::ScaleMode::Linear),
                range_min: min,
                range_max: max,
                orientation: Some(crate::Orientation::NorthUp),
                ..Args::default()
            },
        });
    }
    for (id, op) in [
        ("palette/colormap_table", Op::Palette),
        ("render/colormap_table", Op::Render),
    ] {
        out.push(Case {
            id: id.to_string(),
            fixture: latlon.clone(),
            op,
            args: Args {
                colormap_table: Some(table.clone()),
                reversed: Some(true),
                scale: Some(crate::ScaleMode::Linear),
                orientation: Some(crate::Orientation::NorthUp),
                ..Args::default()
            },
        });
    }

    // ---- A JPEG 2000 message drawn at a coarser level (#1082) ---------------
    //
    // RAP, NCEP's own Lambert surface temperature: the derived grid, the
    // display field drawn and warped, its range taken from the full field's
    // stats, and the two refusals a host branches on. `f64` so the addon,
    // whose fields are always `f64`, compares the samples too.
    let rap = format!("{G2}rap_jpeg2000_lambert.grib2");
    let display = |reduction: u8| Args {
        dtype: Some(Dtype::F64),
        reduction: Some(reduction),
        ..Args::default()
    };
    for (id, op, args) in [
        ("reduced/decode_display", Op::DecodeDisplay, display(1)),
        // Reduction zero is `decode`'s field.
        ("reduced/decode_display_r0", Op::DecodeDisplay, display(0)),
        (
            "reduced/render_display",
            Op::RenderDisplay,
            Args {
                colormap: Some("viridis".to_string()),
                reversed: Some(false),
                scale: Some(crate::ScaleMode::Linear),
                orientation: Some(crate::Orientation::NorthUp),
                ..display(1)
            },
        ),
        (
            "reduced/warp_display",
            Op::WarpDisplay,
            Args {
                resampling: Some(crate::Resampling::Bilinear),
                width: Some(64),
                height: Some(48),
                ..display(1)
            },
        ),
        ("reduced/palette_display", Op::PaletteDisplay, display(1)),
        // Both ends manual reads no data, so no stats are needed.
        (
            "reduced/palette_display_manual",
            Op::PaletteDisplay,
            Args {
                full_stats: Some(false),
                range_min: Some(270.0),
                range_max: Some(320.0),
                ..display(1)
            },
        ),
        // An end left to the data and no stats to take it from.
        (
            "error/display_without_full_stats",
            Op::PaletteDisplay,
            Args {
                full_stats: Some(false),
                ..display(1)
            },
        ),
    ] {
        out.push(Case {
            id: id.to_string(),
            fixture: rap.clone(),
            op,
            args,
        });
    }
    // Simple packing has no pyramid: refused as `unsupported`, so a host asks
    // again at reduction zero.
    out.push(Case {
        id: "error/display_without_a_pyramid".to_string(),
        fixture: latlon.clone(),
        op: Op::DecodeDisplay,
        args: display(1),
    });

    // ---- The start of a message, streaming in (#1785) -----------------------
    //
    // RAP cut inside §7: §0 to §6 are 186 bytes with §7's header, and the
    // codestream holds reduction 1 whole from 27,071 bytes. At that cut the
    // field is reduction 1, one byte short it is reduction 2, and the field
    // says which; a partial message with no pyramid is `unsupported`.
    let prefix = |bytes: usize, reduction: u8| Args {
        truncate: Some(186 + bytes),
        ..display(reduction)
    };
    for (id, fixture, args) in [
        ("prefix/decode_display", &rap, prefix(27_071, 1)),
        ("prefix/decode_display_short", &rap, prefix(27_070, 1)),
        (
            "error/display_prefix_without_a_pyramid",
            &latlon,
            Args {
                truncate: Some(200),
                ..display(1)
            },
        ),
    ] {
        out.push(Case {
            id: id.to_string(),
            fixture: fixture.clone(),
            op: Op::DecodeDisplay,
            args,
        });
    }

    // ---- The error cases, one per `Error` code -----------------------------
    //
    // Every code in `Suite::error_codes` has to be reachable through a call a
    // host can make, or "the codes are stable" is a claim about an enum rather
    // than about the API. These five are that proof.
    out.push(Case {
        // Not a container at all. Three bytes is short of the indicator
        // section, so detection recognizes nothing — as against the `decode`
        // case below, where enough of the header survives to be recognized as
        // GRIB and only then fails to parse.
        id: "error/unsupported_format".to_string(),
        fixture: latlon.clone(),
        op: Op::Open,
        args: Args {
            truncate: Some(3),
            ..Args::default()
        },
    });
    out.push(Case {
        id: "error/no_such_message".to_string(),
        fixture: latlon.clone(),
        op: Op::Message,
        args: Args {
            index: 9_999,
            ..Args::default()
        },
    });
    out.push(Case {
        // The indicator and the section table survive; the data section does
        // not, so the file opens and the decode fails.
        id: "error/decode".to_string(),
        fixture: latlon.clone(),
        op: Op::Decode,
        args: Args {
            truncate: Some(200),
            dtype: Some(Dtype::Auto),
            ..Args::default()
        },
    });
    out.push(Case {
        // A valid message in a template no host decodes to a grid: bi-Fourier
        // coefficients (5.53). It is `unsupported`, not the `decode` of a
        // damaged file above (#1061).
        id: "error/unsupported_template".to_string(),
        fixture: format!("{G2}bifourier_ellipse_ieee32.grib2"),
        op: Op::Decode,
        args: Args {
            dtype: Some(Dtype::Auto),
            ..Args::default()
        },
    });
    // One decode per message of two built files (#2155), each refused with
    // the class #1061 and #2155 set: damage is `decode`, a valid message
    // this build does not read is `unsupported`. Built by
    // `tools/build_conformance_error_class_fixtures.py`.
    for (file, index, name) in [
        // GRIB2 IEEE precision 0, which Code Table 5.7 reserves, in a message
        // that follows tables version 37, and in one that follows 38, which
        // may define it.
        ("error_classes.grib2", 0, "reserved_under_tables_37"),
        ("error_classes.grib2", 1, "reserved_under_tables_38"),
        // Values Code Tables 5.5 and 5.6 reserve.
        (
            "error_classes.grib2",
            2,
            "reserved_missing_value_management",
        ),
        (
            "error_classes.grib2",
            3,
            "reserved_spatial_differencing_order",
        ),
        // 33 bits per value, which GRIB allows and this build does not read.
        ("error_classes.grib2", 4, "bits_per_value_33"),
        // GRIB1 with no grid description: grid number 255 says the grid is in
        // the description, and 7 names a predefined grid not known here.
        ("error_classes.grib1", 0, "no_grid_255"),
        ("error_classes.grib1", 1, "no_grid_7"),
        ("error_classes.grib1", 2, "bits_per_value_33"),
    ] {
        let edition = file.rsplit('.').next().unwrap_or(file);
        out.push(Case {
            id: format!("error_class/{edition}/{name}"),
            fixture: format!("fieldglass/tests/fixtures/{file}"),
            op: Op::Decode,
            args: Args {
                index,
                dtype: Some(Dtype::Auto),
                ..Args::default()
            },
        });
    }
    out.push(Case {
        // A truncated *transfer*, not a truncated file. The source serves one
        // byte fewer than asked for every read past the indicator section, so
        // the message is found and its data section comes back short - which is
        // a thing only a transport can do, and the reason this case opens
        // through `Session::open_source` (#707, #709).
        id: "error/short_read".to_string(),
        fixture: latlon.clone(),
        op: Op::Decode,
        args: Args {
            short_read: Some(16),
            dtype: Some(Dtype::Auto),
            ..Args::default()
        },
    });
    out.push(Case {
        // An options object a host cannot read: a width no decode has. Every
        // host reads the object it is sent, and refuses this one the same way
        // rather than throwing an error with no code (#1073).
        id: "error/invalid_option_dtype".to_string(),
        fixture: latlon.clone(),
        op: Op::Decode,
        args: Args {
            decode_options: Some(json!({ "dtype": "f16" })),
            ..Args::default()
        },
    });
    out.push(Case {
        // A key the options do not take, refused rather than read as nothing:
        // a misspelt `dType` decoded at the source's own width (#1075).
        id: "error/invalid_option_decode_key".to_string(),
        fixture: latlon.clone(),
        op: Op::Decode,
        args: Args {
            decode_options: Some(json!({ "dType": "f32" })),
            ..Args::default()
        },
    });
    out.push(Case {
        // A table and a name in one request: refused rather than choosing.
        id: "error/invalid_option_table_and_name".to_string(),
        fixture: latlon.clone(),
        op: Op::Palette,
        args: Args {
            colormap: Some("viridis".to_string()),
            colormap_table: Some(vec![0; 256 * 3]),
            reversed: Some(false),
            scale: Some(crate::ScaleMode::Linear),
            ..Args::default()
        },
    });
    // A color range that is inverted, refused the same way by every operation
    // that takes one (#1193): the code and the `rangeRefusal`, which the
    // browser's `contours` once did not carry to its caller while the addon's
    // did. `render` is the one the Node addon's runner compares; `contours` is
    // the one it does not.
    for (id, op) in [
        ("error/invalid_option_range/render", Op::Render),
        ("error/invalid_option_range/contours", Op::Contours),
        ("error/invalid_option_range/palette", Op::Palette),
    ] {
        out.push(Case {
            id: id.to_string(),
            fixture: latlon.clone(),
            op,
            args: Args {
                // `contours` takes the range half of the options only, and
                // refuses a `colormap` or `reversed` as an unknown key.
                colormap: (op != Op::Contours).then(|| "viridis".to_string()),
                reversed: (op != Op::Contours).then_some(false),
                scale: Some(crate::ScaleMode::Linear),
                range_min: Some(400.0),
                range_max: Some(200.0),
                ..Args::default()
            },
        });
    }
    out.push(Case {
        id: "error/invalid_option".to_string(),
        fixture: latlon.clone(),
        op: Op::Palette,
        args: Args {
            colormap: Some("no-such-colormap".to_string()),
            reversed: Some(false),
            scale: Some(crate::ScaleMode::Linear),
            ..Args::default()
        },
    });
    out.push(Case {
        // A §3.20 grid stating `Dx = Dy = 0` decodes fine and places no point,
        // so it has no extent to warp onto. That is what `unsupported` means —
        // the operation is defined and this message's family declines it.
        //
        // This case used to be `healpix_n4_ring.grib2` at `decode`, refusing
        // because `Session` could not lay a raster over a HEALPix field. #580
        // made it resample instead, so **no fixture in the corpus produces
        // `unsupported` at `decode` any more** (measured over every committed
        // GRIB fixture). Held here at the operation that still refuses, rather
        // than left to the `degenerate` subject's own warp cases: those exist
        // to record what that family answers, and the reachability of a code
        // should be a case whose whole job that is.
        id: "error/unsupported".to_string(),
        fixture: format!("{G2}polar_stereographic_surface.grib2"),
        op: Op::Warp,
        args: Args {
            dtype: Some(Dtype::Auto),
            resampling: Some(crate::Resampling::Bilinear),
            ..Args::default()
        },
    });

    // The two addressing modes refuse each other's questions by naming the call
    // to make instead, rather than failing on the number they were given. Both
    // directions, because a host that routed only one would pass half.
    let ersst = format!("{NC}ersst_v5_187001_cdf1.nc");
    out.push(Case {
        // The message question, asked of a variable container.
        id: "error/wrong_addressing".to_string(),
        fixture: ersst.clone(),
        op: Op::Decode,
        args: Args {
            dtype: Some(Dtype::Auto),
            ..Args::default()
        },
    });
    out.push(Case {
        // The variable question, asked of a message stream.
        id: "latlon/decode_slice".to_string(),
        fixture: latlon,
        op: Op::DecodeSlice,
        args: slice(0, Selection::new()),
    });

    // A NetCDF-4 file with a compound and a variable-length variable this build
    // does not decode: the one subject whose `leftOut()` is not empty, so the
    // reason and the `cause` a host shows for each are held to one recording
    // (#1073). And a message stream, which answers both lists empty rather
    // than refusing the question.
    let unsupported = format!("{NC}netcdf4_unsupported_type.nc");
    let stream = format!("{G2}regular_latlon_surface.grib2");
    for (id, fixture, op) in [
        ("unsupported_type/left_out", &unsupported, Op::LeftOut),
        ("unsupported_type/undrawable", &unsupported, Op::Undrawable),
        ("latlon/left_out", &stream, Op::LeftOut),
        ("latlon/undrawable", &stream, Op::Undrawable),
        // What a reader found wrong and read anyway (ADR-0022, #2003): a
        // GeoTIFF whose every IFD has a `Predictor` libtiff runs no predictor
        // with, each ignored and said so, and a message stream and a NetCDF
        // file, whose readers report no findings yet.
        (
            "geotiff_predictor_ignored/findings",
            &format!("{TIF}hand/predictor_ignored.tif"),
            Op::Findings,
        ),
        ("latlon/findings", &stream, Op::Findings),
        ("unsupported_type/findings", &unsupported, Op::Findings),
        // A zipped Zarr store's repairs (#2338), hand-built
        // (`tools/build_zarr_repair_fixtures.py`): every v2 repair in one
        // archive whose names use `\`, every v3 one in another, and an
        // archive zarr-python wrote, which gives none. `zarr/` ids, so the
        // browser module's default entry, which reads no Zarr, skips them.
        (
            "zarr/repairs_v2/findings",
            &format!("{ZIPS}repairs_v2.zarr.zip"),
            Op::Findings,
        ),
        (
            "zarr/repairs_v3/findings",
            &format!("{ZIPS}repairs_v3.zarr.zip"),
            Op::Findings,
        ),
        (
            "zarr/written_v3/findings",
            &format!("{ZIPS}written_v3.zarr.zip"),
            Op::Findings,
        ),
        // The codes a host words for itself, each from a file that gives it
        // (#2389). A hand-built zipped v3 store
        // (`tools/build_zarr_left_out_fixture.py`) leaves out `ragged`, in a
        // rectilinear chunk grid, as `rectilinear_chunks` with #2074 as its
        // `trackingIssue`, the one tracked code a listing gives, and `broken`,
        // whose `zarr.json` is not JSON, as `unreadable_document` naming it.
        (
            "zarr/left_out_v3/left_out",
            &format!("{ZIPS}left_out_v3.zarr.zip"),
            Op::LeftOut,
        ),
        // A zipped v3 store whose only document is the root `zarr.json`, as
        // one built from references may be (#2511): `broken`, listed in its
        // `consolidated_metadata`, is `unreadable_document` naming
        // `consolidated_metadata`, and each finding names the root's
        // `zarr.json` as its object and the entry in its message.
        (
            "zarr/left_out_consolidated_v3/left_out",
            &format!("{ZIPS}left_out_consolidated_v3.zarr.zip"),
            Op::LeftOut,
        ),
        (
            "zarr/left_out_consolidated_v3/findings",
            &format!("{ZIPS}left_out_consolidated_v3.zarr.zip"),
            Op::Findings,
        ),
        // A YCbCr JPEG TIFF is listed with `unreadable` as `imagery`, naming
        // its kind.
        (
            "geotiff_imagery/variables",
            &format!("{TIF}rgb_jpeg_ycbcr.tif"),
            Op::Variables,
        ),
        // An HDF5 virtual dataset is listed with `unreadable` as
        // `virtual_dataset`, and one whose values are in external files as
        // `external_storage` (#2444).
        (
            "hdf5_virtual_dataset/variables",
            &format!("{NC}hdf5_virtual_dataset.h5"),
            Op::Variables,
        ),
        (
            "hdf5_external_storage/variables",
            &format!("{NC}hdf5_external_storage.h5"),
            Op::Variables,
        ),
        // A swath's 2-D latitude and longitude are `grid_coordinate`s, each
        // naming its axis and the variable it places.
        (
            "curvilinear/undrawable",
            &format!("{NC}mirs_swath_n21.nc"),
            Op::Undrawable,
        ),
        // Dimensions are shared names over arrays: a NetCDF-4 file that leaves
        // arrays out still lists them, and a message stream has none (#1205).
        ("unsupported_type/dimensions", &unsupported, Op::Dimensions),
        ("latlon/dimensions", &stream, Op::Dimensions),
        // Qualified by group, so the same name in two groups stays two.
        (
            "grouped/dimensions",
            &format!("{NC}netcdf4_grouped.nc"),
            Op::Dimensions,
        ),
    ] {
        out.push(Case {
            id: id.to_string(),
            fixture: fixture.clone(),
            op,
            args: Args::default(),
        });
    }

    // Whether two fields are a u/v pair (#1205, #1049): the same fixtures'
    // messages rewritten to wind parameters (`tools/build_conformance_uv_fixtures.py`),
    // in a GRIB2 and a GRIB1 spelling because the two tables name them
    // differently. Messages 0 and 1 are u and v, 2 is wind speed and 3 is the
    // source message. Every answer the wire spells is asked, in both orders,
    // and the refusal for an index past the end; the NetCDF listing is asked
    // too, where the indices are variables and the names are CF
    // `standard_name`s. No NetCDF fixture here holds a wind component, so its
    // `recognized` and `unknown` answers are not in the suite; the Zarr tests
    // (same `vector_pairing_of`) in `fieldglass-napi` and
    // `tests/vector_pairing.rs` cover them.
    let uv2 = "fieldglass/tests/fixtures/uv_pairs.grib2".to_string();
    let uv1 = "fieldglass/tests/fixtures/uv_pairs.grib1".to_string();
    for (tag, fixture) in [("uv_grib2", &uv2), ("uv_grib1", &uv1)] {
        for (name, u, v) in [
            ("recognized", 0, 1),
            ("swapped", 1, 0),
            ("not_a_pair", 0, 2),
            ("same_component", 0, 0),
            ("unrelated", 3, 1),
            ("past_the_end", 0, 4),
            ("u_past_the_end", 4, 1),
        ] {
            out.push(Case {
                id: format!("{tag}/vector_pairing/{name}"),
                fixture: fixture.clone(),
                op: Op::VectorPairing,
                args: Args {
                    index: u,
                    index_v: v,
                    ..Args::default()
                },
            });
        }
    }
    for (name, u, v) in [("variables", 0, 1), ("past_the_end", 0, 9)] {
        out.push(Case {
            id: format!("ersst/vector_pairing/{name}"),
            fixture: ersst.clone(),
            op: Op::VectorPairing,
            args: Args {
                index: u,
                index_v: v,
                ..Args::default()
            },
        });
    }

    // Arrows from two fields (#2201): the operation that runs the alignment
    // checks, reads the frame and reports the pairing, over the two built
    // wind fixtures (`tools/build_conformance_uv_fixtures.py`). In
    // `uv_frames.grib2`, 0 and 1 are a grid-relative u and v on the eta
    // Lambert grid, 2 a v on it that states earth-relative components, and 3 a
    // message on another grid. In `uv_lambert.nc` the variables are listed
    // `gx` (`x_wind`), `gy` (`y_wind`), `ue` (`eastward_wind`), `vn`
    // (`northward_wind`) and `far`, on axes of its own. A field of the other
    // addressing is not a case: each host names its own call in the refusal
    // (`vectorsLonLat`, `projectVectors`), so the two cannot agree on it.
    //
    // Then the frames a file states in other ways (#2199), on two Lambert
    // fixtures (`tools/build_netcdf_vector_frame_fixtures.py`). In
    // `wrf_lambert_winds.nc`, 3 and 4 are WRF's `U10` and `V10`, which state
    // no frame and run along the model grid by WRF's convention. In
    // `cfgrib_lambert_winds.nc`, 0 and 4 are `u10` and `v10`, named
    // `eastward_wind` with a `GRIB_uvRelativeToGrid` of 1, which is followed;
    // 1 is `u10_bad`, whose flag is no flag value, and 3 and 7 state nothing.
    {
        use crate::{ComponentFrame, GridField, SliceRequest, VectorPair};
        let frames = "fieldglass/tests/fixtures/uv_frames.grib2".to_string();
        let lambert = "fieldglass/tests/fixtures/uv_lambert.nc".to_string();
        let wrf = "fieldglass-netcdf/tests/fixtures/wrf_lambert_winds.nc".to_string();
        let cfgrib = "fieldglass-netcdf/tests/fixtures/cfgrib_lambert_winds.nc".to_string();
        let m = GridField::message;
        let var = |i: u32| GridField::slice(SliceRequest::new(i, 0, 1, crate::Selection::new()));
        // WRF's are `(Time, south_north, west_east)`, with one time.
        let wrf_var =
            |i: u32| GridField::slice(SliceRequest::new(i, 1, 2, crate::Selection::new()));
        let wrf_pair = VectorPair::new(wrf_var(3), wrf_var(4)).with_spacing(1);
        let grid = VectorPair::new(m(0), m(1)).with_spacing(16);
        let x_wind = VectorPair::new(var(0), var(1)).with_spacing(1);
        let pairs = [
            (&frames, "uv_frames_grib2", "grid_pair", grid.clone()),
            (
                &frames,
                "uv_frames_grib2",
                "asked_earth_relative",
                grid.clone()
                    .with_component_frame(ComponentFrame::EarthRelative),
            ),
            (
                &frames,
                "uv_frames_grib2",
                "over_its_grid",
                grid.clone().with_over(m(2)),
            ),
            (
                &frames,
                "uv_frames_grib2",
                "over_refused",
                grid.with_over(m(3)),
            ),
            (
                &frames,
                "uv_frames_grib2",
                "two_grids",
                VectorPair::new(m(0), m(3)),
            ),
            (
                &frames,
                "uv_frames_grib2",
                "two_frames",
                VectorPair::new(m(0), m(2)),
            ),
            (
                &frames,
                "uv_frames_grib2",
                "two_frames_asked_one",
                VectorPair::new(m(0), m(2)).with_component_frame(ComponentFrame::GridRelative),
            ),
            (&lambert, "uv_lambert", "x_wind", x_wind.clone()),
            (
                &lambert,
                "uv_lambert",
                "eastward_wind",
                VectorPair::new(var(2), var(3)).with_spacing(1),
            ),
            (
                &lambert,
                "uv_lambert",
                "x_wind_asked_earth_relative",
                x_wind
                    .clone()
                    .with_component_frame(ComponentFrame::EarthRelative),
            ),
            (
                &lambert,
                "uv_lambert",
                "two_frames",
                VectorPair::new(var(0), var(3)),
            ),
            (
                &lambert,
                "uv_lambert",
                "over_refused",
                x_wind.with_over(var(4)),
            ),
            (&wrf, "wrf_lambert_winds", "convention", wrf_pair.clone()),
            (
                &wrf,
                "wrf_lambert_winds",
                "convention_asked_earth_relative",
                wrf_pair.with_component_frame(ComponentFrame::EarthRelative),
            ),
            (
                &cfgrib,
                "cfgrib_lambert_winds",
                "flag_over_standard_name",
                VectorPair::new(var(0), var(4)).with_spacing(1),
            ),
            (
                &cfgrib,
                "cfgrib_lambert_winds",
                "unstated",
                VectorPair::new(var(3), var(7)).with_spacing(1),
            ),
            (
                &cfgrib,
                "cfgrib_lambert_winds",
                "two_frames_flag_not_read",
                VectorPair::new(var(1), var(4)),
            ),
        ];
        for (fixture, tag, name, pair) in pairs {
            out.push(Case {
                id: format!("{tag}/vectors/{name}"),
                fixture: fixture.clone(),
                op: Op::Vectors,
                args: Args {
                    vector_pair: Some(pair),
                    ..Args::default()
                },
            });
        }
    }

    // The hours of a message where they are not its lead in hours as written
    // (#1694, #1684). Every other recorded GRIB1 message is a forecast, whose
    // start is its P1, so a host that sent P1 in hours would pass the cases
    // above. `lead_hours.grib1` (`tools/build_conformance_lead_time_fixture.py`)
    // is a GRIB1 analysis at P1 6 (0, not 6) and an unnamed time range at
    // P1 12 (`null`, not 12); the 4.44 message states 70,000 minutes, which
    // rounds to 1167 hours, not 1166.
    let lead_hours = "fieldglass/tests/fixtures/lead_hours.grib1".to_string();
    for (id, fixture, index) in [
        ("lead_hours/analysis/message", lead_hours.clone(), 0),
        ("lead_hours/unnamed_time_range/message", lead_hours, 1),
        (
            "lead_hours/minutes/message",
            format!("{G2}constituent_4_44_four_octet_time.grib2"),
            0,
        ),
    ] {
        out.push(Case {
            id: id.to_string(),
            fixture,
            op: Op::Message,
            args: Args {
                index,
                ..Args::default()
            },
        });
    }

    // A slice with no coordinates at all: a 10×10 HDF5 dataset nothing places,
    // which renders in grid coordinates. Its georef records `unplaceable`, the
    // answer that was `no_raster` until #776's review — so the browser host,
    // which reads `field.georef().placement`, is held to it too.
    out.push(Case {
        id: "source_only/decode_slice".to_string(),
        fixture: format!("{NC}hdf5_v2_linkinfo.h5"),
        op: Op::DecodeSlice,
        args: Args {
            dtype: Some(Dtype::Auto),
            variable: Some(0),
            y_dim: Some(0),
            x_dim: Some(1),
            selection: Some(Selection::new()),
            ..Args::default()
        },
    });

    // 1-D coordinates holding NaN or infinity place nothing, and a slice over
    // one is refused as `decode` naming the coordinate rather than handed back
    // with a NaN georef (#1172): every latitude NaN, a NaN between finite
    // ends, a longitude ending in infinity, the same field on finite
    // coordinates, which places, and a latitude
    // masked at its own `_FillValue`, refused as a NaN is. The variable list
    // pins which index is which.
    let non_finite = format!("{NC}non_finite_coordinates.nc");
    out.push(Case {
        id: "non_finite_coordinates/variables".to_string(),
        fixture: non_finite.clone(),
        op: Op::Variables,
        args: Args::default(),
    });
    for (id, variable) in [
        ("all_nan", 0),
        ("hole", 1),
        ("infinite_end", 2),
        ("placed", 3),
        ("masked", 4),
    ] {
        out.push(Case {
            id: format!("non_finite_coordinates/decode_slice/{id}"),
            fixture: non_finite.clone(),
            op: Op::DecodeSlice,
            args: Args {
                dtype: Some(Dtype::Auto),
                variable: Some(variable),
                y_dim: Some(0),
                x_dim: Some(1),
                selection: Some(Selection::new()),
                ..Args::default()
            },
        });
    }

    // Axes whose attributes were not read (#1687): `y` and `x` lost their
    // `units` and `standard_name` and are placed by name alone, which each
    // variable's `placedByName` says; `time`'s `units` and `step`'s
    // `calendar` were read only in part, so neither line is dated, which its
    // `coordinateNotDated` says. Variable 0 is `pr` on `step`, 1 is `tas` on
    // `time`; the variable list pins which is which.
    let unread_axes = format!("{NC}netcdf4_unread_axes.nc");
    out.push(Case {
        id: "unread_axes/variables".to_string(),
        fixture: unread_axes.clone(),
        op: Op::Variables,
        args: Args::default(),
    });
    for (id, variable) in [("step", 0), ("time", 1)] {
        out.push(Case {
            id: format!("unread_axes/decode_line/{id}"),
            fixture: unread_axes.clone(),
            op: Op::DecodeLine,
            args: line(
                variable,
                0,
                Selection::new().with_index("y", 1).with_index("x", 1),
            ),
        });
    }

    // Times whose `calendar` is a number (#1645): `t`'s `time` has `360`,
    // `u`'s `time2` has `1, 2`. Neither line is dated, which its
    // `coordinateCalendarNotDated` says. `v`'s `time3` has an empty one,
    // which `coordinateNotDated` notes as not text. Variable 0 is `t`, 1 is
    // `u`, 2 is `v`; the variable list pins which is which.
    let numeric_calendar = format!("{NC}netcdf_numeric_calendar.nc");
    out.push(Case {
        id: "numeric_calendar/variables".to_string(),
        fixture: numeric_calendar.clone(),
        op: Op::Variables,
        args: Args::default(),
    });
    for (id, variable) in [("t", 0), ("u", 1), ("v", 2)] {
        out.push(Case {
            id: format!("numeric_calendar/decode_line/{id}"),
            fixture: numeric_calendar.clone(),
            op: Op::DecodeLine,
            args: line(
                variable,
                0,
                Selection::new().with_index("lat", 0).with_index("lon", 0),
            ),
        });
    }

    // An unscaled integer variable (#1950): `dset_szip` is an int32 with no
    // `scale_factor` or `add_offset`, so its listing says `wholeNumbers: true`
    // and a host writes its values without decimals. Every other recorded
    // listing says `false`, so a host that hard-codes it is seen.
    out.push(Case {
        id: "whole_numbers/variables".to_string(),
        fixture: format!("{NC}hdf5_szip2_h5repack.h5"),
        op: Op::Variables,
        args: Args::default(),
    });

    // A variable whose values read as another type than it declares
    // (#2561): GOES-16's `CMI` is a `short` and `DQF` a `byte`, each with
    // `_Unsigned = "true"`, so they list `readsAs` as `ushort` and `ubyte`.
    // Every recorded listing but this and the two below has `readsAs` equal
    // to `dtype`, so a host that copies `dtype` into it is seen by either
    // runner. One that drops
    // the key is seen by the browser module's runner, which compares key
    // sets exactly; the addon's compares only the keys the host gave.
    out.push(Case {
        id: "reads_as/variables".to_string(),
        fixture: format!("{NC}goes16_abi_cmip.nc"),
        op: Op::Variables,
        args: Args::default(),
    });

    // The netCDF byte half of the same rule (#2570, #2632): a `byte` with no
    // `_Unsigned` whose valid range is one of unsigned bytes reads as
    // `ubyte`, from a classic file of 2 x 2 byte grids
    // (`tools/build_netcdf_nug_byte_listed_fixture.py`). `gdal`, `minmax` and
    // `b200` list `ubyte`; `signed`, `plain` and `past` stay `byte`. And a
    // slice of `gdal`, whose stored -1 and -128 cross as 255 and 128.
    let nug_byte = format!("{NC}netcdf_nug_byte_listed_classic.nc");
    out.push(Case {
        id: "reads_as/nug_byte/variables".to_string(),
        fixture: nug_byte.clone(),
        op: Op::Variables,
        args: Args::default(),
    });
    out.push(Case {
        id: "reads_as/nug_byte/decode_slice".to_string(),
        fixture: nug_byte,
        op: Op::DecodeSlice,
        args: Args {
            dtype: Some(Dtype::Auto),
            variable: Some(0),
            y_dim: Some(0),
            x_dim: Some(1),
            selection: Some(Selection::new()),
            ..Args::default()
        },
    });

    // The Zarr half of the same rule (#2632), from a hand-built zipped v2
    // store (`tools/build_zarr_reads_as_fixture.py`): `us`, a `<i2`, and
    // `ub`, a `|i1`, each with `_Unsigned`, list `ushort` and `ubyte`; `sf`
    // with `_Unsigned = "false"` and `s` with none stay `short`; and `b`, a
    // `|i1` with `valid_range [0, 255]`, and `bm`, with `valid_min` 0 and
    // `valid_max` 255, stay `byte`, as a Zarr byte's range does not make it
    // unsigned (#2590) where a netCDF byte's does. And a slice of `us`, the
    // last listed, whose stored -1 crosses as 65535, as `readsAs` says.
    // `zarr/` ids, so the browser module's default entry, which reads no
    // Zarr, skips them.
    let reads_as_zarr = format!("{ZIPS}reads_as_v2.zarr.zip");
    out.push(Case {
        id: "zarr/reads_as_v2/variables".to_string(),
        fixture: reads_as_zarr.clone(),
        op: Op::Variables,
        args: Args::default(),
    });
    out.push(Case {
        id: "zarr/reads_as_v2/decode_slice".to_string(),
        fixture: reads_as_zarr,
        op: Op::DecodeSlice,
        args: Args {
            dtype: Some(Dtype::Auto),
            variable: Some(5),
            y_dim: Some(0),
            x_dim: Some(1),
            selection: Some(Selection::new()),
            ..Args::default()
        },
    });

    // A variable this build cannot read (#1136): `bz` is stored through
    // netCDF-C's bzip2 filter, which is not decoded. It is listed, with
    // `unreadable` naming the filter as `unsupported_codec`, and a slice of
    // it is refused with the error `unreadable.reason` gives. Every other
    // recorded listing has `unreadable: null`, so a host that drops the
    // field, or hard-codes it, is seen.
    let bzip2 = format!("{NC}netcdf4_bzip2_chunks.nc");
    out.push(Case {
        id: "unreadable/variables".to_string(),
        fixture: bzip2.clone(),
        op: Op::Variables,
        args: Args::default(),
    });
    out.push(Case {
        id: "unreadable/decode_slice".to_string(),
        fixture: bzip2,
        op: Op::DecodeSlice,
        args: Args {
            dtype: Some(Dtype::Auto),
            variable: Some(0),
            y_dim: Some(0),
            x_dim: Some(1),
            selection: Some(Selection::new()),
            ..Args::default()
        },
    });

    // A curvilinear slice: NOAA-21 MiRS total precipitable water, 100 scanlines
    // by 96 fields of view, placed by its 2-D latitude and longitude arrays.
    // Its georef's `label` is the caption every host shows and every refusal
    // quotes, and the hosts used to disagree about it (`curvilinear` in VS
    // Code, `lookup` in the browser, #808), so all three runners are held to
    // one recording here.
    out.push(Case {
        id: "curvilinear/decode_slice".to_string(),
        fixture: format!("{NC}mirs_swath_n21.nc"),
        op: Op::DecodeSlice,
        args: Args {
            dtype: Some(Dtype::Auto),
            variable: Some(2),
            y_dim: Some(0),
            x_dim: Some(1),
            selection: Some(Selection::new()),
            ..Args::default()
        },
    });

    // A curvilinear slice whose rows run south to north: RTOFS sea ice on its
    // tripolar grid, latitudes rising with the row index. Its georef's `scan`
    // says so (`jPositive: true`), read from the cell centers, and every host
    // is held to it: the extension's NetCDF view flipped these alone until
    // #1807.
    out.push(Case {
        id: "curvilinear/decode_slice/south_to_north".to_string(),
        fixture: format!("{NC}rtofs_tripolar_arctic.nc"),
        op: Op::DecodeSlice,
        args: Args {
            dtype: Some(Dtype::Auto),
            variable: Some(0),
            y_dim: Some(1),
            x_dim: Some(2),
            selection: Some(Selection::new()),
            ..Args::default()
        },
    });

    // The ways a slice request is refused on a file that has the variable
    // mode. A variable index past the list is the same `no_such_message` a
    // message index past the stream is. A selection that names a dimension
    // the variable does not have, or one the slice draws, is refused rather
    // than ignored (#1075).
    out.push(Case {
        id: "ersst/decode_slice/no_such_variable".to_string(),
        fixture: ersst.clone(),
        op: Op::DecodeSlice,
        args: slice(99, Selection::new()),
    });
    out.push(Case {
        id: "ersst/decode_slice/no_such_dimension".to_string(),
        fixture: ersst.clone(),
        op: Op::DecodeSlice,
        args: slice(0, Selection::new().with_index("tme", 0)),
    });
    out.push(Case {
        id: "ersst/decode_slice/drawn_dimension".to_string(),
        fixture: ersst.clone(),
        op: Op::DecodeSlice,
        args: slice(0, Selection::new().with_index("lat", 0)),
    });
    // A held index at its axis's length (`lev` has one level), which is the
    // caller's mistake and not a file that did not parse (#1301).
    out.push(Case {
        id: "ersst/decode_slice/index_past_axis".to_string(),
        fixture: ersst.clone(),
        op: Op::DecodeSlice,
        args: slice(0, Selection::new().with_index("lev", 1)),
    });
    // A held axis of more than one step left out of the selection is refused
    // rather than read at its first step, which is how a viewer shows the
    // first band and labels it the one asked for (#1075). One of a single
    // step may be left out, as every ERSST slice above leaves `time` and
    // `lev` out of nothing. A band picked by a value is refused too: a
    // GeoTIFF's band axis has no coordinate array.
    let scaled = format!("{TIF}scaled_i16_3band.tif");
    out.push(Case {
        id: "geotiff_scaled/decode_slice/band_left_out".to_string(),
        fixture: scaled.clone(),
        op: Op::DecodeSlice,
        args: Args {
            y_dim: Some(1),
            x_dim: Some(2),
            ..slice(0, Selection::new())
        },
    });
    out.push(Case {
        id: "geotiff_scaled/decode_slice/band_by_value".to_string(),
        fixture: scaled.clone(),
        op: Op::DecodeSlice,
        args: Args {
            y_dim: Some(1),
            x_dim: Some(2),
            ..slice(0, Selection::new().with_value("band", 1.0))
        },
    });
    // A slice across an axis of length 0: `AGC_1202(time, z)` in a file whose
    // unlimited `time` has no records. No cells, so `unsupported` naming
    // `time`, from the addon's own plane read as from `Session` (#1425).
    out.push(Case {
        id: "empty_record_axis/decode_slice".to_string(),
        fixture: format!("{NC}netcdf_classic_dummy.nc"),
        op: Op::DecodeSlice,
        args: Args {
            y_dim: Some(0),
            x_dim: Some(1),
            ..slice(0, Selection::new())
        },
    });
    // An axis pair the variable cannot give (#1203): one axis named twice, and
    // one past the variable's rank. The reader would call both a parse error.
    for (id, y_dim, x_dim) in [
        ("ersst/decode_slice/same_axis", 3, 3),
        ("ersst/decode_slice/axis_out_of_range", 9, 3),
    ] {
        out.push(Case {
            id: id.to_string(),
            fixture: ersst.clone(),
            op: Op::DecodeSlice,
            args: Args {
                y_dim: Some(y_dim),
                x_dim: Some(x_dim),
                ..slice(0, Selection::new())
            },
        });
    }

    // The same refusals for a line, and the one a line adds: an axis to read
    // along that the variable does not have. A message stream refuses before
    // any of those are looked at.
    out.push(Case {
        id: "latlon/decode_line".to_string(),
        fixture: format!("{G2}regular_latlon_surface.grib2"),
        op: Op::DecodeLine,
        args: line(0, 0, Selection::new()),
    });
    out.push(Case {
        id: "geotiff_scaled/decode_line/band_left_out".to_string(),
        fixture: scaled,
        op: Op::DecodeLine,
        args: line(0, 2, Selection::new().with_index("y", 9)),
    });
    out.push(Case {
        id: "ersst/decode_line/no_such_axis".to_string(),
        fixture: ersst.clone(),
        op: Op::DecodeLine,
        args: line(0, 9, Selection::new()),
    });
    out.push(Case {
        id: "ersst/decode_line/no_such_variable".to_string(),
        fixture: ersst.clone(),
        op: Op::DecodeLine,
        args: line(99, 2, Selection::new()),
    });
    // A line along the axis it also names is refused: the axis is read
    // whole, so a step on it would be ignored (#1075).
    out.push(Case {
        id: "ersst/decode_line/along_dimension_named".to_string(),
        fixture: ersst.clone(),
        op: Op::DecodeLine,
        args: line(0, 2, Selection::new().with_index("lat", 3)),
    });
    // Steps picked by coordinate value (#1075): the cell
    // `ersst/decode_line/time` picks by index, at latitude 0 and longitude
    // 180, which reads the same line. A value between two coordinates is
    // refused naming the nearest, not moved onto it.
    out.push(Case {
        id: "ersst/decode_line/time_by_value".to_string(),
        fixture: ersst.clone(),
        op: Op::DecodeLine,
        args: line(
            0,
            0,
            Selection::new()
                .with_value("lev", 0.0)
                .with_value("lat", 0.0)
                .with_value("lon", 180.0),
        ),
    });
    out.push(Case {
        id: "ersst/decode_line/value_off_the_axis".to_string(),
        fixture: ersst,
        op: Op::DecodeLine,
        args: line(
            0,
            0,
            Selection::new()
                .with_value("lat", 0.9)
                .with_value("lon", 180.0),
        ),
    });

    // A call on a handle the caller closed (#1203): one code on every host that
    // has a `close()`, whichever container it held.
    for (id, fixture, op) in [
        (
            "closed/decode",
            format!("{G2}regular_latlon_surface.grib2"),
            Op::Decode,
        ),
        (
            "closed/variables",
            format!("{NC}ersst_v5_187001_cdf1.nc"),
            Op::Variables,
        ),
    ] {
        out.push(Case {
            id: id.to_string(),
            fixture,
            op,
            args: Args {
                dtype: Some(Dtype::Auto),
                closed: Some(true),
                ..Args::default()
            },
        });
    }

    out.extend(attach_refusal_cases());
    // The same half attached twice is no refusal (#1987), and changes
    // nothing: after the CLAT twice the field still waits for its CLON
    // (`grid_unresolved`), and with the CLON after that it is placed.
    let t_2m = format!("{G2}icon_d2_t_2m.grib2");
    let clat = format!("{G2}icon_d2_clat.grib2");
    let clon = format!("{G2}icon_d2_clon.grib2");
    for (id, attach) in [
        ("one_half_attached_twice", vec![clat.clone(), clat.clone()]),
        (
            "one_half_attached_twice_then_the_other",
            vec![clat.clone(), clat, clon],
        ),
    ] {
        out.push(Case {
            id: format!("attach_grid/{id}"),
            fixture: t_2m.clone(),
            op: Op::Message,
            args: Args {
                attach: Some(attach),
                ..Args::default()
            },
        });
    }
    // Two ensemble members' CLAT and CLON in one file agree, so they are one
    // pair and place the field (#2257); and a file holding a second point
    // set no field is on attaches the first and names the second (#2282),
    // what `attachGrid` returns compared whole.
    let synthetic = "fieldglass/tests/fixtures/icon_synthetic_t.grib2".to_string();
    for (id, file, op) in [
        (
            "two_members_in_a_file",
            "icon_synthetic_two_members.grib2",
            Op::Message,
        ),
        (
            "another_point_set_skipped",
            "icon_synthetic_two_point_sets.grib2",
            Op::AttachGrid,
        ),
        (
            "another_point_set_skipped/placed",
            "icon_synthetic_two_point_sets.grib2",
            Op::Message,
        ),
    ] {
        out.push(Case {
            id: format!("attach_grid/{id}"),
            fixture: synthetic.clone(),
            op,
            args: Args {
                attach: Some(vec![format!("fieldglass/tests/fixtures/{file}")]),
                ..Args::default()
            },
        });
    }
    out.extend(view_cases());
    out.extend(bufr_cases());
    out.extend(validator_cases());
    out.extend(decoy_cases());
    out
}

/// A file of each edition that holds junk, then a section 0 whose stated
/// length misses its `7777`, then a whole message (#2265). Detection skips
/// both as a repair (#2245), and every host's reader starts at the message,
/// so each opens as its bare message does, with the one repair listed first
/// in its findings. Built by `tools/build_decoy_section_0_fixtures.py`.
/// The BUFR cases are `bufr/decoy_section_0/*`, the GRIB ones
/// `decoy_section_0/{grib1,grib2}/*`.
///
/// Each GRIB file is validated as GRIB2 as well (#2326). The GRIB2 one
/// reads from where its session reads, so it gives the session's findings
/// and nothing `fatal`. The GRIB1 one is read from byte 0, as a file
/// detection opens as another format is, and lists no repair.
fn decoy_cases() -> Vec<Case> {
    let mut out = Vec::new();
    for (tag, file) in [
        ("grib1", "decoy_then_grib1.grib1"),
        ("grib2", "decoy_then_grib2.grib2"),
        ("bufr", "decoy_then_bufr.bufr"),
    ] {
        let mut push = |suffix: &str, op: Op, args: Args| {
            out.push(Case {
                // A BUFR case's id starts `bufr/`, so a host whose build
                // reads no BUFR skips it as it skips the other BUFR cases.
                id: if tag == "bufr" {
                    format!("bufr/decoy_section_0/{suffix}")
                } else {
                    format!("decoy_section_0/{tag}/{suffix}")
                },
                fixture: format!("fieldglass/tests/fixtures/{file}"),
                op,
                args,
            });
        };
        push("open", Op::Open, Args::default());
        push("findings", Op::Findings, Args::default());
        if tag == "bufr" {
            push("messages", Op::ReportMessages, Args::default());
        } else {
            push(
                "decode",
                Op::Decode,
                Args {
                    dtype: Some(Dtype::Auto),
                    ..Args::default()
                },
            );
            push("validate", Op::ValidateGrib2, Args::default());
        }
    }
    out
}

/// GRIB2's validator through both hosts (#2004): `findings()` on a file a
/// session opens and reads past a repair in, and `validateGrib2` on files a
/// session refuses, reads cleanly, or does not take for GRIB2 at all; and the
/// rule table a host looks a finding's rule up in. The fixtures are the
/// reader's own (`fieldglass-grib2/tests/validator_fixtures`, provenance in
/// that crate's `tests/fixtures/NOTICE.md`).
fn validator_cases() -> Vec<Case> {
    const V: &str = "fieldglass-grib2/tests/validator_fixtures/";
    let case = |id: &str, fixture: String, op: Op| Case {
        id: format!("validator/{id}"),
        fixture,
        op,
        args: Args::default(),
    };
    let v = |name: &str| format!("{V}{name}.grib2");
    vec![
        // On open: a stale count of values repaired, and three reserved
        // template numbers read as written.
        case(
            "count_repaired/findings",
            v("values_count_no_bitmap"),
            Op::Findings,
        ),
        case(
            "templates_reserved/findings",
            v("templates_reserved"),
            Op::Findings,
        ),
        // A file `open` refuses, read past: a broken message stepped over at
        // its end, one searched past to the next `GRIB`, and a field whose
        // §7 is short.
        case(
            "resume_after_delimited/validate",
            v("resume_after_delimited"),
            Op::ValidateGrib2,
        ),
        case(
            "resume_by_search/validate",
            v("resume_by_search"),
            Op::ValidateGrib2,
        ),
        case("data_short/validate", v("data_short"), Op::ValidateGrib2),
        // A file that states more points than one validation decodes, and
        // the reader-limit finding that names where decoding stopped
        // (#2267). Its first field is refused before its values are read and
        // still counts, so no host decodes anything; the fixture of eight
        // constant fields that decodes 1 GiB first is the reader's test.
        case(
            "validation_budget/validate",
            v("validation_budget_refused"),
            Op::ValidateGrib2,
        ),
        // Bytes outside any message, and a file that decodes cleanly.
        case(
            "outside_message/validate",
            v("outside_message"),
            Op::ValidateGrib2,
        ),
        case(
            "clean/validate",
            "fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2".to_string(),
            Op::ValidateGrib2,
        ),
        // Every rule a finding can cite; the fixture is not read.
        case("rules", v("first_field_base"), Op::Rules),
    ]
}

/// BUFR fixtures, relative to `crates/`.
const BUFR: &str = "fieldglass-bufr/tests/fixtures/";

/// BUFR's reports and points (#1997, ADR-0020): a message cut from DWD's
/// radiosonde file, ECMWF's cyclone tracks (eleven uncompressed messages) and
/// the ensemble's (one compressed message of three subsets), and the small
/// files `fieldglass-bufr` checks its decode on. The values are eccodes'
/// (`tests/bufr_session.rs` holds the session to each `.values.json`), and
/// the points are what a host draws.
///
/// DWD's SYNOP file starts with WMO bulletin headings before its first
/// `BUFR`, and opens as it is (#1998): its cases hold every host to reading
/// past them.
fn bufr_cases() -> Vec<Case> {
    let mut out = Vec::new();
    let mut push = |id: &str, file: &str, op: Op, args: Args| {
        out.push(Case {
            id: format!("bufr/{id}"),
            fixture: format!("{BUFR}{file}.bufr"),
            op,
            args,
        });
    };
    let points = |request: Value| Args {
        points: Some(request),
        ..Args::default()
    };
    let key = |descriptor: u32, rank: u32| json!({ "descriptor": descriptor, "rank": rank });
    for (tag, file) in [
        ("temp", "dwd_temp"),
        ("tracks", "ecmwf_tc_tracks"),
        ("ensemble", "ecmwf_tc_ensemble"),
    ] {
        push(&format!("{tag}/open"), file, Op::Open, Args::default());
        push(
            &format!("{tag}/report_messages"),
            file,
            Op::ReportMessages,
            Args::default(),
        );
        push(
            &format!("{tag}/feature_types"),
            file,
            Op::FeatureTypes,
            Args::default(),
        );
    }
    // A real file's report runs to hundreds of entries, a track's to
    // thousands, so the reports and listings recorded here are the small
    // files the reader's decode is checked on, which still cover every kind
    // of entry. `compressed` holds a message both eccodes and the reader
    // refuse, so its listing records the refusal and its elements the skip.
    for (tag, file) in [
        ("synop_compressed", "synop_compressed"),
        ("compressed", "compressed"),
        ("replications", "replications"),
    ] {
        push(
            &format!("{tag}/report_messages"),
            file,
            Op::ReportMessages,
            Args::default(),
        );
        push(
            &format!("{tag}/report_elements"),
            file,
            Op::ReportElements,
            Args::default(),
        );
    }
    push(
        "synop_compressed/feature_types",
        "synop_compressed",
        Op::FeatureTypes,
        Args::default(),
    );
    // Reports with each kind of entry: a station of a compressed SYNOP
    // message; delayed replications, nested, one with a factor of 0; 2 03's
    // new reference values, applied; 2 05's characters; an element 2 06
    // skips; and a subset of a compressed message whose text and missing
    // values vary.
    for (id, file, index, subset) in [
        ("synop_compressed/report/0/2", "synop_compressed", 0, 2),
        ("replications/report/4/0", "replications", 4, 0),
        ("replications/report/6/1", "replications", 6, 1),
        ("operators/report/1/0", "operators", 1, 0),
        ("operators/report/4/0", "operators", 4, 0),
        ("operators/report/5/0", "operators", 5, 0),
        ("compressed/report/0/1", "compressed", 0, 1),
    ] {
        push(
            id,
            file,
            Op::Report,
            Args {
                index,
                subset: Some(subset),
                ..Args::default()
            },
        );
    }
    // The central pressure (0 10 051) at its first rank, over every message
    // and over one; the wind speed at the 10th rank (0 11 012), whose reports
    // carry fewer ranks or none in some messages; the ensemble's, from three
    // subsets of one compressed message.
    push(
        "tracks/points/pressure",
        "ecmwf_tc_tracks",
        Op::Points,
        points(json!({ "element": key(10051, 1) })),
    );
    push(
        "tracks/points/pressure/message_3",
        "ecmwf_tc_tracks",
        Op::Points,
        points(json!({ "element": key(10051, 1), "message": 3 })),
    );
    push(
        "tracks/points/wind_rank_10",
        "ecmwf_tc_tracks",
        Op::Points,
        points(json!({ "element": key(11012, 10) })),
    );
    push(
        "ensemble/points/pressure",
        "ecmwf_tc_ensemble",
        Op::Points,
        points(json!({ "element": key(10051, 1) })),
    );
    // A sounding's temperature at its first and its 40th level: one report,
    // so one point each.
    push(
        "temp/points/temperature",
        "dwd_temp",
        Op::Points,
        points(json!({ "element": key(12101, 1) })),
    );
    push(
        "temp/points/temperature_40",
        "dwd_temp",
        Op::Points,
        points(json!({ "element": key(12101, 40) })),
    );
    // A compressed SYNOP message's stations: thirteen points, one message.
    push(
        "synop_compressed/points/temperature",
        "synop_compressed",
        Op::Points,
        points(json!({ "element": key(12101, 1) })),
    );
    // Over a file with a message refused: the rest drawn, the one skipped.
    push(
        "compressed/points/skipped",
        "compressed",
        Op::Points,
        points(json!({ "element": key(12101, 1) })),
    );

    // Refusals a host must give in the same words.
    push(
        "error/points/unknown_key",
        "ecmwf_tc_tracks",
        Op::Points,
        points(json!({ "element": key(10051, 1), "messages": [0] })),
    );
    push(
        "error/points/rank_0",
        "ecmwf_tc_tracks",
        Op::Points,
        points(json!({ "element": key(10051, 0) })),
    );
    push(
        "error/points/not_an_element",
        "ecmwf_tc_tracks",
        Op::Points,
        points(json!({ "element": key(301011, 1) })),
    );
    push(
        "error/points/text",
        "synop_compressed",
        Op::Points,
        points(json!({ "element": key(1015, 1) })),
    );
    push(
        "error/points/no_such_message",
        "ecmwf_tc_tracks",
        Op::Points,
        points(json!({ "element": key(10051, 1), "message": 11 })),
    );
    push(
        "error/report/no_such_message",
        "ecmwf_tc_tracks",
        Op::Report,
        Args {
            index: 11,
            subset: Some(0),
            ..Args::default()
        },
    );
    push(
        "error/report/no_such_subset",
        "ecmwf_tc_ensemble",
        Op::Report,
        Args {
            index: 0,
            subset: Some(3),
            ..Args::default()
        },
    );
    // A message call on a BUFR session, and a report call on a GRIB one.
    push(
        "error/message_on_reports",
        "dwd_temp",
        Op::Message,
        Args::default(),
    );
    push(
        "error/decode_on_reports",
        "dwd_temp",
        Op::Decode,
        Args {
            dtype: Some(Dtype::Auto),
            ..Args::default()
        },
    );
    push(
        "variables_on_reports",
        "dwd_temp",
        Op::Variables,
        Args::default(),
    );
    // A section 0 alone, from a file cut short: listed, with why.
    push(
        "truncated/report_messages",
        "dwd_temp",
        Op::ReportMessages,
        Args {
            truncate: Some(16),
            ..Args::default()
        },
    );
    // The SYNOP file starts with WMO bulletin headings, before its first
    // `BUFR`, and opens as it is (#1998).
    push("synop_heading/open", "dwd_synop", Op::Open, Args::default());
    push(
        "synop_heading/report_messages",
        "dwd_synop",
        Op::ReportMessages,
        Args::default(),
    );
    out.push(Case {
        id: "bufr/error/report_messages_on_messages".to_string(),
        fixture: format!("{G2}{}", SUBJECTS[0].1),
        op: Op::ReportMessages,
        args: Args::default(),
    });
    out.push(Case {
        id: "bufr/error/points_on_messages".to_string(),
        fixture: format!("{G2}{}", SUBJECTS[0].1),
        op: Op::Points,
        args: points(json!({ "element": key(12101, 1) })),
    });
    out
}

/// A view as a document (#1528): read, and carried in a PNG. The documents
/// and PNGs are `tools/build_view_fixtures.py`'s. Every refusal the reader
/// can give a document a host passes along is here once, so a host that
/// reads views its own way is held to the same answers.
fn view_cases() -> Vec<Case> {
    const V: &str = "fieldglass/tests/fixtures/views/";
    let case = |id: &str, file: &str, op: Op, args: Args| Case {
        id: format!("view/{id}"),
        fixture: format!("{V}{file}"),
        op,
        args,
    };
    let read = |id: &str, file: &str| case(id, file, Op::ReadView, Args::default());
    // A view as a host sends one: an object, with only some groups.
    let variable = json!({
        "version": 2,
        "fieldglass": "0.7.0",
        "source": { "kind": "file", "uri": "t.nc" },
        "selection": {
            "kind": "variable", "variable": "t", "y": "lat", "x": "lon",
            "indices": { "time": 1 }
        },
        "scaleMode": "log10",
        "projection": { "target": "mollweide", "centerLon": 150.0, "orientation": "flipped" }
    });
    vec![
        read("read/message", "message.fgview.json"),
        read("read/variable", "variable.fgview.json"),
        read("read/minimal", "minimal.fgview.json"),
        read("read/extra_keys", "extra_keys.fgview.json"),
        read("read/arrows", "arrows.fgview.json"),
        read("read/slice_arrows", "slice_arrows.fgview.json"),
        read("error/read/newer", "newer.fgview.json"),
        read("error/read/record_v1", "record_v1.fgview.json"),
        read("error/read/unknown_target", "unknown_target.fgview.json"),
        read("error/read/short_identity", "short_identity.fgview.json"),
        read("error/read/newer_writer", "newer_writer.fgview.json"),
        read(
            "error/read/arrows_elsewhere",
            "arrows_elsewhere.fgview.json",
        ),
        // Values wrong whoever wrote them (#2149).
        read(
            "error/read/identity_wrong_type",
            "identity_wrong_type.fgview.json",
        ),
        read("error/read/empty_axis", "empty_axis.fgview.json"),
        read("error/read/blank_uri", "blank_uri.fgview.json"),
        read("error/read/inverted_window", "inverted_window.fgview.json"),
        read("error/read/inverted_range", "inverted_range.fgview.json"),
        read("error/read/equal_range", "equal_range.fgview.json"),
        read("error/read/equal_window", "equal_window.fgview.json"),
        // A west edge east of the east one is a window across the date
        // line, as `RenderOptions` reads it (#2791); a whole turn apart, or
        // an edge left out, is refused.
        read(
            "read/inverted_lon_window",
            "inverted_lon_window.fgview.json",
        ),
        read("read/dateline_window", "dateline_window.fgview.json"),
        read("error/read/turn_lon_window", "turn_lon_window.fgview.json"),
        read("error/read/partial_window", "partial_window.fgview.json"),
        read("error/read/empty_surface", "empty_surface.fgview.json"),
        read("error/read/partial_surface", "partial_surface.fgview.json"),
        case(
            "error/read/not_json",
            "message.fgview.json",
            Op::ReadView,
            Args {
                truncate: Some(40),
                ..Args::default()
            },
        ),
        case(
            "png/with_view",
            "with_view.png",
            Op::ViewInPng,
            Args::default(),
        ),
        case("png/no_view", "no_view.png", Op::ViewInPng, Args::default()),
        case(
            "error/png/truncated",
            "with_view.png",
            Op::ViewInPng,
            Args {
                truncate: Some(60),
                ..Args::default()
            },
        ),
        case(
            "error/png/bad_crc",
            "view_bad_crc.png",
            Op::ViewInPng,
            Args::default(),
        ),
        case(
            "error/png/two_views",
            "two_views.png",
            Op::ViewInPng,
            Args::default(),
        ),
        case(
            "error/png/compressed",
            "compressed_view.png",
            Op::ViewInPng,
            Args::default(),
        ),
        case(
            "error/png/not_utf8",
            "view_not_utf8.png",
            Op::ViewInPng,
            Args::default(),
        ),
        case(
            "error/png/not_a_png",
            "message.fgview.json",
            Op::ViewInPng,
            Args::default(),
        ),
        case(
            "png/write",
            "no_view.png",
            Op::PngWithView,
            Args {
                view: Some(variable.clone()),
                ..Args::default()
            },
        ),
        // Over a PNG that carries a view already: one view, the new one.
        case(
            "png/write_over",
            "with_view.png",
            Op::PngWithView,
            Args {
                view: Some(variable),
                ..Args::default()
            },
        ),
        case(
            "error/png/write_refused",
            "no_view.png",
            Op::PngWithView,
            Args {
                view: Some(json!({ "version": 2, "camera": { "latMin": 91.0 } })),
                ..Args::default()
            },
        ),
    ]
}

/// Every refusal of `Session::attach_grid` (#2083), one case each, so a host
/// that checks the bytes or the session itself before calling the session
/// (the Node addon refuses a container of variables in its own words) is
/// held to the same code. Each opens its fixture, attaches the files in
/// order, and records the refusal the last one meets.
///
/// The `fieldglass/tests/fixtures/icon_d2_*` files are the real CLAT and CLON
/// cut to their headers, each with zero-bit values, so every refusal is
/// decided before a value is decoded (`tools/build_icon_attach_refusal_fixtures.py`).
/// The `icon_synthetic_*` files are a synthetic grid of 400 cells and its
/// grid NetCDF files, each refused from its header
/// (`tools/build_icon_grid_netcdf_fixtures.py`, #1988).
fn attach_refusal_cases() -> Vec<Case> {
    const F: &str = "fieldglass/tests/fixtures/";
    let t_2m = format!("{G2}icon_d2_t_2m.grib2");
    let clat = format!("{G2}icon_d2_clat.grib2");
    let synthetic = format!("{F}icon_synthetic_t.grib2");
    [
        // GRIB2, holding neither a CLAT nor a CLON: invalid_option.
        ("no_coordinates", t_2m.clone(), vec![t_2m.clone()]),
        // A CLAT whose `uuidOfHGrid` matches no field here: invalid_option.
        (
            "no_matching_field",
            t_2m.clone(),
            vec![format!("{F}icon_d2_clat_other_grid.grib2")],
        ),
        // One file holding the CLAT twice with other values: invalid_option.
        // Copies that agree are one (#2257): see `two_members_in_a_file`.
        (
            "one_half_twice_in_a_file_with_other_values",
            synthetic.clone(),
            vec![format!("{F}icon_synthetic_clat_twice_other_values.grib2")],
        ),
        // The CLAT, then other values for it: invalid_option. The same CLAT
        // again is no refusal (#1987): see `one_half_attached_twice`.
        (
            "one_half_attached_twice_with_other_values",
            t_2m.clone(),
            vec![clat.clone(), format!("{F}icon_d2_clat_other_values.grib2")],
        ),
        // Bytes that are no format this build reads: unsupported_format.
        (
            "junk_bytes",
            t_2m.clone(),
            vec![format!("{G2}htj2k_4x8_cleanup.j2k")],
        ),
        // A GRIB1 file: unsupported_format.
        (
            "grib1",
            t_2m.clone(),
            vec![format!("{G1}j_consecutive_latlon.grib1")],
        ),
        // A NetCDF file that is no ICON grid file (#1988): invalid_option.
        (
            "netcdf",
            t_2m.clone(),
            vec![format!("{NC}ersst_v5_187001_cdf1.nc")],
        ),
        // An ICON grid NetCDF file for another grid, refused from its
        // header (#1988): invalid_option.
        (
            "grid_file_other_grid",
            synthetic.clone(),
            vec![format!("{F}icon_synthetic_grid_other_uuid.nc")],
        ),
        // An ICON grid NetCDF file without its `clon`: invalid_option.
        (
            "grid_file_no_clon",
            synthetic.clone(),
            vec![format!("{F}icon_synthetic_grid_no_clon.nc")],
        ),
        // An ICON grid NetCDF file of a center other than DWD's: unsupported.
        (
            "grid_file_another_center",
            synthetic,
            vec![format!("{F}icon_synthetic_grid_ecmwf.nc")],
        ),
        // CLAT and CLON that give every point one place: decode.
        (
            "places_nothing",
            t_2m,
            vec![format!("{F}icon_d2_coordinates_constant.grib2")],
        ),
        // A session over a container of variables: wrong_addressing.
        (
            "netcdf_session",
            format!("{NC}ersst_v5_187001_cdf1.nc"),
            vec![clat.clone()],
        ),
        (
            "geotiff_session",
            format!("{TIF}nodata_nan_f32.tif"),
            vec![clat],
        ),
    ]
    .into_iter()
    .map(|(id, fixture, attach)| Case {
        id: format!("attach_grid/{id}"),
        fixture,
        op: Op::Open,
        args: Args {
            attach: Some(attach),
            ..Args::default()
        },
    })
    .collect()
}

/// The cases of [`Op::MessageGroups`] (#2292).
fn group_cases() -> Vec<Case> {
    let case = |id: &str, fixture: String| Case {
        id: id.to_string(),
        fixture,
        op: Op::MessageGroups,
        args: Args::default(),
    };
    let here = "fieldglass/tests/fixtures/";
    vec![
        case(
            "gfs_1p00_groups/message_groups",
            format!("{here}gfs_1p00_groups.grib2"),
        ),
        case(
            "uv_members_grib2/message_groups",
            format!("{here}uv_members.grib2"),
        ),
        case(
            "ensemble_member_ncep/message_groups",
            format!("{G1}ensemble_member_ncep.grib1"),
        ),
        case(
            "error/message_groups/wrong_addressing",
            format!("{NC}ersst_v5_187001_cdf1.nc"),
        ),
    ]
}

/// The cases of [`Op::FindMessages`] and [`Op::Variable`] (#1071).
fn find_cases() -> Vec<Case> {
    let uv1 = "fieldglass/tests/fixtures/uv_mismatch.grib1";
    let uv2 = "fieldglass/tests/fixtures/uv_mismatch.grib2";
    let members = "fieldglass/tests/fixtures/uv_members.grib2";
    let derived = "fieldglass/tests/fixtures/uv_derived.grib2";
    let apcp = "fieldglass/tests/fixtures/nbm_core_co_apcp.grib2";
    let tpg100 = "fieldglass/tests/fixtures/ecmwf_ifs_0p25_tpg100.grib2";
    let filter1 = "fieldglass/tests/fixtures/message_filter.grib1";
    let filter2 = "fieldglass/tests/fixtures/message_filter.grib2";
    let same_name = "fieldglass/tests/fixtures/netcdf4_same_name_in_groups.nc";
    let grouped = format!("{NC}netcdf4_grouped.nc");
    let ersst = format!("{NC}ersst_v5_187001_cdf1.nc");
    let one_of = |values: &[&str]| KeyCondition::one_of(values.iter().copied());
    let none_of = |values: &[&str]| KeyCondition::none_of(values.iter().copied());
    let find = |id: &str, fixture: &str, filter: MessageFilter| Case {
        id: id.to_string(),
        fixture: fixture.to_string(),
        op: Op::FindMessages,
        args: Args {
            filter: Some(filter),
            ..Args::default()
        },
    };
    let variable = |id: &str, fixture: &str, name: &str| Case {
        id: id.to_string(),
        fixture: fixture.to_string(),
        op: Op::Variable,
        args: Args {
            name: Some(name.to_string()),
            ..Args::default()
        },
    };
    let empty = MessageFilter::new;
    vec![
        find("uv_mismatch_grib1/find_messages/every", uv1, empty()),
        find(
            "uv_mismatch_grib1/find_messages/abbreviation",
            uv1,
            empty().abbreviation(one_of(&["10v"])),
        ),
        find(
            "uv_mismatch_grib1/find_messages/two_levels",
            uv1,
            empty()
                .abbreviation(one_of(&["10v"]))
                .level(one_of(&["850", "10"])),
        ),
        find(
            "uv_mismatch_grib1/find_messages/none_of_two_levels",
            uv1,
            empty().level(none_of(&["850", "10"])),
        ),
        find(
            "uv_mismatch_grib1/find_messages/level_not_step",
            uv1,
            empty().level(one_of(&["850"])).step(none_of(&["6"])),
        ),
        find(
            "uv_mismatch_grib1/find_messages/level_missing",
            uv1,
            empty().level(one_of(&["missing"])),
        ),
        find(
            "uv_mismatch_grib2/find_messages/level_as_a_number",
            uv2,
            empty().level(one_of(&["10.0", "0.30", "850"])),
        ),
        find(
            "uv_mismatch_grib2/find_messages/every_key",
            uv2,
            empty()
                .abbreviation(one_of(&["VGRD"]))
                .type_of_level(one_of(&["heightAboveGround"]))
                .level(none_of(&["0.3"]))
                .step(one_of(&["204"])),
        ),
        find(
            "uv_mismatch_grib2/find_messages/type_of_level_and_step_in_hours",
            uv2,
            empty()
                .type_of_level(one_of(&["surface"]))
                .step(one_of(&["+204h"])),
        ),
        find(
            "uv_mismatch_grib2/find_messages/nothing",
            uv2,
            empty().abbreviation(one_of(&["ugrd"])),
        ),
        find(
            "uv_members_grib2/find_messages/two_members",
            members,
            empty()
                .abbreviation(one_of(&["VGRD"]))
                .level(one_of(&["2"])),
        ),
        find(
            "uv_derived_grib2/find_messages/member_and_derived",
            derived,
            empty()
                .abbreviation(one_of(&["VGRD"]))
                .step(one_of(&["+0h"])),
        ),
        // A statistic's step is where its period ends, and `a-b` is the
        // period, as `grib_ls -w step=` and `stepRange=` read them.
        find(
            "nbm_apcp/find_messages/step_at_the_end",
            apcp,
            empty().step(one_of(&["1"])),
        ),
        find(
            "nbm_apcp/find_messages/step_not_at_the_start",
            apcp,
            empty().step(one_of(&["0"])),
        ),
        find(
            "tpg100/find_messages/step_at_the_end",
            tpg100,
            empty().step(one_of(&["36"])),
        ),
        find(
            "tpg100/find_messages/step_range",
            tpg100,
            empty().step(one_of(&["12-36"])),
        ),
        find(
            "tpg100/find_messages/step_not_at_the_start",
            tpg100,
            empty().step(one_of(&["12", "0-36"])),
        ),
        find(
            "error/find_messages/no_values",
            uv1,
            empty().abbreviation(one_of(&[])),
        ),
        find(
            "error/find_messages/empty_value",
            uv1,
            empty().level(none_of(&["10", ""])),
        ),
        // eccodes' `typeOfLevel` and `level`, and a sub-hour step, on the
        // fixtures whose `grib_ls -w` answers `message_filter.eccodes.ref.json`
        // records (#2053).
        find(
            "message_filter_grib2/find_messages/sub_hour_step",
            filter2,
            empty().step(one_of(&["0.5", "45m"])),
        ),
        find(
            "message_filter_grib2/find_messages/isobaric_in_hpa",
            filter2,
            empty()
                .type_of_level(one_of(&["isobaricInhPa"]))
                .level(one_of(&["925"])),
        ),
        find(
            "message_filter_grib2/find_messages/isobaric_in_pa",
            filter2,
            empty().type_of_level(one_of(&["isobaricInPa"])),
        ),
        find(
            "message_filter_grib2/find_messages/center_local_name",
            filter2,
            empty().type_of_level(one_of(&["atmosphereSingleLayer", "unknown"])),
        ),
        find(
            "message_filter_grib1/find_messages/layer_by_its_top",
            filter1,
            empty()
                .type_of_level(one_of(&["depthBelowLandLayer"]))
                .level(one_of(&["10"])),
        ),
        find(
            "message_filter_grib1/find_messages/sub_hour_step",
            filter1,
            empty().step(one_of(&["30m"])),
        ),
        find(
            "error/find_messages/level_not_a_number",
            filter2,
            empty().level(one_of(&["Mean sea level"])),
        ),
        find(
            "error/find_messages/step_not_a_step",
            filter2,
            empty().step(one_of(&["6hr"])),
        ),
        find(
            "error/find_messages/unknown_type_of_level",
            filter2,
            empty().type_of_level(one_of(&["isobaricInHpa"])),
        ),
        find("error/find_messages/wrong_addressing", &ersst, empty()),
        variable("same_name/variable/whole_name", same_name, "forecast/t2m"),
        variable(
            "same_name/variable/leading_slash",
            same_name,
            "/analysis/t2m",
        ),
        variable("same_name/variable/root_and_nested", same_name, "msl"),
        variable("same_name/variable/from_the_root", same_name, "/msl"),
        variable("error/variable/ambiguous", same_name, "t2m"),
        variable("error/variable/not_at_the_root", same_name, "/t2m"),
        variable(
            "grouped/variable/end_of_a_path",
            &grouped,
            "surface_altitude",
        ),
        variable("ersst/variable/root", &ersst, "sst"),
        variable("error/variable/no_such_variable", &ersst, "SST"),
        // A name of an array the file holds and left out is refused for its
        // cause, as a read of it is, not as a name no array has (#2729): a
        // compound dataset is `unsupported`, and in a zipped v3 store
        // (`tools/build_zarr_left_out_fixture.py`) an array in a rectilinear
        // chunk grid is `unsupported` and one whose `zarr.json` is not JSON
        // is `decode`. `zarr/` ids, which a host without Zarr skips.
        variable(
            "error/variable/left_out_unsupported_type",
            &format!("{NC}netcdf4_unsupported_type.nc"),
            "station_info",
        ),
        variable(
            "zarr/left_out_v3/variable_chunk_grid",
            &format!("{ZIPS}left_out_v3.zarr.zip"),
            "ragged",
        ),
        variable(
            "zarr/left_out_v3/variable_damaged",
            &format!("{ZIPS}left_out_v3.zarr.zip"),
            "broken",
        ),
        variable("error/variable/wrong_addressing", uv1, "10v"),
    ]
}

/// Every [`crate::Error`] code this build can produce, sorted.
///
/// Written out rather than derived, so that adding a variant is a decision
/// recorded in the suite file. `crate::error`'s own test walks the enum and
/// asserts this list is exactly what it yields.
#[must_use]
pub fn error_codes() -> Vec<String> {
    [
        "ambiguous_variable",
        "busy",
        "canceled",
        "closed",
        "decode",
        "invalid_option",
        "invalid_view",
        "no_such_message",
        "no_such_variable",
        "not_fetched",
        "short_read",
        "unsupported",
        "unsupported_format",
        "wrong_addressing",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect()
}

// ---------------------------------------------------------------------------
// Observation
// ---------------------------------------------------------------------------

/// Which elements of a buffer an observation samples.
///
/// Integer arithmetic on the length alone, so every host picks the same five
/// slots without being told which. Recording the index beside the value means a
/// length change moves the slots and shows up as a diff rather than as a silent
/// re-alignment.
#[must_use]
pub fn sample_indices(len: usize) -> Vec<usize> {
    if len == 0 {
        return Vec::new();
    }
    let mut out = vec![0, len / 4, len / 2, (len / 4) * 3, len - 1];
    out.sort_unstable();
    out.dedup();
    out
}

/// Serialize, or say loudly in the observation that it did not.
///
/// A host cannot panic here — wasm32 aborts rather than unwinding — so a
/// serialization failure travels as data and fails the comparison instead.
///
/// It does **not** catch a non-finite float: `serde_json` writes those as
/// `null` rather than refusing them. That is what `real` exists for, and the
/// leaves this is used on (`Stats`, `Georef`, `MessageInfo`, `Probe`) come from
/// a decode that has already masked every non-finite cell.
fn value_of<T: serde::Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap_or_else(|e| json!({ "serializationError": e.to_string() }))
}

/// A real-valued leaf, in the one spelling every runner can produce.
///
/// `None` is `null`. A **non-finite** value is the string `"nonFinite"`, not
/// `null`: `serde_json` turns a `NaN` or an infinity into `null` silently
/// (`impl From<f64> for Value` is `Number::from_f64(..).map_or(Value::Null, ..)`),
/// which would record "this cell is absent" for what is really "this build
/// produced a NaN" — two different failures with the same recording. The name
/// is deliberately not `"NaN"` / `"inf"`: JavaScript spells those differently,
/// and which non-finite it was is not something the hosts have to agree on.
fn real(v: Option<f64>) -> Value {
    match v {
        None => Value::Null,
        Some(x) if x.is_finite() => json!(x),
        Some(_) => json!("nonFinite"),
    }
}

/// A number that must compare exactly: emitted as a JSON integer.
fn count(n: usize) -> Value {
    json!(u64::try_from(n).unwrap_or(u64::MAX))
}

/// Strip the parts of a serialized `Georef` that are not part of the
/// host-facing contract.
///
/// `geometry` is `core`'s tagged enum. The schema describes it loosely on
/// purpose (`{"type":"object","required":["kind"]}`) because no host reads it
/// back, and enumerating eleven families' payloads here would pin `core`'s
/// internals as though they were API.
fn georef_value(georef: &crate::api::Georef) -> Value {
    let mut v = value_of(georef);
    if let Some(obj) = v.as_object_mut() {
        obj.remove("geometry");
    }
    v
}

/// What a decoded field contributes to an observation.
fn field_value(field: &Field) -> Value {
    let values = field.values.to_f64();
    let samples: Vec<Value> = sample_indices(values.len())
        .into_iter()
        .map(|i| {
            json!({
                "i": count(i),
                // A masked cell's value is not data — the DTO's own doc says
                // read the mask first — so it crosses as `null` rather than as
                // the zero the buffer happens to hold. `fieldglass-napi` puts
                // `f64::NAN` in that slot and the browser host reads whatever
                // the typed array holds, so this is the only spelling all three
                // runners can agree on.
                "v": real(
                    (field.mask.get(i).copied().unwrap_or(0) == 1)
                        .then(|| values.get(i).copied())
                        .flatten(),
                ),
                "m": count(usize::from(field.mask.get(i).copied().unwrap_or(0))),
            })
        })
        .collect();
    json!({
        "dtype": match field.values.dtype() {
            Dtype::F32 => "f32",
            Dtype::F64 => "f64",
            // `Values::dtype` answers only the two widths it holds; `Auto` is
            // a request, never an answer. Named rather than wildcarded so a
            // third width would fail here instead of being reported as one of
            // these two.
            Dtype::Auto => "auto",
        },
        "len": count(values.len()),
        "maskLen": count(field.mask.len()),
        "maskOnes": count(field.mask.iter().filter(|&&m| m == 1).count()),
        "ni": field.ni,
        "nj": field.nj,
        "parameter": field.parameter,
        "units": field.units,
        "stats": value_of(&field.stats),
        "georef": georef_value(&field.georef),
        // `null` for every field but a band-limited spectral one (#637), which
        // is the label a host shows beside it.
        "truncation": value_of(&field.truncation),
        "samples": samples,
    })
}

/// What a field decoded to draw contributes to an observation (#1082): the
/// shape [`field_value`] records, with the `reduction` in place of the stats a
/// display field does not carry.
fn display_field_value(field: &DisplayField) -> Value {
    let values = field.values.to_f64();
    let samples: Vec<Value> = sample_indices(values.len())
        .into_iter()
        .map(|i| {
            json!({
                "i": count(i),
                "v": real(
                    (field.mask.get(i).copied().unwrap_or(0) == 1)
                        .then(|| values.get(i).copied())
                        .flatten(),
                ),
                "m": count(usize::from(field.mask.get(i).copied().unwrap_or(0))),
            })
        })
        .collect();
    json!({
        "dtype": match field.values.dtype() {
            Dtype::F32 => "f32",
            Dtype::F64 => "f64",
            Dtype::Auto => "auto",
        },
        "len": count(values.len()),
        "maskLen": count(field.mask.len()),
        "maskOnes": count(field.mask.iter().filter(|&&m| m == 1).count()),
        "ni": field.ni,
        "nj": field.nj,
        "reduction": field.reduction,
        "parameter": field.parameter,
        "units": field.units,
        "georef": georef_value(&field.georef),
        "truncation": value_of(&field.truncation),
        "samples": samples,
    })
}

/// A warp's observation: [`Op::Warp`] and [`Op::WarpDisplay`].
fn warped_value(warped: &crate::api::Warped) -> Value {
    let samples: Vec<Value> = sample_indices(warped.values.len())
        .into_iter()
        .map(|i| {
            json!({
                "i": count(i),
                // `f32` widened, because a JS host reads a
                // `Float32Array` and the two must be the same number.
                // Masked as above: no value, not a stale one.
                "v": real(
                    (warped.mask.get(i).copied().unwrap_or(0) == 1)
                        .then(|| warped.values.get(i).map(|&v| f64::from(v)))
                        .flatten(),
                ),
                "m": count(usize::from(warped.mask.get(i).copied().unwrap_or(0))),
            })
        })
        .collect();
    json!({
        "width": warped.width,
        "height": warped.height,
        "bounds": warped.bounds,
        "len": count(warped.values.len()),
        "maskOnes": count(warped.mask.iter().filter(|&&m| m == 1).count()),
        "samples": samples,
    })
}

/// A palette's observation: [`Op::Palette`] and [`Op::PaletteDisplay`].
fn palette_value(palette: &fieldglass_core::colormap::Palette) -> Value {
    let lut: Vec<Value> = sample_indices(palette.lut.len())
        .into_iter()
        .map(|i| json!({ "i": count(i), "b": count(usize::from(palette.lut[i])) }))
        .collect();
    json!({
        "t0": real(Some(palette.t0)),
        "t1": real(Some(palette.t1)),
        "scale": palette.scale.as_str(),
        "lutLen": count(palette.lut.len()),
        "lutSamples": lut,
        "maskedRgba": palette.masked_rgba.iter().map(|&b| count(usize::from(b))).collect::<Vec<_>>(),
    })
}

/// A painted raster's observation: [`Op::Render`] and [`Op::RenderDisplay`].
fn raster_value(raster: &crate::session::Raster) -> Value {
    let pixels: Vec<Value> = sample_indices(raster.rgba.len() / 4)
        .into_iter()
        .map(|p| {
            let k = p * 4;
            json!({
                "i": count(p),
                "rgba": raster.rgba[k..k + 4]
                    .iter()
                    .map(|&b| count(usize::from(b)))
                    .collect::<Vec<_>>(),
            })
        })
        .collect();
    json!({
        "width": raster.width,
        "height": raster.height,
        "rgbaLen": count(raster.rgba.len()),
        // Alpha, not color: the one per-pixel decision that says
        // whether the warp placed anything there.
        "opaque": count(raster.rgba.as_chunks::<4>().0.iter().filter(|p| p[3] == 255).count()),
        "pixels": pixels,
        "range": range_value(&raster.range),
    })
}

/// The color range a render or a palette reports (#1155, #1156), every field
/// of it: the ends and the center as reals, the counts as integers so they
/// compare exactly, and the two tags as their wire strings.
fn range_value(range: &crate::api::ColorRange) -> Value {
    json!({
        "usedMin": real(range.used_min),
        "usedMax": real(range.used_max),
        "rangeSource": value_of(&range.range_source),
        "center": real(range.center),
        "outOfRange": value_of(&range.out_of_range),
        "below": range.below,
        "above": range.above,
        "present": range.present,
        "total": range.total,
    })
}

/// A palette's observation with the range it spans beside it (#1156), as the
/// browser host hands the two over in one object.
fn ranged_palette_value(
    palette: &fieldglass_core::colormap::Palette,
    range: &crate::api::ColorRange,
) -> Value {
    let mut v = palette_value(palette);
    v["range"] = range_value(range);
    v
}

/// The observation for a line, in the portable spelling [`field_value`] uses
/// (#172): masked points as `null`, counts as integers, and the coordinates
/// through [`real`] so a non-finite one is named rather than silently nulled.
///
/// Every point is recorded, not a sample. A line is one axis long, and the
/// question it answers — "what is the value at each step" — is exactly the one a
/// sample would leave half-asked.
fn line_value(line: &Line) -> Value {
    let values = line.values.to_f64();
    let points: Vec<Value> = values
        .iter()
        .enumerate()
        .map(|(i, &v)| real((line.mask.get(i).copied().unwrap_or(0) == 1).then_some(v)))
        .collect();
    json!({
        "dtype": match line.values.dtype() {
            Dtype::F32 => "f32",
            Dtype::F64 => "f64",
            Dtype::Auto => "auto",
        },
        "len": count(values.len()),
        "maskLen": count(line.mask.len()),
        "maskOnes": count(line.mask.iter().filter(|&&m| m == 1).count()),
        "variable": line.variable,
        "units": line.units,
        "dimension": line.dimension,
        "coordinates": line
            .coordinates
            .as_ref()
            .map(|c| c.iter().map(|&x| real(Some(x))).collect::<Vec<_>>()),
        "coordinateUnits": line.coordinate_units,
        "coordinateCalendar": line.coordinate_calendar,
        "coordinateVertical": value_of(&line.coordinate_vertical),
        "coordinateNotDated": line.coordinate_not_dated,
        "coordinateCalendarNotDated": line.coordinate_calendar_not_dated,
        "coordinateDates": line.coordinate_dates,
        "coordinatesWithGaps": value_of(&line.coordinates_with_gaps),
        "stats": value_of(&line.stats),
        "points": points,
    })
}

/// The observation for one axis's coordinates (#1575): the [`AxisValues`] a
/// host hands over, every field of it, with the coordinates through [`real`]
/// as [`line_value`] spells them.
///
/// Serialized whole rather than key by key, so a field the DTO gains is in the
/// observation from the next recording on, and a host that leaves it out
/// fails rather than going unasked.
fn axis_value(axis: &AxisValues) -> Value {
    let mut v = value_of(axis);
    if let Some(obj) = v.as_object_mut() {
        obj.insert(
            "coordinates".to_string(),
            axis.coordinates.as_ref().map_or(Value::Null, |c| {
                Value::Array(c.iter().map(|&x| real(Some(x))).collect())
            }),
        );
    }
    v
}

/// The observation for a failed call.
///
/// The error as both JavaScript hosts throw it ([`Error::in_javascript`]):
/// its whole wire form, `code` and every field, with the `rangeRefusal` the
/// hosts set on every error, less the prose (#2144).
///
/// The prose is reduced to "is there one": `detail` is dropped, and
/// `hasMessage` and `hasHelp` stand for `message` and `help`, which a reword
/// should not redden. Every other field is data a host branches on or offers
/// its user, such as an `ambiguous_variable`'s `candidates` (#1071), a refused
/// color range's `rangeRefusal` (#1193), a refused view's `newerVersion`
/// (#1528), the `location` of a reader's error (#1072), and the calls a
/// `wrong_addressing` error names, so all of it is compared. Recording the
/// wire form whole, rather than a field per error, means a field a variant
/// gains is compared from the next recording on.
fn error_value(e: &Error) -> Value {
    let e = e.clone().in_javascript();
    let mut error = match serde_json::to_value(&e) {
        Ok(Value::Object(fields)) => fields,
        // A unit variant still serializes as an object, by its tag.
        _ => serde_json::Map::new(),
    };
    error.remove("detail");
    error.insert("code".to_string(), json!(e.code()));
    // Both hosts set it on every error, `null` but on a refused color range.
    error.insert("rangeRefusal".to_string(), json!(e.range_refusal()));
    error.insert("hasMessage".to_string(), json!(!e.message().is_empty()));
    error.insert("hasHelp".to_string(), json!(e.help().is_some()));
    json!({ "error": error })
}

/// Decode options from a case's [`Args`]: [`Args::decode_options`] read the
/// way a host reads the object it was sent, or [`Args::dtype`].
fn decode_options(args: &Args) -> Result<DecodeOptions, Error> {
    match &args.decode_options {
        Some(raw) => serde_json::from_value(raw.clone())
            .map_err(|e| Error::invalid_option(format!("could not read the options object: {e}"))),
        None => Ok(DecodeOptions {
            dtype: args.dtype.unwrap_or_default(),
        }),
    }
}

/// Warp options from a case's [`Args`].
fn warp_options(args: &Args) -> WarpOptions {
    WarpOptions {
        resampling: args.resampling.unwrap_or(crate::Resampling::Bilinear),
        bounds: args.bounds,
        width: args.width,
        height: args.height,
    }
}

/// Contour options from a case's [`Args`]: the range fields a render takes.
fn contour_options(args: &Args) -> ContourOptions {
    ContourOptions {
        min: args.range_min,
        max: args.range_max,
        center: None,
        scale: args.scale.unwrap_or_default(),
    }
}

/// Palette options from a case's [`Args`].
fn palette_options(args: &Args) -> PaletteOptions {
    PaletteOptions {
        colormap: args.colormap.clone(),
        colormap_table: args.colormap_table.clone(),
        reversed: args.reversed.unwrap_or(false),
        min: args.range_min,
        max: args.range_max,
        center: None,
        scale: args.scale.unwrap_or_default(),
    }
}

/// Run one case and report what it produced.
///
/// `bytes` is the fixture file. Every failure is an observation too — the
/// error cases in [`cases`] are how [`Suite::error_codes`] is proved reachable
/// — so this returns a value rather than a `Result`.
///
/// A case that attaches files ([`Args::attach`]) needs their bytes, so this
/// does not run it: it returns an observation with the single key `refused`,
/// which no recorded expectation has, so [`compare`] fails it, and whose text
/// says to call [`observe_attached`] (#2086).
#[must_use]
pub fn observe(bytes: &[u8], case: &Case) -> Value {
    observe_attached(bytes, &[], case)
}

/// [`observe`], with `attached` the bytes of the case's [`Args::attach`]
/// fixtures, in order, which the session is given before the call.
///
/// `attached` must hold one entry per file the case attaches. When the counts
/// differ the case is not run, and the observation is the `refused` one
/// [`observe`] gives, naming both counts.
#[must_use]
pub fn observe_attached(bytes: &[u8], attached: &[Vec<u8>], case: &Case) -> Value {
    let wanted = case.args.attach.as_ref().map_or(0, Vec::len);
    if attached.len() != wanted {
        return not_attached(wanted, attached.len());
    }
    match run(bytes, attached, case) {
        Ok(v) => v,
        Err(e) => error_value(&e),
    }
}

/// The observation for a case not run because it was given more or fewer
/// files than it attaches (#2086).
///
/// Running it anyway would observe a different session from the one the
/// recording saw, and some of those observations agree with the recording by
/// chance: an `open` reports the same count with or without the grid attached.
/// The `refused` key is in no recording, since [`record`] always passes every
/// file, so the comparison fails whatever the case expects.
fn not_attached(wanted: usize, given: usize) -> Value {
    json!({
        "refused": format!(
            "files to attach: the case names {} and {given} {} given; \
             pass the bytes of each file in its `attach` list, in order, to `observe_attached`",
            counted(wanted, "file"),
            if given == 1 { "was" } else { "were" }
        )
    })
}

/// A source that serves one byte fewer than it was asked for, past an offset.
///
/// The suite's own rather than `fieldglass_core::testing::Short`: that module is
/// behind a dev-only feature, and `conformance` ships. A buffer cannot serve
/// short, so without something like this no case could reach the `short_read`
/// code and the suite's claim that every code is reachable would be about an
/// enum rather than about the API.
#[derive(Debug)]
struct ShortServing {
    bytes: Vec<u8>,
    from: u64,
}

impl ByteSource for ShortServing {
    fn size(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
        let full = self.bytes.read(range)?;
        if range.start < self.from || full.is_empty() {
            return Ok(full);
        }
        let keep = full.len() - 1;
        Ok(Cow::Owned(full[..keep].to_vec()))
    }
}

/// [`observe`]'s body, written with `?` so every operation's failure funnels
/// into the same observation.
fn run(bytes: &[u8], attached: &[Vec<u8>], case: &Case) -> Result<Value, Error> {
    let truncated = match case.args.truncate {
        Some(n) => &bytes[..n.min(bytes.len())],
        None => bytes,
    };
    // A message cut short is not opened; it is decoded to draw as it stands.
    if case.op == Op::DecodeDisplay && case.args.truncate.is_some() {
        let mut options = DisplayDecodeOptions::new(case.args.reduction.unwrap_or(0));
        options.dtype = case.args.dtype.unwrap_or_default();
        let field = Session::decode_display_prefix(truncated.to_vec(), &options)?;
        return Ok(display_field_value(&field));
    }
    // A file validated, and the rule table: no session is opened (#2004).
    match case.op {
        Op::ValidateGrib2 => return Ok(value_of(&crate::validate_grib2(truncated.to_vec())?)),
        Op::Rules => return Ok(value_of(&crate::rules())),
        _ => {}
    }
    // A view, or a PNG: no session is opened on either (#1528).
    match case.op {
        Op::ReadView => {
            let text = String::from_utf8_lossy(truncated);
            return Ok(value_of(&crate::read_view(&text)?));
        }
        Op::ViewInPng => {
            let view = crate::view_in_png(truncated)?;
            return Ok(json!({ "view": view.as_ref().map(value_of) }));
        }
        Op::PngWithView => {
            let sent = case.args.view.clone().unwrap_or(Value::Null);
            let view = crate::read_view(&sent.to_string())?;
            let png = crate::png_with_view(truncated, &view)?;
            let back = crate::view_in_png(&png)?;
            return Ok(json!({
                "length": png.len(),
                "view": back.as_ref().map(value_of),
            }));
        }
        _ => {}
    }
    let mut session = match case.args.short_read {
        Some(from) => Session::open_source(ShortServing {
            bytes: truncated.to_vec(),
            from,
        })?,
        None => Session::open(truncated.to_vec())?,
    };
    let mut last_attached = None;
    for more in attached {
        last_attached = Some(session.attach_grid(more.clone())?);
    }
    let session = session;

    if case.args.closed == Some(true) {
        return Err(Error::closed("handle"));
    }

    let field = |index: u32| -> Result<Field, Error> {
        session.decode(index, &decode_options(&case.args)?)
    };
    let display = || -> Result<DisplayField, Error> {
        let mut options = DisplayDecodeOptions::new(case.args.reduction.unwrap_or(0));
        options.dtype = case.args.dtype.unwrap_or_default();
        session.decode_display(case.args.index, &options)
    };
    // The stats a host holds from its own full decode of the same message.
    let full_stats = || -> Result<Option<Stats>, Error> {
        if case.args.full_stats == Some(false) {
            return Ok(None);
        }
        Ok(Some(
            session
                .decode(case.args.index, &DecodeOptions::new(Dtype::Auto))?
                .stats,
        ))
    };

    let value = match case.op {
        Op::Open => json!({
            "format": value_of(&session.format()),
            "count": session.count(),
            // The first question a host asks, since it decides which of the
            // two call sets reaches a field at all.
            "addressing": value_of(&session.addressing()),
        }),
        Op::Message => {
            let info = session.message(case.args.index)?;
            let mut v = value_of(&info);
            // The grid inside a `MessageInfo` is a `Georef` like any other, so
            // its `geometry` comes out for the same reason.
            if let Some(grid) = v.get_mut("grid")
                && let Some(obj) = grid.as_object_mut()
            {
                obj.remove("geometry");
            }
            v
        }
        Op::Decode => field_value(&field(case.args.index)?),
        Op::Warp => {
            warped_value(&session.warp(&field(case.args.index)?, &warp_options(&case.args))?)
        }
        Op::Palette => {
            let field = field(case.args.index)?;
            let options = palette_options(&case.args);
            let (palette, range) = session.palette_with_range(&field, &options)?;
            ranged_palette_value(&palette, &range)
        }
        Op::Render => raster_value(&session.render(
            &field(case.args.index)?,
            &palette_options(&case.args),
            case.args.orientation.unwrap_or_default(),
        )?),
        Op::DecodeDisplay => display_field_value(&display()?),
        Op::WarpDisplay => {
            warped_value(&session.warp_display(&display()?, &warp_options(&case.args))?)
        }
        Op::PaletteDisplay => {
            let (display, full) = (display()?, full_stats()?);
            let options = palette_options(&case.args);
            let (palette, range) =
                session.palette_display_with_range(&display, full.as_ref(), &options)?;
            ranged_palette_value(&palette, &range)
        }
        Op::RenderDisplay => raster_value(&session.render_display(
            &display()?,
            full_stats()?.as_ref(),
            &palette_options(&case.args),
            case.args.orientation.unwrap_or_default(),
        )?),
        Op::Probe => {
            let field = field(case.args.index)?;
            let probe = session.probe(
                &field,
                case.args.lat.unwrap_or(0.0),
                case.args.lon.unwrap_or(0.0),
            );
            value_of(&probe)
        }
        Op::ProbeMessage => value_of(&session.probe_message(
            case.args.index,
            case.args.lat.unwrap_or(0.0),
            case.args.lon.unwrap_or(0.0),
        )?),
        Op::FullDetail => value_of(&session.probe_full_detail(
            case.args.index,
            case.args.lat.unwrap_or(0.0),
            case.args.lon.unwrap_or(0.0),
        )?),
        Op::Combine => {
            // The same message decoded twice, which is two `Field` values
            // however equal their contents — see `Args::combine_op` for why
            // there is no second index.
            let a = field(case.args.index)?;
            let b = field(case.args.index)?;
            // Missing rather than defaulted: `a_minus_b` is a plausible
            // default and a case that lost its op would then record a real
            // observation for the wrong operation.
            let op = case
                .args
                .combine_op
                .ok_or_else(|| Error::invalid_option("a combine case states its op".to_string()))?;
            field_value(&session.combine(&a, &b, op)?)
        }
        Op::Contours => {
            let field = field(case.args.index)?;
            let levels = case.args.levels.clone().unwrap_or_default();
            let options = contour_options(&case.args);
            let lines = session.contours(&field, &levels, &options)?;
            // The same levels placed in longitude and latitude (#1750), or
            // `null` where the grid has no position on a map: a host that
            // forwarded the grid-index call twice, swapped the axes, or lost
            // the refusal would differ here.
            let (lonlat_counts, lonlat_first) =
                match session.contours_lonlat(&field, &levels, &options) {
                    Ok(placed) => (
                        json!(
                            placed
                                .iter()
                                .map(|l| count(l.segments.len()))
                                .collect::<Vec<_>>()
                        ),
                        placed
                            .iter()
                            .find_map(|l| l.segments.first())
                            .map_or(Value::Null, |s| {
                                json!(s.iter().map(|&x| real(Some(x))).collect::<Vec<_>>())
                            }),
                    ),
                    Err(e) if e.code() == "unsupported" => (Value::Null, Value::Null),
                    Err(e) => return Err(e),
                };
            json!({
                "levelCount": count(lines.len()),
                "levels": lines.iter().map(|l| real(Some(l.value))).collect::<Vec<_>>(),
                "segmentCounts": lines
                    .iter()
                    .map(|l| count(l.segments.len()))
                    .collect::<Vec<_>>(),
                "lonLatSegmentCounts": lonlat_counts,
                "lonLatFirstSegment": lonlat_first,
            })
        }
        Op::Variables => value_of(&session.variables()),
        Op::Dimensions => value_of(&session.dimensions()),
        Op::VectorPairing => value_of(&session.vector_pairing(case.args.index, case.args.index_v)?),
        Op::LeftOut => value_of(&session.left_out()),
        Op::Findings => value_of(&session.findings()),
        // Answered above, before a session is opened.
        Op::ReadView | Op::ViewInPng | Op::PngWithView => {
            unreachable!("a view case is answered before the session opens")
        }
        Op::ValidateGrib2 | Op::Rules => {
            unreachable!("a validate or rules case is answered before the session opens")
        }
        Op::Undrawable => value_of(&session.undrawable()),
        Op::DecodeSlice => {
            // Missing rather than defaulted, for the reason `combine_op` is: a
            // slice case that lost an axis would otherwise record a real field
            // for a different question.
            let missing = || {
                Error::invalid_option(
                    "a decode_slice case states its variable, axes and selection".to_string(),
                )
            };
            let args = &case.args;
            let variable = args.variable.ok_or_else(missing)?;
            let y_dim = args.y_dim.ok_or_else(missing)?;
            let x_dim = args.x_dim.ok_or_else(missing)?;
            let selection = args.selection.as_ref().ok_or_else(missing)?;
            field_value(&session.decode_slice(
                variable,
                y_dim,
                x_dim,
                selection,
                &decode_options(args)?,
            )?)
        }
        Op::DecodeLine => {
            let missing = || {
                Error::invalid_option(
                    "a decode_line case states its variable, axis and selection".to_string(),
                )
            };
            let args = &case.args;
            let variable = args.variable.ok_or_else(missing)?;
            let along = args.along_dim.ok_or_else(missing)?;
            let selection = args.selection.as_ref().ok_or_else(missing)?;
            line_value(&session.decode_line(variable, along, selection, &decode_options(args)?)?)
        }
        Op::AxisValues => {
            let missing = || {
                Error::invalid_option(
                    "an axis_values case states its variable and axis".to_string(),
                )
            };
            let variable = case.args.variable.ok_or_else(missing)?;
            let dim = case.args.along_dim.ok_or_else(missing)?;
            axis_value(&session.axis_values(variable, dim)?)
        }
        // Both answered whole: every field of the DTO, so a host that drops
        // one fails.
        Op::MessageListing => value_of(&session.message_listing(case.args.index)?),
        Op::VectorMismatch => {
            value_of(&session.vector_mismatch(case.args.index, case.args.index_v)?)
        }
        Op::FindMessages => {
            let filter = case.args.filter.as_ref().ok_or_else(|| {
                Error::invalid_option("a find_messages case states its filter".to_string())
            })?;
            value_of(&session.find_messages(filter)?)
        }
        Op::Variable => {
            let name = case.args.name.as_deref().ok_or_else(|| {
                Error::invalid_option("a variable case states its name".to_string())
            })?;
            value_of(&session.variable(name)?)
        }
        Op::MessageGroups => value_of(&session.message_groups()?),
        Op::AttachGrid => value_of(&last_attached),
        Op::ReportMessages => value_of(&session.report_messages()?),
        Op::Report => {
            let subset = case.args.subset.ok_or_else(|| {
                Error::invalid_option("a report case states its subset".to_string())
            })?;
            value_of(&session.report(case.args.index, subset)?)
        }
        Op::ReportElements => value_of(&session.report_elements()?),
        Op::Vectors => {
            let pair = case.args.vector_pair.as_ref().ok_or_else(|| {
                Error::invalid_option("a vectors case states its pair".to_string())
            })?;
            let arrows = session.vectors_lonlat(pair)?;
            json!({
                "arrows": arrows
                    .arrows()
                    .iter()
                    .map(|a| a.iter().map(|&x| real(Some(x))).collect::<Vec<_>>())
                    .collect::<Vec<_>>(),
                "componentFrame": value_of(&arrows.component_frame()),
                "frameBasis": value_of(&arrows.frame_basis()),
                "frameNote": arrows.frame_note(),
                "pairing": value_of(&arrows.pairing()),
            })
        }
        Op::FeatureTypes => value_of(&session.feature_types()?),
        Op::Points => {
            // Read as a host's binding reads what its caller sent: a key it
            // doesn't know is `invalid_option`, as every host refuses it.
            let sent = case.args.points.clone().unwrap_or(Value::Null);
            let request: crate::PointsRequest = serde_json::from_value(sent).map_err(|e| {
                Error::invalid_option(format!("could not read the points request: {e}"))
            })?;
            value_of(&session.points(&request)?)
        }
    };
    Ok(value)
}

// ---------------------------------------------------------------------------
// Comparison
// ---------------------------------------------------------------------------

/// Compare an observation with its recording, returning one line per
/// disagreement.
///
/// Objects must have exactly the same key set, which is what turns a renamed or
/// dropped DTO field into a failure rather than into silence. Arrays must have
/// the same length. Integers, strings, booleans and nulls compare exactly; only
/// real-valued leaves take `tolerance`. See the module docs for why that split
/// is where it is.
#[must_use]
pub fn compare(expected: &Value, observed: &Value, tolerance: Tolerance) -> Vec<String> {
    let mut out = Vec::new();
    diff("", expected, observed, tolerance, &mut out);
    out
}

fn diff(path: &str, expected: &Value, observed: &Value, tol: Tolerance, out: &mut Vec<String>) {
    let at = if path.is_empty() { "$" } else { path };
    match (expected, observed) {
        (Value::Object(a), Value::Object(b)) => {
            let missing: Vec<String> = a
                .keys()
                .filter(|k| !b.contains_key(*k))
                .map(|k| fieldglass_core::quoted(k))
                .collect();
            let extra: Vec<String> = b
                .keys()
                .filter(|k| !a.contains_key(*k))
                .map(|k| fieldglass_core::quoted(k))
                .collect();
            if !missing.is_empty() {
                out.push(format!("{at}: missing keys {}", missing.join(", ")));
            }
            if !extra.is_empty() {
                out.push(format!("{at}: unexpected keys {}", extra.join(", ")));
            }
            for (k, av) in a {
                if let Some(bv) = b.get(k) {
                    diff(&format!("{path}.{k}"), av, bv, tol, out);
                }
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                out.push(format!("{at}: length {} != {}", a.len(), b.len()));
                return;
            }
            for (i, (av, bv)) in a.iter().zip(b).enumerate() {
                diff(&format!("{path}[{i}]"), av, bv, tol, out);
            }
        }
        (Value::Number(a), Value::Number(b)) => {
            // An integer on either side is a discrete answer, and ADR-0009's
            // measurement says those agree exactly across targets. Comparing
            // one loosely would give away coverage the measurement says is
            // there.
            let discrete = !a.is_f64() || !b.is_f64();
            let (Some(x), Some(y)) = (a.as_f64(), b.as_f64()) else {
                out.push(format!("{at}: {a} != {b}"));
                return;
            };
            let ok = if discrete {
                a == b
            } else {
                (x - y).abs() <= tol.absolute + tol.relative * x.abs()
            };
            if !ok {
                out.push(format!("{at}: {x} != {y}"));
            }
        }
        (a, b) => {
            if a != b {
                out.push(format!("{at}: {a} != {b}"));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Recording
// ---------------------------------------------------------------------------

/// Build a fresh [`Suite`] by running every case, given a way to read a
/// fixture.
///
/// `read` takes a `crates/`-relative fixture path. A runner supplies its own
/// because this crate's tests, the napi crate's tests and the Node runner all
/// start from different working directories.
///
/// # Errors
///
/// When a fixture cannot be read.
pub fn record(read: &dyn Fn(&str) -> Result<Vec<u8>, String>) -> Result<Suite, String> {
    let mut recorded = Vec::new();
    for case in cases() {
        let bytes = read(&case.fixture)?;
        let attached = case
            .args
            .attach
            .iter()
            .flatten()
            .map(|f| read(f))
            .collect::<Result<Vec<_>, _>>()?;
        let expect = observe_attached(&bytes, &attached, &case);
        recorded.push(RecordedCase { case, expect });
    }
    Ok(Suite {
        tolerance: Tolerance::default(),
        error_codes: error_codes(),
        cases: recorded,
    })
}

/// Serialize a suite the way the committed file is written: pretty-printed,
/// two-space indented, one trailing newline.
///
/// # Errors
///
/// When the suite does not serialize. Not for a non-finite float — `serde_json`
/// writes those as `null`, which is why an observation puts every real-valued
/// leaf through a helper that names a non-finite before it gets here.
pub fn to_pretty_json(suite: &Suite) -> Result<String, serde_json::Error> {
    let mut s = serde_json::to_string_pretty(suite)?;
    s.push('\n');
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_case_missing_its_one_file_is_refused_in_the_singular() {
        assert_eq!(
            not_attached(1, 0)["refused"],
            "files to attach: the case names 1 file and 0 were given; pass the bytes of each \
             file in its `attach` list, in order, to `observe_attached`"
        );
    }

    /// Collects the variant names a serde enum declares, and nothing else.
    struct VariantNames(&'static [&'static str]);

    impl<'de> serde::Deserializer<'de> for &mut VariantNames {
        type Error = serde::de::value::Error;

        fn deserialize_enum<V: serde::de::Visitor<'de>>(
            self,
            _name: &'static str,
            variants: &'static [&'static str],
            _visitor: V,
        ) -> Result<V::Value, Self::Error> {
            self.0 = variants;
            Err(serde::de::Error::custom("only the variant list was wanted"))
        }

        fn deserialize_any<V: serde::de::Visitor<'de>>(
            self,
            _visitor: V,
        ) -> Result<V::Value, Self::Error> {
            Err(serde::de::Error::custom("expected an enum"))
        }

        serde::forward_to_deserialize_any! {
            bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
            bytes byte_buf option unit unit_struct newtype_struct seq tuple
            tuple_struct map struct identifier ignored_any
        }
    }

    /// Every `Op` variant has a case in [`cases`].
    ///
    /// `Op` is `#[non_exhaustive]`, so a host's compiler no longer reports a new
    /// variant; this is what notices one that `observe` handles and no case
    /// exercises. The variant list comes from serde's own derive, so a variant
    /// added to the enum cannot be missed by a list kept by hand. Serde also
    /// lists `#[serde(alias)]` names, so an alias added later must be filtered
    /// out of the list here.
    #[test]
    fn every_op_variant_has_a_case() {
        let mut names = VariantNames(&[]);
        let _ = <Op as serde::Deserialize>::deserialize(&mut names);
        assert!(!names.0.is_empty(), "the variant list was not captured");

        let used: std::collections::BTreeSet<String> = cases()
            .iter()
            .map(|c| {
                serde_json::to_value(c.op)
                    .expect("an op serializes")
                    .as_str()
                    .expect("an op serializes as its name")
                    .to_owned()
            })
            .collect();
        let missing: Vec<&&str> = names.0.iter().filter(|n| !used.contains(**n)).collect();
        assert!(
            missing.is_empty(),
            "ops with no case in `cases()`: {missing:?}"
        );
    }

    /// The comparator's own contract, since every other assertion in the suite
    /// is made through it. A comparator that returned "no differences" for
    /// everything would make the whole suite a no-op, so each rule is shown
    /// failing on purpose.
    #[test]
    fn the_comparator_rejects_what_it_should() {
        let tol = Tolerance::default();
        let base = json!({"a": 1, "b": 2.0, "c": "x", "d": [1, 2], "e": null});
        assert!(compare(&base, &base.clone(), tol).is_empty());

        // A renamed field is a missing key and an unexpected one.
        let renamed = json!({"a": 1, "bb": 2.0, "c": "x", "d": [1, 2], "e": null});
        assert_eq!(compare(&base, &renamed, tol).len(), 2);

        // An integer off by one is never within tolerance.
        assert_eq!(
            compare(&json!({"a": 1}), &json!({"a": 2}), tol).len(),
            1,
            "an integer count must compare exactly"
        );
        // Nor is an integer compared against a float of the same value: a host
        // that turned a count into a double changed the wire shape.
        assert_eq!(compare(&json!({"a": 1}), &json!({"a": 1.0}), tol).len(), 1);

        // A real-valued leaf inside the tolerance passes and outside it fails.
        assert!(compare(&json!({"b": 2.0}), &json!({"b": 2.0 + 1e-12}), tol).is_empty());
        assert_eq!(
            compare(&json!({"b": 2.0}), &json!({"b": 2.001}), tol).len(),
            1
        );

        // A string is never approximately equal, and neither is a null.
        assert_eq!(compare(&json!("x"), &json!("y"), tol).len(), 1);
        assert_eq!(compare(&json!(null), &json!(0), tol).len(), 1);

        // A shorter array is a length difference, reported once rather than
        // once per element.
        assert_eq!(compare(&json!([1, 2]), &json!([1]), tol).len(), 1);
    }

    /// Every host picks the same slots out of a buffer, and picks none out of
    /// an empty one.
    #[test]
    fn sample_indices_are_derived_from_the_length_alone() {
        assert!(sample_indices(0).is_empty());
        assert_eq!(sample_indices(1), vec![0]);
        assert_eq!(sample_indices(2), vec![0, 1]);
        assert_eq!(sample_indices(8), vec![0, 2, 4, 6, 7]);
        let big = sample_indices(1_000);
        assert_eq!(big, vec![0, 250, 500, 750, 999]);
    }

    /// The case list must have no duplicate ids: expectations are keyed by id,
    /// so a duplicate would silently drop a case.
    #[test]
    fn every_case_id_is_unique() {
        let mut ids: Vec<String> = cases().into_iter().map(|c| c.id).collect();
        let total = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), total, "duplicate conformance case ids");
    }

    /// The recorded cases of one op.
    fn recorded_of(suite: &Suite, op: Op) -> Vec<&RecordedCase> {
        suite.cases.iter().filter(|r| r.case.op == op).collect()
    }

    /// Each recorded listing is its subject's recorded `message` with
    /// `pointsPerRow` gone from its grid and nothing else changed, so the two
    /// calls cannot drift (#811). `tests/conformance.rs` holds each listing to
    /// `Session`; this holds the two recordings to each other.
    #[test]
    fn every_listing_is_its_message() {
        let suite = suite().expect("the shipped suite parses");
        let listings = recorded_of(&suite, Op::MessageListing);
        assert_eq!(
            listings.len(),
            24,
            "a listing per GRIB subject, the band-limited spectral one, two derived forecasts \
             (#1850), two refusals, two turned HEALPix grids (#2103), and three HEALPix \
             grids whose placement is refused (#2119)"
        );
        let mut failures = Vec::new();
        let (mut against_message, mut reduced) = (0usize, 0usize);
        for listing in listings {
            // The suite's `message` case for the same subject, where it has
            // one: the listing is that, less the per-row counts.
            let message_id = listing.case.id.replace("/message_listing", "/message");
            let Some(message) = suite.cases.iter().find(|r| r.case.id == message_id) else {
                continue;
            };
            against_message += 1;
            let mut want = message.expect.clone();
            if let Some(grid) = want.get_mut("grid").and_then(Value::as_object_mut)
                && grid
                    .remove("pointsPerRow")
                    .is_some_and(|rows| rows.is_array())
            {
                reduced += 1;
            }
            for line in compare(&want, &listing.expect, suite.tolerance) {
                failures.push(format!("{} against {message_id}: {line}", listing.case.id));
            }
        }
        assert!(
            failures.is_empty(),
            "{} listing disagreement(s):\n{}",
            failures.len(),
            failures.join("\n")
        );
        assert_eq!(
            against_message,
            // The band-limited spectral one, the two turned HEALPix grids, and
            // the three whose placement is refused (#2119).
            SUBJECTS.len() + SUBJECTS_G1.len() + SUBJECTS_ATTACHED.len() + 6,
            "listings held to a recorded message"
        );
        assert_eq!(
            reduced, 1,
            "the reduced Gaussian subject's rows were dropped"
        );
    }

    /// The vector mismatch recordings say a level, a time, a run, a member and
    /// a derived forecast apart where the fixtures hold them, in GRIB1 too
    /// (#1793), and refuse the indices past the end (#1140, #1794).
    #[test]
    fn the_vector_mismatch_recordings_say_what_differs() {
        let suite = suite().expect("the shipped suite parses");
        let mismatches = recorded_of(&suite, Op::VectorMismatch);
        assert_eq!(
            mismatches.len(),
            41,
            "every v of the two built files, one pair the other way round, the pairs with their \
             own u, two GRIB2 and three GRIB1 member pairs, seven derived-forecast pairs, the \
             NetCDF variables, and four refusals"
        );
        let (mut levels, mut times, mut runs, mut members, mut derived, mut refusals) =
            (0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
        for RecordedCase { expect, .. } in mismatches {
            levels += usize::from(expect["level"].is_array());
            times += usize::from(expect["time"].is_array());
            runs += usize::from(expect["run"].is_array());
            members += usize::from(expect["ensemble"].is_array());
            derived += usize::from(expect["derivedForecast"].is_array());
            refusals += usize::from(expect.get("error").is_some());
        }
        assert_eq!(
            (levels, times, runs, members, derived, refusals),
            (12, 7, 1, 4, 3, 4),
            "levels apart, times apart, runs apart, members apart, derived forecasts apart, \
             refusals"
        );
    }

    /// The first line on which a committed recording differs from the text the
    /// recorder writes, or `None` when the two are the same.
    ///
    /// Parsing alone cannot tell: [`Args`] ignores a key it does not know and
    /// defaults one it misses, so a file holding a renamed argument parses to
    /// the cases the code names (#2346). Line endings are not compared, for a
    /// checkout that rewrites them.
    fn first_difference(committed: &str, written: &str) -> Option<String> {
        let committed = committed.replace("\r\n", "\n");
        if committed == written {
            return None;
        }
        let at = committed
            .split('\n')
            .zip(written.split('\n'))
            .take_while(|(a, b)| a == b)
            .count();
        let line = |text: &str| {
            text.split('\n')
                .nth(at)
                .unwrap_or("<end of file>")
                .to_string()
        };
        Some(format!(
            "line {}: committed `{}`, the recorder writes `{}`",
            at + 1,
            line(&committed),
            line(written)
        ))
    }

    /// `text` as the recorder would write it: the tolerance, the error codes
    /// and every case as the code names them, around the observations `text`
    /// holds. The observations are compared to a tolerance by
    /// `tests/conformance.rs`, so their digits are kept.
    fn suite_as_written(text: &str) -> String {
        let held: Suite = serde_json::from_str(text).expect("the recording parses");
        let named = cases();
        assert_eq!(held.cases.len(), named.len(), "re-record the suite");
        let written = Suite {
            tolerance: Tolerance::default(),
            error_codes: error_codes(),
            cases: named
                .into_iter()
                .zip(held.cases)
                .map(|(case, r)| RecordedCase {
                    case,
                    expect: r.expect,
                })
                .collect(),
        };
        to_pretty_json(&written).expect("the suite serializes")
    }

    #[test]
    fn the_suite_file_is_what_the_recorder_writes() {
        if let Some(line) = first_difference(SUITE_JSON, &suite_as_written(SUITE_JSON)) {
            panic!(
                "conformance/suite.json: {line}\nre-record with FIELDGLASS_UPDATE_CONFORMANCE=1"
            );
        }
    }

    /// A key the recorder does not write, a key it writes left out, and a
    /// case's keys spelled another way each parse, and each is a difference.
    #[test]
    fn a_suite_file_that_only_parses_alike_is_a_difference() {
        let written = suite_as_written(SUITE_JSON);
        for (from, to) in [
            ("\"selection\": null", "\"sliceIndices\": null"),
            ("\"selection\": null,", ""),
            ("\"index\": 0,", "\"index\":0,"),
        ] {
            let stale = written.replacen(from, to, 1);
            assert_ne!(stale, written, "nothing to replace: {from}");
            assert!(
                first_difference(&stale, &suite_as_written(&stale)).is_some(),
                "{from} -> {to} passed"
            );
        }
        let crlf = written.replace('\n', "\r\n");
        assert_eq!(first_difference(&crlf, &written), None);
    }

    /// The combined probe, `Session::probe_combined` (#815), as cases kept
    /// beside the suite rather than in [`Op`]. They stay there until a
    /// follow-up moves them, because their arguments need a design choice: a
    /// case carries a second message and a second fixture, which [`Case`] and
    /// [`Args`] have no field for, and `fieldglass-napi`'s host does not
    /// replay them.
    ///
    /// The cases are recorded in `conformance/probe_combined.json`, in a suite
    /// case's shape plus two keys a suite case does not have: `indexB`, the
    /// second message, and `appended`, a second fixture whose bytes follow the
    /// first's. Every GRIB fixture in the corpus holds one message (see
    /// [`Args::combine_op`]), so a pair of different messages is two files
    /// opened as one, which is what a host sees when a file holds both. They
    /// run from here and from the browser module's runner,
    /// `crates/fieldglass-wasm/tests/node/conformance.mjs`. `fieldglass-napi`'s
    /// host does not run them: its combined probe reads a pixel, as for
    /// [`Op::ProbeMessage`], and its characterization golden pins it. Nothing
    /// here is public.
    ///
    /// Recorded by the same `FIELDGLASS_UPDATE_CONFORMANCE=1` run as the suite,
    /// with the command the module docs give.
    mod probe_combined {
        use crate::combine::CombineOp;
        use crate::conformance::tests::first_difference;
        use crate::conformance::*;
        use crate::test_fixtures::{outside_workspace, sibling};

        /// Where the cases are recorded, from this crate's directory.
        const PATH: &str = "conformance/probe_combined.json";
        /// The recording as this build carries it.
        const RECORDED: &str = include_str!("../conformance/probe_combined.json");
        /// Set to re-record rather than compare, as for the suite.
        const UPDATE_ENV: &str = "FIELDGLASS_UPDATE_CONFORMANCE";
        /// How many cases the file holds, so a run over fewer fails.
        const COUNT: usize = 14;

        /// The one operation these cases run, named as `Op` would name it.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        enum CombinedOp {
            /// `Session::probe_combined` of `Args::index` with `indexB` under
            /// `Args::combine_op`, at `Args::lat` and `Args::lon`.
            ProbeCombined,
        }

        /// One case, in [`Case`]'s shape with the op above and two more keys.
        #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct CombinedCase {
            id: String,
            fixture: String,
            /// A second fixture, relative to `crates/`, whose bytes are opened
            /// after `fixture`'s in one session.
            appended: Option<String>,
            op: CombinedOp,
            /// The second message, B to `Args::index`'s A.
            index_b: u32,
            args: Args,
        }

        /// A case and what it produced, in [`RecordedCase`]'s shape.
        #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct CombinedRecorded {
            #[serde(flatten)]
            case: CombinedCase,
            expect: Value,
        }

        /// The file: the cases alone. The tolerance is the suite's.
        #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct CombinedFile {
            cases: Vec<CombinedRecorded>,
        }

        /// T383 combined with itself under every op, at the synthesis-grid
        /// node the suite's `spectral_truncated` cases probe, and at the
        /// south-west node; the GRIB1 edition once. Then T63 against T383 both
        /// ways round, where one operand's full sum meets the other's own
        /// value, and T63 with itself, where nothing is band-limited. Then
        /// off the grid and the three refusals.
        fn combined_cases() -> Vec<CombinedCase> {
            let t383 = format!("{G2}spectral_simple_t383.grib2");
            let t63 = format!("{G2}spectral_simple_t63.grib2");
            let case = |id: &str,
                        fixture: &str,
                        appended: Option<&str>,
                        (index, index_b): (u32, u32),
                        op: CombineOp,
                        (lat, lon): (f64, f64)| CombinedCase {
                id: id.to_string(),
                fixture: fixture.to_string(),
                appended: appended.map(str::to_string),
                op: CombinedOp::ProbeCombined,
                index_b,
                args: Args {
                    index,
                    lat: Some(lat),
                    lon: Some(lon),
                    combine_op: Some(op),
                    ..Args::default()
                },
            };
            let node = (45.5, 120.0);
            let mut out: Vec<CombinedCase> = CombineOp::ALL
                .iter()
                .map(|&op| {
                    case(
                        &format!("spectral_truncated/probe_combined/{}", op.as_str()),
                        &t383,
                        None,
                        (0, 0),
                        op,
                        node,
                    )
                })
                .collect();
            let minus = CombineOp::Difference;
            out.extend([
                // Not symmetric under a swap of the point's axes, as for the
                // suite's `full_detail_south_west`.
                case(
                    "spectral_truncated/probe_combined/south_west",
                    &t383,
                    None,
                    (0, 0),
                    CombineOp::Sum,
                    (-30.0, -0.5),
                ),
                case(
                    "spectral_truncated_grib1/probe_combined/a_plus_b",
                    &format!("{G1}spectral_simple_t383.grib1"),
                    None,
                    (0, 0),
                    CombineOp::Sum,
                    node,
                ),
                case(
                    "spectral_t63_t383/probe_combined/a_minus_b",
                    &t63,
                    Some(&t383),
                    (0, 1),
                    minus,
                    node,
                ),
                case(
                    "spectral_t383_t63/probe_combined/a_minus_b",
                    &t63,
                    Some(&t383),
                    (1, 0),
                    minus,
                    node,
                ),
                case(
                    "spectral/probe_combined/a_minus_b",
                    &t63,
                    None,
                    (0, 0),
                    minus,
                    node,
                ),
                // Latitude 120 is off every grid: `null`, not a refusal.
                case(
                    "spectral_truncated/probe_combined/off_grid",
                    &t383,
                    None,
                    (0, 0),
                    minus,
                    (120.0, 45.5),
                ),
                case(
                    "spectral_truncated/probe_combined/no_such_message",
                    &t383,
                    None,
                    (0, 1),
                    minus,
                    node,
                ),
                // A spectral field and a 16 × 31 lat/lon grid do not align.
                case(
                    "spectral_truncated/probe_combined/unaligned",
                    &t383,
                    Some(&format!("{G2}regular_latlon_surface.grib2")),
                    (0, 1),
                    minus,
                    node,
                ),
                case(
                    "ersst/probe_combined/wrong_addressing",
                    &format!("{NC}ersst_v5_187001_cdf1.nc"),
                    None,
                    (0, 0),
                    minus,
                    node,
                ),
            ]);
            out
        }

        /// The bytes a case opens: its fixture, then the appended one.
        fn bytes(case: &CombinedCase) -> Vec<u8> {
            let mut bytes = sibling(&format!("../{}", case.fixture));
            if let Some(more) = &case.appended {
                bytes.extend(sibling(&format!("../{more}")));
            }
            bytes
        }

        /// What `Session` answers for one case, a refusal included, as
        /// [`observe`] answers for a suite case: the `MessageProbe` whole, or
        /// `null` off the grid.
        fn observe_combined(case: &CombinedCase) -> Value {
            let run = || -> Result<Value, Error> {
                let session = Session::open(bytes(case))?;
                let op = case.args.combine_op.ok_or_else(|| {
                    Error::invalid_option("a probe_combined case states its op".to_string())
                })?;
                Ok(value_of(&session.probe_combined(
                    case.args.index,
                    case.index_b,
                    op,
                    case.args.lat.unwrap_or(0.0),
                    case.args.lon.unwrap_or(0.0),
                )?))
            };
            run().unwrap_or_else(|e| error_value(&e))
        }

        fn parse(text: &str) -> CombinedFile {
            serde_json::from_str(text).unwrap_or_else(|e| {
                panic!("{PATH} does not parse: {e}\nre-record with {UPDATE_ENV}=1")
            })
        }

        /// The file's text, as the recording run writes it.
        fn to_json(file: &CombinedFile) -> String {
            let mut json = serde_json::to_string_pretty(file).expect("the file serializes");
            json.push('\n');
            json
        }

        /// `text` with each case as the code names it, around the observation
        /// `text` holds, as [`suite_as_written`] does for the suite.
        fn as_written(text: &str) -> String {
            let held = parse(text);
            let named = combined_cases();
            assert_eq!(held.cases.len(), named.len(), "re-record {PATH}");
            to_json(&CombinedFile {
                cases: named
                    .into_iter()
                    .zip(held.cases)
                    .map(|(case, r)| CombinedRecorded {
                        case,
                        expect: r.expect,
                    })
                    .collect(),
            })
        }

        /// The check the suite file's own has, on this file.
        #[test]
        fn the_combined_probe_file_is_what_the_recorder_writes() {
            if let Some(line) = first_difference(RECORDED, &as_written(RECORDED)) {
                panic!("{PATH}: {line}\nre-record with {UPDATE_ENV}=1");
            }
            let written = as_written(RECORDED);
            let stale = written.replacen("\"selection\": null", "\"sliceIndices\": null", 1);
            assert_ne!(stale, written);
            assert!(first_difference(&stale, &as_written(&stale)).is_some());
        }

        /// Moves every real leaf by a thousand times the tolerance.
        fn perturb(v: &mut Value, tol: Tolerance) -> bool {
            match v {
                Value::Number(n) if n.is_f64() => {
                    let x = n.as_f64().expect("an f64 leaf");
                    *v = json!(x + 1000.0 * (tol.absolute + tol.relative * x.abs()));
                    true
                }
                Value::Array(a) => a.iter_mut().fold(false, |m, e| perturb(e, tol) | m),
                Value::Object(o) => o.values_mut().fold(false, |m, e| perturb(e, tol) | m),
                _ => false,
            }
        }

        /// The recording holds exactly the cases [`combined_cases`] names,
        /// each observation still matches it with the suite's tolerance, and a
        /// recording moved by a thousand times the tolerance would not.
        ///
        /// One test rather than two, because each case decodes and combines
        /// two spectral fields and the second test would decode them again.
        #[test]
        fn every_combined_probe_case_matches_its_recording() {
            if outside_workspace() {
                return;
            }
            if std::env::var_os(UPDATE_ENV).is_some() {
                let file = CombinedFile {
                    cases: combined_cases()
                        .into_iter()
                        .map(|case| CombinedRecorded {
                            expect: observe_combined(&case),
                            case,
                        })
                        .collect(),
                };
                std::fs::write(PATH, to_json(&file)).expect("the recording is writable");
                panic!(
                    "{PATH} rewritten from this run ({} cases). \
                     Unset {UPDATE_ENV} and verify it with \
                     `cargo test -p fieldglass --features conformance`, with no test name filter.",
                    file.cases.len()
                );
            }

            let file = parse(RECORDED);
            let held: Vec<CombinedCase> = file.cases.iter().map(|r| r.case.clone()).collect();
            assert_eq!(
                held,
                combined_cases(),
                "{PATH} does not hold the cases the code names; re-record with {UPDATE_ENV}=1"
            );
            assert_eq!(held.len(), COUNT);

            let tolerance = suite().expect("the shipped suite parses").tolerance;
            let mut failures = Vec::new();
            let mut full_details = 0usize;
            for CombinedRecorded { case, expect } in &file.cases {
                let observed = observe_combined(case);
                for line in compare(expect, &observed, tolerance) {
                    failures.push(format!("{}: {line}", case.id));
                }
                let mut moved = expect.clone();
                if perturb(&mut moved, tolerance) {
                    assert!(
                        !compare(&moved, &observed, tolerance).is_empty(),
                        "{}: a moved recording still agrees",
                        case.id
                    );
                }
                if !expect["fullDetail"].is_null() && expect.get("fullDetail").is_some() {
                    full_details += 1;
                }
            }
            assert!(
                failures.is_empty(),
                "{} combined probe case disagreement(s):\n{}",
                failures.len(),
                failures.join("\n")
            );
            // Every T383 case that lands on the grid reads a second value:
            // the five ops, the south-west node, GRIB1, and both mixed pairs.
            assert_eq!(full_details, 9, "cases recording a full-detail value");
        }
    }
}
