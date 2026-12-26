//! Arrows from two fields over an optional third (#2201): the checks, the
//! component frame and the pairing in one place, for every host.
//!
//! Before this the order of those steps lived in the Node addon alone, twice:
//! once for two messages and once for two slices. [`Session::vectors_lonlat`]
//! is the operation; [`Session::resolve_vector_pair`] is its first half on
//! its own, for a host that keeps decoded values and draws from them itself,
//! as the addon does, so it asks the same questions in the same order without
//! decoding twice.

use super::{Error, Session, SliceRequest};
use crate::api::Addressing;
use crate::api::{Dtype, Georef, VectorPairing};
use crate::render::Source;
use crate::{ComponentFrame, FrameBasis};

/// One field of a container, as a vector operation names it: a message of a
/// GRIB file, or one slice of a variable of a NetCDF file, a Zarr store or a
/// GeoTIFF (#2201).
///
/// On the wire it is what each holds: a message index, or a slice object
/// `{ variable, yDim, xDim, selection }`. Anything else is refused. The
/// two JavaScript hosts read it themselves, so their refusals name the
/// field; serde's, for a Rust caller reading JSON, says only that neither
/// form matched.
// `rename_all` has no variant names to case under `untagged`; it is stated
// so the casing is a decision, as on every wire type.
//
// `PartialEq` and not `Eq`, as `SliceRequest` is since its selection is
// typed (#1075). The variants are `#[non_exhaustive]` so a caller builds
// one through `message` or `slice` and reads it through `as_message` or
// `as_slice`, and a payload can change without a break.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(untagged, rename_all = "camelCase")]
#[non_exhaustive]
pub enum GridField {
    /// A message, by its index.
    #[non_exhaustive]
    Message(u32),
    /// A slice of a variable.
    #[non_exhaustive]
    Slice(SliceRequest),
}

impl GridField {
    /// Message `index`.
    #[must_use]
    pub fn message(index: u32) -> Self {
        Self::Message(index)
    }

    /// The slice `slice` names.
    #[must_use]
    pub fn slice(slice: SliceRequest) -> Self {
        Self::Slice(slice)
    }

    /// The message index, when this is a message; `None` for a slice.
    #[must_use]
    pub fn as_message(&self) -> Option<u32> {
        match self {
            Self::Message(index) => Some(*index),
            Self::Slice(_) => None,
        }
    }

    /// The slice, when this is one; `None` for a message.
    #[must_use]
    pub fn as_slice(&self) -> Option<&SliceRequest> {
        match self {
            Self::Slice(slice) => Some(slice),
            Self::Message(_) => None,
        }
    }
}

/// Two fields drawn as arrows, and how (#2201): `u` and `v`, the two
/// components, optionally `over`, the field the map colors, the spacing
/// between arrows and a component frame that overrides the one the pair
/// states.
///
/// The keys a JavaScript host sends are the Node addon's `projectVectors`
/// pair, `{ u, v, over?, spacing?, componentFrame? }`, and an unknown one is
/// refused. Build one in Rust with [`VectorPair::new`] and the `with_*`
/// setters.
// `PartialEq` and not `Eq`, for the reason `GridField` gives.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct VectorPair {
    /// The eastward component, or the one along the grid's `x` axis.
    u: GridField,
    /// The northward component, or the one along the grid's `y` axis.
    v: GridField,
    /// The field the map colors, which the arrows are drawn over. Given, `u`
    /// must line up with it cell for cell.
    #[serde(default)]
    over: Option<GridField>,
    /// An arrow every this many cells, along a row and down a column. Left
    /// out or `0`, about 24 arrows across the grid's long edge.
    #[serde(default)]
    spacing: Option<u32>,
    /// The frame the components are read in, in place of the one the pair
    /// states. Left out, the pair's own. An unknown name is refused, with the
    /// nearest suggested.
    #[serde(default, deserialize_with = "crate::vocabulary::named_opt")]
    #[cfg_attr(feature = "schema", schemars(with = "Option<ComponentFrame>"))]
    component_frame: Option<ComponentFrame>,
}

impl VectorPair {
    /// `u` and `v`, over no other field, at the automatic spacing, in the
    /// frame the pair states.
    #[must_use]
    pub fn new(u: GridField, v: GridField) -> Self {
        Self {
            u,
            v,
            over: None,
            spacing: None,
            component_frame: None,
        }
    }

    /// This pair drawn over `over`, the field the map colors.
    #[must_use]
    pub fn with_over(mut self, over: GridField) -> Self {
        self.over = Some(over);
        self
    }

    /// This pair with an arrow every `spacing` cells; `0` is the automatic
    /// spacing.
    #[must_use]
    pub fn with_spacing(mut self, spacing: u32) -> Self {
        self.spacing = Some(spacing);
        self
    }

