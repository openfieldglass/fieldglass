#![forbid(unsafe_code)]
//! `fieldglass-wasm` — a synchronous browser façade over the Fieldglass
//! decoders (#460).
//!
//! Four things live here and nothing else (ADR-0006): the `Uint8Array` /
//! `Float32Array` handoff, the error mapping, method forwarding, and the GLSL
//! snippet a GPU host pastes into its own shader. Every decision about what a
//! field *is* was made in `fieldglass`.
//!
//! With the `fetchplan` feature the fetch planner is forwarded the same way
//! (#1081): `parseWgrib2Idx` and `parseEcmwfIndex` read a sidecar into a
//! `MessageManifest`, whose `select` turns a query into plan items, and
//! `httpRangeHeader` and `verifyEnvelope` are the two steps either side of the
//! Worker's `fetch`. `candidates` says which runs of a source should have
//! posted by now. The feature is off by default: the package's default entry
//! leaves it out, and its `@fieldglass/wasm/full` entry is built with it and
//! `zarr` (#1158, see `Cargo.toml`).
//!
//! With the `zarr` feature, `openStore` opens a Zarr store from the objects a
//! page fetched, and a handle over one says which objects a view needs:
//! `coordinateChunks` for the coordinate arrays, then `planWindow` for the
//! chunks a lat/lon box and a time step touch, which `decodeWindow` decodes
//! from (#1083). Off by default too, and in the `full` entry beside the planner.
//!
//! # The memory contract
//!
//! Linear memory never shrinks, and an animation holds many fields at once, so
//! **the façade keeps no decode cache**. `Handle.decode` hands a `FieldHandle`
//! to JS and JS owns it; `warp`, `render`, `probe`, and `contours` take it back
//! by reference. `Handle.decodeDisplay` hands over a `DisplayFieldHandle`
//! the same way. Call `field.close()` (or `free()`) when you are done with one,
//! or hold it with `using` — a dropped JS reference does not release the wasm
//! allocation until the host's `FinalizationRegistry` runs, if it runs at all.
//!
//! Every accessor that returns a typed array **copies** out of linear memory,
//! because a view into it dangles the moment wasm grows the heap. A host that
//! wants to reuse a buffer copies into its own once and keeps that.
//!
//! # Values first, pixels second
//!
//! `Handle.render` is a CPU fallback. The intended path is
//! `Handle.palette` plus `glsl_snippet`: color is decided once, in Rust,
//! and exported as a 256-entry lookup table, so restyling never re-decodes and
//! the CPU painter stays the oracle the shader is checked against rather than a
//! second color implementation.
//!
//! # Absent values are `null`
//!
//! Every object this façade returns carries all of its keys, and a field with
//! nothing to report is `null` — never missing and never `undefined` (#574,
//! decided 2026-09-29, the same wire form the VS Code addon hands over). The
//! declarations for those objects are generated from the API's JSON schema into
//! `src/api.generated.d.ts` and embedded in this package's `.d.ts`, so a
//! `MessageInfo` field reads `T | null` there and a `=== null` guard is the
//! right one.
//!
//! # Panics
//!
//! Built with `panic = "abort"`: a decoder panic kills the Worker. The fuzz
//! targets make that rare; treat the Worker as disposable and restart it.

use fieldglass::{
    ContourOptions, DecodeOptions, DisplayDecodeOptions, DisplayField, Field, Isoline, LineRequest,
    LonLatIsoline, MessageFilter, PaletteOptions, PaletteSubject, Session, SliceRequest, Stats,
    WarpOptions,
};
use serde::Serialize;
use std::cell::{Ref, RefCell};
use std::rc::Rc;
use wasm_bindgen::prelude::*;

use held::Held;

mod array_args;
mod async_calls;
mod held;

pub use async_calls::validate_grib2_async;

#[cfg(feature = "fetchplan")]
mod fetchplan;

#[cfg(feature = "fetchplan")]
pub use fetchplan::{
    MessageManifest, candidates, http_range_header, parse_ecmwf_index, parse_wgrib2_idx,
    validate_source, verify_envelope, verify_message,
};

#[cfg(feature = "zarr")]
mod zarr;

#[cfg(feature = "zarr")]
pub use zarr::open_store;

#[cfg(feature = "bufr")]
mod bufr;

/// The API's wire types as TypeScript, generated from
/// `crates/fieldglass/schema/api.schema.json` by `tools/gen_api_declarations.py`
/// and checked against it in CI. wasm-bindgen copies this into the package's
/// `.d.ts`, which is what lets the methods below name `MessageInfo` rather than
/// `any`.
///
/// Every build embeds this file, and `RENDERED_RASTER` below. The planner's,
/// Zarr's and BUFR's types are in the feature-gated sections after that,
/// which only a build with that feature embeds, so the default package's
/// `.d.ts` declares nothing it does not contain (#1158).
#[wasm_bindgen(typescript_custom_section)]
const API_DECLARATIONS: &str = include_str!("api.generated.d.ts");

/// What `render` and `renderDisplay` return (#1156): the API's `Raster`, with
/// the bytes as a `Uint8Array`. Written here rather than generated, because
/// the schema's `rgba` is the JSON array the wire spells it as.
#[wasm_bindgen(typescript_custom_section)]
const RENDERED_RASTER: &str = r#"
/** A painted raster: `Raster` with `rgba` as a `Uint8Array`. */
export interface RenderedRaster {
  /** Non-premultiplied RGBA, `width * height * 4` bytes, row-major from the top-left. */
  rgba: Uint8Array;
  /** Raster columns: the field's `ni`. */
  width: number;
  /** Raster rows: the field's `nj`. */
  height: number;
  /** The range the cells were colored over, and how many fell outside it. */
  range: ColorRange;
}
"#;

/// The fetch planner's wire types (`PlanItem`, `Query`, `SourceSpec` and the
/// rest), split out of `api.generated.d.ts` by the same generator.
#[cfg(feature = "fetchplan")]
#[wasm_bindgen(typescript_custom_section)]
const FETCHPLAN_DECLARATIONS: &str = include_str!("api.fetchplan.generated.d.ts");

/// The Zarr window planner's wire types (`WindowRequest`, `WindowPlan`,
/// `ChunkRef`), split out the same way.
#[cfg(feature = "zarr")]
#[wasm_bindgen(typescript_custom_section)]
const ZARR_DECLARATIONS: &str = include_str!("api.zarr.generated.d.ts");

/// BUFR's report and point types (`ReportMessage`, `Report`, `PointFeatures`
/// and the rest), split out the same way (#1997).
#[cfg(feature = "bufr")]
#[wasm_bindgen(typescript_custom_section)]
const BUFR_DECLARATIONS: &str = include_str!("api.bufr.generated.d.ts");

/// The shader snippet a GPU host pastes into its own fragment program.
///
/// One string, exported rather than described, so an app composes it and never
/// rewrites it. It lives in `fieldglass::shader` beside the function that
/// prepares the texture it reads, because the two only make sense together.
#[wasm_bindgen(js_name = glslSnippet)]
pub fn glsl_snippet() -> String {
    fieldglass::GLSL.to_string()
}

/// Map an API error onto a JS `Error` carrying the stable `code` as a property,
/// so a host branches on `e.code` and shows `e.message`.
///
/// A refused color range also carries `rangeRefusal`, the API's
/// `RangeRefusal` (which end, the value given, the field's own range, and a
/// stable reason), so a page can point at the control that is wrong (#1155).
/// It is `null` on every other error.
///
/// The error is named `FieldglassError` and carries every other field of the
/// API error's wire form too (#1072): `location` (message, section, byte
/// offset, template and variable, each `null` when unknown), `keys` for
/// `not_fetched`, `detail` and the rest; `help`, what a caller can do, or
/// `null`; and `cause`, an `Error` holding the reader's error behind it when
/// there is one. The Node addon throws the same shape.
///
/// A `wrong_addressing` error names the calls by this module's names
/// (`fieldglass::Error::in_javascript`), in its `called`, `instead` and
/// `message` (#2144).
fn throw(e: fieldglass::Error) -> JsValue {
    let e = e.in_javascript();
    let err = js_sys::Error::new(&e.message());
    err.set_name("FieldglassError");
    let set = |key: &str, value: &JsValue| {
        // A failed property set would mean a frozen `Error.prototype`; the
        // message is still correct without it, so it is not worth failing the
        // call.
        let _ = js_sys::Reflect::set(&err, &JsValue::from_str(key), value);
    };
    // The wire form's fields, `code` among them, as the generated declaration
    // names them.
    if let Ok(fields) = to_js(&e)
        && let Ok(keys) = js_sys::Reflect::own_keys(&fields)
    {
        for key in keys.iter() {
            if let Ok(value) = js_sys::Reflect::get(&fields, &key) {
                let _ = js_sys::Reflect::set(&err, &key, &value);
            }
        }
    }
    set("code", &JsValue::from_str(e.code()));
    let refusal = e
        .range_refusal()
        .and_then(|r| to_js(r).ok())
        .unwrap_or(JsValue::NULL);
    set("rangeRefusal", &refusal);
    set("help", &nullable_text(e.help().as_deref()));
    if let Some(source) = std::error::Error::source(&e) {
        set("cause", &js_sys::Error::new(&source.to_string()).into());
    }
    err.into()
}

/// How every returned object is serialized: a Rust `None` becomes `null`, with
/// its key kept.
///
/// serde-wasm-bindgen's default writes `undefined` instead, which is a third
/// spelling beside napi's and the recorded suite's, and the one a strict
/// `=== null` guard lets through (#288, #574).
const WIRE: serde_wasm_bindgen::Serializer =
    serde_wasm_bindgen::Serializer::new().serialize_missing_as_null(true);

/// A string the API may not have, as JavaScript reads it: the text, or `null`.
///
/// Not `Option<String>` as a return type, which `wasm-bindgen` crosses as
/// `undefined` — the #288 shape the wire contract rules out (#574).
fn nullable_text(text: Option<&str>) -> JsValue {
    text.map_or(JsValue::NULL, JsValue::from_str)
}

fn to_js<T: Serialize>(value: &T) -> Result<JsValue, JsValue> {
    value
        .serialize(&WIRE)
        .map_err(|e| js_sys::Error::new(&e.to_string()).into())
}

/// Why a caller's argument could not be read (#2280).
pub(crate) enum ReadError {
    /// The argument is refused: the error a synchronous call throws and an
    /// `*Async` twin rejects with.
    Refused(JsValue),
    /// The caller's own getter or proxy threw this while the argument was
    /// read. Thrown to the caller unchanged, by a twin too.
    Thrown(JsValue),
}

impl From<JsValue> for ReadError {
    fn from(e: JsValue) -> Self {
        Self::Refused(e)
    }
}

impl From<ReadError> for JsValue {
    fn from(e: ReadError) -> Self {
        match e {
            ReadError::Refused(e) | ReadError::Thrown(e) => e,
        }
    }
}

