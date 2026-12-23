//! Whether two fields line up cell for cell, the precondition of every
//! operation that pairs two value arrays element by element.
//!
//! Two operations ask it: combining two fields (`combine`, behind `analysis`)
//! and drawing vector arrows from a u and a v field
//! (`render::vector_polylines`, behind `render`). Each pairs cell `k` of one
//! array with cell `k` of the other, so each goes wrong in the same way when
//! the two rasters do not hold the same places, and both ask the same function
//! (#793). It lives here rather than in `combine` so that a build with only
//! `render` still has it.
//!
//! The `combine` module docs say why the gate compares the geometry rather
//! than a flat key, and which properties travel beside it.
//!
//! A u and a v field must also agree on the frame their components are in,
//! which [`component_frame`] decides (#805). That is a property of the two
//! messages rather than of their cells, so it is a second question beside
//! [`aligned`], asked after it.

use fieldglass_core::GridGeometry;

use crate::api::{describe_unstructured, unstructured_differences};
use crate::error::Error;
use crate::render::Source;

/// Whether two sources hold their cells in the same places, and if not, which
/// property says so.
///
/// A refusal is [`Error::Unsupported`] rather than [`Error::InvalidOption`]:
/// nothing the caller passed is out of range: these are two perfectly good
/// fields that this operation is not defined over.
///
/// The scan compared is each source's decoded one ([`Source::scan`]), so a
/// message stored column-major, which the reader transposes, lines up with a
/// row-major message on the same grid (#792).
///
/// # Errors
///
/// [`Error::Unsupported`] when the raster shape, the scan order or the grid
/// differ, naming which.
pub fn aligned(a: &Source<'_>, b: &Source<'_>) -> Result<(), Error> {
    if (a.ni, a.nj) != (b.ni, b.nj) {
        return Err(mismatch(
            "raster shape",
            &format!("{}x{}", a.ni, a.nj),
            &format!("{}x{}", b.ni, b.nj),
        ));
    }
    if a.scan != b.scan {
        return Err(mismatch(
            "scan order",
            &scan_label(a.scan),
            &scan_label(b.scan),
        ));
    }
    // A source whose geometry did not resolve is refused, whichever side it is
    // on and whatever the other side is. Combining is an element-wise walk that
    // needs no geometry of its own, but "these two rasters hold their cells in
    // the same places" is a claim about geometry, and a host that could not
    // state one cannot make it.
    //
    // Until #574 two unresolved sources combined when they had failed for the
    // *same* reason. That arm existed for one host: `fieldglass-napi` rebuilt
    // each geometry out of a flat DTO, its rebuilder refused grids
    // `GridGeometry::from` accepts, and the characterization golden differenced
    // those grids. It was weaker than the key it replaced — a refusal names the
    // field, not its value, so two §3.20 grids both stating `Dx = 0` over
    // different places read alike. The addon now carries the geometry the
    // readers build, so every host hands over an `Ok` here and the arm had no
    // caller left. A raster no coordinates place is `Ok(Unsupported)`, which
    // compares by its label and still combines with itself.
    //
    // A grid a reader *declined* is `Ok(Unsupported)` too, under its family's
    // name, and the same hazard came back with it: two §3.30 grids on a
    // zero-radius Earth read alike whatever their first points (#962). So a
    // declined grid carries a fingerprint of the parameters its file declares,
    // and `==` compares that as well: the same message twice still combines,
    // and two that declare different grids do not.
    match (&a.geometry, &b.geometry) {
        (Ok(ga), Ok(gb)) if same_grid(ga, gb) => Ok(()),
        // Two declined grids of one family describe alike, since neither has
        // a shape or a plane to show, so say what differs in words.
        (Ok(ga), Ok(gb))
            if ga
                .declined_family()
                .is_some_and(|f| gb.declined_family() == Some(f)) =>
        {
            Err(Error::unsupported(format!(
                "the two fields declare different {} grids, and neither could be placed, \
                     so they cannot be combined",
                ga.label()
            )))
        }
        // Two §3.101 grids name themselves by four numbers (ADR-0019 D3), so
        // the refusal names the ones that differ rather than two equal labels.
        (Ok(GridGeometry::Unstructured(x)), Ok(GridGeometry::Unstructured(y))) => Err(mismatch(
            &unstructured_differences(x, y).join(", "),
            &describe_unstructured(x),
            &describe_unstructured(y),
        )),
        (Ok(ga), Ok(gb)) => Err(mismatch("grid", &describe(ga), &describe(gb))),
        (ga, gb) => Err(mismatch("grid", &side(ga), &side(gb))),
    }
}

