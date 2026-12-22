//! A combined map whose two fields come from two handles (#1070): a
//! difference of two files on the same grid.
//!
//! A combined target names `b` in the same handle as `a`, unless it carries
//! `fileB`, the handle `b` is read from. Each field is then read from its own
//! handle, through the memo that handle keeps, and the pair is combined and
//! drawn here as one handle combines two of its own: the gate and the
//! arithmetic are `fieldglass::combine_values`' (through `combined_field`), the
//! result is placed as `a` is, and the paint, the probe, the contours and the
//! zonal mean are the same helpers a single field goes through, over `a`'s
//! warp memo.
//!
//! The two handles are never held at once: `b` is read first and its handle let
//! go of before `a`'s is taken, so two calls comparing the same two files in
//! opposite directions cannot wait on each other (see `Handle`'s note on the
//! read lock).

use std::sync::Arc;

use fieldglass::SliceRequest;

use crate::{
    IntoRefusal as _, LineResult, MessageStream, Placed, ProbeResult, ProjectedOverlay,
    RenderError, RenderOptions, RenderedGrid, ZarrSlice, ZarrStore, combined_field, probe_placed,
    project_contours_impl, render_placed, zonal_mean_of,
};

/// The cells of one operand, kept as its handle's memo holds them, so reading
/// an operand copies no values.
#[derive(Debug)]
enum OperandCells {
    /// A GRIB message's values, from the stream's value memo.
    Message(Arc<Vec<Option<f64>>>),
    /// A slice, from the store's slice memo.
    Slice(Arc<ZarrSlice>),
}

/// One field of a combined map, read from its own handle: its values, where
/// they sit, and what a probe and a zonal mean say of it.
#[derive(Debug)]
pub(crate) struct Operand {
    cells: OperandCells,
    placed: Placed,
    /// How the values were obtained, which a probe reports (#1973).
    origin: fieldglass::ValueOrigin,
    /// A band-limited spectral message's label (#637); `None` for every
    /// other field.
    truncation: Option<fieldglass::SpectralTruncation>,
    /// What the field is called and measured in, which a zonal mean of the
    /// map is labeled with when this is `a`.
    parameter: Option<String>,
    units: Option<String>,
}

impl Operand {
    /// The field's cells, one per raster point in scan order.
    fn cells(&self) -> &[Option<f64>] {
        match &self.cells {
            OperandCells::Message(v) => v,
            OperandCells::Slice(s) => &s.values,
        }
    }

    /// The field as its handle keeps it, which a summary is kept by.
    fn kept(&self) -> crate::KeptField {
        match &self.cells {
            OperandCells::Message(v) => v.clone(),
            OperandCells::Slice(s) => s.clone(),
        }
    }
}

impl MessageStream {
    /// Message `index` as an operand. `kept` leaves the memo's pin as it is,
    /// for a field of another handle than the map's; otherwise the map is no
    /// longer the pair this stream pinned, as for a plain draw.
    pub(crate) fn operand(&self, index: u32, kept: bool) -> Result<Operand, RenderError> {
        let (values, placed) = if kept {
            self.resolved_kept(index)?
        } else {
            self.resolved(index)?
        };
        let (parameter, units) = self.parameter(index)?;
        Ok(Operand {
            cells: OperandCells::Message(values),
            placed,
            origin: self.session.message_origin(index).into_refusal()?,
            truncation: self.truncation(index)?,
            parameter,
            units,
        })
    }
}

impl ZarrStore {
    /// Slice `s` as an operand; `kept` as [`MessageStream::operand`] takes
    /// it.
    pub(crate) fn operand(&self, s: &SliceRequest, kept: bool) -> Result<Operand, RenderError> {
        let at = self.held(s)?;
        let slice = if kept {
            let key = Self::slice_key(s.variable, s.y_dim, s.x_dim, &at);
            self.slice_keyed(key, s.variable, s.y_dim, s.x_dim, &at)?
        } else {
            self.slice(s.variable, s.y_dim, s.x_dim, &at)?
        };
        Ok(Operand {
            placed: slice.placed.clone(),
            parameter: slice.parameter.clone(),
            units: slice.units.clone(),
            cells: OperandCells::Slice(slice),
            origin: fieldglass::ValueOrigin::Decoded,
            truncation: None,
        })
    }
}