/// Run `read`, which reads a caller's JavaScript objects, so that an
/// exception their own getter or proxy throws comes back as
/// [`ReadError::Thrown`] (#2280).
///
/// Unguarded, such an exception unwinds through every wasm frame up to the
/// exported method, skipping its epilogue, so the borrow wasm-bindgen took of
/// the handle (`&self`) or of a field handed in is never released, and a later
/// `free()` on it throws. Here `read` runs as a JavaScript function called
/// through a `catch` import: the exception unwinds only `read`'s own frames,
/// and the method returns it as an ordinary `Err`, releasing the borrow on
/// the way out. An error `read` returns is a refusal.
///
/// Inside `read`, a `catch` import whose error may be the caller's exception
/// rethrows it (`wasm_bindgen::throw_val`) rather than returning it.
pub(crate) fn guarded<T: 'static>(
    read: impl FnOnce() -> Result<T, JsValue> + 'static,
) -> Result<T, ReadError> {
    let slot = Rc::new(RefCell::new(None));
    let sink = Rc::clone(&slot);
    let run = Closure::once(move || {
        let answer = read();
        *sink.borrow_mut() = Some(answer);
    });
    run.as_ref()
        .unchecked_ref::<js_sys::Function>()
        .call0(&JsValue::UNDEFINED)
        .map_err(ReadError::Thrown)?;
    // `call0` returned normally, so `read` ran to its end and filled the slot.
    let answer = slot.borrow_mut().take();
    answer
        .unwrap_or_else(|| Err(js_sys::Error::new("an argument was not read").into()))
        .map_err(ReadError::Refused)
}

#[wasm_bindgen]
extern "C" {
    /// `Object.prototype.toString.call(value)`: `[object ArrayBuffer]`,
    /// `[object SharedArrayBuffer]`, `[object Object]` and so on. The name
    /// holds for a value from another realm, where `instanceof` does not, and
    /// the Node addon reads the same name (#1242).
    #[wasm_bindgen(catch, js_namespace = ["Object", "prototype", "toString"], js_name = call)]
    fn object_brand(value: &JsValue) -> Result<String, JsValue>;
}

/// Refuse an argument that is not a plain object, before serde reads it.
///
/// serde reads a struct from a JS array, field by field, so `["f64"]` would
/// decode at `auto` width and `select([])` would read as an empty query; the
/// Node addon refuses both, and so does this (#1210, #1221). A string or number
/// serde refuses itself, but in its own words. A typed array, a `DataView`, an
/// `ArrayBuffer` and a `SharedArrayBuffer` are refused too: serde reads each as
/// an empty object, so `new Uint8Array(1)` would be the defaults. The Node
/// addon refuses all four (#1239). Only the top level is checked: a value
/// inside a request is the request type's to refuse.
///
/// The two buffers are told by [`object_brand`], not by `instanceof`, which is
/// false for a buffer made in another realm (a `vm` context, an iframe) and
/// which no `SharedArrayBuffer` passes at all where the page is not
/// cross-origin isolated, since the global is absent there. `Array.isArray` and
/// `ArrayBuffer.isView` hold across realms already (#1242).
///
/// Called only inside [`guarded`]: an exception from the value's own
/// `Symbol.toStringTag` getter or proxy is rethrown, to reach the caller as
/// [`ReadError::Thrown`].
fn refuse_non_object(value: &JsValue, what: &str) -> Result<(), JsValue> {
    if !value.is_object()
        || js_sys::Array::is_array(value)
        || js_sys::ArrayBuffer::is_view(value)
        || matches!(
            object_brand(value)
                .unwrap_or_else(|e| wasm_bindgen::throw_val(e))
                .as_str(),
            "[object ArrayBuffer]" | "[object SharedArrayBuffer]"
        )
    {
        return Err(unreadable(what, &"it is not an object"));
    }
    Ok(())
}

/// Read an argument whose type refuses unknown keys, so that it does.
///
/// serde-wasm-bindgen reads a struct by asking the object for each field the
/// struct names, so a key it does not name is never looked at and
/// `deny_unknown_fields` cannot fire: `{ levelTxt: "2 mb" }` would read as an
/// empty query and select every record. Reading the object into a JSON value
/// first enumerates every key it has, and the type's own rule then applies.
///
/// Shared by the planner's arguments and the Zarr window's (#1081, #1083).
#[cfg(any(feature = "fetchplan", feature = "zarr", feature = "bufr"))]
fn strict<T: serde::de::DeserializeOwned + 'static>(
    value: JsValue,
    what: &'static str,
) -> Result<T, ReadError> {
    guarded(move || {
        refuse_non_object(&value, what)?;
        let json: serde_json::Value =
            serde_wasm_bindgen::from_value(value).map_err(|e| unreadable(what, &e))?;
        serde_json::from_value(json).map_err(|e| unreadable(what, &e))
    })
}

/// Read a slice or line request (#1073), refusing a key it does not take.
///
/// The refusal [`strict`] makes, reached another way, because the default
/// entry links no `serde_json`. So JavaScript lists the object's own keys,
/// each is checked against the ones the request reads, and
/// serde-wasm-bindgen then reads the object and refuses one missing a field.
/// The 0.6 `sliceIndices` is refused here, naming the `selection` that
/// replaced it (#1075).
fn request<T: serde::de::DeserializeOwned + Fields + 'static>(
    value: JsValue,
    what: &'static str,
) -> Result<T, ReadError> {
    guarded(move || {
        refuse_non_object(&value, what)?;
        let object: &js_sys::Object = value.unchecked_ref();
        let keys = js_sys::Object::keys(object);
        for key in keys.iter() {
            let key = key.as_string().unwrap_or_default();
            if !T::FIELDS.contains(&key.as_str()) {
                return Err(throw(fieldglass::Error::unknown_option(&key, T::FIELDS)));
            }
        }
        serde_wasm_bindgen::from_value(value).map_err(|e| unreadable(what, &e))
    })
}

/// The keys a request object may hold, for [`request`]. Spelt as the wire
/// spells them: a key missing here would refuse every request that names it,
/// which `tests/node/netcdf.mjs` and the conformance runner would both see.
trait Fields {
    /// Every key the type reads.
    const FIELDS: &'static [&'static str];
}

impl Fields for SliceRequest {
    const FIELDS: &'static [&'static str] = &["variable", "yDim", "xDim", "selection"];
}

impl Fields for LineRequest {
    const FIELDS: &'static [&'static str] = &["variable", "alongDim", "selection"];
}

/// Checked, not left to serde, because the key `resampling` replaced (#1075),
/// `bilinear`, would otherwise be read as nothing and warp bilinear whatever
/// it said.
impl Fields for WarpOptions {
    const FIELDS: &'static [&'static str] = &["resampling", "bounds", "width", "height"];
}

impl Fields for PaletteOptions {
    const FIELDS: &'static [&'static str] = &[
        "colormap",
        "colormapTable",
        "reversed",
        "min",
        "max",
        "center",
        "scale",
    ];
}

impl Fields for PaletteSubject {
    const FIELDS: &'static [&'static str] = &[
        "units",
        "standardName",
        "parameter",
        "longName",
        "validRange",
        "fingerprint",
        "cellMethods",
        "combineOp",
    ];
}

impl Fields for ContourOptions {
    const FIELDS: &'static [&'static str] = &["min", "max", "center", "scale"];
}

/// Checked, not left to serde, because a misspelt `dType` would otherwise be
/// read as nothing and decode at the source's own width (#1075).
impl Fields for DecodeOptions {
    const FIELDS: &'static [&'static str] = &["dtype"];
}

impl Fields for DisplayDecodeOptions {
    const FIELDS: &'static [&'static str] = &["reduction", "dtype"];
}

/// Read an options object, `undefined` and `null` being the defaults,
/// refusing a key the type does not take by [`request`]'s check.
fn strict_options<T: serde::de::DeserializeOwned + Default + Fields + 'static>(
    value: JsValue,
) -> Result<T, ReadError> {
    if value.is_undefined() || value.is_null() {
        return Ok(T::default());
    }
    request(value, "options object")
}

/// The `orientation` argument of `render` and `renderDisplay`: a name, or
/// nothing for north up. The `flipY` boolean it replaced (#1075) is refused
/// by name rather than read as a string, so a page not yet moved over hears
/// why.
fn read_orientation(value: &JsValue) -> Result<fieldglass::Orientation, JsValue> {
    if value.is_undefined() || value.is_null() {
        return Ok(fieldglass::Orientation::default());
    }
    let Some(name) = value.as_string() else {
        return Err(throw(fieldglass::Error::invalid_option(
            "the orientation is \"north_up\" or \"flipped\"; the flipY boolean it \
             replaced is not read",
        )));
    };
    name.parse()
        .map_err(|e: fieldglass::UnknownName| throw(e.into()))
}

impl Fields for MessageFilter {
    const FIELDS: &'static [&'static str] = &["abbreviation", "typeOfLevel", "level", "step"];
}

/// An argument that did not read is the caller's to fix, so it is
/// `invalid_option`, with serde's own message naming the key.
fn unreadable(what: &str, e: &dyn std::fmt::Display) -> JsValue {
    // serde-wasm-bindgen's error prints as the JS `Error` it wraps, with
    // that `Error: ` in front; the refusal is already an error.
    let e = e.to_string();
    let e = e.strip_prefix("Error: ").unwrap_or(&e);
    throw(fieldglass::Error::invalid_option(format!(
        "could not read the {what}: {e}"
    )))
}

/// The refusal every call on a closed object gives (#1073).
fn closed(what: &str) -> JsValue {
    throw(fieldglass::Error::closed(what))
}

/// Every finding a GRIB2 file gives, read past each message the reader
/// refuses (ADR-0022, #2004): `fieldglass::validate_grib2`. For a file
/// `open` refuses at its first bad message. The read starts where `open`
/// starts (#2326). If `open` skips bytes before the first GRIB2 message as
/// a repair, the read starts at that message, and the `gts.message.start`
/// repair is the first finding, as in the opened file's `findings()`. If
/// `open` refuses the file because the bytes match no container, and they
/// hold an edition-2 `GRIB` after byte 0, the first finding is a `fatal`
/// `gts.message.start` refusal with that reason. Otherwise the read starts
/// at byte 0. A message refused at its
/// structure is stepped over to the next, and the finding says where reading
/// resumed; each field is decoded, and a field the reader refuses is a
/// `fatal` finding. The decodes have a budget, which a release may change:
/// today 64 points for each byte of `bytes`, and at least 67,108,864
/// (#2267). At the first field past it, a
/// `fieldglass.grib2.validation-budget` finding says decoding stopped there,
/// and no later field's values are decoded. A constant field counts only at
/// the work its checks do on bytes that are not its own. That finding is not `fatal`, and it means the validation is
/// incomplete: the result is clean only when it holds no `fatal` finding and
/// no `fieldglass.grib2.validation-budget` finding. Bytes that hold no edition-2
/// message give a finding for the bytes outside any message, and one for
/// each GRIB header of another edition there. The Node addon's `validateGrib2`, and
/// `validateGrib2Async` beside it.
#[wasm_bindgen(js_name = validateGrib2, unchecked_return_type = "Finding[]")]
pub fn validate_grib2(
    #[wasm_bindgen(unchecked_param_type = "Uint8Array")] bytes: JsValue,
) -> Result<JsValue, JsValue> {
    let bytes = array_args::byte_array(&bytes, "bytes")?;
    to_js(&fieldglass::validate_grib2(bytes).map_err(throw)?)
}

/// Every rule a finding can cite, by `id`, each once: its title and the
/// specification references it enforces (ADR-0022). Where a page looks up a
/// `Finding`'s `rule`. `fieldglass::rules`, and the Node addon's `rules()`.
#[wasm_bindgen(unchecked_return_type = "Rule[]")]
pub fn rules() -> Result<JsValue, JsValue> {
    to_js(&fieldglass::rules())
}

/// Every field-combine operation, in menu order: `[{ value, label }, …]`.
///
/// What a Compare picker is built from. The list is
/// `fieldglass::combine_ops`'s, so this host and the VS Code one offer the
/// same operations under the same tags (#342) — and `value` is exactly what
/// `Handle.combine` takes back.
#[wasm_bindgen(js_name = combineOps, unchecked_return_type = "CombineOpInfo[]")]
pub fn combine_ops() -> Result<JsValue, JsValue> {
    to_js(&fieldglass::combine_ops())
}