/// One side of a grid mismatch, placed or not.
fn side(geometry: &Result<&GridGeometry, Error>) -> String {
    match geometry {
        Ok(g) => describe(g),
        Err(e) => unplaceable(e),
    }
}

/// Whether two geometries place their cells identically.
///
/// `==` for every family but one. A [`GridGeometry::Lookup`] is a list of cell
/// centers, and two things about its derived `PartialEq` make it the wrong
/// question here:
///
/// * **A center the source left as a fill value is stored as `NaN`** so the
///   indices stay aligned (see `SpatialIndex`), and `NaN != NaN` — so such an
///   index does not equal *itself* rebuilt from the same file. A swath granule
///   marks the fields of view that saw no Earth, so this is the ordinary case
///   for one, not a corrupt one, and it would have refused every difference map
///   over such a granule including a field against itself. No committed
///   curvilinear fixture has a fill-valued coordinate, which is why the
///   characterization golden does not see it.
/// * **It is `O(n)` and reads about 28 MB at a million cells**, which
///   `SpatialIndex`'s own documentation says does not belong on a per-repaint
///   path — and a combined probe runs this on every mouse move.
///
/// [`SpatialIndex::fingerprint`](fieldglass_core::SpatialIndex::fingerprint)
/// answers both: it is the key that type nominates for exactly this, and it
/// normalizes `NaN` so an excluded cell hashes consistently. The pointer check
/// in front of it is the common case — a host caching one index per coordinate
/// pair hands the same borrow twice — and makes it free there.
///
/// A `Lookup` grid is compared by a 64-bit hash of its centers, dimensions and
/// cutoff, so a collision is possible in principle. A false match lets a render
/// or a pixel probe go through a plan made for another grid: a stale picture,
/// or a probe naming the wrong cell and value. At 64 bits that is not a case
/// to plan for, but it is not harmless.
pub fn same_grid(a: &GridGeometry, b: &GridGeometry) -> bool {
    if std::ptr::eq(a, b) {
        return true;
    }
    match (a, b) {
        (GridGeometry::Lookup(x), GridGeometry::Lookup(y)) => x.fingerprint() == y.fingerprint(),
        _ => a == b,
    }
}

/// Which way a vector's two components run (#1075): east and north, or along
/// the grid's own axes.
///
/// GRIB states it per message (GRIB1 GDS octet 17 bit 5, GRIB2 Flag Table 3.3
/// bit 5), which
/// [`MessageInfo::component_frame`](crate::MessageInfo::component_frame) reads. What
/// [`component_frame`] and the `render::VectorOptions::component_frame` field
/// take in place of the `grid_relative` booleans they took before. A
/// JavaScript host sends it by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ComponentFrame {
    /// `u` runs east and `v` north, at every cell. The default.
    #[default]
    EarthRelative,
    /// `u` runs along the grid's `x` axis and `v` along its `y` axis, which
    /// on a projected grid turn away from east and north by the grid's
    /// convergence angle. HRRR and NAM state this.
    GridRelative,
}

crate::vocabulary::option_vocabulary!(ComponentFrame, "component frame", [
    EarthRelative => "earth_relative",
    GridRelative => "grid_relative",
]);

impl ComponentFrame {
    /// Whether the components run along the grid's axes.
    #[must_use]
    pub fn is_grid_relative(self) -> bool {
        match self {
            ComponentFrame::EarthRelative => false,
            ComponentFrame::GridRelative => true,
        }
    }