/// `a` combined with `b` under the wire tag `op`, placed as `a` is: refused,
/// in the words every combine is refused with, when the two do not line up
/// cell for cell.
fn combined(a: &Operand, b: &Operand, op: &str) -> Result<Vec<Option<f64>>, RenderError> {
    combined_field(&a.placed, a.cells(), &b.placed, b.cells(), op)
}

/// The map of `a` combined with `b`, painted through `warps`, `a`'s handle's
/// memo, and labeled with the band limit either carries (#814).
pub(crate) fn render(
    warps: &fieldglass::WarpMemo,
    a: &Operand,
    b: &Operand,
    op: &str,
    options: &RenderOptions,
) -> Result<RenderedGrid, RenderError> {
    let values = combined(a, b, op)?;
    let of = crate::SummaryOf::kept(vec![a.kept(), b.kept()], op);
    let mut rendered = render_placed(warps, &a.placed, &values, &of, options)?;
    rendered.truncation =
        fieldglass::combine_truncation(a.truncation.clone(), b.truncation.clone()).map(Into::into);
    Ok(rendered)
}

/// The combined map's cell under pixel `(px, py)`, with each operand's origin
/// and whether it has a value there (#1973).
pub(crate) fn probe(
    warps: &fieldglass::WarpMemo,
    a: &Operand,
    b: &Operand,
    op: &str,
    options: &RenderOptions,
    (px, py): (u32, u32),
) -> Result<Option<ProbeResult>, RenderError> {
    let values = combined(a, b, op)?;
    probe_placed(
        warps,
        &a.placed,
        &values,
        options,
        (px, py),
        &[(a.origin.clone(), a.cells()), (b.origin.clone(), b.cells())],
    )
}

/// The combined map's isolines, projected onto its raster.
pub(crate) fn contours(
    warps: &fieldglass::WarpMemo,
    a: &Operand,
    b: &Operand,
    op: &str,
    options: &RenderOptions,
    interval: Option<f64>,
) -> Result<ProjectedOverlay, RenderError> {
    let values = combined(a, b, op)?;
    project_contours_impl(warps, &a.placed, &values, options, interval)
        .map(ProjectedOverlay::from_polylines)
}

/// The combined map's zonal mean, named as `a` is.
pub(crate) fn zonal_mean(a: &Operand, b: &Operand, op: &str) -> Result<LineResult, RenderError> {
    let values = combined(a, b, op)?;
    zonal_mean_of(
        &values,
        &a.placed,
        a.parameter.as_deref(),
        a.units.as_deref(),
    )
}

/// Where one field sits, without decoding it: what [`aligned_or_why`] reads.
pub(crate) enum Placement {
    /// A GRIB message's display placement.
    Message(Placed),
    /// A slice's, as `Session::place_slice` gives it.
    Slice(fieldglass::PlacedSlice),
}

impl Placement {
    /// The placement as the alignment gate reads it.
    fn source(&self) -> fieldglass::Source<'_> {
        match self {
            Self::Message(p) => p.source(),
            Self::Slice(p) => fieldglass::Source {
                geometry: Ok(p.geometry()),
                ni: p.ni(),
                nj: p.nj(),
                scan: p.scan(),
                family: p.family(),
                points_per_row: None,
            },
        }
    }
}

impl MessageStream {
    /// Message `index`'s display placement, decoding nothing.
    pub(crate) fn placement(&self, index: u32) -> Result<Placement, RenderError> {
        self.placed(index).map(Placement::Message)
    }
}

impl ZarrStore {
    /// Slice `s`'s placement, decoding nothing.
    pub(crate) fn placement(&self, s: &SliceRequest) -> Result<Placement, RenderError> {
        self.place(s.variable, s.y_dim, s.x_dim)
            .map(Placement::Slice)
    }
}

/// Why two fields do not line up cell for cell, as a combine of them would be
/// refused (`fieldglass::aligned`), or `None` when they do.
pub(crate) fn aligned_or_why(a: &Placement, b: &Placement) -> Option<String> {
    fieldglass::aligned(&a.source(), &b.source())
        .err()
        .map(|e| e.message())
}