/// The palette a field is drawn with when the user has chosen none, or `null`
/// when it has none of its own (#1972): a difference (`combineOp` `a_minus_b`
/// or `b_minus_a`) gets the diverging `balance` centered on 0, and a
/// direction (degree `units`, and a `standardName`, a `longName` when there
/// is no standard name, or a GRIB `parameter` name with the word "direction",
/// and not a statistic such as a spread by its `fingerprint` or its
/// `cellMethods`) the cyclic `phase` over 0 to 360, or over its `validRange`
/// when that is one turn.
///
/// `fieldglass::default_palette`'s answer, so this host and the VS Code one
/// agree. Apply it where the user has not chosen: `colormap` when the page
/// names none, and `rangeMin`, `rangeMax` and `rangeCenter` (as `min`, `max`
/// and `center` of `PaletteOptions`) when the page gives no end and no center.
/// Throws `invalid_option` for a `combineOp` that is not one of
/// `combineOps()`'s tags, a key the subject does not take, or a subject that
/// is not an object. `{}` is a subject with nothing known, and answers `null`.
#[wasm_bindgen(js_name = defaultPalette, unchecked_return_type = "PaletteDefault | null")]
pub fn default_palette(
    #[wasm_bindgen(unchecked_param_type = "PaletteSubject")] subject: JsValue,
) -> Result<JsValue, JsValue> {
    let subject: PaletteSubject = request(subject, "palette subject")?;
    to_js(&fieldglass::default_palette(&subject).map_err(throw)?)
}

/// An open file. Holds the bytes and the parsed message index, nothing else.
#[wasm_bindgen]
#[derive(Debug)]
pub struct Handle {
    /// Shared with each `*Async` call made on the handle (#1085), which
    /// keeps its own hold until it settles, so wasm-bindgen holds no borrow
    /// of the handle meanwhile. `close` lets go of the handle's hold only:
    /// a call made before it still runs, and the session is freed when the
    /// last holder lets go (#2288). No borrow of it is held across an
    /// `await`.
    session: Held<Session>,
    /// The `AbortController` the `*Async` calls made on the handle listen to,
    /// made at the first such call: `abortCalls` aborts it and starts afresh
    /// (#2288). `None` before, and for a call's own hold.
    calls: RefCell<Option<async_calls::Calls>>,
}

impl Handle {
    /// A handle over `session`.
    fn new(session: Session) -> Self {
        Self {
            session: Held::new(session),
            calls: RefCell::new(None),
        }
    }

    /// A hold on this handle's session for an `*Async` call to run on once
    /// it is past its turn of the event loop, or the refusal a closed handle
    /// gives.
    pub(crate) fn share(&self) -> Result<Self, JsValue> {
        Ok(Self {
            session: self.session.share().ok_or_else(|| closed("handle"))?,
            calls: RefCell::new(None),
        })
    }

    /// The session, or the refusal a closed handle gives.
    fn session(&self) -> Result<Ref<'_, Session>, JsValue> {
        self.session.get().ok_or_else(|| closed("handle"))
    }
}

// The work of each long call, over arguments already read: the method of the
// same name without `_with` reads them and calls it, and so does its `*Async`
// twin (#1085), which reads them when it is called and runs this a turn of the
// event loop later.
impl Handle {
    fn decode_with(&self, index: u32, options: &DecodeOptions) -> Result<WasmField, JsValue> {
        let field = self.session()?.decode(index, options).map_err(throw)?;
        Ok(WasmField::new(field))
    }

    fn decode_slice_with(
        &self,
        slice: &SliceRequest,
        options: &DecodeOptions,
    ) -> Result<WasmField, JsValue> {
        let field = self
            .session()?
            .decode_slice(
                slice.variable,
                slice.y_dim,
                slice.x_dim,
                &slice.selection,
                options,
            )
            .map_err(throw)?;
        Ok(WasmField::new(field))
    }

    fn decode_line_with(
        &self,
        line: &LineRequest,
        options: &DecodeOptions,
    ) -> Result<JsValue, JsValue> {
        let line = self
            .session()?
            .decode_line(line.variable, line.along_dim, &line.selection, options)
            .map_err(throw)?;
        to_js(&line)
    }

    fn decode_display_with(
        &self,
        index: u32,
        options: &DisplayDecodeOptions,
    ) -> Result<WasmDisplayField, JsValue> {
        let field = self
            .session()?
            .decode_display(index, options)
            .map_err(throw)?;
        Ok(WasmDisplayField::new(field))
    }

    fn warp_with(&self, field: &WasmField, options: &WarpOptions) -> Result<JsValue, JsValue> {
        let out = self
            .session()?
            .warp(&*field.field()?, options)
            .map_err(throw)?;
        warped_object(&out)
    }

    fn warp_display_with(
        &self,
        field: &WasmDisplayField,
        options: &WarpOptions,
    ) -> Result<JsValue, JsValue> {
        let out = self
            .session()?
            .warp_display(&*field.field()?, options)
            .map_err(throw)?;
        warped_object(&out)
    }

    fn render_with(
        &self,
        field: &WasmField,
        options: &PaletteOptions,
        orientation: fieldglass::Orientation,
    ) -> Result<JsValue, JsValue> {
        let raster = self
            .session()?
            .render(&*field.field()?, options, orientation)
            .map_err(throw)?;
        raster_object(&raster)
    }

    fn render_display_with(
        &self,
        field: &WasmDisplayField,
        full: Option<&Stats>,
        options: &PaletteOptions,
        orientation: fieldglass::Orientation,
    ) -> Result<JsValue, JsValue> {
        let raster = self
            .session()?
            .render_display(&*field.field()?, full, options, orientation)
            .map_err(throw)?;
        raster_object(&raster)
    }

    fn contours_with(
        &self,
        field: &WasmField,
        levels: &[f64],
        options: &ContourOptions,
    ) -> Result<JsValue, JsValue> {
        let out: Vec<Isoline> = self
            .session()?
            .contours(&*field.field()?, levels, options)
            .map_err(throw)?;
        to_js(&out)
    }

    fn contours_lon_lat_with(
        &self,
        field: &WasmField,
        levels: &[f64],
        options: &ContourOptions,
    ) -> Result<JsValue, JsValue> {
        let out: Vec<LonLatIsoline> = self
            .session()?
            .contours_lonlat(&*field.field()?, levels, options)
            .map_err(throw)?;
        to_js(&out)
    }

    fn vectors_lon_lat_with(&self, pair: &fieldglass::VectorPair) -> Result<JsValue, JsValue> {
        let out = self.session()?.vectors_lonlat(pair).map_err(throw)?;
        to_js(&out)
    }
}

/// Read the pair `vectorsLonLat` takes, `{ u, v, over?, spacing?,
/// componentFrame? }`, refusing a key it does not take, at the top or in a
/// slice (#2201). Each field is a message index or a slice, a slice read as
/// `decodeSlice` reads one, its `selection` included. Read [`guarded`]: an
/// exception from the caller's own getter or proxy is [`ReadError::Thrown`]
/// (#2280).
pub(crate) fn read_vector_pair(value: JsValue) -> Result<fieldglass::VectorPair, ReadError> {
    guarded(move || read_vector_pair_object(&value))
}

/// [`read_vector_pair`]'s reading, run inside [`guarded`]: a caller's
/// exception is rethrown rather than returned.
fn read_vector_pair_object(value: &JsValue) -> Result<fieldglass::VectorPair, JsValue> {
    const KEYS: &[&str] = &["u", "v", "over", "spacing", "componentFrame"];
    const WHAT: &str = "vector pair";
    refuse_non_object(value, WHAT)?;
    let object: &js_sys::Object = value.unchecked_ref();
    for key in js_sys::Object::keys(object).iter() {
        let key = key.as_string().unwrap_or_default();
        if !KEYS.contains(&key.as_str()) {
            return Err(throw(fieldglass::Error::unknown_option(&key, KEYS)));
        }
    }
    let get = |key: &str| {
        js_sys::Reflect::get(object, &JsValue::from_str(key))
            .unwrap_or_else(|e| wasm_bindgen::throw_val(e))
    };
    let absent = |v: &JsValue| v.is_undefined() || v.is_null();
    let field = |key: &str, v: JsValue| -> Result<fieldglass::GridField, JsValue> {
        if let Some(n) = v.as_f64() {
            return if n.fract() == 0.0 && (0.0..=f64::from(u32::MAX)).contains(&n) {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                Ok(fieldglass::GridField::message(n as u32))
            } else {
                Err(unreadable(
                    WHAT,
                    &format!("`{key}`: {n} is not a message index"),
                ))
            };
        }
        if v.is_object() {
            // Its own guard's answer, passed on: a caller's exception is
            // rethrown to this one's.
            return match request::<SliceRequest>(v, "slice") {
                Ok(slice) => Ok(fieldglass::GridField::slice(slice)),
                Err(ReadError::Refused(e)) => Err(e),
                Err(ReadError::Thrown(e)) => wasm_bindgen::throw_val(e),
            };
        }
        Err(unreadable(
            WHAT,
            &format!(
                "`{key}` is neither a message index nor a slice {{ variable, yDim, xDim, \
                 selection }}"
            ),
        ))
    };
    let (u, v) = (get("u"), get("v"));
    if absent(&u) || absent(&v) {
        return Err(unreadable(WHAT, &"it needs both `u` and `v`"));
    }
    let mut pair = fieldglass::VectorPair::new(field("u", u)?, field("v", v)?);
    let over = get("over");
    if !absent(&over) {
        pair = pair.with_over(field("over", over)?);
    }
    let spacing = get("spacing");
    if !absent(&spacing) {
        let spacing = spacing
            .as_f64()
            .filter(|n| n.fract() == 0.0 && (0.0..=f64::from(u32::MAX)).contains(n))
            .ok_or_else(|| unreadable(WHAT, &"`spacing` is a whole number of cells"))?;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let spacing = spacing as u32;
        pair = pair.with_spacing(spacing);
    }
    let frame = get("componentFrame");
    if !absent(&frame) {
        let name = frame
            .as_string()
            .ok_or_else(|| unreadable(WHAT, &"`componentFrame` is a name"))?;
        let frame: fieldglass::ComponentFrame = name
            .parse()
            .map_err(|e: fieldglass::UnknownName| throw(e.into()))?;
        pair = pair.with_component_frame(frame);
    }
    Ok(pair)
}

// Each numeric array parameter (`open`, `validateGrib2`, `decodeDisplayPrefix`,
// `attachGrid`, `verifyEnvelope`, `contours`, `contoursLonLat` and the two
// contour twins) crosses as a `JsValue` and is read by `array_args`, which
// refuses a length the module cannot allocate rather than trapping (#2276).
// The `unchecked_param_type` keeps the declared type the typed array it was:
// the published type does not widen (#1965), and `open` and
// `decodeDisplayPrefix` keep the signature the Node addon shares
// (`tools/check_js_api.py`).

/// Open a container from its bytes. The format is detected from the bytes.
///
/// The buffer is copied into linear memory; the caller may reuse or free its
/// own immediately. Throws `invalid_option` for `bytes` with no `length`
/// that is a whole number, such as a number or `null`, or with a `length`
/// memory can't hold (#2276).
#[wasm_bindgen]
pub fn open(
    #[wasm_bindgen(unchecked_param_type = "Uint8Array")] bytes: JsValue,
) -> Result<Handle, JsValue> {
    let session = Session::open(array_args::byte_array(&bytes, "bytes")?).map_err(throw)?;
    Ok(Handle::new(session))
}

