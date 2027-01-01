//! The one handle this addon exports, and the two ways to open one (#1073).
//!
//! ADR-0006 decision 1 makes every host a binding over `fieldglass::Session`,
//! and the browser module binds it as one `Handle`. This addon used to ship
//! four classes, one per container, with four sets of names for the same
//! questions. Now it ships one, and a method that both hosts have is spelt the
//! same and takes the same arguments in both: `count`, `message`, `variables`,
//! `dimensions`, `vectorPairing`, `vectorMismatch`, `leftOut`, `undrawable`, `decode`,
//! `decodeSlice`, `decodeLine`, `decodeDisplay`, `findMessages`, `messageGroups`, `variable`,
//! `format`, `addressing` and `close`.
//!
//! The rest of this handle is the extension's map pipeline, which the browser
//! module does not have: a field painted, its overlays projected and its pixels
//! probed in one raster's pixel space, from a value memo the handle keeps
//! (ADR-0011). Those methods take a `GridTarget` — a message index, a slice
//! of a variable, or two of either combined — so a GRIB file, a NetCDF file and
//! a Zarr store are drawn by the same calls. Their names are this host's own,
//! and none of them reuses a name the browser module gives a different
//! operation: the browser's `probe` reads a point, so this one's is
//! `probePixel`.
//!
//! The per-container work stays where it was, in `Grib1File`, `Grib2File`,
//! `NetcdfFile` and `ZarrStore`; this file only reads the arguments, picks
//! the container and maps the error. An API refusal crosses as a JS `Error`
//! with `code` set, as on the browser module.
//!
//! # Reserved for the async layer
//!
//! Everything here is synchronous, and stays so: the bytes-in path is the
//! primary one (ADR-0005). The asynchronous layer (#1085) is to be added beside
//! it under names reserved now, so it lands without renaming anything:
//! `load(source, { signal })` beside `open(bytes)`, and `<name>Async` beside
//! each long call, taking the same arguments and a trailing `{ signal }`.
//! `tools/check_js_api.py` fails while either host declares one of them early.

use super::*;
use crate::off_thread::Calls;
use fieldglass::{
    Addressing, DecodeOptions, Error, LineRequest, MessageFilter, PaletteSubject, SliceRequest,
    SourceFormat, VariableInfo,
};
use napi::JsValue;
use napi::bindgen_prelude::{
    ClassInstance, Float64ArraySlice, FromNapiValue, Function, Object, Uint8Array,
    Uint32ArraySlice, Unknown,
};
use std::sync::{Arc, Mutex, PoisonError, RwLock, RwLockReadGuard};

/// Open a GRIB1, GRIB2, NetCDF or GeoTIFF file, or a Zarr store zipped into
/// one file (`.zarr.zip`, #2066), from its bytes. The format is detected from
/// the bytes; `detectBytes` answers the same question without opening.
///
/// The bytes are copied; the caller may reuse its buffer at once.
#[napi]
pub fn open(env: Env, bytes: Uint8Array) -> napi::Result<Handle> {
    Handle::from_vec(bytes.to_vec()).map_err(|e| e.throw(&env))
}

/// Decode a GRIB2 message to **draw** from the start of it: `bytes` hold
/// sections 0 to 6 and some prefix of section 7, as a download streaming the
/// message has them (#1785). `options` is `decodeDisplay`'s, `{ reduction?,
/// dtype? }`.
///
/// For a JPEG 2000 message the field is at `reduction` when the bytes reach
/// that level, and otherwise at the finest coarser level they hold in full:
/// its `reduction()` says which, so a larger one than asked for means the rest
/// has not arrived. It is what `Handle.decodeDisplay` gives for the whole
/// message at that level, and any handle's `renderDisplayGrid` draws it. Bytes
/// that hold the whole message are `decodeDisplay` of it.
///
/// Throws with `code: "unsupported"` for a partial message with no coarse
/// field, whatever `reduction` asks (a packing other than JPEG 2000, a bitmap,
/// a reduced grid, or a grid family with no coarse grid), and for bytes that
/// serve no level yet: wait for the whole message and decode that. Throws
/// with `code: "unsupported"` too for a JPEG 2000 codestream that uses a
/// feature the codec does not implement, or is past its size limits: the
/// whole message gives the same answer, so don't wait for it. Throws with
/// `code: "unsupported_format"` for bytes that are not a GRIB message, and
/// with `code: "decode"` for a GRIB2 message that ends before section 7, is
/// damaged in sections 0 to 6, or holds a codestream that is broken as far
/// as it goes. A GRIB1 message has no prefix decode,
/// so a partial one throws `decode` as well.
#[napi(js_name = "decodeDisplayPrefix")]
pub fn decode_display_prefix_for_js(
    env: Env,
    bytes: Uint8Array,
    #[napi(ts_arg_type = "DisplayDecodeOptions | null")] options: Option<Unknown<'_>>,
) -> napi::Result<DisplayGrid> {
    let throw = |e: RenderError| e.throw(&env);
    let options = object_arg_or_absent(&env, options, "options object").map_err(throw)?;
    decode_display_prefix(bytes.to_vec(), options).map_err(throw)
}

/// Open the Zarr store rooted at the directory `path` (#659).
///
/// The browser module's `openStore` takes the store's objects, which a page
/// fetched; this one reads them from the directory. A directory holding none
/// of `zarr.json`, `.zmetadata`, `.zgroup` or `.zarray` is refused as not a
/// store rather than opened empty.
#[napi]
pub fn open_store(env: Env, path: String) -> napi::Result<Handle> {
    Handle::from_store(path).map_err(|e| e.throw(&env))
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
/// `fieldglass::default_palette`'s answer, as the browser module's
/// `defaultPalette` gives it. Apply it where the user has not chosen:
/// `colormap` when the panel names none, and `rangeMin`, `rangeMax` and
/// `rangeCenter` when it gives no end and no center. Throws `invalid_option`
/// for a `combineOp` that is not one of `combineOps()`'s tags, a key the
/// subject does not take, or a subject that is not an object. `{}` is a
/// subject with nothing known, and answers `null`.
#[napi(js_name = "defaultPalette", ts_return_type = "PaletteDefault | null")]
pub fn default_palette_for_js(
    env: Env,
    #[napi(ts_arg_type = "PaletteSubject")] subject: serde_json::Value,
) -> napi::Result<serde_json::Value> {
    default_palette(subject).map_err(|e| e.throw(&env))
}

/// See `default_palette_for_js`.
pub(crate) fn default_palette(
    subject: serde_json::Value,
) -> Result<serde_json::Value, RenderError> {
    refuse_unknown_keys(&subject, PALETTE_SUBJECT_FIELDS)?;
    let subject: PaletteSubject = read_request(subject, "palette subject")?;
    to_js(serde_json::to_value(fieldglass::default_palette(&subject)?))
}

/// Whether a directory looks like a Zarr store, without opening it — what a
/// folder picker asks so it can refuse in its own words. The `.zarr` suffix is
/// a convention and is **not** what this checks.
#[napi]
pub fn is_store(path: String) -> bool {
    ZarrStore::is_store(path)
}

/// Make `close` the `[Symbol.dispose]` of each class here, so `using` releases
/// a handle at the end of its block (#1073).
///
/// napi-rs names methods by string only, so the symbol is set on the
/// prototypes once the classes are registered. A runtime without
/// `Symbol.dispose` gets nothing set, and `close()` works there as everywhere.
#[napi(module_exports)]
pub fn wire_dispose(exports: Object, env: Env) -> napi::Result<()> {
    // `Symbol` and a class are functions, which a typed `Object` read refuses;
    // `ToObject` on a function is the function itself.
    let symbol: Unknown = env.get_global()?.get_named_property("Symbol")?;
    let dispose: Unknown = symbol.coerce_to_object()?.get_named_property("dispose")?;
    if dispose.get_type()? != napi::ValueType::Symbol {
        return Ok(());
    }
    for class in ["Handle", "DisplayGrid"] {
        // Skipped rather than failed on: the addon loading matters more than
        // `using` working, and `close()` is there either way.
        let constructor: Unknown = exports.get_named_property(class)?;
        if constructor.get_type()? != napi::ValueType::Function {
            continue;
        }
        let mut prototype: Object = constructor
            .coerce_to_object()?
            .get_named_property("prototype")?;
        let close: Unknown = prototype.get_named_property("close")?;
        if close.get_type()? != napi::ValueType::Function {
            continue;
        }
        prototype.set_property(dispose, close)?;
    }
    Ok(())
}

/// An open container: a GRIB file, a NetCDF file or a Zarr store.
///
/// Ask `addressing` first, as on the browser module: a GRIB
/// file is a stream of messages, addressed by index, and a NetCDF file or a
/// store holds variables, addressed by a slice. A message question asked of a
/// variable container, or the reverse, is refused with `code:
/// "wrong_addressing"` naming the call to make instead when there is one, by
/// its name on this `Handle`, in its message and in `instead`; `called` is the
/// call made.
///
/// Call `close()`, or open it with `using`, to release the file and its memos
/// before the garbage collector would.
#[napi]
#[derive(Debug)]
pub struct Handle {
    /// `None` once closed. Shared with the calls running off the host's
    /// thread (the `*Async` methods and `runOffThread`, #1527). `close` takes `&self`, so it works
    /// while one runs: it lets go of this
    /// handle's share at once, and the call in flight finishes on its own.
    /// `attachGrid`, the one writer, refuses with `busy` while a call holds
    /// a share (#2329).
    /// The mutex is held only to take or copy the share, never during a call.
    ///
    /// Never take the read lock while this thread already holds it: std's
    /// `RwLock` lets a waiting writer (`attachGrid`) in first, so the second
    /// read would wait on the writer, which waits on the first read. Each
    /// twin below takes it once, through [`inner`](Self::inner), and calls
    /// no other twin while it holds it.
    inner: Mutex<Option<Arc<RwLock<Inner>>>>,
    /// The calls made on this handle that have not settled, which
    /// `abortCalls` stops (#2288). A share for a call has its own, empty.
    pub(crate) calls: Calls,
}

/// The container a handle holds.
#[derive(Debug)]
enum Inner {
    Grib1(Grib1File),
    Grib2(Grib2File),
    // Boxed: a NetCDF file carries its header reader beside its store.
    Netcdf(Box<NetcdfFile>),
    Zarr(ZarrStore),
}

/// A handle's container, shared: what one call reads through. Read it within
/// the statement or block that asked for it.
struct Shared(Arc<RwLock<Inner>>);

impl Shared {
    /// The container, held for reading.
    fn read(&self) -> RwLockReadGuard<'_, Inner> {
        // A panic under the lock leaves nothing half-changed: only
        // `attachGrid` writes, and `Session::attach_grid` stages before it
        // keeps.
        self.0.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// A GRIB container's message stream, held for reading. Only on a
    /// container [`Handle::messages`] has checked.
    fn stream(&self) -> Stream<'_> {
        Stream(self.read())
    }
}

/// A GRIB handle's container, held for reading: its message stream.
struct Stream<'a>(RwLockReadGuard<'a, Inner>);

impl std::ops::Deref for Stream<'_> {
    type Target = MessageStream;

    fn deref(&self) -> &MessageStream {
        match &*self.0 {
            Inner::Grib1(h) => &h.stream,
            Inner::Grib2(h) => &h.stream,
            // `messages` makes one of a GRIB file only.
            Inner::Netcdf(_) | Inner::Zarr(_) => unreachable!("a stream of a GRIB file"),
        }
    }
}

/// A container, shared as [`Handle::inner`] holds it.
fn shared(inner: Inner) -> Mutex<Option<Arc<RwLock<Inner>>>> {
    Mutex::new(Some(Arc::new(RwLock::new(inner))))
}

/// A field a pipeline call draws: a message index, or one slice of a variable.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum GridField {
    /// A message of a GRIB file.
    Message(u32),
    /// A slice of a NetCDF or Zarr variable.
    Slice(SliceRequest),
}

/// What a pipeline call draws: one field, or two combined cell by cell.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum GridTarget {
    /// One field.
    One(GridField),
    /// `a` combined with `b` under `op`, a `value` tag from `combineOps()`.
    Combined {
        a: GridField,
        b: GridField,
        op: String,
    },
}

/// The arrays an overlay projects: flat `[lat, lon, …]` and how many points
/// each ring has.
//
// Borrowed views rather than napi's owned `Float64Array` and `Uint32Array`.
// The owned types make a slice from whatever data pointer the engine hands
// over, and Electron hands an empty array over with one that is not aligned
// for its element type: a slice of it is undefined behavior, which a debug
// build aborts on (#1247). The views make an empty one from an aligned
// dangling pointer instead.
#[napi(object, object_to_js = false)]
pub struct Polylines<'env> {
    /// Flat `[lat0, lon0, lat1, lon1, …]`, in degrees.
    #[napi(ts_type = "Float64Array")]
    pub latlon: Float64ArraySlice<'env>,
    /// How many points each ring holds, so `sum(ringLengths) * 2 ===
    /// latlon.length`.
    #[napi(ts_type = "Uint32Array")]
    pub ring_lengths: Uint32ArraySlice<'env>,
}

/// Lengths rather than the coordinates, as the other typed-array DTOs print.
impl std::fmt::Debug for Polylines<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Polylines")
            .field("latlon.len", &self.latlon.len())
            .field("ring_lengths.len", &self.ring_lengths.len())
            .finish()
    }
}

/// How contours are spaced (#238).
#[napi(object)]
#[derive(Debug)]
pub struct ContourSpacing {
    /// A manual spacing between levels; left out, about eight round levels over
    /// the range painted.
    pub interval: Option<f64>,
}

/// Two fields drawn as arrows (#241), and how: two messages of a GRIB file, or
/// two slices of a NetCDF or Zarr file (#1048).
#[napi(object)]
#[derive(Debug)]
pub struct VectorPair {
    /// The field holding the eastward (or grid-`x`) component: a message
    /// index, or a slice `{ variable, yDim, xDim, selection }`.
    #[napi(ts_type = "GridField")]
    pub u: serde_json::Value,
    /// The field holding the northward (or grid-`y`) component, addressed as
    /// `u` is.
    #[napi(ts_type = "GridField")]
    pub v: serde_json::Value,
    /// The field the map colors, which the arrows are drawn over (#1048),
    /// addressed as `u` is: for a combined map, its `a`. Given, `u` must line
    /// up with it cell for cell, and a pair on another grid is refused in the
    /// words a refused combine uses. Left out, nothing is asked of the map.
    #[napi(ts_type = "GridField")]
    pub over: Option<serde_json::Value>,
    /// Grid cells between arrows; left out, a spacing for about forty arrows
    /// across the raster.
    pub spacing: Option<u32>,
    /// Overrides the component frame the pair states: `"grid_relative"` along
    /// the grid's own axes, `"earth_relative"` east and north. Left out, the
    /// pair's own is used. Any other name throws `invalid_option`, with the
    /// nearest suggested.
    pub component_frame: Option<String>,
}

/// The two image axes of a variable, without a position on the rest: all that
/// placing a slice needs.
#[napi(object)]
#[derive(Debug)]
pub struct SliceAxes {
    /// Which variable, as `variables()` numbers it.
    pub variable: u32,
    /// Which of its axes runs down the rows.
    pub y_dim: u32,
    /// Which of its axes runs across the columns.
    pub x_dim: u32,
}

impl Handle {
    /// A handle over the Zarr store at directory `path`, with the engine's
    /// refusal kept. See `open_store`.
    pub(crate) fn from_store(path: String) -> Result<Self, RenderError> {
        Ok(Handle {
            inner: shared(Inner::Zarr(ZarrStore::from_directory(path)?)),
            calls: Calls::default(),
        })
    }

    /// A handle over `bytes`, for callers that are not JavaScript: the
    /// detection and the per-format open, with the engine's refusal kept.
    pub(crate) fn from_vec(bytes: Vec<u8>) -> Result<Self, RenderError> {
        let inner = match fieldglass::detect_from_bytes(&bytes) {
            fieldglass::Format::Grib1 => Inner::Grib1(Grib1File::from_vec(bytes)?),
            fieldglass::Format::Grib2 => Inner::Grib2(Grib2File::from_vec(bytes)?),
            fieldglass::Format::NetCdf => Inner::Netcdf(Box::new(NetcdfFile::from_vec(bytes)?)),
            // Variables, as a store's are, so it takes the store's handle
            // over the session (#1980).
            fieldglass::Format::GeoTiff => Inner::Zarr(ZarrStore::from_session(
                fieldglass::Session::open(bytes).into_refusal()?,
            )),
            // A zipped Zarr store (#2066): a store, so the store's handle.
            fieldglass::Format::Zip => Inner::Zarr(ZarrStore::from_session(
                fieldglass::Session::open(bytes).into_refusal()?,
            )),
            // A BUFR file (#1997): a session addressed by features, held in
            // the handle that holds a session, as a GeoTIFF's is. The
            // session answers `addressing` and refuses every call of the
            // other two modes itself.
            fieldglass::Format::Bufr => Inner::Zarr(ZarrStore::from_session(
                fieldglass::Session::open(bytes).into_refusal()?,
            )),
            // Asked of the session so the refusal is the one every host gives
            // for the same bytes, with its `unsupported_format` code.
            _ => {
                return Err(match fieldglass::Session::open(bytes) {
                    Err(e) => e.into(),
                    Ok(_) => Error::UnsupportedFormat {
                        detail: "a container this host does not open".to_string(),
                    }
                    .into(),
                });
            }
        };
        Ok(Self {
            inner: shared(inner),
            calls: Calls::default(),
        })
    }

    /// How many warps this handle has planned (#1233): what a test counts to
    /// hold that a repaint which changes only the colors, or the field on the
    /// same grid, does not warp again.
    #[cfg(test)]
    pub(crate) fn plans_made(&self) -> u64 {
        match &*self.held().read() {
            Inner::Grib1(h) => h.stream.warps.plans_made(),
            Inner::Grib2(h) => h.stream.warps.plans_made(),
            Inner::Netcdf(f) => f
                .listed()
                .expect("a NetCDF file with variables")
                .warps
                .plans_made(),
            Inner::Zarr(h) => h.warps.plans_made(),
        }
    }

    /// How many pixel probes this handle answered from its kept warp plan
    /// (#1313).
    #[cfg(test)]
    pub(crate) fn probes_served(&self) -> u64 {
        match &*self.held().read() {
            Inner::Grib1(h) => h.stream.warps.probes_served(),
            Inner::Grib2(h) => h.stream.warps.probes_served(),
            Inner::Netcdf(f) => f
                .listed()
                .expect("a NetCDF file with variables")
                .warps
                .probes_served(),
            Inner::Zarr(h) => h.warps.probes_served(),
        }
    }

    /// How many targets this handle built for probes, overlays, contours and
    /// arrows no kept plan served (#1370, #1382).
    #[cfg(test)]
    pub(crate) fn targets_built(&self) -> u64 {
        match &*self.held().read() {
            Inner::Grib1(h) => h.stream.warps.targets_built(),
            Inner::Grib2(h) => h.stream.warps.targets_built(),
            Inner::Netcdf(f) => f
                .listed()
                .expect("a NetCDF file with variables")
                .warps
                .targets_built(),
            Inner::Zarr(h) => h.warps.targets_built(),
        }
    }

    /// The store a store's handle holds, for a test that compares it with
    /// another; panics on any other container.
    #[cfg(test)]
    pub(crate) fn with_zarr_store<R>(&self, read: impl FnOnce(&ZarrStore) -> R) -> R {
        match &*self.held().read() {
            Inner::Zarr(h) => read(h),
            _ => panic!("not a Zarr handle"),
        }
    }

    /// How many Zarr slices this handle has decoded (#1273): what a test counts
    /// to hold that a repaint of a slice already read decodes nothing.
    #[cfg(test)]
    pub(crate) fn zarr_decodes_made(&self) -> u64 {
        match &*self.held().read() {
            Inner::Zarr(h) => h.decodes.load(std::sync::atomic::Ordering::Relaxed),
            _ => panic!("not a Zarr handle"),
        }
    }

    /// Shrink a handle's value-memo budget to `cells`, so a test can hold
    /// slices or messages larger than it without millions of cells (#1319).
    #[cfg(test)]
    pub(crate) fn set_memo_cells(&self, cells: usize) {
        match &*self.held().read() {
            Inner::Zarr(h) => h.slices.lock().expect("slice memo mutex").cells = cells,
            Inner::Netcdf(f) => {
                let h = f.listed().expect("a NetCDF file with variables");
                h.slices.lock().expect("slice memo mutex").cells = cells;
            }
            Inner::Grib1(h) => h.stream.values.lock().expect("value memo mutex").cells = cells,
            Inner::Grib2(h) => h.stream.values.lock().expect("value memo mutex").cells = cells,
        }
    }

    /// How many entries the value memo holds pinned, and how many reads it has
    /// answered (#1319): what a test reads to hold when the pin is released and
    /// that a display read the kept entry.
    #[cfg(test)]
    pub(crate) fn memo_state(&self) -> (usize, u64) {
        match &*self.held().read() {
            Inner::Zarr(h) => {
                let m = h.slices.lock().expect("slice memo mutex");
                (m.pair.len(), m.hits)
            }
            Inner::Netcdf(f) => {
                let h = f.listed().expect("a NetCDF file with variables");
                let m = h.slices.lock().expect("slice memo mutex");
                (m.pair.len(), m.hits)
            }
            Inner::Grib1(h) => {
                let m = h.stream.values.lock().expect("value memo mutex");
                (m.pair.len(), m.hits)
            }
            Inner::Grib2(h) => {
                let m = h.stream.values.lock().expect("value memo mutex");
                (m.pair.len(), m.hits)
            }
        }
    }

    /// How many GRIB messages this handle has decoded or synthesized (#1803).
    #[cfg(test)]
    pub(crate) fn grib_decodes_made(&self) -> u64 {
        let shared = self
            .messages("a_test", "decode_slice")
            .expect("a GRIB handle");
        let stream = shared.stream();
        stream.decodes.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Panic while holding a GRIB handle's value memo, poisoning it: what
    /// `off_thread`'s panic test runs.
    #[cfg(test)]
    pub(crate) fn panic_holding_value_memo(&self) -> ! {
        let shared = self
            .messages("a_test", "decode_slice")
            .expect("a GRIB handle");
        let stream = shared.stream();
        let _held = stream.values.lock();
        panic!("a test panic holding the value memo");
    }

    /// How many messages a GRIB handle's value memo holds (#1803).
    #[cfg(test)]
    pub(crate) fn memo_len(&self) -> usize {
        let shared = self
            .messages("a_test", "decode_slice")
            .expect("a GRIB handle");
        let stream = shared.stream();
        stream
            .values
            .lock()
            .expect("value memo mutex")
            .entries
            .len()
    }

    /// How many NetCDF planes this handle has decoded (#1319).
    #[cfg(test)]
    pub(crate) fn netcdf_decodes_made(&self) -> u64 {
        match &*self.held().read() {
            Inner::Netcdf(f) => f
                .listed()
                .expect("a NetCDF file with variables")
                .decodes
                .load(std::sync::atomic::Ordering::Relaxed),
            _ => panic!("not a NetCDF handle"),
        }
    }

    /// The container, shared, or the refusal a closed handle gives. Its read
    /// guard is not to be taken again while one is alive (see [`Handle`]).
    fn inner(&self) -> Result<Shared, RenderError> {
        // Nothing panics while the mutex is held: it only copies a pointer.
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|inner| Shared(Arc::clone(inner)))
            .ok_or_else(|| RenderError::from(Error::closed("handle")))
    }

    /// [`inner`](Self::inner) of an open handle, for a test.
    #[cfg(test)]
    fn held(&self) -> Shared {
        self.inner().expect("an open handle")
    }

    /// The handle a call off the host's thread works through: this one's
    /// container, shared, so a `close` while it runs frees nothing under it.
    pub(crate) fn share(&self) -> Result<Self, RenderError> {
        let Shared(inner) = self.inner()?;
        Ok(Self {
            inner: Mutex::new(Some(inner)),
            calls: Calls::default(),
        })
    }

    /// A GRIB handle's container, shared, whose stream [`Shared::stream`]
    /// reads; or the refusal `called` gets on a variable container, naming
    /// `instead`, as `Session` refuses it.
    fn messages(&self, called: &str, instead: &str) -> Result<Shared, RenderError> {
        let shared = self.inner()?;
        let mode = mode_of(&shared.read());
        let instead = instead_in(&mode, instead);
        if mode == Addressing::Messages {
            Ok(shared)
        } else {
            Err(RenderError::from(wrong_addressing(
                mode,
                called,
                Some(instead),
            )))
        }
    }
}

/// How the container `inner` holds is addressed: a store's handle holds a
/// GeoTIFF's, a zipped store's or a BUFR file's session too, so it is asked.
fn mode_of(inner: &Inner) -> Addressing {
    match inner {
        Inner::Grib1(_) | Inner::Grib2(_) => Addressing::Messages,
        Inner::Netcdf(_) => Addressing::Variables,
        Inner::Zarr(h) => h.session.addressing(),
    }
}

/// The call to make instead of a message call, `instead` being the one a
/// container of variables takes, in a session addressed by `mode`. A BUFR
/// file's (#1997) are `Session`'s own: `report_messages` for a listing and
/// `report` for a field.
fn instead_in<'a>(mode: &Addressing, instead: &'a str) -> &'a str {
    match mode {
        Addressing::Features if matches!(instead, "variables" | "variable") => "report_messages",
        Addressing::Features => "report",
        _ => instead,
    }
}

/// `Error::wrong_addressing` for a handle in `mode`.
///
/// The calls are named as `Session` names them, snake_case, as every refusal
/// `Session` raises itself does: `throw` names them as JavaScript does, for
/// both, so there is one rule (#2144).
fn wrong_addressing(mode: Addressing, called: &str, instead: Option<&str>) -> Error {
    Error::wrong_addressing(mode, called, instead)
}

