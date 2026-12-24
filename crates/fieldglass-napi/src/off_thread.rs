//! The extension's long calls as napi `AsyncTask`s (#1527), so a multi-second
//! render runs on a libuv pool thread rather than the extension host's.
//!
//! One internal entry point, `Handle.runOffThread(method, args, signal)`, for
//! the nine methods the extension's `OFF_THREAD_METHODS` lists. The arguments
//! are read on the host's thread exactly as the synchronous method reads them,
//! the call runs on the pool thread through the same Rust twin, and a refusal
//! is thrown in `resolve` through [`RenderError::throw`], so it rejects with
//! the shape the synchronous call throws: `code`, `rangeRefusal`, `help`,
//! `cause`.
//!
//! An abort of `signal` sets a [`CancelFlag`] the work runs under, so it stops
//! at its next row or chunk and fails as `canceled`. napi itself only cancels
//! work that has not started; the extension rejects at once on abort, and the
//! work, if it had started, ends soon after without being read.
//!
//! The public `*Async` methods (#1085) run on the same task: `decodeAsync`,
//! `renderGridAsync` and the rest take the synchronous method's arguments and
//! then `asyncOptions`, `{ signal }`, and resolve to what it returns. Their
//! `signal` follows the WHATWG rules for a promise-returning API: a signal
//! already aborted rejects at once with `signal.reason` and starts nothing,
//! and an abort while the call waits or runs rejects with `signal.reason`
//! too. The promise settles only once the work on the pool thread has
//! stopped, at its next row or chunk, so a caller that awaits it knows the
//! thread and the handle are free again. A refusal of the arguments, or of a
//! closed handle, rejects rather than throws. The contract the browser
//! package's twins share is the one `AsyncOptions` states in
//! `dts-header.d.ts`; what this paragraph adds is how the addon keeps it.
//!
//! A call holds its own share of the handle, so a `close()` after it lets the
//! call settle as it would have (#2288). Each call made on a handle is also
//! on the handle's [`Calls`] until its task is dropped: `abortCalls(reason)`
//! sets every listed call's flag and records an aborted `AbortSignal` holding
//! the reason, which the call rejects with unless its own signal aborted
//! first.
//!
//! `runOffThread` stays as it was, for its nine methods: the internal entry
//! point the extension used before the `*Async` methods existed. Its calls
//! are on the list as well.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, PoisonError};

use fieldglass::Error;
use fieldglass::cancel::{self, CancelFlag};
use napi::bindgen_prelude::{
    AbortSignal, AsyncTask, ClassInstance, Either, Either8, FnArgs, FromNapiValue, Function,
    FunctionRef, JsObjectValue, Object, ObjectRef, PromiseRaw, ToNapiValue, Uint8Array, Unknown,
};
use napi::{Env, JsValue, ScopedTask, ValueType};
use napi_derive::napi;

use crate::handle::{
    Polylines, object_arg, object_arg_or_absent, strict_object_arg, target_arg, target_with_file,
};
use crate::points_map::{MapPoints, PointsMap, points_map, project_points_overlay};
use crate::{
    ContourSpacing, DecodedGrid, DisplayGrid, Handle, LineResult, ProbeResult, ProjectedOverlay,
    ProjectedVectors, RenderError, RenderOptions, RenderedGrid, VectorPair,
};

/// The methods `runOffThread` runs: the extension's nine long calls, as they
/// were before the `*Async` methods (#1527).
const RUN_OFF_THREAD: [&str; 9] = [
    "renderGrid",
    "projectOverlay",
    "projectContours",
    "projectVectors",
    "probePixel",
    "zonalMean",
    "decodeLine",
    "decodeLineCombined",
    "exportCsv",
];

/// One of the long calls, with its arguments read on the host's thread.
#[derive(Debug)]
enum OffThreadCall {
    RenderGrid {
        target: serde_json::Value,
        options: RenderOptions,
        /// The handle a combined target's `b` is read from (#1070), shared.
        file_b: Option<Handle>,
    },
    ProjectOverlay {
        target: serde_json::Value,
        options: RenderOptions,
        latlon: Vec<f64>,
        ring_lengths: Vec<u32>,
    },
    ProjectContours {
        target: serde_json::Value,
        options: RenderOptions,
        interval: Option<f64>,
        file_b: Option<Handle>,
    },
    ProjectVectors {
        pair: VectorPair,
        options: RenderOptions,
    },
    ProbePixel {
        target: serde_json::Value,
        options: RenderOptions,
        px: u32,
        py: u32,
        file_b: Option<Handle>,
    },
    ZonalMean {
        target: serde_json::Value,
        file_b: Option<Handle>,
    },
    DecodeLine {
        line: serde_json::Value,
        options: Option<serde_json::Value>,
    },
    DecodeLineCombined {
        line: serde_json::Value,
        options: Option<serde_json::Value>,
    },
    /// A call that panics while it holds the GRIB value memo: what a test
    /// runs to see a panic rejected and the memo serve again.
    #[cfg(test)]
    PanicHoldingMemo,
    ExportCsv {
        field: serde_json::Value,
        format: String,
    },
    Decode {
        index: u32,
        options: Option<serde_json::Value>,
    },
    DecodeSlice {
        slice: serde_json::Value,
        options: Option<serde_json::Value>,
    },
    DecodeDisplay {
        index: u32,
        options: Option<serde_json::Value>,
    },
    RenderDisplayGrid {
        /// A copy of the grid as it was when the call was made: a `close` of
        /// it while this runs takes nothing from under the work.
        field: Box<DisplayGrid>,
        full_stats: Option<serde_json::Value>,
        options: RenderOptions,
    },
    // A BUFR file's reads (#1997), answered as JSON as the synchronous
    // methods answer them.
    ReportMessages,
    Report {
        message: u32,
        subset: u32,
    },
    ReportElements,
    FeatureTypes,
    Points {
        request: serde_json::Value,
    },
    // The station map's two module functions (#1998), which read no file:
    // the points are copied when the call is made.
    PointsMap {
        lat: Vec<f64>,
        lon: Vec<f64>,
        values: Vec<f64>,
        options: RenderOptions,
    },
    PointsOverlay {
        lat: Vec<f64>,
        lon: Vec<f64>,
        options: RenderOptions,
        latlon: Vec<f64>,
        ring_lengths: Vec<u32>,
    },
    /// A GRIB2 file validated (#2267), which no handle holds: the bytes are
    /// copied when the call is made.
    ValidateGrib2 {
        bytes: Vec<u8>,
    },
}

/// What one call answers. The typed results cross as the synchronous
/// methods return them; JSON (a BUFR read's, or a validation's findings) and
/// a station map are made into
/// JavaScript values on the host's thread, through the same conversion the
/// synchronous method's return goes through.
pub enum Answer {
    /// The typed results, boxed: the largest is several hundred bytes.
    Typed(Box<OffThreadResult>),
    /// A BUFR read, or a GRIB2 file's findings.
    Json(serde_json::Value),
    /// A station map, boxed as the typed results are.
    PointsMap(Box<PointsMap>),
}

/// The kind of answer, without its buffers.
impl std::fmt::Debug for Answer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Typed(_) => "Answer::Typed",
            Self::Json(_) => "Answer::Json",
            Self::PointsMap(_) => "Answer::PointsMap",
        })
    }
}

/// What one of the calls answers, as the synchronous method returns it.
type OffThreadResult = Either8<
    RenderedGrid,
    ProjectedOverlay,
    ProjectedVectors,
    Option<ProbeResult>,
    LineResult,
    Uint8Array,
    DecodedGrid,
    DisplayGrid,
>;

/// Argument `i`, or `undefined` when the call passed fewer.
fn arg<'a>(env: &'a Env, args: &[Unknown<'a>], i: usize) -> napi::Result<Unknown<'a>> {
    match args.get(i) {
        Some(a) => Ok(*a),
        None => ().into_unknown(env),
    }
}

/// Argument `i` as napi reads an optional parameter: `None` for a missing
/// argument, `undefined` or `null`.
fn optional<'a>(args: &[Unknown<'a>], i: usize) -> napi::Result<Option<Unknown<'a>>> {
    Ok(match args.get(i) {
        Some(a) if !matches!(a.get_type()?, ValueType::Undefined | ValueType::Null) => Some(*a),
        _ => None,
    })
}