    /// The frame a variable's CF `standard_name` states, as GRIB's flag states
    /// a message's (#1048): grid-relative for a component along the grid's
    /// axes (`x_wind`, `sea_water_y_velocity`, `grid_eastward_wind`),
    /// earth-relative for an `eastward_*` or `northward_*` one, and `None` for
    /// a name that is not a component. What [`component_frame`] takes for a
    /// variable.
    ///
    /// ```
    /// use fieldglass::ComponentFrame;
    ///
    /// assert_eq!(ComponentFrame::of_standard_name("x_wind"), Some(ComponentFrame::GridRelative));
    /// assert_eq!(ComponentFrame::of_standard_name("eastward_wind"), Some(ComponentFrame::EarthRelative));
    /// assert_eq!(ComponentFrame::of_standard_name("air_temperature"), None);
    /// ```
    #[must_use]
    pub fn of_standard_name(name: &str) -> Option<ComponentFrame> {
        fieldglass_core::vector_pair::standard_name_along_grid(name).map(|grid| {
            if grid {
                ComponentFrame::GridRelative
            } else {
                ComponentFrame::EarthRelative
            }
        })
    }

    /// How a refusal names the frame.
    fn label(self) -> &'static str {
        match self {
            ComponentFrame::EarthRelative => "earth-relative",
            ComponentFrame::GridRelative => "grid-relative",
        }
    }
}

impl crate::MessageInfo {
    /// The component frame this message states, from
    /// [`uv_relative_to_grid`](Self::uv_relative_to_grid): `None` where it
    /// states none, as for every NetCDF and Zarr variable.
    #[must_use]
    pub fn component_frame(&self) -> Option<ComponentFrame> {
        self.uv_relative_to_grid.map(|grid| {
            if grid {
                ComponentFrame::GridRelative
            } else {
                ComponentFrame::EarthRelative
            }
        })
    }
}

/// The component frame a u and a v field are drawn in, from the frame each
/// message states and the one a caller asks for.
///
/// GRIB states it per message (GRIB1 GDS octet 17 bit 5, GRIB2 Flag Table 3.3
/// bit 5): whether the components run along the grid's axes or east and
/// north. `render::VectorOptions::component_frame` is one frame for both, so a
/// grid-relative u and an earth-relative v, which [`aligned`] passes when they
/// share a grid, would have v rotated as if it ran along the grid and every
/// arrow drawn at the wrong bearing (#805). Such a pair is refused, whatever
/// `requested` says.
///
/// Otherwise `requested` is used as it stands, so a caller can still correct
/// a mislabeled file, and a caller that leaves it out gets the frame the pair
/// states rather than east and north. A message that states no frame (`None`)
/// takes the other's; neither stating one is earth-relative.
///
/// # Errors
///
/// [`Error::Unsupported`] when both messages state a frame and they differ.
pub fn component_frame(
    u: Option<ComponentFrame>,
    v: Option<ComponentFrame>,
    requested: Option<ComponentFrame>,
) -> Result<ComponentFrame, Error> {
    if let (Some(a), Some(b)) = (u, v)
        && a != b
    {
        return Err(Error::unsupported(format!(
            "u and v cannot be drawn as one vector: their component frame differs \
                 (u: {}, v: {})",
            a.label(),
            b.label()
        )));
    }
    Ok(requested.or(u).or(v).unwrap_or_default())
}