    /// This pair read in `frame`, whatever frame it states.
    #[must_use]
    pub fn with_component_frame(mut self, frame: ComponentFrame) -> Self {
        self.component_frame = Some(frame);
        self
    }

    /// The `u` component's field.
    #[must_use]
    pub fn u(&self) -> &GridField {
        &self.u
    }

    /// The `v` component's field.
    #[must_use]
    pub fn v(&self) -> &GridField {
        &self.v
    }

    /// The field the map colors, when one was given.
    #[must_use]
    pub fn over(&self) -> Option<&GridField> {
        self.over.as_ref()
    }

    /// The spacing asked for, when one was.
    #[must_use]
    pub fn spacing(&self) -> Option<u32> {
        self.spacing
    }

    /// The component frame asked for, when one was.
    #[must_use]
    pub fn component_frame(&self) -> Option<ComponentFrame> {
        self.component_frame
    }
}

/// What [`Session::resolve_vector_pair`] answers for a pair that passed its
/// checks: the frame its components are read in, what that frame rests on,
/// and whether the two are a u/v pair.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ResolvedVectorPair {
    component_frame: ComponentFrame,
    frame_basis: FrameBasis,
    frame_note: Option<String>,
    pairing: VectorPairing,
}

impl ResolvedVectorPair {
    /// The frame the components are read in: the one asked for, or else the
    /// one the pair states or its model's convention gives, or else east and
    /// north ([`Session::vector_frame`]).
    #[must_use]
    pub fn component_frame(&self) -> ComponentFrame {
        self.component_frame
    }

    /// What the pair's own frame rests on, whatever was asked for (#2199):
    /// [`VectorFrame::basis`](crate::VectorFrame::basis).
    #[must_use]
    pub fn frame_basis(&self) -> FrameBasis {
        self.frame_basis
    }

    /// What a host says beside the arrows about their frame, when the file
    /// does not plainly state it and the frame is in question on `u`'s grid
    /// (#2199): [`VectorFrame::note_on`](crate::VectorFrame::note_on). Worded
    /// for a reader, not for a caller to parse.
    #[must_use]
    pub fn frame_note(&self) -> Option<&str> {
        self.frame_note.as_deref()
    }

    /// Whether the two are the components of one vector,
    /// [`Session::vector_pairing`]'s answer. Not a refusal: a pair that is
    /// not one is still drawn, and a host says so beside it.
    #[must_use]
    pub fn pairing(&self) -> VectorPairing {
        self.pairing
    }
}

/// Arrows placed on the Earth, for a host that draws them with its own map
/// (#2201): what [`Session::vectors_lonlat`] returns.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct LonLatVectors {
    /// One `[lon, lat, eastward, northward]` per arrow: where it starts, its
    /// longitude in `[-180, 180]`, and the flow there as east and north
    /// components in the field's own units, turned from the grid's axes for
    /// a grid-relative pair. In row order of the cells sampled.
    arrows: Vec<[f64; 4]>,
    /// The frame the components were read in. A grid-relative pair's arrows
    /// have been turned to east and north, and a host may say so.
    component_frame: ComponentFrame,
    /// What the pair's own frame rests on, whatever was asked for (#2199):
    /// stated by the file, given by its model's convention, stated after a
    /// repair, or not stated at all. A host offers a choice of frame where
    /// it is not `stated` and `frame_note` is set, which is where the frame
    /// is in question on this grid. It keeps the choice once its user has
    /// picked a frame: the answer to a requested frame has a note only where
    /// u or v needed a repair.
    frame_basis: FrameBasis,
    /// What a host says beside the arrows about their frame, or none: set
    /// when the file does not plainly state it and the frame is in question
    /// on `u`'s grid, which is not one such as a latitude/longitude grid or
    /// ICON's list of cells, where nothing is said
    /// ([`VectorFrame::note_on`](crate::VectorFrame::note_on) names the
    /// grids) (#2199). Worded for a reader, not for a caller to parse.
    frame_note: Option<String>,
    /// Whether the two are the components of one vector. The arrows are drawn
    /// whichever it is.
    pairing: VectorPairing,
}

impl LonLatVectors {
    /// One `[lon, lat, eastward, northward]` per arrow.
    #[must_use]
    pub fn arrows(&self) -> &[[f64; 4]] {
        &self.arrows
    }

    /// The frame the components were read in.
    #[must_use]
    pub fn component_frame(&self) -> ComponentFrame {
        self.component_frame
    }

    /// What the pair's own frame rests on, whatever was asked for (#2199).
    #[must_use]
    pub fn frame_basis(&self) -> FrameBasis {
        self.frame_basis
    }

    /// What a host says beside the arrows about their frame, or none
    /// (#2199). Worded for a reader, not for a caller to parse.
    #[must_use]
    pub fn frame_note(&self) -> Option<&str> {
        self.frame_note.as_deref()
    }

