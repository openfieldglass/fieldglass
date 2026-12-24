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
//! The call keeps its own hold on the handle, and on each field it is
//! handed, until it settles ([`Held`](crate::held::Held)). `close()`,
//! `free()` and `[Symbol.dispose]` meanwhile let go of the caller's hold
//! only: the call settles as it would have, and the memory goes when it does
//! (#2288). A closed handle or field refuses a call made afterwards with
//! `closed`, once `asyncOptions` and the arguments are read, as the Node
//! addon refuses it. Each call also listens to its handle's own
//! `AbortController`, which `abortCalls` aborts and replaces, so the handle
//! can stop every call still waiting for its turn.

use std::cell::RefCell;
use std::rc::Rc;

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
 * argument is refused, and nothing runs. Once `signal` has passed as an
 * `AbortSignal`, a value its `aborted` or `reason` getter or its
 * `addEventListener` throws as the call starts rejects the call with that
 * value, and a listener `addEventListener` threw on is taken off again with
 * `removeEventListener`. An abort after the call returns, and
 * before it settles, rejects it with `signal.reason`: work that has not
 * started never runs, and work that has started may stop early. When the
 * promise settles is up to the host. An abort after it settles changes
 * nothing. Any other key, or a `signal` that is not an `AbortSignal`, rejects
 * with `code: "invalid_option"`.
 *
 * `close()` does not stop a call already made: a call made before `close()`
 * of its handle, or of an object it was handed, settles as it would have,
 * with its answer, its refusal or its abort, and the memory is released once
 * it has. A call made after `close()` rejects with `code: "closed"`. To stop
 * the calls too, call the handle's `abortCalls(reason?)`, before or after
 * `close()`: every call made on the handle that has not settled rejects with
 * `reason`, as an abort of its own `signal` would, or, with no `reason`, with
 * the `DOMException` named `"AbortError"` that `AbortController.abort()`
 * gives. A call whose own signal aborted first rejects with that signal's
 * reason. If a getter of yours, such as a signal's `aborted`, throws while
 * `abortCalls` runs, every call is still stopped, and then `abortCalls`
 * throws the first such error, the value itself. Once a call's own signal
 * has aborted, the call rejects with that signal's reason even if the signal
 * later reports that it has not. The handle stays open, and a call made
 * afterwards runs as usual.
 *
 * `attachGrid` changes the handle, so it throws with `code: "busy"` while a
 * call made on the handle has not settled. Once those calls have settled it
 * runs as usual.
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
 * In this package `free()`, like `close()`, lets go of your reference only,
 * and the call settles with its answer. Here `[Symbol.dispose]`, and so
 * `using`, is `free()`, and a freed handle throws on every method, so call
 * `abortCalls()` before `free()` or the end of a `using` block; after
 * `close()` it works.
 *
 * Not part of the contract, and free to change: today the work runs on the
 * page's thread a turn of the event loop after the call, so a call that has
 * started runs to its end and no abort can land while it runs.
 */
export interface AsyncOptions {
  signal?: AbortSignal;
}
"#;

/// An `*Async` call's `signal`, or none, and the signal of the handle it was
/// made on, which `abortCalls` aborts (#2288), with that abort's
/// [`FirstError`].
pub(crate) struct Signal {
    caller: Option<JsValue>,
    calls: Option<(JsValue, FirstError)>,
}

/// The first error a getter of the caller's threw while one `abortCalls`
/// stopped the calls, which it throws once every call is stopped (#2325).
pub(crate) type FirstError = Rc<RefCell<Option<JsValue>>>;

/// A handle's own `AbortController`, which its `*Async` calls listen to and
/// `abortCalls` aborts, and the error that abort is to throw.
#[derive(Debug)]
pub(crate) struct Calls {
    controller: JsValue,
    error: FirstError,
}

impl Signal {
    /// Read `asyncOptions`: `{ signal }`, where `signal` is an `AbortSignal`,
    /// `undefined` or `null`, or the whole object left out. Any other key, or
    /// a `signal` that is not one, throws `invalid_option`, as the other
    /// option objects refuse a key they do not take (#1075). An exception
    /// from a getter or proxy of the caller's is [`ReadError::Thrown`].
    pub(crate) fn read(options: JsValue) -> Result<Self, ReadError> {
        if options.is_undefined() || options.is_null() {
            return Ok(Self::of(None));
        }
        guarded(move || Self::read_object(&options))
    }

