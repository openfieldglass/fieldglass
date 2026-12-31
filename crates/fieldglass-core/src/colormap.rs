//! Named colormaps, and painting a field into RGBA pixels with one.
//!
//! A colormap is a short list of colors, the anchor stops, blended into a
//! 256-entry lookup table. [`colormaps`] lists the ones Fieldglass offers, in
//! picker order: `viridis` (the default, [`default_colormap`]), `plasma`,
//! `cividis`, `turbo`, `grayscale`, `rdbu`, `brbg`, `coolwarm`, `balance` and
//! `phase`. Each is a [`Colormap`] with a stable name, a label for a picker, a
//! [`ColormapKind`] that says whether it runs low to high, diverges from a
//! neutral middle or wraps around, and its stops. [`Colormap::css_stops`] gives the same stops as CSS, so a
//! legend drawn beside the map uses exactly the colors in it. A table read
//! from a `.cpt` file with [`color_table`](crate::color_table) becomes a
//! colormap the same way.
//!
//! # Painting
//!
//! A [`Palette`] holds what painting needs: the lookup table, the range of
//! values it spreads over, and the color for a missing value. Each value is
//! placed between 0 and 1 by [`scale_position`], evenly or on a log scale
//! ([`ScaleMode`]), and takes the color at that place.
//! [`Palette::paint`] colors a whole grid. [`Palette::paint_counted`] also
//! counts the cells with a value and how many fell below or above the range,
//! as [`PaintCounts`], and [`Palette::count`] counts without painting, for a
//! host that colors the cells on its GPU. [`paint_grid_rgba`] does it all in
//! one call from a colormap.
//!
//! The output is RGBA bytes, `[r, g, b, a, r, g, b, a, …]`, one byte per
//! channel, ready to put on a canvas. A missing or non-finite value paints
//! fully transparent, so the background shows through.
//!
//! [`min_max_ignoring_mask`] finds a field's range, skipping missing values,
//! and [`viridis`] looks up one viridis color directly.

// The anchor tables are generated into `colormap_tables` by
// `tools/gen_colormaps.py`, which records each colormap's source and license.
// `viridis` keeps the exact anchors it had before the registry existed, so its
// output has never changed.

use std::borrow::Cow;

use crate::colormap_tables::COLORMAPS;

/// How a colormap is meant to be read: a sequential ramp runs low → high, a
/// diverging one runs from one hue through a neutral midpoint to another and
/// suits anomalies and differences, and a cyclic one ends on the color it
/// starts with and suits an angle such as a wind direction.
///
/// `#[non_exhaustive]`, so a later release can add a kind, such as a stepped
/// palette with fixed breaks (#1748), without a breaking change. A `match`
/// outside this crate needs a wildcard arm; [`ColormapKind::as_str`] names
/// every kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ColormapKind {
    /// A ramp read low → high.
    Sequential,
    /// Two hues either side of a neutral midpoint.
    Diverging,
    /// A ramp whose two ends are the same color, so the highest value sits
    /// beside the lowest: 359° beside 1° on a direction drawn over 0–360°.
    Cyclic,
}

impl ColormapKind {
    /// Stable lowercase tag for the napi / UI layer.
    pub fn as_str(&self) -> &'static str {
        match self {
            ColormapKind::Sequential => "sequential",
            ColormapKind::Diverging => "diverging",
            ColormapKind::Cyclic => "cyclic",
        }
    }
}

pub use crate::projection::RowOrder;
pub use crate::scale_mode::ScaleMode;

/// Which way a colormap's ramp runs over the display range: low values at its
/// first color, or reversed, low values at its last (#1075).
///
/// What [`Colormap::lut`], [`Colormap::sample`], [`Colormap::css_stops`],
/// [`Palette::build`] and [`paint_grid_rgba`] take where they took a
/// `reversed: bool`, `true` being [`Reversed`](Self::Reversed).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[non_exhaustive]
pub enum RampOrder {
    /// The ramp as the colormap defines it. The default.
    #[default]
    Forward,
    /// The ramp mirrored end for end.
    Reversed,
}

impl RampOrder {
    /// Whether this is [`Reversed`](Self::Reversed).
    #[must_use]
    pub const fn is_reversed(self) -> bool {
        matches!(self, Self::Reversed)
    }
}

impl ScaleMode {
    /// `v` in the space this scale interpolates over, or `None` when it has no
    /// place there: a non-finite value under any scale, and under
    /// [`ScaleMode::Log10`] a non-positive one, which has no logarithm.
    ///
    /// Under [`ScaleMode::Linear`] and [`ScaleMode::Log10`], [`scale_position`]
    /// is this value rebased linearly onto the transformed range and clamped,
    /// so a host can do those two steps itself, as the shader host does. A
    /// scale a later release adds may place values another way, such as by
    /// fixed breaks.
    pub fn transform(self, v: f64) -> Option<f64> {
        transformed(v, self)
    }
}

/// Normalized colormap position in `[0, 1]` for `v` given the display range
/// `[min, max]` and the scaling mode, or `None` when `v` has no place on the
/// ramp and must paint as missing.
///
/// - `Linear`: `(v - min) / (max - min)`, clamped. A zero-width range,
///   `min == max` (a constant field), places every finite value at `0.5`, the
///   middle of the ramp, where a color bar writes its one value.
/// - `Log10`: `(log10(v) - log10(min)) / (log10(max) - log10(min))`, clamped.
///   `v <= 0` returns `None` (no logarithm → missing). The caller must pass a
///   positive `min`; the `fieldglass` umbrella's color-range rule refuses
///   one that is not, for both hosts, so a non-positive `min` never reaches
///   here in the render pipeline. A zero-width range places every positive value at
///   `0.5` here too.
///
/// Always returns `None` for a non-finite `v`, in either mode.
pub fn scale_position(v: f64, min: f64, max: f64, scale: ScaleMode) -> Option<f64> {
    let (t0, t1) = transformed_domain(min, max, scale);
    position_in(v, t0, t1, scale)
}

/// The display range in the space the scale interpolates over: `[min, max]`
/// unchanged under [`ScaleMode::Linear`], `log10` of each bound under
/// [`ScaleMode::Log10`]. A [`Palette`] stores the result so the two logarithms
/// are taken once per grid rather than once per pixel.
///
/// A non-positive bound under `Log10` has no logarithm and yields `-inf` (for
/// `0.0`) or `NaN`; that is the same degenerate domain the per-pixel form
/// produced, and [`position_in`] treats it the same way. Callers that care
/// reject a non-positive minimum before they get here.
fn transformed_domain(min: f64, max: f64, scale: ScaleMode) -> (f64, f64) {
    match scale {
        ScaleMode::Linear => (min, max),
        ScaleMode::Log10 => (min.log10(), max.log10()),
    }
}

/// Position of `v` in an already-[`transformed_domain`] `[t0, t1]`, or `None`
/// when `v` has no place on the ramp.
///
/// The one place the normalization rule is written: [`scale_position`] and
/// [`Palette::normalize`] both route through it, so the CPU painter and a host
/// that reads a `Palette` cannot disagree about where a value sits.
fn position_in(v: f64, t0: f64, t1: f64, scale: ScaleMode) -> Option<f64> {
    transformed(v, scale).map(|tv| clamped_position(tv, t0, t1))
}

/// `v` in the space the scale interpolates over, or `None` when it has no
/// place there: a non-finite value in either mode, and under
/// [`ScaleMode::Log10`] a non-positive one, which has no logarithm.
fn transformed(v: f64, scale: ScaleMode) -> Option<f64> {
    if !v.is_finite() {
        return None;
    }
    match scale {
        ScaleMode::Linear => Some(v),
        // No logarithm for non-positive values — they have no place on a log
        // ramp and paint as missing.
        ScaleMode::Log10 => (v > 0.0).then(|| v.log10()),
    }
}

