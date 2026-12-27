//! Reduced-resolution decode: the display raster and the options that ask for
//! one (#463).
//!
//! A zoomed-out map samples a grid far more coarsely than the grid is stored,
//! and JPEG 2000 (§5.40) is the one packing that can answer coarsely without
//! decoding the whole field first: its codestream is a wavelet pyramid, so
//! discarding the finest levels skips most of the entropy decode, which is
//! where the time goes. On the committed RAP fixture that is 39.9 ms → 10.5 ms
//! → 2.8 ms at reduction 0 / 1 / 2, natively in release — the numbers
//! `examples/bench_reduce.rs` prints.
//!
//! Two rules govern everything here.
//!
//! **A coarse field is not the message's field.** Its values are wavelet
//! low-pass averages that exist in no GRIB message, so they may be *rendered*
//! and must not be probed, exported, contoured or reduced to statistics. That
//! is why [`ReducedRaster`] is its own type rather than a `Vec<Option<f64>>`:
//! nothing that takes a decoded field accepts one, and
//! [`ReducedRaster::exact_values`] hands the slice over only when the reduction
//! was zero and the values therefore *are* the message's. The same shape #633
//! settled for an unresolved parameter — a type-checked absence rather than a
//! sentinel a caller has to recognize.
//!
//! **A coarse field is not on the message's grid either.** It is
//! `ceil(ni / 2^r) × ceil(nj / 2^r)` points at `2^r` times the spacing, so
//! pairing it with the message's own GDS would draw the field at `1/2^r` of its
//! true size. [`ReducedRaster::geometry`] is the derived one, from
//! [`GridGeometry::subsampled`], and it is the only geometry that goes with
//! these values.

use fieldglass_core::error::counted;
use fieldglass_core::{FieldglassError, GridGeometry};

/// How a decode should be shaped (#463).
///
/// `#[non_exhaustive]`: this crate is published, and the pyramid is not the
/// last thing a decode might be asked to do. Build one with [`Self::new`] or
/// from [`Default`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct RasterOptions {
    /// How many of the finest wavelet levels to discard: `0` decodes the
    /// message's own field, `1` a half-size one, `2` a quarter-size one.
    ///
    /// Only §5.40 (JPEG 2000) honors a non-zero value — it is the only packing
    /// with a pyramid to climb. Every other template refuses one rather than
    /// decoding in full and pretending, so a caller always knows which field it
    /// got. See [`crate::Grib2Reader::decode_message_raster_with`] for the
    /// other four refusals.
    pub reduction: u8,
}

impl RasterOptions {
    /// The one field this type has.
    ///
    /// A constructor rather than a struct literal because the type is
    /// `#[non_exhaustive]`: a caller outside this crate cannot write one.
    #[must_use]
    pub fn new(reduction: u8) -> Self {
        Self { reduction }
    }
}

/// A raster to draw, and the geometry that places it — the result of
/// [`Grib2Reader::decode_message_raster_with`](crate::Grib2Reader::decode_message_raster_with).
///
/// At [`reduction`](Self::reduction) zero this is exactly
/// what [`Grib2Reader::decode_message_raster`](crate::Grib2Reader::decode_message_raster)
/// returns, carried beside the message's own geometry — for every layout that
/// *has* a raster. A layout with none is refused rather than carried, because
/// this type promises an `ni × nj` rectangle. Above zero the values
/// are a wavelet low-pass of the field: right to look at, wrong to measure.
///
/// The type is what enforces that. There is no conversion from a
/// `ReducedRaster` to a decoded field, so an operation that takes one —
/// `probe`, a CSV export, contouring, statistics — cannot be handed a coarse
/// raster at all:
///
/// ```compile_fail
/// # use fieldglass_grib2::{RasterOptions, Grib2Reader};
/// fn stats(values: &[Option<f64>]) -> usize { values.len() }
/// # fn demo(reader: &Grib2Reader) {
/// let coarse = reader
///     .decode_message_raster_with(0, RasterOptions::new(1))
///     .expect("a 5.40 message");
/// // A `ReducedRaster` is not a decoded field, and this does not compile.
/// stats(&coarse);
/// # }
/// ```
///
/// A `compile_fail` block passes when the code fails to compile for *any*
/// reason, so here is the same setup with the last line drawing instead of
/// measuring. It compiles, which is what makes the block above evidence about
/// `stats(&coarse)` rather than about a typo in the two lines over it:
///
/// ```
/// # use fieldglass_grib2::{RasterOptions, Grib2Reader};
/// fn stats(values: &[Option<f64>]) -> usize { values.len() }
/// # fn demo(reader: &Grib2Reader) {
/// let coarse = reader
///     .decode_message_raster_with(0, RasterOptions::new(1))
///     .expect("a 5.40 message");
/// stats(coarse.display_values());
/// # }
/// ```
///
/// [`exact_values`](Self::exact_values) is the one way through, and it answers
/// `None` for a coarse raster.
#[derive(Debug, Clone, PartialEq)]
pub struct ReducedRaster {
    values: Vec<Option<f64>>,
    ni: u32,
    nj: u32,
    geometry: GridGeometry,
    reduction: u8,
}