    /// The caller's `signal`, on no handle yet.
    fn of(caller: Option<JsValue>) -> Self {
        Self {
            caller,
            calls: None,
        }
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
            return Ok(Self::of(None));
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
        Ok(Self::of(Some(signal)))
    }

    /// This signal, or its `reason` when it is already aborted: asked first,
    /// so an aborted signal rejects before any argument is read. A value its
    /// `aborted` or `reason` getter throws here rejects the call too, as on
    /// Node (#2356).
    pub(crate) fn unless_aborted(self) -> Result<Self, JsValue> {
        if let Some(signal) = &self.caller
            && Reflect::get(signal, &"aborted".into())?.as_bool() == Some(true)
        {
            return Err(Reflect::get(signal, &"reason".into())?);
        }
        Ok(self)
    }

    /// The caller's signal, then the handle's: the ones this call listens
    /// to, each with where a getter's error is kept while it aborts: none
    /// for the caller's, whose abort is no `abortCalls`.
    fn signals(&self) -> impl Iterator<Item = (&JsValue, Option<&FirstError>)> {
        let caller = self.caller.iter().map(|s| (s, None));
        caller.chain(self.calls.iter().map(|(s, e)| (s, Some(e))))
    }

    /// Start the turn of the event loop the call waits, for an abort to land,
    /// listening to the caller's signal and the handle's from now, so the
    /// first of them to abort is the one the call rejects with. Fails with
    /// the reason at once when one is already aborted. A value a signal's
    /// `addEventListener` throws is kept in [`Turn::failed`], and the
    /// signals after it are not listened to.
    fn arm(self) -> Result<Turn, JsValue> {
        // An `aborted` or `reason` getter that throws rejects with the value
        // thrown, as on Node, where the same read comes as the call settles
        // (#2356).
        for (signal, _) in self.signals() {
            if Reflect::get(signal, &"aborted".into())?.as_bool() == Some(true) {
                return Err(Reflect::get(signal, &"reason".into()).unwrap_or_else(|e| e));
            }
        }
        let global = js_sys::global();
        let set_timeout: Function = Reflect::get(&global, &"setTimeout".into())?.dyn_into()?;
        let mut listeners: Vec<(JsValue, OnAbort)> = Vec::new();
        let mut scheduled = Ok(JsValue::UNDEFINED);
        let mut failed = None;
        let promise = Promise::new(&mut |resolve, reject| {
            scheduled = set_timeout.call2(&global, &resolve, &JsValue::from(0));
            for (signal, error) in self.signals() {
                let (signal_in, reject) = (signal.clone(), reject.clone());
                let caller = self.caller.clone();
                let error = error.cloned();
                let on_abort = Closure::<dyn FnMut()>::new(move || {
                    // The caller's signal, once aborted, wins over the
                    // handle's even when the handle's listener runs first: a
                    // listener of the caller's own that calls `abortCalls`
                    // before this call's listener on its signal has run.
                    // A promise settles once: a reject after the timer's
                    // resolve, or after the other signal's, does nothing.
                    // On the handle's signal, a getter of the caller's that
                    // throws is kept for `abortCalls` to throw, and the
                    // caller's signal counts as not aborted.
                    let keep = |e: JsValue| {
                        // `None` on the caller's own signal: its abort runs no
                        // `abortCalls`, so there is no call to throw it from.
                        if let Some(error) = &error {
                            error.borrow_mut().get_or_insert(e);
                        }
                    };
                    let own =
                        caller
                            .as_ref()
                            .filter(|c| match Reflect::get(c, &"aborted".into()) {
                                Ok(a) => a.as_bool() == Some(true),
                                Err(e) => {
                                    keep(e);
                                    false
                                }
                            });
                    // A `reason` getter that throws: on the caller's own
                    // signal the call rejects with what it threw, as on
                    // Node; during `abortCalls` the error is kept for it to
                    // throw, and the handle's reason stands (#2342).
                    let why = match own {
                        Some(own) => Reflect::get(own, &"reason".into()).or_else(|e| {
                            if error.is_none() {
                                return Ok(e);
                            }
                            keep(e);
                            Reflect::get(&signal_in, &"reason".into())
                        }),
                        None => Reflect::get(&signal_in, &"reason".into()),
                    }
                    .unwrap_or_else(|e| {
                        keep(e);
                        JsValue::UNDEFINED
                    });
                    let _ = reject.call1(&JsValue::UNDEFINED, &why);
                });
                // Kept on the list even when `addEventListener` threw, so it
                // is taken off again: it may have been added before the throw.
                let listened = listen(signal, "addEventListener", &on_abort);
                listeners.push((signal.clone(), on_abort));
                if let Err(e) = listened {
                    failed = Some(e);
                    break;
                }
            }
        });
        let turn = Turn {
            promise,
            listeners,
            failed,
        };
        // Dropped here on a failure, which takes the listeners off.
        scheduled?;
        Ok(turn)
    }
}