/// An already-[`transformed`] value's position in `[t0, t1]`, clamped: a value
/// past either end takes that end's color.
///
/// A zero-width domain (`t0 == t1`, a constant field) puts every value at the
/// middle, `0.5`, where a color bar writes a range of one value (#2669). That
/// is lookup-table entry 128 of the palette's own table, half a step above the
/// ramp's exact middle; on a reversed ramp it is entry 127 of the forward
/// table, half a step below, and one entry from a bar's middle stop taken
/// from the forward table and reversed. Every
/// value, not only `t0` itself: a warp can interpolate a constant field a
/// rounding error off it, and that must not paint either end. An inverted or
/// `NaN` domain still places everything at `0.0`; the render pipeline refuses
/// both before they get here.
fn clamped_position(tv: f64, t0: f64, t1: f64) -> f64 {
    if is_zero_width(t0, t1) {
        0.5
    } else {
        spread_position(tv, t0, t1)
    }
}

/// Whether `[t0, t1]` is a zero-width domain, which paints every value at the
/// middle. A painter decides this once per grid, not per cell (#2669).
fn is_zero_width(t0: f64, t1: f64) -> bool {
    t1 - t0 == 0.0
}

/// [`clamped_position`] for a domain that is not zero-width: the per-cell
/// arithmetic, with no zero-width test in it. An inverted or `NaN` domain has
/// no positive span and places everything at `0.0`.
#[inline]
fn spread_position(tv: f64, t0: f64, t1: f64) -> f64 {
    let span = t1 - t0;
    let t = if span > 0.0 { (tv - t0) / span } else { 0.0 };
    t.clamp(0.0, 1.0)
}

/// The lookup-table entry a clamped position paints from.
///
/// `t` is in `[0, 1]`, so the product lands in `[0, 255]` and the saturating
/// float→int cast never truncates. A `NaN` `t` — reachable only from a
/// degenerate `log10` domain — casts to 0, which is the entry the painter has
/// always given it.
fn entry(t: f64) -> u8 {
    (t * 255.0).round() as u8
}

/// What [`Palette::paint_counted`] counted while it colored a raster, or
/// [`Palette::count`] without coloring it.
///
/// Every cell counted is one painted in the same pass, so a host that reports
/// "12 cells below the range" is describing the picture it shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct PaintCounts {
    /// Cells the mask says are present and whose value is finite: the cells a
    /// range is taken over.
    pub present: u64,
    /// Present cells below the palette's domain, which paint the low end's
    /// color. Under [`ScaleMode::Log10`] a non-positive value has no
    /// logarithm and paints as missing rather than clamped, so it is counted
    /// in neither this nor [`above`](Self::above), only in
    /// [`present`](Self::present). Nor is a cell under a zero-width domain,
    /// where every cell paints the middle of the ramp (#2669).
    pub below: u64,
    /// Present cells above the palette's domain, which paint the high end's
    /// color. Not a cell under a zero-width domain, as for
    /// [`below`](Self::below).
    pub above: u64,
}

/// One named colormap: a stable `name` (the wire value), a human `label` for
/// the picker, its `kind`, and the RGB anchor stops it interpolates.
///
/// The registry's entries borrow static tables. A colormap built at runtime —
/// an imported color table, through [`from_lut`](Self::from_lut) — owns its
/// stops instead, and paints through exactly the same code.
#[derive(Debug, Clone, PartialEq)]
pub struct Colormap {
    pub(crate) name: Cow<'static, str>,
    pub(crate) label: Cow<'static, str>,
    pub(crate) kind: ColormapKind,
    pub(crate) anchors: Cow<'static, [[f64; 3]]>,
}

/// The colormap used when a caller names none — the first registry entry, and
/// the one the renderer has always used.
pub fn default_colormap() -> &'static Colormap {
    &COLORMAPS[0]
}

/// Every colormap the renderer offers, in picker order.
pub fn colormaps() -> &'static [Colormap] {
    COLORMAPS
}

impl Colormap {
    /// Look up a colormap by its wire name (`"viridis"`, `"rdbu"`, …).
    /// Unknown names return `None` so the caller can reject them rather than
    /// silently painting the wrong colors.
    pub fn by_name(name: &str) -> Option<&'static Colormap> {
        COLORMAPS.iter().find(|c| c.name == name)
    }

    /// A colormap whose lookup table is `lut`: 256 RGB entries, low → high.
    ///
    /// What an imported color table compiles to. Each entry becomes one of 256
    /// anchors, so [`lut`](Self::lut) hands the same bytes back — an entry `i`
    /// sits exactly on anchor `i` — and a table that steps sharply between two
    /// entries keeps its step instead of being smoothed over.
    pub fn from_lut(
        name: impl Into<String>,
        label: impl Into<String>,
        kind: ColormapKind,
        lut: &[u8; 256 * 3],
    ) -> Self {
        let anchors = lut
            .as_chunks::<3>()
            .0
            .iter()
            .map(|rgb| rgb.map(|c| f64::from(c) / 255.0))
            .collect();
        Self {
            name: Cow::Owned(name.into()),
            label: Cow::Owned(label.into()),
            kind,
            anchors: Cow::Owned(anchors),
        }
    }

    /// The wire name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The label to show in a picker.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Sequential, diverging or cyclic.
    pub fn kind(&self) -> ColormapKind {
        self.kind
    }

    /// The RGB triple at lookup-table entry `i` (`0..=255`), interpolating
    /// linearly between the two anchors it falls between. The one place the
    /// ramp is actually evaluated — [`lut`](Self::lut) and
    /// [`sample`](Self::sample) both go through it, so they cannot disagree.
    fn entry(&self, i: usize) -> [u8; 3] {
        let segs = (self.anchors.len() - 1) as f64;
        let t = i.min(255) as f64 / 255.0;
        // The final entry sits exactly on the last anchor, which would index one
        // segment past the end; clamp it back onto the last segment's far end.
        let seg = ((t * segs).floor() as usize).min(self.anchors.len() - 2);
        let local_t = t * segs - seg as f64;
        let a = self.anchors[seg];
        let b = self.anchors[seg + 1];
        let mut rgb = [0u8; 3];
        for ch in 0..3 {
            let v = a[ch] + (b[ch] - a[ch]) * local_t;
            rgb[ch] = (v * 255.0).round().clamp(0.0, 255.0) as u8;
        }
        rgb
    }

    /// Build the 256-entry RGB lookup table. [`RampOrder::Reversed`] mirrors
    /// the table end-for-end, which is exactly a reversal of the ramp and
    /// cannot introduce rounding of its own.
    pub fn lut(&self, order: RampOrder) -> [u8; 256 * 3] {
        let mut lut = [0u8; 256 * 3];
        for i in 0..256 {
            let rgb = self.entry(i);
            // The destination entry: mirrored when reversed.
            let dst = if order.is_reversed() { 255 - i } else { i };
            lut[dst * 3..dst * 3 + 3].copy_from_slice(&rgb);
        }
        lut
    }

    /// Look up an RGB triple for a value in `[0, 1]`; out-of-range inputs clamp.
    /// Evaluates the one entry rather than building the whole table, so a
    /// per-sample caller doesn't pay for 256 of them.
    pub fn sample(&self, t: f64, order: RampOrder) -> [u8; 3] {
        let i = (t.clamp(0.0, 1.0) * 255.0).round() as usize;
        // Mirror the *index*, matching `lut(RampOrder::Reversed)` exactly:
        // that table puts source entry `255 - i` at position `i`.
        self.entry(if order.is_reversed() {
            255 - i.min(255)
        } else {
            i
        })
    }

    /// `n` evenly spaced `#rrggbb` stops across the ramp, low → high, for the
    /// webview's legend gradient. The single source of truth for the legend
    /// colors: the panel no longer hardcodes them.
    pub fn css_stops(&self, n: usize, order: RampOrder) -> Vec<String> {
        let lut = self.lut(order);
        (0..n)
            .map(|i| {
                // A single stop degenerates to the low end rather than dividing
                // by zero.
                let t = if n <= 1 {
                    0.0
                } else {
                    i as f64 / (n - 1) as f64
                };
                let idx = (t * 255.0).round() as usize;
                format!(
                    "#{:02x}{:02x}{:02x}",
                    lut[idx * 3],
                    lut[idx * 3 + 1],
                    lut[idx * 3 + 2]
                )
            })
            .collect()
    }
}