impl ReducedRaster {
    /// Build one. Crate-internal: the reader is the only thing that knows
    /// whether the values and the geometry belong together, which is the whole
    /// invariant.
    pub(crate) fn new(
        values: Vec<Option<f64>>,
        ni: u32,
        nj: u32,
        geometry: GridGeometry,
        reduction: u8,
    ) -> Result<Self, FieldglassError> {
        // `checked_mul`, not `*`: both call sites bound the product before they
        // get here, but this is the one place that establishes the type's
        // invariant, and a product that wrapped would *satisfy* the length
        // check rather than fail it. `usize` is 32 bits on `wasm32`, where
        // `ni · nj` for a plausible-looking `ni`/`nj` pair is much closer to
        // the ceiling than it looks on a 64-bit host.
        let expected = (ni as usize).checked_mul(nj as usize).ok_or_else(|| {
            FieldglassError::Parse(format!("display raster {ni}×{nj} overflows usize"))
        })?;
        if values.len() != expected {
            return Err(FieldglassError::Parse(format!(
                "display raster is {ni}×{nj} = {} but {} {} decoded",
                counted(expected, "point"),
                counted(values.len(), "value"),
                if values.len() == 1 { "was" } else { "were" }
            )));
        }
        Ok(Self {
            values,
            ni,
            nj,
            geometry,
            reduction,
        })
    }

    /// The values to draw, `ni · nj` of them in row-major order, `None` where
    /// the field has no value.
    ///
    /// Named for what they are for. At a non-zero reduction these are wavelet
    /// averages, so a number read out of here is not a number the message
    /// carries — use [`exact_values`](Self::exact_values) when that matters.
    #[must_use]
    pub fn display_values(&self) -> &[Option<f64>] {
        &self.values
    }

    /// The values, but only when they are the message's own — `None` at any
    /// non-zero [`reduction`](Self::reduction).
    ///
    /// This is the seam between "draw it" and "measure it". A probe, a CSV
    /// export, a contour set and a statistic all answer *about the data*, so
    /// they need the field the message stores; giving them a low-pass would
    /// report a value that is nowhere in the file, with nothing in the answer
    /// to say so.
    #[must_use]
    pub fn exact_values(&self) -> Option<&[Option<f64>]> {
        (self.reduction == 0).then_some(self.values.as_slice())
    }

    /// Raster columns.
    #[must_use]
    pub fn ni(&self) -> u32 {
        self.ni
    }

    /// Raster rows.
    #[must_use]
    pub fn nj(&self) -> u32 {
        self.nj
    }

    /// Where these values sit on the Earth — **derived** at a non-zero
    /// reduction, and never the message's own GDS. See the module docs.
    #[must_use]
    pub fn geometry(&self) -> &GridGeometry {
        &self.geometry
    }