impl OffThreadCall {
    /// Read `method`'s arguments as its synchronous method reads them.
    fn read(env: &Env, method: &str, args: &[Unknown<'_>]) -> Result<Self, RenderError> {
        let target = |i| target_with_file(env, arg(env, args, i)?, "target");
        let options =
            |i| strict_object_arg::<RenderOptions>(env, arg(env, args, i)?, "options object");
        Ok(match method {
            "renderGrid" => {
                let (target, file_b) = target(0)?;
                Self::RenderGrid {
                    target,
                    options: options(1)?,
                    file_b,
                }
            }
            "projectOverlay" => {
                // A combined target projects onto `a`'s grid, wherever `b` is
                // read.
                let ((target, _), options) = (target(0)?, options(1)?);
                let lines: crate::Polylines<'_> = object_arg(env, arg(env, args, 2)?, "polylines")?;
                Self::ProjectOverlay {
                    target,
                    options,
                    latlon: lines.latlon.to_vec(),
                    ring_lengths: lines.ring_lengths.to_vec(),
                }
            }
            "projectContours" => {
                let ((target, file_b), options) = (target(0)?, options(1)?);
                let spacing = optional(args, 2)?
                    .map(|s| strict_object_arg::<ContourSpacing>(env, s, "contour spacing"))
                    .transpose()?;
                Self::ProjectContours {
                    target,
                    options,
                    interval: spacing.and_then(|s| s.interval),
                    file_b,
                }
            }
            "projectVectors" => Self::ProjectVectors {
                pair: strict_object_arg(env, arg(env, args, 0)?, "vector pair")?,
                options: options(1)?,
            },
            "probePixel" => {
                let (target, file_b) = target(0)?;
                Self::ProbePixel {
                    target,
                    options: options(1)?,
                    px: u32::from_unknown(arg(env, args, 2)?)?,
                    py: u32::from_unknown(arg(env, args, 3)?)?,
                    file_b,
                }
            }
            "zonalMean" => {
                let (target, file_b) = target(0)?;
                Self::ZonalMean { target, file_b }
            }
            "decodeLine" => Self::DecodeLine {
                line: object_arg(env, arg(env, args, 0)?, "line")?,
                options: object_arg_or_absent(env, optional(args, 1)?, "options object")?,
            },
            "decodeLineCombined" => Self::DecodeLineCombined {
                line: object_arg(env, arg(env, args, 0)?, "combined line")?,
                options: object_arg_or_absent(env, optional(args, 1)?, "options object")?,
            },
            "exportCsv" => {
                let field = target_arg(env, arg(env, args, 0)?, "field")?;
                let format = String::from_unknown(arg(env, args, 1)?)?;
                Self::ExportCsv { field, format }
            }
            "decode" => Self::Decode {
                index: u32::from_unknown(arg(env, args, 0)?)?,
                options: object_arg_or_absent(env, optional(args, 1)?, "options object")?,
            },
            "decodeSlice" => Self::DecodeSlice {
                slice: object_arg(env, arg(env, args, 0)?, "slice")?,
                options: object_arg_or_absent(env, optional(args, 1)?, "options object")?,
            },
            "decodeDisplay" => Self::DecodeDisplay {
                index: u32::from_unknown(arg(env, args, 0)?)?,
                options: object_arg_or_absent(env, optional(args, 1)?, "options object")?,
            },
            "renderDisplayGrid" => {
                let field = ClassInstance::<DisplayGrid>::from_unknown(arg(env, args, 0)?)?;
                Self::RenderDisplayGrid {
                    field: Box::new((*field).clone()),
                    full_stats: object_arg_or_absent(env, optional(args, 1)?, "full-field stats")?,
                    options: options(2)?,
                }
            }
            "reportMessages" => Self::ReportMessages,
            "report" => Self::Report {
                message: u32::from_unknown(arg(env, args, 0)?)?,
                subset: u32::from_unknown(arg(env, args, 1)?)?,
            },
            "reportElements" => Self::ReportElements,
            "featureTypes" => Self::FeatureTypes,
            "points" => Self::Points {
                request: serde_json::Value::from_unknown(arg(env, args, 0)?)?,
            },
            "pointsMap" => {
                let points: MapPoints<'_> = object_arg(env, arg(env, args, 0)?, "points")?;
                Self::PointsMap {
                    lat: points.lat.to_vec(),
                    lon: points.lon.to_vec(),
                    values: points.values.to_vec(),
                    options: options(1)?,
                }
            }
            "validateGrib2" => Self::ValidateGrib2 {
                bytes: Uint8Array::from_unknown(arg(env, args, 0)?)?.to_vec(),
            },
            "projectPointsOverlay" => {
                let points: MapPoints<'_> = object_arg(env, arg(env, args, 0)?, "points")?;
                let options = options(1)?;
                let lines: Polylines<'_> = object_arg(env, arg(env, args, 2)?, "polylines")?;
                Self::PointsOverlay {
                    lat: points.lat.to_vec(),
                    lon: points.lon.to_vec(),
                    options,
                    latlon: lines.latlon.to_vec(),
                    ring_lengths: lines.ring_lengths.to_vec(),
                }
            }
            other => {
                return Err(Error::invalid_option(format!(
                    "no call off the host's thread is named `{other}`"
                ))
                .into());
            }
        })
    }

    /// Run the call through its Rust twin, on `handle` for a call that reads
    /// a file a handle holds and on none for the module functions: the
    /// station map's two and `validateGrib2`.
    fn run(self, handle: Option<&Handle>) -> Result<Answer, RenderError> {
        use Either8 as R;
        let file = || handle.ok_or_else(|| RenderError::from(Error::closed("handle")));
        let call = match self {
            Self::ReportMessages => return Ok(Answer::Json(file()?.report_messages()?)),
            Self::Report { message, subset } => {
                return Ok(Answer::Json(file()?.report(message, subset)?));
            }
            Self::ReportElements => return Ok(Answer::Json(file()?.report_elements()?)),
            Self::FeatureTypes => return Ok(Answer::Json(file()?.feature_types()?)),
            Self::Points { request } => return Ok(Answer::Json(file()?.points(request)?)),
            Self::ValidateGrib2 { bytes } => {
                return Ok(Answer::Json(crate::validate_grib2(bytes)?));
            }
            Self::PointsMap {
                lat,
                lon,
                values,
                options,
            } => {
                return Ok(Answer::PointsMap(Box::new(points_map(
                    &lat, &lon, &values, &options,
                )?)));
            }
            Self::PointsOverlay {
                lat,
                lon,
                options,
                latlon,
                ring_lengths,
            } => {
                return Ok(Answer::Typed(Box::new(R::B(project_points_overlay(
                    &lat,
                    &lon,
                    &options,
                    &latlon,
                    &ring_lengths,
                )?))));
            }
            call => call,
        };
        let handle = file()?;
        Ok(Answer::Typed(Box::new(match call {
            Self::RenderGrid {
                target,
                options,
                file_b,
            } => R::A(handle.render_grid_with(file_b.as_ref(), target, options)?),
            Self::ProjectOverlay {
                target,
                options,
                latlon,
                ring_lengths,
            } => R::B(handle.project_latlon(target, options, &latlon, &ring_lengths)?),
            Self::ProjectContours {
                target,
                options,
                interval,
                file_b,
            } => R::B(handle.project_contours_with(file_b.as_ref(), target, options, interval)?),
            Self::ProjectVectors { pair, options } => R::C(handle.project_vectors(pair, options)?),
            Self::ProbePixel {
                target,
                options,
                px,
                py,
                file_b,
            } => R::D(handle.probe_pixel_with(file_b.as_ref(), target, options, px, py)?),
            Self::ZonalMean { target, file_b } => {
                R::E(handle.zonal_mean_with(file_b.as_ref(), target)?)
            }
            Self::DecodeLine { line, options } => R::E(handle.decode_line(line, options)?),
            Self::DecodeLineCombined { line, options } => {
                R::E(handle.decode_line_combined(line, options)?)
            }
            Self::ExportCsv { field, format } => {
                R::F(Uint8Array::from(handle.export_csv(field, format)?))
            }
            Self::Decode { index, options } => R::G(handle.decode(index, options)?),
            Self::DecodeSlice { slice, options } => R::G(handle.decode_slice(slice, options)?),
            Self::DecodeDisplay { index, options } => R::H(handle.decode_display(index, options)?),
            Self::RenderDisplayGrid {
                field,
                full_stats,
                options,
            } => R::A(handle.render_display_grid(&field, full_stats, &options)?),
            #[cfg(test)]
            Self::PanicHoldingMemo => handle.panic_holding_value_memo(),
            Self::ReportMessages
            | Self::Report { .. }
            | Self::ReportElements
            | Self::FeatureTypes
            | Self::Points { .. }
            | Self::PointsMap { .. }
            | Self::PointsOverlay { .. }
            | Self::ValidateGrib2 { .. } => unreachable!("answered above"),
        })))
    }
}

/// One call, run on a libuv pool thread under a flag the call's signal sets.
#[derive(Debug)]
pub struct OffThread {
    /// The handle's container, shared: a `close` while this runs frees
    /// nothing under it. `None` for the module functions, which read no
    /// handle's file.
    handle: Option<Handle>,
    call: Option<OffThreadCall>,
    flag: CancelFlag,
    /// An `*Async` call's signal; `None` for `runOffThread`, whose signal
    /// napi watches.
    watch: Option<SignalWatch>,
    /// What stopped the call first, and the list of its handle's calls it is
    /// on, which `abortCalls` stops (#2288). `None` only in a test.
    stop: Option<Stop>,
}

/// The calls made on one handle that have not settled, which `abortCalls`
/// stops (#2288). Each call is on the list from when it is made until its
/// task is dropped. A handle's share for a call starts with an empty one.
#[derive(Debug, Default)]
pub(crate) struct Calls(Arc<Mutex<Vec<Arc<CallStop>>>>);

impl Calls {
    /// Put `stop` on the list.
    fn add(&self, stop: &Arc<CallStop>) {
        self.lock().push(Arc::clone(stop));
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Arc<CallStop>>> {
        // Nothing panics while it is held, and no JavaScript runs: it only
        // pushes, removes and copies pointers (#2325).
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Stop every call on the list, unless something stopped it first:
    /// `signal` is the aborted signal whose `reason` each rejects with.
    ///
    /// The list is copied first, and no lock is held while JavaScript runs:
    /// a call's signal's `aborted` may be a getter of the caller's that
    /// calls back into the handle (#2325). Two passes over the copy. The
    /// first records this abort on every call and sets its flag, and runs no
    /// JavaScript. The second asks each call it recorded whether its own
    /// signal aborted already. So an `abortCalls` that a getter makes in the
    /// second finds every call recorded, and this one's reason stands on
    /// every call, as in the browser module. A call made from a getter is
    /// not on the copy, and is not stopped. An error a getter throws is
    /// thrown once every call is stopped: the first one, as the value the
    /// getter threw, a number or a string as well as an object (#2342).
    pub(crate) fn abort(&self, env: &Env, signal: &Object<'_>) -> napi::Result<()> {
        let stops = self.lock().clone();
        let mut first = None;
        let mut recorded = Vec::with_capacity(stops.len());
        for stop in &stops {
            match stop.record_handle(signal) {
                Ok(true) => recorded.push(stop),
                Ok(false) => {}
                Err(e) => {
                    first.get_or_insert(Failed::Napi(e));
                }
            }
        }
        if !recorded.is_empty() {
            let read = ReadOwn::compile(env)?;
            for stop in recorded {
                match stop.prefer_own_if_aborted(env, &read) {
                    Ok(None) => {}
                    Ok(Some(thrown)) => {
                        first.get_or_insert(Failed::Thrown(thrown));
                    }
                    Err(e) => {
                        first.get_or_insert(Failed::Napi(e));
                    }
                }
            }
        }
        match first {
            None => Ok(()),
            Some(Failed::Napi(e)) => Err(e),
            // Thrown as it was, and left pending: napi-rs then throws
            // nothing over it.
            Some(Failed::Thrown(thrown)) => {
                env.throw(thrown)?;
                Err(napi::Error::new(
                    napi::Status::PendingException,
                    String::new(),
                ))
            }
        }
    }
}

/// The first thing that went wrong while `abortCalls` ran.
enum Failed<'env> {
    /// napi itself.
    Napi(napi::Error),
    /// A getter of the caller's: the value it threw.
    Thrown(Unknown<'env>),
}

/// A function that reads a call's own signal in the second pass of
/// `abortCalls`, compiled once per `abortCalls`, and as a call made with a
/// signal starts, for the already-aborted check (#2356): `[1, reason]` when the signal
/// reports `aborted: true`, `[0]` when not, and `[2, thrown]` when its
/// `aborted` or `reason` getter throws.
///
/// The `try` is in JavaScript so the value thrown comes back as it was. A
/// napi function call that throws hands back a `napi::Error`, which cannot
/// hold a number or a string, and holds an object whose `toString` throws
/// with no message (#2342). The reason is read with `aborted`, once, so a
/// signal that reports `aborted` and then stops reporting it is still the
/// abort that came first.
struct ReadOwn<'env>(Function<'env, FnArgs<(Object<'env>,)>, Object<'env>>);

impl<'env> ReadOwn<'env> {
    const SOURCE: &'static str = "(function (signal) {
        try {
            return signal.aborted === true ? [1, signal.reason] : [0];
        } catch (thrown) {
            return [2, thrown];
        }
    })";