/// What a message stream says for a call that reads along a variable's axes,
/// worded as `Session`'s refusal of `decode_line` is, which the browser
/// module throws.
const NO_AXES: &str = "a message has no axes to read along";

/// The refusal `called` gets for a target of the wrong kind: a slice asked of
/// a message stream, or a message index asked of a variable container. The
/// call is right, so there is no other call to make; the hint says what to
/// pass.
fn wrong_target(inner: &Inner, called: &str) -> RenderError {
    let mode = mode_of(inner);
    let hint = match mode {
        Addressing::Messages => {
            "pass a message index, not a slice { variable, yDim, xDim, selection }"
        }
        Addressing::Variables => {
            "pass a slice { variable, yDim, xDim, selection }, not a message index"
        }
        // A BUFR file's reports (#1997) are neither.
        _ => "this session holds reports, which have no map target",
    };
    RenderError::from(wrong_addressing(mode, called, None).with_hint(hint))
}

/// An argument that did not read is the caller's to fix: `invalid_option`.
fn unreadable(what: &str, e: &dyn std::fmt::Display) -> RenderError {
    Error::invalid_option(format!("could not read the {what}: {e}")).into()
}

/// A byte limit JavaScript passed as a number: a whole number from 0 to
/// `Number.MAX_SAFE_INTEGER`, applied as given. Anything else is refused as
/// `invalid_option`, never wrapped, rounded or clamped: napi's `u32` takes a
/// number through `ToUint32`, which sent 2^32 to 0 and `NaN` to 0 (#2210).
fn byte_limit(limit: f64) -> Result<u64, RenderError> {
    const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
    if limit.fract() == 0.0 && (0.0..=MAX_SAFE_INTEGER).contains(&limit) {
        // A whole number in range: the cast is exact. (-0 is 0.)
        Ok(limit as u64)
    } else {
        Err(Error::invalid_option(format!(
            "`readLimit` is {limit}, not a whole number of bytes from 0 to 2^53 - 1"
        ))
        .into())
    }
}

/// An argument that must be an object: `Ok(None)` when left out or `null`, and
/// refused as `invalid_option` when it is anything but an object.
///
/// A serde-derived struct also reads from a JSON array, field by field, where
/// `deny_unknown_fields` never applies: `["f64"]` would read as decode options
/// here and be refused by the browser module. Every options object and request
/// this handle reads goes through this first (#1073).
///
/// Both hosts do the same: an array, a string or a number is `invalid_option`,
/// and `null` or `undefined` is the default (#1210). A typed array as the
/// argument itself never gets this far: [`object_arg`] and [`target_arg`]
/// refuse it while it is still a JavaScript value (#1239).
pub(crate) fn object_or_absent(
    value: Option<serde_json::Value>,
    what: &str,
) -> Result<Option<serde_json::Value>, RenderError> {
    match value {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(v) if v.is_object() => Ok(Some(v)),
        Some(_) => Err(unreadable(what, &"it is not an object")),
    }
}

/// What `Object.prototype.toString` calls a value: `[object ArrayBuffer]`,
/// `[object SharedArrayBuffer]`, `[object Object]` and so on.
///
/// The name holds for a value made in another realm (a `vm` context, an
/// iframe), where `instanceof` does not. It is how both hosts recognize a
/// `SharedArrayBuffer`, which no napi check names: `napi_is_arraybuffer` is
/// false for one (#1242).
fn brand(env: &Env, value: Unknown<'_>) -> napi::Result<String> {
    let object: Function<'_, (), Unknown<'_>> = env.get_global()?.get_named_property("Object")?;
    let prototype: Object<'_> = object.get_named_property("prototype")?;
    let to_string: Function<'_, (), String> = prototype.get_named_property("toString")?;
    to_string.apply(value, ())
}

/// Whether a JavaScript value is binary data: a typed array (a Node `Buffer`
/// is one), a `DataView`, an `ArrayBuffer` or a `SharedArrayBuffer`.
///
/// napi reads each into `serde_json` as an object keyed `"0"`, `"1"`, … or as
/// one with no keys at all, and into a `#[napi(object)]` struct as one whose
/// fields are all missing. Past that read, `new Uint8Array(1)` and `{ 0: 0 }`
/// are the same value, so the question is asked before it (#1239). The two
/// buffers are named by [`brand`] as well as by napi's own check, as the
/// browser module names them, so the hosts refuse the same values (#1242).
fn is_binary(env: &Env, value: Unknown<'_>) -> napi::Result<bool> {
    if value.is_typedarray()? || value.is_dataview()? || value.is_arraybuffer()? {
        return Ok(true);
    }
    if value.get_type()? != napi::ValueType::Object {
        return Ok(false);
    }
    Ok(matches!(
        brand(env, value)?.as_str(),
        "[object ArrayBuffer]" | "[object SharedArrayBuffer]"
    ))
}

/// Read an object argument, refusing what is not one before napi reads it
/// into `T` (#1239).
///
/// The option types ignore keys they do not name, so a typed array read as an
/// object was the defaults: `decode(0, new Uint8Array(1))` decoded at `auto`,
/// where the browser module refuses it. Once napi has read it, a typed array
/// and `{ 0: 0 }` are the same value, so the check is made here, on the
/// argument as napi hands it over.
///
/// So this refuses what the browser module's `refuse_non_object` refuses: a
/// value that is not an object, an array, and binary data ([`is_binary`]).
/// Each is `invalid_option` with the same words, `it is not an object`. Only
/// the top level is checked: a value inside a request is the request type's
/// to refuse.
///
/// A `GridTarget` or `GridField` may be a message index, a number, so it is
/// read by [`target_arg`] instead.
pub(crate) fn object_arg<T: FromNapiValue>(
    env: &Env,
    value: Unknown<'_>,
    what: &str,
) -> Result<T, RenderError> {
    if value.get_type()? != napi::ValueType::Object || value.is_array()? || is_binary(env, value)? {
        return Err(unreadable(what, &"it is not an object"));
    }
    Ok(T::from_unknown(value)?)
}

/// Every key an options object reads, as JavaScript spells it (#1075).
///
/// napi-rs reads an object by asking it for each field the type declares, so
/// a key the type does not declare is never seen: `flipY: true` beside the
/// `orientation` that replaced it painted north up, and `scale` for
/// `scaleMode` painted linear. [`strict_object_arg`] checks the keys against
/// this list first. `options_fields_match_the_declarations` holds each list to
/// the type's own declaration in `index.d.ts`.
pub(crate) trait Fields {
    /// The keys, in declaration order.
    const FIELDS: &'static [&'static str];
}

impl Fields for ContourSpacing {
    const FIELDS: &'static [&'static str] = &["interval"];
}

impl Fields for VectorPair {
    const FIELDS: &'static [&'static str] = &["u", "v", "over", "spacing", "componentFrame"];
}

/// The keys of a decode options object, which serde reads (#1075). Checked
/// here rather than by the type's `deny_unknown_fields` so the refusal is
/// worded as the browser module words it, by `Error::unknown_option`.
pub(crate) const DECODE_OPTIONS_FIELDS: &[&str] = &["dtype"];

/// The keys of a display decode options object, as [`DECODE_OPTIONS_FIELDS`].
pub(crate) const DISPLAY_DECODE_OPTIONS_FIELDS: &[&str] = &["reduction", "dtype"];

/// The keys of a combined line, `{ a, b, op, readB }` (#1208, #1075).
const COMBINED_LINE_FIELDS: &[&str] = &["a", "b", "op", "readB"];

/// Refuse a key of a JSON options object that `accepted` does not list, as
/// [`strict_object_arg`] refuses one napi reads itself.
pub(crate) fn refuse_unknown_keys(
    value: &serde_json::Value,
    accepted: &[&'static str],
) -> Result<(), RenderError> {
    if let serde_json::Value::Object(map) = value
        && let Some(key) = map.keys().find(|key| !accepted.contains(&key.as_str()))
    {
        return Err(Error::unknown_option(key, accepted).into());
    }
    Ok(())
}

/// [`object_arg`] for an options type, refusing a key it does not read, as
/// `fieldglass::Error::unknown_option` words it, with its `invalid_option`
/// code. The browser module refuses the same keys the same way.
pub(crate) fn strict_object_arg<T: FromNapiValue + Fields>(
    env: &Env,
    value: Unknown<'_>,
    what: &str,
) -> Result<T, RenderError> {
    if value.get_type()? == napi::ValueType::Object && !value.is_array()? && !is_binary(env, value)?
    {
        let object = napi::bindgen_prelude::Object::from_unknown(value)?;
        let keys = napi::bindgen_prelude::Object::keys(&object)?;
        if let Some(key) = keys.iter().find(|key| !T::FIELDS.contains(&key.as_str())) {
            return Err(fieldglass::Error::unknown_option(key, T::FIELDS).into());
        }
    }
    object_arg(env, value, what)
}

/// [`object_arg`] for an argument that may be left out. napi reads `null` and
/// `undefined` as `None` before this is asked, so they stay the default.
pub(crate) fn object_arg_or_absent<T: FromNapiValue>(
    env: &Env,
    value: Option<Unknown<'_>>,
    what: &str,
) -> Result<Option<T>, RenderError> {
    value.map(|value| object_arg(env, value, what)).transpose()
}

/// Read a `GridTarget` or `GridField` argument into JSON, refusing binary data
/// before it becomes JSON (#1239).
///
/// A target is a message index or an object, so unlike [`object_arg`] this
/// lets a number, and anything else that is not binary, through to the
/// target's own reading and its own refusals. Binary data ([`is_binary`]) is
/// refused as `invalid_option`. A `Buffer` used to fail inside napi's own
/// conversion, with napi's code.
pub(crate) fn target_arg(
    env: &Env,
    value: Unknown<'_>,
    what: &str,
) -> Result<serde_json::Value, RenderError> {
    if is_binary(env, value)? {
        return Err(unreadable(
            what,
            &"binary data is neither a message index nor a slice { variable, yDim, xDim, \
              selection }",
        ));
    }
    Ok(serde_json::Value::from_unknown(value)?)
}

/// [`target_arg`] for a target that may name, as `fileB`, the handle its `b`
/// is read from (#1070): the target without that key, and the handle, shared
/// as a call off the host's thread shares its own.
///
/// `fileB` is taken only beside `a`, `b` and `op`. Anything but a `Handle` there
/// is refused as `invalid_option`; `null` and `undefined` are the target's own
/// handle, as left out.
pub(crate) fn target_with_file(
    env: &Env,
    value: Unknown<'_>,
    what: &str,
) -> Result<(serde_json::Value, Option<Handle>), RenderError> {
    let is_object = value.get_type()? == napi::ValueType::Object
        && !value.is_array()?
        && !is_binary(env, value)?;
    if !is_object {
        return Ok((target_arg(env, value, what)?, None));
    }
    let object = Object::from_unknown(value)?;
    let keys = Object::keys(&object)?;
    if !keys.iter().any(|k| k == "fileB") {
        return Ok((target_arg(env, value, what)?, None));
    }
    let named: Unknown<'_> = object.get_named_property("fileB")?;
    let file_b = match named.get_type()? {
        napi::ValueType::Undefined | napi::ValueType::Null => None,
        napi::ValueType::Object => match ClassInstance::<Handle>::from_unknown(named) {
            Ok(handle) => Some(handle.share()?),
            Err(_) => return Err(unreadable(what, &NOT_A_HANDLE)),
        },
        _ => return Err(unreadable(what, &NOT_A_HANDLE)),
    };
    // The rest of the target, read as one without `fileB` is: a handle is no
    // JSON, and the caller's object is left as it was.
    let mut rest = Object::new(env)?;
    for key in keys.iter().filter(|k| *k != "fileB") {
        let v: Unknown<'_> = object.get_named_property(key)?;
        rest.set_named_property(key, v)?;
    }
    let target = target_arg(env, rest.to_unknown(), what)?;
    if file_b.is_some() && !matches!(grid_target(target.clone())?, GridTarget::Combined { .. }) {
        return Err(unreadable(
            what,
            &"`fileB` names the file a combined target's `b` is read from, and a single \
              field has no `b`",
        ));
    }
    Ok((target, file_b))
}

/// What a `fileB` that is not a handle is refused with.
const NOT_A_HANDLE: &str = "`fileB` is the `Handle` that `b` is read from";

/// Read decode options the way the browser module does: `null` or left out is
/// the default, and anything but an object is refused.
fn decode_options(value: Option<serde_json::Value>) -> Result<DecodeOptions, RenderError> {
    match object_or_absent(value, "options object")? {
        None => Ok(DecodeOptions::default()),
        Some(v) => {
            refuse_unknown_keys(&v, DECODE_OPTIONS_FIELDS)?;
            serde_json::from_value(v).map_err(|e| unreadable("options object", &e))
        }
    }
}

/// A request read strictly: anything but an object is refused, and so is a
/// key the type does not read, in the words the browser module uses.
pub(crate) fn read_request<T: RequestType>(
    value: serde_json::Value,
    what: &str,
) -> Result<T, RenderError> {
    // Anything but an object is refused first, as on the browser module: see
    // `object_or_absent`. A request is never optional, so `null` is refused too.
    let Some(value) = object_or_absent(Some(value), what)? else {
        return Err(unreadable(what, &"it is not an object"));
    };
    if let Some(fields) = T::FIELDS {
        // Named before serde's own refusal, so the 0.6 `sliceIndices` says
        // what replaced it (#1075).
        refuse_unknown_keys(&value, fields)?;
    }
    T::from_wire(value).map_err(|e| unreadable(what, &e))
}

/// The request types [`read_request`] reads; a trait rather than serde's
/// own bound because this crate names no `serde` (only `serde_json`).
pub(crate) trait RequestType: Sized {
    /// The keys the type reads, when [`read_request`] refuses the others by
    /// name; `None` leaves them to serde.
    const FIELDS: Option<&'static [&'static str]> = None;

    /// `serde_json::from_value` for this type.
    fn from_wire(value: serde_json::Value) -> Result<Self, serde_json::Error>;
}

/// The keys a `SliceRequest` reads (#1075).
pub(crate) const SLICE_REQUEST_FIELDS: &[&str] = &["variable", "yDim", "xDim", "selection"];

/// The keys a `LineRequest` reads (#1075).
pub(crate) const LINE_REQUEST_FIELDS: &[&str] = &["variable", "alongDim", "selection"];

impl RequestType for SliceRequest {
    const FIELDS: Option<&'static [&'static str]> = Some(SLICE_REQUEST_FIELDS);

    fn from_wire(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        serde_json::from_value(value)
    }
}

impl RequestType for LineRequest {
    const FIELDS: Option<&'static [&'static str]> = Some(LINE_REQUEST_FIELDS);

    fn from_wire(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        serde_json::from_value(value)
    }
}

/// The keys a `PaletteSubject` reads, refused by name past these, as the
/// browser module refuses them.
const PALETTE_SUBJECT_FIELDS: &[&str] = &[
    "units",
    "standardName",
    "parameter",
    "longName",
    "validRange",
    "fingerprint",
    "cellMethods",
    "combineOp",
];

impl RequestType for PaletteSubject {
    fn from_wire(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        serde_json::from_value(value)
    }
}

impl RequestType for fieldglass::PointsRequest {
    fn from_wire(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        serde_json::from_value(value)
    }
}

impl RequestType for MessageFilter {
    fn from_wire(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        serde_json::from_value(value)
    }
}

/// The keys a `MessageFilter` reads, refused by name past these, as the
/// browser module refuses them: a renamed key names its replacement.
const MESSAGE_FILTER_FIELDS: &[&str] = &["abbreviation", "typeOfLevel", "level", "step"];

/// One field of a target: a message index, or a slice object read strictly.
fn grid_field(value: serde_json::Value) -> Result<GridField, RenderError> {
    match value {
        serde_json::Value::Number(n) => n
            .as_u64()
            .and_then(|i| u32::try_from(i).ok())
            .map(GridField::Message)
            .ok_or_else(|| unreadable("field", &format!("{n} is not a message index"))),
        object @ serde_json::Value::Object(_) => {
            read_request(object, "slice").map(GridField::Slice)
        }
        other => Err(unreadable(
            "field",
            &format!(
                "{other} is neither a message index nor a slice {{ variable, yDim, xDim, \
                 selection }}"
            ),
        )),
    }
}

/// What a pipeline call draws, read strictly: an object naming `a`, `b` or
/// `op` is a combination and must name all three and nothing else.
pub(crate) fn grid_target(value: serde_json::Value) -> Result<GridTarget, RenderError> {
    match combined_parts(value, "combined target")? {
        Ok((a, b, op)) => Ok(GridTarget::Combined {
            a: grid_field(a)?,
            b: grid_field(b)?,
            op,
        }),
        Err(value) => grid_field(value).map(GridTarget::One),
    }
}

/// Two lines combined point by point, read strictly as `grid_target` reads a
/// combined map: `{ a, b, op, readB }` and nothing else, `a` and `b` each a
/// line request (#1208). A key it does not take is refused by
/// `Error::unknown_option`, so the `holdB` boolean `readB` replaced (#1075)
/// is refused naming it.
pub(crate) fn combined_lines(
    value: serde_json::Value,
) -> Result<(LineRequest, LineRequest, String, fieldglass::ReadB), RenderError> {
    refuse_unknown_keys(&value, COMBINED_LINE_FIELDS)?;
    // `readB` is the one key a combined line adds to a combined map's three.
    let mut value = value;
    let read_b = match &mut value {
        serde_json::Value::Object(map) => map.remove("readB"),
        _ => None,
    };
    let read_b = match read_b {
        Some(serde_json::Value::String(name)) => name
            .parse::<fieldglass::ReadB>()
            .map_err(|e| RenderError::from(Error::from(e)))?,
        Some(other) => {
            return Err(unreadable(
                "combined line",
                &format!("`readB` is \"along\" or \"held\", not {other}"),
            ));
        }
        None => {
            return Err(unreadable(
                "combined line",
                &"it takes `readB`: \"held\" when the line runs along a held axis, \
                  \"along\" when it runs along an axis of the map",
            ));
        }
    };
    match combined_parts(value, "combined line")? {
        Ok((a, b, op)) => Ok((
            read_request(a, "line `a`")?,
            read_request(b, "line `b`")?,
            op,
            read_b,
        )),
        Err(_) => Err(unreadable(
            "combined line",
            &"it takes `a` and `b`, two line requests, `op` and `readB`",
        )),
    }
}

/// An object naming `a`, `b` or `op`, taken apart: all three and nothing
/// else, `op` a string. Anything else is handed back as it came, as one field.
#[allow(clippy::type_complexity)]
fn combined_parts(
    value: serde_json::Value,
    what: &str,
) -> Result<Result<(serde_json::Value, serde_json::Value, String), serde_json::Value>, RenderError>
{
    let serde_json::Value::Object(mut map) = value else {
        return Ok(Err(value));
    };
    if !["a", "b", "op"].iter().any(|k| map.contains_key(*k)) {
        return Ok(Err(serde_json::Value::Object(map)));
    }
    if let Some(extra) = map.keys().find(|k| !["a", "b", "op"].contains(&k.as_str())) {
        return Err(unreadable(
            what,
            &format!("unknown key `{extra}`; it takes `a`, `b` and `op`"),
        ));
    }
    let (Some(a), Some(b), Some(op)) = (map.remove("a"), map.remove("b"), map.remove("op")) else {
        return Err(unreadable(what, &"it takes all of `a`, `b` and `op`"));
    };
    let serde_json::Value::String(op) = op else {
        return Err(unreadable(what, &"`op` is a `combineOps()` value"));
    };
    Ok(Ok((a, b, op)))
}

/// The two slices of a combined slice target, which are drawn on the same
/// axes: the second slice's are checked rather than ignored.
fn same_axes(a: &SliceRequest, b: &SliceRequest) -> Result<(), RenderError> {
    if (a.y_dim, a.x_dim) == (b.y_dim, b.x_dim) {
        Ok(())
    } else {
        Err(Error::invalid_option(format!(
            "the two slices of a combined map are drawn on the same axes; `a` is on yDim {} and \
             xDim {}, `b` on yDim {} and xDim {}",
            a.y_dim, a.x_dim, b.y_dim, b.x_dim
        ))
        .into())
    }
}

/// Run `$body` with `$h` bound to the store that reads the variables of
/// whichever slice container `$inner` holds: a NetCDF file's or a store's
/// own. A NetCDF file whose variables the session cannot resolve gives the
/// session's refusal.
macro_rules! on_slices {
    ($inner:expr, |$h:ident| $body:expr) => {
        match $inner {
            Inner::Netcdf(f) => Some(match f.store() {
                Ok($h) => $body,
                Err(e) => Err(e),
            }),
            Inner::Zarr($h) => Some($body),
            Inner::Grib1(_) | Inner::Grib2(_) => None,
        }
    };
}

/// `on_slices` for the two GRIB files.
macro_rules! on_messages {
    ($inner:expr, |$h:ident| $body:expr) => {
        match $inner {
            Inner::Grib1($h) => Some($body),
            Inner::Grib2($h) => Some($body),
            Inner::Netcdf(_) | Inner::Zarr(_) => None,
        }
    };
}

/// The JavaScript surface. Each method reads its arguments, calls the Rust twin
/// below it of the same name without `_for_js`, and throws the refusal with its
/// `code`; the twins are what this crate's tests and the conformance runner
/// call, so they exercise this same dispatch.
#[napi]
impl Handle {
    /// Release the file and every memo now, rather than when the garbage
    /// collector runs. `[Symbol.dispose]` is the same method, so `using handle
    /// = open(bytes)` closes it at the end of the block. Calling it twice is
    /// harmless; any other call on a closed handle throws, except
    /// `abortCalls()`, and the `*Async` twins, which reject with `closed`
    /// rather than throw.
    ///
    /// A call made before `close()`, an `*Async` call or a `runOffThread`
    /// one, keeps its own share and settles as it would have, and only then
    /// is the file freed (#2288). Call `abortCalls()` as well, before or
    /// after, to stop those calls.
    #[napi]
    pub fn close(&self) {
        let share = self
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        // Freed here, with the mutex already released.
        drop(share);
    }

    /// `"grib1"`, `"grib2"`, `"netcdf"`, `"zarr"`, `"geotiff"` or `"bufr"`.
    #[napi(js_name = "format", ts_return_type = "SourceFormat")]
    pub fn format_for_js(&self, env: Env) -> napi::Result<serde_json::Value> {
        self.format().map_err(|e| e.throw(&env))
    }

    /// `"messages"` for a GRIB file, `"variables"` for a NetCDF file or a
    /// store, `"features"` for a BUFR file. Ask this first: it says which
    /// calls apply.
    #[napi(js_name = "addressing", ts_return_type = "Addressing")]
    pub fn addressing_for_js(&self, env: Env) -> napi::Result<serde_json::Value> {
        self.addressing().map_err(|e| e.throw(&env))
    }

    /// How many entries the file holds, one per field of every message, so a
    /// GRIB2 message that carries several fields is several entries (#1840):
    /// `message(i)` answers for every `i` below it. Zero for a variable
    /// container, and zero for a BUFR file, addressed by features: its
    /// messages are reports, not fields, and the number of them is the
    /// length of `reportMessages()` (#1997).
    #[napi(js_name = "count")]
    pub fn count_for_js(&self, env: Env) -> napi::Result<u32> {
        self.count().map_err(|e| e.throw(&env))
    }

    /// One message's metadata, the API's `MessageInfo` key for key: the same
    /// object the browser module's `message(index)` returns. Every key is
    /// present, `null` where there is nothing to report (#574). Built on each
    /// call, so a caller listing a file asks once per message and keeps it.
    #[napi(js_name = "message", ts_return_type = "MessageInfo")]
    pub fn message_for_js(&self, env: Env, index: u32) -> napi::Result<serde_json::Value> {
        self.message(index).map_err(|e| e.throw(&env))
    }

    /// One message as a message list shows it, the API's `MessageListing`:
    /// `message(index)` without the grid's per-row point counts and engine
    /// geometry (#811), the same object the browser module's
    /// `messageListing(index)` returns. What a caller lists a file with: a
    /// reduced grid's `pointsPerRow` is one number per row, 2,560 of them on
    /// an O1280 grid.
    #[napi(js_name = "messageListing", ts_return_type = "MessageListing")]
    pub fn message_listing_for_js(&self, env: Env, index: u32) -> napi::Result<serde_json::Value> {
        self.message_listing(index).map_err(|e| e.throw(&env))
    }

    /// Attach the cell coordinates of an unstructured grid from another file:
    /// a CLAT or CLON for an ICON grid, from any center (#2256), one file per
    /// call, in either order, or the grid's NetCDF file, which holds both
    /// (ADR-0019, #1988). Once a grid has both, every message on it is
    /// placed; list again and its
    /// `placement` reads `"placed"`. The same call as the browser module's
    /// `attachGrid`.
    ///
    /// The bytes are copied, a grid file's too. Coordinates place the
    /// messages in this file that match them on grid UUID, grid number,
    /// reference number and point count. Throws with
    /// `code: "invalid_option"` when none of them matches (the detail names
    /// the parts that differ), when the bytes hold no CLAT or CLON and are no
    /// ICON grid file, when they hold one half of a grid twice with other
    /// values, or when this file already has that half of that grid with
    /// other values (`Session::attach_grid` says when two copies agree); with
    /// `"unsupported"` for a grid file from a center other than DWD; with
    /// `"unsupported_format"` for bytes that are neither GRIB2 nor NetCDF;
    /// with `"decode"` for coordinates that are no positions, or whose
    /// reading passes the limit `Session::attach_grid` names on points read
    /// that their messages' own bytes do not pay for (#2316); and with
    /// `"wrong_addressing"` on a NetCDF file or a store; and with `"busy"`
    /// while an `*Async` call made on this handle has not settled, or one
    /// handed it as `fileB` still reads it, as the browser module refuses it
    /// (#2329). A call that throws
    /// keeps nothing. A half this file already has, given again with the same
    /// values, changes nothing and does not throw, and so do copies of one
    /// half in the bytes that agree, such as two ICON-EPS members' (#2257),
    /// within that limit.
    ///
    /// Returns the API's `GridAttachment`: in `skipped`, each CLAT or CLON
    /// message in the bytes that matches no message here, passed over and
    /// named, while the rest are attached (#2282). A message that matches
    /// nothing makes the call throw only when none in the bytes matches.
    #[napi(js_name = "attachGrid", ts_return_type = "GridAttachment")]
    pub fn attach_grid_for_js(
        &self,
        env: Env,
        bytes: Uint8Array,
    ) -> napi::Result<serde_json::Value> {
        self.attach_grid(bytes.to_vec()).map_err(|e| e.throw(&env))
    }

