//! The `*Async` methods (#1085): each long call as a promise, with
//! `{ signal }` to cancel it.
//!
//! What a twin promises is the contract on `AsyncOptions`, the same one the
//! Node addon's twins keep: what is read when, which refusals reject, and
//! what an abort does. It promises nothing a host that ran the work in a
//! Worker could not keep. In particular it does not say when the promise
//! settles, or that work already started runs to its end.
//!
//! How this host keeps it. A decode here is CPU-bound and runs on the page's
//! one thread, so a promise makes nothing faster, and a decode that has
//! started cannot be interrupted: nothing else runs until it ends, so no
//! abort can land while it runs. What a twin adds is a place between the
//! call and the work where an abort can land. Today it waits one turn of the
//! event loop (a `setTimeout(0)`), so a page that queues several calls can
//! still cancel the ones that have not started, from a click or a Worker
//! message.
//!
//! A twin is an ordinary method that returns a promise, so everything it reads
//! is read before it returns, in this order. First the parameters wasm-bindgen
//! converts itself, before any of the twin's own code runs: the handle it is
//! called on, a field handle, a message index. A handle or field already
//! freed, or not one, throws there, synchronously, with wasm-bindgen's own
//! error, whatever the signal, and so does an index it cannot convert to a
//! number (a BigInt, a Symbol): the contract lets these throw rather than
//! reject. Then `asyncOptions`, and a `signal` already aborted rejects with
//! `signal.reason` before anything else is read. Then `levels` and the option
//! and request objects, read by the twin's own code as the synchronous method
//! reads them (#2276); a refusal rejects, and an exception from the caller's
//! own getter or proxy is thrown, with every borrow released ([`guarded`],
//! #2280). A change to one of those objects after the call is not seen. The
//! synchronous bytes-in path stays the main one (ADR-0005).
//!
//! The call keeps its own reference to the handle, and to each field it is
//! handed, until it settles. `close()` meanwhile empties them for every
//! holder, so the call rejects with `closed`. `free()` and
//! `[Symbol.dispose]` meanwhile let go of the caller's reference only: the
//! call settles with its answer, and the memory goes when it does.

use js_sys::futures::{JsFuture, future_to_promise};
use js_sys::{Function, Object, Promise, Reflect};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

use fieldglass::{
    ContourOptions, DecodeOptions, DisplayDecodeOptions, PaletteOptions, WarpOptions,
};

use crate::{
    Handle, ReadError, WasmDisplayField, WasmField, array_args, full_stats_from_js, guarded,
    read_orientation, read_vector_pair, request, strict_options, throw, to_js,
};

/// The interface `asyncOptions` is declared as.
#[wasm_bindgen(typescript_custom_section)]
const ASYNC_OPTIONS: &str = r#"
/**
 * The last argument of every `*Async` method (#1085). A call resolves to what
 * the synchronous method returns, and rejects with what it throws. It reads
 * its arguments when it is called: a change to an options or request object
 * afterwards is not seen. A refusal of an argument rejects rather than throws,
 * with one exception in this package, below. An exception your own getter or
 * proxy throws while the arguments are read may be thrown rather than turned
 * into a rejection. The contract covers a method's arguments, not the object
 * it is called on: a method called on something that is not a handle throws.
 * `signal` follows the WHATWG rules for a promise-returning API. A signal
 * already aborted rejects at once with `signal.reason`, before any other
 * argument is refused, and nothing runs. An abort after the call returns, and
 * before it settles, rejects it with `signal.reason`: work that has not
 * started never runs, and work that has started may stop early. When the
 * promise settles is up to the host. An abort after it settles changes
 * nothing. Any other key, or a `signal` that is not an `AbortSignal`, rejects
 * with `code: "invalid_option"`.
 *
 * The exception: a value wasm-bindgen converts itself, before the method's
 * own code runs, may throw rather than reject, whatever the signal. Those are
 * the handle a method is called on and a field handle passed to it, when
 * freed or not one of this package's objects; a number argument, such as an
 * index, message or subset, that can't be converted to a number, such as a
 * BigInt or a Symbol. Today, where the synchronous method throws for such a
 * value, its twin throws the same error, synchronously. `levels` is not one of
 * these: the method reads it after `asyncOptions`, and a `levels` it can't
 * read is a refusal, which rejects.
 *
 * In this package, `close()` on the handle, or on a field the call was
 * handed, before the work starts rejects the call with `code: "closed"`.
 * `free()` meanwhile lets go of your reference only, and the call settles
 * with its answer.
 *
 * Not part of the contract, and free to change: today the work runs on the
 * page's thread a turn of the event loop after the call, so a call that has
 * started runs to its end and no abort can land while it runs.
 */