/// Decode a GRIB2 message to **draw** from the start of it: `bytes` hold
/// sections 0 to 6 and some prefix of section 7, as a page streaming the
/// message has them (#1785). `options` is `decodeDisplay`'s, `{ reduction?,
/// dtype? }`.
///
/// For a JPEG 2000 message the field is at `reduction` when the bytes reach
/// that level, and otherwise at the finest coarser level they hold in full:
/// its `reduction()` says which, so a larger one than asked for means the rest
/// has not arrived. It is what `Handle.decodeDisplay` gives for the whole
/// message at that level, and any handle's `renderDisplay`, `warpDisplay` and
/// `paletteDisplay` draw it. Bytes that hold the whole message are
/// `decodeDisplay` of it.
///
/// Throws `unsupported` for a partial message with no coarse field, whatever
/// `reduction` asks (a packing other than JPEG 2000, a bitmap, a reduced
/// grid, or a grid family with no coarse grid), and for bytes that serve no
/// level yet. Wait for the whole message and decode that. Throws
/// `unsupported` too for a JPEG 2000 codestream that uses a feature the codec
/// does not implement, or is past its size limits. The whole message gives
/// the same answer, so don't wait for it. Throws
/// `unsupported_format` for bytes that are not a GRIB message, and `decode`
/// for a GRIB2 message that ends before section 7, is damaged in sections 0
/// to 6, or holds a codestream that is broken as far as it goes. A GRIB1 message has no prefix decode, so a partial one throws
/// `decode` as well.
/// Free the field when you are done.
#[wasm_bindgen(js_name = decodeDisplayPrefix)]
pub fn decode_display_prefix(
    #[wasm_bindgen(unchecked_param_type = "Uint8Array")] bytes: JsValue,
    #[wasm_bindgen(unchecked_optional_param_type = "DisplayDecodeOptions | null")] options: JsValue,
) -> Result<WasmDisplayField, JsValue> {
    let bytes = array_args::byte_array(&bytes, "bytes")?;
    let options: DisplayDecodeOptions = strict_options(options)?;
    let field = Session::decode_display_prefix(bytes, &options).map_err(throw)?;
    Ok(WasmDisplayField::new(field))
}

#[wasm_bindgen]
impl Handle {
    /// Release the file and its parsed index now, as `free()` and `[Symbol.dispose]` also do, so
    /// `using` releases it at the end of its block (#1073). Any call on it
    /// afterwards throws, except `close()` itself, which is harmless twice,
    /// `abortCalls()`, and the `*Async` twins, which reject with `closed`
    /// rather than throw.
    ///
    /// An `*Async` call made before `close()` settles as it would have, and
    /// the file is freed once the last such call has settled (#2288). Call
    /// `abortCalls()` as well to stop those calls; it works after `close()`,
    /// but not after `free()` or `[Symbol.dispose]`, which free the handle
    /// itself.
    pub fn close(&self) {
        self.session.release();
    }

    /// `"grib1"`, `"grib2"`, `"netcdf"`, `"geotiff"`, `"bufr"` from the full
    /// entry, or, from `openStore`, `"zarr"`.
    #[wasm_bindgen(unchecked_return_type = "SourceFormat")]
    pub fn format(&self) -> Result<JsValue, JsValue> {
        to_js(&self.session()?.format())
    }

    /// Which way this container is addressed: `"messages"` or `"variables"`,
    /// or `"features"` for a BUFR file. Only the `@fieldglass/wasm/full` entry
    /// opens one; this answer is never `"features"` from the default entry,
    /// which refuses a BUFR file as `unsupported_format`.
    ///
    /// **Ask this first.** GRIB is a stream of self-describing messages, so an
    /// index is the whole address and `Handle.count`, `Handle.message`
    /// and `Handle.decode` are the calls. NetCDF holds named variables over
    /// shared dimensions, so a field is a variable, two of its axes, and where
    /// you are standing on the rest — `Handle.variables`,
    /// `Handle.dimensions` and `decodeSlice`. Asking one mode's
    /// question of the other throws `wrong_addressing` naming the call to make
    /// instead, rather than an index error that would blame the number when the
    /// question was wrong. It names the call by its name on this `Handle`, in
    /// its message and in `instead` (`null` when there is none), and the call
    /// made in `called`.
    #[wasm_bindgen(unchecked_return_type = "Addressing")]
    pub fn addressing(&self) -> Result<JsValue, JsValue> {
        to_js(&self.session()?.addressing())
    }

    /// How many entries the file holds: one per field of every message, so a
    /// GRIB2 message that carries several fields is several entries (#1840).
    /// `message(i)` answers for every `i` below it, and its `fieldInMessage`
    /// says which field. Zero for a variable container, and zero for a BUFR
    /// file, addressed by features: its messages are reports, not fields, so
    /// none is an entry here, and the number of them is the length of
    /// `reportMessages()` (#1997).
    pub fn count(&self) -> Result<u32, JsValue> {
        Ok(self.session()?.count())
    }

    /// The dataset's shared dimensions, in the order the file declares them.
    ///
    /// Shared is the point: two variables naming the same dimension are on the
    /// same axis, so a page offers one time slider for a file rather than one
    /// per variable. Empty for a message container.
    #[wasm_bindgen(unchecked_return_type = "DimensionInfo[]")]
    pub fn dimensions(&self) -> Result<JsValue, JsValue> {
        to_js(&self.session()?.dimensions())
    }

    /// The variables a caller can decode a slice of.
    ///
    /// Renderable ones only — a variable of fewer than two dimensions has no
    /// raster to put on a map. Each carries the `index` `decodeSlice`
    /// takes. Empty for a message container.
    #[wasm_bindgen(unchecked_return_type = "VariableInfo[]")]
    pub fn variables(&self) -> Result<JsValue, JsValue> {
        to_js(&self.session()?.variables())
    }

    /// What the reader found wrong in the file and read anyway, each a
    /// `Finding` naming the rule it broke, where, and what the reader did
    /// (ADR-0022): a GRIB2 file's repairs and a GeoTIFF's problems. An empty
    /// list for a format whose reader reports none yet, so empty does not
    /// yet mean the file broke no rule. Look a finding's `rule` up in
    /// `rules()`. The Node addon's `findings()`.
    #[wasm_bindgen(unchecked_return_type = "Finding[]")]
    pub fn findings(&self) -> Result<JsValue, JsValue> {
        to_js(&self.session()?.findings())
    }

    /// The arrays the file holds and this build will not read, each with the
    /// reader's reason and a `cause` code to word it by (#709, #1129). Empty
    /// for a message container.
    #[wasm_bindgen(js_name = leftOut, unchecked_return_type = "LeftOutArray[]")]
    pub fn left_out(&self) -> Result<JsValue, JsValue> {
        to_js(&self.session()?.left_out())
    }

    /// The arrays the file reads that no map can be drawn from, each with why
    /// (#1129): text, a coordinate, fewer than two dimensions. With
    /// `Handle.leftOut` and `Handle.variables`, every array once.
    #[wasm_bindgen(unchecked_return_type = "LeftOutArray[]")]
    pub fn undrawable(&self) -> Result<JsValue, JsValue> {
        to_js(&self.session()?.undrawable())
    }

    /// The arrays the file lists that a read cannot decode in this build,
    /// each with the error a read of it returns (#1855): an HDF5 dataset
    /// stored with a filter this build does not undo. Each is still in
    /// `Handle.variables` or `Handle.undrawable`; a page offers none of them
    /// for drawing. Empty for a message container.
    #[wasm_bindgen(unchecked_return_type = "LeftOutArray[]")]
    pub fn undecodable(&self) -> Result<JsValue, JsValue> {
        to_js(&self.session()?.undecodable())
    }

    /// Decode one 2-D slice of a variable into the same field
    /// `Handle.decode` returns.
    ///
    /// `slice` is `{ variable, yDim, xDim, selection }`: the `index` a
    /// `variables()` entry carries, two positions in that variable's own
    /// `dims` for the image axes, and in `selection` the step on every other
    /// axis, by its name: `{ time: { index: 3 }, level: { value: 500 } }`
    /// (#1075). A held axis of more than one step left out throws
    /// `invalid_option` rather than being guessed: silently defaulting the
    /// unstated axes to zero is how a viewer shows the first time step and
    /// labels it the last. So does a name the variable does not have, an
    /// image axis named, a value no step has, and a key the object does not
    /// take, such as the `sliceIndices` of 0.6.
    ///
    /// A coordinate that states it is a latitude (`degrees_north`, or
    /// `standard_name` `latitude`) and holds a value past the poles throws
    /// `decode`, naming the values (#1305).
    ///
    /// The field that comes back is not special. `render`, `probe`, `contours`,
    /// `combine`, `warp` and `palette` take it exactly as they take a decoded
    /// message, which is why the addressing split stops here.
    #[wasm_bindgen(js_name = decodeSlice)]
    pub fn decode_slice(
        &self,
        #[wasm_bindgen(unchecked_param_type = "SliceRequest")] slice: JsValue,
        #[wasm_bindgen(unchecked_optional_param_type = "DecodeOptions | null")] options: JsValue,
    ) -> Result<WasmField, JsValue> {
        self.decode_slice_with(&request(slice, "slice")?, &strict_options(options)?)
    }

    /// One line through a variable: its values along `line.alongDim`, every
    /// other axis held where `line.selection` says (#172, #1075). `options` is
    /// `{ dtype?: "auto" | "f32" | "f64" }`.
    ///
    /// The profile or time series a viewer plots beside a map when a user clicks
    /// a cell. `line` is `{ variable, alongDim, selection }`, and `selection`
    /// names the step on every axis but the one read along, as `decodeSlice`'s
    /// does: a page passes the selection of the slice on screen with the
    /// clicked cell named on its two horizontal axes.
    ///
    /// Returned as a plain object rather than a class with typed-array accessors,
    /// as `decodeSlice`'s field is: a line is one axis long, so there is no large
    /// buffer to hand over without copying. `values` is `{ dtype, data }`, read
    /// `mask` before a value, and `coordinates` is absent when the axis has none.
    ///
    /// Throws `wrong_addressing` for a message stream, `no_such_message` for a
    /// variable past the list, and `invalid_option` for an axis the variable does
    /// not have, a selection `decodeSlice` would refuse, an index past its
    /// axis, or a key the object does not take.
    #[wasm_bindgen(js_name = decodeLine, unchecked_return_type = "Line")]
    pub fn decode_line(
        &self,
        #[wasm_bindgen(unchecked_param_type = "LineRequest")] line: JsValue,
        #[wasm_bindgen(unchecked_optional_param_type = "DecodeOptions | null")] options: JsValue,
    ) -> Result<JsValue, JsValue> {
        self.decode_line_with(&request(line, "line")?, &strict_options(options)?)
    }

    /// One message's metadata, built on demand.
    ///
    /// Lazy on purpose: a thousand-message file should not serialize a thousand
    /// of these to open. Ask for the ones you are going to show.
    #[wasm_bindgen(unchecked_return_type = "MessageInfo")]
    pub fn message(&self, index: u32) -> Result<JsValue, JsValue> {
        let info = self.session()?.message(index).map_err(throw)?;
        to_js(&info)
    }