/// Look up a viridis RGB triple for a value in `[0, 1]`; out-of-range inputs
/// clamp. Retained as the shorthand for the default colormap.
pub fn viridis(t: f64) -> [u8; 3] {
    default_colormap().sample(t, RampOrder::Forward)
}

/// Compute `(min, max)` of a numeric grid, ignoring masked entries.
/// Returns `None` when every entry is masked or the grid is empty.
pub fn min_max_ignoring_mask<I: IntoIterator<Item = Option<f64>>>(values: I) -> Option<(f64, f64)> {
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    let mut seen = false;
    for v in values {
        let Some(v) = v else { continue };
        if !v.is_finite() {
            continue;
        }
        if v < min {
            min = v;
        }
        if v > max {
            max = v;
        }
        seen = true;
    }
    if seen { Some((min, max)) } else { None }
}

/// Bytes in a [`Palette`] lookup table: 256 entries of RGBA.
pub const PALETTE_LUT_LEN: usize = 256 * 4;

/// Everything color: the 256-entry RGBA lookup table, the domain values are
/// normalized against, and the pixel a masked cell paints as.
///
/// This is what the painter always built internally, promoted to a type so it
/// can leave the crate as *data*. A GPU host uploads [`lut`](Self::lut) as a
/// 256×1 RGBA texture and applies [`normalize`](Self::normalize)'s two lines in
/// a shader; the CPU painter reads the same struct, so it is the oracle the
/// shader is checked against rather than a second color implementation
/// (ADR-0006 decision 3).
///
/// [`t0`](Self::t0) and [`t1`](Self::t1) are in the *transformed* domain — the
/// `log10` under [`ScaleMode::Log10`] is taken here, once per grid, not once
/// per value. They are therefore not the caller's display range: read that back
/// from wherever the range came from, not from a `Palette`.
///
/// Construct one with [`build`](Self::build); the struct is `#[non_exhaustive]`
/// so fields can be added without breaking a host.
///
/// A JSON round trip is bit-exact only where `serde_json` is built with its
/// `float_roundtrip` feature — the default parser is not correctly rounded and
/// reads [`t0`](Self::t0)/[`t1`](Self::t1) back up to one ULP away. This
/// workspace enables it; a downstream crate that serializes a `Palette` should
/// too.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct Palette {
    /// 256 RGBA entries, low → high, already mirrored when the caller asked for
    /// a reversed ramp. Every entry is opaque; transparency is
    /// [`masked_rgba`](Self::masked_rgba)'s job, not the table's.
    #[cfg_attr(feature = "serde", serde(with = "lut_bytes"))]
    pub lut: [u8; PALETTE_LUT_LEN],
    /// Low end of the transformed domain.
    pub t0: f64,
    /// High end of the transformed domain.
    pub t1: f64,
    /// Which transform [`t0`](Self::t0)/[`t1`](Self::t1) are expressed in, and
    /// the one a value must be put through before it can be placed between
    /// them.
    pub scale: ScaleMode,
    /// The pixel a masked, non-finite, or (under `Log10`) non-positive cell
    /// paints as. Fully transparent, so the editor background shows through.
    pub masked_rgba: [u8; 4],
}

impl Palette {
    /// Build the table and domain for one grid: evaluate `colormap`'s ramp into
    /// 256 RGBA entries (mirrored when `order` is [`RampOrder::Reversed`]) and
    /// transform the display range `[min, max]` once.
    ///
    /// `min`/`max` are always the true, unlogged display range, so a caller's
    /// colorbar labels stay in data units.
    pub fn build(
        colormap: &Colormap,
        order: RampOrder,
        min: f64,
        max: f64,
        scale: ScaleMode,
    ) -> Self {
        // The ramp is evaluated in exactly one place — `Colormap::entry`, via
        // `lut` — and widened to RGBA here. `css_stops` and `sample` read that
        // same table, so the legend, a point sample, and the painted grid
        // cannot drift apart.
        let rgb = colormap.lut(order);
        let mut lut = [0u8; PALETTE_LUT_LEN];
        for i in 0..256 {
            lut[i * 4..i * 4 + 3].copy_from_slice(&rgb[i * 3..i * 3 + 3]);
            lut[i * 4 + 3] = 255;
        }
        let (t0, t1) = transformed_domain(min, max, scale);
        Self {
            lut,
            t0,
            t1,
            scale,
            masked_rgba: [0, 0, 0, 0],
        }
    }

    /// Where `v` sits on the ramp, in `[0, 1]`, or `None` when it has no place
    /// there (non-finite, or non-positive under `Log10`).
    ///
    /// `f32` because this is the shader-facing form. The arithmetic still
    /// happens in `f64` here and only the result is narrowed, so the answer is
    /// within one lookup-table entry of [`index`](Self::index) — for uniformly
    /// distributed positions about six in a million land on the other side of
    /// the rounding boundary, and never more than one entry away.
    /// `palette_golden.rs` pins that bound. Use `index` when you need the exact
    /// byte the CPU painter would emit.
    ///
    /// **That bound does not survive being moved into a shader.** A GPU that
    /// subtracts and divides in `f32` loses the domain, not just the result:
    /// once the `f32` gap at [`t0`](Self::t0) grows past one lookup step —
    /// roughly `t1 - t0 < 255 * t0.abs() * 2f64.powi(-23)` — the error is
    /// unbounded within the ramp. Measured at up to 127 entries, half the
    /// table, for a manual range of 1.0 over values near `1e7`; geopotential in
    /// m²/s², pressure in Pa, and radiances all reach that regime under a tight
    /// manual range. `t0`/`t1` are `f64` for this reason. A shader must be
    /// handed a rebased domain — upload `v - t0`, so the cancellation happens
    /// here in `f64` — rather than the raw values and the raw bounds.
    pub fn normalize(&self, v: f64) -> Option<f32> {
        self.position(v).map(|t| t as f32)
    }

    /// [`normalize`](Self::normalize) in the painter's own precision.
    fn position(&self, v: f64) -> Option<f64> {
        position_in(v, self.t0, self.t1, self.scale)
    }

    /// The lookup-table entry `v` paints from, or `None` when it has no color.
    pub fn index(&self, v: f64) -> Option<u8> {
        self.position(v).map(entry)
    }

    /// The RGBA pixel for one value: its table entry, or
    /// [`masked_rgba`](Self::masked_rgba) when it has no color.
    pub fn rgba(&self, v: f64) -> [u8; 4] {
        match self.index(v) {
            Some(i) => self.entry_rgba(i),
            None => self.masked_rgba,
        }
    }

    /// Lookup-table entry `i` as a pixel.
    fn entry_rgba(&self, i: u8) -> [u8; 4] {
        let o = i as usize * 4;
        [
            self.lut[o],
            self.lut[o + 1],
            self.lut[o + 2],
            self.lut[o + 3],
        ]
    }