#[cfg(test)]
mod tests {
    //! A combined map across two handles draws, probes, contours and averages
    //! what the same pair on one handle does, and is refused as one is.

    use serde_json::json;

    use crate::Handle;
    use crate::netcdf_slice_tests::opts;

    const ERSST: &[u8] =
        include_bytes!("../../fieldglass-netcdf/tests/fixtures/ersst_v5_187001_cdf1.nc");
    const GRIB2: &[u8] =
        include_bytes!("../../fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2");

    /// A slice of ERSST's `lat × lon` plane.
    fn slice(variable: u32) -> serde_json::Value {
        json!({ "variable": variable, "yDim": 2, "xDim": 3, "selection": {} })
    }

    /// ERSST with `ssta` read twice as large: its `scale_factor`, 1.0 in the
    /// fixture and the last one the file states, written as 2.0. Another
    /// file on the same grid, whose `ssta` is not the fixture's.
    fn doubled() -> Vec<u8> {
        let mut bytes = ERSST.to_vec();
        let name = b"scale_factor";
        let at = bytes
            .windows(name.len())
            .rposition(|w| w == name)
            .expect("ssta has a scale_factor");
        // The name fills its 12 bytes; then the type, the count and the value.
        let value = at + name.len() + 8;
        assert_eq!(&bytes[value..value + 4], &1.0f32.to_be_bytes());
        bytes[value..value + 4].copy_from_slice(&2.0f32.to_be_bytes());
        bytes
    }

    /// ERSST as file A, its copy with `ssta` doubled as file B, and `sst`
    /// and `ssta` as this host numbers them.
    fn two_files() -> (Handle, Handle, serde_json::Value, serde_json::Value) {
        let a = Handle::from_vec(ERSST.to_vec()).expect("opens");
        let b = Handle::from_vec(doubled()).expect("opens");
        let variables = a.variables().expect("lists");
        let index = |name: &str| {
            variables
                .iter()
                .find(|v| v.name == name)
                .map(|v| v.index)
                .expect("listed")
        };
        let (sst, ssta) = (slice(index("sst")), slice(index("ssta")));
        (a, b, sst, ssta)
    }