    /// Reads `[1, reason]`, or `[1, thrown]` when the `reason` getter
    /// throws, for a call whose own `abort` listener runs: the reason the
    /// call rejects with is the one read at the abort, as in the browser
    /// module, and a getter's throw rejects it with the value thrown.
    const REASON: &'static str = "(function (signal) {
        try {
            return [1, signal.reason];
        } catch (thrown) {
            return [1, thrown];
        }
    })";

    fn compile(env: &'env Env) -> napi::Result<Self> {
        env.run_script(Self::SOURCE).map(Self)
    }

    fn reason(env: &'env Env) -> napi::Result<Self> {
        env.run_script(Self::REASON).map(Self)
    }
}

/// A function that calls `signal[method]("abort", listener)` inside a
/// JavaScript `try`, compiled for each call made with a signal: `[0]`, or
/// `[1, thrown]` with the value the method, or a getter of it, threw. As
/// with [`ReadOwn`], the `try` is in JavaScript so a number, a string or an
/// object whose `toString` throws comes back as it was (#2356).
struct Listen<'env>(Function<'env, ListenArgs<'env>, Object<'env>>);

/// `(signal, method, listener)`, as [`Listen`] is called.
type ListenArgs<'env> = FnArgs<(Object<'env>, &'env str, Function<'env, (), ()>)>;

impl<'env> Listen<'env> {
    const SOURCE: &'static str = "(function (signal, method, listener) {
        try {
            signal[method]('abort', listener);
            return [0];
        } catch (thrown) {
            return [1, thrown];
        }
    })";

    fn compile(env: &'env Env) -> napi::Result<Self> {
        env.run_script(Self::SOURCE).map(Self)
    }
}

/// How one call is stopped: the flag its work runs under, and which abort
/// came first, its own signal's or its handle's, so it rejects with that
/// one's reason.
///
/// Neither lock is held while JavaScript runs: a getter of the caller's may
/// call back into the handle, and a lock taken again on the host's thread
/// would hang it (#2325).
pub(crate) struct CallStop {
    flag: CancelFlag,
    by: Mutex<Option<StoppedBy>>,
    /// The call's own signal, for
    /// [`prefer_own_if_aborted`](Self::prefer_own_if_aborted) to ask whether
    /// it aborted already; `None` without one.
    own: Mutex<Option<ObjectRef<false>>>,
}

/// The abort that stopped a call first.
enum StoppedBy {
    /// The call's own signal, with the `[1, reason]` read from it at its
    /// abort, by the second pass of `abortCalls` or by its `abort` listener
    /// ([`ReadOwn`]); `None` until the listener has kept it, or when napi
    /// could not keep it, where the reason is read as the call settles.
    /// Either way
    /// the abort holds: a signal that stops reporting `aborted` afterwards
    /// does not let the call answer (#2342).
    Signal(Option<ObjectRef<false>>),
    /// `abortCalls`, with the aborted signal holding its reason.
    Handle(ObjectRef<false>),
}

impl std::fmt::Debug for CallStop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CallStop")
    }
}

impl CallStop {
    fn new(flag: CancelFlag) -> Arc<Self> {
        Arc::new(Self {
            flag,
            by: Mutex::new(None),
            own: Mutex::new(None),
        })
    }

    fn by(&self) -> std::sync::MutexGuard<'_, Option<StoppedBy>> {
        self.by.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The call's own signal aborted.
    fn by_signal(&self) {
        self.by().get_or_insert(StoppedBy::Signal(None));
        self.flag.cancel();
    }

    /// After [`by_signal`](Self::by_signal), from the signal's own listener:
    /// its reason, read now and kept, when its abort is the one that stopped
    /// the call. Read with no lock held; a getter that calls `abortCalls`
    /// meanwhile finds the signal's abort recorded, which came first. The
    /// call keeps its signal before it listens, so an `addEventListener`
    /// that calls the listener at once keeps the reason read then too
    /// (#2356).
    fn keep_reason(&self, env: &Env) -> napi::Result<()> {
        if !matches!(*self.by(), Some(StoppedBy::Signal(None))) {
            return Ok(());
        }
        let own = self
            .own()
            .as_ref()
            .map(|own| own.get_value(env))
            .transpose()?;
        let Some(own) = own else {
            return Ok(());
        };
        let kept = ReadOwn::reason(env)?.0.call((own,).into())?.create_ref()?;
        let mut by = self.by();
        if matches!(*by, Some(StoppedBy::Signal(None))) {
            *by = Some(StoppedBy::Signal(Some(kept)));
            Ok(())
        } else {
            drop(by);
            kept.unref(env)
        }
    }

    fn own(&self) -> std::sync::MutexGuard<'_, Option<ObjectRef<false>>> {
        self.own.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keep the call's own `signal`, for
    /// [`prefer_own_if_aborted`](Self::prefer_own_if_aborted) and
    /// [`keep_reason`](Self::keep_reason).
    fn watching(&self, signal: &Object<'_>) -> napi::Result<()> {
        *self.own() = Some(signal.create_ref()?);
        Ok(())
    }

