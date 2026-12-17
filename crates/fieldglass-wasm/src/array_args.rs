//! Numeric array arguments, read by this crate rather than by wasm-bindgen
//! (#2276).
//!
//! wasm-bindgen's glue copies a `&[f64]` or `&[u8]` parameter by asking the
//! value for its `length` and allocating that many elements in linear memory
//! before any of this crate's code runs. An array-like such as
//! `{ length: -1 }` or `{ length: 1e12 }` then reaches an allocation the
//! module cannot make, and it traps with `unreachable`. So these parameters
//! cross as a `JsValue` and are read here: the length must be a whole number
//! of elements, the memory is reserved without aborting, and anything else is
//! refused as `invalid_option`.
//!
//! What is accepted is what the glue read correctly: a typed array holding
//! numbers, or any object with a whole-number `length` whose elements convert
//! to numbers, each converted as `TypedArray.prototype.set` converts it.
//! Anything else is refused. The glue read a number, a `Set` or a `DataView`
//! as no elements at all (so `contours(field, 5)` chose its own levels in
//! silence), a string one character at a time, and threw a `TypeError` on
//! `null` and on a BigInt or a Symbol among the elements.
//!
//! An exception the caller's own code throws while the value is read, from a
//! `length` or element getter, a proxy or a `valueOf`, is not a refusal: it
//! reaches the caller unchanged, as [`ReadError::Thrown`].
//!
//! Every touch of the value here is a `catch` import, so nothing unwinds
//! through this module's frames, and these readers need no
//! [`guarded`](crate::guarded): a vector already reserved is dropped on every
//! path out.

use js_sys::{ArrayBuffer, Object, Reflect, Uint8Array};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

use crate::{ReadError, throw};

#[wasm_bindgen]
extern "C" {
    /// `Float64Array.prototype.set.call(dst, src)`: `src`'s elements written
    /// into `dst`, a view of linear memory. With `catch`, so an exception
    /// from a getter or a `valueOf`, or a BigInt or Symbol element, comes back
    /// here as a value.
    #[wasm_bindgen(catch, js_namespace = Float64Array, js_name = "prototype.set.call")]
    fn fill_f64(dst: &mut [f64], src: &JsValue) -> Result<(), JsValue>;

    /// The same for bytes.
    #[wasm_bindgen(catch, js_namespace = Uint8Array, js_name = "prototype.set.call")]
    fn fill_u8(dst: &mut [u8], src: &JsValue) -> Result<(), JsValue>;
}

/// `levels` for the contour calls as `f64`s: refused as [`byte_array`]
/// refuses, and also when it holds more than
/// [`fieldglass::MAX_CONTOUR_LEVELS`], before anything is reserved for it.
pub(crate) fn levels(value: &JsValue) -> Result<Vec<f64>, ReadError> {
    read(
        value,
        "levels",
        0.0,
        Some(fieldglass::MAX_CONTOUR_LEVELS),
        fill_f64,
    )
}

/// `value` as bytes, refusing a value that is not an array, typed array or
/// array-like of numbers, or that is longer than linear memory can hold.
pub(crate) fn byte_array(value: &JsValue, what: &str) -> Result<Vec<u8>, ReadError> {
    read(value, what, 0, None, fill_u8)
}

fn read<T: Clone>(
    value: &JsValue,
    what: &str,
    zero: T,
    most: Option<usize>,
    fill: fn(&mut [T], &JsValue) -> Result<(), JsValue>,
) -> Result<Vec<T>, ReadError> {
    let len = length_of(value, what)?;
    if let Some(most) = most
        && len > most
    {
        // The words `Session::contours` refuses the same count with.
        return Err(refuse(format!(
            "{len} contour levels asked for, more than the {most} allowed"
        )));
    }
    let typed = ArrayBuffer::is_view(value);
    if typed
        && matches!(
            typed_array_kind(value).as_deref(),
            Some("BigInt64Array" | "BigUint64Array")
        )
    {
        return Err(refuse(format!("{what} holds BigInts, not numbers")));
    }
    let mut out = Vec::new();
    if out.try_reserve_exact(len).is_err() {
        return Err(refuse(format!(
            "{what} has {len} elements, more than this module's memory can hold"
        )));
    }
    out.resize(len, zero);
    let before = memory_buffer();
    if let Err(e) = fill(&mut out, value) {
        // A typed array's elements run none of the caller's code, so its
        // `set` fails only on a view that is detached or out of bounds.
        return Err(if typed {
            refuse(format!("{what} is detached or out of bounds"))
        } else {
            why_unread(value, len, what, e)
        });
    }
    // `set` writes into a view of linear memory. A getter or `valueOf` that
    // calls back into this module and grows memory detaches that view, and
    // `set` then drops each later element without an error, so the vector
    // would hold zeros where the caller's values were.
    if !Object::is(&before, &memory_buffer()) {
        return Err(refuse(format!(
            "{what} could not be read: reading its elements called back into this module"
        )));
    }
    Ok(out)
}