    /// One message as a message list shows it: `message(index)` without the
    /// grid's per-row point counts and engine geometry (#811).
    ///
    /// What to list a file with. A reduced grid's `pointsPerRow` is one number
    /// per row, 2,560 of them on an O1280 grid, and a list reads none of them.
    /// Not a `MessageInfo`: `verifyMessage` needs `message(index)`'s answer.
    #[wasm_bindgen(js_name = messageListing, unchecked_return_type = "MessageListing")]
    pub fn message_listing(&self, index: u32) -> Result<JsValue, JsValue> {
        let listing = self.session()?.message_listing(index).map_err(throw)?;
        to_js(&listing)
    }

    /// Attach the cell coordinates of an unstructured grid from another file:
    /// a CLAT or CLON for an ICON grid, from any center (#2256), one file per
    /// call, in either order, or the grid's NetCDF file, which holds both
    /// (ADR-0019, #1988). Once a grid has both, every message on it is
    /// placed; list again and its
    /// `placement` reads `"placed"`. The same call as the Node addon's
    /// `attachGrid`.
    ///
    /// The bytes are copied into linear memory, a grid file's too (ICON-D2's
    /// is 342 MB). Coordinates place the messages in this file that match
    /// them on grid UUID, grid number, reference number and point count.
    /// Throws `invalid_option` when none of them matches (the detail names
    /// the parts that differ), when the bytes hold no CLAT or CLON and are no
    /// ICON grid file, when they hold one half of a grid twice with other
    /// values, or when this file already has that half of that grid with
    /// other values (`Session::attach_grid` says when two copies agree);
    /// `unsupported` for a grid file from a center other
    /// than DWD; `unsupported_format` for bytes that are neither GRIB2 nor
    /// NetCDF; `decode` for coordinates that are no positions, or whose
    /// reading passes the limit `Session::attach_grid` names on points read
    /// that their messages' own bytes do not pay for (#2316);
    /// `wrong_addressing` on a NetCDF file or a store; and `busy` while an
    /// `*Async` call made on this handle has not settled, as the Node addon
    /// refuses it (#2329). A call that throws keeps nothing. A half the file already has, given again with the same
    /// values, changes nothing and does not throw, and so do copies of one
    /// half in the bytes that agree, such as two ICON-EPS members' (#2257),
    /// within that limit.
    ///
    /// Returns the API's `GridAttachment`: in `skipped`, each CLAT or CLON
    /// message in the bytes that matches no message here, passed over and
    /// named, while the rest are attached (#2282). A message that matches
    /// nothing makes the call throw only when none in the bytes matches.
    #[wasm_bindgen(js_name = attachGrid, unchecked_return_type = "GridAttachment")]
    pub fn attach_grid(
        &self,
        #[wasm_bindgen(unchecked_param_type = "Uint8Array")] bytes: JsValue,
    ) -> Result<JsValue, JsValue> {
        // Read before the borrow: reading it runs the caller's JavaScript.
        let bytes = array_args::byte_array(&bytes, "bytes")?;
        let mut session = self.session.get_mut().ok_or_else(|| closed("handle"))?;
        // A call made on the handle that has not settled holds the session
        // too, and would see the grid attached halfway through its wait: the
        // change is refused, as the Node addon refuses it (#2329).
        if self.session.is_shared() {
            return Err(throw(fieldglass::Error::busy("handle")));
        }
        to_js(&session.attach_grid(bytes).map_err(throw)?)
    }

    /// Whether `u` and `v` are the two components of one vector, by the
    /// parameter each names (#1049): `"recognized"`, `"swapped"` (a pair in
    /// the wrong order), `"not_a_pair"`, or `"unknown"` when a field has no
    /// name to read, such as a GRIB parameter no table names. The indices are
    /// messages for GRIB and the `variables()` list for NetCDF and Zarr, whose
    /// CF `standard_name`s are compared. Not a refusal: a page drawing arrows
    /// from a pair that is not one says so beside them.
    #[wasm_bindgen(js_name = vectorPairing, unchecked_return_type = "VectorPairing")]
    pub fn vector_pairing(&self, u: u32, v: u32) -> Result<JsValue, JsValue> {
        let pairing = self.session()?.vector_pairing(u, v).map_err(throw)?;
        to_js(&pairing)
    }

    /// Whether `u` and `v` are at one level and time, from one run and one
    /// ensemble member (#1140), and one kind of ensemble field (#1794):
    /// `level`, `time`, `run`, `ensemble` and `derivedForecast` are each
    /// `null` when the two agree or either states nothing to compare, and
    /// otherwise u's and v's, worded for a note beside the arrows. The
    /// indices are those `vectorPairing` takes. Not a refusal: a page drawing
    /// arrows that mix two levels, times, runs or members, or a member with
    /// an ensemble mean, says so beside them.
    #[wasm_bindgen(js_name = vectorMismatch, unchecked_return_type = "VectorMismatch")]
    pub fn vector_mismatch(&self, u: u32, v: u32) -> Result<JsValue, JsValue> {
        let mismatch = self.session()?.vector_mismatch(u, v).map_err(throw)?;
        to_js(&mismatch)
    }

    /// The index of every message `filter` keeps, in file order: a `grib_ls
    /// -w` where-clause as data (#1071). `filter` is `{ abbreviation?,
    /// typeOfLevel?, level?, step? }`, each `{ oneOf: [...] }` or `{ noneOf:
    /// [...] }`; an unknown key throws `invalid_option`, and so do the keys
    /// 0.7.0 renamed, `shortName` and `levelType`, naming their replacements.
    ///
    /// `typeOfLevel` and `level` are eccodes' (#2053): `isobaricInhPa` and
    /// `925` for 92500 Pa, as `grib_ls -w` reads them. `abbreviation` is what
    /// `message(i)` reports, wgrib2's for a GRIB2 message from every center
    /// (`TMP`, not `t` or `2t`). A numeric `step` is the hours to where the
    /// message ends, exactly (`0.5` or `30m` for 30 minutes), and `a-b` is a
    /// statistic's period. Any other `step`, a `level` that is not a number
    /// and a `typeOfLevel` eccodes never gives throw `invalid_option`;
    /// `missing` never does.
    ///
    /// Every message it keeps, never one picked from several: members of an
    /// ensemble, or a field and its probability, can match alike. Empty when
    /// nothing matches. A variable container throws `wrong_addressing`.
    #[wasm_bindgen(js_name = findMessages, unchecked_return_type = "number[]")]
    pub fn find_messages(
        &self,
        #[wasm_bindgen(unchecked_param_type = "MessageFilter")] filter: JsValue,
    ) -> Result<JsValue, JsValue> {
        let filter: MessageFilter = request(filter, "filter")?;
        to_js(&self.session()?.find_messages(&filter).map_err(throw)?)
    }

    /// The file's messages grouped into hypercubes (#2292): one group per
    /// parameter and level type, with the levels, forecast steps, ensemble
    /// members and reference times it holds as its dimensions, and each
    /// message as a cell a page decodes by its index.
    ///
    /// Every message is in exactly one group. A message the rule cannot
    /// place is a group of its own whose `notGrouped` says why. Nothing is
    /// decoded. A variable container throws `wrong_addressing`.
    #[wasm_bindgen(js_name = messageGroups, unchecked_return_type = "MessageGroup[]")]
    pub fn message_groups(&self) -> Result<JsValue, JsValue> {
        to_js(&self.session()?.message_groups().map_err(throw)?)
    }

    /// The variable called `name`, as `variables()` lists it (#1071): a
    /// variable's whole path-qualified name, or the end of one. A name that
    /// starts with `/` is a path from the root, so `/t2m` is only a `t2m` at
    /// the root.
    ///
    /// A name whose end could mean several variables, such as `t2m` for both
    /// `analysis/t2m` and `forecast/t2m`, throws `ambiguous_variable` with the
    /// `candidates`; the name of an array `leftOut()` lists throws for its
    /// cause, `unsupported` or `decode`, as a read of it does (#2729); a
    /// name no variable has throws `no_such_variable`; a message stream
    /// throws `wrong_addressing`.
    #[wasm_bindgen(unchecked_return_type = "VariableInfo")]
    pub fn variable(&self, name: &str) -> Result<JsValue, JsValue> {
        to_js(&self.session()?.variable(name).map_err(throw)?)
    }

    /// Decode one message. `options` is `{ dtype?: "auto" | "f32" | "f64" }`.
    ///
    /// The returned field is yours; free it when you are done. For a map drawn
    /// coarser than the file, see `Handle.decodeDisplay`.
    pub fn decode(
        &self,
        index: u32,
        #[wasm_bindgen(unchecked_optional_param_type = "DecodeOptions | null")] options: JsValue,
    ) -> Result<WasmField, JsValue> {
        self.decode_with(index, &strict_options(options)?)
    }

    /// Decode one message to **draw**, at a reduced resolution: `options` is
    /// `{ reduction?: number, dtype?: "auto" | "f32" | "f64" }` (#1082).
    ///
    /// `reduction` discards that many of a JPEG 2000 message's finest wavelet
    /// levels, so `1` decodes a field half the size on each axis in about a
    /// quarter of the time. The values are then a low-pass the file does not
    /// hold, on every `2^reduction`-th point of its grid, so this returns a
    /// `DisplayFieldHandle` and not a `FieldHandle`: `renderDisplay`,
    /// `warpDisplay` and `paletteDisplay` take it, and `probe`, `contours`,
    /// `combine` and the shader accessors do not, which TypeScript checks. Its
    /// `georef()` is the derived grid. For the numbers, call `decode`.
    ///
    /// `reduction: 0` (the default) is `decode`'s field, for any message. Above
    /// zero, a message with no coarse field (GRIB1, a packing other than JPEG
    /// 2000, a bitmap, a reduced grid, or a grid family with no coarse grid)
    /// throws `unsupported`; ask again at `0`. Free the field when you are done.
    #[wasm_bindgen(js_name = decodeDisplay)]
    pub fn decode_display(
        &self,
        index: u32,
        #[wasm_bindgen(unchecked_optional_param_type = "DisplayDecodeOptions | null")]
        options: JsValue,
    ) -> Result<WasmDisplayField, JsValue> {
        self.decode_display_with(index, &strict_options(options)?)
    }