/// What a u/v pair's frame rests on (#2199): [`VectorFrame::basis`].
///
/// The file's own answer, whatever a caller asked for. A host offers a choice
/// of frame where the file does not state it plainly and
/// [`VectorFrame::note_on`] has a note, which is where the frame is in
/// question on the grid the arrows are drawn on (#1058). It keeps the choice
/// once its user has picked a frame: the answer to a requested frame has a
/// note only where u or v needed a repair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum FrameBasis {
    /// The file states it: a GRIB message by its resolution flag (GRIB1 GDS
    /// octet 17, GRIB2 Flag Table 3.3, bit 5), a variable by its CF
    /// `standard_name` or by the `GRIB_uvRelativeToGrid` attribute that
    /// cfgrib copies from the GRIB flag.
    Stated,
    /// The file states none, and the convention of the model that wrote it
    /// gives one: WRF output, whose winds run along the model grid.
    Convention,
    /// The file states it, but one of u and v states it in a way that
    /// needed a repair: a `standard_name` of `eastward_wind` beside a
    /// `GRIB_uvRelativeToGrid = 1`, as cfgrib writes a converted HRRR or NAM
    /// file, where the GRIB attribute is followed; or a
    /// `GRIB_uvRelativeToGrid` that is not `0` or `1`, which is not read,
    /// beside a `standard_name` that states a frame.
    Repaired,
    /// Nothing states one, and east and north are assumed.
    Unstated,
}

impl FrameBasis {
    /// Every value, in declaration order: the vocabulary a host that declares
    /// the field by hand (the napi binding's TypeScript union) is held to.
    pub const ALL: &'static [Self] = &[
        Self::Stated,
        Self::Convention,
        Self::Repaired,
        Self::Unstated,
    ];

    /// The wire spelling, for a host that declares the field as a string:
    /// `"stated"`, `"convention"`, `"repaired"` or `"unstated"`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stated => "stated",
            Self::Convention => "convention",
            Self::Repaired => "repaired",
            Self::Unstated => "unstated",
        }
    }
}

/// What one field says about its components' frame, as
/// [`VectorFrame::resolve`] reads it.
// A build with BUFR alone reads no frame from any field.
#[cfg_attr(
    not(any(
        feature = "grib1",
        feature = "grib2",
        feature = "netcdf",
        feature = "zarr",
        feature = "geotiff"
    )),
    allow(dead_code)
)]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct FrameStatement {
    /// The frame the field states, or the one followed where it states two.
    pub(crate) stated: Option<ComponentFrame>,
    /// Where it states none, the frame the convention of the model that
    /// wrote it gives, and which convention that is, worded for a note.
    pub(crate) convention: Option<(ComponentFrame, &'static str)>,
    /// What was wrong with the statement and how it was read, worded for a
    /// note: two attributes that disagree, or one that cannot be read.
    pub(crate) repair: Option<String>,
}

// A build with BUFR alone reads no frame from any field.
#[cfg_attr(
    not(any(
        feature = "grib1",
        feature = "grib2",
        feature = "netcdf",
        feature = "zarr",
        feature = "geotiff"
    )),
    allow(dead_code)
)]
impl FrameStatement {
    /// A field that states `frame`, or nothing.
    pub(crate) fn stated(frame: Option<ComponentFrame>) -> Self {
        Self {
            stated: frame,
            ..Self::default()
        }
    }
}

/// The frame a u/v pair's arrows are drawn in, and what it rests on (#2199):
/// [`Session::vector_frame`](crate::Session::vector_frame)'s answer.
///
/// [`frame`](Self::frame) is what goes into
/// `render::VectorOptions::component_frame`. [`basis`](Self::basis) is the
/// file's own answer, and [`note_on`](Self::note_on) is what a host says
/// beside arrows whose frame the file does not plainly state, where the
/// frame is in question on their grid. A host offers the user a choice of
/// frame where the basis is not [`FrameBasis::Stated`] and there is a note,
/// and keeps the choice once the user has picked a frame: the answer to a
/// requested frame has a note only where u or v needed a repair.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct VectorFrame {
    frame: ComponentFrame,
    basis: FrameBasis,
    requested: bool,
    note: Option<String>,
}