/// Why `set` failed on an array-like: an element that is a BigInt or a Symbol,
/// which no number conversion takes, is a refusal; anything else is the
/// caller's own exception, `e`, handed back unchanged.
///
/// The elements are read again, in order, up to the first that `set` could
/// have failed on: one whose getter throws (its exception, `e`), a BigInt or a
/// Symbol (refused), or an object, whose `valueOf` or `toString` is the
/// caller's code (`e`). Only on this failing path does a getter run twice.
fn why_unread(value: &JsValue, len: usize, what: &str, e: JsValue) -> ReadError {
    for i in 0..len {
        #[allow(clippy::cast_precision_loss)] // `len` is at most 2^53 - 1.
        let Ok(element) = Reflect::get(value, &JsValue::from_f64(i as f64)) else {
            return ReadError::Thrown(e);
        };
        if element.is_bigint() || element.is_symbol() {
            let kind = if element.is_bigint() {
                "a BigInt"
            } else {
                "a Symbol"
            };
            return refuse(format!("{what}[{i}] is {kind}, not a number"));
        }
        if element.is_object() || element.is_function() {
            return ReadError::Thrown(e);
        }
    }
    ReadError::Thrown(e)
}

/// The `ArrayBuffer` behind linear memory, which is a new one after it grows.
fn memory_buffer() -> JsValue {
    wasm_bindgen::memory()
        .unchecked_into::<js_sys::WebAssembly::Memory>()
        .buffer()
}

/// The number of elements `value` holds: a whole number from zero up to
/// `Number.MAX_SAFE_INTEGER` that fits in `usize`.
///
/// A typed array's length is read with the intrinsic
/// `%TypedArray%.prototype.length` getter, which a subclass or an own property
/// can't override, and which is the count `set` copies. It throws for a
/// `DataView`, which is refused. Anything else is asked for its `length`, and
/// an exception from that is the caller's.
fn length_of(value: &JsValue, what: &str) -> Result<usize, ReadError> {
    if !value.is_object() {
        let kind = if value.is_null() {
            "null".to_string()
        } else {
            value.js_typeof().as_string().unwrap_or_default()
        };
        return Err(refuse(format!(
            "{what} must be an array or a typed array, not {kind}"
        )));
    }
    let length = if ArrayBuffer::is_view(value) {
        typed_array_intrinsic("length")
            .and_then(|getter| getter.call0(value))
            .map_err(|_| {
                refuse(format!(
                    "{what} must be an array or a typed array, not a DataView"
                ))
            })?
    } else {
        Reflect::get(value, &"length".into()).map_err(ReadError::Thrown)?
    };
    let Some(n) = length.as_f64() else {
        return Err(refuse(format!(
            "{what} must be an array or a typed array: it has no numeric length"
        )));
    };
    // 2^53 - 1, `Number.MAX_SAFE_INTEGER`: the most `length` an array-like
    // can mean.
    let safe = 9_007_199_254_740_991.0;
    if !(n.is_finite() && n >= 0.0 && n.fract() == 0.0 && n <= safe) {
        return Err(refuse(format!(
            "{what} has a length of {n}, which is not a whole number of elements"
        )));
    }
    // Exact: `n` is a whole number no larger than 2^53 - 1.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let n = n as u64;
    usize::try_from(n).map_err(|_| {
        refuse(format!(
            "{what} has {n} elements, more than this module's memory can hold"
        ))
    })
}

/// The element type a typed array names, `"Float64Array"` and so on, read
/// with the intrinsic `%TypedArray%.prototype[Symbol.toStringTag]` getter,
/// which no subclass or own property can forge; `None` for anything else.
fn typed_array_kind(value: &JsValue) -> Option<String> {
    let proto =
        Object::get_prototype_of(&Object::get_prototype_of(&Uint8Array::new_with_length(0)));
    let descriptor = Object::get_own_property_descriptor(&proto, &js_sys::Symbol::to_string_tag());
    let getter: js_sys::Function = Reflect::get(&descriptor, &"get".into())
        .ok()?
        .unchecked_into();
    getter.call0(value).ok()?.as_string()
}

/// The getter of `%TypedArray%.prototype[name]`.
fn typed_array_intrinsic(name: &str) -> Result<js_sys::Function, JsValue> {
    let proto =
        Object::get_prototype_of(&Object::get_prototype_of(&Uint8Array::new_with_length(0)));
    let descriptor = Object::get_own_property_descriptor(&proto, &name.into());
    Ok(Reflect::get(&descriptor, &"get".into())?.unchecked_into())
}

fn refuse(detail: String) -> ReadError {
    ReadError::Refused(throw(fieldglass::Error::invalid_option(detail)))
}