/// A call's turn of the event loop, started, and the `abort` listeners it
/// added, removed when it is dropped.
struct Turn {
    promise: Promise,
    listeners: Vec<(JsValue, OnAbort)>,
    /// The value a signal's `addEventListener` threw, which the call rejects
    /// with (#2356).
    failed: Option<JsValue>,
}

impl Turn {
    /// Wait for the turn: fails with the value an `addEventListener` threw,
    /// or else with the reason of the first signal to abort before it ends.
    ///
    /// The turn is waited for even after a throw, so its promise, which a
    /// listener that `addEventListener` called may have rejected, is never
    /// left rejected with nothing to handle it.
    async fn wait(mut self) -> Result<(), JsValue> {
        let failed = self.failed.take();
        let waited = JsFuture::from(self.promise.clone()).await.map(|_| ());
        failed.map_or(waited, Err)
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        for (signal, on_abort) in &self.listeners {
            let _ = listen(signal, "removeEventListener", on_abort);
        }
        // The closures are dropped after, once they are off their signals.
    }
}

impl Handle {
    /// A hold on this handle for an `*Async` call made on it, with `signal`
    /// now listening to the handle's own as well, which `abortCalls` aborts;
    /// or the refusal a closed handle gives (#2288).
    pub(crate) fn share_under(&self, signal: Signal) -> Result<(Self, Signal), JsValue> {
        let handle = self.share()?;
        let calls = Some(self.calls_signal()?);
        Ok((handle, Signal { calls, ..signal }))
    }

    /// The signal of the handle's current `AbortController`, made the first
    /// time it is asked for after `abortCalls`, and where its abort keeps a
    /// getter's error.
    ///
    /// No borrow of the cell is held while JavaScript runs: the global
    /// `AbortController` may be the caller's own, whose constructor calls
    /// back into the handle (#2325). One made meanwhile is the one kept.
    fn calls_signal(&self) -> Result<(JsValue, FirstError), JsValue> {
        let kept = self
            .calls
            .borrow()
            .as_ref()
            .map(|c| (c.controller.clone(), Rc::clone(&c.error)));
        let (controller, error) = match kept {
            Some(kept) => kept,
            None => {
                let global = js_sys::global();
                let make: Function =
                    Reflect::get(&global, &"AbortController".into())?.dyn_into()?;
                let made = Calls {
                    controller: Reflect::construct(&make, &js_sys::Array::new())?,
                    error: FirstError::default(),
                };
                let mut calls = self.calls.borrow_mut();
                let kept = calls.get_or_insert(made);
                (kept.controller.clone(), Rc::clone(&kept.error))
            }
        };
        Ok((Reflect::get(&controller, &"signal".into())?, error))
    }
}

#[wasm_bindgen]
impl Handle {
    /// Abort every `*Async` call made on this handle that has not settled
    /// (#2288). Each rejects with `reason`, as an abort of its own `signal`
    /// would, or, with no `reason`, with the `DOMException` named
    /// `"AbortError"` that `AbortController.abort()` gives. A call whose own
    /// signal aborted first rejects with that signal's reason. The handle
    /// stays open: a call made afterwards runs as usual. It works on a closed
    /// handle too, where it stops the calls made before `close()`, and with
    /// no call waiting it does nothing. If a getter of yours, such as a
    /// signal's `aborted`, throws while it runs, every call is still stopped,
    /// and then it throws the first such error, the value thrown.
    ///
    /// Here a call runs on the page's thread, so the calls it reaches are the
    /// ones still waiting for theirs. Call it before `free()`, or before the
    /// end of a `using` block, since `[Symbol.dispose]` is `free()` in this
    /// package and a freed handle throws on every method; after `close()` it
    /// works.
    #[wasm_bindgen(js_name = abortCalls)]
    pub fn abort_calls(
        &self,
        #[wasm_bindgen(unchecked_optional_param_type = "unknown")] reason: JsValue,
    ) -> Result<(), JsValue> {
        // Taken out before the abort, which runs the calls' listeners: an
        // `abortCalls` a getter makes from there finds none, and this one's
        // reason stands on every call (#2325).
        let calls = self.calls.borrow_mut().take();
        if let Some(Calls { controller, error }) = calls {
            let abort: Function = Reflect::get(&controller, &"abort".into())?.dyn_into()?;
            abort.call1(&controller, &reason)?;
            // Every call is stopped: now the first error a getter threw.
            if let Some(e) = error.borrow_mut().take() {
                return Err(e);
            }
        }
        Ok(())
    }
}