    /// `attachGrid` from the file at `path`, read by range rather than
    /// copied whole (#1987): a GRIB2 file's message headers, and the values of
    /// a CLAT or CLON only once it matches a message here; an ICON grid
    /// NetCDF file's header, and its `clat` and `clon` only. So a file that
    /// holds no coordinates for this file is refused from its headers.
    ///
    /// `readLimit`, when given, is the most bytes of the file read in all:
    /// past it the file is refused as unreadable. It is also the most bytes
    /// the grid's coordinates may be read into, at 16 a point for the point
    /// count the matching field declares: past that the file is refused from
    /// its headers, before any coordinate is read (#2206), since a file can
    /// store its coordinates in far fewer bytes than reading them builds. The
    /// extension's look through the files beside a field sets one, so a file
    /// nobody chose costs a bounded read and a bounded decode; a file the
    /// user chose, or one remembered from that choice, has none.
    ///
    /// `readLimit` is a whole number of bytes from 0 up to
    /// `Number.MAX_SAFE_INTEGER`; anything else (`NaN`, a negative or
    /// fractional number, a larger one) throws `invalid_option` rather than
    /// being rounded or clamped (#2210).
    ///
    /// Throws as `attachGrid` does, and with `code: "decode"` when the file
    /// can't be opened or read (missing, a folder, no permission, past
    /// `readLimit`), when its coordinates would be read into more than
    /// `readLimit` bytes, or when reading it panicked: this reads files the user
    /// never opened, so a panic is the file's refusal, not the host's crash.
    /// The file is read during the call and not kept open. Returns what
    /// `attachGrid` returns.
    #[napi(js_name = "attachGridFile", ts_return_type = "GridAttachment")]
    pub fn attach_grid_file_for_js(
        &self,
        env: Env,
        path: String,
        read_limit: Option<f64>,
    ) -> napi::Result<serde_json::Value> {
        self.attach_grid_file_within(std::path::Path::new(&path), read_limit)
            .map_err(|e| e.throw(&env))
    }

    /// The variables a slice can be drawn from, each with its axes and the
    /// image axes detected on it: the API's `VariableInfo`, as the browser
    /// module returns it. Empty for a message stream.
    ///
    /// `index` is the position every slice and line request names. `units` is
    /// the file's own spelling, which `typesetUnits` typesets for display
    /// (ADR-0007).
    #[napi(js_name = "variables", ts_return_type = "VariableInfo[]")]
    pub fn variables_for_js(&self, env: Env) -> napi::Result<serde_json::Value> {
        self.variables()
            .and_then(|v| to_js(serde_json::to_value(v)))
            .map_err(|e| e.throw(&env))
    }

    /// The arrays the container holds and this build will not read, each with
    /// the reader's reason and a `cause` code to word it by (#709, #1129).
    /// Empty for a message stream. The browser module's `leftOut()`.
    #[napi(js_name = "leftOut", ts_return_type = "LeftOutArray[]")]
    pub fn left_out_for_js(&self, env: Env) -> napi::Result<serde_json::Value> {
        self.left_out().map_err(|e| e.throw(&env))
    }

    /// The arrays the container reads that no map can be drawn from, each with
    /// why (#1129): text, a coordinate, fewer than two dimensions. With
    /// `leftOut()` and `variables()`, every array once. Empty for a message
    /// stream.
    #[napi(js_name = "undrawable", ts_return_type = "LeftOutArray[]")]
    pub fn undrawable_for_js(&self, env: Env) -> napi::Result<serde_json::Value> {
        self.undrawable().map_err(|e| e.throw(&env))
    }

    /// The arrays the container lists that a read cannot decode in this
    /// build, each with the error a read of it returns (#1855): an HDF5
    /// dataset stored with a filter this build does not undo. Each is still
    /// in `variables()` or `undrawable()`; a host offers none of them for
    /// drawing. Empty for a message stream. The browser module's
    /// `undecodable()`.
    #[napi(js_name = "undecodable", ts_return_type = "LeftOutArray[]")]
    pub fn undecodable_for_js(&self, env: Env) -> napi::Result<serde_json::Value> {
        self.undecodable().map_err(|e| e.throw(&env))
    }

    /// What the reader found wrong in the file and read anyway, each a
    /// `Finding` naming the rule it broke, where, and what the reader did
    /// (ADR-0022): a GRIB2 file's repairs and a GeoTIFF's problems. An empty
    /// list for a format whose reader reports none yet, so empty does not
    /// yet mean the file broke no rule. Look a finding's `rule` up in
    /// `rules()`. The browser module's `findings()`.
    #[napi(js_name = "findings", ts_return_type = "Finding[]")]
    pub fn findings_for_js(&self, env: Env) -> napi::Result<serde_json::Value> {
        self.findings().map_err(|e| e.throw(&env))
    }

    /// The dataset's shared dimensions, in the order the file declares them:
    /// the API's `DimensionInfo[]`, as the browser module returns it. Two
    /// variables naming one dimension are on one axis, so a page offers one
    /// slider for it. Empty for a message stream (#1205).
    #[napi(js_name = "dimensions", ts_return_type = "DimensionInfo[]")]
    pub fn dimensions_for_js(&self, env: Env) -> napi::Result<serde_json::Value> {
        self.dimensions().map_err(|e| e.throw(&env))
    }

    /// Whether `u` and `v` are the two components of one vector, by the
    /// parameter each names: `"recognized"`, `"swapped"`, `"not_a_pair"` or
    /// `"unknown"`, the API's `VectorPairing` as the browser module returns it.
    /// The indices are messages for GRIB and the `variables()` list for NetCDF
    /// and Zarr. Not a refusal when it is not a pair; an index past the end
    /// throws `no_such_message` (#1205).
    #[napi(js_name = "vectorPairing", ts_return_type = "VectorPairing")]
    pub fn vector_pairing_for_js(
        &self,
        env: Env,
        u: u32,
        v: u32,
    ) -> napi::Result<serde_json::Value> {
        self.vector_pairing(u, v).map_err(|e| e.throw(&env))
    }

    /// Whether `u` and `v` are at one level and time, from one run and one
    /// ensemble member (#1140), and one kind of ensemble field (#1794), the
    /// API's `VectorMismatch` as the browser module returns it: `level`,
    /// `time`, `run`, `ensemble` and `derivedForecast` each `null`
    /// when the two agree or either states nothing to compare, and otherwise
    /// u's and v's, worded for a note beside the arrows. The indices are those
    /// `vectorPairing` takes. Not a refusal when they differ; an index past the
    /// end throws `no_such_message`.
    #[napi(js_name = "vectorMismatch", ts_return_type = "VectorMismatch")]
    pub fn vector_mismatch_for_js(
        &self,
        env: Env,
        u: u32,
        v: u32,
    ) -> napi::Result<serde_json::Value> {
        self.vector_mismatch(u, v).map_err(|e| e.throw(&env))
    }

    /// The index of every message `filter` keeps, in file order: a `grib_ls
    /// -w` where-clause as data, the API's `MessageFilter`, as the browser
    /// module's `findMessages(filter)` takes it (#1071). `filter` is `{
    /// abbreviation?, typeOfLevel?, level?, step? }`, each `{ oneOf: [...] }`
    /// or `{ noneOf: [...] }`; an unknown key throws `invalid_option`, and so
    /// do the keys 0.7.0 renamed, `shortName` and `levelType`, naming their
    /// replacements.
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
    #[napi(js_name = "findMessages")]
    pub fn find_messages_for_js(
        &self,
        env: Env,
        #[napi(ts_arg_type = "MessageFilter")] filter: serde_json::Value,
    ) -> napi::Result<Vec<u32>> {
        self.find_messages(filter).map_err(|e| e.throw(&env))
    }

    /// The file's messages grouped into hypercubes, the API's
    /// `MessageGroup` list, as the browser module's `messageGroups()` returns
    /// it (#2292): one group per parameter and level type, with the levels,
    /// forecast steps, ensemble members and reference times it holds as its
    /// dimensions, and each message as a cell a host decodes by its index.
    ///
    /// Every message is in exactly one group. A message the rule cannot
    /// place is a group of its own whose `notGrouped` says why. Nothing is
    /// decoded. A variable container throws `wrong_addressing`.
    #[napi(js_name = "messageGroups", ts_return_type = "Array<MessageGroup>")]
    pub fn message_groups_for_js(&self, env: Env) -> napi::Result<serde_json::Value> {
        self.message_groups().map_err(|e| e.throw(&env))
    }

    /// The variable called `name`, the API's `VariableInfo` as `variables()`
    /// lists it, as the browser module's `variable(name)` returns it (#1071).
    /// `name` is a variable's whole path-qualified name or the end of one.
    /// A name that starts with `/` is a path from the root, so `/t2m` is only
    /// a `t2m` at the root.
    ///
    /// A name whose end could mean several variables, such as `t2m` for both
    /// `analysis/t2m` and `forecast/t2m`, throws `ambiguous_variable` with the
    /// `candidates`; the name of an array `leftOut()` lists throws for its
    /// cause, `unsupported` or `decode`, as a read of it does (#2729); a
    /// name no variable has throws `no_such_variable`; a message stream
    /// throws `wrong_addressing`.
    #[napi(js_name = "variable", ts_return_type = "VariableInfo")]
    pub fn variable_for_js(&self, env: Env, name: String) -> napi::Result<serde_json::Value> {
        self.variable(&name).map_err(|e| e.throw(&env))
    }

    /// Every message of a BUFR file as its sections 0 to 3 describe it, the
    /// API's `ReportMessage[]` as the browser module's `reportMessages()`
    /// returns it (#1997): a message that can't be read is listed with its
    /// `refusal`. A GRIB, NetCDF or other container throws
    /// `wrong_addressing`.
    #[napi(js_name = "reportMessages", ts_return_type = "ReportMessage[]")]
    pub fn report_messages_for_js(&self, env: Env) -> napi::Result<serde_json::Value> {
        self.report_messages().map_err(|e| e.throw(&env))
    }

    /// Subset `subset` of BUFR message `message`, both from 0: one report's
    /// entries, the API's `Report` (#1997). A message past the file throws
    /// `no_such_message`, a subset past the message's `invalid_option`.
    #[napi(js_name = "report", ts_return_type = "Report")]
    pub fn report_for_js(
        &self,
        env: Env,
        message: u32,
        subset: u32,
    ) -> napi::Result<serde_json::Value> {
        self.report(message, subset).map_err(|e| e.throw(&env))
    }

    /// The elements a BUFR file's reports carry, by descriptor and rank, the
    /// API's `ReportElements` (#1997).
    #[napi(js_name = "reportElements", ts_return_type = "ReportElements")]
    pub fn report_elements_for_js(&self, env: Env) -> napi::Result<serde_json::Value> {
        self.report_elements().map_err(|e| e.throw(&env))
    }

    /// Which feature types a BUFR file presents, the API's `FeatureType[]`:
    /// `["point"]` when its reports carry a position (#1997).
    #[napi(js_name = "featureTypes", ts_return_type = "FeatureType[]")]
    pub fn feature_types_for_js(&self, env: Env) -> napi::Result<serde_json::Value> {
        self.feature_types().map_err(|e| e.throw(&env))
    }

    /// One element at every report of a BUFR file that has a position, the
    /// API's `PointFeatures`, from `request`, `{ element: { descriptor, rank
    /// }, message? }` (#1997). An unknown key, a key that is no element, a
    /// rank of 0 or a text element throws `invalid_option`.
    #[napi(js_name = "points", ts_return_type = "PointFeatures")]
    pub fn points_for_js(
        &self,
        env: Env,
        #[napi(ts_arg_type = "PointsRequest")] request: serde_json::Value,
    ) -> napi::Result<serde_json::Value> {
        self.points(request).map_err(|e| e.throw(&env))
    }

    /// A NetCDF file's dimensions, global attributes and variables, for the
    /// metadata view, from the reader this handle already holds. Refused as
    /// `unsupported` for any other container.
    #[napi(js_name = "metadata")]
    pub fn metadata_for_js(&self, env: Env) -> napi::Result<DatasetMeta> {
        self.metadata().map_err(|e| e.throw(&env))
    }

    /// Decode one message: `options` is `{ dtype?: "auto" | "f32" | "f64" }`,
    /// the browser module's `decode` options.
    ///
    /// A spectral or HEALPix message has no raster of its own and comes back
    /// on the global lat/lon grid every other call here draws it on (#330,
    /// #580). `values` is at the width `dtype` asks for and a masked cell is
    /// `0`: read `mask` first.
    #[napi(js_name = "decode")]
    pub fn decode_for_js(
        &self,
        env: Env,
        index: u32,
        #[napi(ts_arg_type = "DecodeOptions | null")] options: Option<Unknown<'_>>,
    ) -> napi::Result<DecodedGrid> {
        let throw = |e: RenderError| e.throw(&env);
        let options = object_arg_or_absent(&env, options, "options object").map_err(throw)?;
        self.decode(index, options).map_err(throw)
    }

    /// Decode one 2-D slice of a variable into the same object `decode`
    /// returns: the browser module's `decodeSlice`.
    ///
    /// `slice` names the variable, its two image axes and, in `selection`, the
    /// step on every other axis by its name (#1075). A held axis of more than
    /// one step left out is refused rather than guessed.
    #[napi(js_name = "decodeSlice")]
    pub fn decode_slice_for_js(
        &self,
        env: Env,
        #[napi(ts_arg_type = "SliceRequest")] slice: Unknown<'_>,
        #[napi(ts_arg_type = "DecodeOptions | null")] options: Option<Unknown<'_>>,
    ) -> napi::Result<DecodedGrid> {
        let throw = |e: RenderError| e.throw(&env);
        let slice = object_arg(&env, slice, "slice").map_err(throw)?;
        let options = object_arg_or_absent(&env, options, "options object").map_err(throw)?;
        self.decode_slice(slice, options).map_err(throw)
    }

    /// One line through a variable: its values along `line.alongDim`, every
    /// other axis held where `line.selection` says (#172, #1075). The browser module's
    /// `decodeLine`, with this host's line object.
    #[napi(js_name = "decodeLine")]
    pub fn decode_line_for_js(
        &self,
        env: Env,
        #[napi(ts_arg_type = "LineRequest")] line: Unknown<'_>,
        #[napi(ts_arg_type = "DecodeOptions | null")] options: Option<Unknown<'_>>,
    ) -> napi::Result<LineResult> {
        let throw = |e: RenderError| e.throw(&env);
        let line = object_arg(&env, line, "line").map_err(throw)?;
        let options = object_arg_or_absent(&env, options, "options object").map_err(throw)?;
        self.decode_line(line, options).map_err(throw)
    }

    /// One line through a combined map (#1208): `{ a, b, op, readB }`, two
    /// line requests along the same `alongDim`, combined point by point under
    /// `op`, a `value` from `combineOps()`.
    ///
    /// `readB` says which kind of axis the line runs along. `"along"`, an
    /// axis of the map: `b` is read along it too, and through a cell written
    /// into both requests the line is a row or column of the combined map.
    /// `"held"`, a held axis (a time or a level): `b` is its one cell at its
    /// own position, its entry for `alongDim` included, combined with every
    /// step of `a`, so the point at `a`'s entry is the combined map's value
    /// there. Named, with units and coordinates, as `a`'s line. Any other
    /// name, and the `holdB` boolean `readB` replaced (#1075), throw
    /// `invalid_option`.
    #[napi(js_name = "decodeLineCombined")]
    pub fn decode_line_combined_for_js(
        &self,
        env: Env,
        #[napi(ts_arg_type = "CombinedLines")] line: Unknown<'_>,
        #[napi(ts_arg_type = "DecodeOptions | null")] options: Option<Unknown<'_>>,
    ) -> napi::Result<LineResult> {
        let throw = |e: RenderError| e.throw(&env);
        let line = object_arg(&env, line, "combined line").map_err(throw)?;
        let options = object_arg_or_absent(&env, options, "options object").map_err(throw)?;
        self.decode_line_combined(line, options).map_err(throw)
    }

    /// Decode one message to **draw**, at a reduced resolution (#1082):
    /// `options` is `{ reduction?, dtype? }`, the browser module's
    /// `decodeDisplay` options.
    ///
    /// `reduction` discards that many of a JPEG 2000 message's finest wavelet
    /// levels, so `1` is a field half the size on each axis. Those values are a
    /// low-pass the file does not hold, so this returns a `DisplayGrid`, which
    /// only `renderDisplayGrid` takes. `reduction: 0` is the message's own field;
    /// above zero, a message with no coarse field throws with `code:
    /// "unsupported"`, so ask again at `0`.
    #[napi(js_name = "decodeDisplay")]
    pub fn decode_display_for_js(
        &self,
        env: Env,
        index: u32,
        #[napi(ts_arg_type = "DisplayDecodeOptions | null")] options: Option<Unknown<'_>>,
    ) -> napi::Result<DisplayGrid> {
        let throw = |e: RenderError| e.throw(&env);
        let options = object_arg_or_absent(&env, options, "options object").map_err(throw)?;
        self.decode_display(index, options).map_err(throw)
    }

    /// Decode, project and paint a field into an RGBA raster under `options`.
    ///
    /// `target` is a message index, a slice `{ variable, yDim, xDim,
    /// selection }`, or `{ a, b, op }`: two of either combined cell by cell
    /// under `op`, a `value` from `combineOps()`, painted against `a`'s grid.
    /// The two must sit on the same grid, and two slices on the same axes.
    #[napi(js_name = "renderGrid")]
    pub fn render_grid_for_js(
        &self,
        env: Env,
        #[napi(ts_arg_type = "GridTarget")] target: Unknown<'_>,
        #[napi(ts_arg_type = "RenderOptions")] options: Unknown<'_>,
    ) -> napi::Result<RenderedGrid> {
        let throw = |e: RenderError| e.throw(&env);
        let (target, file_b) = target_with_file(&env, target, "target").map_err(throw)?;
        let options =
            strict_object_arg::<RenderOptions>(&env, options, "options object").map_err(throw)?;
        self.render_grid_with(file_b.as_ref(), target, options)
            .map_err(throw)
    }

    /// Paint a `DisplayGrid` through the `renderGrid` pipeline (#1082). The
    /// automatic color range is the full field's, from `fullStats` — the
    /// `stats` of `decode` of the same message — and `null` is allowed only
    /// when both range ends are set.
    #[napi(js_name = "renderDisplayGrid")]
    pub fn render_display_grid_for_js(
        &self,
        env: Env,
        field: &DisplayGrid,
        #[napi(ts_arg_type = "Stats | null")] full_stats: Option<Unknown<'_>>,
        #[napi(ts_arg_type = "RenderOptions")] options: Unknown<'_>,
    ) -> napi::Result<RenderedGrid> {
        let throw = |e: RenderError| e.throw(&env);
        let full_stats =
            object_arg_or_absent(&env, full_stats, "full-field stats").map_err(throw)?;
        let options =
            strict_object_arg::<RenderOptions>(&env, options, "options object").map_err(throw)?;
        self.render_display_grid(field, full_stats, &options)
            .map_err(throw)
    }

    /// Project geographic polylines (coastline, graticule, a user's shapes)
    /// onto the raster `renderGrid` paints for this target and these
    /// `options`, as pixel-space runs for the overlay canvas (#72).
    /// Geometry only: no values are decoded, and a combined target projects
    /// onto `a`'s grid.
    #[napi(js_name = "projectOverlay")]
    pub fn project_overlay_for_js(
        &self,
        env: Env,
        #[napi(ts_arg_type = "GridTarget")] target: Unknown<'_>,
        #[napi(ts_arg_type = "RenderOptions")] options: Unknown<'_>,
        #[napi(ts_arg_type = "Polylines")] lines: Unknown<'_>,
    ) -> napi::Result<ProjectedOverlay> {
        let throw = |e: RenderError| e.throw(&env);
        // A combined target projects onto `a`'s grid, wherever `b` is read.
        let (target, _) = target_with_file(&env, target, "target").map_err(throw)?;
        let options =
            strict_object_arg::<RenderOptions>(&env, options, "options object").map_err(throw)?;
        let lines = object_arg(&env, lines, "polylines").map_err(throw)?;
        self.project_overlay(target, options, lines).map_err(throw)
    }

    /// Contour isolines of the target, projected onto its render raster
    /// (#238). `spacing.interval` sets the spacing between levels; left out,
    /// about eight round levels over the range painted. A combined target is
    /// contoured as the combined map, not as `a` (#329).
    #[napi(js_name = "projectContours")]
    pub fn project_contours_for_js(
        &self,
        env: Env,
        #[napi(ts_arg_type = "GridTarget")] target: Unknown<'_>,
        #[napi(ts_arg_type = "RenderOptions")] options: Unknown<'_>,
        #[napi(ts_arg_type = "ContourSpacing | undefined | null")] spacing: Option<Unknown<'_>>,
    ) -> napi::Result<ProjectedOverlay> {
        let throw = |e: RenderError| e.throw(&env);
        let (target, file_b) = target_with_file(&env, target, "target").map_err(throw)?;
        let options =
            strict_object_arg::<RenderOptions>(&env, options, "options object").map_err(throw)?;
        let spacing = spacing
            .map(|s| strict_object_arg::<ContourSpacing>(&env, s, "contour spacing"))
            .transpose()
            .map_err(throw)?;
        self.project_contours_with(
            file_b.as_ref(),
            target,
            options,
            spacing.and_then(|s| s.interval),
        )
        .map_err(throw)
    }

    /// Arrows for a vector field built from two messages, or two slices of a
    /// NetCDF or Zarr file (#241, #1048), in the pixel space the coastlines
    /// come back in. One arrow is one run of five vertices. Refused when the
    /// two are not on the same grid (#793), when `u` is not on the grid of the
    /// field `over` names (#1048), or when they state different component
    /// frames (#805); drawn, with `pairing` saying so, when they are not a u/v
    /// pair at all (#1049).
    #[napi(js_name = "projectVectors")]
    pub fn project_vectors_for_js(
        &self,
        env: Env,
        #[napi(ts_arg_type = "VectorPair")] pair: Unknown<'_>,
        #[napi(ts_arg_type = "RenderOptions")] options: Unknown<'_>,
    ) -> napi::Result<ProjectedVectors> {
        let throw = |e: RenderError| e.throw(&env);
        let pair = strict_object_arg(&env, pair, "vector pair").map_err(throw)?;
        let options =
            strict_object_arg::<RenderOptions>(&env, options, "options object").map_err(throw)?;
        self.project_vectors(pair, options).map_err(throw)
    }

    /// The field under one pixel of the raster `renderGrid` paints (#172):
    /// `(px, py)` in output pixels, after the flip. `null` off the raster or
    /// off the globe. A combined target reads the combined map (#329), and a
    /// band-limited spectral map reads its full-detail value beside it (#637).
    ///
    /// Not the browser module's `probe`, which reads a geographic point of a
    /// field rather than a pixel of a raster.
    #[napi(js_name = "probePixel")]
    pub fn probe_pixel_for_js(
        &self,
        env: Env,
        #[napi(ts_arg_type = "GridTarget")] target: Unknown<'_>,
        #[napi(ts_arg_type = "RenderOptions")] options: Unknown<'_>,
        px: u32,
        py: u32,
    ) -> napi::Result<Option<ProbeResult>> {
        let throw = |e: RenderError| e.throw(&env);
        let (target, file_b) = target_with_file(&env, target, "target").map_err(throw)?;
        let options =
            strict_object_arg::<RenderOptions>(&env, options, "options object").map_err(throw)?;
        self.probe_pixel_with(file_b.as_ref(), target, options, px, py)
            .map_err(throw)
    }

    /// Each row's mean over longitude, against latitude (#240). Refused for a
    /// grid whose rows are not circles of latitude (rotated, projected,
    /// curvilinear). A combined target is averaged as the combined map, not
    /// as `a` (#1208), and named as `a` is.
    #[napi(js_name = "zonalMean")]
    pub fn zonal_mean_for_js(
        &self,
        env: Env,
        #[napi(ts_arg_type = "GridTarget")] target: Unknown<'_>,
    ) -> napi::Result<LineResult> {
        let throw = |e: RenderError| e.throw(&env);
        let (target, file_b) = target_with_file(&env, target, "target").map_err(throw)?;
        self.zonal_mean_with(file_b.as_ref(), target).map_err(throw)
    }

    /// Why field `a` of this handle and field `b` of `other` do not line up
    /// cell for cell, in the words a combined map of the two is refused with;
    /// `null` when they do (#1070). `other` may be this handle. Reads where
    /// each field sits and decodes neither.
    #[napi(js_name = "gridMismatch")]
    pub fn grid_mismatch_for_js(
        &self,
        env: Env,
        #[napi(ts_arg_type = "GridField")] a: Unknown<'_>,
        other: &Handle,
        #[napi(ts_arg_type = "GridField")] b: Unknown<'_>,
    ) -> napi::Result<Option<String>> {
        let throw = |e: RenderError| e.throw(&env);
        let a = target_arg(&env, a, "field `a`").map_err(throw)?;
        let b = target_arg(&env, b, "field `b`").map_err(throw)?;
        self.grid_mismatch(a, other, b).map_err(throw)
    }