    /// `abortCalls` stopped the call, with `signal`'s reason, unless an
    /// abort was recorded first: whether one was not, and this one is. Runs
    /// no JavaScript. The flag is set first, so a reference napi can't make
    /// still stops the call's work; without the reason recorded, it then
    /// fails as `canceled` where the work checks the flag.
    fn record_handle(&self, signal: &Object<'_>) -> napi::Result<bool> {
        self.flag.cancel();
        let mut by = self.by();
        if by.is_some() {
            return Ok(false);
        }
        *by = Some(StoppedBy::Handle(signal.create_ref()?));
        Ok(true)
    }

    /// After [`record_handle`](Self::record_handle): the call's own signal's
    /// reason instead, when that signal aborted already, whose listener may
    /// not have run yet. A listener of the caller's own on that signal that
    /// calls `abortCalls` runs before it, and the signal's abort came first.
    /// The signal is read with no lock held, through `read`, and its reason
    /// is kept then. The value a getter of its throws is returned, taken off
    /// the environment so the next call's signal can still be read, and the
    /// handle's reason stands.
    fn prefer_own_if_aborted<'env>(
        &self,
        env: &'env Env,
        read: &ReadOwn<'env>,
    ) -> napi::Result<Option<Unknown<'env>>> {
        let own = self
            .own()
            .as_ref()
            .map(|own| own.get_value(env))
            .transpose()?;
        let Some(own) = own else {
            return Ok(None);
        };
        let read = read.0.call((own,).into())?;
        match read.get_element::<u32>(0)? {
            1 => {
                let kept = read.create_ref()?;
                let before = self.by().replace(StoppedBy::Signal(Some(kept)));
                if let Some(StoppedBy::Handle(before) | StoppedBy::Signal(Some(before))) = before {
                    before.unref(env)?;
                }
                Ok(None)
            }
            2 => Ok(Some(read.get_element::<Unknown>(1)?)),
            _ => Ok(None),
        }
    }

    /// The reason the call rejects with, when an abort stopped it: its
    /// handle's, or else its own signal's. Read with no lock held.
    fn reason<'env>(
        &self,
        env: &'env Env,
        watch: Option<&SignalWatch>,
    ) -> napi::Result<Option<Unknown<'env>>> {
        enum By<'env> {
            Handle(Object<'env>),
            Kept(Object<'env>),
            Signal,
            Nothing,
        }
        let by = match &*self.by() {
            Some(StoppedBy::Handle(signal)) => By::Handle(signal.get_value(env)?),
            Some(StoppedBy::Signal(Some(read))) => By::Kept(read.get_value(env)?),
            Some(StoppedBy::Signal(None)) => By::Signal,
            None => By::Nothing,
        };
        match by {
            By::Handle(signal) => Ok(Some(signal.get_named_property("reason")?)),
            // `[1, reason]`, as [`ReadOwn`] read it.
            By::Kept(read) => Ok(Some(read.get_element::<Unknown>(1)?)),
            // Its listener ran but napi could not keep the reason: aborted,
            // whatever `aborted` says now.
            By::Signal => watch.map_or(Ok(None), |watch| watch.reason_now(env).map(Some)),
            By::Nothing => watch.map_or(Ok(None), |watch| watch.reason(env)),
        }
    }

    /// Let go of the handle's signal and the call's own, once the call has
    /// settled. Both are taken out, and released with no lock held.
    fn end(&self, env: &Env) -> napi::Result<()> {
        let own = self.own().take();
        let by = self.by().take();
        let released = own.map_or(Ok(()), |own| own.unref(env));
        let by = match by {
            Some(StoppedBy::Handle(signal) | StoppedBy::Signal(Some(signal))) => signal.unref(env),
            _ => Ok(()),
        };
        released.and(by)
    }
}

/// A call's [`CallStop`], on its handle's list while the task lives.
#[derive(Debug)]
struct Stop {
    stop: Arc<CallStop>,
    /// The list it is on; `None` for a module function, which no handle
    /// holds.
    on: Option<Calls>,
}

impl Stop {
    /// `stop`, put on `on`.
    fn on(stop: Arc<CallStop>, on: Option<&Calls>) -> Self {
        let on = on.map(|calls| {
            calls.add(&stop);
            Calls(Arc::clone(&calls.0))
        });
        Self { stop, on }
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        if let Some(calls) = &self.on {
            calls.lock().retain(|s| !Arc::ptr_eq(s, &self.stop));
        }
    }
}

/// An `*Async` call's `signal`, watched from the host's thread (#1085). Its
/// `abort` sets the call's flag, so the work stops at its next row or chunk;
/// the call then rejects with `signal.reason`, unless `abortCalls` stopped it
/// first.
///
/// The listener is added with `addEventListener` rather than napi's own
/// `AbortSignal`, which sets the signal's `onabort` over the caller's and
/// rejects a call that has not started with an error of its own, not the
/// reason. It is removed when the call settles, so a signal a caller keeps
/// for many calls holds none of them.
struct SignalWatch {
    signal: ObjectRef<false>,
    listener: FunctionRef<(), ()>,
}

impl std::fmt::Debug for SignalWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SignalWatch")
    }
}

/// `signal.addEventListener` or `signal.removeEventListener`, called with
/// `("abort", listener)`.
type EventListenerMethod<'env> =
    Function<'env, FnArgs<(&'env str, Function<'env, (), ()>)>, Unknown<'env>>;

impl SignalWatch {
    /// Listen for `signal`'s abort, which stops the call; or the value its
    /// `addEventListener` threw, unchanged, once the listener is taken off
    /// again with `removeEventListener`, whatever that does (#2356).
    fn listen<'env>(
        env: &'env Env,
        signal: Object<'env>,
        stop: Arc<CallStop>,
    ) -> napi::Result<Result<Self, Unknown<'env>>> {
        let listener = env.create_function_from_closure::<(), (), _>("abort", move |ctx| {
            stop.by_signal();
            stop.keep_reason(ctx.env)
        })?;
        let on = Listen::compile(env)?;
        let added = on.0.call((signal, "addEventListener", listener).into())?;
        if added.get_element::<u32>(0)? != 0 {
            let thrown = added.get_element::<Unknown>(1)?;
            on.0.call((signal, "removeEventListener", listener).into())?;
            return Ok(Err(thrown));
        }
        Ok(Ok(Self {
            signal: signal.create_ref()?,
            listener: listener.create_ref()?,
        }))
    }

    /// The signal's reason, when it has been aborted.
    fn reason<'env>(&self, env: &'env Env) -> napi::Result<Option<Unknown<'env>>> {
        let signal = self.signal.get_value(env)?;
        Ok(if is_aborted(&signal)? {
            Some(signal.get_named_property("reason")?)
        } else {
            None
        })
    }

    /// The signal's reason, once its listener has run.
    fn reason_now<'env>(&self, env: &'env Env) -> napi::Result<Unknown<'env>> {
        self.signal.get_value(env)?.get_named_property("reason")
    }

    /// Stop listening, and let go of the signal.
    fn end(self, env: &Env) -> napi::Result<()> {
        let signal = self.signal.get_value(env)?;
        let listener = self.listener.borrow_back(env)?;
        let remove: EventListenerMethod<'_> = signal.get_named_property("removeEventListener")?;
        remove.apply(signal, ("abort", listener).into())?;
        self.signal.unref(env)
    }
}

/// Whether `signal.aborted` is `true`.
fn is_aborted(signal: &Object<'_>) -> napi::Result<bool> {
    let aborted: Unknown = signal.get_named_property("aborted")?;
    Ok(aborted.get_type()? == ValueType::Boolean && bool::from_unknown(aborted)?)
}

/// An `*Async` call's `asyncOptions`: `{ signal }`, where `signal` is an
/// `AbortSignal` or absent. Any other key, or a `signal` that is not one,
/// is refused as `invalid_option`, as the other option objects refuse a key
/// they do not take (#1075).
fn read_signal<'env>(
    async_options: Option<Unknown<'env>>,
) -> Result<Option<Object<'env>>, RenderError> {
    let Some(options) = async_options
        .filter(|o| !matches!(o.get_type(), Ok(ValueType::Undefined | ValueType::Null)))
    else {
        return Ok(None);
    };
    if options.get_type()? != ValueType::Object {
        return Err(Error::invalid_option("`asyncOptions` is not an object").into());
    }
    let options = Object::from_unknown(options)?;
    if let Some(key) = Object::keys(&options)?.iter().find(|key| *key != "signal") {
        return Err(Error::unknown_option(key, &["signal"]).into());
    }
    let signal: Unknown = options.get_named_property("signal")?;
    if matches!(signal.get_type()?, ValueType::Undefined | ValueType::Null) {
        return Ok(None);
    }
    let not_a_signal = || Error::invalid_option("`asyncOptions.signal` is not an AbortSignal");
    if signal.get_type()? != ValueType::Object {
        return Err(not_a_signal().into());
    }
    let signal = Object::from_unknown(signal)?;
    let aborted: Unknown = signal.get_named_property("aborted")?;
    let add: Unknown = signal.get_named_property("addEventListener")?;
    let remove: Unknown = signal.get_named_property("removeEventListener")?;
    if aborted.get_type()? != ValueType::Boolean
        || add.get_type()? != ValueType::Function
        || remove.get_type()? != ValueType::Function
    {
        return Err(not_a_signal().into());
    }
    Ok(Some(signal))
}