    /// One unmasked cell's pixel, counting it and which side of the domain it
    /// sits on.
    ///
    /// [`rgba`](Self::rgba) by another route: the value is transformed once and
    /// both the count and the color are read from that, so counting costs two
    /// comparisons per cell rather than a second logarithm.
    ///
    /// `ZERO_WIDTH` is [`is_zero_width`] over this palette's domain, decided
    /// once by the caller so the per-cell loop carries no test for it.
    fn counted_rgba<const ZERO_WIDTH: bool>(&self, v: f64, counts: &mut PaintCounts) -> [u8; 4] {
        match self.tally::<ZERO_WIDTH>(v, counts) {
            Some(_) if ZERO_WIDTH => self.entry_rgba(entry(0.5)),
            Some(tv) => self.entry_rgba(entry(spread_position(tv, self.t0, self.t1))),
            None => self.masked_rgba,
        }
    }

    /// Count one unmasked cell, and hand back its transformed value when it
    /// takes a color: the counting half of [`counted_rgba`](Self::counted_rgba),
    /// which [`count`](Self::count) runs alone.
    ///
    /// `ZERO_WIDTH` as for [`counted_rgba`](Self::counted_rgba).
    #[inline]
    fn tally<const ZERO_WIDTH: bool>(&self, v: f64, counts: &mut PaintCounts) -> Option<f64> {
        if !v.is_finite() {
            return None;
        }
        counts.present += 1;
        // Finite and with no logarithm: non-positive under `Log10`. It paints
        // as missing, not clamped, so it is not counted as below.
        let tv = transformed(v, self.scale)?;
        // Compared in the transformed domain rather than read off the clamped
        // position, which rounds a value a hair past an end onto it. Under a
        // zero-width domain every cell paints the middle, as
        // `clamped_position` says, so none is past an end: a bilinear warp of
        // a constant field puts some pixels a rounding error off it, and
        // those must not show as out of range (#2669).
        if !ZERO_WIDTH {
            counts.below += u64::from(tv < self.t0);
            counts.above += u64::from(tv > self.t1);
        }
        Some(tv)
    }

    /// The counts [`paint_counted`](Self::paint_counted) would take over these
    /// cells, without painting them (#1156).
    ///
    /// For a GPU host, which colors the cells itself from this palette and
    /// still wants to say how many were clamped. A cell the mask clears, or
    /// that `mask` does not reach, is not present, as in the painter.
    ///
    /// The values are an iterator so a caller holding `f32`s widens them as it
    /// goes rather than copying the field to count it.
    pub fn count(&self, values: impl IntoIterator<Item = f64>, mask: Option<&[u8]>) -> PaintCounts {
        if is_zero_width(self.t0, self.t1) {
            self.count_with::<true>(values, mask)
        } else {
            self.count_with::<false>(values, mask)
        }
    }

    /// [`count`](Self::count)'s loop, with the zero-width decision taken.
    fn count_with<const ZERO_WIDTH: bool>(
        &self,
        values: impl IntoIterator<Item = f64>,
        mask: Option<&[u8]>,
    ) -> PaintCounts {
        let mut counts = PaintCounts::default();
        for (i, v) in values.into_iter().enumerate() {
            if mask.is_some_and(|m| m.get(i).copied().unwrap_or(0) == 0) {
                continue;
            }
            self.tally::<ZERO_WIDTH>(v, &mut counts);
        }
        counts
    }

    /// Paint a row-major grid into an RGBA byte buffer suitable for
    /// `ImageData`. Each pixel is 4 bytes (`r, g, b, a`); a cell that is masked
    /// (`mask[i] == 0`), non-finite, or non-positive under `Log10` paints as
    /// [`masked_rgba`](Self::masked_rgba).
    ///
    /// Output length is `width * height * 4`. With [`RowOrder::Reversed`]
    /// rows are emitted bottom-to-top — useful when the source grid scans
    /// south-to-north but the canvas wants north-up.
    ///
    /// `values` and `mask` are meant to hold one entry per cell. A slice of
    /// another length never panics, in any build (#845): a cell with no value,
    /// or no mask entry, paints as [`masked_rgba`](Self::masked_rgba), the
    /// color of a cell with no data, and entries past `width * height` are
    /// ignored.
    pub fn paint(
        &self,
        values: &[f64],
        mask: Option<&[u8]>,
        width: u32,
        height: u32,
        rows: RowOrder,
    ) -> Vec<u8> {
        self.paint_counted(values, mask, width, height, rows).0
    }

    /// [`paint`](Self::paint), also counting the present cells and how many of
    /// them sat outside the domain, in the same pass that colors them.
    ///
    /// The pixels are exactly `paint`'s: `paint` is this with the counts
    /// dropped.
    pub fn paint_counted(
        &self,
        values: &[f64],
        mask: Option<&[u8]>,
        width: u32,
        height: u32,
        rows: RowOrder,
    ) -> (Vec<u8>, PaintCounts) {
        let mut counts = PaintCounts::default();
        // `usize` is 32 bits on wasm32 — the host this type exists for — and
        // both dimensions can be a `u32` read straight out of a file's grid
        // description. Size the buffer in `u64` and refuse one this target
        // cannot address, rather than wrap into a short buffer and index off
        // the end of it.
        let Some(total) = u64::from(width)
            .checked_mul(u64::from(height))
            .and_then(|px| px.checked_mul(4))
            .and_then(|bytes| usize::try_from(bytes).ok())
            .map(|bytes| bytes / 4)
        else {
            return (Vec::new(), counts);
        };
        if total == 0 {
            return (Vec::new(), counts);
        }
        // A cell `values` does not reach has no value: no data. Filling the
        // whole buffer with that color first leaves the loop below exactly
        // the one the renderer has always run, for a slice of any length.
        let mut out = if values.len() < total {
            self.masked_rgba.repeat(total)
        } else {
            vec![0u8; total * 4]
        };
        let grid = (total, width as usize, height as usize);
        if is_zero_width(self.t0, self.t1) {
            self.paint_into::<true>(values, mask, grid, rows, &mut out, &mut counts);
        } else {
            self.paint_into::<false>(values, mask, grid, rows, &mut out, &mut counts);
        }
        (out, counts)
    }

    /// [`paint_counted`](Self::paint_counted)'s loop over `total` cells of a
    /// `w × h` grid, with the zero-width decision taken.
    fn paint_into<const ZERO_WIDTH: bool>(
        &self,
        values: &[f64],
        mask: Option<&[u8]>,
        (total, w, h): (usize, usize, usize),
        rows: RowOrder,
        out: &mut [u8],
        counts: &mut PaintCounts,
    ) {
        for (i, &v) in values.iter().enumerate().take(total) {
            let row = i / w;
            let col = i - row * w;
            let out_idx = if rows.is_reversed() {
                (h - 1 - row) * w + col
            } else {
                i
            };
            let o = out_idx * 4;

            let masked = mask.is_some_and(|m| m.get(i).copied().unwrap_or(0) == 0);
            let px = if masked {
                self.masked_rgba
            } else {
                self.counted_rgba::<ZERO_WIDTH>(v, counts)
            };
            out[o..o + 4].copy_from_slice(&px);
        }
    }
}

/// `[u8; 1024]` is past the 32-element ceiling serde derives array impls up to,
/// so the table serializes as a byte string (or a number sequence, in a
/// self-describing format like JSON) and reads back from either.
///
/// Hand-written rather than derived, so unlike the rest of this crate's serde
/// surface it needs gating by hand too (#641).
#[cfg(feature = "serde")]
mod lut_bytes {
    use super::PALETTE_LUT_LEN;
    use serde::de::{Error as DeError, SeqAccess, Visitor};
    use serde::{Deserializer, Serializer};
    use std::fmt;