    /// One field as CSV, as its UTF-8 bytes to write straight to disk (#341):
    /// `"matrix"` (a 2-D grid of values) or `"long"` (a `lat,lon,value`
    /// table), missing points as empty cells. The long form needs every
    /// point's position, so it covers the grids contours do. Any other format
    /// throws `invalid_option`, with the nearest suggested.
    #[napi(js_name = "exportCsv")]
    pub fn export_csv_for_js(
        &self,
        env: Env,
        #[napi(ts_arg_type = "GridField")] field: Unknown<'_>,
        #[napi(ts_arg_type = "\"matrix\" | \"long\"")] format: String,
    ) -> napi::Result<Uint8Array> {
        let throw = |e: RenderError| e.throw(&env);
        let field = target_arg(&env, field, "field").map_err(throw)?;
        self.export_csv(field, format)
            .map(Uint8Array::from)
            .map_err(throw)
    }

    /// Where a slice on these image axes sits, as the render panel's picker asks
    /// it (#574, #776): the family to caption, whether it is placed, whether it
    /// can be reprojected, and what it supports. Decodes nothing.
    #[napi(js_name = "sliceGrid")]
    pub fn slice_grid_for_js(
        &self,
        env: Env,
        #[napi(ts_arg_type = "SliceAxes")] axes: Unknown<'_>,
    ) -> napi::Result<SliceGrid> {
        let throw = |e: RenderError| e.throw(&env);
        let axes = object_arg(&env, axes, "slice axes").map_err(throw)?;
        self.slice_grid(&axes).map_err(throw)
    }

    /// The coordinate values along one axis of a variable, for labeling a
    /// cross-section (#171). Reads the coordinate array only, never the field.
    #[napi(js_name = "axisValues", ts_return_type = "AxisValues")]
    pub fn axis_values_for_js(
        &self,
        env: Env,
        variable: u32,
        dim: u32,
    ) -> napi::Result<serde_json::Value> {
        self.axis_values(variable, dim).map_err(|e| e.throw(&env))
    }

    /// Patch the PDS `P1` (forecast period) octet of one GRIB1 message and
    /// return the whole edited file. Open a new handle over those bytes: a
    /// handle never changes under an edit. Refused for any other container.
    #[napi(js_name = "setP1")]
    pub fn set_p1_for_js(&self, env: Env, index: u32, value: u32) -> napi::Result<Uint8Array> {
        self.set_p1(index, value)
            .map(Uint8Array::from)
            .map_err(|e| e.throw(&env))
    }
}

/// The Rust twins of the methods above, with the engine's refusal kept rather
/// than thrown.
impl Handle {
    /// See `format_for_js`.
    pub(crate) fn format(&self) -> Result<serde_json::Value, RenderError> {
        let format = match &*self.inner()?.read() {
            Inner::Grib1(h) => h.stream.session.format(),
            Inner::Grib2(h) => h.stream.session.format(),
            Inner::Netcdf(_) => SourceFormat::NetCdf,
            Inner::Zarr(h) => h.session.format(),
        };
        to_js(serde_json::to_value(format))
    }

    /// See `addressing_for_js`.
    pub(crate) fn addressing(&self) -> Result<serde_json::Value, RenderError> {
        let addressing = mode_of(&self.inner()?.read());
        to_js(serde_json::to_value(addressing))
    }

    /// See `count_for_js`.
    pub(crate) fn count(&self) -> Result<u32, RenderError> {
        Ok(match &*self.inner()?.read() {
            Inner::Grib1(h) => h.count(),
            Inner::Grib2(h) => h.count(),
            Inner::Netcdf(_) => 0,
            Inner::Zarr(h) => h.session.count(),
        })
    }

    /// See `message_for_js`.
    pub(crate) fn message(&self, index: u32) -> Result<serde_json::Value, RenderError> {
        let shared = self.messages("message", "variables")?;
        let stream = shared.stream();
        to_js(serde_json::to_value(stream.session.message(index)?))
    }

    /// See `attach_grid_for_js`.
    pub(crate) fn attach_grid(&self, bytes: Vec<u8>) -> Result<serde_json::Value, RenderError> {
        self.attach_grid_from(|| Ok(bytes), None)
    }

    /// `attach_grid_file` under the limit as JavaScript gave it, a number
    /// that is read as a byte count or refused (#2210).
    pub(crate) fn attach_grid_file_within(
        &self,
        path: &std::path::Path,
        read_limit: Option<f64>,
    ) -> Result<serde_json::Value, RenderError> {
        self.attach_grid_file(path, read_limit.map(byte_limit).transpose()?)
    }

    /// See `attach_grid_file_for_js`.
    pub(crate) fn attach_grid_file(
        &self,
        path: &std::path::Path,
        read_limit: Option<u64>,
    ) -> Result<serde_json::Value, RenderError> {
        let attach = std::panic::AssertUnwindSafe(|| {
            self.attach_grid_from(
                || {
                    let source = crate::file_source::FileSource::open(path)
                        .map_err(|e| RenderError::from(fieldglass::Error::from(e)))?;
                    Ok(match read_limit {
                        Some(limit) => source.with_read_limit(limit),
                        None => source,
                    })
                },
                read_limit,
            )
        });
        // As `off_thread.rs` catches a panic in a long call: one here is this
        // file's refusal, not the extension host's crash.
        std::panic::catch_unwind(attach).unwrap_or_else(|panic| {
            let why = panic
                .downcast_ref::<&str>()
                .map(|s| (*s).to_string())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "a panic".to_string());
            Err(RenderError::from(fieldglass::Error::decode(format!(
                "reading {} panicked: {why}",
                path.display()
            ))))
        })
    }

    /// Attach the coordinates in the source `open` gives, once this handle is
    /// known to be a message stream: a container of variables is refused
    /// before anything is opened. Under `decoded_limit`, a grid whose
    /// coordinates would be read into more bytes is refused before they are
    /// read (`Session::attach_grid_source_within`).
    fn attach_grid_from<S: fieldglass::ByteSource + Send + Sync + 'static>(
        &self,
        open: impl FnOnce() -> Result<S, RenderError>,
        decoded_limit: Option<u64>,
    ) -> Result<serde_json::Value, RenderError> {
        let shared = self.inner()?;
        // The one writer, and a rare one, refused while a call off the
        // host's thread holds the container: one made on this handle, or one
        // handed it as `fileB`, that has not settled (#2329). Past this
        // handle's own share and `shared`, every share is such a call's, and
        // only this thread makes one, so none appears before the write
        // below, which then never waits.
        if Arc::strong_count(&shared.0) > 2 {
            return Err(RenderError::from(Error::busy("handle")));
        }
        let mut inner = shared.0.write().unwrap_or_else(PoisonError::into_inner);
        let stream = match &mut *inner {
            Inner::Grib1(h) => &mut h.stream,
            Inner::Grib2(h) => &mut h.stream,
            // As `Session::attach_grid` refuses a container of variables, or
            // a BUFR file's reports (#1997).
            other @ (Inner::Netcdf(_) | Inner::Zarr(_)) => {
                return Err(RenderError::from(
                    wrong_addressing(mode_of(other), "attach_grid", None)
                        .with_hint("this session holds none"),
                ));
            }
        };
        let source = open()?;
        let attached = match decoded_limit {
            Some(limit) => stream.session.attach_grid_source_within(source, limit)?,
            None => stream.session.attach_grid_source(source)?,
        };
        to_js(serde_json::to_value(attached))
    }

    /// See `message_listing_for_js`.
    pub(crate) fn message_listing(&self, index: u32) -> Result<serde_json::Value, RenderError> {
        let shared = self.messages("message_listing", "variables")?;
        let stream = shared.stream();
        to_js(serde_json::to_value(stream.session.message_listing(index)?))
    }

    /// See `variables_for_js`.
    pub(crate) fn variables(&self) -> Result<Vec<VariableInfo>, RenderError> {
        Ok(match &*self.inner()?.read() {
            Inner::Grib1(_) | Inner::Grib2(_) => Vec::new(),
            Inner::Netcdf(f) => f
                .listed()
                .map(|h| h.session.variables())
                .unwrap_or_default(),
            Inner::Zarr(h) => h.session.variables(),
        })
    }

    /// See `left_out_for_js`.
    pub(crate) fn left_out(&self) -> Result<serde_json::Value, RenderError> {
        let arrays = match &*self.inner()?.read() {
            Inner::Grib1(_) | Inner::Grib2(_) => Vec::new(),
            Inner::Netcdf(f) => f.listed().map(|h| h.session.left_out()).unwrap_or_default(),
            Inner::Zarr(h) => h.session.left_out(),
        };
        to_js(serde_json::to_value(arrays))
    }

    /// See `findings_for_js`. A NetCDF file whose variables could not be
    /// listed has none: its refusal is what a read of it returns.
    pub(crate) fn findings(&self) -> Result<serde_json::Value, RenderError> {
        let found = match &*self.inner()?.read() {
            Inner::Grib1(h) => h.stream.session.findings(),
            Inner::Grib2(h) => h.stream.session.findings(),
            Inner::Netcdf(f) => f.listed().map(|h| h.session.findings()).unwrap_or_default(),
            Inner::Zarr(h) => h.session.findings(),
        };
        to_js(serde_json::to_value(found))
    }

    /// See `undecodable_for_js`.
    pub(crate) fn undecodable(&self) -> Result<serde_json::Value, RenderError> {
        let arrays = match &*self.inner()?.read() {
            Inner::Grib1(_) | Inner::Grib2(_) => Vec::new(),
            Inner::Netcdf(f) => f
                .listed()
                .map(|h| h.session.undecodable())
                .unwrap_or_default(),
            Inner::Zarr(h) => h.session.undecodable(),
        };
        to_js(serde_json::to_value(arrays))
    }

    /// See `undrawable_for_js`.
    pub(crate) fn undrawable(&self) -> Result<serde_json::Value, RenderError> {
        let arrays = match &*self.inner()?.read() {
            Inner::Grib1(_) | Inner::Grib2(_) => Vec::new(),
            Inner::Netcdf(f) => f
                .listed()
                .map(|h| h.session.undrawable())
                .unwrap_or_default(),
            Inner::Zarr(h) => h.session.undrawable(),
        };
        to_js(serde_json::to_value(arrays))
    }

    /// See `dimensions_for_js`.
    pub(crate) fn dimensions(&self) -> Result<serde_json::Value, RenderError> {
        let dimensions = match &*self.inner()?.read() {
            Inner::Grib1(_) | Inner::Grib2(_) => Vec::new(),
            Inner::Netcdf(f) => f
                .listed()
                .map(|h| h.session.dimensions())
                .unwrap_or_default(),
            Inner::Zarr(h) => h.session.dimensions(),
        };
        to_js(serde_json::to_value(dimensions))
    }

    /// `call` on the handle's session, whatever it holds: a BUFR file's
    /// answers it, and every other refuses it in `Session`'s words (#1997).
    ///
    /// A NetCDF file is refused here, as `Session` refuses a container of
    /// variables, with `called` and `instead`, and without opening its store:
    /// a file whose store can't be read still answers `wrong_addressing` for a
    /// call of the other mode, not the store's own error.
    fn on_session(
        &self,
        called: &str,
        instead: Option<&str>,
        call: impl FnOnce(&fieldglass::Session) -> Result<serde_json::Value, RenderError>,
    ) -> Result<serde_json::Value, RenderError> {
        match &*self.inner()?.read() {
            Inner::Grib1(h) => call(&h.stream.session),
            Inner::Grib2(h) => call(&h.stream.session),
            Inner::Netcdf(_) => Err(RenderError::from(wrong_addressing(
                Addressing::Variables,
                called,
                instead,
            ))),
            Inner::Zarr(h) => call(&h.session),
        }
    }

    /// See `report_messages_for_js`.
    pub(crate) fn report_messages(&self) -> Result<serde_json::Value, RenderError> {
        self.on_session("report_messages", Some("variables"), |s| {
            to_js(serde_json::to_value(s.report_messages()?))
        })
    }

    /// See `report_for_js`.
    pub(crate) fn report(
        &self,
        message: u32,
        subset: u32,
    ) -> Result<serde_json::Value, RenderError> {
        self.on_session("report", Some("decode_slice"), |s| {
            to_js(serde_json::to_value(s.report(message, subset)?))
        })
    }

    /// See `report_elements_for_js`.
    pub(crate) fn report_elements(&self) -> Result<serde_json::Value, RenderError> {
        self.on_session("report_elements", Some("variables"), |s| {
            to_js(serde_json::to_value(s.report_elements()?))
        })
    }

    /// See `feature_types_for_js`.
    pub(crate) fn feature_types(&self) -> Result<serde_json::Value, RenderError> {
        self.on_session("feature_types", None, |s| {
            to_js(serde_json::to_value(s.feature_types()?))
        })
    }

    /// See `points_for_js`.
    pub(crate) fn points(
        &self,
        request: serde_json::Value,
    ) -> Result<serde_json::Value, RenderError> {
        let request: fieldglass::PointsRequest = read_request(request, "points request")?;
        self.on_session("points", Some("decode_slice"), |s| {
            to_js(serde_json::to_value(s.points(&request)?))
        })
    }

    /// See `vector_pairing_for_js`.
    pub(crate) fn vector_pairing(&self, u: u32, v: u32) -> Result<serde_json::Value, RenderError> {
        let pairing = match &*self.inner()?.read() {
            Inner::Grib1(h) => h.stream.session.vector_pairing(u, v)?,
            Inner::Grib2(h) => h.stream.session.vector_pairing(u, v)?,
            Inner::Netcdf(f) => f.store()?.session.vector_pairing(u, v)?,
            Inner::Zarr(h) => h.session.vector_pairing(u, v)?,
        };
        to_js(serde_json::to_value(pairing))
    }

    /// See `vector_mismatch_for_js`.
    pub(crate) fn vector_mismatch(&self, u: u32, v: u32) -> Result<serde_json::Value, RenderError> {
        let mismatch = match &*self.inner()?.read() {
            Inner::Grib1(h) => h.stream.session.vector_mismatch(u, v)?,
            Inner::Grib2(h) => h.stream.session.vector_mismatch(u, v)?,
            Inner::Netcdf(f) => f.store()?.session.vector_mismatch(u, v)?,
            Inner::Zarr(h) => h.session.vector_mismatch(u, v)?,
        };
        to_js(serde_json::to_value(mismatch))
    }

    /// See `message_groups_for_js`.
    pub(crate) fn message_groups(&self) -> Result<serde_json::Value, RenderError> {
        let groups = match &*self.inner()?.read() {
            Inner::Grib1(h) => h.stream.session.message_groups()?,
            Inner::Grib2(h) => h.stream.session.message_groups()?,
            Inner::Netcdf(f) => f.store()?.session.message_groups()?,
            Inner::Zarr(h) => h.session.message_groups()?,
        };
        to_js(serde_json::to_value(groups))
    }

    /// See `find_messages_for_js`.
    pub(crate) fn find_messages(&self, filter: serde_json::Value) -> Result<Vec<u32>, RenderError> {
        refuse_unknown_keys(&filter, MESSAGE_FILTER_FIELDS)?;
        let filter: MessageFilter = read_request(filter, "filter")?;
        match &*self.inner()?.read() {
            Inner::Grib1(h) => Ok(h.stream.session.find_messages(&filter)?),
            Inner::Grib2(h) => Ok(h.stream.session.find_messages(&filter)?),
            Inner::Zarr(h) => Ok(h.session.find_messages(&filter)?),
            Inner::Netcdf(_) => Err(RenderError::from(wrong_addressing(
                Addressing::Variables,
                "find_messages",
                Some("variable"),
            ))),
        }
    }

    /// See `variable_for_js`.
    pub(crate) fn variable(&self, name: &str) -> Result<serde_json::Value, RenderError> {
        let variable = match &*self.inner()?.read() {
            Inner::Grib1(h) => h.stream.session.variable(name)?,
            Inner::Grib2(h) => h.stream.session.variable(name)?,
            Inner::Zarr(h) => h.session.variable(name)?,
            // A file with no variables refuses the name as an empty list
            // does.
            Inner::Netcdf(f) => match f.listed() {
                Some(h) => h.session.variable(name)?,
                None => fieldglass::variable_named(&[], &[], name)?,
            },
        };
        to_js(serde_json::to_value(variable))
    }

    /// See `metadata_for_js`.
    pub(crate) fn metadata(&self) -> Result<DatasetMeta, RenderError> {
        match &*self.inner()?.read() {
            Inner::Netcdf(h) => Ok(h.metadata()),
            _ => Err(Error::unsupported(
                "`metadata` describes a NetCDF file, and this handle holds another \
                         container"
                    .to_string(),
            )
            .into()),
        }
    }

    /// See `decode_for_js`.
    pub(crate) fn decode(
        &self,
        index: u32,
        options: Option<serde_json::Value>,
    ) -> Result<DecodedGrid, RenderError> {
        let options = decode_options(options)?;
        let inner = self.inner()?;
        let inner = inner.read();
        on_messages!(&*inner, |h| h.decode(index, &options)).ok_or_else(|| {
            let mode = mode_of(&inner);
            let instead = instead_in(&mode, "decode_slice");
            RenderError::from(wrong_addressing(mode, "decode", Some(instead)))
        })?
    }

    /// See `decode_slice_for_js`.
    pub(crate) fn decode_slice(
        &self,
        slice: serde_json::Value,
        options: Option<serde_json::Value>,
    ) -> Result<DecodedGrid, RenderError> {
        let slice: SliceRequest = read_request(slice, "slice")?;
        let options = decode_options(options)?;
        match &*self.inner()?.read() {
            Inner::Netcdf(h) => h.store()?.decode_slice(&slice, &options),
            Inner::Zarr(h) => h.decode_slice(&slice, &options),
            Inner::Grib1(_) | Inner::Grib2(_) => Err(RenderError::from(wrong_addressing(
                Addressing::Messages,
                "decode_slice",
                Some("decode"),
            ))),
        }
    }

    /// See `decode_line_for_js`.
    pub(crate) fn decode_line(
        &self,
        line: serde_json::Value,
        options: Option<serde_json::Value>,
    ) -> Result<LineResult, RenderError> {
        let line: LineRequest = read_request(line, "line")?;
        let options = decode_options(options)?;
        on_slices!(&*self.inner()?.read(), |h| h.line(
            line.variable,
            line.along_dim,
            &line.selection,
            &options
        ))
        .ok_or_else(|| {
            RenderError::from(
                wrong_addressing(Addressing::Messages, "decode_line", Some("decode"))
                    .with_hint(NO_AXES),
            )
        })?
    }

    /// See `decode_line_combined_for_js`.
    pub(crate) fn decode_line_combined(
        &self,
        line: serde_json::Value,
        options: Option<serde_json::Value>,
    ) -> Result<LineResult, RenderError> {
        let (a, b, op, read_b) = combined_lines(line)?;
        if a.along_dim != b.along_dim {
            return Err(Error::invalid_option(format!(
                "the two lines of a combined line run along the same axis; `a` reads along \
                 dimension {}, `b` along dimension {}",
                a.along_dim, b.along_dim
            ))
            .into());
        }
        let options = decode_options(options)?;
        on_slices!(&*self.inner()?.read(), |h| h
            .line_combined(&a, &b, read_b, &op, &options))
        .ok_or_else(|| {
            RenderError::from(
                wrong_addressing(Addressing::Messages, "decode_line_combined", Some("decode"))
                    .with_hint(NO_AXES),
            )
        })?
    }

    /// See `decode_display_for_js`.
    pub(crate) fn decode_display(
        &self,
        index: u32,
        options: Option<serde_json::Value>,
    ) -> Result<DisplayGrid, RenderError> {
        self.messages("decode_display", "decode_slice")?
            .stream()
            .decode_display(index, options)
    }

    /// See `render_display_grid_for_js`.
    pub(crate) fn render_display_grid(
        &self,
        field: &DisplayGrid,
        full_stats: Option<serde_json::Value>,
        options: &RenderOptions,
    ) -> Result<RenderedGrid, RenderError> {
        drop(self.inner()?);
        render_display_grid(field, full_stats, options)
    }

    /// See `project_overlay_for_js`.
    pub(crate) fn project_overlay(
        &self,
        target: serde_json::Value,
        options: RenderOptions,
        lines: Polylines<'_>,
    ) -> Result<ProjectedOverlay, RenderError> {
        let Polylines {
            latlon,
            ring_lengths,
        } = lines;
        self.project_latlon(target, options, &latlon, &ring_lengths)
    }

    /// `project_overlay` over the polylines' two arrays.
    pub(crate) fn project_latlon(
        &self,
        target: serde_json::Value,
        options: RenderOptions,
        latlon: &[f64],
        ring_lengths: &[u32],
    ) -> Result<ProjectedOverlay, RenderError> {
        let field = match grid_target(target)? {
            GridTarget::One(f) | GridTarget::Combined { a: f, .. } => f,
        };
        match (&*self.inner()?.read(), field) {
            (Inner::Grib1(h), GridField::Message(i)) => {
                Ok(h.project_overlay(i, options, latlon, ring_lengths)?)
            }
            (Inner::Grib2(h), GridField::Message(i)) => {
                Ok(h.project_overlay(i, options, latlon, ring_lengths)?)
            }
            (Inner::Netcdf(h), GridField::Slice(s)) => Ok(h.store()?.project_overlay(
                s.variable,
                s.y_dim,
                s.x_dim,
                options,
                latlon,
                ring_lengths,
            )?),
            (Inner::Zarr(h), GridField::Slice(s)) => {
                Ok(h.project_overlay(s.variable, s.y_dim, s.x_dim, options, latlon, ring_lengths)?)
            }
            (inner, _) => Err(wrong_target(inner, "project_overlay")),
        }
    }

    /// See `project_vectors_for_js`.
    pub(crate) fn project_vectors(
        &self,
        pair: VectorPair,
        options: RenderOptions,
    ) -> Result<ProjectedVectors, RenderError> {
        let VectorPair {
            u,
            v,
            over,
            spacing,
            component_frame,
        } = pair;
        let component_frame = component_frame
            .map(|name| name.parse::<fieldglass::ComponentFrame>())
            .transpose()
            .map_err(Error::from)?;
        // Under the read lock (#1527), as every other read of the handle is.
        let shared = self.inner()?;
        let guard = shared.read();
        let inner: &Inner = &guard;
        let fields = (
            grid_field(u)?,
            grid_field(v)?,
            over.map(grid_field).transpose()?,
        );
        // The three are addressed as the handle's container is: all messages,
        // or all slices.
        let messages = || match fields.clone() {
            (GridField::Message(u), GridField::Message(v), None) => Ok((u, v, None)),
            (GridField::Message(u), GridField::Message(v), Some(GridField::Message(o))) => {
                Ok((u, v, Some(o)))
            }
            _ => Err(wrong_target(inner, "project_vectors")),
        };
        let slices = || match fields.clone() {
            (GridField::Slice(u), GridField::Slice(v), None) => Ok((u, v, None)),
            (GridField::Slice(u), GridField::Slice(v), Some(GridField::Slice(o))) => {
                Ok((u, v, Some(o)))
            }
            _ => Err(wrong_target(inner, "project_vectors")),
        };
        match inner {
            Inner::Grib1(h) => {
                let (u, v, over) = messages()?;
                h.project_vectors(u, v, over, options, spacing, component_frame)
            }
            Inner::Grib2(h) => {
                let (u, v, over) = messages()?;
                h.project_vectors(u, v, over, options, spacing, component_frame)
            }
            Inner::Netcdf(h) => {
                let (u, v, over) = slices()?;
                h.store()?
                    .project_vectors(&u, &v, over.as_ref(), options, spacing, component_frame)
            }
            Inner::Zarr(h) => {
                let (u, v, over) = slices()?;
                h.project_vectors(&u, &v, over.as_ref(), options, spacing, component_frame)
            }
        }
    }

    /// See `zonal_mean_for_js`.
    pub(crate) fn zonal_mean(&self, target: serde_json::Value) -> Result<LineResult, RenderError> {
        let shared = self.inner()?;
        let held = shared.read();
        let inner = &*held;
        match grid_target(target)? {
            GridTarget::One(field) => match (inner, field) {
                (Inner::Grib1(h), GridField::Message(i)) => Ok(h.zonal_mean(i)?),
                (Inner::Grib2(h), GridField::Message(i)) => Ok(h.zonal_mean(i)?),
                (Inner::Netcdf(h), GridField::Slice(s)) => {
                    Ok(h.store()?
                        .zonal_mean(s.variable, s.y_dim, s.x_dim, h.store()?.held(&s)?)?)
                }
                (Inner::Zarr(h), GridField::Slice(s)) => {
                    Ok(h.zonal_mean(s.variable, s.y_dim, s.x_dim, h.held(&s)?)?)
                }
                (inner, _) => Err(wrong_target(inner, "zonal_mean")),
            },
            GridTarget::Combined { a, b, op } => match (inner, a, b) {
                (Inner::Grib1(h), GridField::Message(a), GridField::Message(b)) => {
                    Ok(h.zonal_mean_combined(a, b, &op)?)
                }
                (Inner::Grib2(h), GridField::Message(a), GridField::Message(b)) => {
                    Ok(h.zonal_mean_combined(a, b, &op)?)
                }
                (Inner::Netcdf(h), GridField::Slice(a), GridField::Slice(b)) => {
                    same_axes(&a, &b)?;
                    Ok(h.store()?.zonal_mean_slice_combined(&a, &b, &op)?)
                }
                (Inner::Zarr(h), GridField::Slice(a), GridField::Slice(b)) => {
                    same_axes(&a, &b)?;
                    Ok(h.zonal_mean_slice_combined(&a, &b, &op)?)
                }
                (inner, _, _) => Err(wrong_target(inner, "zonal_mean")),
            },
        }
    }

    /// See `export_csv_for_js`: the CSV's bytes.
    pub(crate) fn export_csv(
        &self,
        field: serde_json::Value,
        format: String,
    ) -> Result<Vec<u8>, RenderError> {
        let shared = self.inner()?;
        let held = shared.read();
        let inner = &*held;
        let field = grid_field(field)?;
        let format: fieldglass::CsvFormat = format.parse().map_err(Error::from)?;
        Ok(match (inner, field) {
            (Inner::Grib1(h), GridField::Message(i)) => h.export_csv(i, format)?,
            (Inner::Grib2(h), GridField::Message(i)) => h.export_csv(i, format)?,
            (Inner::Netcdf(h), GridField::Slice(s)) => {
                h.store()?
                    .export_csv(s.variable, s.y_dim, s.x_dim, h.store()?.held(&s)?, format)?
            }
            (Inner::Zarr(h), GridField::Slice(s)) => {
                h.export_csv(s.variable, s.y_dim, s.x_dim, h.held(&s)?, format)?
            }
            (inner, _) => return Err(wrong_target(inner, "export_csv")),
        })
    }

    /// See `slice_grid_for_js`.
    pub(crate) fn slice_grid(&self, axes: &SliceAxes) -> Result<SliceGrid, RenderError> {
        let variable = axes.variable;
        on_slices!(&*self.inner()?.read(), |h| h
            .slice_grid(variable, axes.y_dim, axes.x_dim))
        .ok_or_else(|| {
            RenderError::from(
                wrong_addressing(Addressing::Messages, "slice_grid", Some("message"))
                    .with_hint("read its grid"),
            )
        })?
    }

    /// See `axis_values_for_js`.
    pub(crate) fn axis_values(
        &self,
        variable: u32,
        dim: u32,
    ) -> Result<serde_json::Value, RenderError> {
        on_slices!(&*self.inner()?.read(), |h| h.axis_values(variable, dim)).ok_or_else(|| {
            RenderError::from(
                wrong_addressing(Addressing::Messages, "axis_values", Some("message"))
                    .with_hint(NO_AXES),
            )
        })?
    }

    /// See `set_p1_for_js`: the edited file's bytes.
    pub(crate) fn set_p1(&self, index: u32, value: u32) -> Result<Vec<u8>, RenderError> {
        match &*self.inner()?.read() {
            Inner::Grib1(h) => Ok(h.patched_p1_bytes(index, value)?),
            _ => Err(Error::unsupported(
                "`setP1` edits a GRIB1 message, and this handle holds another container"
                    .to_string(),
            )
            .into()),
        }
    }
}