// A `ScopedTask` rather than a `Task`, so `resolve` can hand back a value
// made on the host's thread: JSON and a station map.
impl<'task> ScopedTask<'task> for OffThread {
    type Output = Result<Answer, RenderError>;
    type JsValue = Either<OffThreadResult, Unknown<'task>>;

    fn compute(&mut self) -> napi::Result<Self::Output> {
        let call = self.call.take().expect("a task computes once");
        let (handle, flag) = (self.handle.as_ref(), &self.flag);
        // A panic is this call's failure, not the extension host's: on a pool
        // thread nothing above would catch it, and the process would abort.
        Ok(catch_unwind(AssertUnwindSafe(|| {
            cancel::scope(flag, || {
                // Canceled while it waited for a thread: nothing to start.
                cancel::check().map_err(Error::from)?;
                call.run(handle)
            })
        }))
        .unwrap_or_else(|panic| {
            let why = panic
                .downcast_ref::<&str>()
                .map(|s| (*s).to_string())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "a panic".to_string());
            Err(napi::Error::from_reason(format!("the call panicked: {why}")).into())
        }))
    }

    fn resolve(&mut self, env: &'task Env, output: Self::Output) -> napi::Result<Self::JsValue> {
        // An `*Async` call whose signal aborted before it settled, or whose
        // handle's `abortCalls` stopped it, rejects with the reason of the
        // first, whether the work stopped or had just ended. The reason may
        // be any value, a string as well as an error, and a `napi::Error`
        // can only carry an object; so the answer is a promise rejected with
        // it, which the call's own promise follows.
        let reason = match &self.stop {
            Some(stop) => stop.stop.reason(env, self.watch.as_ref())?,
            None => None,
        };
        if let Some(reason) = reason {
            return Ok(Either::B(
                PromiseRaw::<()>::reject(env, reason)?.to_unknown(),
            ));
        }
        // Thrown here, on the host's thread, so the rejection is the error the
        // synchronous call throws, field for field.
        Ok(match output.map_err(|e| e.throw(env))? {
            Answer::Typed(answer) => Either::A(*answer),
            Answer::Json(answer) => Either::B(answer.into_unknown(env)?),
            Answer::PointsMap(answer) => Either::B((*answer).into_unknown(env)?),
        })
    }

    fn finally(self, env: Env) -> napi::Result<()> {
        // Both, whatever the first gives back: the first error is returned.
        let stopped = match &self.stop {
            Some(stop) => stop.stop.end(&env),
            None => Ok(()),
        };
        let watched = match self.watch {
            Some(watch) => watch.end(&env),
            None => Ok(()),
        };
        stopped.and(watched)
    }
}

/// What an `*Async` method hands back: the call, started, or a promise already
/// rejected.
type Started<'env> = Either<AsyncTask<OffThread>, Unknown<'env>>;

impl Handle {
    /// [`start`] on this handle's file.
    fn start_async<'env>(
        &self,
        env: &'env Env,
        method: &str,
        args: &[Unknown<'env>],
        async_options: Option<Unknown<'env>>,
    ) -> napi::Result<Started<'env>> {
        start(env, method, args, async_options, Some(&self.calls), || {
            self.share().map(Some)
        })
    }
}

/// Start `method` with `args` as an `*Async` call (#1085), or reject.
///
///
/// `asyncOptions` is read first: a signal already aborted rejects with its
/// reason before anything else is read, and starts nothing. The arguments are
/// then read on the host's thread, as the synchronous method reads them; a
/// refusal rejects with the error it would throw. `share` gives the call its
/// own share of the file, `None` for a call that reads none; a closed handle
/// rejects with `closed`. A call made on a handle goes on its `calls`, for
/// `abortCalls` to stop.
fn start<'env>(
    env: &'env Env,
    method: &str,
    args: &[Unknown<'env>],
    async_options: Option<Unknown<'env>>,
    calls: Option<&Calls>,
    share: impl FnOnce() -> Result<Option<Handle>, RenderError>,
) -> napi::Result<Started<'env>> {
    let reject = |value: Unknown<'env>| -> napi::Result<Started<'env>> {
        Ok(Either::B(
            PromiseRaw::<()>::reject(env, value)?.to_unknown(),
        ))
    };
    // The signal first: an aborted one rejects with its reason before
    // any argument is read, as the WHATWG rules ask.
    let signal = match read_signal(async_options) {
        Ok(signal) => signal,
        Err(e) => return reject(e.into_js(env)?),
    };
    // Read inside a JavaScript `try`: a getter of the signal's that throws
    // rejects the call with the value, as the signal's own abort would
    // (#2356).
    if let Some(signal) = signal {
        let read = ReadOwn::compile(env)?.0.call((signal,).into())?;
        if read.get_element::<u32>(0)? != 0 {
            return reject(read.get_element::<Unknown>(1)?);
        }
    }
    let call = match OffThreadCall::read(env, method, args) {
        Ok(call) => call,
        Err(e) => return reject(e.into_js(env)?),
    };
    let handle = match share() {
        Ok(handle) => handle,
        Err(e) => return reject(e.into_js(env)?),
    };
    let flag = CancelFlag::new();
    let stop = CallStop::new(flag.clone());
    // The call keeps its own signal before it listens, so a listener that
    // `addEventListener` calls at once keeps the reason it reads then
    // (#2356). A failure to listen lets go of it again and leaves no
    // reference behind; a value `addEventListener` threw rejects the call.
    let watch = match signal {
        Some(signal) => {
            stop.watching(&signal)?;
            match SignalWatch::listen(env, signal, Arc::clone(&stop)) {
                Ok(Ok(watch)) => Some(watch),
                Ok(Err(thrown)) => {
                    stop.end(env)?;
                    return reject(thrown);
                }
                Err(e) => {
                    stop.end(env)?;
                    return Err(e);
                }
            }
        }
        None => None,
    };
    // On the handle's list only once nothing above can fail.
    let stop = Stop::on(stop, calls);
    Ok(Either::A(AsyncTask::new(OffThread {
        handle,
        call: Some(call),
        flag,
        watch,
        stop: Some(stop),
    })))
}

/// `undefined` for an absent optional argument, so [`OffThreadCall::read`]
/// reads it as the synchronous method does.
fn or_undefined<'env>(env: &'env Env, value: Option<Unknown<'env>>) -> napi::Result<Unknown<'env>> {
    match value {
        Some(value) => Ok(value),
        None => ().into_unknown(env),
    }
}

#[napi]
impl Handle {
    /// Run one of the extension's long calls on a libuv pool thread (#1527):
    /// `method` names it (`renderGrid`, `projectOverlay`, `projectContours`,
    /// `projectVectors`, `probePixel`, `zonalMean`, `decodeLine`,
    /// `decodeLineCombined` or `exportCsv`), and `args` are the arguments the
    /// synchronous method takes. The promise settles as that call returns or
    /// throws. An abort of `signal` stops the work at its next row or chunk;
    /// the caller rejects on the abort itself, since work that has started
    /// still settles.
    ///
    /// Internal to the extension; not the `*Async` layer #1085 reserves.
    #[napi(
        js_name = "runOffThread",
        ts_args_type = "method: string, args: unknown[], signal?: AbortSignal | null",
        ts_return_type = "Promise<unknown>"
    )]
    pub fn run_off_thread_for_js(
        &self,
        env: Env,
        method: String,
        args: Vec<Unknown<'_>>,
        signal: Option<Unknown<'_>>,
    ) -> napi::Result<AsyncTask<OffThread>> {
        let throw = |e: RenderError| e.throw(&env);
        if !RUN_OFF_THREAD.contains(&method.as_str()) {
            return Err(throw(
                Error::invalid_option(format!(
                    "`runOffThread` runs renderGrid, projectOverlay, projectContours, \
                     projectVectors, probePixel, zonalMean, decodeLine, decodeLineCombined \
                     or exportCsv, not `{method}`"
                ))
                .into(),
            ));
        }
        let call = OffThreadCall::read(&env, &method, &args).map_err(throw)?;
        let handle = Some(self.share().map_err(throw)?);
        let flag = CancelFlag::new();
        let signal = match signal {
            Some(signal) => {
                // A signal aborted already never fires `abort` again, so the
                // work is canceled before it starts, and fails as `canceled`
                // at its first check. napi is not given that signal: since
                // 3.17 it rejects the task at once with an `AbortError` of
                // its own, which has no `code`.
                let aborted: Unknown = signal.coerce_to_object()?.get_named_property("aborted")?;
                if aborted.get_type()? == ValueType::Boolean && bool::from_unknown(aborted)? {
                    flag.cancel();
                    None
                } else {
                    let signal = AbortSignal::from_unknown(signal)?;
                    let set = flag.clone();
                    signal.on_abort(move || set.cancel());
                    Some(signal)
                }
            }
            None => None,
        };
        // On the handle's list, so `abortCalls` reaches it. Its own signal
        // goes through napi's `on_abort` and never records itself as the
        // first abort, so here a later `abortCalls` gives its reason even
        // after the call's own signal aborted. Internal and no longer
        // called, so left so.
        let stop = Some(Stop::on(CallStop::new(flag.clone()), Some(&self.calls)));
        Ok(AsyncTask::with_optional_signal(
            OffThread {
                handle,
                call: Some(call),
                flag,
                watch: None,
                stop,
            },
            signal,
        ))
    }
}