    pub(super) fn serialize<S: Serializer>(
        lut: &[u8; PALETTE_LUT_LEN],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(lut)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<[u8; PALETTE_LUT_LEN], D::Error> {
        struct LutVisitor;

        impl<'de> Visitor<'de> for LutVisitor {
            type Value = [u8; PALETTE_LUT_LEN];

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{PALETTE_LUT_LEN} colormap lookup-table bytes")
            }

            fn visit_bytes<E: DeError>(self, v: &[u8]) -> Result<Self::Value, E> {
                v.try_into().map_err(|_| E::invalid_length(v.len(), &self))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut lut = [0u8; PALETTE_LUT_LEN];
                for (i, slot) in lut.iter_mut().enumerate() {
                    *slot = seq
                        .next_element()?
                        .ok_or_else(|| A::Error::invalid_length(i, &self))?;
                }
                // A longer table is malformed, not a table with a tail to
                // ignore: silently truncating it would hand back colors the
                // sender did not mean.
                if seq.next_element::<u8>()?.is_some() {
                    return Err(A::Error::invalid_length(PALETTE_LUT_LEN + 1, &self));
                }
                Ok(lut)
            }
        }

        deserializer.deserialize_bytes(LutVisitor)
    }
}

/// Paint a row-major grid into an RGBA byte buffer suitable for
/// `ImageData`, coloring it with `colormap` (mirrored when `order` is
/// [`RampOrder::Reversed`]).
/// Each pixel is 4 bytes (`r, g, b, a`); masked or non-finite values render
/// as fully transparent (alpha = 0). When `min == max` (a constant field)
/// every present cell paints at LUT index 128, the middle of the ramp.
///
/// `scale` selects linear or log10 value→color mapping (see
/// [`scale_position`]); under [`ScaleMode::Log10`] a non-positive value has no
/// logarithm and paints transparent, exactly like a masked cell. `min`/`max`
/// are always the true (unlogged) display range, so the caller's colorbar
/// labels stay in data units.
///
/// Output length is `width * height * 4`. With [`RowOrder::Reversed`]
/// rows are emitted bottom-to-top — useful when the source grid scans
/// south-to-north but the canvas wants north-up.
///
/// A `values` or `mask` slice of the wrong length never panics; see
/// [`Palette::paint`] for what such a cell paints as.
///
/// A thin wrapper over [`Palette::build`] + [`Palette::paint`], kept because
/// most callers paint one grid once and never need the table back. Reach for
/// `Palette` directly when the table itself is the point — a GPU upload, or a
/// restyle that must not re-decode.
#[allow(clippy::too_many_arguments)]
pub fn paint_grid_rgba(
    values: &[f64],
    mask: Option<&[u8]>,
    width: u32,
    height: u32,
    min: f64,
    max: f64,
    rows: RowOrder,
    colormap: &Colormap,
    order: RampOrder,
    scale: ScaleMode,
) -> Vec<u8> {
    Palette::build(colormap, order, min, max, scale).paint(values, mask, width, height, rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A values or mask slice of the wrong length never panics, in a debug
    /// build or a release one (#845). A cell with no value or no mask entry
    /// paints as no data; entries past the grid are ignored.
    #[test]
    fn paint_tolerates_slices_of_the_wrong_length() {
        let viridis = Colormap::by_name("viridis").expect("the default colormap");
        let mut p = Palette::build(viridis, RampOrder::Forward, 0.0, 1.0, ScaleMode::Linear);
        // A visible no-data color, so a cell left as zero bytes cannot pass
        // for one painted as no data (#903): the default is all zeros.
        p.masked_rgba = [255, 0, 255, 128];
        let none = p.masked_rgba;
        let px = |buf: &[u8], i: usize| -> [u8; 4] { buf[i * 4..i * 4 + 4].try_into().unwrap() };

        // Three values for a 2x2 grid: the fourth cell has none.
        let short = p.paint(&[0.0, 0.5, 1.0], None, 2, 2, RowOrder::AsGiven);
        assert_eq!(short.len(), 16);
        assert_eq!(px(&short, 2), p.rgba(1.0));
        assert_eq!(px(&short, 3), none);

        // Six values: the two past the grid are ignored.
        let long = p.paint(
            &[0.0, 0.5, 1.0, 0.25, 9.0, 9.0],
            None,
            2,
            2,
            RowOrder::AsGiven,
        );
        assert_eq!(
            long,
            p.paint(&[0.0, 0.5, 1.0, 0.25], None, 2, 2, RowOrder::AsGiven)
        );

        // A short mask masks the cells it does not reach; a long one is cut.
        let short_mask = p.paint(
            &[0.0, 0.5, 1.0, 0.25],
            Some(&[1, 1]),
            2,
            2,
            RowOrder::AsGiven,
        );
        assert_eq!(px(&short_mask, 1), p.rgba(0.5));
        assert_eq!(px(&short_mask, 2), none);
        let long_mask = p.paint(
            &[0.0, 0.5, 1.0, 0.25],
            Some(&[1, 1, 1, 1, 0]),
            2,
            2,
            RowOrder::AsGiven,
        );
        assert_eq!(
            long_mask,
            p.paint(&[0.0, 0.5, 1.0, 0.25], None, 2, 2, RowOrder::AsGiven)
        );

        // And flipped, where the missing cell lands on the top row.
        let flipped = p.paint(&[0.0, 0.5, 1.0], None, 2, 2, RowOrder::Reversed);
        assert_eq!(px(&flipped, 1), none);
    }

    /// The counts come from the pass that paints, and the pixels are `paint`'s
    /// exactly: a present cell outside the domain takes the end color and is
    /// counted on its side, and a masked or non-finite one is not present.
    #[test]
    fn paint_counted_counts_the_cells_it_clamps() {
        let viridis = Colormap::by_name("viridis").expect("the default colormap");
        let p = Palette::build(viridis, RampOrder::Forward, 1.0, 2.0, ScaleMode::Linear);
        let values = [0.5, 1.0, 1.5, 2.0, 3.0, f64::NAN, 7.0, 1.2];
        let mask = [1, 1, 1, 1, 1, 1, 0, 1];
        let (rgba, counts) = p.paint_counted(&values, Some(&mask), 4, 2, RowOrder::AsGiven);
        assert_eq!(rgba, p.paint(&values, Some(&mask), 4, 2, RowOrder::AsGiven));
        assert_eq!(
            counts,
            PaintCounts {
                present: 6,
                below: 1,
                above: 1,
            }
        );
        // Clamped, not missing: the cell below paints the low end's color.
        assert_eq!(&rgba[0..4], &p.rgba(1.0));
        assert_eq!(&rgba[16..20], &p.rgba(2.0));

        // Under log10 a non-positive present cell paints as missing, so it is
        // present but neither below nor above: only clamped cells are.
        let log = Palette::build(viridis, RampOrder::Forward, 1.0, 100.0, ScaleMode::Log10);
        let (rgba, counts) = log.paint_counted(
            &[-1.0, 0.0, 0.5, 10.0, 1000.0],
            None,
            5,
            1,
            RowOrder::AsGiven,
        );
        assert_eq!(counts.present, 5);
        assert_eq!((counts.below, counts.above), (1, 1));
        assert_eq!(&rgba[0..4], &log.masked_rgba);

        // A constant field's zero-width domain has nothing outside it, even a
        // value a rounding error either side, which paints the middle too.
        let flat = Palette::build(viridis, RampOrder::Forward, 5.0, 5.0, ScaleMode::Linear);
        let off = [4.999_999_999_999_999, 5.0, 5.000_000_000_000_001];
        let (rgba, counts) = flat.paint_counted(&off, None, 3, 1, RowOrder::AsGiven);
        assert_eq!((counts.present, counts.below, counts.above), (3, 0, 0));
        assert_eq!(flat.count(off.iter().copied(), None), counts);
        for px in rgba.as_chunks::<4>().0 {
            assert_eq!(px, &flat.entry_rgba(128));
        }
    }

    #[test]
    fn count_is_the_counts_paint_counted_takes() {
        let viridis = Colormap::by_name("viridis").expect("the default colormap");
        let values = [0.5, 1.0, 1.5, 2.0, 3.0, f64::NAN, 7.0, 1.2, -4.0, 0.0];
        let mask = [1, 1, 1, 1, 1, 1, 0, 1, 1, 1];
        for (lo, hi, scale) in [
            (1.0, 2.0, ScaleMode::Linear),
            (1.0, 2.0, ScaleMode::Log10),
            (5.0, 5.0, ScaleMode::Linear),
        ] {
            let p = Palette::build(viridis, RampOrder::Forward, lo, hi, scale);
            let (_, painted) = p.paint_counted(&values, Some(&mask), 5, 2, RowOrder::AsGiven);
            assert_eq!(
                p.count(values, Some(&mask)),
                painted,
                "{scale:?} {lo}..{hi}"
            );
            let (_, unmasked) = p.paint_counted(&values, None, 5, 2, RowOrder::AsGiven);
            assert_eq!(p.count(values, None), unmasked, "{scale:?} {lo}..{hi}");
        }
        // A mask shorter than the values masks the cells it does not reach, as
        // the painter does.
        let p = Palette::build(viridis, RampOrder::Forward, 1.0, 2.0, ScaleMode::Linear);
        assert_eq!(p.count([0.0, 3.0, 1.5], Some(&[1])).present, 1);
    }

    /// The exact viridis LUT the renderer produced before the colormap registry
    /// existed: 11 anchors, linearly interpolated to 256 entries. Reproduced
    /// here from the pre-registry implementation so the default colormap's
    /// output is pinned against *this* code, not against itself.
    fn legacy_viridis_lut() -> [u8; 256 * 3] {
        const ANCHORS: [[f64; 3]; 11] = [
            [0.267004, 0.004874, 0.329415],
            [0.282623, 0.140926, 0.457517],
            [0.253935, 0.265254, 0.529983],
            [0.206756, 0.371758, 0.553117],
            [0.163625, 0.471133, 0.558148],
            [0.127568, 0.566949, 0.550556],
            [0.134692, 0.658636, 0.517649],
            [0.266941, 0.748751, 0.440573],
            [0.477504, 0.821444, 0.318195],
            [0.741388, 0.873449, 0.149561],
            [0.993248, 0.906157, 0.143936],
        ];
        let mut lut = [0u8; 256 * 3];
        let segs = (ANCHORS.len() - 1) as f64;
        for i in 0..256 {
            let t = i as f64 / 255.0;
            let mut seg = (t * segs).floor() as usize;
            if seg >= ANCHORS.len() - 1 {
                seg = ANCHORS.len() - 2;
            }
            let local_t = t * segs - seg as f64;
            let a = ANCHORS[seg];
            let b = ANCHORS[seg + 1];
            let r = a[0] + (b[0] - a[0]) * local_t;
            let g = a[1] + (b[1] - a[1]) * local_t;
            let bl = a[2] + (b[2] - a[2]) * local_t;
            lut[i * 3] = (r * 255.0).round().clamp(0.0, 255.0) as u8;
            lut[i * 3 + 1] = (g * 255.0).round().clamp(0.0, 255.0) as u8;
            lut[i * 3 + 2] = (bl * 255.0).round().clamp(0.0, 255.0) as u8;
        }
        lut
    }

    #[test]
    fn default_colormap_is_byte_identical_to_the_pre_registry_viridis() {
        // The registry must not have changed a single pixel of the default
        // render. Any drift in the generated anchors or the LUT builder shows
        // up here.
        assert_eq!(default_colormap().name(), "viridis");
        assert_eq!(
            default_colormap().lut(RampOrder::Forward).as_slice(),
            legacy_viridis_lut().as_slice()
        );
    }

    #[test]
    fn viridis_lut_has_canonical_endpoints() {
        let lut = default_colormap().lut(RampOrder::Forward);
        // First entry is canonical viridis dark-purple, last is
        // bright-yellow. Loose bounds — anchor stops + linear interp.
        assert!(lut[0] < 100 && lut[1] < 50 && lut[2] > 50, "viridis[0]");
        assert!(
            lut[765] > 200 && lut[766] > 200 && lut[767] < 80,
            "viridis[255]"
        );
    }

    #[test]
    fn viridis_function_clamps_out_of_range() {
        let lo = viridis(-5.0);
        let hi = viridis(5.0);
        let lut = default_colormap().lut(RampOrder::Forward);
        assert_eq!(lo, [lut[0], lut[1], lut[2]]);
        assert_eq!(hi, [lut[765], lut[766], lut[767]]);
    }

    #[test]
    fn every_registered_colormap_is_usable_and_distinct() {
        let all = colormaps();
        assert!(
            all.len() >= 8,
            "expected the full registry, got {}",
            all.len()
        );
        for c in all {
            // Name/label are populated and the name round-trips through lookup.
            assert!(!c.name().is_empty() && !c.label().is_empty());
            assert_eq!(
                Colormap::by_name(c.name()).map(|f| f.name()),
                Some(c.name())
            );
            // A colormap needs at least two anchors to interpolate between.
            assert!(c.anchors.len() >= 2, "{} has too few anchors", c.name());
            // The ramp must actually go somewhere: ends differ, or for a
            // cyclic map, whose ends meet by design, the middle differs from
            // them (`cyclic_maps_end_on_the_color_they_start_with`).
            let lut = c.lut(RampOrder::Forward);
            let far = if c.kind() == ColormapKind::Cyclic {
                &lut[384..387]
            } else {
                &lut[765..768]
            };
            assert_ne!(&lut[0..3], far, "{} goes nowhere", c.name());
        }
        // Every map paints a *different* ramp — a copy-paste slip in the
        // generated table would otherwise go unnoticed.
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert_ne!(
                    a.lut(RampOrder::Forward).as_slice(),
                    b.lut(RampOrder::Forward).as_slice(),
                    "{} and {} produce the same ramp",
                    a.name(),
                    b.name()
                );
            }
        }
    }

    #[test]
    fn reversing_mirrors_the_ramp_exactly() {
        for c in colormaps() {
            let fwd = c.lut(RampOrder::Forward);
            let rev = c.lut(RampOrder::Reversed);
            for i in 0..256 {
                let j = 255 - i;
                assert_eq!(
                    &fwd[i * 3..i * 3 + 3],
                    &rev[j * 3..j * 3 + 3],
                    "{} reversed entry {i}",
                    c.name()
                );
            }
        }
    }

    #[test]
    fn sample_agrees_with_the_lut_it_replaces() {
        // `sample` evaluates one entry instead of building the whole table; it
        // must still land on exactly the entry the table would have held, in
        // both directions, or a one-off lookup would disagree with the render.
        for c in colormaps() {
            for reversed in [RampOrder::Forward, RampOrder::Reversed] {
                let lut = c.lut(reversed);
                for i in 0..256 {
                    let t = i as f64 / 255.0;
                    assert_eq!(
                        c.sample(t, reversed),
                        [lut[i * 3], lut[i * 3 + 1], lut[i * 3 + 2]],
                        "{} entry {i} (reversed={reversed:?})",
                        c.name()
                    );
                }
            }
            // Out-of-range inputs clamp to the ends rather than panicking.
            assert_eq!(
                c.sample(-1.0, RampOrder::Forward),
                c.sample(0.0, RampOrder::Forward)
            );
            assert_eq!(
                c.sample(2.0, RampOrder::Forward),
                c.sample(1.0, RampOrder::Forward)
            );
        }
    }

    #[test]
    fn unknown_colormap_name_is_rejected() {
        assert!(Colormap::by_name("jet").is_none());
        assert!(Colormap::by_name("").is_none());
        assert!(Colormap::by_name("Viridis").is_none(), "names are exact");
    }

    #[test]
    fn grayscale_is_a_neutral_ramp() {
        // A property the data must satisfy: every grayscale entry has r == g == b
        // and the ramp climbs from black to white.
        let gs = Colormap::by_name("grayscale").expect("grayscale is registered");
        let lut = gs.lut(RampOrder::Forward);
        for i in 0..256 {
            let (r, g, b) = (lut[i * 3], lut[i * 3 + 1], lut[i * 3 + 2]);
            assert!(r == g && g == b, "grayscale entry {i} is not neutral");
        }
        assert_eq!(&lut[0..3], &[0, 0, 0]);
        assert_eq!(&lut[765..768], &[255, 255, 255]);
    }

    #[test]
    fn diverging_maps_are_light_in_the_middle_and_saturated_at_the_ends() {
        // What makes a diverging map diverging: a near-neutral midpoint with
        // two distinct, saturated ends. Pins the kind tag against the data.
        for c in colormaps()
            .iter()
            .filter(|c| c.kind() == ColormapKind::Diverging)
        {
            let lut = c.lut(RampOrder::Forward);
            let spread = |i: usize| {
                let (r, g, b) = (
                    lut[i * 3] as i32,
                    lut[i * 3 + 1] as i32,
                    lut[i * 3 + 2] as i32,
                );
                r.max(g).max(b) - r.min(g).min(b)
            };
            let mid = spread(128);
            assert!(
                mid < 40,
                "{} midpoint should be near-neutral, channel spread {mid}",
                c.name()
            );
            assert!(
                spread(0) > mid && spread(255) > mid,
                "{} ends should be more saturated than its midpoint",
                c.name()
            );
        }
    }

    #[test]
    fn cyclic_maps_end_on_the_color_they_start_with() {
        // What makes a cyclic map cyclic: the step from the last entry back to
        // the first is no bigger than a step between two neighbors, so the
        // top of the range sits beside the bottom. Pins the kind tag against
        // the data, and holds that the registry has one (#1972).
        let cyclic: Vec<_> = colormaps()
            .iter()
            .filter(|c| c.kind() == ColormapKind::Cyclic)
            .collect();
        assert!(!cyclic.is_empty(), "the registry offers a cyclic map");
        for c in cyclic {
            let lut = c.lut(RampOrder::Forward);
            let step = |a: usize, b: usize| {
                (0..3)
                    .map(|ch| (i32::from(lut[a * 3 + ch]) - i32::from(lut[b * 3 + ch])).abs())
                    .max()
                    .unwrap_or(0)
            };
            let largest_neighbor_step = (0..255).map(|i| step(i, i + 1)).max().unwrap_or(0);
            assert!(
                step(255, 0) <= largest_neighbor_step,
                "{}: the wrap from entry 255 to 0 steps {} channel levels, more than \
                 any neighbor step ({largest_neighbor_step})",
                c.name(),
                step(255, 0)
            );
            // And it is a ramp, not a constant: the far side of the circle
            // is a different color.
            assert!(step(0, 128) > 4 * largest_neighbor_step, "{}", c.name());
        }
    }

    #[test]
    fn css_stops_are_sampled_from_the_lut_that_paints_the_grid() {
        // The legend's whole job is to show the ramp the image was painted
        // with, so every stop must come from that exact LUT.
        let c = Colormap::by_name("plasma").expect("registered");
        for reversed in [RampOrder::Forward, RampOrder::Reversed] {
            let stops = c.css_stops(33, reversed);
            let lut = c.lut(reversed);
            assert_eq!(stops.len(), 33);
            for (i, stop) in stops.iter().enumerate() {
                let idx = (i as f64 / 32.0 * 255.0).round() as usize;
                assert_eq!(
                    stop,
                    &format!(
                        "#{:02x}{:02x}{:02x}",
                        lut[idx * 3],
                        lut[idx * 3 + 1],
                        lut[idx * 3 + 2]
                    ),
                    "stop {i} (reversed={reversed:?})"
                );
            }
        }
        // Reversing swaps the ends of the legend, which is what the user sees.
        let fwd = c.css_stops(33, RampOrder::Forward);
        let rev = c.css_stops(33, RampOrder::Reversed);
        assert_eq!(rev[0], fwd[32]);
        assert_eq!(rev[32], fwd[0]);
        // A degenerate request must not divide by zero.
        assert_eq!(c.css_stops(1, RampOrder::Forward).len(), 1);
    }

    #[test]
    fn min_max_skips_nulls_and_nonfinite() {
        let it = vec![
            None,
            Some(1.0),
            Some(2.0),
            None,
            Some(3.0),
            Some(f64::NAN),
            Some(-1.0),
        ];
        let out = min_max_ignoring_mask(it).expect("some present");
        assert_eq!(out.0, -1.0);
        assert_eq!(out.1, 3.0);
    }

    #[test]
    fn min_max_returns_none_when_all_masked() {
        let it: Vec<Option<f64>> = vec![None, None];
        assert!(min_max_ignoring_mask(it).is_none());
    }

    #[test]
    fn paint_grid_rgba_emits_transparent_for_masked() {
        let values = vec![10.0, 20.0, 30.0, 40.0];
        let mask = vec![1u8, 0, 1, 1];
        let out = paint_grid_rgba(
            &values,
            Some(&mask),
            2,
            2,
            10.0,
            40.0,
            RowOrder::AsGiven,
            default_colormap(),
            RampOrder::Forward,
            ScaleMode::Linear,
        );
        assert_eq!(out.len(), 16);
        // Pixel 1 is masked → fully transparent.
        assert_eq!(&out[4..8], &[0, 0, 0, 0]);
        // Pixel 0 should be the LUT[0] viridis color with alpha 255.
        assert_eq!(out[3], 255);
    }

    #[test]
    fn paint_grid_rgba_honors_the_chosen_colormap_and_reverse() {
        let values = vec![0.0, 1.0];
        let paint = |name: &str, reversed: RampOrder| {
            let c = Colormap::by_name(name).expect("registered");
            paint_grid_rgba(
                &values,
                None,
                2,
                1,
                0.0,
                1.0,
                RowOrder::AsGiven,
                c,
                reversed,
                ScaleMode::Linear,
            )
        };
        let viridis = paint("viridis", RampOrder::Forward);
        let turbo = paint("turbo", RampOrder::Forward);
        assert_ne!(
            viridis, turbo,
            "a different colormap must paint differently"
        );

        // Reversed viridis paints the low cell with what the forward map paints
        // the high cell, and vice versa.
        let reversed = paint("viridis", RampOrder::Reversed);
        assert_eq!(&reversed[0..3], &viridis[4..7]);
        assert_eq!(&reversed[4..7], &viridis[0..3]);
    }

    #[test]
    fn paint_grid_rgba_returns_empty_for_zero_dims() {
        let out = paint_grid_rgba(
            &[],
            None,
            0,
            10,
            0.0,
            1.0,
            RowOrder::AsGiven,
            default_colormap(),
            RampOrder::Forward,
            ScaleMode::Linear,
        );
        assert!(out.is_empty());
        let out = paint_grid_rgba(
            &[],
            None,
            10,
            0,
            0.0,
            1.0,
            RowOrder::AsGiven,
            default_colormap(),
            RampOrder::Forward,
            ScaleMode::Linear,
        );
        assert!(out.is_empty());
    }

    #[test]
    fn paint_grid_rgba_flip_y_inverts_rows() {
        let values = vec![1.0, 2.0, 3.0, 4.0];
        let unflipped = paint_grid_rgba(
            &values,
            None,
            2,
            2,
            1.0,
            4.0,
            RowOrder::AsGiven,
            default_colormap(),
            RampOrder::Forward,
            ScaleMode::Linear,
        );
        let flipped = paint_grid_rgba(
            &values,
            None,
            2,
            2,
            1.0,
            4.0,
            RowOrder::Reversed,
            default_colormap(),
            RampOrder::Forward,
            ScaleMode::Linear,
        );
        // Top-left of flipped == row 1, col 0 of unflipped (= source pixel 2).
        // We can verify by checking that the bytes differ as expected.
        assert_ne!(unflipped, flipped);
        // Verify symmetry: flipping twice returns the original layout.
        // (Re-paint flipped values from `unflipped`-derived row-order.)
        // Simpler check: the alpha byte of the top-left flipped pixel is
        // still 255 (it's a present cell).
        assert_eq!(flipped[3], 255);
    }

    /// The public transform is the rule `scale_position` applies: a shader
    /// host that transforms with it and then rebases agrees with the painter.
    #[test]
    fn transform_is_the_rule_scale_position_rebases() {
        assert_eq!(ScaleMode::Linear.transform(-3.5), Some(-3.5));
        assert_eq!(ScaleMode::Log10.transform(100.0), Some(2.0));
        assert_eq!(ScaleMode::Log10.transform(0.0), None);
        assert_eq!(ScaleMode::Log10.transform(-1.0), None);
        for scale in [ScaleMode::Linear, ScaleMode::Log10] {
            assert_eq!(scale.transform(f64::NAN), None);
            assert_eq!(scale.transform(f64::INFINITY), None);
            let (t0, t1) = transformed_domain(1.0, 1000.0, scale);
            for v in [0.5, 1.0, 7.0, 999.0, 5000.0] {
                let rebased = scale
                    .transform(v)
                    .map(|tv| ((tv - t0) / (t1 - t0)).clamp(0.0, 1.0));
                assert_eq!(rebased, scale_position(v, 1.0, 1000.0, scale), "{v}");
            }
        }
    }

    /// A logarithmic scale is the one with no place for a non-positive value,
    /// which is what a color-range rule refuses on it.
    #[test]
    fn a_logarithmic_scale_is_the_one_with_no_place_below_zero() {
        for scale in [ScaleMode::Linear, ScaleMode::Log10] {
            assert_eq!(
                scale.is_logarithmic(),
                scale.transform(0.0).is_none(),
                "{scale:?}"
            );
        }
        assert!(ScaleMode::Log10.is_logarithmic());
        assert!(!ScaleMode::Linear.is_logarithmic());
    }

    #[test]
    fn scale_position_linear_matches_the_old_formula() {
        // Linear must be byte-for-byte the mapping the renderer always used:
        // evenly spaced, clamped, non-finite → None. A constant field moved
        // from 0.0 to the middle in #2669; see below.
        assert_eq!(scale_position(0.0, 0.0, 10.0, ScaleMode::Linear), Some(0.0));
        assert_eq!(scale_position(5.0, 0.0, 10.0, ScaleMode::Linear), Some(0.5));
        assert_eq!(
            scale_position(10.0, 0.0, 10.0, ScaleMode::Linear),
            Some(1.0)
        );
        // Out of range clamps to the ends.
        assert_eq!(
            scale_position(-3.0, 0.0, 10.0, ScaleMode::Linear),
            Some(0.0)
        );
        assert_eq!(
            scale_position(99.0, 0.0, 10.0, ScaleMode::Linear),
            Some(1.0)
        );
        // A zero-width range → the middle, never a divide-by-zero (#2669),
        // for a value on it or a rounding error either side of it.
        assert_eq!(scale_position(7.0, 7.0, 7.0, ScaleMode::Linear), Some(0.5));
        for v in [6.999_999_999_999_999, 7.000_000_000_000_001] {
            assert_eq!(scale_position(v, 7.0, 7.0, ScaleMode::Linear), Some(0.5));
        }
        // An inverted range, which callers refuse, keeps the low end.
        assert_eq!(scale_position(7.0, 8.0, 6.0, ScaleMode::Linear), Some(0.0));
        // Non-finite has no place on the ramp.
        assert_eq!(scale_position(f64::NAN, 0.0, 10.0, ScaleMode::Linear), None);
    }

    #[test]
    fn scale_position_log10_spreads_decades_evenly() {
        // Over [1, 100] the midpoint in log space is 10 (one decade up), not 50.
        assert_eq!(scale_position(1.0, 1.0, 100.0, ScaleMode::Log10), Some(0.0));
        assert_eq!(
            scale_position(10.0, 1.0, 100.0, ScaleMode::Log10),
            Some(0.5)
        );
        assert_eq!(
            scale_position(100.0, 1.0, 100.0, ScaleMode::Log10),
            Some(1.0)
        );
        // A positive value below/above the range clamps, it does not vanish.
        assert_eq!(scale_position(0.1, 1.0, 100.0, ScaleMode::Log10), Some(0.0));
        assert_eq!(
            scale_position(1000.0, 1.0, 100.0, ScaleMode::Log10),
            Some(1.0)
        );
    }

    #[test]
    fn scale_position_log10_drops_non_positive_and_non_finite() {
        // No logarithm for zero or negatives → missing.
        assert_eq!(scale_position(0.0, 1.0, 100.0, ScaleMode::Log10), None);
        assert_eq!(scale_position(-5.0, 1.0, 100.0, ScaleMode::Log10), None);
        assert_eq!(scale_position(f64::NAN, 1.0, 100.0, ScaleMode::Log10), None);
        // Zero-width log range (min == max) → the middle, no divide-by-zero.
        assert_eq!(scale_position(4.0, 4.0, 4.0, ScaleMode::Log10), Some(0.5));
    }

    #[test]
    fn paint_grid_rgba_log10_paints_known_indices() {
        // A row of exact decades over [1, 100] lands on LUT entries 0, 128, 255
        // under log10 — the acceptance case: known grid → expected colors.
        let values = vec![1.0, 10.0, 100.0];
        let out = paint_grid_rgba(
            &values,
            None,
            3,
            1,
            1.0,
            100.0,
            RowOrder::AsGiven,
            default_colormap(),
            RampOrder::Forward,
            ScaleMode::Log10,
        );
        let lut = default_colormap().lut(RampOrder::Forward);
        let expect = |idx: usize| [lut[idx * 3], lut[idx * 3 + 1], lut[idx * 3 + 2], 255];
        assert_eq!(&out[0..4], &expect(0));
        assert_eq!(&out[4..8], &expect(128));
        assert_eq!(&out[8..12], &expect(255));

        // The same grid under linear does *not* put 10 at the midpoint — proving
        // the mode actually changes the mapping rather than being a no-op.
        let linear = paint_grid_rgba(
            &values,
            None,
            3,
            1,
            1.0,
            100.0,
            RowOrder::AsGiven,
            default_colormap(),
            RampOrder::Forward,
            ScaleMode::Linear,
        );
        assert_ne!(&linear[4..8], &out[4..8], "10 maps differently under log10");
    }

    #[test]
    fn paint_grid_rgba_log10_paints_non_positive_transparent() {
        // Zero and negative cells have no logarithm and must paint fully
        // transparent, exactly like a masked cell — positives still color.
        let values = vec![0.0, -3.0, 10.0];
        let out = paint_grid_rgba(
            &values,
            None,
            3,
            1,
            1.0,
            100.0,
            RowOrder::AsGiven,
            default_colormap(),
            RampOrder::Forward,
            ScaleMode::Log10,
        );
        assert_eq!(&out[0..4], &[0, 0, 0, 0], "zero → transparent");
        assert_eq!(&out[4..8], &[0, 0, 0, 0], "negative → transparent");
        assert_eq!(out[11], 255, "the positive cell is still painted");
    }

    #[test]
    fn scale_mode_wire_tags_round_trip() {
        assert_eq!(ScaleMode::Linear.as_str(), "linear");
        assert_eq!(ScaleMode::Log10.as_str(), "log10");
        assert_eq!(ScaleMode::default(), ScaleMode::Linear);
    }
}