    /// Resample a field onto a geographic box without painting it.
    ///
    /// `options` is `{ resampling?: "nearest" | "bilinear", bounds?: [latMin, latMax,
    /// lonMin, lonMax], width?: number, height?: number }` — a window at a pixel size,
    /// which is what a map view asks for (#465). Send `width` and `height`
    /// together or not at all; one alone throws `invalid_option`, as does a
    /// zero. With neither, the output is sized to the window, as `Session::warp`
    /// sizes it (#2688): with no `bounds` it is the source `ni × nj`, and
    /// over a window it is the grid columns the window covers, in the
    /// window's shape, so a 1° square on a global 0.25° grid is 4 × 4, not
    /// 1440 × 721. A rotated or projected grid over a window takes the
    /// window's shape in degrees, at about its `ni × nj` cells over its own
    /// extent, so its own extent sent as `bounds` is not its `ni × nj`. To
    /// keep the old size over a window, send `width: ni` and `height: nj`. A lookup grid keeps its `ni × nj`, except one with a
    /// single row or column, a list of cells such as an ICON field placed by
    /// its CLAT and CLON: that one is about one pixel a cell in the window's
    /// proportions, 941 × 576 for ICON-D2 over its own extent (#2083). A
    /// size other than the source `ni × nj` is held to 32,767 on a side, what
    /// a canvas takes, scaled down evenly (#2828). A grid
    /// nothing places throws `unsupported`, with
    /// `bounds` or without, as the render path refuses it (#843). A key it
    /// does not take, `bilinear` among them, throws `invalid_option`, as does
    /// an unknown resampling name, with the nearest one (#1075).
    #[wasm_bindgen(
        unchecked_return_type = "{ values: Float32Array; mask: Uint8Array; width: number; height: number; bounds: [number, number, number, number] }"
    )]
    pub fn warp(
        &self,
        field: &WasmField,
        #[wasm_bindgen(unchecked_optional_param_type = "WarpOptions | null")] options: JsValue,
    ) -> Result<JsValue, JsValue> {
        self.warp_with(field, &strict_options(options)?)
    }

    /// `Handle.warp` for a field from `Handle.decodeDisplay`, on the grid
    /// it was decoded onto: the same options and the same object back. The
    /// values are display values, as a warp's always are.
    #[wasm_bindgen(
        js_name = warpDisplay,
        unchecked_return_type = "{ values: Float32Array; mask: Uint8Array; width: number; height: number; bounds: [number, number, number, number] }"
    )]
    pub fn warp_display(
        &self,
        field: &WasmDisplayField,
        #[wasm_bindgen(unchecked_optional_param_type = "WarpOptions | null")] options: JsValue,
    ) -> Result<JsValue, JsValue> {
        self.warp_display_with(field, &strict_options(options)?)
    }

    /// The color decision as data: `{ lut, t0, t1, span, scale, maskedRgba,
    /// range }`.
    ///
    /// `lut` is 256 RGBA entries with any reversal already applied — the CPU
    /// painter's own table. Upload it as a 256 × 1 `RGBA8` texture sampled
    /// `NEAREST` and pair it with `glsl_snippet`.
    ///
    /// The domain is chosen by the rule both hosts follow (#1155): a `min` or
    /// `max` left out comes from the field's present cells. A range that does
    /// not hold — inverted, zero-width, not finite, or a log10 minimum at or
    /// below zero — throws `invalid_option` with `e.rangeRefusal` set. A field
    /// with no present cell and no manual range is not refused: every cell is
    /// masked, and the domain is a placeholder no cell reads.
    ///
    /// `range` is the `ColorRange` the palette spans, the one `Handle.render`
    /// reports for the same field and options, counts included (#1156): its two
    /// ends in data units (unlogged under log10, where `t0`/`t1` are logged),
    /// which ends were given, the center, and how many present cells fall
    /// below and above it and take an end's color. Label a legend from it.
    /// Counting costs one pass over the field.
    #[wasm_bindgen(
        unchecked_return_type = "{ lut: Uint8Array; t0: number; t1: number; span: number; scale: \"linear\" | \"log10\"; maskedRgba: Uint8Array; range: ColorRange }"
    )]
    pub fn palette(
        &self,
        field: &WasmField,
        #[wasm_bindgen(unchecked_optional_param_type = "PaletteOptions | null")] options: JsValue,
    ) -> Result<JsValue, JsValue> {
        let options: PaletteOptions = strict_options(options)?;
        let (palette, range) = self
            .session()?
            .palette_with_range(&*field.field()?, &options)
            .map_err(throw)?;
        palette_object(&palette, &range)
    }

    /// `Handle.palette` for a field from `Handle.decodeDisplay`, with
    /// its automatic range taken from `fullStats`: the `stats()` of the same
    /// message from `decode`, held from an earlier full decode (#1082).
    ///
    /// Never from the display field's own values, which a wavelet low-pass
    /// moves: a map drawn at any reduction colors a value as the full map
    /// does. `fullStats` may be `null` when `min` and `max` are both given.
    /// Throws `invalid_option` when an end is left to the data and `fullStats`
    /// is `null`, states no range over a field with present cells, or is not a
    /// range. `range` is the one `Handle.renderDisplay` reports, with the
    /// display field's cells counted.
    #[wasm_bindgen(
        js_name = paletteDisplay,
        unchecked_return_type = "{ lut: Uint8Array; t0: number; t1: number; span: number; scale: \"linear\" | \"log10\"; maskedRgba: Uint8Array; range: ColorRange }"
    )]
    pub fn palette_display(
        &self,
        field: &WasmDisplayField,
        #[wasm_bindgen(js_name = "fullStats", unchecked_param_type = "Stats | null")]
        full_stats: JsValue,
        #[wasm_bindgen(unchecked_optional_param_type = "PaletteOptions | null")] options: JsValue,
    ) -> Result<JsValue, JsValue> {
        let full = full_stats_from_js(full_stats)?;
        let options: PaletteOptions = strict_options(options)?;
        let (palette, range) = self
            .session()?
            .palette_display_with_range(&*field.field()?, full.as_ref(), &options)
            .map_err(throw)?;
        palette_object(&palette, &range)
    }

    /// Paint a field to RGBA on the CPU — the fallback, and the oracle the
    /// shader path is checked against.
    ///
    /// `orientation` is `"north_up"` (also when left out or `null`) or
    /// `"flipped"`. It composes with the message's own scan order rather than
    /// replacing it, so `"north_up"` means the rows run the way the scan says
    /// north is, and not "rows as stored": a grid scanning south-to-north is
    /// flipped for you. A field whose scan is not known is painted as stored.
    /// Pass the
    /// user's own request straight through; composing
    /// `georef().scan.jPositive` yourself would flip twice. Any other value
    /// throws `invalid_option`, the `flipY` boolean this replaced (#1075)
    /// included.
    ///
    /// Returns `{ rgba, width, height, range }`: the RGBA bytes as a
    /// `Uint8Array`, the field's `ni × nj`, and the `ColorRange` the cells
    /// were colored over, with how many fell below and above it (#1156). The
    /// Node addon's render reports the same ends and range source for the same
    /// field and options. Its counts match only in the source projection: the
    /// addon counts the pixels of the raster it warped to, and this counts the
    /// field's cells.
    ///
    /// The range follows `Handle.palette`'s rule, and a field with no
    /// present cell paints fully transparent rather than throwing, with a
    /// `null` `usedMin` and `usedMax`.
    ///
    /// A lookup grid with a single row or column, a list of cells such as an
    /// ICON field placed by its CLAT and CLON, throws `unsupported`: its cells
    /// in the order stored are no picture of the grid, and `warp` draws it
    /// (#2083). Its `supports.sourceView` is `false` beforehand.
    #[wasm_bindgen(js_name = render, unchecked_return_type = "RenderedRaster")]
    pub fn render(
        &self,
        field: &WasmField,
        #[wasm_bindgen(unchecked_param_type = "PaletteOptions | null | undefined")]
        options: JsValue,
        #[wasm_bindgen(unchecked_param_type = "Orientation | null | undefined")]
        orientation: JsValue,
    ) -> Result<JsValue, JsValue> {
        self.render_with(
            field,
            &strict_options(options)?,
            read_orientation(&orientation)?,
        )
    }

    /// `Handle.render` for a field from `Handle.decodeDisplay`: its own
    /// `ni × nj` raster, colored over the range `Handle.paletteDisplay`
    /// takes from `fullStats`, with `orientation` as `render` reads it. The same
    /// `{ rgba, width, height, range }` back, the range counting the display
    /// field's cells.
    #[wasm_bindgen(js_name = renderDisplay, unchecked_return_type = "RenderedRaster")]
    pub fn render_display(
        &self,
        field: &WasmDisplayField,
        #[wasm_bindgen(js_name = "fullStats", unchecked_param_type = "Stats | null")]
        full_stats: JsValue,
        #[wasm_bindgen(unchecked_param_type = "PaletteOptions | null | undefined")]
        options: JsValue,
        #[wasm_bindgen(unchecked_param_type = "Orientation | null | undefined")]
        orientation: JsValue,
    ) -> Result<JsValue, JsValue> {
        let full = full_stats_from_js(full_stats)?;
        let options: PaletteOptions = strict_options(options)?;
        self.render_display_with(
            field,
            full.as_ref(),
            &options,
            read_orientation(&orientation)?,
        )
    }

    /// Sample one geographic point. `null` when the point is off the grid or
    /// the family cannot place it — `null` rather than `undefined` for the
    /// reason every absent value on this surface is (#574).
    #[wasm_bindgen(unchecked_return_type = "Probe | null")]
    pub fn probe(&self, field: &WasmField, lat: f64, lon: f64) -> Result<JsValue, JsValue> {
        match self.session()?.probe(&*field.field()?, lat, lon) {
            Some(p) => to_js(&p),
            None => Ok(JsValue::NULL),
        }
    }

    /// Probe message `index` at one geographic point: `{ lat, lon, i, j, value,
    /// fullDetail }`, or `null` off the grid (#637).
    ///
    /// `value` is what the decoded field shows at the cell, as `Handle.probe`
    /// reads it. `fullDetail` is `null` except for a spectral message whose field
    /// reports a `truncation()`: its values are the field band-limited to what
    /// the 0.5° grid carries, and `fullDetail.value` is the full sum over every
    /// wavenumber the file holds at the same cell node, with
    /// `fullDetail.truncation` saying which two truncations the pair is. Show
    /// both. This decodes the message on every call; a caller holding the field
    /// should use `probe` and `probeFullDetail` instead.
    #[wasm_bindgen(js_name = probeMessage, unchecked_return_type = "MessageProbe | null")]
    pub fn probe_message(&self, index: u32, lat: f64, lon: f64) -> Result<JsValue, JsValue> {
        match self
            .session()?
            .probe_message(index, lat, lon)
            .map_err(throw)?
        {
            Some(p) => to_js(&p),
            None => Ok(JsValue::NULL),
        }
    }

    /// The full-detail value of message `index` at the cell a probe at
    /// `(lat, lon)` lands on: `{ value, truncation }`, or `null` when the
    /// message's decoded field already holds the file's values (every message
    /// but a band-limited spectral one) or the point is off the grid (#637).
    /// Decodes the coefficients each call: about a second at T7999.
    #[wasm_bindgen(js_name = probeFullDetail, unchecked_return_type = "FullDetail | null")]
    pub fn probe_full_detail(&self, index: u32, lat: f64, lon: f64) -> Result<JsValue, JsValue> {
        match self
            .session()?
            .probe_full_detail(index, lat, lon)
            .map_err(throw)?
        {
            Some(d) => to_js(&d),
            None => Ok(JsValue::NULL),
        }
    }

    /// Probe message `indexA` combined with message `indexB` at one geographic
    /// point: `{ lat, lon, i, j, value, fullDetail }`, or `null` off the grid
    /// (#815). `probeMessage` for a difference map and its siblings.
    ///
    /// `op` is one of the `value` tags `combineOps` reports. `value` is what
    /// `combine` of the two decoded fields shows at the cell. `fullDetail` is
    /// `null` unless either message is a band-limited spectral one: then
    /// `fullDetail.value` is `op` applied at full detail, each band-limited
    /// message's full sum at the cell against the other's own value there, and
    /// `fullDetail.truncation` is the one the combined map is labeled with.
    /// It is `null` too where `op` leaves that cell empty, as a ratio over zero
    /// does. This decodes and combines both messages on every call; a caller
    /// holding the fields should use `combine`, `probe` and `probeFullDetail`.
    ///
    /// Throws `invalid_option` for an op this build does not know, and
    /// `unsupported` when the two messages do not align cell for cell.
    #[wasm_bindgen(js_name = probeCombined, unchecked_return_type = "MessageProbe | null")]
    pub fn probe_combined(
        &self,
        #[wasm_bindgen(js_name = "indexA")] index_a: u32,
        #[wasm_bindgen(js_name = "indexB")] index_b: u32,
        op: &str,
        lat: f64,
        lon: f64,
    ) -> Result<JsValue, JsValue> {
        let op = fieldglass::op_from_wire(op).map_err(throw)?;
        match self
            .session()?
            .probe_combined(index_a, index_b, op, lat, lon)
            .map_err(throw)?
        {
            Some(p) => to_js(&p),
            None => Ok(JsValue::NULL),
        }
    }

    /// Combine two aligned fields element by element — the difference map and
    /// its siblings (#579).
    ///
    /// `op` is one of the `value` tags `combine_ops` reports. The result is a
    /// field like any other, on **A's** placement, so `warp`, `palette`,
    /// `render`, `probe` and `contours` all take it; it is yours, so free it.
    ///
    /// Throws `invalid_option` for an op this build does not know, and
    /// `unsupported` when the two fields do not align cell for cell — the
    /// message names which property differs.
    pub fn combine(&self, a: &WasmField, b: &WasmField, op: &str) -> Result<WasmField, JsValue> {
        let op = fieldglass::op_from_wire(op).map_err(throw)?;
        let field = self
            .session()?
            .combine(&*a.field()?, &*b.field()?, op)
            .map_err(throw)?;
        Ok(WasmField::new(field))
    }

    /// Isolines in fractional grid coordinates, which are not canvas pixels:
    /// draw index `(i, j)` at `(i + 0.5, j + 0.5)` on the `render` raster, with
    /// the row mirrored (`y = height - j - 0.5`) when `render` flipped it. The
    /// `Isoline` type has the detail. An empty `levels` asks for a
    /// nice set spanning the color range `options` chooses: `{ min?, max?,
    /// center?, scale? }`, the range half of the options `render` takes, so
    /// pass the same values and the isolines follow the colors (#1155). A
    /// range `render` would refuse throws the same `invalid_option`, with
    /// `e.rangeRefusal`. `invalid_option` too for a `levels` with no `length`
    /// that is a whole number, such as a number or `null`, for one holding a
    /// BigInt or a Symbol, and for more levels than the
    /// `fieldglass::MAX_CONTOUR_LEVELS` cap (#2276): today 1,048,576 (2^20),
    /// which a release may change.
    #[wasm_bindgen(unchecked_return_type = "Isoline[]")]
    pub fn contours(
        &self,
        field: &WasmField,
        #[wasm_bindgen(unchecked_param_type = "Float64Array")] levels: JsValue,
        #[wasm_bindgen(unchecked_optional_param_type = "ContourOptions | null")] options: JsValue,
    ) -> Result<JsValue, JsValue> {
        let levels = array_args::levels(&levels)?;
        self.contours_with(field, &levels, &strict_options(options)?)
    }

    /// The isolines `contours` traces, at the same levels and for the same
    /// options, with each vertex as a longitude and latitude in degrees
    /// (#1750). Each segment is `[lon0, lat0, lon1, lat1]`: **longitude
    /// first**, as GeoJSON orders a position. Project them with your own map's
    /// camera, whatever the grid's projection.
    ///
    /// A vertex at a whole grid index is that grid point's own position: the
    /// point `probe` reads the cell at and `warp` samples it at, and the middle
    /// of the pixel `render` paints for it. Add no half cell. Longitudes are in
    /// `[-180, 180]`, and a segment crossing the ±180° meridian comes back as
    /// two at the same latitude, one ending on its own side (`180` or `-180`)
    /// and one starting on the other.
    /// So a level can have more segments here than `contours` gives it: don't
    /// pair the two arrays index by index. The `LonLatIsoline` type has the
    /// detail, including two rare cases at the meridian and the poles.
    ///
    /// Throws `unsupported` for a grid whose `supports.contours` is `false`,
    /// in the words the Node addon's contours refuse it with, and otherwise
    /// what `contours` throws.
    #[wasm_bindgen(js_name = contoursLonLat, unchecked_return_type = "LonLatIsoline[]")]
    pub fn contours_lon_lat(
        &self,
        field: &WasmField,
        #[wasm_bindgen(unchecked_param_type = "Float64Array")] levels: JsValue,
        #[wasm_bindgen(unchecked_optional_param_type = "ContourOptions | null")] options: JsValue,
    ) -> Result<JsValue, JsValue> {
        let levels = array_args::levels(&levels)?;
        self.contours_lon_lat_with(field, &levels, &strict_options(options)?)
    }

    /// Arrows from two fields, placed on the Earth (#2201): the browser's
    /// twin of the Node addon's `projectVectors`, which draws the same pair
    /// in its own pixels. `pair` is `{ u, v, over?, spacing?, componentFrame?
    /// }`, the addon's pair: `u` and `v` each a message index, or a slice `{
    /// variable, yDim, xDim, selection }` as `decodeSlice` takes it, and
    /// `over` the field the map colors, addressed the same way.
    ///
    /// Returns `{ arrows, componentFrame, frameBasis, frameNote, pairing }`.
    /// Each arrow is `[lon, lat, eastward, northward]`: **longitude first**,
    /// as `contoursLonLat` gives a vertex, its longitude in `[-180, 180]`,
    /// and the flow there as east and north components in the field's
    /// units. A grid-relative pair (a GRIB message's flag, a CF `x_wind`, a
    /// cfgrib `GRIB_uvRelativeToGrid` of 1, or WRF's winds) has already been
    /// turned to east and north, so draw every arrow along its own bearing
    /// with your map's camera; `componentFrame` says which frame the pair
    /// was read in. `frameBasis` says what that frame rests on (`stated`,
    /// `convention`, `repaired` or `unstated`), and `frameNote`, when not
    /// `null`, is a sentence to show beside the arrows saying how it was
    /// read. A page offers a choice of frame where `frameBasis` is not
    /// `stated` and `frameNote` is set, which is where the frame is in
    /// question on the pair's grid. It keeps the choice once its user has
    /// picked a frame: the answer to a requested frame has a `frameNote` only
    /// where `u` or `v` needed a repair.
    /// `pairing` is `vectorPairing`'s answer: the arrows are drawn whichever
    /// it is, and a page says so beside them. One arrow every `spacing`
    /// cells, about 24 across the grid when it is left out or `0`, less a
    /// cell missing in either field, a still cell and a cell at a pole.
    ///
    /// Throws, in this order: a decode refusal of `u` or `v`; `unsupported`
    /// when `u` and `v` are on different grids, when `u` is not on `over`'s
    /// grid (with `over` as `A`), or when the two state different component
    /// frames; then `unsupported` for a grid with no position on a map, or
    /// with a single row or column. `invalid_option` for a key the pair does
    /// not take and an unknown `componentFrame`, and `wrong_addressing` for a
    /// message index on a variable container or a slice on a message stream.
    #[wasm_bindgen(js_name = vectorsLonLat, unchecked_return_type = "LonLatVectors")]
    pub fn vectors_lon_lat(
        &self,
        #[wasm_bindgen(unchecked_param_type = "VectorPair")] pair: JsValue,
    ) -> Result<JsValue, JsValue> {
        self.vectors_lon_lat_with(&read_vector_pair(pair)?)
    }

    /// The field as an `R32F` texture wants it: transformed by the palette's
    /// scale and **rebased by `t0`**, with the subtraction done in `f64`.
    ///
    /// Pass the same `options` you passed to `Handle.palette` — the palette
    /// is 256 entries and rebuilding it costs nothing next to the field.
    /// A shader that subtracts `t0` itself, in `f32`, loses the domain rather
    /// than the result; see `fieldglass::shader`.
    #[wasm_bindgen(js_name = shaderValues)]
    pub fn shader_values(
        &self,
        field: &WasmField,
        #[wasm_bindgen(unchecked_optional_param_type = "PaletteOptions | null")] options: JsValue,
    ) -> Result<js_sys::Float32Array, JsValue> {
        let options: PaletteOptions = strict_options(options)?;
        let palette = self
            .session()?
            .palette(&*field.field()?, &options)
            .map_err(throw)?;
        let values = fieldglass::shader_values(&*field.field()?, &palette);
        Ok(js_sys::Float32Array::from(&values[..]))
    }

    /// The mask an `R8` texture wants: the field's own mask with the cells the
    /// palette's scale excludes also cleared. Equals `field.mask()` under a
    /// linear scale; under `log10` it also drops the non-positive cells, which
    /// is what keeps the GPU and the CPU painter agreeing about them.
    #[wasm_bindgen(js_name = shaderMask)]
    pub fn shader_mask(
        &self,
        field: &WasmField,
        #[wasm_bindgen(unchecked_optional_param_type = "PaletteOptions | null")] options: JsValue,
    ) -> Result<js_sys::Uint8Array, JsValue> {
        let options: PaletteOptions = strict_options(options)?;
        let palette = self
            .session()?
            .palette(&*field.field()?, &options)
            .map_err(throw)?;
        let mask = fieldglass::shader_mask(&*field.field()?, &palette);
        Ok(js_sys::Uint8Array::from(&mask[..]))
    }
}

