//! BUFR files in the browser (#1997).
//!
//! A BUFR file opens through `open`, as any other file does, and answers
//! `addressing()` with `"features"`: its messages hold reports, one per
//! subset, rather than fields on a grid. These calls read them. The message
//! and variable calls throw `wrong_addressing` on a BUFR file, naming the
//! call below to make instead, and these throw it on every other file.
//!
//! Built only into the `@fieldglass/wasm/full` entry: the default entry
//! leaves BUFR and its tables out (owner decision, 2026-12-15).

use fieldglass::PointsRequest;
use wasm_bindgen::prelude::*;

use crate::async_calls::{Signal, later};
use crate::{Handle, strict, throw, to_js};
use js_sys::Promise;

#[wasm_bindgen]
impl Handle {
    /// Every message of a BUFR file as its sections 0 to 3 describe it: the
    /// API's `ReportMessage[]`. A message that can't be read is listed with
    /// its `refusal`, so the list is the whole file.
    #[wasm_bindgen(js_name = reportMessages, unchecked_return_type = "ReportMessage[]")]
    pub fn report_messages(&self) -> Result<JsValue, JsValue> {
        to_js(&self.session()?.report_messages().map_err(throw)?)
    }

    /// Subset `subset` of message `message`, both from 0: one report's
    /// entries, the API's `Report`. A message past the file throws
    /// `no_such_message`, and a subset past the message `invalid_option`.
    #[wasm_bindgen(unchecked_return_type = "Report")]
    pub fn report(&self, message: u32, subset: u32) -> Result<JsValue, JsValue> {
        to_js(&self.session()?.report(message, subset).map_err(throw)?)
    }

    /// The elements the file's reports carry, by descriptor and rank, for an
    /// element picker: the API's `ReportElements`.
    #[wasm_bindgen(js_name = reportElements, unchecked_return_type = "ReportElements")]
    pub fn report_elements(&self) -> Result<JsValue, JsValue> {
        to_js(&self.session()?.report_elements().map_err(throw)?)
    }

    /// Which feature types the file presents, the API's `FeatureType[]`:
    /// `["point"]` when its reports carry a position.
    #[wasm_bindgen(js_name = featureTypes, unchecked_return_type = "FeatureType[]")]
    pub fn feature_types(&self) -> Result<JsValue, JsValue> {
        to_js(&self.session()?.feature_types().map_err(throw)?)
    }

    /// One element at every report that has a position, the API's
    /// `PointFeatures`, from `request`, `{ element: { descriptor, rank },
    /// message? }`. An unknown key, a key that is no element, a rank of 0 or
    /// a text element throws `invalid_option`.
    #[wasm_bindgen(unchecked_return_type = "PointFeatures")]
    pub fn points(
        &self,
        #[wasm_bindgen(unchecked_param_type = "PointsRequest")] request: JsValue,
    ) -> Result<JsValue, JsValue> {
        let request: PointsRequest = strict(request, "points request")?;
        to_js(&self.session()?.points(&request).map_err(throw)?)
    }
}

/// The `*Async` twins of the calls above (#1085). Each reads its arguments
/// and `asyncOptions` when it is called, waits a turn of the event loop, and
/// then reads the file; see `AsyncOptions`. A read runs on the page's thread,
/// so no abort can land while it runs.
#[wasm_bindgen]
impl Handle {
    /// `reportMessages` as a promise; see `AsyncOptions`.
    #[wasm_bindgen(js_name = reportMessagesAsync, unchecked_return_type = "Promise<ReportMessage[]>")]
    pub fn report_messages_async(
        &self,
        #[wasm_bindgen(
            js_name = "asyncOptions",
            unchecked_optional_param_type = "AsyncOptions | null"
        )]
        async_options: JsValue,
    ) -> Result<Promise, JsValue> {
        later(|| {
            let signal = Signal::read(async_options)?.unless_aborted()?;
            let (handle, signal) = self.share_under(signal)?;
            Ok((signal, move || handle.report_messages()))
        })
    }

    /// `report` as a promise; see `AsyncOptions`.
    #[wasm_bindgen(js_name = reportAsync, unchecked_return_type = "Promise<Report>")]
    pub fn report_async(
        &self,
        message: u32,
        subset: u32,
        #[wasm_bindgen(
            js_name = "asyncOptions",
            unchecked_optional_param_type = "AsyncOptions | null"
        )]
        async_options: JsValue,
    ) -> Result<Promise, JsValue> {
        later(|| {
            let signal = Signal::read(async_options)?.unless_aborted()?;
            let (handle, signal) = self.share_under(signal)?;
            Ok((signal, move || handle.report(message, subset)))
        })
    }

    /// `reportElements` as a promise; see `AsyncOptions`.
    #[wasm_bindgen(js_name = reportElementsAsync, unchecked_return_type = "Promise<ReportElements>")]
    pub fn report_elements_async(
        &self,
        #[wasm_bindgen(
            js_name = "asyncOptions",
            unchecked_optional_param_type = "AsyncOptions | null"
        )]
        async_options: JsValue,
    ) -> Result<Promise, JsValue> {
        later(|| {
            let signal = Signal::read(async_options)?.unless_aborted()?;
            let (handle, signal) = self.share_under(signal)?;
            Ok((signal, move || handle.report_elements()))
        })
    }

    /// `featureTypes` as a promise; see `AsyncOptions`.
    #[wasm_bindgen(js_name = featureTypesAsync, unchecked_return_type = "Promise<FeatureType[]>")]
    pub fn feature_types_async(
        &self,
        #[wasm_bindgen(
            js_name = "asyncOptions",
            unchecked_optional_param_type = "AsyncOptions | null"
        )]
        async_options: JsValue,
    ) -> Result<Promise, JsValue> {
        later(|| {
            let signal = Signal::read(async_options)?.unless_aborted()?;
            let (handle, signal) = self.share_under(signal)?;
            Ok((signal, move || handle.feature_types()))
        })
    }

    /// `points` as a promise; see `AsyncOptions`. The request is read when
    /// it is called.
    #[wasm_bindgen(js_name = pointsAsync, unchecked_return_type = "Promise<PointFeatures>")]
    pub fn points_async(
        &self,
        #[wasm_bindgen(unchecked_param_type = "PointsRequest")] request: JsValue,
        #[wasm_bindgen(
            js_name = "asyncOptions",
            unchecked_optional_param_type = "AsyncOptions | null"
        )]
        async_options: JsValue,
    ) -> Result<Promise, JsValue> {
        later(|| {
            let signal = Signal::read(async_options)?.unless_aborted()?;
            let request: PointsRequest = strict(request, "points request")?;
            let (handle, signal) = self.share_under(signal)?;
            Ok((signal, move || {
                to_js(&handle.session()?.points(&request).map_err(throw)?)
            }))
        })
    }
}