/// An `abort` listener.
type OnAbort = Closure<dyn FnMut()>;

/// `signal[method]("abort", on_abort)`: the value the method, or a getter
/// of it, threw, or a `TypeError` when it is not a function, as JavaScript's
/// own call would throw.
fn listen(
    signal: &JsValue,
    method: &str,
    on_abort: &Closure<dyn FnMut()>,
) -> Result<JsValue, JsValue> {
    let found: Function = Reflect::get(signal, &method.into())?
        .dyn_into()
        .map_err(|_| js_sys::TypeError::new(&format!("signal.{method} is not a function")))?;
    found.call2(signal, &"abort".into(), on_abort.as_ref())
}

/// Start an `*Async` call: `read` reads `asyncOptions` and the arguments now
/// and hands back the signal and the work, which runs a turn of the event loop
/// later unless the call's signal, or its handle's, aborts first. A refusal from `read` rejects; an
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
        Ok((signal, work)) => match signal.arm() {
            Err(e) => Ok(Promise::reject(&e)),
            Ok(turn) => Ok(future_to_promise(async move {
                turn.wait().await?;
                work()
            })),
        },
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
        later(|| {
            let signal = Signal::read(async_options)?.unless_aborted()?;
            let options: DecodeOptions = strict_options(options)?;
            let (handle, signal) = self.share_under(signal)?;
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
        later(|| {
            let signal = Signal::read(async_options)?.unless_aborted()?;
            let slice = request(slice, "slice")?;
            let options: DecodeOptions = strict_options(options)?;
            let (handle, signal) = self.share_under(signal)?;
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
        later(|| {
            let signal = Signal::read(async_options)?.unless_aborted()?;
            let line = request(line, "line")?;
            let options: DecodeOptions = strict_options(options)?;
            let (handle, signal) = self.share_under(signal)?;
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
        later(|| {
            let signal = Signal::read(async_options)?.unless_aborted()?;
            let options: DisplayDecodeOptions = strict_options(options)?;
            let (handle, signal) = self.share_under(signal)?;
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
        later(|| {
            let signal = Signal::read(async_options)?.unless_aborted()?;
            let options: WarpOptions = strict_options(options)?;
            let field = field.share()?;
            let (handle, signal) = self.share_under(signal)?;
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
        later(|| {
            let signal = Signal::read(async_options)?.unless_aborted()?;
            let options: WarpOptions = strict_options(options)?;
            let field = field.share()?;
            let (handle, signal) = self.share_under(signal)?;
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
        later(|| {
            let signal = Signal::read(async_options)?.unless_aborted()?;
            let options: PaletteOptions = strict_options(options)?;
            let orientation = read_orientation(&orientation)?;
            let field = field.share()?;
            let (handle, signal) = self.share_under(signal)?;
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
        later(|| {
            let signal = Signal::read(async_options)?.unless_aborted()?;
            let full = full_stats_from_js(full_stats)?;
            let options: PaletteOptions = strict_options(options)?;
            let orientation = read_orientation(&orientation)?;
            let field = field.share()?;
            let (handle, signal) = self.share_under(signal)?;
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
        later(|| {
            let signal = Signal::read(async_options)?.unless_aborted()?;
            let levels = array_args::levels(&levels)?;
            let options: ContourOptions = strict_options(options)?;
            let field = field.share()?;
            let (handle, signal) = self.share_under(signal)?;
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
        later(|| {
            let signal = Signal::read(async_options)?.unless_aborted()?;
            let pair = read_vector_pair(pair)?;
            let (handle, signal) = self.share_under(signal)?;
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
        later(|| {
            let signal = Signal::read(async_options)?.unless_aborted()?;
            let levels = array_args::levels(&levels)?;
            let options: ContourOptions = strict_options(options)?;
            let field = field.share()?;
            let (handle, signal) = self.share_under(signal)?;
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