/// The pipeline twins for a combined target whose `b` is read from another
/// handle (#1070). Each takes `file_b`, the handle a target's `fileB` named,
/// and with none is the twin of its name without `_with`.
impl Handle {
    /// `render_grid`, with `b` read from `file_b` when given.
    pub(crate) fn render_grid_with(
        &self,
        file_b: Option<&Handle>,
        target: serde_json::Value,
        options: RenderOptions,
    ) -> Result<RenderedGrid, RenderError> {
        let Some(file_b) = file_b else {
            return self.render_grid(target, options);
        };
        self.across(file_b, target, "render_grid", |warps, a, b, op| {
            across::render(warps, a, b, op, &options)
        })
    }

    /// `project_contours`, with `b` read from `file_b` when given.
    pub(crate) fn project_contours_with(
        &self,
        file_b: Option<&Handle>,
        target: serde_json::Value,
        options: RenderOptions,
        interval: Option<f64>,
    ) -> Result<ProjectedOverlay, RenderError> {
        let Some(file_b) = file_b else {
            return self.project_contours(target, options, interval);
        };
        self.across(file_b, target, "project_contours", |warps, a, b, op| {
            across::contours(warps, a, b, op, &options, interval)
        })
    }

    /// `probe_pixel`, with `b` read from `file_b` when given.
    pub(crate) fn probe_pixel_with(
        &self,
        file_b: Option<&Handle>,
        target: serde_json::Value,
        options: RenderOptions,
        px: u32,
        py: u32,
    ) -> Result<Option<ProbeResult>, RenderError> {
        let Some(file_b) = file_b else {
            return self.probe_pixel(target, options, px, py);
        };
        // `across`'s sequence, and then each band-limited side's full detail
        // at the cell the probe landed on, as one handle's combined probe
        // reads it (#2769). `a`'s is worked out under `a`'s lock, which is
        // then let go of before `b`'s is taken again, so the two are still
        // never held at once.
        let (field_a, field_b, op) = combined_across(target)?;
        let b = file_b
            .inner()?
            .read()
            .operand(field_b.clone(), true, "probe_pixel")?;
        let (a, mut probed, detail_a) = {
            let shared = self.inner()?;
            let held = shared.read();
            let a = held.operand(field_a.clone(), false, "probe_pixel")?;
            let probed = across::probe(held.warps()?, &a, &b, &op, &options, (px, py))?;
            let detail_a = match &probed {
                Some(p) if a.band_limited() => held.full_detail(field_a, p.grid_i, p.grid_j)?,
                _ => None,
            };
            (a, probed, detail_a)
        };
        if let Some(p) = probed.as_mut() {
            let detail_b = if b.band_limited() {
                file_b
                    .inner()?
                    .read()
                    .full_detail(field_b, p.grid_i, p.grid_j)?
            } else {
                None
            };
            across::with_full_detail(p, &a, &b, detail_a.as_ref(), detail_b.as_ref(), &op)?;
        }
        Ok(probed)
    }

    /// `zonal_mean`, with `b` read from `file_b` when given.
    pub(crate) fn zonal_mean_with(
        &self,
        file_b: Option<&Handle>,
        target: serde_json::Value,
    ) -> Result<LineResult, RenderError> {
        let Some(file_b) = file_b else {
            return self.zonal_mean(target);
        };
        self.across(file_b, target, "zonal_mean", |_, a, b, op| {
            across::zonal_mean(a, b, op)
        })
    }

    /// Read a combined target's `a` from this handle and its `b` from
    /// `file_b`, and hand both to `run` with this handle's warp memo.
    ///
    /// The op is refused before either field is read, as a combine on one
    /// handle refuses it. `b` is read first and its handle let go of before
    /// this one is taken, so neither lock is held while the other is waited
    /// on: `file_b` may be this handle.
    fn across<T>(
        &self,
        file_b: &Handle,
        target: serde_json::Value,
        called: &str,
        run: impl FnOnce(
            &fieldglass::WarpMemo,
            &across::Operand,
            &across::Operand,
            &str,
        ) -> Result<T, RenderError>,
    ) -> Result<T, RenderError> {
        let (a, b, op) = combined_across(target)?;
        let b = file_b.inner()?.read().operand(b, true, called)?;
        let shared = self.inner()?;
        let held = shared.read();
        let a = held.operand(a, false, called)?;
        run(held.warps()?, &a, &b, &op)
    }

    /// See `grid_mismatch_for_js`.
    pub(crate) fn grid_mismatch(
        &self,
        a: serde_json::Value,
        other: &Handle,
        b: serde_json::Value,
    ) -> Result<Option<String>, RenderError> {
        let (a, b) = (grid_field(a)?, grid_field(b)?);
        // One handle at a time, as `across` reads them.
        let b = other.inner()?.read().placement(b)?;
        let a = self.inner()?.read().placement(a)?;
        Ok(across::aligned_or_why(&a, &b))
    }
}

/// A combined target whose `b` is read from another handle, read strictly:
/// a single field is refused, as it has no `b`, and so is an op this build
/// does not know, before either field is read, as a combine on one handle
/// refuses it.
fn combined_across(
    target: serde_json::Value,
) -> Result<(GridField, GridField, String), RenderError> {
    let GridTarget::Combined { a, b, op } = grid_target(target)? else {
        return Err(unreadable(
            "target",
            &"`fileB` names the file a combined target's `b` is read from, and a single \
              field has no `b`",
        ));
    };
    fieldglass::op_from_wire(&op).into_refusal()?;
    Ok((a, b, op))
}

/// What a container answers for one field of a combined map read across two
/// handles (#1070).
impl Inner {
    /// Field `field` as an operand; `kept` as `MessageStream::operand` takes
    /// it. `called` names the call in the refusal of a field of the wrong
    /// kind for this container.
    fn operand(
        &self,
        field: GridField,
        kept: bool,
        called: &str,
    ) -> Result<across::Operand, RenderError> {
        match (self, field) {
            (Inner::Grib1(h), GridField::Message(i)) => h.stream.operand(i, kept),
            (Inner::Grib2(h), GridField::Message(i)) => h.stream.operand(i, kept),
            (Inner::Netcdf(h), GridField::Slice(s)) => h.store()?.operand(&s, kept),
            (Inner::Zarr(h), GridField::Slice(s)) => h.operand(&s, kept),
            (inner, _) => Err(wrong_target(inner, called)),
        }
    }

    /// The full-detail value of field `field` at cell `(grid_i, grid_j)`,
    /// as `MessageStream::full_detail` answers it: `None` for a slice, whose
    /// values are the file's own.
    fn full_detail(
        &self,
        field: GridField,
        grid_i: Option<i32>,
        grid_j: Option<i32>,
    ) -> Result<Option<fieldglass::FullDetail>, RenderError> {
        match (self, field) {
            (Inner::Grib1(h), GridField::Message(i)) => h.stream.full_detail(i, grid_i, grid_j),
            (Inner::Grib2(h), GridField::Message(i)) => h.stream.full_detail(i, grid_i, grid_j),
            (Inner::Netcdf(_) | Inner::Zarr(_), GridField::Slice(_)) => Ok(None),
            (inner, _) => Err(wrong_target(inner, "probe_pixel")),
        }
    }

    /// Where field `field` sits, decoding nothing.
    fn placement(&self, field: GridField) -> Result<across::Placement, RenderError> {
        match (self, field) {
            (Inner::Grib1(h), GridField::Message(i)) => h.stream.placement(i),
            (Inner::Grib2(h), GridField::Message(i)) => h.stream.placement(i),
            (Inner::Netcdf(h), GridField::Slice(s)) => h.store()?.placement(&s),
            (Inner::Zarr(h), GridField::Slice(s)) => h.placement(&s),
            (inner, _) => Err(wrong_target(inner, "grid_mismatch")),
        }
    }

    /// The container's warp memo, which a map drawn on its grid goes through.
    fn warps(&self) -> Result<&fieldglass::WarpMemo, RenderError> {
        Ok(match self {
            Inner::Grib1(h) => &h.stream.warps,
            Inner::Grib2(h) => &h.stream.warps,
            Inner::Netcdf(h) => &h.store()?.warps,
            Inner::Zarr(h) => &h.warps,
        })
    }
}

/// The three pipeline twins with a combined form.
impl Handle {
    /// See `render_grid_for_js`.
    pub(crate) fn render_grid(
        &self,
        target: serde_json::Value,
        options: RenderOptions,
    ) -> Result<RenderedGrid, RenderError> {
        let shared = self.inner()?;
        let held = shared.read();
        let inner = &*held;
        match grid_target(target)? {
            GridTarget::One(field) => match (inner, field) {
                (Inner::Grib1(h), GridField::Message(i)) => h.render_grid(i, options),
                (Inner::Grib2(h), GridField::Message(i)) => h.render_grid(i, options),
                (Inner::Netcdf(h), GridField::Slice(s)) => h.store()?.render_slice(
                    s.variable,
                    s.y_dim,
                    s.x_dim,
                    h.store()?.held(&s)?,
                    options,
                ),
                (Inner::Zarr(h), GridField::Slice(s)) => {
                    h.render_slice(s.variable, s.y_dim, s.x_dim, h.held(&s)?, options)
                }
                (inner, _) => Err(wrong_target(inner, "render_grid")),
            },
            GridTarget::Combined { a, b, op } => match (inner, a, b) {
                (Inner::Grib1(h), GridField::Message(a), GridField::Message(b)) => {
                    h.render_grid_combined(a, b, op, options)
                }
                (Inner::Grib2(h), GridField::Message(a), GridField::Message(b)) => {
                    h.render_grid_combined(a, b, op, options)
                }
                (Inner::Netcdf(h), GridField::Slice(a), GridField::Slice(b)) => {
                    same_axes(&a, &b)?;
                    h.store()?.render_slice_combined(
                        a.variable,
                        a.y_dim,
                        a.x_dim,
                        h.store()?.held(&a)?,
                        b.variable,
                        h.store()?.held(&b)?,
                        op,
                        options,
                    )
                }
                (Inner::Zarr(h), GridField::Slice(a), GridField::Slice(b)) => {
                    same_axes(&a, &b)?;
                    h.render_slice_combined(
                        a.variable,
                        a.y_dim,
                        a.x_dim,
                        h.held(&a)?,
                        b.variable,
                        h.held(&b)?,
                        op,
                        options,
                    )
                }
                (inner, _, _) => Err(wrong_target(inner, "render_grid")),
            },
        }
    }

    /// See `project_contours_for_js`.
    pub(crate) fn project_contours(
        &self,
        target: serde_json::Value,
        options: RenderOptions,
        interval: Option<f64>,
    ) -> Result<ProjectedOverlay, RenderError> {
        let shared = self.inner()?;
        let held = shared.read();
        let inner = &*held;
        match grid_target(target)? {
            GridTarget::One(field) => match (inner, field) {
                (Inner::Grib1(h), GridField::Message(i)) => {
                    h.project_contours(i, options, interval)
                }
                (Inner::Grib2(h), GridField::Message(i)) => {
                    h.project_contours(i, options, interval)
                }
                (Inner::Netcdf(h), GridField::Slice(s)) => h.store()?.project_contours(
                    s.variable,
                    s.y_dim,
                    s.x_dim,
                    h.store()?.held(&s)?,
                    options,
                    interval,
                ),
                (Inner::Zarr(h), GridField::Slice(s)) => {
                    h.project_contours(s.variable, s.y_dim, s.x_dim, h.held(&s)?, options, interval)
                }
                (inner, _) => Err(wrong_target(inner, "project_contours")),
            },
            GridTarget::Combined { a, b, op } => match (inner, a, b) {
                (Inner::Grib1(h), GridField::Message(a), GridField::Message(b)) => {
                    h.project_contours_combined(a, b, op, options, interval)
                }
                (Inner::Grib2(h), GridField::Message(a), GridField::Message(b)) => {
                    h.project_contours_combined(a, b, op, options, interval)
                }
                (Inner::Netcdf(h), GridField::Slice(a), GridField::Slice(b)) => {
                    same_axes(&a, &b)?;
                    h.store()?.project_contours_slice_combined(
                        a.variable,
                        a.y_dim,
                        a.x_dim,
                        h.store()?.held(&a)?,
                        b.variable,
                        h.store()?.held(&b)?,
                        op,
                        options,
                        interval,
                    )
                }
                (Inner::Zarr(h), GridField::Slice(a), GridField::Slice(b)) => {
                    same_axes(&a, &b)?;
                    h.project_contours_slice_combined(
                        a.variable,
                        a.y_dim,
                        a.x_dim,
                        h.held(&a)?,
                        b.variable,
                        h.held(&b)?,
                        op,
                        options,
                        interval,
                    )
                }
                (inner, _, _) => Err(wrong_target(inner, "project_contours")),
            },
        }
    }