    /// Whether the two are the components of one vector.
    #[must_use]
    pub fn pairing(&self) -> VectorPairing {
        self.pairing
    }
}

/// Where one field's cells are, as a message or a slice is placed.
enum Placed {
    // Boxed: a `Georef` is some 350 bytes, a placed slice an `Arc`.
    Message(Box<Georef>),
    Slice(crate::PlacedSlice),
}

impl Placed {
    /// The placement as the alignment gate and the arrows read it.
    fn source(&self) -> Source<'_> {
        match self {
            Placed::Message(georef) => Source {
                geometry: Ok(&georef.geometry),
                ni: georef.ni.unwrap_or_default(),
                nj: georef.nj.unwrap_or_default(),
                scan: georef.scan,
                family: &georef.label,
                points_per_row: georef.points_per_row.as_deref(),
            },
            Placed::Slice(slice) => slice.source(),
        }
    }
}

impl Session {
    /// Arrows from the fields `pair` names, placed on the Earth (#2201): one
    /// `[lon, lat, eastward, northward]` for each cell the spacing samples,
    /// with the component frame they were read in and whether the two are a
    /// u/v pair.
    ///
    /// The steps are the ones the Node addon's `projectVectors` takes, in its
    /// order: `u` and `v` decoded, then [`resolve_vector_pair`]'s checks,
    /// frame and pairing, then the arrows. A grid-relative pair is turned to
    /// east and north at each cell, so a host drawing on its own map never
    /// needs the grid. The cells left out are those
    /// `render::vector_polylines` leaves out: a cell missing in either field,
    /// one whose components are not finite or are both zero, and one at a
    /// pole.
    ///
    /// [`resolve_vector_pair`]: Self::resolve_vector_pair
    ///
    /// # Errors
    ///
    /// [`Error::WrongAddressing`] for a field addressed as this container is
    /// not, before anything is read. Then a decode refusal of `u` or `v`,
    /// then each refusal of
    /// [`resolve_vector_pair`](Self::resolve_vector_pair), then
    /// [`Error::Unsupported`] for a grid with no position on a map, or with
    /// a single row or column.
    pub fn vectors_lonlat(&self, pair: &VectorPair) -> Result<LonLatVectors, Error> {
        self.check_addressing(pair, "vectors_lonlat")?;
        // Values first, as the addon reads them: a field that cannot be drawn
        // is refused by the decoder with the reason that names the call that
        // reads it, which a placement refusal would pre-empt.
        let u = self.cells(&pair.u)?;
        let v = self.cells(&pair.v)?;
        let (resolved, placed_u, placed_v) = self.resolve_placed(pair)?;
        let arrows = crate::render::lonlat_arrows(
            (&placed_u.source(), &u),
            (&placed_v.source(), &v),
            resolved.component_frame,
            pair.spacing,
        )?;
        Ok(LonLatVectors {
            arrows,
            component_frame: resolved.component_frame,
            frame_basis: resolved.frame_basis,
            frame_note: resolved.frame_note,
            pairing: resolved.pairing,
        })
    }

    /// The checks [`vectors_lonlat`](Self::vectors_lonlat) makes before it
    /// draws, and the frame and pairing it reports, without decoding a value
    /// (#2201): for a host that draws arrows from values it already holds, so
    /// it refuses what this refuses, in this order.
    ///
    /// 1. `u` and `v` are placed, and must line up cell for cell
    ///    ([`aligned`](crate::aligned)): a vector made of two grids exists at
    ///    no point.
    /// 2. `over`, when given, is placed, and `u` must line up with it, with
    ///    `over` as `A` and `u` as `B` in the refusal: the arrows land on the
    ///    map's raster only if their grid is its grid.
    /// 3. The component frame, [`vector_frame`](Self::vector_frame) of the
    ///    two with the pair's `component_frame`: a message's by its
    ///    resolution and component flags, a variable's by its CF
    ///    `standard_name` or its `GRIB_uvRelativeToGrid`, a WRF variable's
    ///    by WRF's convention where it states neither. Two fields that state
    ///    different frames are refused whatever was asked for.
    /// 4. The pairing, [`vector_pairing`](Self::vector_pairing) of the two,
    ///    which refuses nothing that got this far.
    ///
    /// # Errors
    ///
    /// [`Error::WrongAddressing`] for a message on a container of variables,
    /// or a slice on a message stream, asked of every field before anything
    /// is read; the refusals of
    /// [`place_message`](Self::place_message) and
    /// [`place_slice`](Self::place_slice); [`Error::Unsupported`] for a
    /// message whose geometry places no point, and for each refusal above.
    /// The errors of [`vector_frame`](Self::vector_frame), a failure of the
    /// source reading a GRIB1 message among them (#2512).
    pub fn resolve_vector_pair(&self, pair: &VectorPair) -> Result<ResolvedVectorPair, Error> {
        self.check_addressing(pair, "resolve_vector_pair")?;
        self.resolve_placed(pair).map(|(resolved, _, _)| resolved)
    }