impl VectorFrame {
    /// The frame a pair is drawn in, from what each field states and what a
    /// caller asked for.
    ///
    /// A stated frame comes first: when both fields state one and the two
    /// differ, the pair is refused, as [`component_frame`] refuses it, and
    /// otherwise the one stated is used for both. With neither stating one,
    /// a model convention is used where one applies, and east and north
    /// otherwise. `requested` replaces the frame, never the basis.
    ///
    /// `names` are how the note names u and v.
    #[cfg_attr(
        not(any(
            feature = "grib1",
            feature = "grib2",
            feature = "netcdf",
            feature = "zarr",
            feature = "geotiff"
        )),
        allow(dead_code)
    )]
    pub(crate) fn resolve(
        (u, v): (&FrameStatement, &FrameStatement),
        names: (&str, &str),
        requested: Option<ComponentFrame>,
    ) -> Result<Self, Error> {
        let mut parts: Vec<String> = Vec::new();
        for (statement, name) in [(u, names.0), (v, names.1)] {
            if let Some(repair) = &statement.repair {
                parts.push(format!("{name}: {repair}"));
            }
        }
        // A refusal names what was not read, so a reader can tell a frame
        // that differs from one an unreadable attribute left to another.
        let stated = component_frame(u.stated, v.stated, None).map_err(|mut refused| {
            if let Error::Unsupported { detail, .. } = &mut refused
                && !parts.is_empty()
            {
                detail.push_str(". ");
                detail.push_str(&parts.join(" "));
            }
            refused
        })?;
        let repaired = !parts.is_empty();
        let (frame, basis) = if u.stated.is_some() || v.stated.is_some() {
            let basis = if repaired {
                FrameBasis::Repaired
            } else {
                FrameBasis::Stated
            };
            (stated, basis)
        } else if let Some((frame, detail)) = u.convention.or(v.convention) {
            if requested.is_none() {
                parts.push(format!(
                    "The file does not say which way u and v run. {detail}, so that is \
                     how they are read."
                ));
            }
            (frame, FrameBasis::Convention)
        } else {
            if requested.is_none() {
                parts.push(
                    "The file does not say whether u and v run east and north or along \
                     the grid's axes."
                        .to_string(),
                );
            }
            (ComponentFrame::EarthRelative, FrameBasis::Unstated)
        };
        let frame = requested.unwrap_or(frame);
        if !parts.is_empty() {
            parts.push(drawn(frame, requested.is_some()).to_string());
        }
        Ok(Self {
            frame,
            basis,
            requested: requested.is_some(),
            note: (!parts.is_empty()).then(|| parts.join(" ")),
        })
    }

    /// The frame to draw the components in: the one the file states or its
    /// model's convention gives, east and north where neither does, or the
    /// one the caller asked for.
    #[must_use]
    pub fn frame(&self) -> ComponentFrame {
        self.frame
    }

    /// What the pair's own frame rests on, whatever the caller asked for.
    #[must_use]
    pub fn basis(&self) -> FrameBasis {
        self.basis
    }

    /// Whether [`frame`](Self::frame) is the one the caller asked for.
    #[must_use]
    pub fn is_requested(&self) -> bool {
        self.requested
    }

    /// What a host says beside the arrows when they are drawn on `geometry`:
    /// which frame was taken and why, when the file does not plainly state
    /// it.
    ///
    /// `None` on a latitude/longitude, Gaussian or Mercator grid and on a
    /// list of cells (an unstructured grid, placed or not), whatever the
    /// file states. On the first three the two frames draw the same arrows,
    /// and a list of cells has no axes for u and v to run along. Other grids
    /// where that holds may join them. A repair is not said there either;
    /// [`basis`](Self::basis) still reports it as [`FrameBasis::Repaired`].
    /// A grid this build cannot place keeps its note, though a host draws no
    /// arrows there.
    ///
    /// On any other grid, `Some` when u or v needed a repair (an attribute
    /// that disagrees with another or cannot be read), and, unless the
    /// caller asked for a frame, when the basis is
    /// [`FrameBasis::Convention`] or [`FrameBasis::Unstated`]; `None` when
    /// the file states the frame plainly. Worded for a reader, not for a
    /// caller to parse.
    #[must_use]
    pub fn note_on(&self, geometry: &GridGeometry) -> Option<&str> {
        if frame_not_in_question(geometry) {
            return None;
        }
        self.note.as_deref()
    }
}