export interface AsyncOptions {
  signal?: AbortSignal;
}
"#;

/// An `*Async` call's `signal`, or none.
pub(crate) struct Signal(Option<JsValue>);

impl Signal {
    /// Read `asyncOptions`: `{ signal }`, where `signal` is an `AbortSignal`,
    /// `undefined` or `null`, or the whole object left out. Any other key, or
    /// a `signal` that is not one, throws `invalid_option`, as the other
    /// option objects refuse a key they do not take (#1075). An exception
    /// from a getter or proxy of the caller's is [`ReadError::Thrown`].
    pub(crate) fn read(options: JsValue) -> Result<Self, ReadError> {
        if options.is_undefined() || options.is_null() {
            return Ok(Self(None));
        }
        guarded(move || Self::read_object(&options))
    }

    fn read_object(options: &JsValue) -> Result<Self, JsValue> {
        // A getter or proxy of the caller's that throws: rethrown, for
        // `guarded` to hand back as thrown.
        let get = |target: &JsValue, key: &str| {
            Reflect::get(target, &key.into()).unwrap_or_else(|e| wasm_bindgen::throw_val(e))
        };
        if !options.is_object() {
            return Err(throw(fieldglass::Error::invalid_option(
                "`asyncOptions` is not an object",
            )));
        }
        for key in Object::keys(options.unchecked_ref::<Object>()).iter() {
            let key = key.as_string().unwrap_or_default();
            if key != "signal" {
                return Err(throw(fieldglass::Error::unknown_option(&key, &["signal"])));
            }
        }
        let signal = get(options, "signal");
        if signal.is_undefined() || signal.is_null() {
            return Ok(Self(None));
        }
        let is_function = |name: &str| get(&signal, name).is_function();
        let aborted = signal.is_object().then(|| get(&signal, "aborted"));
        if !aborted.is_some_and(|a| a.as_bool().is_some())
            || !is_function("addEventListener")
            || !is_function("removeEventListener")
        {
            return Err(throw(fieldglass::Error::invalid_option(
                "`asyncOptions.signal` is not an AbortSignal",
            )));
        }
        Ok(Self(Some(signal)))
    }

    /// This signal, or its `reason` when it is already aborted: asked first,
    /// so an aborted signal rejects before any argument is read.
    pub(crate) fn unless_aborted(self) -> Result<Self, JsValue> {
        match &self.0 {
            Some(signal) if aborted(signal) => Err(reason(signal)),
            _ => Ok(self),
        }
    }

    /// Wait one turn of the event loop, for an abort to land. Fails with
    /// `signal.reason` at once when the signal is already aborted, and as
    /// soon as it aborts while this waits; the listener is removed after.
    pub(crate) async fn turn(&self) -> Result<(), JsValue> {
        if let Some(signal) = &self.0
            && aborted(signal)
        {
            return Err(reason(signal));
        }
        let global = js_sys::global();
        let set_timeout: Function = Reflect::get(&global, &"setTimeout".into())?.dyn_into()?;
        let mut listener: Option<Closure<dyn FnMut()>> = None;
        let mut scheduled = Ok(JsValue::UNDEFINED);
        let promise = Promise::new(&mut |resolve, reject| {
            scheduled = set_timeout.call2(&global, &resolve, &JsValue::from(0));
            if let Some(signal) = &self.0 {
                let signal_in = signal.clone();
                let on_abort = Closure::<dyn FnMut()>::new(move || {
                    // A promise settles once: a reject after the timer's
                    // resolve does nothing.
                    let _ = reject.call1(&JsValue::UNDEFINED, &reason(&signal_in));
                });
                let _ = listen(signal, "addEventListener", &on_abort);
                listener = Some(on_abort);
            }
        });
        scheduled?;
        let turned = JsFuture::from(promise).await;
        if let (Some(signal), Some(on_abort)) = (&self.0, &listener) {
            let _ = listen(signal, "removeEventListener", on_abort);
        }
        // Dropped only once it is off the signal.
        drop(listener);
        turned.map(|_| ())
    }
}

/// `signal.aborted`.
fn aborted(signal: &JsValue) -> bool {
    Reflect::get(signal, &"aborted".into()).is_ok_and(|a| a.as_bool() == Some(true))
}

/// `signal.reason`.
fn reason(signal: &JsValue) -> JsValue {
    Reflect::get(signal, &"reason".into()).unwrap_or(JsValue::UNDEFINED)
}