#[napi]
impl Handle {
    /// Abort every `*Async` call made on this handle that has not settled
    /// (#2288). Each rejects with `reason`, as an abort of its own `signal`
    /// would, or, with no `reason`, with the `DOMException` named
    /// `"AbortError"` that `AbortController.abort()` gives; a call whose own
    /// signal aborted first rejects with that signal's reason. Work waiting
    /// for a thread never starts, and work running stops early where it
    /// checks as it goes, most of it a row, chunk or message at a time,
    /// though some decode steps, such as unpacking a complex-packed GRIB2
    /// message, run to their end first; the call rejects once the work has
    /// stopped. The handle stays
    /// open: a call made afterwards runs as usual. It works on a closed
    /// handle too, where it stops the calls made before `close()`, and with
    /// no call in flight it does nothing. If a getter of yours, such as a
    /// signal's `aborted`, throws while it runs, every call is still stopped,
    /// and then it throws the first such error, the value thrown.
    #[napi(js_name = "abortCalls", ts_args_type = "reason?: unknown")]
    pub fn abort_calls(&self, env: &Env, reason: Unknown<'_>) -> napi::Result<()> {
        // `AbortSignal.abort(reason)`: the reason as `AbortController.abort`
        // settles it, `undefined` made an `AbortError`.
        // A function, so read as one through its object.
        let class: Unknown = env.get_global()?.get_named_property("AbortSignal")?;
        let class = class.coerce_to_object()?;
        let abort: Function<'_, FnArgs<(Unknown<'_>,)>, Unknown<'_>> =
            class.get_named_property("abort")?;
        let signal = Object::from_unknown(abort.apply(class, (reason,).into())?)?;
        self.calls.abort(env, &signal)
    }
}

