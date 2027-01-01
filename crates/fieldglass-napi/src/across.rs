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
//! warp memo. A probe's full-detail readout, where either field is a
//! band-limited spectral map, is filled by the rule one handle's combined
//! probe fills it by (#2769).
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

    /// Whether the field is a band-limited spectral map, whose probe reads
    /// a full-detail value beside the one the map shows (#637).
    pub(crate) fn band_limited(&self) -> bool {
        self.truncation.is_some()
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
/// and whether it has a value there (#1973). Its full-detail readout is not
/// here: each side's is read from its own handle once this cell is known, and
/// [`with_full_detail`] fills it in.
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

/// Fill probe `p` of the combined map with the operation applied at full
/// detail, from `detail_a` and `detail_b`, each side's full-detail value at
/// the probed cell, where either side is band-limited: the rule one handle's
/// combined probe fills it by.
pub(crate) fn with_full_detail(
    p: &mut ProbeResult,
    a: &Operand,
    b: &Operand,
    detail_a: Option<&fieldglass::FullDetail>,
    detail_b: Option<&fieldglass::FullDetail>,
    op: &str,
) -> Result<(), RenderError> {
    let op = fieldglass::op_from_wire(op).into_refusal()?;
    crate::fill_combined_full_detail(
        p,
        a.placed.ni,
        (detail_a, a.cells()),
        (detail_b, b.cells()),
        op,
    );
    Ok(())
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
    const T383: &[u8] =
        include_bytes!("../../fieldglass-grib2/tests/fixtures/spectral_simple_t383.grib2");
    const T63: &[u8] =
        include_bytes!("../../fieldglass-grib2/tests/fixtures/spectral_simple_t63.grib2");
    const T383_GRIB1: &[u8] =
        include_bytes!("../../fieldglass-grib1/tests/fixtures/spectral_simple_t383.grib1");
    const T63_GRIB1: &[u8] =
        include_bytes!("../../fieldglass-grib1/tests/fixtures/spectral_simple_t63.grib1");
    const CF_V3: &str = "../fieldglass-zarr/tests/fixtures/stores/cf_v3";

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

    /// Two band-limited spectral maps and two the grid carries, one file
    /// per edition: a T383 message, then a T63 one, which both synthesize
    /// onto the same 0.5° grid (#637).
    fn spectral_pair(t383: &[u8], t63: &[u8]) -> Vec<u8> {
        [t383, t63].concat()
    }

    /// What a call answered, in a form two answers are compared by: every
    /// field of a value, or the refusal's code and words.
    fn answer<T>(r: Result<T, crate::RenderError>, key: impl Fn(&T) -> String) -> String {
        match r {
            Ok(v) => key(&v),
            Err(e) => format!("refused {:?}: {}", code(&e), e.reason()),
        }
    }

    /// A map as a key: every field `Debug` prints, then each RGBA byte.
    fn drawn(r: &crate::RenderedGrid) -> String {
        format!("{r:?} {:?}", &r.rgba[..])
    }

    /// Isolines as a key: their points and run lengths, to the bit.
    fn traced(c: &crate::ProjectedOverlay) -> String {
        let bits: Vec<u64> = c.xy.iter().map(|v| v.to_bits()).collect();
        format!("{bits:?} {:?}", &c.seg_lengths[..])
    }

    /// Every op, for every pair, gives the same probe at each of `pixels`
    /// and the same zonal mean with both fields on `one` as with `a` read
    /// from handle `a` and `b` from handle `b` (#2769), so the one-handle
    /// combine and the combine across two files cannot drift. A pair is
    /// `a`'s field, `b`'s on `one`, and the same `b` as handle `b` numbers
    /// it: `b` is another file, whose fields are in another order, so a
    /// field read from the wrong handle is another field. The map and its isolines are compared too, on each
    /// of `views`: the first pair's under every op, the others' under
    /// `a_minus_b`.
    fn assert_parity(
        label: &str,
        (one, a, b): (&Handle, &Handle, &Handle),
        pairs: &[(serde_json::Value, serde_json::Value, serde_json::Value)],
        views: &[&str],
        pixels: &[(&str, u32, u32)],
    ) {
        for (n, (field_a, field_b, in_b)) in pairs.iter().enumerate() {
            for op in fieldglass::combine_ops() {
                let target = json!({ "a": field_a, "b": field_b, "op": op.value });
                let across_target = json!({ "a": field_a, "b": in_b, "op": op.value });
                let what = format!("{label} {target}");
                // The map and its isolines under every op for the first
                // pair, and under one op for the rest, which is enough to
                // see each side's band limit on the map's label: on a 0.5°
                // grid each is about a second in a debug build.
                let views = if n == 0 || op.value == "a_minus_b" {
                    views
                } else {
                    &[]
                };
                for &projection in views {
                    let within = answer(one.render_grid(target.clone(), opts(projection)), drawn);
                    let across = answer(
                        a.render_grid_with(Some(b), across_target.clone(), opts(projection)),
                        drawn,
                    );
                    assert!(
                        within == across,
                        "{what} {projection}: render\n{within:.600}\n{across:.600}"
                    );
                    let within = answer(
                        one.project_contours(target.clone(), opts(projection), None),
                        traced,
                    );
                    let across = answer(
                        a.project_contours_with(
                            Some(b),
                            across_target.clone(),
                            opts(projection),
                            None,
                        ),
                        traced,
                    );
                    assert!(within == across, "{what} {projection}: contours");
                }
                for &(projection, px, py) in pixels {
                    let within = answer(
                        one.probe_pixel(target.clone(), opts(projection), px, py),
                        |p| format!("{p:?}"),
                    );
                    let across = answer(
                        a.probe_pixel_with(
                            Some(b),
                            across_target.clone(),
                            opts(projection),
                            px,
                            py,
                        ),
                        |p| format!("{p:?}"),
                    );
                    assert_eq!(within, across, "{what} {projection} ({px}, {py}): probe");
                }
                let within = answer(one.zonal_mean(target.clone()), |z| format!("{z:?}"));
                let across = answer(a.zonal_mean_with(Some(b), across_target.clone()), |z| {
                    format!("{z:?}")
                });
                assert_eq!(within, across, "{what}: zonal mean");
            }
        }
    }

    /// A band-limited spectral pair's probe carries the full-detail readout
    /// across two files as within one, with either side or both band-limited.
    /// The map and its isolines are compared on the source view, the one the
    /// full-detail cell is read on; the probe on a reprojected one as well.
    #[test]
    fn two_files_combine_messages_as_one_file_for_every_op_and_every_call() {
        // (240, 89) of the source view is 120°E, 45.5°N on the 0.5° grid, and
        // (359, 180) lands on the equirectangular raster's middle.
        let pixels = [
            ("source", 240, 89),
            ("source", 0, 0),
            ("equirectangular", 359, 180),
        ];
        // File A and the one-handle file hold T383 then T63; file B holds
        // them the other way round, so `b`'s index there is `1 - i`.
        let messages = [
            (json!(0), json!(1), json!(0)),
            (json!(1), json!(0), json!(1)),
            (json!(0), json!(0), json!(1)),
            (json!(1), json!(1), json!(0)),
        ];
        let open = |bytes: Vec<u8>| Handle::from_vec(bytes).expect("opens");
        for (edition, t383, t63) in [("grib2", T383, T63), ("grib1", T383_GRIB1, T63_GRIB1)] {
            let (one, a, b) = (
                open(spectral_pair(t383, t63)),
                open(spectral_pair(t383, t63)),
                open(spectral_pair(t63, t383)),
            );
            assert_parity(edition, (&one, &a, &b), &messages, &["source"], &pixels);
        }
        // And the readout holds the right value, so the parity above is not
        // one wrong rule agreeing with itself: A - B at full detail is each
        // side's full-detail value where it has one, and the value its map
        // shows where it has none.
        let (one, a, b) = (
            open(spectral_pair(T383, T63)),
            open(spectral_pair(T383, T63)),
            open(spectral_pair(T63, T383)),
        );
        let single = |i: u32| {
            one.probe_pixel(json!(i), opts("source"), 240, 89)
                .expect("probes")
                .expect("on the raster")
        };
        let (t383, t63) = (single(0), single(1));
        let (full, shown) = (
            t383.full_detail_value.expect("full detail"),
            t63.value.expect("a value"),
        );
        assert!((full - shown).abs() > 1.0, "{full} and {shown} differ");
        for ((field_a, _, in_b), expected) in
            messages[..3].iter().zip([full - shown, shown - full, 0.0])
        {
            let p = a
                .probe_pixel_with(
                    Some(&b),
                    json!({ "a": field_a, "b": in_b, "op": "a_minus_b" }),
                    opts("source"),
                    240,
                    89,
                )
                .expect("probes")
                .expect("on the raster");
            let value = p.full_detail_value.expect("full detail");
            assert!(
                (value - expected).abs() <= 1e-9 * expected.abs().max(1.0),
                "{field_a} - {in_b}: {value} vs {expected}"
            );
            assert_eq!(p.full_detail_truncation, Some(383), "{field_a} - {in_b}");
        }
        // `fileB` may be the map's own handle.
        let target = json!({ "a": 0, "b": 1, "op": "a_minus_b" });
        assert_eq!(
            format!(
                "{:?}",
                a.probe_pixel_with(Some(&a), target.clone(), opts("source"), 240, 89)
                    .expect("probes")
            ),
            format!(
                "{:?}",
                one.probe_pixel(target, opts("source"), 240, 89)
                    .expect("probes")
            ),
        );
    }

    /// And a slice pair, whose probe has no full detail to carry.
    #[test]
    fn two_files_combine_slices_as_one_file_for_every_op_and_every_call() {
        // File B is ERSST with `ssta` doubled (`two_files`), and the one
        // handle holds file B: a pair whose `a` is `sst`, which the two files
        // share, is B's own pair, and a `b` read from file A would read A's
        // `ssta`, which is not B's.
        let (a, b, sst, ssta) = two_files();
        let one = Handle::from_vec(doubled()).expect("opens");
        let net = ["source", "equirectangular"];
        let pixels = [
            ("source", 90, 45),
            ("source", 0, 0),
            ("equirectangular", 359, 180),
        ];
        let slices = [
            (sst.clone(), ssta.clone(), ssta.clone()),
            (sst.clone(), sst.clone(), sst.clone()),
        ];
        assert_parity("netcdf", (&one, &a, &b), &slices, &net, &pixels);
        // With `ssta` as `a`, which the two files do not share, over one
        // file's bytes.
        let open = || Handle::from_vec(ERSST.to_vec()).expect("opens");
        let (one, a, b) = (open(), open(), open());
        let slices = [(ssta.clone(), sst.clone(), sst)];
        assert_parity("netcdf", (&one, &a, &b), &slices, &net, &pixels);
        let store = || Handle::from_store(CF_V3.to_string()).expect("opens");
        let index = store()
            .variables()
            .expect("lists")
            .into_iter()
            .find(|v| v.name == "t")
            .map(|v| v.index)
            .expect("t");
        // `t` is `lat × lon`.
        // Three handles over one store: this checks the Zarr arms of both
        // paths, and the NetCDF pair above checks which handle `b` is read
        // from.
        let t = json!({ "variable": index, "yDim": 0, "xDim": 1, "selection": {} });
        assert_parity(
            "zarr",
            (&store(), &store(), &store()),
            &[(t.clone(), t.clone(), t)],
            &["source", "equirectangular"],
            &[("source", 1, 1), ("equirectangular", 359, 180)],
        );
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