    /// Refuse a pair any of whose fields is not addressed as this container
    /// is, before anything is read, naming `called`: a message index on a
    /// container of variables, a slice on a message stream, and either on a
    /// container of reports.
    fn check_addressing(&self, pair: &VectorPair, called: &str) -> Result<(), Error> {
        let mode = self.addressing();
        let fits = |at: &GridField| match at {
            GridField::Message(_) => mode == Addressing::Messages,
            GridField::Slice(_) => mode == Addressing::Variables,
        };
        if [Some(&pair.u), Some(&pair.v), pair.over.as_ref()]
            .into_iter()
            .flatten()
            .all(fits)
        {
            return Ok(());
        }
        let hint = match mode {
            Addressing::Messages => {
                "pass message indices, not slices { variable, yDim, xDim, selection }"
            }
            Addressing::Variables => {
                "pass slices { variable, yDim, xDim, selection }, not message indices"
            }
            _ => "this container holds reports, which have no grid to draw arrows on",
        };
        Err(Error::wrong_addressing(mode, called, None).with_hint(hint))
    }

    /// [`resolve_vector_pair`](Self::resolve_vector_pair), with `u`'s and
    /// `v`'s placements, which the arrows are drawn on.
    fn resolve_placed(
        &self,
        pair: &VectorPair,
    ) -> Result<(ResolvedVectorPair, Placed, Placed), Error> {
        let placed_u = self.placed(&pair.u)?;
        let placed_v = self.placed(&pair.v)?;
        // Two grids are the more basic mismatch, so they are named first.
        crate::aligned(&placed_u.source(), &placed_v.source())?;
        // The map's own grid is asked of its placement alone: the arrows read
        // none of its values.
        if let Some(over) = &pair.over {
            crate::aligned(&self.placed(over)?.source(), &placed_u.source())?;
        }
        let frame =
            self.vector_frame(index_of(&pair.u), index_of(&pair.v), pair.component_frame)?;
        // The note is said of the grid the arrows are drawn on, `u`'s: on one
        // whose axes run east and north the two frames draw the same arrows,
        // and a list of cells has no axes to run along.
        let frame_note = placed_u
            .source()
            .geometry
            .ok()
            .and_then(|geometry| frame.note_on(geometry))
            .map(str::to_string);
        let pairing = self.vector_pairing(index_of(&pair.u), index_of(&pair.v))?;
        Ok((
            ResolvedVectorPair {
                component_frame: frame.frame(),
                frame_basis: frame.basis(),
                frame_note,
                pairing,
            },
            placed_u,
            placed_v,
        ))
    }

    /// Where field `at` is, as [`place_message`](Self::place_message) or
    /// [`place_slice`](Self::place_slice) says. A message whose geometry
    /// places no point is refused here: the arrows have nowhere to go.
    fn placed(&self, at: &GridField) -> Result<Placed, Error> {
        match at {
            GridField::Message(index) => {
                let georef = self.place_message(*index)?;
                if georef.geometry.dims().is_none() {
                    // A raster the section declares and nothing places (#823)
                    // has its dimensions, so "no declared dimensions" would
                    // contradict the message table; say what is missing.
                    return Err(match (georef.ni, georef.nj) {
                        (Some(i), Some(j)) if i > 0 && j > 0 => Error::unsupported(format!(
                            "the {} grid is {}: its geometry places no point on the Earth",
                            georef.label,
                            georef.placement.as_str(),
                        )),
                        _ => Error::unsupported("grid has no declared dimensions"),
                    });
                }
                Ok(Placed::Message(Box::new(georef)))
            }
            GridField::Slice(slice) => self
                .place_slice(slice.variable, slice.y_dim, slice.x_dim)
                .map(Placed::Slice),
        }
    }

    /// Field `at`'s values, one per cell, `None` where absent: a message
    /// decoded at its own width, as the Node addon reads it, or a slice's
    /// cells.
    fn cells(&self, at: &GridField) -> Result<Vec<Option<f64>>, Error> {
        match at {
            GridField::Message(index) => {
                let field = self.decode(*index, &super::DecodeOptions::new(Dtype::Auto))?;
                Ok(super::optional_values(&field))
            }
            GridField::Slice(slice) => {
                self.decode_slice_cells(slice.variable, slice.y_dim, slice.x_dim, &slice.selection)
            }
        }
    }
}

/// The index [`Session::vector_pairing`] reads for field `at`: its message,
/// or its slice's variable.
fn index_of(at: &GridField) -> u32 {
    match at {
        GridField::Message(index) => *index,
        GridField::Slice(slice) => slice.variable,
    }
}