/// The `*Async` methods (#1085): each synchronous long call, run on a libuv
/// pool thread, with the same arguments and then `asyncOptions`.
#[napi]
impl Handle {
    /// `decode`, run on a libuv pool thread. Resolves to what `decode` returns, and
    /// rejects with what it throws; see `AsyncOptions` for `signal` (#1085).
    #[napi(
        js_name = "decodeAsync",
        ts_args_type = "index: number, options?: DecodeOptions | null, asyncOptions?: AsyncOptions | null",
        ts_return_type = "Promise<DecodedGrid>"
    )]
    pub fn decode_async<'env>(
        &self,
        env: &'env Env,
        index: Unknown<'env>,
        options: Option<Unknown<'env>>,
        async_options: Option<Unknown<'env>>,
    ) -> napi::Result<Started<'env>> {
        self.start_async(
            env,
            "decode",
            &[index, or_undefined(env, options)?],
            async_options,
        )
    }

    /// `decodeSlice`, run on a libuv pool thread. Resolves to what `decodeSlice` returns, and
    /// rejects with what it throws; see `AsyncOptions` for `signal` (#1085).
    #[napi(
        js_name = "decodeSliceAsync",
        ts_args_type = "slice: SliceRequest, options?: DecodeOptions | null, asyncOptions?: AsyncOptions | null",
        ts_return_type = "Promise<DecodedGrid>"
    )]
    pub fn decode_slice_async<'env>(
        &self,
        env: &'env Env,
        slice: Unknown<'env>,
        options: Option<Unknown<'env>>,
        async_options: Option<Unknown<'env>>,
    ) -> napi::Result<Started<'env>> {
        self.start_async(
            env,
            "decodeSlice",
            &[slice, or_undefined(env, options)?],
            async_options,
        )
    }

    /// `decodeLine`, run on a libuv pool thread. Resolves to what `decodeLine` returns, and
    /// rejects with what it throws; see `AsyncOptions` for `signal` (#1085).
    #[napi(
        js_name = "decodeLineAsync",
        ts_args_type = "line: LineRequest, options?: DecodeOptions | null, asyncOptions?: AsyncOptions | null",
        ts_return_type = "Promise<LineResult>"
    )]
    pub fn decode_line_async<'env>(
        &self,
        env: &'env Env,
        line: Unknown<'env>,
        options: Option<Unknown<'env>>,
        async_options: Option<Unknown<'env>>,
    ) -> napi::Result<Started<'env>> {
        self.start_async(
            env,
            "decodeLine",
            &[line, or_undefined(env, options)?],
            async_options,
        )
    }

    /// `decodeLineCombined`, run on a libuv pool thread. Resolves to what `decodeLineCombined` returns, and
    /// rejects with what it throws; see `AsyncOptions` for `signal` (#1085).
    #[napi(
        js_name = "decodeLineCombinedAsync",
        ts_args_type = "line: CombinedLines, options?: DecodeOptions | null, asyncOptions?: AsyncOptions | null",
        ts_return_type = "Promise<LineResult>"
    )]
    pub fn decode_line_combined_async<'env>(
        &self,
        env: &'env Env,
        line: Unknown<'env>,
        options: Option<Unknown<'env>>,
        async_options: Option<Unknown<'env>>,
    ) -> napi::Result<Started<'env>> {
        self.start_async(
            env,
            "decodeLineCombined",
            &[line, or_undefined(env, options)?],
            async_options,
        )
    }

    /// `decodeDisplay`, run on a libuv pool thread. Resolves to what `decodeDisplay` returns, and
    /// rejects with what it throws; see `AsyncOptions` for `signal` (#1085).
    #[napi(
        js_name = "decodeDisplayAsync",
        ts_args_type = "index: number, options?: DisplayDecodeOptions | null, asyncOptions?: AsyncOptions | null",
        ts_return_type = "Promise<DisplayGrid>"
    )]
    pub fn decode_display_async<'env>(
        &self,
        env: &'env Env,
        index: Unknown<'env>,
        options: Option<Unknown<'env>>,
        async_options: Option<Unknown<'env>>,
    ) -> napi::Result<Started<'env>> {
        self.start_async(
            env,
            "decodeDisplay",
            &[index, or_undefined(env, options)?],
            async_options,
        )
    }

    /// `renderGrid`, run on a libuv pool thread. Resolves to what `renderGrid` returns, and
    /// rejects with what it throws; see `AsyncOptions` for `signal` (#1085).
    #[napi(
        js_name = "renderGridAsync",
        ts_args_type = "target: GridTarget, options: RenderOptions, asyncOptions?: AsyncOptions | null",
        ts_return_type = "Promise<RenderedGrid>"
    )]
    pub fn render_grid_async<'env>(
        &self,
        env: &'env Env,
        target: Unknown<'env>,
        options: Unknown<'env>,
        async_options: Option<Unknown<'env>>,
    ) -> napi::Result<Started<'env>> {
        self.start_async(env, "renderGrid", &[target, options], async_options)
    }

    /// `renderDisplayGrid`, run on a libuv pool thread, on a copy of `field` taken when
    /// the call is made: a `close()` of `field` while it runs changes nothing. Resolves to what `renderDisplayGrid` returns, and
    /// rejects with what it throws; see `AsyncOptions` for `signal` (#1085).
    #[napi(
        js_name = "renderDisplayGridAsync",
        ts_args_type = "field: DisplayGrid, fullStats: Stats | null, options: RenderOptions, asyncOptions?: AsyncOptions | null",
        ts_return_type = "Promise<RenderedGrid>"
    )]
    pub fn render_display_grid_async<'env>(
        &self,
        env: &'env Env,
        field: Unknown<'env>,
        full_stats: Unknown<'env>,
        options: Unknown<'env>,
        async_options: Option<Unknown<'env>>,
    ) -> napi::Result<Started<'env>> {
        self.start_async(
            env,
            "renderDisplayGrid",
            &[field, full_stats, options],
            async_options,
        )
    }

    /// `projectOverlay`, run on a libuv pool thread. Resolves to what `projectOverlay` returns, and
    /// rejects with what it throws; see `AsyncOptions` for `signal` (#1085).
    #[napi(
        js_name = "projectOverlayAsync",
        ts_args_type = "target: GridTarget, options: RenderOptions, lines: Polylines, asyncOptions?: AsyncOptions | null",
        ts_return_type = "Promise<ProjectedOverlay>"
    )]
    pub fn project_overlay_async<'env>(
        &self,
        env: &'env Env,
        target: Unknown<'env>,
        options: Unknown<'env>,
        lines: Unknown<'env>,
        async_options: Option<Unknown<'env>>,
    ) -> napi::Result<Started<'env>> {
        self.start_async(
            env,
            "projectOverlay",
            &[target, options, lines],
            async_options,
        )
    }

    /// `projectContours`, run on a libuv pool thread. Resolves to what `projectContours` returns, and
    /// rejects with what it throws; see `AsyncOptions` for `signal` (#1085).
    #[napi(
        js_name = "projectContoursAsync",
        ts_args_type = "target: GridTarget, options: RenderOptions, spacing?: ContourSpacing | undefined | null, asyncOptions?: AsyncOptions | null",
        ts_return_type = "Promise<ProjectedOverlay>"
    )]
    pub fn project_contours_async<'env>(
        &self,
        env: &'env Env,
        target: Unknown<'env>,
        options: Unknown<'env>,
        spacing: Option<Unknown<'env>>,
        async_options: Option<Unknown<'env>>,
    ) -> napi::Result<Started<'env>> {
        self.start_async(
            env,
            "projectContours",
            &[target, options, or_undefined(env, spacing)?],
            async_options,
        )
    }

    /// `projectVectors`, run on a libuv pool thread. Resolves to what `projectVectors` returns, and
    /// rejects with what it throws; see `AsyncOptions` for `signal` (#1085).
    #[napi(
        js_name = "projectVectorsAsync",
        ts_args_type = "pair: VectorPair, options: RenderOptions, asyncOptions?: AsyncOptions | null",
        ts_return_type = "Promise<ProjectedVectors>"
    )]
    pub fn project_vectors_async<'env>(
        &self,
        env: &'env Env,
        pair: Unknown<'env>,
        options: Unknown<'env>,
        async_options: Option<Unknown<'env>>,
    ) -> napi::Result<Started<'env>> {
        self.start_async(env, "projectVectors", &[pair, options], async_options)
    }

    /// `probePixel`, run on a libuv pool thread. Resolves to what `probePixel` returns, and
    /// rejects with what it throws; see `AsyncOptions` for `signal` (#1085).
    #[napi(
        js_name = "probePixelAsync",
        ts_args_type = "target: GridTarget, options: RenderOptions, px: number, py: number, asyncOptions?: AsyncOptions | null",
        ts_return_type = "Promise<ProbeResult | null>"
    )]
    pub fn probe_pixel_async<'env>(
        &self,
        env: &'env Env,
        target: Unknown<'env>,
        options: Unknown<'env>,
        px: Unknown<'env>,
        py: Unknown<'env>,
        async_options: Option<Unknown<'env>>,
    ) -> napi::Result<Started<'env>> {
        self.start_async(env, "probePixel", &[target, options, px, py], async_options)
    }

    /// `zonalMean`, run on a libuv pool thread. Resolves to what `zonalMean` returns, and
    /// rejects with what it throws; see `AsyncOptions` for `signal` (#1085).
    #[napi(
        js_name = "zonalMeanAsync",
        ts_args_type = "target: GridTarget, asyncOptions?: AsyncOptions | null",
        ts_return_type = "Promise<LineResult>"
    )]
    pub fn zonal_mean_async<'env>(
        &self,
        env: &'env Env,
        target: Unknown<'env>,
        async_options: Option<Unknown<'env>>,
    ) -> napi::Result<Started<'env>> {
        self.start_async(env, "zonalMean", &[target], async_options)
    }

    /// `exportCsv`, run on a libuv pool thread. Resolves to what `exportCsv` returns, and
    /// rejects with what it throws; see `AsyncOptions` for `signal` (#1085).
    #[napi(
        js_name = "exportCsvAsync",
        ts_args_type = "field: GridField, format: \"matrix\" | \"long\", asyncOptions?: AsyncOptions | null",
        ts_return_type = "Promise<Uint8Array>"
    )]
    pub fn export_csv_async<'env>(
        &self,
        env: &'env Env,
        field: Unknown<'env>,
        format: Unknown<'env>,
        async_options: Option<Unknown<'env>>,
    ) -> napi::Result<Started<'env>> {
        self.start_async(env, "exportCsv", &[field, format], async_options)
    }

    /// `reportMessages`, run on a libuv pool thread. Resolves to what
    /// `reportMessages` returns, and rejects with what it throws; see
    /// `AsyncOptions` for `signal` (#1085).
    #[napi(
        js_name = "reportMessagesAsync",
        ts_args_type = "asyncOptions?: AsyncOptions | null",
        ts_return_type = "Promise<ReportMessage[]>"
    )]
    pub fn report_messages_async<'env>(
        &self,
        env: &'env Env,
        async_options: Option<Unknown<'env>>,
    ) -> napi::Result<Started<'env>> {
        self.start_async(env, "reportMessages", &[], async_options)
    }

    /// `report`, run on a libuv pool thread. Resolves to what `report`
    /// returns, and rejects with what it throws; see `AsyncOptions` for
    /// `signal` (#1085).
    #[napi(
        js_name = "reportAsync",
        ts_args_type = "message: number, subset: number, asyncOptions?: AsyncOptions | null",
        ts_return_type = "Promise<Report>"
    )]
    pub fn report_async<'env>(
        &self,
        env: &'env Env,
        message: Unknown<'env>,
        subset: Unknown<'env>,
        async_options: Option<Unknown<'env>>,
    ) -> napi::Result<Started<'env>> {
        self.start_async(env, "report", &[message, subset], async_options)
    }

    /// `reportElements`, run on a libuv pool thread: every message of a
    /// large file is read, so this is the one to call off the host's thread.
    /// Resolves to what `reportElements` returns, and rejects with what it
    /// throws; an abort stops it at its next message. See `AsyncOptions`
    /// (#1085).
    #[napi(
        js_name = "reportElementsAsync",
        ts_args_type = "asyncOptions?: AsyncOptions | null",
        ts_return_type = "Promise<ReportElements>"
    )]
    pub fn report_elements_async<'env>(
        &self,
        env: &'env Env,
        async_options: Option<Unknown<'env>>,
    ) -> napi::Result<Started<'env>> {
        self.start_async(env, "reportElements", &[], async_options)
    }

    /// `featureTypes`, run on a libuv pool thread. Resolves to what
    /// `featureTypes` returns, and rejects with what it throws; see
    /// `AsyncOptions` for `signal` (#1085).
    #[napi(
        js_name = "featureTypesAsync",
        ts_args_type = "asyncOptions?: AsyncOptions | null",
        ts_return_type = "Promise<FeatureType[]>"
    )]
    pub fn feature_types_async<'env>(
        &self,
        env: &'env Env,
        async_options: Option<Unknown<'env>>,
    ) -> napi::Result<Started<'env>> {
        self.start_async(env, "featureTypes", &[], async_options)
    }

    /// `points`, run on a libuv pool thread. Resolves to what `points`
    /// returns, and rejects with what it throws; an abort stops it at its
    /// next message. See `AsyncOptions` (#1085).
    #[napi(
        js_name = "pointsAsync",
        ts_args_type = "request: PointsRequest, asyncOptions?: AsyncOptions | null",
        ts_return_type = "Promise<PointFeatures>"
    )]
    pub fn points_async<'env>(
        &self,
        env: &'env Env,
        request: Unknown<'env>,
        async_options: Option<Unknown<'env>>,
    ) -> napi::Result<Started<'env>> {
        self.start_async(env, "points", &[request], async_options)
    }
}

/// `pointsMap`, run on a libuv pool thread (#1085). The points are copied
/// when it is called. Resolves to what `pointsMap` returns, and rejects with
/// what it throws; see `AsyncOptions` for `signal`.
#[napi(
    js_name = "pointsMapAsync",
    ts_args_type = "points: MapPoints, options: RenderOptions, asyncOptions?: AsyncOptions | null",
    ts_return_type = "Promise<PointsMap>"
)]
pub fn points_map_async<'env>(
    env: &'env Env,
    points: Unknown<'env>,
    options: Unknown<'env>,
    async_options: Option<Unknown<'env>>,
) -> napi::Result<Started<'env>> {
    start(
        env,
        "pointsMap",
        &[points, options],
        async_options,
        None,
        || Ok(None),
    )
}