/// `signal[method]("abort", on_abort)`.
fn listen(
    signal: &JsValue,
    method: &str,
    on_abort: &Closure<dyn FnMut()>,
) -> Result<JsValue, JsValue> {
    let method: Function = Reflect::get(signal, &method.into())?.dyn_into()?;
    method.call2(signal, &"abort".into(), on_abort.as_ref())
}

/// Start an `*Async` call: `read` reads `asyncOptions` and the arguments now
/// and hands back the signal and the work, which runs a turn of the event loop
/// later unless the signal aborts first. A refusal from `read` rejects; an
/// exception the caller's own getter or proxy threw while `read` ran is
/// thrown, as the method's `Err` (#2280).
pub(crate) fn later<W>(
    read: impl FnOnce() -> Result<(Signal, W), ReadError>,
) -> Result<Promise, JsValue>
where
    W: FnOnce() -> Result<JsValue, JsValue> + 'static,
{
    match read() {
        Err(ReadError::Thrown(e)) => Err(e),
        Err(ReadError::Refused(e)) => Ok(Promise::reject(&e)),
        Ok((signal, work)) => Ok(future_to_promise(async move {
            signal.turn().await?;
            work()
        })),
    }
}

/// The `*Async` twins (#1085), one beside each long call: the same arguments,
/// then `asyncOptions`. Each reads `asyncOptions.signal` and its arguments
/// when it is called, waits a turn of the event loop under the signal, and
/// runs the call on its own reference to the handle.
#[wasm_bindgen]
impl Handle {
    /// `decode` as a promise; see `AsyncOptions`.
    #[wasm_bindgen(js_name = decodeAsync, unchecked_return_type = "Promise<FieldHandle>")]
    pub fn decode_async(
        &self,
        index: u32,
        #[wasm_bindgen(unchecked_optional_param_type = "DecodeOptions | null")] options: JsValue,
        #[wasm_bindgen(
            js_name = "asyncOptions",
            unchecked_optional_param_type = "AsyncOptions | null"
        )]
        async_options: JsValue,
    ) -> Result<Promise, JsValue> {
        let handle = self.share();
        later(|| {
            let signal = Signal::read(async_options)?.unless_aborted()?;
            let options: DecodeOptions = strict_options(options)?;
            Ok((signal, move || {
                handle.decode_with(index, &options).map(JsValue::from)
            }))
        })
    }

    /// `decodeSlice` as a promise; see `AsyncOptions`.
    #[wasm_bindgen(js_name = decodeSliceAsync, unchecked_return_type = "Promise<FieldHandle>")]
    pub fn decode_slice_async(
        &self,
        #[wasm_bindgen(unchecked_param_type = "SliceRequest")] slice: JsValue,
        #[wasm_bindgen(unchecked_optional_param_type = "DecodeOptions | null")] options: JsValue,
        #[wasm_bindgen(
            js_name = "asyncOptions",
            unchecked_optional_param_type = "AsyncOptions | null"
        )]
        async_options: JsValue,
    ) -> Result<Promise, JsValue> {
        let handle = self.share();
        later(|| {
            let signal = Signal::read(async_options)?.unless_aborted()?;
            let slice = request(slice, "slice")?;
            let options: DecodeOptions = strict_options(options)?;
            Ok((signal, move || {
                handle
                    .decode_slice_with(&slice, &options)
                    .map(JsValue::from)
            }))
        })
    }

    /// `decodeLine` as a promise; see `AsyncOptions`.
    #[wasm_bindgen(js_name = decodeLineAsync, unchecked_return_type = "Promise<Line>")]
    pub fn decode_line_async(
        &self,
        #[wasm_bindgen(unchecked_param_type = "LineRequest")] line: JsValue,
        #[wasm_bindgen(unchecked_optional_param_type = "DecodeOptions | null")] options: JsValue,
        #[wasm_bindgen(
            js_name = "asyncOptions",
            unchecked_optional_param_type = "AsyncOptions | null"
        )]
        async_options: JsValue,
    ) -> Result<Promise, JsValue> {
        let handle = self.share();
        later(|| {
            let signal = Signal::read(async_options)?.unless_aborted()?;
            let line = request(line, "line")?;
            let options: DecodeOptions = strict_options(options)?;
            Ok((signal, move || handle.decode_line_with(&line, &options)))
        })
    }

    /// `decodeDisplay` as a promise; see `AsyncOptions`.
    #[wasm_bindgen(
        js_name = decodeDisplayAsync,
        unchecked_return_type = "Promise<DisplayFieldHandle>"
    )]
    pub fn decode_display_async(
        &self,
        index: u32,
        #[wasm_bindgen(unchecked_optional_param_type = "DisplayDecodeOptions | null")]
        options: JsValue,
        #[wasm_bindgen(
            js_name = "asyncOptions",
            unchecked_optional_param_type = "AsyncOptions | null"
        )]
        async_options: JsValue,
    ) -> Result<Promise, JsValue> {
        let handle = self.share();
        later(|| {
            let signal = Signal::read(async_options)?.unless_aborted()?;
            let options: DisplayDecodeOptions = strict_options(options)?;
            Ok((signal, move || {
                handle
                    .decode_display_with(index, &options)
                    .map(JsValue::from)
            }))
        })
    }

    /// `warp` as a promise; see `AsyncOptions`.
    #[wasm_bindgen(js_name = warpAsync, unchecked_return_type = "Promise<{ values: Float32Array; mask: Uint8Array; width: number; height: number; bounds: [number, number, number, number] }>")]
    pub fn warp_async(
        &self,
        field: &WasmField,
        #[wasm_bindgen(unchecked_optional_param_type = "WarpOptions | null")] options: JsValue,
        #[wasm_bindgen(
            js_name = "asyncOptions",
            unchecked_optional_param_type = "AsyncOptions | null"
        )]
        async_options: JsValue,
    ) -> Result<Promise, JsValue> {
        let (handle, field) = (self.share(), field.share());
        later(|| {
            let signal = Signal::read(async_options)?.unless_aborted()?;
            let options: WarpOptions = strict_options(options)?;
            Ok((signal, move || handle.warp_with(&field, &options)))
        })
    }

    /// `warpDisplay` as a promise; see `AsyncOptions`.
    #[wasm_bindgen(js_name = warpDisplayAsync, unchecked_return_type = "Promise<{ values: Float32Array; mask: Uint8Array; width: number; height: number; bounds: [number, number, number, number] }>")]
    pub fn warp_display_async(
        &self,
        field: &WasmDisplayField,
        #[wasm_bindgen(unchecked_optional_param_type = "WarpOptions | null")] options: JsValue,
        #[wasm_bindgen(
            js_name = "asyncOptions",
            unchecked_optional_param_type = "AsyncOptions | null"
        )]
        async_options: JsValue,
    ) -> Result<Promise, JsValue> {
        let (handle, field) = (self.share(), field.share());
        later(|| {
            let signal = Signal::read(async_options)?.unless_aborted()?;
            let options: WarpOptions = strict_options(options)?;
            Ok((signal, move || handle.warp_display_with(&field, &options)))
        })
    }

    /// `render` as a promise; see `AsyncOptions`.
    #[wasm_bindgen(js_name = renderAsync, unchecked_return_type = "Promise<RenderedRaster>")]
    pub fn render_async(
        &self,
        field: &WasmField,
        #[wasm_bindgen(unchecked_param_type = "PaletteOptions | null | undefined")]
        options: JsValue,
        #[wasm_bindgen(unchecked_param_type = "Orientation | null | undefined")]
        orientation: JsValue,
        #[wasm_bindgen(
            js_name = "asyncOptions",
            unchecked_optional_param_type = "AsyncOptions | null"
        )]
        async_options: JsValue,
    ) -> Result<Promise, JsValue> {
        let (handle, field) = (self.share(), field.share());
        later(|| {
            let signal = Signal::read(async_options)?.unless_aborted()?;
            let options: PaletteOptions = strict_options(options)?;
            let orientation = read_orientation(&orientation)?;
            Ok((signal, move || {
                handle.render_with(&field, &options, orientation)
            }))
        })
    }

    /// `renderDisplay` as a promise; see `AsyncOptions`.
    #[wasm_bindgen(js_name = renderDisplayAsync, unchecked_return_type = "Promise<RenderedRaster>")]
    pub fn render_display_async(
        &self,
        field: &WasmDisplayField,
        #[wasm_bindgen(js_name = "fullStats", unchecked_param_type = "Stats | null")]
        full_stats: JsValue,
        #[wasm_bindgen(unchecked_param_type = "PaletteOptions | null | undefined")]
        options: JsValue,
        #[wasm_bindgen(unchecked_param_type = "Orientation | null | undefined")]
        orientation: JsValue,
        #[wasm_bindgen(
            js_name = "asyncOptions",
            unchecked_optional_param_type = "AsyncOptions | null"
        )]
        async_options: JsValue,
    ) -> Result<Promise, JsValue> {
        let (handle, field) = (self.share(), field.share());
        later(|| {
            let signal = Signal::read(async_options)?.unless_aborted()?;
            let full = full_stats_from_js(full_stats)?;
            let options: PaletteOptions = strict_options(options)?;
            let orientation = read_orientation(&orientation)?;
            Ok((signal, move || {
                handle.render_display_with(&field, full.as_ref(), &options, orientation)
            }))
        })
    }

    /// `contours` as a promise; see `AsyncOptions`. `levels` is copied when it is
    /// called.
    #[wasm_bindgen(js_name = contoursAsync, unchecked_return_type = "Promise<Isoline[]>")]
    pub fn contours_async(
        &self,
        field: &WasmField,
        #[wasm_bindgen(unchecked_param_type = "Float64Array")] levels: JsValue,
        #[wasm_bindgen(unchecked_optional_param_type = "ContourOptions | null")] options: JsValue,
        #[wasm_bindgen(
            js_name = "asyncOptions",
            unchecked_optional_param_type = "AsyncOptions | null"
        )]
        async_options: JsValue,
    ) -> Result<Promise, JsValue> {
        let (handle, field) = (self.share(), field.share());
        later(|| {
            let signal = Signal::read(async_options)?.unless_aborted()?;
            let levels = array_args::levels(&levels)?;
            let options: ContourOptions = strict_options(options)?;
            Ok((signal, move || {
                handle.contours_with(&field, &levels, &options)
            }))
        })
    }

    /// `vectorsLonLat` as a promise; see `AsyncOptions`. `pair` is read when
    /// it is called.
    #[wasm_bindgen(js_name = vectorsLonLatAsync, unchecked_return_type = "Promise<LonLatVectors>")]
    pub fn vectors_lon_lat_async(
        &self,
        #[wasm_bindgen(unchecked_param_type = "VectorPair")] pair: JsValue,
        #[wasm_bindgen(
            js_name = "asyncOptions",
            unchecked_optional_param_type = "AsyncOptions | null"
        )]
        async_options: JsValue,
    ) -> Result<Promise, JsValue> {
        let handle = self.share();
        later(|| {
            let signal = Signal::read(async_options)?.unless_aborted()?;
            let pair = read_vector_pair(pair)?;
            Ok((signal, move || handle.vectors_lon_lat_with(&pair)))
        })
    }

    /// `contoursLonLat` as a promise; see `AsyncOptions`. `levels` is copied
    /// when it is called.
    #[wasm_bindgen(js_name = contoursLonLatAsync, unchecked_return_type = "Promise<LonLatIsoline[]>")]
    pub fn contours_lon_lat_async(
        &self,
        field: &WasmField,
        #[wasm_bindgen(unchecked_param_type = "Float64Array")] levels: JsValue,
        #[wasm_bindgen(unchecked_optional_param_type = "ContourOptions | null")] options: JsValue,
        #[wasm_bindgen(
            js_name = "asyncOptions",
            unchecked_optional_param_type = "AsyncOptions | null"
        )]
        async_options: JsValue,
    ) -> Result<Promise, JsValue> {
        let (handle, field) = (self.share(), field.share());
        later(|| {
            let signal = Signal::read(async_options)?.unless_aborted()?;
            let levels = array_args::levels(&levels)?;
            let options: ContourOptions = strict_options(options)?;
            Ok((signal, move || {
                handle.contours_lon_lat_with(&field, &levels, &options)
            }))
        })
    }
}

/// `validateGrib2` as a promise (#2267); see `AsyncOptions`. `bytes` is
/// copied when it is called. A module function, so there is no handle to
/// close: the call settles with its findings, or with what `validateGrib2`
/// throws. As with `validateGrib2`, a `fieldglass.grib2.validation-budget`
/// finding means the validation is incomplete.
#[wasm_bindgen(js_name = validateGrib2Async, unchecked_return_type = "Promise<Finding[]>")]
pub fn validate_grib2_async(
    #[wasm_bindgen(unchecked_param_type = "Uint8Array")] bytes: JsValue,
    #[wasm_bindgen(
        js_name = "asyncOptions",
        unchecked_optional_param_type = "AsyncOptions | null"
    )]
    async_options: JsValue,
) -> Result<Promise, JsValue> {
    later(|| {
        let signal = Signal::read(async_options)?.unless_aborted()?;
        let bytes = array_args::byte_array(&bytes, "bytes")?;
        Ok((signal, move || {
            to_js(&fieldglass::validate_grib2(bytes).map_err(throw)?)
        }))
    })
}