    /// How many wavelet levels were discarded to produce this raster. Zero
    /// means the values are the message's.
    #[must_use]
    pub fn reduction(&self) -> u8 {
        self.reduction
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gds::{GridTemplate, SCAN_ALTERNATE_ROWS, SCAN_J_CONSECUTIVE};
    use crate::reader::Grib2Reader;
    use fieldglass_core::LatLonParams;

    /// A committed fixture, read the way `tests/decode_reduced.rs` reads them.
    /// The four guards below edit a parsed section, which only code inside the
    /// crate can do since a message's fields are private (#1076).
    fn fixture_reader(fixture: &str) -> Grib2Reader {
        let bytes = std::fs::read(std::path::Path::new("tests/fixtures").join(fixture))
            .unwrap_or_else(|e| panic!("read fixture {fixture}: {e}"));
        Grib2Reader::from_bytes(bytes).unwrap_or_else(|e| panic!("{fixture} parses: {e:?}"))
    }

    fn geometry(ni: u32, nj: u32) -> GridGeometry {
        GridGeometry::LatLon(LatLonParams {
            ni,
            nj,
            lat_first: 90.0,
            lon_first: 0.0,
            lat_last: -90.0,
            lon_last: 350.0,
        })
    }

    /// The invariant the type exists for: values and shape agree. A decoder
    /// that returned a raster of the wrong length would otherwise hand a
    /// caller an `ni × nj` promise it cannot index by.
    #[test]
    fn a_raster_that_is_not_its_own_shape_is_refused() {
        let err = ReducedRaster::new(vec![Some(1.0); 5], 2, 3, geometry(2, 3), 0)
            .expect_err("five values are not a 2×3 raster");
        let text = err.to_string();
        assert!(text.contains("2×3") && text.contains("5 values"), "{text}");
        assert!(ReducedRaster::new(vec![Some(1.0); 6], 2, 3, geometry(2, 3), 0).is_ok());
    }

    /// The shape is checked with `checked_mul`, so a product that does not fit
    /// the platform's `usize` is refused rather than wrapping into a length
    /// that happens to match. On `wasm32` the ceiling is 2^32, not 2^64.
    #[test]
    fn a_shape_that_overflows_the_pointer_width_is_refused() {
        let (ni, nj) = (u32::MAX, u32::MAX);
        let overflows = (ni as usize).checked_mul(nj as usize).is_none();
        let built = ReducedRaster::new(Vec::new(), ni, nj, geometry(2, 3), 0);
        if overflows {
            let err = built.expect_err("the product does not fit this usize");
            assert!(err.to_string().contains("overflows usize"), "{err}");
        } else {
            // 64-bit: the product fits, so the length check is what refuses.
            let err = built.expect_err("no values for a 2^64-point raster");
            assert!(err.to_string().contains("0 values were decoded"), "{err}");
        }
    }

    /// `exact_values` is the seam, so it is checked on both sides of the one
    /// condition it turns on.
    #[test]
    fn only_an_unreduced_raster_hands_over_its_values() {
        let full = ReducedRaster::new(vec![Some(1.0); 6], 2, 3, geometry(2, 3), 0).expect("built");
        assert_eq!(full.exact_values(), Some(full.display_values()));
        let coarse =
            ReducedRaster::new(vec![Some(1.0); 6], 2, 3, geometry(2, 3), 1).expect("built");
        assert_eq!(coarse.exact_values(), None);
        assert_eq!(coarse.display_values().len(), 6);
    }

    /// The options type is `#[non_exhaustive]`, so a caller outside this crate
    /// reaches every field through the constructor or `Default`.
    #[test]
    fn the_options_default_to_the_message_field() {
        assert_eq!(RasterOptions::default().reduction, 0);
        assert_eq!(RasterOptions::new(3).reduction, 3);
    }

    /// The two scanning-mode guards, reached by setting the flag on a parsed
    /// message — no producer ships JPEG 2000 under either, and the guards must
    /// hold anyway. Both orders are undone *after* the packing decodes, so a
    /// wavelet low-pass of the stored raster has no undo.
    #[test]
    fn an_exotic_scan_order_is_refused() {
        for (flag, expected) in [
            (SCAN_ALTERNATE_ROWS, "alternate-row"),
            (SCAN_J_CONSECUTIVE, "j-consecutive"),
        ] {
            let mut r = fixture_reader("jpeg2000_regular_latlon.grib2");
            let GridTemplate::LatLon(t) =
                &mut std::sync::Arc::make_mut(&mut r.messages[0].gds).template
            else {
                panic!("the fixture is a regular lat/lon grid")
            };
            t.scanning_mode |= flag;
            let err = r
                .decode_message_raster_with(0, RasterOptions::new(1))
                .expect_err("an exotic scan order has no coarse form");
            assert!(err.to_string().contains(expected), "{}", err);
        }
    }

    /// A reduced grid's rows differ in width, so its codestream is not the raster
    /// the rows expand into. Reached by giving a reduced Gaussian message the RAP
    /// fixture's §5 — no file pairs the two, and the guard must hold anyway.
    #[test]
    fn a_reduced_grid_is_refused() {
        let jpeg = fixture_reader("rap_jpeg2000_lambert.grib2").messages()[0]
            .drs()
            .clone();
        let mut r = fixture_reader("reduced_gaussian_pressure_level.grib2");
        assert!(
            r.messages()[0].gds().points_per_row().is_some(),
            "the fixture is a reduced grid"
        );
        r.messages[0].drs = jpeg;
        let err = r
            .decode_message_raster_with(0, RasterOptions::new(1))
            .expect_err("a ragged grid has no coarse raster");
        assert!(err.to_string().contains("reduced grid"), "{}", err);
    }

    /// A family with no derivable coarse geometry is refused by name. A regular
    /// Gaussian grid is the case: its rows are Gauss–Legendre nodes, and every
    /// other node is not the half-order quadrature — see
    /// [`GridGeometry::subsampled`]. Reached the same way, by giving it the RAP
    /// fixture's §5.
    #[test]
    fn a_family_with_no_coarse_geometry_is_refused() {
        let jpeg = fixture_reader("rap_jpeg2000_lambert.grib2").messages()[0]
            .drs()
            .clone();
        let mut r = fixture_reader("regular_gaussian_f32.grib2");
        assert!(
            r.messages()[0].gds().points_per_row().is_none(),
            "the fixture is a regular Gaussian grid, not a reduced one"
        );
        r.messages[0].drs = jpeg;
        let err = r
            .decode_message_raster_with(0, RasterOptions::new(1))
            .expect_err("a Gaussian grid has no derivable coarse geometry");
        let text = err.to_string();
        assert!(
            text.contains("no derivable geometry") && text.contains("gaussian"),
            "{text}"
        );
    }

    /// §3's own point count must agree with the shape its template declares, and
    /// the shape must stay under the raster cap — the two guards
    /// `decode_message_values` applies before it sizes anything, restated on the
    /// coarse path because that path does not go through it.
    ///
    /// Both are reached by editing the parsed §3 of a real JPEG 2000 message. The
    /// cap is the one a decode fuzz target found: a corrupted `ni`/`nj` naming a
    /// hundred-million-point grid the file carries no data for, whose constant
    /// field then allocates gigabytes.
    #[test]
    fn a_section_that_disagrees_with_itself_is_refused() {
        let mut r = fixture_reader("jpeg2000_regular_latlon.grib2");
        std::sync::Arc::make_mut(&mut r.messages[0].gds).num_data_points += 1;
        let err = r
            .decode_message_raster_with(0, RasterOptions::new(1))
            .expect_err("the section disagrees with its own template");
        let text = err.to_string();
        assert!(
            text.contains("disagree with the GDS-declared 497 data points"),
            "{text}"
        );

        let mut r = fixture_reader("jpeg2000_regular_latlon.grib2");
        let GridTemplate::LatLon(t) =
            &mut std::sync::Arc::make_mut(&mut r.messages[0].gds).template
        else {
            panic!("the fixture is a regular lat/lon grid")
        };
        (t.ni, t.nj) = (20_000, 20_000);
        // Disagreeing with itself past the cap, the section is damaged, which
        // is found before the cap (#2556).
        let err = r
            .decode_message_raster_with(0, RasterOptions::new(1))
            .expect_err("the count disagrees with 20000×20000");
        assert!(matches!(err.kind(), FieldglassError::Parse(_)), "{err}");
        assert_eq!(
            err.rule().map(fieldglass_core::Rule::id),
            Some("grib2.grid.point-count"),
            "{err}"
        );
        // Agreeing with itself, so the cap is what refuses, as the reader's
        // limit and not as damage.
        std::sync::Arc::make_mut(&mut r.messages[0].gds).num_data_points = 400_000_000;
        let err = r
            .decode_message_raster_with(0, RasterOptions::new(1))
            .expect_err("400 million points is past the cap");
        assert!(
            matches!(err.kind(), FieldglassError::UnsupportedSection(_)),
            "{err}"
        );
        assert_eq!(
            err.rule().map(fieldglass_core::Rule::id),
            Some("fieldglass.grib2.point-limit"),
            "{err}"
        );
        assert!(
            err.to_string().contains(
                "the grid 20000×20000 has 400000000 points, more than the 67108864 this \
                 reader decodes in one field. The file may be fine, or it may be damaged."
            ),
            "{err}"
        );
    }
}