/// `projectPointsOverlay`, run on a libuv pool thread (#1085). The points
/// and lines are copied when it is called. Resolves to what
/// `projectPointsOverlay` returns, and rejects with what it throws; see
/// `AsyncOptions` for `signal`.
#[napi(
    js_name = "projectPointsOverlayAsync",
    ts_args_type = "points: MapPoints, options: RenderOptions, lines: Polylines, asyncOptions?: AsyncOptions | null",
    ts_return_type = "Promise<ProjectedOverlay>"
)]
pub fn project_points_overlay_async<'env>(
    env: &'env Env,
    points: Unknown<'env>,
    options: Unknown<'env>,
    lines: Unknown<'env>,
    async_options: Option<Unknown<'env>>,
) -> napi::Result<Started<'env>> {
    start(
        env,
        "projectPointsOverlay",
        &[points, options, lines],
        async_options,
        None,
        || Ok(None),
    )
}

/// `validateGrib2`, run on a libuv pool thread (#2267). The bytes are copied
/// when it is called. Resolves to what `validateGrib2` returns, and rejects
/// with what it throws; an abort stops the validation between one field and
/// the next, or inside a decode. As with `validateGrib2`, a
/// `fieldglass.grib2.validation-budget` finding means the validation is
/// incomplete. See `AsyncOptions` for `signal`.
#[napi(
    js_name = "validateGrib2Async",
    ts_args_type = "bytes: Uint8Array, asyncOptions?: AsyncOptions | null",
    ts_return_type = "Promise<Finding[]>"
)]
pub fn validate_grib2_async<'env>(
    env: &'env Env,
    bytes: Unknown<'env>,
    async_options: Option<Unknown<'env>>,
) -> napi::Result<Started<'env>> {
    start(env, "validateGrib2", &[bytes], async_options, None, || {
        Ok(None)
    })
}

/// Run a call as the pool thread would, for a test: read nothing from
/// JavaScript, and give back what `compute` hands to `resolve`.
#[cfg(test)]
pub(crate) fn run_for_test(
    handle: &Handle,
    method: &str,
    target: serde_json::Value,
    options: RenderOptions,
    flag: &CancelFlag,
) -> Result<OffThreadResult, RenderError> {
    let call = match method {
        "renderGrid" => OffThreadCall::RenderGrid {
            target,
            options,
            file_b: None,
        },
        "zonalMean" => OffThreadCall::ZonalMean {
            target,
            file_b: None,
        },
        other => panic!("no test call for {other}"),
    };
    let mut task = OffThread {
        handle: Some(handle.share()?),
        call: Some(call),
        flag: flag.clone(),
        watch: None,
        stop: None,
    };
    match task.compute().expect("compute never fails itself")? {
        Answer::Typed(answer) => Ok(*answer),
        _ => panic!("a test call answers a typed result"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A call is on its handle's list from when it is made until its task is
    /// dropped, whether or not `finally` ran, so `abortCalls` reaches the
    /// calls in flight and no settled one (#2288). A share of the handle for
    /// a call starts with an empty list.
    #[test]
    fn a_call_is_on_its_handles_list_until_its_task_is_dropped() {
        let handle = gfs();
        let flag = CancelFlag::new();
        let first = Stop::on(CallStop::new(flag.clone()), Some(&handle.calls));
        let second = Stop::on(CallStop::new(CancelFlag::new()), Some(&handle.calls));
        let module = Stop::on(CallStop::new(CancelFlag::new()), None);
        assert_eq!(handle.calls.lock().len(), 2);
        assert!(handle.share().unwrap().calls.lock().is_empty());
        drop(first);
        let left = handle.calls.lock();
        assert_eq!(left.len(), 1);
        assert!(Arc::ptr_eq(&left[0], &second.stop));
        drop(left);
        drop((second, module));
        assert!(handle.calls.lock().is_empty());
        // A call's own signal stops it as before.
        let stop = CallStop::new(flag.clone());
        stop.by_signal();
        assert!(flag.is_canceled());
    }

    fn gfs() -> Handle {
        let bytes =
            std::fs::read("../fieldglass-grib2/tests/fixtures/gfs_c255_latlon.grib2").unwrap();
        Handle::from_vec(bytes).unwrap()
    }

    fn equirect() -> RenderOptions {
        crate::netcdf_slice_tests::opts("equirectangular")
    }

    fn code(e: &RenderError) -> Option<&'static str> {
        match e {
            RenderError::Api(e) => Some(e.code()),
            RenderError::Napi(_) => None,
        }
    }

    #[test]
    fn a_task_answers_as_the_twin_does() {
        let handle = gfs();
        let direct = handle
            .render_grid(serde_json::json!(0), equirect())
            .unwrap();
        let Either8::A(off) = run_for_test(
            &handle,
            "renderGrid",
            serde_json::json!(0),
            equirect(),
            &CancelFlag::new(),
        )
        .unwrap() else {
            panic!("a grid");
        };
        assert_eq!(off.rgba.to_vec(), direct.rgba.to_vec());
        assert_eq!((off.width, off.height), (direct.width, direct.height));
    }

    #[test]
    fn a_set_flag_fails_the_task_as_canceled_and_harms_nothing() {
        let handle = gfs();
        let flag = CancelFlag::new();
        flag.cancel();
        let e = run_for_test(
            &handle,
            "renderGrid",
            serde_json::json!(0),
            equirect(),
            &flag,
        )
        .err()
        .expect("canceled");
        assert_eq!(code(&e), Some("canceled"));
        // The handle draws as before, and the kept plan is a whole one.
        handle
            .render_grid(serde_json::json!(0), equirect())
            .unwrap();
    }

    /// `validateGrib2Async`'s task (#2267): it answers what `validateGrib2`
    /// does, and runs under the flag an abort sets.
    #[test]
    fn a_validation_task_answers_as_the_twin_does_and_stops_when_canceled() {
        let bytes = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../fieldglass-grib2/tests/validator_fixtures/point_count.grib2"
        ))
        .expect("fixture")
        .repeat(3);
        let run = |flag: &CancelFlag| {
            let mut task = OffThread {
                handle: None,
                call: Some(OffThreadCall::ValidateGrib2 {
                    bytes: bytes.clone(),
                }),
                flag: flag.clone(),
                watch: None,
                stop: None,
            };
            task.compute().expect("compute never fails itself")
        };
        let Answer::Json(found) = run(&CancelFlag::new()).expect("findings") else {
            panic!("findings answer as JSON");
        };
        assert_eq!(
            found,
            crate::validate_grib2(bytes.clone()).expect("findings")
        );
        // Where between the fields a validation stops is the umbrella's
        // `tests/cancel.rs`; here, that the task runs under its flag.
        let flag = CancelFlag::new();
        flag.cancel();
        let e = run(&flag).expect_err("canceled");
        assert_eq!(code(&e), Some("canceled"));
    }

    #[test]
    fn a_refusal_keeps_its_code() {
        let handle = gfs();
        let e = run_for_test(
            &handle,
            "renderGrid",
            serde_json::json!(99),
            equirect(),
            &CancelFlag::new(),
        )
        .err()
        .expect("no message 99");
        let direct = handle
            .render_grid(serde_json::json!(99), equirect())
            .expect_err("no message 99");
        assert_eq!(code(&e), code(&direct));
    }

    /// A close while the call runs frees nothing under it: the task holds
    /// its own share of the container.
    #[test]
    fn a_task_outlives_a_close() {
        let handle = gfs();
        let mut task = OffThread {
            handle: Some(handle.share().unwrap()),
            call: Some(OffThreadCall::ZonalMean {
                target: serde_json::json!(0),
                file_b: None,
            }),
            flag: CancelFlag::new(),
            watch: None,
            stop: None,
        };
        handle.close();
        assert!(task.compute().unwrap().is_ok());
    }

    /// A panic in the work rejects its own call. The memo it left poisoned
    /// is emptied and serves the next call, rather than panicking it.
    #[test]
    fn a_panic_rejects_its_call_and_the_next_call_works() {
        let handle = gfs();
        let before = handle
            .render_grid(serde_json::json!(0), equirect())
            .unwrap();
        assert_eq!(handle.grib_decodes_made(), 1);
        let mut task = OffThread {
            handle: Some(handle.share().unwrap()),
            call: Some(OffThreadCall::PanicHoldingMemo),
            flag: CancelFlag::new(),
            watch: None,
            stop: None,
        };
        let e = task
            .compute()
            .expect("compute never fails itself")
            .expect_err("the panic");
        assert_eq!(code(&e), None);
        assert!(e.to_string().contains("the call panicked"), "{e}");

        let after = handle
            .render_grid(serde_json::json!(0), equirect())
            .expect("draws after the panic");
        assert_eq!(after.rgba.to_vec(), before.rgba.to_vec());
        // Decoded again: the poisoned memo was emptied, not trusted.
        assert_eq!(handle.grib_decodes_made(), 2);
        assert_eq!(handle.memo_len(), 1);
    }

    #[test]
    fn a_task_is_send() {
        fn send<T: Send>() {}
        send::<OffThread>();
    }
}