/// How a note says which frame the arrows are drawn in.
fn drawn(frame: ComponentFrame, requested: bool) -> &'static str {
    match (frame, requested) {
        (ComponentFrame::EarthRelative, false) => "The arrows are drawn as east and north.",
        (ComponentFrame::GridRelative, false) => {
            "u and v are read along the grid's axes and turned to true north."
        }
        (ComponentFrame::EarthRelative, true) => {
            "The arrows are drawn as east and north, as asked."
        }
        (ComponentFrame::GridRelative, true) => {
            "u and v are read along the grid's axes, as asked, and turned to true north."
        }
    }
}

/// Whether nothing about a pair's frame is worth saying on `geometry`: its
/// `x` runs east and its `y` north at every cell, so that a grid-relative
/// pair and an earth-relative one draw the same arrows, or it is a list of
/// cells, whose indices run along no direction on the ground (#2299).
fn frame_not_in_question(geometry: &GridGeometry) -> bool {
    match geometry {
        GridGeometry::LatLon(_)
        | GridGeometry::Gaussian(_)
        | GridGeometry::Mercator(_)
        | GridGeometry::Unstructured(_) => true,
        GridGeometry::Lookup(_) => geometry
            .dims()
            .is_some_and(|(ni, nj)| crate::render::lists_cells(geometry, ni, nj)),
        _ => false,
    }
}

/// How a grid that would not resolve is named in a refusal.
fn unplaceable(e: &Error) -> String {
    format!("a grid that states no usable geometry ({})", e.message())
}

/// The refusal, in one spelling so both halves of the gate read alike.
fn mismatch(property: &str, a: &str, b: &str) -> Error {
    Error::unsupported(format!(
        "the two fields are on different grids and cannot be combined: their \
             {property} differs (A: {a}, B: {b})"
    ))
}

/// How a geometry is named in a refusal: its family, its raster shape, and
/// where it puts that raster.
///
/// Written out rather than `{g:?}` for two reasons, one of them measured. The
/// derived `Debug` is a Rust struct literal — `Lambert(LambertParams {
/// earth_radius_m: 6371229.0, .. })` — and this string reaches a VS Code error
/// toast and a browser console. It also drags `Debug` for eleven parameter
/// structs into the wasm bundle, which is 5,853 bytes of `-Oz` output measured
/// against binaryen 132 for a diagnostic nobody reads in that form.
///
/// The affine is what separates two grids of the same family in practice: it is
/// the origin and the signed step, so a moved grid and a coarser one both show
/// here. Two grids differing only in a projection constant — one cone's
/// standard parallel against another's — describe alike, and the refusal then
/// says only that their grids differ, which is true and is the case a `Debug`
/// dump would have served better. `plane_affine` is a cheap accessor, unlike
/// `lonlat_bbox`, which walks a projected perimeter 512 times an edge and has
/// no business on an error path.
///
/// A rotated grid's corners are the one pair here that are degrees of
/// something other than longitude and latitude, so they are labeled for the
/// frame they are in. Two COSMO grids differing only in their declared pole
/// then still describe alike — the accepted case above — but the string no
/// longer reads as a geographic position the field is nowhere near.
pub(crate) fn describe(g: &GridGeometry) -> String {
    let mut out = g.label().to_string();
    if let Some((ni, nj)) = g.dims() {
        out.push_str(&format!(" {ni}x{nj}"));
    }
    if let Some(a) = g.plane_affine() {
        let units = match (a.units, g) {
            (fieldglass_core::PlaneUnits::Degrees, GridGeometry::RotatedLatLon(_)) => {
                "deg (rotated frame)"
            }
            (fieldglass_core::PlaneUnits::Degrees, _) => "deg",
            (fieldglass_core::PlaneUnits::Metres, _) => "m",
            // A unit core adds later; the numbers still tell grids apart.
            _ => "(other units)",
        };
        out.push_str(&format!(" from ({}, {}) {units}", a.x0, a.y0));
        match (a.dx, a.dy) {
            (Some(dx), Some(dy)) => out.push_str(&format!(" by ({dx}, {dy})")),
            (Some(dx), None) => out.push_str(&format!(" by ({dx}, -)")),
            (None, Some(dy)) => out.push_str(&format!(" by (-, {dy})")),
            (None, None) => {}
        }
    }
    out
}