fn set(object: &js_sys::Object, key: &str, value: impl Into<JsValue>) -> Result<(), JsValue> {
    js_sys::Reflect::set(object, &JsValue::from_str(key), &value.into())?;
    Ok(())
}

/// A warp's output as `warp` and `warpDisplay` hand it over, with typed arrays.
fn warped_object(out: &fieldglass::Warped) -> Result<JsValue, JsValue> {
    let object = js_sys::Object::new();
    set(
        &object,
        "values",
        js_sys::Float32Array::from(&out.values[..]),
    )?;
    set(&object, "mask", js_sys::Uint8Array::from(&out.mask[..]))?;
    set(&object, "width", JsValue::from_f64(f64::from(out.width)))?;
    set(&object, "height", JsValue::from_f64(f64::from(out.height)))?;
    set(&object, "bounds", to_js(&out.bounds)?)?;
    Ok(object.into())
}

/// A painted raster as `render` and `renderDisplay` hand it over: the API's
/// `Raster`, with the bytes as a typed array rather than an array of numbers.
fn raster_object(raster: &fieldglass::Raster) -> Result<JsValue, JsValue> {
    let object = js_sys::Object::new();
    set(&object, "rgba", js_sys::Uint8Array::from(&raster.rgba[..]))?;
    set(&object, "width", JsValue::from_f64(f64::from(raster.width)))?;
    set(
        &object,
        "height",
        JsValue::from_f64(f64::from(raster.height)),
    )?;
    set(&object, "range", to_js(&raster.range)?)?;
    Ok(object.into())
}

/// A palette as `palette` and `paletteDisplay` hand it over, with the range it
/// spans (#1156).
fn palette_object(
    palette: &fieldglass::Palette,
    range: &fieldglass::ColorRange,
) -> Result<JsValue, JsValue> {
    let object = js_sys::Object::new();
    set(&object, "lut", js_sys::Uint8Array::from(&palette.lut[..]))?;
    set(&object, "t0", JsValue::from_f64(palette.t0))?;
    set(&object, "t1", JsValue::from_f64(palette.t1))?;
    // The one number the shader divides by, precomputed here so a host
    // cannot subtract two large `f64`s in JS and hand the shader a value
    // that already lost its precision.
    set(&object, "span", JsValue::from_f64(palette.t1 - palette.t0))?;
    set(&object, "scale", JsValue::from_str(palette.scale.as_str()))?;
    set(
        &object,
        "maskedRgba",
        js_sys::Uint8Array::from(&palette.masked_rgba[..]),
    )?;
    set(&object, "range", to_js(range)?)?;
    Ok(object.into())
}