    fn code(e: &crate::RenderError) -> Option<&'static str> {
        e.api().map(fieldglass::Error::code)
    }

    #[test]
    fn two_files_combine_as_one_file_combines_two_fields() {
        // B's `sst` is A's, and its `ssta` is not: the pair across the two
        // files is B's own pair, and not A's.
        let (a, b, sst, ssta) = two_files();
        let target = json!({ "a": sst, "b": ssta, "op": "a_minus_b" });
        for projection in ["source", "equirectangular"] {
            let across = a
                .render_grid_with(Some(&b), target.clone(), opts(projection))
                .expect("draws");
            let within = b
                .render_grid(target.clone(), opts(projection))
                .expect("draws");
            let of_a = a
                .render_grid(target.clone(), opts(projection))
                .expect("draws");
            assert_eq!(&across.rgba[..], &within.rgba[..], "{projection}");
            assert_eq!(across.used(), within.used(), "{projection}");
            assert_ne!(
                &across.rgba[..],
                &of_a.rgba[..],
                "{projection}: B is read from B"
            );
        }
        let contours = a
            .project_contours_with(Some(&b), target.clone(), opts("source"), None)
            .expect("contours");
        let within = b
            .project_contours(target.clone(), opts("source"), None)
            .expect("contours");
        let of_a = a
            .project_contours(target.clone(), opts("source"), None)
            .expect("contours");
        assert!(!contours.xy.is_empty());
        assert_eq!(&contours.xy[..], &within.xy[..]);
        assert_eq!(&contours.seg_lengths[..], &within.seg_lengths[..]);
        assert_ne!(&contours.xy[..], &of_a.xy[..], "B is read from B");
        let zonal = a
            .zonal_mean_with(Some(&b), target.clone())
            .expect("averages");
        let within = b.zonal_mean(target.clone()).expect("averages");
        let of_a = a.zonal_mean(target).expect("averages");
        assert_eq!(zonal.mask, within.mask);
        let bits = |v: &[f64]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
        assert_eq!(bits(&zonal.values), bits(&within.values));
        assert_ne!(bits(&zonal.values), bits(&of_a.values), "B is read from B");
        assert_eq!(zonal.variable.as_deref(), Some("sst"));
    }

    #[test]
    fn a_probe_reads_a_minus_b_at_the_cell_each_file_reads() {
        let (a, b, sst, ssta) = two_files();
        let target = json!({ "a": sst.clone(), "b": ssta.clone(), "op": "a_minus_b" });
        // A cell of open sea in the middle of the source raster.
        let (px, py) = (90, 45);
        let read = |h: &Handle, field: serde_json::Value| {
            h.probe_pixel(field, opts("source"), px, py)
                .expect("probes")
                .expect("on the raster")
        };
        let ssta_a = ssta.clone();
        let (of_a, of_b) = (read(&a, sst), read(&b, ssta));
        let across = a
            .probe_pixel_with(Some(&b), target, opts("source"), px, py)
            .expect("probes")
            .expect("on the raster");
        let (va, vb) = (of_a.value.expect("sea"), of_b.value.expect("sea"));
        // B's `ssta` there is twice A's, and not zero: a `b` read from A
        // would read another value.
        let ssta_of_a = read(&a, ssta_a).value.expect("sea");
        assert_ne!(vb, ssta_of_a);
        assert_eq!(vb, 2.0 * ssta_of_a);
        assert_eq!(across.value, Some(va - vb));
        assert_eq!((across.grid_i, across.grid_j), (of_a.grid_i, of_a.grid_j));
        // Both operands are reported, and both have a value there.
        let sources = across.provenance["sources"].as_array().expect("sources");
        assert_eq!(sources.len(), 2, "{}", across.provenance);
    }

    #[test]
    fn two_grids_that_differ_are_refused_with_what_differs() {
        let (a, b, sst, ssta) = two_files();
        let grib = Handle::from_vec(GRIB2.to_vec()).expect("opens");
        // The same grid in two files is no mismatch, nor a field with itself.
        assert_eq!(
            a.grid_mismatch(sst.clone(), &b, ssta.clone())
                .expect("asks"),
            None
        );
        assert_eq!(
            a.grid_mismatch(sst.clone(), &a, sst.clone()).expect("asks"),
            None
        );
        let why = a
            .grid_mismatch(sst.clone(), &grib, json!(0))
            .expect("asks")
            .expect("a mismatch");
        assert!(why.contains("on different grids"), "{why}");
        assert!(why.contains("raster shape differs"), "{why}");
        // And a map of the two is refused in the same words.
        let e = a
            .render_grid_with(
                Some(&grib),
                json!({ "a": sst, "b": 0, "op": "a_minus_b" }),
                opts("source"),
            )
            .expect_err("refused");
        assert_eq!(code(&e), Some("unsupported"), "{e}");
        assert_eq!(e.reason(), why);
    }

    #[test]
    fn the_wrong_question_is_refused() {
        let (a, b, sst, ssta) = two_files();
        // An unknown op.
        let e = a
            .render_grid_with(
                Some(&b),
                json!({ "a": sst, "b": ssta, "op": "a-b" }),
                opts("source"),
            )
            .expect_err("refused");
        assert_eq!(code(&e), Some("invalid_option"), "{e}");
        // One field has no `b` to read from another file.
        let e = a
            .probe_pixel_with(Some(&b), sst.clone(), opts("source"), 0, 0)
            .expect_err("refused");
        assert_eq!(code(&e), Some("invalid_option"), "{e}");
        assert!(e.reason().contains("`fileB`"), "{}", e.reason());
        // A message index of a file of variables.
        let e = a
            .render_grid_with(
                Some(&b),
                json!({ "a": sst, "b": 0, "op": "a_minus_b" }),
                opts("source"),
            )
            .expect_err("refused");
        assert_eq!(code(&e), Some("wrong_addressing"), "{e}");
        let e = a
            .grid_mismatch(json!(0), &b, ssta.clone())
            .expect_err("refused");
        assert_eq!(code(&e), Some("wrong_addressing"), "{e}");
        // A file closed meanwhile.
        b.close();
        let e = a
            .zonal_mean_with(Some(&b), json!({ "a": sst, "b": ssta, "op": "a_minus_b" }))
            .expect_err("refused");
        assert_eq!(code(&e), Some("closed"), "{e}");
    }
}