/// A scan order, as the three flags a host reads off a `Georef`.
fn scan_label(s: crate::api::Scan) -> String {
    format!(
        "iNegative={} jPositive={} jConsecutive={}",
        s.i_negative, s.j_positive, s.j_consecutive
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: Option<ComponentFrame> = Some(ComponentFrame::GridRelative);
    const E: Option<ComponentFrame> = Some(ComponentFrame::EarthRelative);

    /// A pair that states two frames is refused whatever the caller asks, and
    /// the refusal says which component is in which (#805).
    #[test]
    fn a_pair_stating_two_frames_is_refused() {
        for requested in [None, E, G] {
            let Err(Error::Unsupported { detail, .. }) = component_frame(G, E, requested) else {
                panic!("grid-relative u with earth-relative v was accepted");
            };
            assert!(
                detail.contains("(u: grid-relative, v: earth-relative)"),
                "{detail}"
            );
            let Err(Error::Unsupported { detail, .. }) = component_frame(E, G, requested) else {
                panic!("earth-relative u with grid-relative v was accepted");
            };
            assert!(
                detail.contains("(u: earth-relative, v: grid-relative)"),
                "{detail}"
            );
        }
    }

    /// Otherwise the caller's request wins, then the frame the pair states,
    /// then east and north.
    #[test]
    fn an_agreeing_pair_resolves_to_the_request_or_its_own_frame() {
        let cases = [
            // (u, v, requested, frame)
            (G, G, None, G),
            (E, E, None, E),
            (G, None, None, G),
            (None, G, None, G),
            (None, None, None, E),
            (G, G, E, E),
            (E, E, G, G),
            (None, None, G, G),
        ];
        for (u, v, requested, frame) in cases {
            assert_eq!(
                component_frame(u, v, requested).ok(),
                frame,
                "{u:?}/{v:?}/{requested:?}"
            );
        }
    }

    /// A repair is said beside arrows on a projected grid, and not on a grid
    /// whose axes run east and north, where it changes no arrow; the basis
    /// says it was repaired on both (#2299). The grids are built here: a
    /// fixture from another crate is not in this one's published package.
    #[test]
    fn a_repair_is_said_only_where_the_frame_is_in_question() {
        use fieldglass_core::{LambertParams, LatLonParams};
        let latlon = GridGeometry::LatLon(LatLonParams {
            ni: 8,
            nj: 4,
            lat_first: 40.0,
            lon_first: 0.0,
            lat_last: 20.0,
            lon_last: 20.0,
        });
        let lambert = GridGeometry::Lambert(LambertParams {
            earth_radius_m: 6_371_229.0,
            ni: 8,
            nj: 4,
            lat_first: 20.0,
            lon_first: -120.0,
            lad: 25.0,
            lov: -95.0,
            dx_metres: 12_000.0,
            dy_metres: 12_000.0,
            latin1: 25.0,
            latin2: 25.0,
        });
        let repaired = FrameStatement {
            repair: Some("its GRIB_uvRelativeToGrid is not 0 or 1, and is not read.".into()),
            ..FrameStatement::stated(E)
        };
        for requested in [None, G] {
            let frame = VectorFrame::resolve(
                (&repaired, &FrameStatement::default()),
                ("u", "v"),
                requested,
            )
            .expect("a frame");
            assert_eq!(frame.basis(), FrameBasis::Repaired);
            assert_eq!(frame.note_on(&latlon), None, "{requested:?}");
            let said = frame.note_on(&lambert).expect("a note");
            assert!(said.starts_with("u: its GRIB_uvRelativeToGrid"), "{said}");
        }
    }
}