/// The full field's `Stats` a display drawing call takes, as a page passes it
/// back from `field.stats()`: `null` or `undefined` is none.
fn full_stats_from_js(value: JsValue) -> Result<Option<Stats>, ReadError> {
    if value.is_undefined() || value.is_null() {
        return Ok(None);
    }
    guarded(move || {
        refuse_non_object(&value, "full-field stats")?;
        serde_wasm_bindgen::from_value(value)
            .map(Some)
            .map_err(|e| {
                throw(fieldglass::Error::invalid_option(format!(
                    "could not read the full-field stats: {e}"
                )))
            })
    })
}

/// One decoded field, owned by the caller. `FieldHandle` in JavaScript.
#[wasm_bindgen(js_name = FieldHandle)]
#[derive(Debug)]
pub struct WasmField {
    /// Shared, as the handle's session is, so an `*Async` call that was
    /// handed the field keeps its own hold until it settles, and a `close`
    /// meanwhile lets go of the field's hold only (#1085, #2288).
    field: Held<Field>,
}

impl WasmField {
    /// A handle over `field`.
    fn new(field: Field) -> Self {
        Self {
            field: Held::new(field),
        }
    }

    /// A hold on this field for an `*Async` call, or the refusal a closed
    /// one gives.
    pub(crate) fn share(&self) -> Result<Self, JsValue> {
        Ok(Self {
            field: self.field.share().ok_or_else(|| closed("field"))?,
        })
    }

    /// The field, or the refusal a closed one gives.
    fn field(&self) -> Result<Ref<'_, Field>, JsValue> {
        self.field.get().ok_or_else(|| closed("field"))
    }
}

#[wasm_bindgen(js_class = FieldHandle)]
impl WasmField {
    /// Release the field's memory now: the same as `free()`, and as `[Symbol.dispose]`, so
    /// `using` releases it at the end of its block (#1073). Any call on it
    /// afterwards throws, except `close()` itself, which is harmless twice.
    ///
    /// An `*Async` call that was handed the field before `close()` settles
    /// as it would have, and the memory goes once it has (#2288).
    pub fn close(&self) {
        self.field.release();
    }

    /// The values, as a `Float32Array` or a `Float64Array` depending on what
    /// the source supports — see the `dtype` accessor. A copy: the array does
    /// not alias linear memory.
    #[wasm_bindgen(unchecked_return_type = "Float32Array | Float64Array")]
    pub fn values(&self) -> Result<JsValue, JsValue> {
        let field = self.field()?;
        Ok(match field.values.as_f32() {
            Some(v) => js_sys::Float32Array::from(v).into(),
            // Every other width crosses as `Float64Array`: the accessor's job
            // is a lossless handoff, and `f64` is the only typed array that is
            // lossless for every width the API can hold.
            None => js_sys::Float64Array::from(&field.values.to_f64()[..]).into(),
        })
    }

    /// `"f32"` or `"f64"` — which typed array `FieldHandle.values` returned.
    #[wasm_bindgen(unchecked_return_type = "\"f32\" | \"f64\"")]
    pub fn dtype(&self) -> Result<String, JsValue> {
        Ok(if self.field()?.values.as_f32().is_some() {
            "f32".to_string()
        } else {
            "f64".to_string()
        })
    }

    /// One byte per cell: `1` present, `0` absent. A separate array rather than
    /// `NaN` in the values, because `isnan()` is unreliable on some mobile GPUs
    /// and a `NaN` poisons linear filtering in a texture.
    pub fn mask(&self) -> Result<js_sys::Uint8Array, JsValue> {
        Ok(js_sys::Uint8Array::from(&self.field()?.mask[..]))
    }

    /// Grid columns (west-to-east point count of one row).
    pub fn ni(&self) -> Result<u32, JsValue> {
        Ok(self.field()?.ni)
    }

    /// Grid rows. `values()` is `ni * nj` long, row-major.
    pub fn nj(&self) -> Result<u32, JsValue> {
        Ok(self.field()?.nj)
    }

    /// Where the field sits on the Earth: `kind`, `boundsLonlat`, `proj4`,
    /// `affine`, `periodicX`, `scan`.
    #[wasm_bindgen(unchecked_return_type = "Georef")]
    pub fn georef(&self) -> Result<JsValue, JsValue> {
        to_js(&self.field()?.georef)
    }

    /// `{ min, max, validCount }` over the present cells.
    #[wasm_bindgen(unchecked_return_type = "Stats")]
    pub fn stats(&self) -> Result<JsValue, JsValue> {
        to_js(&self.field()?.stats)
    }

    /// The parameter's name, e.g. `"Temperature"`. When no table in the crate
    /// resolves the message's parameter codes, this is `Parameter <codes>`
    /// naming the codes that went unresolved — `Parameter 209/10/0` for GRIB2,
    /// `Parameter 98/128/210` for GRIB1. See `fieldglass::api::Field` for the
    /// contract in full (#633). `null` for a GRIB2 product template that
    /// carries no parameter codes (#775).
    #[wasm_bindgen(unchecked_return_type = "string | null")]
    pub fn parameter(&self) -> Result<JsValue, JsValue> {
        Ok(nullable_text(self.field()?.parameter.as_deref()))
    }

    /// The parameter's units as the originating table states them, e.g.
    /// `"K"`. `null` when the parameter did not resolve, the table states no
    /// units for it, or the array's attributes state none (#775).
    #[wasm_bindgen(unchecked_return_type = "string | null")]
    pub fn units(&self) -> Result<JsValue, JsValue> {
        Ok(nullable_text(self.field()?.units.as_deref()))
    }

    /// `{ declared, truncatedTo }` when the values are a spectral field
    /// band-limited to what the grid carries, below the truncation the message
    /// declares (#637); `null` otherwise. Show it beside the field —
    /// "shown at T359 of T7999" — since the map is smoother than the file, and
    /// read a point's full-detail value with `Handle.probeFullDetail`.
    #[wasm_bindgen(unchecked_return_type = "SpectralTruncation | null")]
    pub fn truncation(&self) -> Result<JsValue, JsValue> {
        match &self.field()?.truncation {
            Some(t) => to_js(t),
            None => Ok(JsValue::NULL),
        }
    }
}

/// A field decoded to draw, from `Handle.decodeDisplay`, owned by the
/// caller (#1082).
///
/// Deliberately not a `FieldHandle`: above reduction zero its values are a
/// wavelet low-pass on a derived grid, so it has no `values()`, `stats()` or
/// `mask()` to measure with, and the calls that measure (`probe`, `contours`,
/// `combine`, the shader accessors) take a `FieldHandle` only. Its `reduction()`
/// is what a `FieldHandle` lacks, so neither class is assignable to the other in
/// TypeScript. Free it when you are done. `DisplayFieldHandle` in JavaScript.
#[wasm_bindgen(js_name = DisplayFieldHandle)]
#[derive(Debug)]
pub struct WasmDisplayField {
    /// Shared, as `FieldHandle`'s is (#1085, #2288).
    field: Held<DisplayField>,
}

impl WasmDisplayField {
    /// A handle over `field`.
    fn new(field: DisplayField) -> Self {
        Self {
            field: Held::new(field),
        }
    }

    /// A hold on this field for an `*Async` call, or the refusal a closed
    /// one gives.
    pub(crate) fn share(&self) -> Result<Self, JsValue> {
        Ok(Self {
            field: self.field.share().ok_or_else(|| closed("display field"))?,
        })
    }

    /// The field, or the refusal a closed one gives.
    fn field(&self) -> Result<Ref<'_, DisplayField>, JsValue> {
        self.field.get().ok_or_else(|| closed("display field"))
    }
}

#[wasm_bindgen(js_class = DisplayFieldHandle)]
impl WasmDisplayField {
    /// Release the field's memory now: the same as `free()`, and as `[Symbol.dispose]`, so
    /// `using` releases it at the end of its block (#1073). Any call on it
    /// afterwards throws, except `close()` itself, which is harmless twice.
    ///
    /// An `*Async` call that was handed the field before `close()` settles
    /// as it would have, and the memory goes once it has (#2288).
    pub fn close(&self) {
        self.field.release();
    }

    /// How many wavelet levels were discarded: `0` is the message's own field.
    pub fn reduction(&self) -> Result<u8, JsValue> {
        Ok(self.field()?.reduction)
    }

    /// Grid columns: `ceil(ni / 2^reduction)` of the message's.
    pub fn ni(&self) -> Result<u32, JsValue> {
        Ok(self.field()?.ni)
    }

    /// Grid rows: `ceil(nj / 2^reduction)` of the message's.
    pub fn nj(&self) -> Result<u32, JsValue> {
        Ok(self.field()?.nj)
    }

    /// Where the field sits: above reduction zero, the **derived** grid (every
    /// `2^reduction`-th point of the message's), never the message's own.
    #[wasm_bindgen(unchecked_return_type = "Georef")]
    pub fn georef(&self) -> Result<JsValue, JsValue> {
        to_js(&self.field()?.georef)
    }

    /// The parameter's name, as `FieldHandle.parameter`.
    #[wasm_bindgen(unchecked_return_type = "string | null")]
    pub fn parameter(&self) -> Result<JsValue, JsValue> {
        Ok(nullable_text(self.field()?.parameter.as_deref()))
    }

    /// The parameter's units, as `FieldHandle.units`.
    #[wasm_bindgen(unchecked_return_type = "string | null")]
    pub fn units(&self) -> Result<JsValue, JsValue> {
        Ok(nullable_text(self.field()?.units.as_deref()))
    }

    /// As `FieldHandle.truncation`; only a reduction-zero field has one.
    #[wasm_bindgen(unchecked_return_type = "SpectralTruncation | null")]
    pub fn truncation(&self) -> Result<JsValue, JsValue> {
        match &self.field()?.truncation {
            Some(t) => to_js(t),
            None => Ok(JsValue::NULL),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Fields;

    /// The keys `api.schema.json` gives the type `name`, sorted.
    fn schema_keys(name: &str) -> Vec<String> {
        let schema: serde_json::Value =
            serde_json::from_str(include_str!("../../fieldglass/schema/api.schema.json"))
                .expect("the schema is JSON");
        let mut keys: Vec<String> = schema["$defs"][name]["properties"]
            .as_object()
            .unwrap_or_else(|| panic!("{name} has properties in the schema"))
            .keys()
            .cloned()
            .collect();
        keys.sort();
        keys
    }

    /// `T`'s key list, sorted.
    fn listed<T: Fields>() -> Vec<String> {
        let mut keys: Vec<String> = T::FIELDS.iter().map(ToString::to_string).collect();
        keys.sort();
        keys
    }

    /// Each object this module reads key by key lists exactly the keys the
    /// schema gives its type, so a field added to the Rust struct is not
    /// refused here as unknown, and a key dropped from it is not let through
    /// (#1075). The Node addon holds its own lists the same way.
    #[test]
    fn options_fields_match_the_schema() {
        use fieldglass::{
            ContourOptions, DecodeOptions, DisplayDecodeOptions, LineRequest, MessageFilter,
            PaletteOptions, SliceRequest, WarpOptions,
        };
        let lists = [
            ("SliceRequest", listed::<SliceRequest>()),
            ("LineRequest", listed::<LineRequest>()),
            ("WarpOptions", listed::<WarpOptions>()),
            ("PaletteOptions", listed::<PaletteOptions>()),
            ("ContourOptions", listed::<ContourOptions>()),
            ("DecodeOptions", listed::<DecodeOptions>()),
            ("DisplayDecodeOptions", listed::<DisplayDecodeOptions>()),
            ("MessageFilter", listed::<MessageFilter>()),
        ];
        for (name, keys) in lists {
            assert_eq!(keys, schema_keys(name), "{name}");
        }
    }
}