    /// See `probe_pixel_for_js`.
    pub(crate) fn probe_pixel(
        &self,
        target: serde_json::Value,
        options: RenderOptions,
        px: u32,
        py: u32,
    ) -> Result<Option<ProbeResult>, RenderError> {
        let shared = self.inner()?;
        let held = shared.read();
        let inner = &*held;
        match grid_target(target)? {
            GridTarget::One(field) => match (inner, field) {
                (Inner::Grib1(h), GridField::Message(i)) => h.probe(i, options, px, py),
                (Inner::Grib2(h), GridField::Message(i)) => h.probe(i, options, px, py),
                (Inner::Netcdf(h), GridField::Slice(s)) => h.store()?.probe(
                    s.variable,
                    s.y_dim,
                    s.x_dim,
                    h.store()?.held(&s)?,
                    options,
                    px,
                    py,
                ),
                (Inner::Zarr(h), GridField::Slice(s)) => {
                    h.probe(s.variable, s.y_dim, s.x_dim, h.held(&s)?, options, px, py)
                }
                (inner, _) => Err(wrong_target(inner, "probe_pixel")),
            },
            GridTarget::Combined { a, b, op } => match (inner, a, b) {
                (Inner::Grib1(h), GridField::Message(a), GridField::Message(b)) => {
                    h.probe_combined(a, b, op, options, px, py)
                }
                (Inner::Grib2(h), GridField::Message(a), GridField::Message(b)) => {
                    h.probe_combined(a, b, op, options, px, py)
                }
                (Inner::Netcdf(h), GridField::Slice(a), GridField::Slice(b)) => {
                    same_axes(&a, &b)?;
                    h.store()?.probe_slice_combined(
                        a.variable,
                        a.y_dim,
                        a.x_dim,
                        h.store()?.held(&a)?,
                        b.variable,
                        h.store()?.held(&b)?,
                        op,
                        options,
                        px,
                        py,
                    )
                }
                (Inner::Zarr(h), GridField::Slice(a), GridField::Slice(b)) => {
                    same_axes(&a, &b)?;
                    h.probe_slice_combined(
                        a.variable,
                        a.y_dim,
                        a.x_dim,
                        h.held(&a)?,
                        b.variable,
                        h.held(&b)?,
                        op,
                        options,
                        px,
                        py,
                    )
                }
                (inner, _, _) => Err(wrong_target(inner, "probe_pixel")),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    //! The dispatch through the one handle (#1073): what a target reads as,
    //! which container answers it, and what the wrong question is told.

    use super::*;
    use crate::netcdf_slice_tests::opts;
    use fieldglass::Selection;
    use serde_json::json;

    const GRIB1: &[u8] =
        include_bytes!("../../fieldglass-grib1/tests/fixtures/cmc_wind_300_2010052400_p012.grib");
    const GRIB2: &[u8] =
        include_bytes!("../../fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2");
    const ERSST: &[u8] =
        include_bytes!("../../fieldglass-netcdf/tests/fixtures/ersst_v5_187001_cdf1.nc");
    const GEOTIFF: &[u8] =
        include_bytes!("../../fieldglass-geotiff/tests/fixtures/scaled_i16_3band.tif");

    fn code(e: &RenderError) -> Option<&'static str> {
        e.api().map(Error::code)
    }

    #[test]
    fn default_palette_reads_a_listed_fingerprint() {
        // A direction, two temperatures, an ensemble spread (4.12), a
        // standard deviation over time (4.8), an ensemble mean (4.12), a
        // change over time (4.8) and a probability (4.9): the subject a host
        // builds passes the fingerprint as listed, and the engine judges it.
        let handle = Handle::from_vec(
            include_bytes!("../../fieldglass/tests/fixtures/palette_defaults.grib2").to_vec(),
        )
        .expect("opens");
        let directions: Vec<bool> = (0..8)
            .map(|i| {
                let listing = handle.message_listing(i).expect("listed");
                let subject = json!({
                    "units": listing["units"],
                    "parameter": listing["parameter"],
                    "fingerprint": listing["fingerprint"],
                });
                !default_palette(subject).expect("a subject").is_null()
            })
            .collect();
        assert_eq!(
            directions,
            [true, false, false, false, false, true, false, false]
        );
        let e =
            default_palette(json!({ "fingerprint": { "edition": "grib3" } })).expect_err("refused");
        assert_eq!(code(&e), Some("invalid_option"), "{e}");
    }

    #[test]
    fn default_palette_answers_as_the_engine_and_refuses_as_the_browser_module() {
        // A difference and a direction get their defaults, on the wire.
        let diff = default_palette(json!({ "combineOp": "b_minus_a" })).expect("known");
        assert_eq!(diff["colormap"], "balance");
        assert_eq!(diff["reason"], "difference");
        assert_eq!(diff["rangeCenter"], 0.0);
        assert!(diff["rangeMin"].is_null() && diff["rangeMax"].is_null());
        let dir = default_palette(json!({
            "units": "degree true",
            "parameter": "Wind direction (from which blowing)",
        }))
        .expect("known");
        assert_eq!(dir["colormap"], "phase");
        assert_eq!(dir["reason"], "direction");
        assert_eq!(
            (dir["rangeMin"].as_f64(), dir["rangeMax"].as_f64()),
            (Some(0.0), Some(360.0))
        );
        // Any other field: null.
        assert!(
            default_palette(json!({ "units": "K" }))
                .expect("known")
                .is_null()
        );
        assert!(default_palette(json!({})).expect("known").is_null());
        // A misspelt key, an unknown op and a non-object are refused.
        for bad in [
            json!({ "standard_name": "wind_from_direction" }),
            json!({ "combineOp": "a-b" }),
            json!(null),
            json!(["degree"]),
        ] {
            let e = default_palette(bad.clone()).expect_err("refused");
            assert_eq!(code(&e), Some("invalid_option"), "{bad}: {e}");
        }
    }

    /// `sst` and `ssta`, on the same `lat × lon` plane, as this host numbers
    /// them.
    fn ersst() -> (Handle, u32, u32) {
        let handle = Handle::from_vec(ERSST.to_vec()).expect("ERSST opens");
        let variables = handle.variables().expect("lists");
        let index = |name: &str| {
            variables
                .iter()
                .find(|v| v.name == name)
                .map(|v| v.index)
                .expect("listed")
        };
        (handle, index("sst"), index("ssta"))
    }

    /// A `lat × lon` plane of an ERSST variable: `time` and `lev` have one
    /// step each, so the selection names neither.
    fn slice(variable: u32) -> serde_json::Value {
        json!({ "variable": variable, "yDim": 2, "xDim": 3, "selection": {} })
    }

    /// `indices`, one per axis of `variable`, as the selection naming them,
    /// the `drawn` axes left out.
    fn steps(handle: &Handle, variable: u32, drawn: &[u32], indices: &[u32]) -> Selection {
        let listed = handle.variables().expect("lists");
        let v = listed.iter().find(|v| v.index == variable).expect("listed");
        Selection::from_indices(&v.dims, drawn, indices).expect("one index per axis")
    }

    /// [`steps`] as a host sends it.
    fn steps_json(
        handle: &Handle,
        variable: u32,
        drawn: &[u32],
        indices: &[u32],
    ) -> serde_json::Value {
        serde_json::to_value(steps(handle, variable, drawn, indices)).expect("serializes")
    }

    #[test]
    fn open_detects_each_container_and_says_how_it_is_addressed() {
        for (bytes, format, addressing, count) in [
            (GRIB1, "grib1", "messages", 1),
            (GRIB2, "grib2", "messages", 1),
            (ERSST, "netcdf", "variables", 0),
            (GEOTIFF, "geotiff", "variables", 0),
        ] {
            let handle = Handle::from_vec(bytes.to_vec()).expect("opens");
            assert_eq!(handle.format().unwrap(), json!(format));
            assert_eq!(handle.addressing().unwrap(), json!(addressing));
            assert_eq!(handle.count().unwrap(), count, "{format}");
        }
    }

    /// A GeoTIFF is opened by the addon (#1980): its first image is one
    /// variable on band, y and x, and a band decodes as the session decodes
    /// it, each band unpacked by its own scale and offset.
    #[test]
    fn a_geotiff_opens_and_each_band_decodes_as_the_session_decodes_it() {
        let handle = Handle::from_vec(GEOTIFF.to_vec()).expect("a GeoTIFF opens");
        let variables = handle.variables().expect("lists");
        assert_eq!(variables.len(), 1);
        assert_eq!(variables[0].name, "band_data");
        let session = fieldglass::Session::open(GEOTIFF.to_vec()).unwrap();
        for band in 0..3u32 {
            let ours = handle
                .decode_slice(
                    json!({ "variable": 0, "yDim": 1, "xDim": 2, "selection": { "band": { "index": band } } }),
                    None,
                )
                .expect("a band decodes");
            let theirs = session
                .decode_slice(
                    0,
                    1,
                    2,
                    &Selection::new().with_index("band", band),
                    &DecodeOptions::default(),
                )
                .unwrap();
            assert_eq!((ours.ni, ours.nj), (64, 48));
            assert_eq!(
                ours.stats,
                serde_json::to_value(&theirs.stats).unwrap(),
                "band {band}"
            );
        }
    }

    /// A variable stored through a filter this build does not decode crosses
    /// with `unreadable` naming it (#1136), as JSON the API's `VariableInfo`
    /// parses back from, and a slice of it is refused with the reason it
    /// gives. A variable that reads crosses with `unreadable: null`.
    #[test]
    fn an_unreadable_variable_crosses_marked() {
        let bzip2 =
            include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_bzip2_chunks.nc");
        let handle = Handle::from_vec(bzip2.to_vec()).expect("opens");
        let listed = serde_json::to_value(handle.variables().expect("lists")).expect("serializes");
        let bz = listed
            .as_array()
            .and_then(|l| l.iter().find(|v| v["name"] == "bz"))
            .expect("bz is listed");
        assert_eq!(
            bz["unreadable"]["cause"],
            json!({ "code": "unsupported_codec", "codec": "BZIP2" })
        );
        let reason = bz["unreadable"]["reason"].as_str().expect("a reason");
        assert!(reason.contains("HDF5 filter id 307"), "{reason}");
        let e = handle
            .decode_slice(
                json!({ "variable": bz["index"], "yDim": 0, "xDim": 1, "selection": {} }),
                None,
            )
            .expect_err("refused");
        let said = e.api().map(Error::message).unwrap_or_default();
        assert!(said.contains(reason), "{said}");
        assert!(said.contains("(at variable \"bz\")"), "{said}");
        let back: Vec<VariableInfo> = serde_json::from_value(listed).expect("the API's type");
        assert!(
            back.iter()
                .all(|v| v.name == "bz" || v.unreadable.is_none())
        );

        let (ersst, _, _) = ersst();
        let listed = serde_json::to_value(ersst.variables().expect("lists")).expect("serializes");
        assert!(
            listed
                .as_array()
                .expect("a list")
                .iter()
                .all(|v| v["unreadable"].is_null()),
            "{listed}"
        );
    }

    #[test]
    fn bytes_that_are_no_container_are_unsupported_format() {
        let e = Handle::from_vec(b"not a weather file".to_vec()).expect_err("refused");
        assert_eq!(code(&e), Some("unsupported_format"), "{e}");
    }

    #[test]
    fn a_closed_handle_refuses_every_call_and_closes_twice() {
        let handle = Handle::from_vec(GRIB2.to_vec()).expect("opens");
        handle.close();
        handle.close();
        let e = handle.count().expect_err("closed");
        assert!(e.to_string().contains("closed"), "{e}");
        assert_eq!(code(&e), Some("closed"), "{e}");
        let e = handle
            .render_grid(json!(0), opts("source"))
            .expect_err("closed");
        assert_eq!(code(&e), Some("closed"), "{e}");
    }

    /// The addon's own refusals carry an API code (#1203), the same one the
    /// browser module gives for the same input: a position the file does not
    /// list, a selection naming an axis the variable lacks, a drawn axis
    /// or one the variable lacks.
    #[test]
    fn the_addons_own_refusals_carry_an_api_code() {
        let (handle, sst, _) = ersst();
        let slice_of = |value: serde_json::Value| handle.decode_slice(value, None);
        let e = slice_of(slice(99)).expect_err("a variable the file does not list");
        assert_eq!(code(&e), Some("no_such_message"), "{e}");
        let typo = json!({ "variable": sst, "yDim": 2, "xDim": 3, "selection": { "tme": { "index": 0 } } });
        let e = slice_of(typo).expect_err("a selection naming an axis sst lacks");
        assert_eq!(code(&e), Some("invalid_option"), "{e}");
        assert!(e.to_string().contains(r#"did you mean "time"?"#), "{e}");
        // An axis the variable lacks, or one axis named twice: the reader
        // refuses these, so the code is whatever `Session` gives the same
        // request, and the two hosts agree on it.
        let session = fieldglass::Session::open(ERSST.to_vec()).expect("opens");
        for (y, x) in [(9, 3), (3, 3)] {
            let request = json!({ "variable": sst, "yDim": y, "xDim": x, "selection": {} });
            let e = slice_of(request.clone()).expect_err("a bad axis");
            let theirs = session
                .decode_slice(sst, y, x, &Selection::new(), &DecodeOptions::default())
                .expect_err("the session refuses it too");
            assert_eq!(code(&e), Some(theirs.code()), "{e}");
            // The map pipeline checks them first, and names the same kind of
            // fault.
            let e = handle
                .render_grid(request, opts("source"))
                .expect_err("a bad axis");
            assert_eq!(code(&e), Some("invalid_option"), "{e}");
        }
        // The map pipeline reaches the same checks by another route.
        let e = handle
            .render_grid(
                json!({ "variable": sst, "yDim": 2, "xDim": 3, "selection": { "lat": { "index": 0 } } }),
                opts("source"),
            )
            .expect_err("a selection naming a drawn axis");
        assert_eq!(code(&e), Some("invalid_option"), "{e}");
    }

    /// A directory that is no Zarr store is a container this build cannot open,
    /// and says so with that code (#1203).
    #[test]
    fn a_directory_that_is_no_store_is_unsupported_format() {
        // A directory in the repo that holds no Zarr marker.
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        let e = Handle::from_store(dir.to_string()).expect_err("no store");
        assert_eq!(code(&e), Some("unsupported_format"), "{e}");
        assert!(e.to_string().contains("is not a Zarr store"), "{e}");
    }

    #[test]
    fn each_mode_refuses_the_others_question_by_name() {
        let grib = Handle::from_vec(GRIB2.to_vec()).expect("opens");
        let (netcdf, sst, _) = ersst();
        for e in [
            netcdf.decode(0, None).expect_err("a message question"),
            netcdf.message(0).expect_err("a message question"),
            netcdf
                .render_grid(json!(0), opts("source"))
                .expect_err("a message target"),
            grib.decode_slice(slice(sst), None)
                .expect_err("a variable question"),
            grib.render_grid(slice(sst), opts("source"))
                .expect_err("a slice target"),
        ] {
            assert_eq!(code(&e), Some("wrong_addressing"), "{e}");
        }
        // A message stream answers the listing questions empty, as the browser
        // module does, rather than refusing them.
        assert_eq!(grib.variables().unwrap().len(), 0);
        assert_eq!(grib.left_out().unwrap(), json!([]));
        assert_eq!(grib.undrawable().unwrap(), json!([]));
    }

    /// `findings` is the session's, as wire data (#2004): a GRIB2 repair
    /// with its rule, and an empty list on a clean file and on NetCDF.
    #[test]
    fn findings_are_the_sessions() {
        let repaired = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../fieldglass-grib2/tests/validator_fixtures/values_count_no_bitmap.grib2"
        ))
        .expect("fixture");
        let found = Handle::from_vec(repaired)
            .expect("opens")
            .findings()
            .unwrap();
        let found = found.as_array().expect("an array");
        assert!(
            found
                .iter()
                .any(|f| f["rule"] == "grib2.data.count" && f["action"] == "repaired"),
            "{found:?}"
        );
        let clean = Handle::from_vec(GRIB2.to_vec()).expect("opens");
        assert_eq!(clean.findings().unwrap(), json!([]));
        let (netcdf, ..) = ersst();
        assert_eq!(netcdf.findings().unwrap(), json!([]));
    }

    #[test]
    fn a_target_reads_strictly() {
        assert_eq!(
            grid_target(json!(3)).unwrap(),
            GridTarget::One(GridField::Message(3))
        );
        assert_eq!(
            grid_target(slice(4)).unwrap(),
            GridTarget::One(GridField::Slice(SliceRequest::new(
                4,
                2,
                3,
                Selection::new()
            )))
        );
        assert_eq!(
            grid_target(json!({ "a": 1, "b": 2, "op": "a_minus_b" })).unwrap(),
            GridTarget::Combined {
                a: GridField::Message(1),
                b: GridField::Message(2),
                op: "a_minus_b".to_string(),
            }
        );
        for bad in [
            json!(-1),
            json!(1.5),
            json!("0"),
            json!({ "a": 1, "b": 2 }),
            json!({ "a": 1, "b": 2, "op": "a_minus_b", "c": 3 }),
            json!({ "variable": 0, "yDim": 2, "xDim": 3 }),
            json!({ "variable": 0, "yDim": 2, "xDim": 3, "selection": {}, "sliceIndex": 0 }),
            json!({ "variable": 0, "yDim": 2, "xDim": 3, "selection": { "time": 0 } }),
            json!({ "variable": 0, "yDim": 2, "xDim": 3, "selection": [0, 0, 0, 0] }),
        ] {
            let e = grid_target(bad.clone()).expect_err("refused");
            assert_eq!(code(&e), Some("invalid_option"), "{bad}: {e}");
        }
        // A serde-derived struct would read an array field by field; a request
        // is an object or nothing, as the browser module reads it.
        let positional = json!([4, 2, 3, [0, 0, 0, 0]]);
        for bad in [positional.clone(), json!([[4, 2, 3, [0, 0, 0, 0]]])] {
            let e = grid_target(bad.clone()).expect_err("refused");
            assert_eq!(code(&e), Some("invalid_option"), "{bad}: {e}");
        }
        let e = read_request::<SliceRequest>(positional, "slice").expect_err("refused");
        assert!(e.to_string().contains("not an object"), "{e}");
        let e = read_request::<LineRequest>(json!([4, 2, [0, 0]]), "line").expect_err("refused");
        assert_eq!(code(&e), Some("invalid_option"), "{e}");
        // Options objects too: an array is not decode options on either host.
        let grib = Handle::from_vec(GRIB2.to_vec()).expect("opens");
        for bad in [json!(["f64"]), json!("f64"), json!(3)] {
            let e = grib.decode(0, Some(bad.clone())).expect_err("refused");
            assert_eq!(code(&e), Some("invalid_option"), "{bad}: {e}");
            let e = grib
                .decode_display(0, Some(bad.clone()))
                .expect_err("refused");
            assert_eq!(code(&e), Some("invalid_option"), "{bad}: {e}");
        }
        assert!(
            grib.decode(0, Some(serde_json::Value::Null)).is_ok(),
            "null is the default"
        );
    }

    /// `a` and `b` reach the container in that order: the difference of two
    /// different variables is the mirror of its swap, and the same as the
    /// container's own combined render.
    #[test]
    fn a_combined_target_keeps_its_order() {
        let (handle, sst, ssta) = ersst();
        let combined = |a: u32, b: u32| {
            handle
                .render_grid(
                    json!({ "a": slice(a), "b": slice(b), "op": "a_minus_b" }),
                    opts("source"),
                )
                .expect("renders")
        };
        let forward = combined(sst, ssta);
        let backward = combined(ssta, sst);
        assert_eq!(forward.used_min.map(|v| -v), backward.used_max);
        let shared = handle.held();
        let held = shared.read();
        let Inner::Netcdf(file) = &*held else {
            panic!("a NetCDF handle");
        };
        // The file's store numbers variables as the listing does (#1807).
        let direct = file
            .render_slice_combined(
                sst,
                2,
                3,
                vec![0, 0, 0, 0],
                ssta,
                vec![0, 0, 0, 0],
                "a_minus_b".to_string(),
                opts("source"),
            )
            .expect("renders");
        assert_eq!(&forward.rgba[..], &direct.rgba[..]);
        assert_ne!(&forward.rgba[..], &backward.rgba[..]);
    }

    /// The 0.6 `sliceIndices` list is refused naming the `selection` that
    /// replaced it, as the browser module refuses it, whatever it holds: a
    /// plain array, or the index-keyed object napi hands a `Uint32Array` over
    /// as (#1075).
    #[test]
    fn the_slice_indices_of_0_6_are_refused_naming_selection() {
        let want =
            "the option \"sliceIndices\" was replaced by \"selection\" and is no longer read";
        for indices in [
            json!([0, 0, 0, 0]),
            json!({ "0": 0, "1": 1, "2": 0, "3": 0 }),
        ] {
            let e = grid_target(
                json!({ "variable": 4, "yDim": 2, "xDim": 3, "sliceIndices": indices }),
            )
            .expect_err("refused");
            assert_eq!(code(&e), Some("invalid_option"), "{e}");
            assert_eq!(e.api().map(|a| a.message()).as_deref(), Some(want));
            let e = read_request::<LineRequest>(
                json!({ "variable": 4, "alongDim": 0, "sliceIndices": indices }),
                "line",
            )
            .expect_err("refused");
            assert_eq!(e.api().map(|a| a.message()).as_deref(), Some(want));
        }
        // A selection by name reads as the request it names.
        assert_eq!(
            grid_target(json!({
                "variable": 4, "yDim": 2, "xDim": 3,
                "selection": { "time": { "index": 1 }, "lev": { "value": 0.0 } },
            }))
            .unwrap(),
            GridTarget::One(GridField::Slice(SliceRequest::new(
                4,
                2,
                3,
                Selection::new()
                    .with_index("time", 1)
                    .with_value("lev", 0.0)
            )))
        );
    }

    /// The listing is the API's own, numbered by position as `Session` numbers
    /// it, so the two hosts mean one variable by one number (#1073).
    #[test]
    fn a_netcdf_listing_is_the_sessions() {
        let (handle, _, _) = ersst();
        let session = fieldglass::Session::open(ERSST.to_vec()).expect("opens");
        assert_eq!(handle.variables().unwrap(), session.variables());
        let past = u32::try_from(session.variables().len()).unwrap();
        let e = handle
            .decode_slice(
                json!({ "variable": past, "yDim": 2, "xDim": 3, "selection": {} }),
                None,
            )
            .expect_err("past the list");
        assert_eq!(code(&e), Some("no_such_message"), "{e}");
    }

    /// A list of several strings reaches the metadata page element by
    /// element (#1733), beside the one-line CDL `value`, through the handle
    /// the extension opens a file with. A single string and a number have no
    /// elements, nor has a classic file's text.
    #[test]
    fn the_metadata_gives_each_string_of_a_list() {
        fn attribute(
            meta: &crate::DatasetMeta,
            object: Option<&str>,
            name: &str,
        ) -> (String, Vec<String>) {
            let attributes = match object {
                None => &meta.global_attributes,
                Some(v) => {
                    &meta
                        .variables
                        .iter()
                        .find(|var| var.name == v)
                        .unwrap_or_else(|| panic!("no variable {v}"))
                        .attributes
                }
            };
            let a = attributes
                .iter()
                .find(|a| a.name == name)
                .unwrap_or_else(|| panic!("no attribute {name}"));
            (a.value.clone(), a.elements.clone())
        }
        let netcdf4 =
            include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_string_attributes.nc");
        let meta = Handle::from_vec(netcdf4.to_vec())
            .expect("opens")
            .metadata()
            .unwrap();
        let (value, elements) = attribute(&meta, Some("temperature"), "flag_meanings_list");
        assert_eq!(value, r#""good", "suspect, flagged", "quoted \"bad\"""#);
        assert_eq!(elements, ["good", "suspect, flagged", r#"quoted "bad""#]);
        assert_eq!(
            attribute(&meta, Some("time"), "calendar"),
            ("noleap".to_string(), vec![]),
            "one string is its value"
        );
        assert_eq!(
            attribute(&meta, None, "keywords").1,
            ["one", "two"],
            "a global list too"
        );

        let h5py =
            include_bytes!("../../fieldglass-netcdf/tests/fixtures/h5py_string_attributes.h5");
        let meta = Handle::from_vec(h5py.to_vec())
            .expect("opens")
            .metadata()
            .unwrap();
        let (value, elements) = attribute(&meta, None, "control_list");
        assert_eq!(value, r#""line1\nline2", "tab\there""#);
        assert_eq!(elements, ["line1\nline2", "tab\there"]);
        assert_eq!(
            attribute(&meta, None, "one_element"),
            ("solo".to_string(), vec![])
        );

        let control = meta
            .global_attributes
            .iter()
            .find(|a| a.name == "control_list")
            .unwrap();
        assert_eq!(control.element_count, 2);

        // A list longer than the page shows: the first strings, and the
        // count of all (#1733).
        let many =
            include_bytes!("../../fieldglass-netcdf/tests/fixtures/h5py_many_empty_strings.h5");
        let meta = Handle::from_vec(many.to_vec())
            .expect("opens")
            .metadata()
            .unwrap();
        let empties = meta
            .global_attributes
            .iter()
            .find(|a| a.name == "empties")
            .expect("empties");
        assert_eq!(empties.elements.len(), crate::MAX_ELEMENTS_SENT);
        assert!(empties.elements.iter().all(String::is_empty));
        assert_eq!(empties.element_count, 100_000);
        let pair = meta
            .global_attributes
            .iter()
            .find(|a| a.name == "pair")
            .expect("pair");
        assert_eq!(
            (pair.elements.clone(), pair.element_count),
            (vec!["a".to_string(), "b".into()], 2)
        );

        let classic =
            include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf_classic_dummy.nc");
        let meta = Handle::from_vec(classic.to_vec())
            .expect("opens")
            .metadata()
            .unwrap();
        let every = || {
            meta.global_attributes
                .iter()
                .chain(meta.variables.iter().flat_map(|v| &v.attributes))
        };
        assert!(every().count() > 0, "the classic file has attributes");
        assert!(
            every().all(|a| a.elements.is_empty() && a.element_count == 0),
            "a classic attribute is never a list"
        );
    }

    /// A NetCDF-4 file's variables in nested groups: each position resolves to
    /// the file's own variable, whose view name carries the group path with a
    /// leading `/`, and decodes to what `Session` decodes at that position.
    /// What the reader could not read reaches the extension through the
    /// handle (#1604): the attribute a kept variable lacks on its listing,
    /// the global left out on the metadata, and why a time is not dated on
    /// its axis.
    #[test]
    fn the_handle_says_what_was_left_out_and_why_a_time_is_not_dated() {
        let damaged =
            include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_damaged_text.nc");
        let handle = Handle::from_vec(damaged.to_vec()).expect("opens");
        let variables = handle.variables().unwrap();
        let temperature = variables
            .iter()
            .find(|v| v.name == "temperature")
            .expect("temperature is kept");
        let note = temperature.attributes_not_read.as_deref().unwrap_or("");
        assert!(
            note.starts_with("attribute \"long_name\" not read"),
            "{note:?}"
        );
        let meta = handle.metadata().unwrap();
        let listed = meta
            .variables
            .iter()
            .find(|v| v.name == "temperature")
            .expect("temperature is listed");
        assert_eq!(listed.attributes_not_read.as_deref(), Some(note));
        let global = meta.global_attributes_not_read.as_deref().unwrap_or("");
        assert!(
            global.starts_with("attribute \"title\" not read"),
            "{global:?}"
        );

        let lists =
            include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_string_lists.nc");
        let handle = Handle::from_vec(lists.to_vec()).expect("opens");
        let tas = handle
            .variables()
            .unwrap()
            .iter()
            .find(|v| v.name == "tas")
            .map(|v| v.index)
            .expect("tas");
        let time = handle.axis_values(tas, 0).expect("time");
        assert_eq!(
            time["notDated"],
            "not shown as a date: its calendar holds several values"
        );
        assert_eq!(handle.metadata().unwrap().global_attributes_not_read, None);

        // An axis whose attributes were not read (#1687): a time whose
        // units were read in part is not dated, on its axis or on a line
        // along it, and a variable on axes placed by name alone says so.
        let unread =
            include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_unread_axes.nc");
        let handle = Handle::from_vec(unread.to_vec()).expect("opens");
        let variables = handle.variables().unwrap();
        let tas = variables
            .iter()
            .find(|v| v.name == "tas")
            .expect("tas is listed");
        let placed = tas.placed_by_name.as_deref().unwrap_or("");
        assert!(
            placed.starts_with("\"y\" is read as latitude from its name alone"),
            "{placed:?}"
        );
        let not_dated = "not shown as a date: its units were read only in part";
        let time = handle.axis_values(tas.index, 0).expect("time");
        assert_eq!(time["notDated"], not_dated);
        let line = handle
            .decode_line(
                serde_json::json!({
                    "variable": tas.index,
                    "alongDim": 0,
                    "selection": steps_json(&handle, tas.index, &[0], &[0, 1, 1]),
                }),
                None,
            )
            .expect("a line along time");
        assert_eq!(line.coordinate_not_dated.as_deref(), Some(not_dated));

        // A `calendar` that is a number or a list of numbers (#1645): the
        // calendar as the file writes it, no `notDated`, as in 0.6.1, and the
        // note is `calendarNotDated`, on the axis and on a line along it.
        let numeric =
            include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf_numeric_calendar.nc");
        let handle = Handle::from_vec(numeric.to_vec()).expect("opens");
        let variables = handle.variables().unwrap();
        let note = "not shown as a date: its calendar is not text";
        for (field, spelled) in [("t", "360"), ("u", "1, 2")] {
            let index = variables
                .iter()
                .find(|v| v.name == field)
                .map(|v| v.index)
                .expect("listed");
            let time = handle.axis_values(index, 0).expect("time");
            assert_eq!(time["calendar"], spelled, "{field}");
            assert_eq!(time["notDated"], serde_json::Value::Null, "{field}");
            assert_eq!(time["calendarNotDated"], note, "{field}");
            let line = handle
                .decode_line(
                    serde_json::json!({
                        "variable": index,
                        "alongDim": 0,
                        "selection": steps_json(&handle, index, &[0], &[0, 0, 0]),
                    }),
                    None,
                )
                .expect("a line along time");
            assert_eq!(line.coordinate_calendar.as_deref(), Some(spelled));
            assert_eq!(line.coordinate_not_dated, None, "{field}");
            assert_eq!(line.coordinate_calendar_not_dated.as_deref(), Some(note));
        }
        // An empty one states no calendar and is noted in `notDated`.
        let index = variables
            .iter()
            .find(|v| v.name == "v")
            .map(|v| v.index)
            .expect("listed");
        let time = handle.axis_values(index, 0).expect("time");
        assert_eq!(time["calendar"], serde_json::Value::Null);
        assert_eq!(time["notDated"], note);
        assert_eq!(time["calendarNotDated"], serde_json::Value::Null);
    }

    /// A NetCDF read the session refuses is thrown naming the variable in
    /// its `location`, as a GRIB refusal names its message (#1807): the
    /// slice is read through the session, which says where it failed.
    #[test]
    fn a_refused_netcdf_read_names_its_variable() {
        let bytes =
            include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_chunk_past_ceiling.h5");
        let handle = Handle::from_vec(bytes.to_vec()).expect("opens");
        let listed = handle.variables().expect("variables");
        let v = listed
            .iter()
            .find(|v| v.name == "deflate_f8_bomb")
            .expect("the fixture's oversized chunk");
        let target = json!({
            "variable": v.index,
            "yDim": v.default_y_dim,
            "xDim": v.default_x_dim,
            "selection": steps_json(
                &handle,
                v.index,
                &[v.default_y_dim, v.default_x_dim],
                &vec![0; v.dims.len()],
            ),
        });
        let err = handle
            .render_grid(target, opts("source"))
            .map(|_| ())
            .expect_err("the chunk is past the ceiling");
        let api = err.api().expect("the session's refusal");
        assert_eq!(
            api.location().and_then(|l| l.variable.as_deref()),
            Some("deflate_f8_bomb"),
            "{err}"
        );
        // And in the wire form the addon throws, field by field.
        let wire = serde_json::to_value(api).expect("serializes");
        assert_eq!(wire["location"]["variable"], "deflate_f8_bomb", "{wire}");
    }

    /// `variable(name)` of an array `leftOut()` lists throws for its cause,
    /// as the reader refuses a read of it, not `no_such_variable` (#2729).
    /// Through the handle's NetCDF arm, which builds its own store.
    #[test]
    fn a_left_out_variable_is_refused_for_its_cause() {
        let handle = Handle::from_vec(
            include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_unsupported_type.nc")
                .to_vec(),
        )
        .expect("opens");
        let left = handle.left_out().expect("serializes");
        for name in ["station_info", "visits"] {
            assert!(
                left.as_array()
                    .expect("a list")
                    .iter()
                    .any(|l| l["name"] == name),
                "{left}"
            );
            let e = handle.variable(name).expect_err(name);
            assert_eq!(code(&e), Some("unsupported"), "{name}: {e}");
            let message = e.api().map(Error::message).unwrap_or_default();
            assert!(
                message.contains(&format!("\"{name}\" was left out")),
                "{message}"
            );
        }
        let e = handle.variable("nothing").expect_err("absent");
        assert_eq!(code(&e), Some("no_such_variable"), "{e}");
    }

    #[test]
    fn grouped_variables_resolve_by_their_group_path() {
        let bytes = include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_grouped.nc");
        let handle = Handle::from_vec(bytes.to_vec()).expect("opens");
        let session = fieldglass::Session::open(bytes.to_vec()).expect("opens");
        let listed = handle.variables().unwrap();
        assert!(
            listed.iter().any(|v| v.name.contains('/')),
            "the fixture has grouped variables"
        );
        for v in &listed {
            let (y, x) = (v.default_y_dim, v.default_x_dim);
            let indices = steps(&handle, v.index, &[y, x], &vec![0; v.dims.len()]);
            let ours = handle
                .decode_slice(
                    json!({ "variable": v.index, "yDim": y, "xDim": x, "selection": indices }),
                    Some(json!({ "dtype": "f64" })),
                )
                .unwrap_or_else(|e| panic!("{}: {e}", v.name));
            let theirs = session
                .decode_slice(
                    v.index,
                    y,
                    x,
                    &indices,
                    &fieldglass::DecodeOptions::new(fieldglass::Dtype::F64),
                )
                .expect("decodes");
            assert_eq!((ours.ni, ours.nj), (theirs.ni, theirs.nj), "{}", v.name);
            assert_eq!(&ours.mask[..], &theirs.mask[..], "{}", v.name);
            let napi::Either::B(values) = &ours.values else {
                panic!("f64 asked for");
            };
            assert_eq!(&values[..], &theirs.values.to_f64()[..], "{}", v.name);
        }
    }

    #[test]
    fn two_slices_on_different_axes_are_not_combined() {
        let (handle, sst, _) = ersst();
        let other = json!({ "variable": sst, "yDim": 3, "xDim": 2, "selection": {} });
        let e = handle
            .render_grid(
                json!({ "a": slice(sst), "b": other, "op": "a_plus_b" }),
                opts("source"),
            )
            .expect_err("refused");
        assert_eq!(code(&e), Some("invalid_option"), "{e}");
    }

    #[test]
    fn decode_packs_at_the_width_asked_for() {
        let handle = Handle::from_vec(GRIB2.to_vec()).expect("opens");
        let narrow = handle
            .decode(0, Some(json!({ "dtype": "f32" })))
            .expect("decodes");
        let wide = handle
            .decode(0, Some(json!({ "dtype": "f64" })))
            .expect("decodes");
        assert!(matches!(narrow.values, napi::Either::A(_)));
        assert_eq!(narrow.dtype, "f32");
        assert!(matches!(wide.values, napi::Either::B(_)));
        assert_eq!(wide.dtype, "f64");
        assert_eq!(narrow.stats["validCount"], wide.stats["validCount"]);
        let e = handle
            .decode(0, Some(json!({ "dtype": "f16" })))
            .expect_err("an unknown width");
        assert_eq!(code(&e), Some("invalid_option"), "{e}");
    }

    /// Every name slice 2 of #1075 typed is refused with the nearest one, and
    /// every key the options objects do not read is refused rather than
    /// ignored: before, `{ dType: "f32" }` decoded at `auto` and a CSV format
    /// slip had no suggestion.
    #[test]
    fn an_unknown_analysis_name_or_key_throws_with_the_nearest() {
        let grib = Handle::from_vec(GRIB2.to_vec()).expect("opens");
        let message = |e: &RenderError| e.api().map(|a| a.message()).unwrap_or_default();
        let refused = |r: Result<_, RenderError>, want: &str| {
            let Err(e) = r else {
                panic!("accepted; wanted {want}")
            };
            assert_eq!(code(&e), Some("invalid_option"), "{e}");
            assert_eq!(message(&e), want);
        };
        refused(
            grib.decode(0, Some(json!({ "dtype": "f23" }))).map(|_| ()),
            "could not read the options object: unknown dtype \"f23\"; did you mean \"f32\"? \
             (expected \"auto\", \"f32\", or \"f64\")",
        );
        refused(
            grib.decode(0, Some(json!({ "dType": "f32" }))).map(|_| ()),
            "unknown option \"dType\"; did you mean \"dtype\"? (expected \"dtype\")",
        );
        refused(
            grib.decode_display(0, Some(json!({ "reducton": 1 })))
                .map(|_| ()),
            "unknown option \"reducton\"; did you mean \"reduction\"? \
             (expected \"reduction\" or \"dtype\")",
        );
        refused(
            grib.export_csv(json!(0), "matirx".to_string()).map(|_| ()),
            "unknown CSV format \"matirx\"; did you mean \"matrix\"? \
             (expected \"long\" or \"matrix\")",
        );
        let pair = |frame: &str| VectorPair {
            u: 0.into(),
            v: 0.into(),
            over: None,
            spacing: None,
            component_frame: Some(frame.to_string()),
        };
        refused(
            grib.project_vectors(pair("grid"), opts("source"))
                .map(|_| ()),
            "unknown component frame \"grid\"; did you mean \"grid_relative\"? \
             (expected \"earth_relative\" or \"grid_relative\")",
        );
        // The names it does know are read.
        assert!(grib.decode(0, Some(json!({ "dtype": "f64" }))).is_ok());
        assert!(grib.export_csv(json!(0), "matrix".to_string()).is_ok());
        assert!(grib.export_csv(json!(0), "long".to_string()).is_ok());
        for frame in ["earth_relative", "grid_relative"] {
            assert!(
                grib.project_vectors(pair(frame), opts("source")).is_ok(),
                "{frame}"
            );
        }
    }

    /// A template the addon does not decode to a grid throws `unsupported`,
    /// and a damaged data section still throws `decode` (#1061).
    #[test]
    fn decode_tells_an_unread_template_from_a_damaged_section() {
        const BIFOURIER: &[u8] =
            include_bytes!("../../fieldglass-grib2/tests/fixtures/bifourier_ellipse_ieee32.grib2");
        let handle = Handle::from_vec(BIFOURIER.to_vec()).expect("opens");
        let e = handle.decode(0, None).expect_err("bi-Fourier has no grid");
        assert_eq!(code(&e), Some("unsupported"), "{e}");

        // Bits per value raised to 32, so §7 is too short for the field.
        let mut damaged = GRIB2.to_vec();
        let mut at = 16;
        while damaged[at + 4] != 5 {
            at += u32::from_be_bytes(damaged[at..at + 4].try_into().unwrap()) as usize;
        }
        damaged[at + 19] = 32;
        let handle = Handle::from_vec(damaged).expect("opens");
        let e = handle.decode(0, None).expect_err("§7 is short");
        assert_eq!(code(&e), Some("decode"), "{e}");
    }

    #[test]
    fn only_a_grib1_file_takes_a_p1_edit() {
        let grib1 = Handle::from_vec(GRIB1.to_vec()).expect("opens");
        let edited = grib1.set_p1(0, 7).expect("edits");
        assert_eq!(edited.len(), GRIB1.len());
        let grib2 = Handle::from_vec(GRIB2.to_vec()).expect("opens");
        let e = grib2.set_p1(0, 7).expect_err("refused");
        assert_eq!(code(&e), Some("unsupported"), "{e}");
    }

    /// A line's points, absent ones as `None`.
    fn points(line: &LineResult) -> Vec<Option<f64>> {
        line.values
            .iter()
            .zip(&line.mask)
            .map(|(&v, &m)| (m == 1).then_some(v))
            .collect()
    }

    /// `sst` less `ssta` along latitude row `j`, from the two single lines.
    fn row_difference(handle: &Handle, sst: u32, ssta: u32, j: u32) -> Vec<Option<f64>> {
        let row = |variable: u32| {
            let line = json!({ "variable": variable, "alongDim": 3, "selection": { "lat": { "index": j } } });
            points(&handle.decode_line(line, None).expect("a row"))
        };
        row(sst)
            .into_iter()
            .zip(row(ssta))
            .map(|(a, b)| fieldglass::combine_cell(a, b, fieldglass::CombineOp::Difference))
            .collect()
    }

    /// A combined line and a combined zonal mean read the map the combined
    /// target draws (#1208): each point the two fields' combine, and each
    /// row's mean the mean of the combined row.
    #[test]
    fn a_combined_line_and_zonal_mean_read_the_combined_map() {
        let (handle, sst, ssta) = ersst();
        let line = |variable: u32, j: u32| json!({ "variable": variable, "alongDim": 3, "selection": { "lat": { "index": j } } });
        let combined = handle
            .decode_line_combined(
                json!({ "a": line(sst, 40), "b": line(ssta, 40), "op": "a_minus_b", "readB": "along" }),
                None,
            )
            .expect("the combined row");
        let want = row_difference(&handle, sst, ssta, 40);
        assert!(want.iter().any(Option::is_some), "the row has sea in it");
        assert_eq!(points(&combined), want);
        assert_eq!(combined.variable.as_deref(), Some("sst"), "named as `a`");

        let zonal = handle
            .zonal_mean(json!({ "a": slice(sst), "b": slice(ssta), "op": "a_minus_b" }))
            .expect("the combined zonal mean");
        let rows = u32::try_from(zonal.values.len()).expect("rows");
        let got = points(&zonal);
        for j in 0..rows {
            let row: Vec<f64> = row_difference(&handle, sst, ssta, j)
                .into_iter()
                .flatten()
                .collect();
            let want = (!row.is_empty()).then(|| row.iter().sum::<f64>() / row.len() as f64);
            match (got[j as usize], want) {
                (Some(g), Some(w)) => assert!((g - w).abs() < 1e-9, "row {j}: {g} against {w}"),
                (g, w) => assert_eq!(g, w, "row {j}"),
            }
        }

        // A message stream's combined zonal mean: a message and itself summed
        // is twice the message.
        let pair = Handle::from_vec([GRIB2, GRIB2].concat()).expect("opens");
        let single = pair.zonal_mean(json!(0)).expect("one message");
        let sum = pair
            .zonal_mean(json!({ "a": 0, "b": 1, "op": "a_plus_b" }))
            .expect("the sum");
        let doubled: Vec<Option<f64>> = points(&single)
            .into_iter()
            .map(|v| v.map(|v| 2.0 * v))
            .collect();
        assert_eq!(points(&sum), doubled);
    }

    /// A store answers a combined line and zonal mean as its NetCDF twin does,
    /// though the store goes through `Session` and the file through its own
    /// reader: `t − a` along each axis, and averaged by row (#1208).
    #[test]
    fn a_store_combines_as_its_netcdf_twin_does() {
        let store =
            Handle::from_store("../fieldglass-zarr/tests/fixtures/stores/cf_v3".to_string())
                .expect("the store opens");
        let twin = Handle::from_vec(
            std::fs::read("../fieldglass-zarr/tests/fixtures/cf_twin.nc").expect("the twin"),
        )
        .expect("the twin opens");
        let index = |handle: &Handle, name: &str| {
            handle
                .variables()
                .expect("lists")
                .iter()
                .find(|v| v.name == name)
                .map(|v| v.index)
                .expect("listed")
        };
        let answers = |handle: &Handle| {
            let (t, a) = (index(handle, "t"), index(handle, "a"));
            let mut out = Vec::new();
            for (along, at) in [(1u32, [2u32, 0u32]), (0, [0, 3])] {
                let line = |variable: u32| json!({ "variable": variable, "alongDim": along, "selection": steps_json(handle, variable, &[along], &at) });
                // A held B reads one cell, so its selection names every axis,
                // the one A reads along included (#1075).
                let cell = |variable: u32| json!({ "variable": variable, "alongDim": along, "selection": steps_json(handle, variable, &[], &at) });
                let combined = handle
                    .decode_line_combined(
                        json!({ "a": line(t), "b": line(a), "op": "a_minus_b", "readB": "along" }),
                        None,
                    )
                    .expect("the combined line");
                let single = |variable: u32| {
                    points(&handle.decode_line(line(variable), None).expect("a line"))
                };
                let want: Vec<Option<f64>> = single(t)
                    .into_iter()
                    .zip(single(a))
                    .map(|(x, y)| fieldglass::combine_cell(x, y, fieldglass::CombineOp::Difference))
                    .collect();
                assert_eq!(points(&combined), want, "along {along}");
                out.push(points(&combined));

                // Held, B is its one cell at its own position (#1220): the
                // point of its line at its own entry for the axis.
                let held = handle
                    .decode_line_combined(
                        json!({ "a": line(t), "b": cell(a), "op": "a_minus_b", "readB": "held" }),
                        None,
                    )
                    .expect("the held combined line");
                let cell = single(a)[at[along as usize] as usize];
                let want: Vec<Option<f64>> = single(t)
                    .into_iter()
                    .map(|x| fieldglass::combine_cell(x, cell, fieldglass::CombineOp::Difference))
                    .collect();
                assert!(want.iter().any(Option::is_some), "a held line");
                assert_eq!(points(&held), want, "held, along {along}");
                out.push(points(&held));
            }
            let slice = |variable: u32| json!({ "variable": variable, "yDim": 0, "xDim": 1, "selection": {} });
            let zonal = handle
                .zonal_mean(json!({ "a": slice(t), "b": slice(a), "op": "a_minus_b" }))
                .expect("the combined zonal mean");
            out.push(points(&zonal));
            out
        };
        let (from_store, from_twin) = (answers(&store), answers(&twin));
        assert!(from_store[4].iter().any(Option::is_some), "a zonal mean");
        assert_eq!(from_store, from_twin);
    }

    /// A GRIB1 file's combined zonal mean (#1208): a message and itself
    /// summed is twice it, and their ratio is one wherever the message is not
    /// zero.
    #[test]
    fn a_grib1_combined_zonal_mean_reads_the_combined_map() {
        let one: &[u8] =
            include_bytes!("../../fieldglass-grib1/tests/fixtures/j_consecutive_latlon.grib1");
        let pair = Handle::from_vec([one, one].concat()).expect("opens");
        let single = points(&pair.zonal_mean(json!(0)).expect("one message"));
        assert!(single.iter().any(Option::is_some), "a zonal mean");
        let sum = pair
            .zonal_mean(json!({ "a": 0, "b": 1, "op": "a_plus_b" }))
            .expect("the sum");
        let doubled: Vec<Option<f64>> = single.iter().map(|v| v.map(|v| 2.0 * v)).collect();
        assert_eq!(points(&sum), doubled);
        let mean = pair
            .zonal_mean(json!({ "a": 0, "b": 1, "op": "mean" }))
            .expect("the mean");
        assert_eq!(
            points(&mean),
            single,
            "the mean of a message and itself is the message"
        );
    }

    /// A combined zonal mean of two fields that do not line up is refused, as
    /// the combined map is: two GRIB1 grids, or two slices on other axes.
    #[test]
    fn a_combined_zonal_mean_of_misaligned_fields_is_refused() {
        let latlon: &[u8] =
            include_bytes!("../../fieldglass-grib1/tests/fixtures/j_consecutive_latlon.grib1");
        let gaussian: &[u8] =
            include_bytes!("../../fieldglass-grib1/tests/fixtures/reduced_gg_n32.grib1");
        let pair = Handle::from_vec([latlon, gaussian].concat()).expect("opens");
        let e = pair
            .zonal_mean(json!({ "a": 0, "b": 1, "op": "a_minus_b" }))
            .expect_err("two grids");
        // The words the alignment gate uses for the map, which is refused too.
        assert!(e.to_string().contains("different grids"), "{e}");
        let render = pair
            .render_grid(json!({ "a": 0, "b": 1, "op": "a_minus_b" }), opts("source"))
            .expect_err("the map is refused too");
        assert!(render.to_string().contains("different grids"), "{render}");

        let (handle, sst, _) = ersst();
        let other = json!({ "variable": sst, "yDim": 3, "xDim": 2, "selection": {} });
        let e = handle
            .zonal_mean(json!({ "a": slice(sst), "b": other, "op": "a_minus_b" }))
            .expect_err("two slices on other axes");
        assert_eq!(code(&e), Some("invalid_option"), "{e}");
    }

    /// Along a held axis, `readB: "held"` reads Field B once, at its own position,
    /// and combines it with every step of Field A (#1208): on
    /// `temperature(time, lat, lon) = t·12 + j·4 + i`, A at the cell is
    /// `[6, 18]` along time and B at time 0 is 6.
    #[test]
    fn a_held_combined_line_reads_b_once() {
        let handle = Handle::from_vec(
            include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_dimscale.nc").to_vec(),
        )
        .expect("opens");
        let t = handle
            .variables()
            .expect("lists")
            .iter()
            .find(|v| v.name == "temperature")
            .map(|v| v.index)
            .expect("listed");
        let line = |at: [u32; 3]| json!({ "variable": t, "alongDim": 0, "selection": steps_json(&handle, t, &[0], &at) });
        // A held B names every axis, the one A reads along included (#1075).
        let b = |read_b: &str, at: [u32; 3]| {
            let drawn: &[u32] = if read_b == "held" { &[] } else { &[0] };
            json!({ "variable": t, "alongDim": 0, "selection": steps_json(&handle, t, drawn, &at) })
        };
        let combined = |read_b: &str| {
            points(
                &handle
                    .decode_line_combined(
                        json!({ "a": line([1, 1, 2]), "b": b(read_b, [0, 1, 2]), "op": "a_minus_b", "readB": read_b }),
                        None,
                    )
                    .expect("the line"),
            )
        };
        assert_eq!(combined("held"), vec![Some(0.0), Some(12.0)]);
        assert_eq!(
            combined("along"),
            vec![Some(0.0), Some(0.0)],
            "read along, B steps with A"
        );
    }

    /// The `MessageFilter` keys 0.7.0 renamed (#2053) are refused naming their
    /// replacement, as the browser module refuses them, a slip in a key is
    /// answered with the nearest, and the new keys are read.
    #[test]
    fn a_filter_refuses_the_keys_it_renamed() {
        let handle = Handle::from_vec(
            include_bytes!("../../fieldglass/tests/fixtures/message_filter.grib2").to_vec(),
        )
        .expect("opens");
        for (bad, want) in [
            (
                json!({ "shortName": { "oneOf": ["TMP"] } }),
                "the option \"shortName\" was replaced by \"abbreviation\" and is no longer read",
            ),
            (
                json!({ "levelType": { "oneOf": ["surface"] } }),
                "the option \"levelType\" was replaced by \"typeOfLevel\" and is no longer read",
            ),
            (
                json!({ "typeOfLevels": { "oneOf": ["surface"] } }),
                "unknown option \"typeOfLevels\"; did you mean \"typeOfLevel\"?",
            ),
        ] {
            let e = handle.find_messages(bad.clone()).expect_err("refused");
            assert_eq!(code(&e), Some("invalid_option"), "{bad}: {e}");
            assert!(e.to_string().contains(want), "{bad}: {e}");
        }
        let kept = handle
            .find_messages(json!({
                "typeOfLevel": { "oneOf": ["isobaricInhPa"] },
                "level": { "oneOf": ["925"] },
            }))
            .expect("a filter");
        assert_eq!(kept, [4, 13]);
    }

    #[test]
    fn a_combined_line_reads_strictly() {
        let (handle, sst, ssta) = ersst();
        // The held horizontal axis named, so each line is refused for the
        // fault it is written to have.
        let held = |along: u32| {
            if along == 3 {
                json!({ "lat": { "index": 0 } })
            } else {
                json!({ "lon": { "index": 0 } })
            }
        };
        let line = |variable: u32, along: u32| json!({ "variable": variable, "alongDim": along, "selection": held(along) });
        for bad in [
            line(sst, 3),
            json!({ "a": line(sst, 3), "b": line(ssta, 3), "readB": "along" }),
            json!({ "a": line(sst, 3), "b": line(ssta, 3), "op": "a_minus_b" }),
            json!({ "a": line(sst, 3), "b": line(ssta, 3), "op": "a_minus_b", "readB": true }),
            json!({ "a": line(sst, 3), "b": line(ssta, 3), "op": "a_minus_b", "readB": "along", "c": 0 }),
            json!({ "a": 0, "b": line(ssta, 3), "op": "a_minus_b", "readB": "along" }),
            json!({ "a": line(sst, 3), "b": line(ssta, 2), "op": "a_minus_b", "readB": "along" }),
            json!({ "a": line(sst, 3), "b": line(ssta, 3), "op": "a_times_b", "readB": "along" }),
        ] {
            let e = handle
                .decode_line_combined(bad.clone(), None)
                .expect_err("refused");
            assert_eq!(code(&e), Some("invalid_option"), "{bad}: {e}");
        }
        // The boolean `readB` replaced is refused naming it, a slip in the
        // name is answered with the nearest, and so is a slip in the key
        // (#1075).
        for (bad, want) in [
            (
                json!({ "a": line(sst, 3), "b": line(ssta, 3), "op": "a_minus_b", "holdB": true }),
                "the option \"holdB\" was replaced by \"readB\" and is no longer read",
            ),
            (
                json!({ "a": line(sst, 3), "b": line(ssta, 3), "op": "a_minus_b", "readB": "hold" }),
                "unknown B-operand read \"hold\"; did you mean \"held\"? (expected \"along\" or \"held\")",
            ),
            (
                json!({ "a": line(sst, 3), "b": line(ssta, 3), "op": "a_minus_b", "readb": "held" }),
                "unknown option \"readb\"; did you mean \"readB\"? (expected \"a\", \"b\", \"op\", or \"readB\")",
            ),
        ] {
            let e = handle
                .decode_line_combined(bad.clone(), None)
                .expect_err("refused");
            assert_eq!(code(&e), Some("invalid_option"), "{bad}: {e}");
            assert_eq!(e.api().map(|a| a.message()).as_deref(), Some(want), "{bad}");
        }
        let grib = Handle::from_vec(GRIB2.to_vec()).expect("opens");
        let e = grib
            .decode_line_combined(
                json!({ "a": line(0, 0), "b": line(0, 0), "op": "a_minus_b", "readB": "along" }),
                None,
            )
            .expect_err("a message has no axes");
        assert_eq!(code(&e), Some("wrong_addressing"), "{e}");
    }
    const UV_GRIB2: &[u8] = include_bytes!("../../fieldglass/tests/fixtures/uv_pairs.grib2");
    const UV_MISMATCH: &[u8] = include_bytes!("../../fieldglass/tests/fixtures/uv_mismatch.grib2");

    /// A Zarr v2 store on disk with one `lat x lon` variable per `(name,
    /// standard_name)`, under `target/`, removed when dropped.
    struct UvStore(std::path::PathBuf);

    impl UvStore {
        fn new(tag: &str, variables: &[(&str, Option<&str>)]) -> Self {
            let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../target")
                .join(format!("napi_uv_store_{tag}"));
            let _ = std::fs::remove_dir_all(&root);
            let f64s = |v: &[f64]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
            let array = |shape: &str| {
                format!(
                    r#"{{"zarr_format":2,"shape":{shape},"chunks":{shape},"dtype":"<f8","compressor":null,"fill_value":null,"order":"C","filters":null}}"#
                )
            };
            let mut files: Vec<(String, Vec<u8>)> = vec![
                (".zgroup".into(), br#"{"zarr_format":2}"#.to_vec()),
                ("lat/.zarray".into(), array("[2]").into_bytes()),
                (
                    "lat/.zattrs".into(),
                    br#"{"_ARRAY_DIMENSIONS":["lat"],"units":"degrees_north"}"#.to_vec(),
                ),
                ("lat/0".into(), f64s(&[10.0, 20.0])),
                ("lon/.zarray".into(), array("[2]").into_bytes()),
                (
                    "lon/.zattrs".into(),
                    br#"{"_ARRAY_DIMENSIONS":["lon"],"units":"degrees_east"}"#.to_vec(),
                ),
                ("lon/0".into(), f64s(&[30.0, 40.0])),
            ];
            for (name, standard) in variables {
                let mut attrs = json!({ "_ARRAY_DIMENSIONS": ["lat", "lon"] });
                if let Some(standard) = standard {
                    attrs["standard_name"] = (*standard).into();
                }
                files.push((format!("{name}/.zarray"), array("[2,2]").into_bytes()));
                files.push((format!("{name}/.zattrs"), attrs.to_string().into_bytes()));
                files.push((format!("{name}/0.0"), f64s(&[1.0, 2.0, 3.0, 4.0])));
            }
            for (key, bytes) in files {
                let path = root.join(&key);
                std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
                std::fs::write(path, bytes).expect("a file");
            }
            Self(root)
        }

        fn open(&self) -> Handle {
            Handle::from_store(self.0.to_string_lossy().into_owned()).expect("the store opens")
        }
    }

    impl Drop for UvStore {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// `dimensions()` is the umbrella's answer on every container, whichever
    /// reader the handle holds: a message stream has none, a NetCDF file gives
    /// what `Session` gives for the same bytes though the handle reads it
    /// through its own reader, and a store gives its session's (#1205).
    #[test]
    fn dimensions_are_the_sessions_on_every_container() {
        let none = Handle::from_vec(GRIB2.to_vec()).expect("opens");
        assert_eq!(none.dimensions().unwrap(), json!([]));

        let (nc, _, _) = ersst();
        let session = fieldglass::Session::open(ERSST.to_vec()).expect("opens");
        let expected = serde_json::to_value(session.dimensions()).expect("serializes");
        assert_eq!(nc.dimensions().unwrap(), expected);
        assert_eq!(expected.as_array().map(Vec::len), Some(4), "{expected}");

        let store = UvStore::new("dimensions", &[("t", None)]).open();
        assert_eq!(
            store.dimensions().unwrap(),
            json!([{ "name": "lat", "length": 2 }, { "name": "lon", "length": 2 }]),
        );
    }

    /// `vector_pairing` reaches each container's answer: GRIB messages by their
    /// parameter, and a store's variables by their CF `standard_name`, both in
    /// every order and with the refusal for an index past the end (#1205).
    #[test]
    fn vector_pairing_is_the_sessions_on_every_container() {
        let grib = Handle::from_vec(UV_GRIB2.to_vec()).expect("opens");
        for (u, v, expected) in [
            (0, 1, "recognized"),
            (1, 0, "swapped"),
            (0, 2, "not_a_pair"),
        ] {
            assert_eq!(
                grib.vector_pairing(u, v).unwrap(),
                json!(expected),
                "{u},{v}"
            );
        }
        let e = grib.vector_pairing(0, 4).expect_err("past the end");
        assert_eq!(code(&e), Some("no_such_message"), "{e}");

        let store = UvStore::new(
            "pairing",
            &[
                ("u10", Some("eastward_wind")),
                ("v10", Some("northward_wind")),
                ("t", Some("air_temperature")),
                ("plain", None),
            ],
        )
        .open();
        let at = |name: &str| {
            store
                .variables()
                .expect("lists")
                .iter()
                .find(|v| v.name == name)
                .map(|v| v.index)
                .expect("listed")
        };
        let (u, v, t, plain) = (at("u10"), at("v10"), at("t"), at("plain"));
        for (a, b, expected) in [
            (u, v, "recognized"),
            (v, u, "swapped"),
            (u, t, "not_a_pair"),
            (u, plain, "unknown"),
        ] {
            assert_eq!(
                store.vector_pairing(a, b).unwrap(),
                json!(expected),
                "{a},{b}"
            );
        }
        let e = store.vector_pairing(u, 99).expect_err("past the end");
        assert_eq!(code(&e), Some("no_such_message"), "{e}");

        // A NetCDF file goes through the handle's own reader, not a `Session`.
        let (nc, sst, ssta) = ersst();
        let session = fieldglass::Session::open(ERSST.to_vec()).expect("opens");
        assert_eq!(
            nc.vector_pairing(sst, ssta).unwrap(),
            serde_json::to_value(session.vector_pairing(sst, ssta).expect("answers")).unwrap(),
        );
        let e = nc.vector_pairing(sst, 99).expect_err("past the end");
        assert_eq!(code(&e), Some("no_such_message"), "{e}");
    }

    /// `vector_mismatch` reaches each container's answer (#1140): GRIB
    /// messages by their level and time, and a NetCDF file through the
    /// handle's own reader as `Session` reads the same bytes.
    #[test]
    fn vector_mismatch_is_the_sessions_on_every_container() {
        let grib = Handle::from_vec(UV_MISMATCH.to_vec()).expect("opens");
        let session = fieldglass::Session::open(UV_MISMATCH.to_vec()).expect("opens");
        for v in 0..14 {
            assert_eq!(
                grib.vector_mismatch(0, v).unwrap(),
                serde_json::to_value(session.vector_mismatch(0, v).expect("answers")).unwrap(),
                "0,{v}"
            );
        }
        assert_eq!(
            grib.vector_mismatch(0, 2).unwrap(),
            json!({
                "level": ["10 m above ground", "850 hPa"],
                "time": null,
                "run": null,
                "ensemble": null,
                "derivedForecast": null,
            }),
        );
        let e = grib.vector_mismatch(0, 14).expect_err("past the end");
        assert_eq!(code(&e), Some("no_such_message"), "{e}");

        let (nc, sst, ssta) = ersst();
        let session = fieldglass::Session::open(ERSST.to_vec()).expect("opens");
        assert_eq!(
            nc.vector_mismatch(sst, ssta).unwrap(),
            serde_json::to_value(session.vector_mismatch(sst, ssta).expect("answers")).unwrap(),
        );
        let e = nc.vector_mismatch(sst, 99).expect_err("past the end");
        assert_eq!(code(&e), Some("no_such_message"), "{e}");

        let store = UvStore::new("mismatch", &[("u10", Some("eastward_wind"))]).open();
        assert_eq!(
            store.vector_mismatch(0, 0).unwrap(),
            json!({ "level": null, "time": null, "run": null, "ensemble": null, "derivedForecast": null })
        );
    }

    /// The arrows' pair, the map's field and the alignment between them
    /// (#1048): a GRIB pair drawn over another message on its grid is the
    /// pair's arrows, and a pair on another grid than the map's is refused
    /// in the words a refused combine uses, naming the map's grid as `A`.
    #[test]
    fn project_vectors_over_another_message_checks_its_grid() {
        // uv_pairs.grib2's four messages share a grid; the appended message
        // is regular_latlon_surface.grib2's, on another.
        let grib = Handle::from_vec([UV_GRIB2, GRIB2].concat()).expect("opens");
        let pair = |over: Option<u32>| VectorPair {
            u: 0.into(),
            v: 1.into(),
            over: over.map(Into::into),
            spacing: Some(8),
            component_frame: None,
        };
        let alone = grib
            .project_vectors(pair(None), opts("source"))
            .expect("the pair alone");
        let over = grib
            .project_vectors(pair(Some(2)), opts("source"))
            .expect("over a message on the pair's grid");
        assert!(!alone.xy.is_empty(), "arrows were drawn");
        assert_eq!(over.xy.to_vec(), alone.xy.to_vec(), "the pair's own arrows");
        assert_eq!(over.pairing, alone.pairing);

        let e = grib
            .project_vectors(pair(Some(4)), opts("source"))
            .expect_err("a map on another grid");
        assert_eq!(code(&e), Some("unsupported"), "{e}");
        let text = e.to_string();
        assert!(
            text.contains("the two fields are on different grids and cannot be combined"),
            "{text}"
        );
        // The map's grid is A and the pair's u is B: the other way round
        // names the pair's shape first.
        let reversed = Handle::from_vec([UV_GRIB2, GRIB2].concat())
            .expect("opens")
            .project_vectors(
                VectorPair {
                    u: 4.into(),
                    v: 4.into(),
                    over: Some(0.into()),
                    spacing: Some(8),
                    component_frame: None,
                },
                opts("source"),
            )
            .expect_err("the other way round");
        let shapes = |t: &str| {
            let a = t.split("(A: ").nth(1).expect("names A");
            let (a, b) = a.split_once(", B: ").expect("names B");
            (a.to_string(), b.trim_end_matches(')').to_string())
        };
        let (a, b) = shapes(&text);
        assert_ne!(a, b, "{text}");
        assert_eq!(shapes(&reversed.to_string()), (b, a), "{reversed}");

        // A slice is not a message.
        let e = grib
            .project_vectors(
                VectorPair {
                    over: Some(json!({ "variable": 0, "yDim": 0, "xDim": 1, "selection": {} })),
                    ..pair(None)
                },
                opts("source"),
            )
            .expect_err("a slice over a message");
        assert_eq!(code(&e), Some("wrong_addressing"), "{e}");
    }

    /// A classic NetCDF file on a CF Lambert conformal grid (the `lcc`
    /// mapping of `cf_projected_mappings.nc`, 3 x 4 cells of 1000 km), with
    /// one wind given twice: as `x_wind` / `y_wind`, along the grid's axes,
    /// and as `eastward_wind` / `northward_wind`. Built here because no
    /// committed file has components on a projected grid.
    fn lambert_winds() -> Vec<u8> {
        enum Value<'a> {
            Text(&'a str),
            Doubles(&'a [f64]),
        }
        fn name(b: &mut Vec<u8>, s: &str) {
            b.extend(u32::try_from(s.len()).expect("short").to_be_bytes());
            b.extend(s.as_bytes());
            b.resize(b.len().next_multiple_of(4), 0);
        }
        fn attributes(b: &mut Vec<u8>, attrs: &[(&str, Value)]) {
            b.extend(0x0Cu32.to_be_bytes());
            b.extend(u32::try_from(attrs.len()).expect("few").to_be_bytes());
            for (n, v) in attrs {
                name(b, n);
                match v {
                    Value::Text(t) => {
                        b.extend(2u32.to_be_bytes());
                        name(b, t);
                    }
                    Value::Doubles(d) => {
                        b.extend(6u32.to_be_bytes());
                        b.extend(u32::try_from(d.len()).expect("few").to_be_bytes());
                        for x in *d {
                            b.extend(x.to_be_bytes());
                        }
                    }
                }
            }
        }
        let wind = |standard: &'static str| {
            vec![
                ("standard_name", Value::Text(standard)),
                ("units", Value::Text("m s-1")),
                ("grid_mapping", Value::Text("crs")),
            ]
        };
        // A wind of 10 along the grid's x axis everywhere, so its arrows lie
        // along grid x, which leans away from east off the central meridian.
        let along_x = vec![10.0; 12];
        let zero = vec![0.0; 12];
        /// A variable: its name, dimension ids, attributes and values.
        type Variable<'a> = (&'a str, Vec<u32>, Vec<(&'a str, Value<'a>)>, Vec<f64>);
        let vars: Vec<Variable> = vec![
            (
                "x",
                vec![1],
                vec![
                    ("standard_name", Value::Text("projection_x_coordinate")),
                    ("units", Value::Text("m")),
                ],
                vec![0.0, 1.0e6, 2.0e6, 3.0e6],
            ),
            (
                "y",
                vec![0],
                vec![
                    ("standard_name", Value::Text("projection_y_coordinate")),
                    ("units", Value::Text("m")),
                ],
                vec![0.0, 1.0e6, 2.0e6],
            ),
            (
                "crs",
                vec![],
                vec![
                    ("grid_mapping_name", Value::Text("lambert_conformal_conic")),
                    ("standard_parallel", Value::Doubles(&[33.0, 45.0])),
                    ("longitude_of_central_meridian", Value::Doubles(&[-97.0])),
                    ("latitude_of_projection_origin", Value::Doubles(&[40.0])),
                    ("false_easting", Value::Doubles(&[500_000.0])),
                    ("false_northing", Value::Doubles(&[300_000.0])),
                    ("earth_radius", Value::Doubles(&[6_371_229.0])),
                ],
                vec![0.0],
            ),
            ("gx", vec![0, 1], wind("x_wind"), along_x.clone()),
            ("gy", vec![0, 1], wind("y_wind"), zero.clone()),
            ("ue", vec![0, 1], wind("eastward_wind"), along_x),
            ("vn", vec![0, 1], wind("northward_wind"), zero),
        ];
        let mut head = b"CDF\x01".to_vec();
        head.extend(0u32.to_be_bytes());
        head.extend(0x0Au32.to_be_bytes());
        head.extend(2u32.to_be_bytes());
        for (n, len) in [("y", 3u32), ("x", 4)] {
            name(&mut head, n);
            head.extend(len.to_be_bytes());
        }
        head.extend([0u8; 8]); // no global attributes
        head.extend(0x0Bu32.to_be_bytes());
        head.extend(u32::try_from(vars.len()).expect("few").to_be_bytes());
        // Each variable's `begin`, written once the header's length is known.
        let mut begins = Vec::new();
        for (n, dims, attrs, values) in &vars {
            name(&mut head, n);
            head.extend(u32::try_from(dims.len()).expect("few").to_be_bytes());
            for d in dims {
                head.extend(d.to_be_bytes());
            }
            attributes(&mut head, attrs);
            head.extend(6u32.to_be_bytes()); // NC_DOUBLE
            head.extend(
                u32::try_from(values.len() * 8)
                    .expect("small")
                    .to_be_bytes(),
            );
            begins.push(head.len());
            head.extend(0u32.to_be_bytes());
        }
        let mut at = head.len();
        let mut data = Vec::new();
        for ((_, _, _, values), slot) in vars.iter().zip(begins) {
            head[slot..slot + 4].copy_from_slice(&u32::try_from(at).expect("small").to_be_bytes());
            for v in values {
                data.extend(v.to_be_bytes());
            }
            at += values.len() * 8;
        }
        head.extend(data);
        head
    }

    /// CF's `x_wind` and `y_wind` run along the grid's axes (#1048): on a
    /// Lambert grid they are drawn rotated to true north, as the same pair
    /// asked for in the grid-relative frame is, and not as east and north.
    /// `eastward_wind` and `northward_wind` stay east and north, and a pair
    /// of one of each is refused as a GRIB pair whose flags differ is.
    #[test]
    fn x_and_y_winds_are_drawn_along_a_lambert_grid() {
        let handle = Handle::from_vec(lambert_winds()).expect("opens");
        let listed = handle.variables().expect("lists");
        let at = |name: &str| {
            listed
                .iter()
                .find(|v| v.name == name)
                .map(|v| v.index)
                .expect("listed")
        };
        let slice =
            |name: &str| json!({ "variable": at(name), "yDim": 0, "xDim": 1, "selection": {} });
        let draw = |u: &str, v: &str, frame: Option<&str>| {
            handle.project_vectors(
                VectorPair {
                    u: slice(u),
                    v: slice(v),
                    over: Some(slice("ue")),
                    spacing: Some(1),
                    component_frame: frame.map(str::to_string),
                },
                opts("source"),
            )
        };
        let grid = draw("gx", "gy", None).expect("x_wind and y_wind");
        assert_eq!(grid.pairing, "recognized");
        assert_eq!(grid.component_frame, "grid_relative");
        // `gx` is +10 and `gy` 0, so every arrow runs along the grid's +x: on
        // the source view, which paints cell `(i, j)` at pixel `(i, j)`,
        // straight to the right. The fixture's `y` ascends, which drew them
        // to the left (#2197).
        let xy = grid.xy.to_vec();
        let mut at = 0;
        for &n in grid.seg_lengths.to_vec().iter() {
            let (tail, tip) = (
                (xy[at * 2], xy[at * 2 + 1]),
                (xy[at * 2 + 2], xy[at * 2 + 3]),
            );
            assert!(
                tip.0 - tail.0 > 10.0 * (tip.1 - tail.1).abs(),
                "an x_wind arrow runs along +x: {tail:?} → {tip:?}"
            );
            at += n as usize;
        }
        assert!(at > 0, "arrows are drawn");
        // A calm step of the pair draws nothing and still states its frame
        // (#2200).
        let calm = draw("gy", "gy", None).expect("a calm x/y pair");
        assert!(calm.seg_lengths.is_empty(), "nothing to draw");
        assert_eq!(calm.component_frame, "grid_relative");
        let asked = draw("gx", "gy", Some("grid_relative")).expect("asked grid-relative");
        assert_eq!(
            grid.xy.to_vec(),
            asked.xy.to_vec(),
            "drawn as the grid-relative frame draws them"
        );
        let east = draw("ue", "vn", None).expect("eastward and northward");
        assert_eq!(east.component_frame, "earth_relative");
        let asked = draw("gx", "gy", Some("earth_relative")).expect("asked earth-relative");
        assert_eq!(east.xy.to_vec(), asked.xy.to_vec());
        assert_ne!(
            grid.xy.to_vec(),
            east.xy.to_vec(),
            "grid x is not east on this grid"
        );
        let e = draw("gx", "vn", None).expect_err("two frames");
        assert_eq!(code(&e), Some("unsupported"), "{e}");
        assert!(
            e.to_string()
                .contains("their component frame differs (u: grid-relative, v: earth-relative)"),
            "{e}"
        );
    }

    /// Arrows from two variables of a store, on the slice the map draws
    /// (#1048): their own `pairing`, the map's grid checked, and a message
    /// index refused as on every slice call.
    #[test]
    fn project_vectors_draws_two_slices_of_a_store() {
        let store = UvStore::new(
            "slice_arrows",
            &[
                ("u10", Some("eastward_wind")),
                ("v10", Some("northward_wind")),
                ("t", Some("air_temperature")),
            ],
        );
        // A variable on a grid of its own, which no coordinate places.
        let far = store.0.join("far");
        std::fs::create_dir_all(&far).expect("a directory");
        std::fs::write(
            far.join(".zarray"),
            r#"{"zarr_format":2,"shape":[3,3],"chunks":[3,3],"dtype":"<f8","compressor":null,"fill_value":null,"order":"C","filters":null}"#,
        )
        .expect("written");
        std::fs::write(far.join(".zattrs"), r#"{"_ARRAY_DIMENSIONS":["y","x"]}"#).expect("written");
        std::fs::write(
            far.join("0.0"),
            (0..9)
                .flat_map(|i| f64::from(i).to_le_bytes())
                .collect::<Vec<u8>>(),
        )
        .expect("written");
        let handle = store.open();
        let at = |name: &str| {
            handle
                .variables()
                .expect("lists")
                .iter()
                .find(|v| v.name == name)
                .map(|v| v.index)
                .expect("listed")
        };
        let slice =
            |name: &str| json!({ "variable": at(name), "yDim": 0, "xDim": 1, "selection": {} });
        let pair = |u: &str, v: &str, over: Option<&str>| VectorPair {
            u: slice(u),
            v: slice(v),
            over: over.map(slice),
            spacing: Some(1),
            component_frame: None,
        };
        let alone = handle
            .project_vectors(pair("u10", "v10", None), opts("source"))
            .expect("two slices");
        assert_eq!(alone.pairing, "recognized");
        assert_eq!(alone.seg_lengths.len(), 4, "one arrow a cell");
        let over = handle
            .project_vectors(pair("u10", "v10", Some("t")), opts("source"))
            .expect("over another variable on the grid");
        assert_eq!(over.xy.to_vec(), alone.xy.to_vec());
        let swapped = handle
            .project_vectors(pair("v10", "u10", Some("t")), opts("source"))
            .expect("swapped");
        assert_eq!(swapped.pairing, "swapped");

        for (u, v, over) in [("u10", "v10", Some("far")), ("u10", "far", None)] {
            let e = handle
                .project_vectors(pair(u, v, over), opts("source"))
                .expect_err("another grid");
            assert_eq!(code(&e), Some("unsupported"), "{e}");
            assert!(
                e.to_string().contains(
                    "the two fields are on different grids and cannot be combined: \
                     their raster shape differs"
                ),
                "{e}"
            );
        }
        // A v on another grid is named before the map's, as the GRIB handles
        // name it: u is A, v is B.
        let e = handle
            .project_vectors(pair("u10", "far", Some("far")), opts("source"))
            .expect_err("v and the map on another grid");
        assert!(e.to_string().contains("(A: 2x2, B: 3x3)"), "{e}");
        let e = handle
            .project_vectors(
                VectorPair {
                    u: 0.into(),
                    v: 1.into(),
                    over: None,
                    spacing: None,
                    component_frame: None,
                },
                opts("source"),
            )
            .expect_err("message indices on a store");
        assert_eq!(code(&e), Some("wrong_addressing"), "{e}");
        // A store's variables state no frame: one asked for is used.
        assert!(
            handle
                .project_vectors(
                    VectorPair {
                        component_frame: Some("grid_relative".into()),
                        ..pair("u10", "v10", Some("t"))
                    },
                    opts("source"),
                )
                .is_ok()
        );
    }

    /// The frame of a pair no `standard_name` plainly states (#2199): WRF's
    /// `U10` and `V10` are drawn along the model grid, and a cfgrib file's
    /// `GRIB_uvRelativeToGrid = 1` is followed over its `eastward_wind`. Each
    /// says so in `frameNote`, and `frameBasis` stays the file's when a frame
    /// is asked for. Before #2199 both were drawn as east and north.
    #[test]
    fn a_frame_no_standard_name_states_is_read_and_said() {
        const WRF: &[u8] =
            include_bytes!("../../fieldglass-netcdf/tests/fixtures/wrf_lambert_winds.nc");
        const CFGRIB: &[u8] =
            include_bytes!("../../fieldglass-netcdf/tests/fixtures/cfgrib_lambert_winds.nc");
        for (bytes, (u, v), axes, basis, said) in [
            (
                WRF,
                ("U10", "V10"),
                (1, 2),
                "convention",
                "WRF writes its winds",
            ),
            (
                CFGRIB,
                ("u10", "v10"),
                (0, 1),
                "repaired",
                "GRIB_uvRelativeToGrid says along the grid's axes",
            ),
        ] {
            let handle = Handle::from_vec(bytes.to_vec()).expect("opens");
            let listed = handle.variables().expect("lists");
            let at = |name: &str| {
                listed
                    .iter()
                    .find(|var| var.name == name)
                    .map(|var| var.index)
                    .expect("listed")
            };
            let slice = |name: &str| json!({ "variable": at(name), "yDim": axes.0, "xDim": axes.1, "selection": {} });
            let draw = |frame: Option<&str>| {
                handle
                    .project_vectors(
                        VectorPair {
                            u: slice(u),
                            v: slice(v),
                            over: Some(slice(u)),
                            spacing: Some(1),
                            component_frame: frame.map(str::to_string),
                        },
                        opts("source"),
                    )
                    .expect("arrows")
            };
            let own = draw(None);
            assert_eq!(own.component_frame, "grid_relative", "{u}");
            assert_eq!(own.frame_basis, basis, "{u}");
            let note = own.frame_note.clone().expect("a note");
            assert!(note.contains(said), "{note}");
            assert!(
                note.ends_with("u and v are read along the grid's axes and turned to true north."),
                "{note}"
            );
            let grid = draw(Some("grid_relative"));
            assert_eq!(
                own.xy.to_vec(),
                grid.xy.to_vec(),
                "{u}: drawn along the grid"
            );
            let earth = draw(Some("earth_relative"));
            assert_ne!(
                own.xy.to_vec(),
                earth.xy.to_vec(),
                "{u}: not east and north"
            );
            assert_eq!(earth.component_frame, "earth_relative");
            assert_eq!(earth.frame_basis, basis, "the file's, whatever was asked");
            // Asked for, a frame the file only infers needs no note; a repair
            // is still said.
            match basis {
                "convention" => assert_eq!(earth.frame_note, None),
                _ => assert!(
                    earth
                        .frame_note
                        .as_deref()
                        .is_some_and(|n| n.ends_with("drawn as east and north, as asked.")),
                    "{:?}",
                    earth.frame_note
                ),
            }
        }
    }

    /// A Zarr store's `GRIB_uvRelativeToGrid`, a JSON number in `.zattrs`, is
    /// read as a NetCDF file's is (#2199). The grid is latitude/longitude, so
    /// the two frames draw alike and nothing is said.
    #[test]
    fn a_stores_grib_flag_is_read_and_a_lat_lon_grid_says_nothing() {
        let store = UvStore::new(
            "frame_flag",
            &[
                ("u10", Some("eastward_wind")),
                ("v10", Some("northward_wind")),
                ("up", None),
                ("vp", None),
            ],
        );
        for name in ["u10", "v10"] {
            let path = store.0.join(name).join(".zattrs");
            let mut attrs: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("JSON");
            attrs["GRIB_uvRelativeToGrid"] = 1.into();
            std::fs::write(&path, attrs.to_string()).expect("written");
        }
        let handle = store.open();
        let listed = handle.variables().expect("lists");
        let at = |name: &str| {
            listed
                .iter()
                .find(|var| var.name == name)
                .map(|var| var.index)
                .expect("listed")
        };
        let slice =
            |name: &str| json!({ "variable": at(name), "yDim": 0, "xDim": 1, "selection": {} });
        let draw = |u: &str, v: &str| {
            handle
                .project_vectors(
                    VectorPair {
                        u: slice(u),
                        v: slice(v),
                        over: None,
                        spacing: Some(1),
                        component_frame: None,
                    },
                    opts("source"),
                )
                .expect("arrows")
        };
        let flagged = draw("u10", "v10");
        assert_eq!(flagged.component_frame, "grid_relative");
        assert_eq!(flagged.frame_basis, "repaired");
        assert_eq!(
            flagged.frame_note, None,
            "a lat/lon grid's frames draw alike"
        );
        let plain = draw("up", "vp");
        assert_eq!(plain.component_frame, "earth_relative");
        assert_eq!(plain.frame_basis, "unstated");
        assert_eq!(plain.frame_note, None);
    }

    /// `frameBasis` is declared as a union of `fieldglass::FrameBasis`'s
    /// wire spellings, each of them.
    #[test]
    fn frame_basis_is_declared_with_every_spelling() {
        let source = include_str!("lib.rs");
        let start = source
            .find("pub frame_basis: String")
            .expect("ProjectedVectors::frame_basis");
        let declared = source[..start]
            .rfind("#[napi(ts_type = ")
            .map(|at| &source[at..start])
            .expect("a ts_type");
        let spellings: Vec<&str> = fieldglass::FrameBasis::ALL
            .iter()
            .map(|b| b.as_str())
            .collect();
        let union = spellings
            .iter()
            .map(|s| format!(r#"\"{s}\""#))
            .collect::<Vec<_>>()
            .join(" | ");
        assert!(declared.contains(&union), "{declared} declares {union}");
    }

    #[test]
    fn a_closed_handle_refuses_dimensions_and_vector_pairing() {
        let handle = Handle::from_vec(UV_GRIB2.to_vec()).expect("opens");
        handle.close();
        for e in [
            handle.dimensions().expect_err("closed"),
            handle.vector_pairing(0, 1).expect_err("closed"),
            handle.vector_mismatch(0, 1).expect_err("closed"),
        ] {
            assert_eq!(code(&e), Some("closed"), "{e}");
        }
    }

    /// BUFR's calls on a NetCDF file are refused as `Session` refuses them on
    /// a container of variables (#1997), with the same `called` and `instead`,
    /// whether or not the file's store opened: one whose session refused it
    /// still answers `wrong_addressing`, not the store's own error.
    #[test]
    fn a_feature_call_on_a_netcdf_file_is_wrong_addressing_with_or_without_its_store() {
        let mut storeless = NetcdfFile::from_vec(ERSST.to_vec()).expect("opens");
        storeless.store = Err(Error::invalid_option("a store this test refused"));
        let handles = [
            Handle::from_vec(ERSST.to_vec()).expect("opens"),
            Handle {
                inner: shared(Inner::Netcdf(Box::new(storeless))),
                calls: Calls::default(),
            },
        ];
        for (which, handle) in handles.iter().enumerate() {
            let request = json!({ "element": { "descriptor": 12101, "rank": 1 } });
            let refusals = [
                (
                    "report_messages",
                    Some("variables"),
                    handle.report_messages(),
                ),
                ("report", Some("decode_slice"), handle.report(0, 0)),
                (
                    "report_elements",
                    Some("variables"),
                    handle.report_elements(),
                ),
                ("feature_types", None, handle.feature_types()),
                ("points", Some("decode_slice"), handle.points(request)),
            ];
            for (called, instead, result) in refusals {
                let e = result.expect_err(called);
                match e.api() {
                    Some(Error::WrongAddressing {
                        expected,
                        called: said,
                        instead: told,
                        ..
                    }) => {
                        assert_eq!(expected, "variables", "{which} {called}");
                        assert_eq!(said, called, "{which}");
                        assert_eq!(told.as_deref(), instead, "{which} {called}");
                    }
                    other => panic!("{which} {called}: {other:?}"),
                }
            }
        }
    }
}

#[cfg(test)]
mod fields_tests {
    use super::Fields;

    /// The `pub` fields of `struct name` in `source`, in camelCase as napi-rs
    /// names them for JavaScript.
    fn declared(source: &str, name: &str) -> Vec<String> {
        let start = source
            .find(&format!("pub struct {name} {{"))
            .unwrap_or_else(|| panic!("{name} is declared"));
        let body = &source[start..];
        let body = &body[..body.find("\n}").expect("the struct ends")];
        body.lines()
            .filter_map(|line| line.trim().strip_prefix("pub ")?.split_once(':'))
            .map(|(field, _)| {
                let mut words = field.split('_');
                let mut out = words.next().unwrap_or_default().to_string();
                for w in words {
                    let mut c = w.chars();
                    out.extend(c.next().map(|c| c.to_ascii_uppercase()));
                    out.push_str(c.as_str());
                }
                out
            })
            .collect()
    }

    /// Each options object's key list is its declaration's fields, so a field
    /// added to one and not the other is caught here rather than refused as
    /// unknown at run time (#1075).
    #[test]
    fn options_fields_match_the_declarations() {
        let lib = include_str!("lib.rs");
        let handle = include_str!("handle.rs");
        assert_eq!(
            declared(lib, "RenderOptions"),
            <crate::RenderOptions as Fields>::FIELDS
        );
        assert_eq!(
            declared(handle, "ContourSpacing"),
            <super::ContourSpacing as Fields>::FIELDS
        );
        assert_eq!(
            declared(handle, "VectorPair"),
            <super::VectorPair as Fields>::FIELDS
        );
    }

    /// The keys of a JSON options object, from `api.schema.json`.
    fn schema_keys(name: &str) -> Vec<String> {
        let schema: serde_json::Value =
            serde_json::from_str(include_str!("../../fieldglass/schema/api.schema.json"))
                .expect("the schema is JSON");
        schema["$defs"][name]["properties"]
            .as_object()
            .unwrap_or_else(|| panic!("{name} has properties in the schema"))
            .keys()
            .cloned()
            .collect()
    }

    /// The decode options objects this addon reads through serde hold the
    /// keys the schema gives them, so a field added to one in Rust is not
    /// refused here as unknown (#1075).
    #[test]
    fn decode_option_fields_match_the_schema() {
        let sorted = |keys: &[&str]| {
            let mut keys: Vec<String> = keys.iter().map(ToString::to_string).collect();
            keys.sort();
            keys
        };
        let mut want = schema_keys("DecodeOptions");
        want.sort();
        assert_eq!(sorted(super::DECODE_OPTIONS_FIELDS), want);
        let mut want = schema_keys("DisplayDecodeOptions");
        want.sort();
        assert_eq!(sorted(super::DISPLAY_DECODE_OPTIONS_FIELDS), want);
    }
}
