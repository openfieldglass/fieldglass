//! Coordinates for a grid that keeps them outside its messages: GRIB2
//! template 3.101, the general unstructured grid DWD publishes ICON on
//! (ADR-0019, #420).
//!
//! A §3.101 message names its grid by four numbers and states no position.
//! DWD publishes each grid's cell centers as two more messages on the same
//! grid, CLAT and CLON (parameters 0/191/1 and 0/191/2), and MeteoSwiss puts
//! them in the file of its grid's other constants. This module finds them, in
//! the order ADR-0019 D2 gives:
//!
//! 1. CLAT and CLON messages in the session's own file;
//! 2. CLAT and CLON a host hands to [`Session::attach_grid`], or the cell
//!    centers of an ICON grid NetCDF file (#1988), which
//!    [`Session::attach_grid_source`] reads by range.
//!
//! A field and its coordinates match when all four numbers agree (D3):
//! `uuidOfHGrid`, `numberOfGridUsed`, `numberOfGridInReference` and the point
//! count. DWD's edge midpoints (`ELAT`) share the first two with the cell
//! centers and differ in the other two, so a key on fewer would place a field
//! on the wrong points without an error. The key decides every pairing, so a
//! latitude and longitude message on §3.101 is read from any center (owner
//! decision on #2256): WMO defines 0/191/1 and 0/191/2, and ECMWF's ocean
//! grids, which number their point sets their own way, pair by the same key.
//! A grid NetCDF file is read only for DWD's grids, whose numbering of a
//! grid's point sets it assumes.
//!
//! Once a grid has both halves, its cell centers become a
//! [`SpatialIndex`](fieldglass_core::SpatialIndex), and the placement over it
//! is built once per grid and kept for the session (D5): every field on the
//! grid shares it, and the index is shared rather than copied by everything
//! that places one of them. An attach that completes a grid builds the index
//! to check it, and keeps it as the placement (#2207).

use fieldglass_core::error::{counted, unless_source_failed};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use fieldglass_core::bytes::{ByteSource, read_exact};
use fieldglass_core::{Format as CoreFormat, GridGeometry, Scan, SpatialIndex, UnstructuredGrid};
use fieldglass_grib2::UnstructuredAxis;
use fieldglass_grib2::{GridDefinitionSection, GridTemplate};

use super::{Bytes, Reader, Session, detect_source, passed_over};
use crate::api::{
    Georef, Placement, UnstructuredGridInfo, api_type, describe_unstructured as describe,
    unstructured_differences as differences,
};
use crate::error::Error;

api_type! {
    /// What [`Session::attach_grid`] did with the coordinates it was given,
    /// past keeping them.
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct GridAttachment {
        /// The first of the coordinate messages in the bytes that match no
        /// field in this session, in the order of the file, each with why
        /// (#2282). None of them is read, and the session keeps nothing of
        /// them. Empty when every one matched a field, and for a grid NetCDF
        /// file, whose cell centers are one set: it is refused when they
        /// match none.
        ///
        /// It lists the first ones only, up to a number this reader may
        /// change (256 today, many times the halves any published file
        /// holds for grids other than its fields'), so a file of thousands
        /// of coordinates costs a host no more than the list a person
        /// reads. [`skipped_count`](Self::skipped_count) says how many
        /// there were in all.
        pub skipped: Vec<SkippedCoordinates>,
        /// How many coordinate messages were skipped, which can be more
        /// than [`skipped`](Self::skipped) lists.
        pub skipped_count: u32,
    }

    /// A coordinate message [`Session::attach_grid`] passed over because no
    /// field in the session is on its grid.
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct SkippedCoordinates {
        /// Its entry index in the bytes given, from 0, as
        /// [`Session::message`] indexes it: each field of a message counts.
        pub message: u32,
        /// The grid it gives coordinates for, as its section 3 states it.
        pub grid: UnstructuredGridInfo,
        /// Why, in words: the grid, and the field here nearest it with the
        /// parts of the key that differ (ADR-0019 D3). Worded for display.
        pub reason: String,
    }
}

/// The most skipped coordinate messages a [`GridAttachment`] lists. Each
/// carries a reason worded for display, and a host turns each into an
/// object, so a crafted file of tens of thousands would cost both more than
/// any reader of the list could use.
const MAX_SKIPPED_LISTED: usize = 256;

/// DWD's center number: a grid NetCDF file is read only for its grids
/// (ADR-0019 D3).
const CENTRE_DWD: u16 = 78;

/// MeteoSwiss's center number, for the names of its ICON grids.
const CENTRE_METEOSWISS: u16 = 215;

/// How far past a pole a latitude may read and still be taken as the pole's
/// side of it: more than the packing error of a 16-bit CLAT (under a
/// thousandth of a degree over the whole sphere) and far less than any real
/// cell. Past it the value is no latitude, and the coordinates are refused.
const POLE_SLACK_DEG: f64 = 0.01;

/// The coordinates a session has for its unstructured grids: what hosts
/// attached, and the placement built for each grid once it was asked for.
#[derive(Default)]
pub(super) struct UnstructuredGrids {
    /// Halves handed to [`Session::attach_grid`], by the grid they place.
    attached: HashMap<UnstructuredGrid, Halves>,
    /// The placement of each grid asked about, `None` where it has no
    /// coordinates or they place nothing. Cleared for a grid when more of its
    /// coordinates are attached. A build canceled partway keeps no entry
    /// (#2324).
    placed: Mutex<HashMap<UnstructuredGrid, Option<Arc<Georef>>>>,
    /// The unpaid points read so far from the coordinates in the session's
    /// own file, over all its grids ([`Budget`]), less those a canceled
    /// build gave back.
    own_unpaid: AtomicU64,
}

impl UnstructuredGrids {
    /// The placements, locked. A panic while the lock is held leaves the map
    /// whole (an insert or a removal either happened or did not), so a
    /// poisoned lock is read through.
    fn placed(&self) -> MutexGuard<'_, HashMap<UnstructuredGrid, Option<Arc<Georef>>>> {
        self.placed.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Not the coordinates: they are a number a cell, and a session's `Debug`
/// would print half a million of them.
impl std::fmt::Debug for UnstructuredGrids {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UnstructuredGrids")
            .field("attached", &self.attached.len())
            .field("placed", &self.placed().len())
            .finish()
    }
}

/// One grid's attached latitudes and longitudes, in degrees, one per point; a
/// point the message masks is `NaN`, which the index leaves out.
#[derive(Default)]
struct Halves {
    lat: Option<Arc<Coordinate>>,
    lon: Option<Arc<Coordinate>>,
}

impl Halves {
    fn get(&self, axis: UnstructuredAxis) -> Option<&Arc<Coordinate>> {
        match axis {
            UnstructuredAxis::Latitude => self.lat.as_ref(),
            // `UnstructuredAxis` is `#[non_exhaustive]`; only the two above
            // are ever collected (see `coordinate_of`).
            _ => self.lon.as_ref(),
        }
    }

    fn set(&mut self, axis: UnstructuredAxis, values: Arc<Coordinate>) {
        match axis {
            UnstructuredAxis::Latitude => self.lat = Some(values),
            _ => self.lon = Some(values),
        }
    }
}

/// The identity a §3.101 section states, and `None` for any other template.
pub(super) fn identity(gds: &GridDefinitionSection) -> Option<UnstructuredGrid> {
    match gds.template {
        GridTemplate::Unstructured(t) => Some(UnstructuredGrid::new(
            t.uuid_of_h_grid,
            t.number_of_grid_used,
            t.number_of_grid_in_reference,
            t.number_of_points,
        )),
        _ => None,
    }
}

/// What [`MessageInfo::unstructured_grid`](crate::api::MessageInfo::unstructured_grid)
/// reports for a message from `centre` on `gds`: `Some` for §3.101 only.
pub(super) fn info(centre: u16, gds: &GridDefinitionSection) -> Option<UnstructuredGridInfo> {
    let grid = identity(gds)?;
    Some(UnstructuredGridInfo {
        uuid: grid.uuid_text(),
        number_of_grid_used: grid.number_of_grid_used(),
        number_of_grid_in_reference: grid.number_of_grid_in_reference(),
        points: grid.points(),
        model: model(centre, &grid).map(str::to_string),
        originating_centre_code: centre,
    })
}

/// The ICON grids the open data of DWD and MeteoSwiss publish on template
/// 3.101: the center, the grid number, its cell count, and one model the
/// center runs on it.
///
/// DWD's are named as that model's folder under
/// `https://opendata.dwd.de/weather/nwp/v1/m/` is, uppercased, and were read
/// from section 3 of one CLAT in each model's folder on 2026-12-17 (#2209):
/// every one is reference 1. Other runs share these grids and the name of the
/// one listed: ICON-ART and ICON-ART-EPS run on 39 (the same UUID as
/// ICON-EPS), ICON-ART-EU-EPS on 61, ICON-D2-EPS, ICON-D2-RUC and
/// ICON-D2-RUC-EPS on 47, and AICON on 26.
///
/// MeteoSwiss's were read from section 3 of the CLAT in each model's
/// horizontal constants, in the STAC collections
/// `ch.meteoschweiz.ogd-forecasting-icon-ch1` and `-icon-ch2`, on 2026-12-17
/// (#2256): reference 1, and named as the owner chose, without the `-EPS` of
/// the collection's title.
const NAMED_GRIDS: [(u16, u32, u32, &str); 8] = [
    (CENTRE_DWD, 26, 2_949_120, "ICON"),
    (CENTRE_DWD, 39, 1_310_720, "ICON-EPS"),
    (CENTRE_DWD, 47, 542_040, "ICON-D2"),
    (CENTRE_DWD, 61, 1_013_404, "ICON-ART-EU"),
    (CENTRE_DWD, 62, 768_608, "ICON-EU"),
    (CENTRE_DWD, 63, 342_428, "ICON-EU-EPS"),
    (CENTRE_METEOSWISS, 1, 1_147_980, "ICON-CH1"),
    (CENTRE_METEOSWISS, 2, 283_876, "ICON-CH2"),
];

/// The model the originating center runs on `grid`, where this build knows
/// it (ADR-0019 D2). For display only: DWD regridded ICON-EU in 2026, so a
/// number can be reused, and nothing is matched on this. A field on the cell
/// centers (reference 1) is named only when its point count is the grid's
/// cell count, so a reused number on another grid is not given the old name;
/// another of a grid's point sets, such as its edges, has a count of its own
/// and is named by the number.
fn model(centre: u16, grid: &UnstructuredGrid) -> Option<&'static str> {
    NAMED_GRIDS
        .iter()
        .find(|(of, number, cells, _)| {
            *of == centre
                && *number == grid.number_of_grid_used()
                && (grid.number_of_grid_in_reference() != 1 || *cells == grid.points())
        })
        .map(|(_, _, _, name)| *name)
}

/// The coordinate message `msg` is, when it is one: a §3.101 latitude
/// (0/191/1) or longitude (0/191/2), from any center. The grid key decides
/// which fields it places (owner decision on #2256).
fn coordinate_of(
    msg: &fieldglass_grib2::Grib2Message,
) -> Option<(UnstructuredAxis, UnstructuredGrid)> {
    let c = msg.unstructured_coordinate()?;
    let axis = match c.axis {
        UnstructuredAxis::Latitude => UnstructuredAxis::Latitude,
        UnstructuredAxis::Longitude => UnstructuredAxis::Longitude,
        _ => return None,
    };
    Some((axis, identity(msg.gds())?))
}

/// The most points this reader reads, for one [`Session::attach_grid`] call
/// or over the coordinates in a session's own file, that the bytes it reads
/// them from do not pay for (#2316). Today's value, which a release may
/// change.
///
/// Reading a message's bitmap and values passes over every point of its
/// grid. A message that holds its own bitmap, or none and a bit for each
/// point in §7, pays for that pass with its own bytes, so what a file costs
/// is bounded by its size. A message that reuses an earlier message's bitmap
/// (§6 indicator 254, Code Table 6.0) can state two present points of a
/// grid of millions in 70 bytes. [`unpaid_points`] is what such a message
/// is short by, and this caps the total.
///
/// Real coordinates pay for themselves: DWD's and MeteoSwiss's CLAT and
/// CLON carry no bitmap, so the 40 members of an ICON-EPS file read nothing
/// unpaid. 2^25 points is about a third of a second of decoding, or eight
/// unpaid reads of a grid at the 4 Mi points a host's 64 MiB decoded limit
/// allows.
const MAX_UNPAID_POINTS: u64 = 1 << 25;

/// What a call may still read of [`MAX_UNPAID_POINTS`]: the points spent,
/// shared by every read the call makes.
struct Budget<'a> {
    spent: &'a AtomicU64,
    /// What this budget has added to `spent`, so a build canceled partway
    /// can give it back ([`Self::refund`]).
    added: std::cell::Cell<u64>,
    /// Where the points are counted, as a refusal names it.
    scope: &'static str,
}

impl<'a> Budget<'a> {
    /// A budget for one [`Session::attach_grid`] call, spending `spent`.
    fn for_attach(spent: &'a AtomicU64) -> Self {
        Self {
            spent,
            added: std::cell::Cell::new(0),
            scope: "one attach",
        }
    }

    /// The budget of the coordinates in a session's own file, spending
    /// `spent` over all its grids.
    fn for_own_file(spent: &'a AtomicU64) -> Self {
        Self {
            spent,
            added: std::cell::Cell::new(0),
            scope: "the session's own file",
        }
    }

    /// Give back everything this budget charged, for a build canceled
    /// partway that keeps nothing (#2324): the points it read are read
    /// again by the next call that builds what it did not.
    fn refund(&self) {
        self.spent.fetch_sub(self.added.take(), Ordering::Relaxed);
    }

    /// Charge reading message `msg`, the `axis` half of `grid`, at its
    /// [`unpaid_points`]: an error, before anything is read, once the call
    /// would pass [`MAX_UNPAID_POINTS`].
    fn charge(
        &self,
        msg: &fieldglass_grib2::Grib2Message,
        axis: UnstructuredAxis,
        grid: &UnstructuredGrid,
    ) -> Result<(), Error> {
        let unpaid = unpaid_points(msg, grid);
        if unpaid == 0 {
            return Ok(());
        }
        // At most 2^32 a charge, and a few charges a message each call, so
        // the sum can't wrap before 2^32 of them.
        let before = self.spent.fetch_add(unpaid, Ordering::Relaxed);
        self.added.set(self.added.get().saturating_add(unpaid));
        if before.saturating_add(unpaid) <= MAX_UNPAID_POINTS {
            return Ok(());
        }
        Err(Error::decode(format!(
            "{} uses an earlier message's bitmap, so its own bytes pay for {} of the {} \
             reading it passes over; with what was read before it, that is more than the \
             {MAX_UNPAID_POINTS} unpaid points this reader reads in {}",
            message_name(axis, grid),
            u64::from(grid.points()) - unpaid,
            counted(grid.points(), "point"),
            self.scope
        )))
    }
}

/// How many of `grid`'s points reading `msg` passes over that its own bytes
/// do not pay for, at a point a bit.
///
/// A message whose bitmap is its own pays with it, a bit a point. One with
/// none, every point present, must store a bit a point in §7, which
/// [`coordinate_values`] asks before it decodes. One that reuses an earlier
/// message's bitmap pays only with its §7, so it is short by the grid's
/// points less §7's bits.
fn unpaid_points(msg: &fieldglass_grib2::Grib2Message, grid: &UnstructuredGrid) -> u64 {
    if owns_bitmap(msg) {
        return 0;
    }
    // After §7's five-byte header.
    let paid = msg.ds_range().len.saturating_sub(5).saturating_mul(8);
    u64::from(grid.points()).saturating_sub(paid)
}

/// Whether the §6 whose bitmap applies to `msg` is its own, rather than an
/// earlier message's that a §6 of indicator 254 points at.
fn owns_bitmap(msg: &fieldglass_grib2::Grib2Message) -> bool {
    !msg.reuses_a_bitmap()
}

/// What the decode of the first copy of a half was made from, held so a
/// later copy encoded the same way is known to agree without being decoded
/// (#2316): DWD's ICON-EPS members differ only in §4, and a copy that
/// reuses the first one's bitmap costs nothing to compare.
struct Encoding {
    /// The first copy's message.
    j: usize,
    /// Its §6, when that is its own; a copy that reuses a bitmap is
    /// compared by where its bitmap is, never read.
    bitmap: Option<Vec<u8>>,
    /// Its §7.
    data: Vec<u8>,
}

impl Encoding {
    /// Message `j`'s, or `None` when its bytes can't be read for a reason
    /// that is the file's.
    ///
    /// # Errors
    ///
    /// A failure of the source reading them (#2522), which is no copy that
    /// can't be compared: the host's to retry.
    fn of(reader: &fieldglass_grib2::Grib2Reader<Bytes>, j: usize) -> Result<Option<Self>, Error> {
        let msg = &reader.messages()[j];
        let bitmap = if owns_bitmap(msg) {
            let Some(bitmap) = unless_source_failed(read_exact(reader.source(), msg.bms_range()))?
            else {
                return Ok(None);
            };
            Some(bitmap.into_owned())
        } else {
            None
        };
        let Some(data) = unless_source_failed(read_exact(reader.source(), msg.ds_range()))? else {
            return Ok(None);
        };
        Ok(Some(Self {
            j,
            bitmap,
            data: data.into_owned(),
        }))
    }

    /// Whether message `k`, a copy of the same half of the same grid,
    /// decodes to what this one does because it is made of the same: the
    /// same §5, as parsed, the same bitmap, the one this copy reuses or
    /// bytes equal to its own, and the same §7. The grid key the two share,
    /// point count included, is what the decode reads of §3.101. Only the
    /// copy's own bytes are read, and one that can't be read for a reason
    /// that is the file's is not the same.
    ///
    /// # Errors
    ///
    /// A failure of the source reading them (#2522).
    fn same_as(
        &self,
        reader: &fieldglass_grib2::Grib2Reader<Bytes>,
        k: usize,
    ) -> Result<bool, Error> {
        let (a, b) = (&reader.messages()[self.j], &reader.messages()[k]);
        if a.drs() != b.drs() || a.ds_range().len != b.ds_range().len {
            return Ok(false);
        }
        let bitmap = a.bms_range() == b.bms_range()
            || (owns_bitmap(b)
                && match self.bitmap.as_deref() {
                    Some(first) => {
                        unless_source_failed(read_exact(reader.source(), b.bms_range()))?
                            .is_some_and(|own| *own == *first)
                    }
                    None => false,
                });
        Ok(bitmap
            && unless_source_failed(read_exact(reader.source(), b.ds_range()))?
                .is_some_and(|own| *own == *self.data))
    }
}

/// Message `j`'s values as one coordinate of `grid`'s points, in degrees, or
/// why they are not.
///
/// A point the message masks has no value, so the index leaves it out and the
/// field's value there is never drawn; the other points keep their places.
/// The decode is the reader's own, held to the same cap on §3's point count
/// as any other (`MAX_FIELD_POINTS`); what is kept after it is sized by the
/// points with a value.
///
/// Before anything is decoded, the message must give a position to at least
/// one point, and its data section must hold at least one bit for each point
/// its bitmap marks present. The cells of a grid are in different places, so
/// a coordinate that packs to less is no list of positions, and the point
/// count in §3 would otherwise size the decode, the index and its tree from a
/// header alone: a 507-byte file of constant CLAT, CLON and field declaring
/// 64 Mi cells took 4.5 GB to list, and a 4 MB one whose bitmap marked 16 Mi
/// cells present took 735 MB. For the same reason a packing that stores no
/// bits a value (a constant field) is refused for more than one point.
///
/// A message that reuses an earlier one's bitmap is charged to `budget`
/// first, before its bitmap is read.
fn coordinate_values(
    reader: &fieldglass_grib2::Grib2Reader<Bytes>,
    j: usize,
    axis: UnstructuredAxis,
    grid: &UnstructuredGrid,
    budget: &Budget<'_>,
) -> Result<Arc<Coordinate>, Error> {
    let msg = &reader.messages()[j];
    budget.charge(msg, axis, grid)?;
    let present = present_points(reader, msg, grid.points())?;
    if present == 0 {
        return Err(Error::decode(format!(
            "{}'s bitmap marks none of its {} present, so it gives no position",
            message_name(axis, grid),
            counted(grid.points(), "point")
        )));
    }
    if present > 1 && constant_packing(&msg.drs().template) {
        return Err(Error::decode(format!(
            "{} packs its {present} points at zero bits a value, one constant for all of \
             them, so it does not list a position for each cell",
            message_name(axis, grid)
        )));
    }
    // The bytes after §7's own five-byte header.
    let stored_bits = msg.ds_range().len.saturating_sub(5).saturating_mul(8);
    if stored_bits < present {
        return Err(Error::decode(format!(
            "{} stores {} for {}, less than one a point, \
             so it does not list a position for each cell",
            message_name(axis, grid),
            counted(stored_bits, "bit"),
            counted(present, "point")
        )));
    }
    let raw = reader.decode_message_values(j)?;
    if raw.len() != grid.points() as usize {
        return Err(Error::decode(format!(
            "{} decodes {} for a grid of {}",
            message_name(axis, grid),
            counted(raw.len(), "value"),
            counted(grid.points(), "point")
        )));
    }
    let template = &msg.drs().template;
    let coordinate = Coordinate::of(raw, packed_bits(template));
    let step = packing_step(template, coordinate.largest());
    let coordinate = coordinate.packed_to(step);
    checked(coordinate, axis, &message_name(axis, grid))
}

/// `coordinate`, the `axis` half of a grid, when each of its values is a
/// position on the sphere; otherwise why not, naming it as `what`.
fn checked(
    coordinate: Coordinate,
    axis: UnstructuredAxis,
    what: &str,
) -> Result<Arc<Coordinate>, Error> {
    if axis == UnstructuredAxis::Latitude
        && let Some((k, lat)) = coordinate.find(|v| v.abs() > 90.0 + POLE_SLACK_DEG)
    {
        return Err(Error::decode(format!(
            "{what} gives point {k} a latitude of {lat}, which is past a pole"
        )));
    }
    if axis == UnstructuredAxis::Longitude
        && let Some((k, lon)) = coordinate.find(|v| v.abs() > LONGITUDE_LIMIT_DEG)
    {
        return Err(Error::decode(format!(
            "{what} gives point {k} a longitude of {lon}, more than a full turn from the prime \
             meridian"
        )));
    }
    if let Some((k, _)) = coordinate.find(|v| !v.is_finite()) {
        return Err(Error::decode(format!(
            "{what} gives point {k} no finite position"
        )));
    }
    Ok(Arc::new(coordinate))
}

/// One coordinate of a grid's points, held for the points it gives a value
/// to and no others, so a mostly-masked message costs what it holds.
pub(super) struct Coordinate {
    /// The points the values are for, strictly ascending; `None` when the
    /// message gives every point one.
    cells: Option<Box<[u32]>>,
    /// The values, in degrees, one for each of those points.
    values: Box<[f64]>,
    /// How many different values there are at most, which bounds how many
    /// different places this coordinate can tell apart.
    distinct: usize,
    /// Whether it is a grid file's `clat` or `clon` rather than a CLAT or
    /// CLON message, for the words a refusal names it by.
    from_grid_file: bool,
    /// How far each value may lie from the one it was packed from: one unit
    /// of the integers its packing stores, and 0 for values read as they
    /// were stated, as a grid file's are (see [`packing_step`]).
    step: f64,
}

impl Coordinate {
    /// The decoded values of one message, the masked ones dropped. A `NaN`
    /// is no value, as a masked point is.
    ///
    /// `bits` is the width the packing stores each value in, where it says:
    /// then there are at most `2^bits` different values, and when that is
    /// fewer than the values themselves it is the count kept, so a real
    /// grid's 16-bit coordinates are never sorted to count them. Otherwise
    /// the values are counted from a sorted copy.
    fn of(mut raw: Vec<Option<f64>>, bits: Option<u8>) -> Self {
        for v in &mut raw {
            if v.is_some_and(f64::is_nan) {
                *v = None;
            }
        }
        let present = raw.iter().filter(|v| v.is_some()).count();
        let cells = (present < raw.len()).then(|| {
            raw.iter()
                .enumerate()
                // Under §3's point count, a `u32`.
                .filter_map(|(k, v)| v.map(|_| k as u32))
                .collect()
        });
        // From a borrow, and `raw` let go before the sorted copy is made, so
        // at most the decode and half of it again are live at once.
        let values: Box<[f64]> = raw.iter().flatten().copied().collect();
        drop(raw);
        let distinct = match bits.and_then(|b| 1usize.checked_shl(u32::from(b))) {
            Some(most) if most < values.len() => most,
            _ => {
                let mut sorted = values.to_vec();
                sorted.sort_unstable_by(f64::total_cmp);
                sorted.dedup_by(|a, b| a.total_cmp(b).is_eq());
                sorted.len()
            }
        };
        Self {
            cells,
            distinct,
            values,
            from_grid_file: false,
            step: 0.0,
        }
    }

    /// This coordinate, as one whose packing stores its values to within
    /// `step` of the values it was given.
    fn packed_to(self, step: f64) -> Self {
        Self { step, ..self }
    }

    /// This coordinate, as a grid file's `clat` or `clon`.
    #[cfg(feature = "netcdf")]
    fn read_from_grid_file(self) -> Self {
        Self {
            from_grid_file: true,
            ..self
        }
    }

    /// The first point whose value `bad` holds for: the point and the value.
    fn find(&self, bad: impl Fn(f64) -> bool) -> Option<(usize, f64)> {
        let k = self.values.iter().position(|&v| bad(v))?;
        let point = self.cells.as_ref().map_or(k, |c| c[k] as usize);
        Some((point, self.values[k]))
    }

    /// The largest magnitude of its values, 0 when it has none.
    fn largest(&self) -> f64 {
        self.values.iter().fold(0.0, |m, v| m.max(v.abs()))
    }

    /// How many points have a value.
    fn len(&self) -> usize {
        self.values.len()
    }

    /// How `other`, the same half of the same grid, compares with this one:
    /// the same coordinate attached again, a second copy in one file, or the
    /// same positions from another source (#1987, #2208, #2257).
    ///
    /// Each value lies within its coordinate's [`step`](Self::step) of the
    /// position it was packed from, so two values for one position differ
    /// by at most the two steps together. Values that differ by more are
    /// other positions. Two coordinates whose steps are both 0, as two grid
    /// files' are, must be equal at every point (0 and -0 are). Longitudes are compared around
    /// the circle, so -180° and 180° are one meridian.
    fn agreement(&self, other: &Self, axis: UnstructuredAxis) -> Agreement {
        if self.cells != other.cells || self.values.len() != other.values.len() {
            return Agreement::Differ;
        }
        // A step that is no number allows what the cap allows, as an
        // infinite one does: the cap is applied wherever this is.
        let steps = match self.step + other.step {
            s if s.is_nan() => f64::INFINITY,
            s => s,
        };
        let mut most: Option<f64> = None;
        for (a, b) in self.values.iter().zip(other.values.iter()) {
            // `==` too, so 0 and -0 are one value even where no step
            // allows a difference.
            if a.to_bits() == b.to_bits() || a == b {
                continue;
            }
            let gap = match axis {
                UnstructuredAxis::Latitude => (a - b).abs(),
                _ => {
                    let d = (a - b).abs() % 360.0;
                    d.min(360.0 - d)
                }
            };
            // A gap that is no number is other values too.
            if steps <= 0.0 || gap.is_nan() || gap > steps {
                return Agreement::Differ;
            }
            most = Some(most.map_or(gap, |m| m.max(gap)));
        }
        most.map_or(Agreement::Same, Agreement::Within)
    }
}

/// How two copies of one half of a grid compare ([`Coordinate::agreement`]).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Agreement {
    /// The same value at every point (0 and -0 are one).
    Same,
    /// The same points, and every value within what the two packings store
    /// of the other's: the most any one differs by, in degrees.
    Within(f64),
    /// Other points, or a value further from the other's than the two
    /// packings store.
    Differ,
}

impl Agreement {
    /// Whether the two copies are one coordinate: the same, or within what
    /// their packings store and within `cap`, the most this reader lets two
    /// copies differ by ([`agreement_cap`]). `cap` is asked only for copies
    /// that are not the same bit for bit, since measuring it can cost an
    /// index; an error measuring it, a cancel (#2324), is passed up.
    fn agrees(self, cap: impl FnOnce() -> Result<f64, Error>) -> Result<bool, Error> {
        Ok(match self {
            Self::Same => true,
            Self::Within(most) => most <= cap()?,
            Self::Differ => false,
        })
    }
}

/// The most two copies of one half of a grid may differ by at any point and
/// still be one coordinate, in degrees, whatever their packings' steps: the
/// smaller of [`AGREEMENT_LIMIT_DEG`] and half the spacing between the
/// grid's cells, measured over `index` when the grid's halves build one
/// (#2257).
///
/// Packings coarse enough to store a cell's position as its neighbor's
/// would otherwise let a copy a cell off agree with the real one, so the
/// spacing bounds what any packing is allowed. The spacing is the index's
/// own: the 95th percentile of the distance from a sampled cell to its
/// nearest neighbor ([`SpatialIndex::max_chord`] is twice it), so half of
/// it stays under the nearest spacing of a grid whose cells vary in size by
/// less than double, as ICON's do. Without an index the fixed limit alone
/// applies.
fn agreement_cap(index: Option<&SpatialIndex>) -> f64 {
    let half_spacing = index.map_or(f64::INFINITY, |index| {
        // A chord on the unit sphere, as an angle; past the diameter (a
        // grid of one searchable cell has an infinite one) it is half a
        // turn.
        let chord = (index.max_chord() / 2.0).min(2.0);
        let spacing = 2.0 * (chord / 2.0).asin().to_degrees();
        spacing / 2.0
    });
    AGREEMENT_LIMIT_DEG.min(half_spacing)
}

/// [`agreement_cap`] for `grid`, measured over the first pair of `lats` and
/// `lons` that places it, or the fixed limit when none does.
fn spacing_cap(grid: &UnstructuredGrid, lats: &[Arc<Coordinate>], lons: &[Arc<Coordinate>]) -> f64 {
    match first_placing(grid, lats, lons) {
        Some(Ok(index)) => agreement_cap(Some(&index)),
        _ => agreement_cap(None),
    }
}

/// The most two copies of one grid's half may differ by and still agree, in
/// degrees, whatever their packings' steps and the grid's spacing: a
/// hundredth of a degree. That is more than one step of any 16-bit CLAT or
/// CLON on the sphere (a CLON over 360° steps by 2^-7, 0.0078°, at most)
/// and about 60% of the smallest spacing between the cell centers of any
/// grid DWD runs: ICON-D2's R19B07, whose 2.08 km is the square root of its
/// mean cell area, has centers about 1.8 km, 0.016°, apart. MeteoSwiss's
/// ICON-CH1 is finer: its nearest centers are 0.65 km, 0.006°, apart
/// (#2256), which is why the grid's own spacing bounds it too
/// ([`agreement_cap`]). This reader may tighten it in any release.
const AGREEMENT_LIMIT_DEG: f64 = 0.01;

/// Longitudes past this many degrees either way are no position on the
/// sphere a grid file would state; ICON's run from -180 to 180.
const LONGITUDE_LIMIT_DEG: f64 = 360.0;

/// How many of `points` the message's bitmap marks present: all of them
/// when no bitmap applies, or when the decode is left to refuse the bitmap.
///
/// Reads only §6, which a bitmap that applies holds one bit a point of.
fn present_points(
    reader: &fieldglass_grib2::Grib2Reader<Bytes>,
    msg: &fieldglass_grib2::Grib2Message,
    points: u32,
) -> Result<u64, Error> {
    // §6's header is five bytes, then the indicator; a bitmap follows it.
    const INDICATOR: usize = 5;
    let bms = read_exact(reader.source(), msg.bms_range())?;
    if bms.get(INDICATOR) != Some(&0) {
        // 255 is no bitmap, so every point is present; 254 is resolved to
        // the bitmap it means when the file is read, so it reads 0 here.
        return Ok(u64::from(points));
    }
    let bits = &bms[INDICATOR + 1..];
    let whole = (points / 8) as usize;
    let mut present: u64 = bits
        .iter()
        .take(whole)
        .map(|b| u64::from(b.count_ones()))
        .sum();
    let rest = points % 8;
    if rest > 0
        && let Some(last) = bits.get(whole)
    {
        present += u64::from((last >> (8 - rest)).count_ones());
    }
    Ok(present)
}

/// Why the CLAT in message `j_lat` and the CLON in `j_lon` cannot place each
/// of `grid`'s points, read from §5 and §6 alone, before either is decoded.
///
/// When both packings store each value in a known width, the pair can give
/// at most `2^bits_lat × 2^bits_lon` places, and the points both bitmaps mark
/// present each need one. Fewer is the refusal [`build_index`] gives after
/// decoding, in its words, so asking first spares two decodes of a crafted
/// pair (a 1-bit pair over 16 Mi points cost 545 MB). `None` when the
/// widths do not settle it, or when reading a bitmap one of them reuses
/// would pass `budget`, or when a bitmap does not read for a reason that is
/// the file's; the decode then decides.
///
/// # Errors
///
/// A failure of the source reading a bitmap (#2522), which leaves nothing
/// for the decode to decide.
fn crowded_before_decoding(
    reader: &fieldglass_grib2::Grib2Reader<Bytes>,
    j_lat: usize,
    j_lon: usize,
    grid: &UnstructuredGrid,
    budget: &Budget<'_>,
) -> Result<Option<String>, Error> {
    let lat = &reader.messages()[j_lat];
    let lon = &reader.messages()[j_lon];
    let places = |bits: u8| 1u64.checked_shl(u32::from(bits)).unwrap_or(u64::MAX);
    let (Some(a), Some(b)) = (
        packed_bits(&lat.drs().template),
        packed_bits(&lon.drs().template),
    ) else {
        return Ok(None);
    };
    let (a, b) = (places(a), places(b));
    if budget
        .charge(lat, UnstructuredAxis::Latitude, grid)
        .is_err()
        || budget
            .charge(lon, UnstructuredAxis::Longitude, grid)
            .is_err()
    {
        return Ok(None);
    }
    let Some(both) = passed_over(both_present(reader, lat, lon, grid.points()))? else {
        return Ok(None);
    };
    Ok((both > 1 && a.saturating_mul(b) < both)
        .then(|| crowded_reason(&message_pair(grid), grid, both, a, b)))
}

/// How many of `points` the bitmaps of both `a` and `b` mark present: a
/// message with no bitmap marks every point.
fn both_present(
    reader: &fieldglass_grib2::Grib2Reader<Bytes>,
    a: &fieldglass_grib2::Grib2Message,
    b: &fieldglass_grib2::Grib2Message,
    points: u32,
) -> Result<u64, Error> {
    // §6's header is five bytes, then the indicator; a bitmap follows it.
    const INDICATOR: usize = 5;
    let a = read_exact(reader.source(), a.bms_range())?;
    let b = read_exact(reader.source(), b.bms_range())?;
    // The bitmap after the indicator, or `None` when every point is present.
    fn bitmap(bms: &[u8]) -> Option<&[u8]> {
        (bms.get(INDICATOR) == Some(&0)).then(|| &bms[INDICATOR + 1..])
    }
    let (a, b) = (bitmap(&a), bitmap(&b));
    if a.is_none() && b.is_none() {
        return Ok(u64::from(points));
    }
    let byte = |m: Option<&[u8]>, k: usize| m.map_or(0xff, |m| m.get(k).copied().unwrap_or(0));
    let bytes = points.div_ceil(8) as usize;
    let rest = points % 8;
    // Past the end of the shorter bitmap the two mark nothing in common, so
    // the walk stops there: a bitmap shorter than its grid, which the decode
    // refuses, costs the bytes it holds, not a pass over §3's points.
    let walked = [a, b]
        .into_iter()
        .flatten()
        .map(<[u8]>::len)
        .min()
        .map_or(bytes, |shorter| shorter.min(bytes));
    Ok((0..walked)
        .map(|k| {
            let mut v = byte(a, k) & byte(b, k);
            if k + 1 == bytes && rest > 0 {
                v &= 0xffu8 << (8 - rest);
            }
            u64::from(v.count_ones())
        })
        .sum())
}

/// The refusal for a pair, named `pair`, whose different values, `lat`
/// latitudes and `lon` longitudes, give `both` points fewer places than
/// points.
fn crowded_reason(pair: &str, grid: &UnstructuredGrid, both: u64, lat: u64, lon: u64) -> String {
    format!(
        "{pair} of {} give {} at most {} and {}, fewer \
         than one place a point, so they do not place each cell",
        describe(grid),
        counted(both, "point"),
        counted(lat, "latitude"),
        counted(lon, "longitude")
    )
}

/// How a refusal names `lat` and `lon`, the halves of `grid`: each as the
/// message or the grid file's variable it came from (#2206). A grid file
/// gives only the cell centers, reference 1.
fn pair_name(lat: &Coordinate, lon: &Coordinate, grid: &UnstructuredGrid) -> String {
    match (lat.from_grid_file, lon.from_grid_file) {
        (false, false) => message_pair(grid),
        (true, true) => "the grid file's `clat` and `clon`".to_string(),
        (false, true) => "the CLAT and the grid file's `clon`".to_string(),
        (true, false) => "the grid file's `clat` and the CLON".to_string(),
    }
}

/// Whether the packing stores no bits a value, which the GRIB2 packings that
/// scale an integer read as one constant for every point.
fn constant_packing(template: &fieldglass_grib2::DataRepresentationTemplate) -> bool {
    packed_bits(template) == Some(0)
}

/// The width each value is stored in, for the GRIB2 packings that map one
/// integer of that width to each value, so hold at most `2^bits` different
/// ones. `None` for the others. Complex packing is one of those: its
/// reference values' width says nothing of the per-group widths.
fn packed_bits(template: &fieldglass_grib2::DataRepresentationTemplate) -> Option<u8> {
    use fieldglass_grib2::DataRepresentationTemplate as T;
    match template {
        T::Simple(t) => Some(t.bits_per_value),
        T::Png(t) => Some(t.bits_per_value),
        T::Ccsds(t) => Some(t.bits_per_value),
        T::Jpeg2000(t) => Some(t.bits_per_value),
        T::LogPreprocessing(t) => Some(t.bits_per_value),
        _ => None,
    }
}

/// How far a value the packing `template` stores may lie from the value it
/// was packed from: one unit of the integer `X` that §7 stores, as `Y =
/// (R + X·2^E)·10^-D` scales it, which is `2^E·10^-D` (WMO FM 92 §5).
///
/// The spec fixes the scaling and leaves the rounding to the encoder: one
/// that rounds to the nearest `X` is within half a step, one that truncates
/// within less than a step, so a whole step holds for both. The packings
/// that map one integer of known scale to each value have it: simple,
/// complex, with or without spatial differencing (whose differences are
/// integers too), PNG, CCSDS, second-order, and JPEG 2000 when §5 says it is
/// lossless.
///
/// IEEE floating point (§5.4) stores each value as it is, in the precision
/// code table 5.7 names, so its step is the rounding of that type rather
/// than of a packing. At 32 bits a value `v` lies within one unit in the
/// last place of the double it was rounded or truncated from, at most
/// `|v|·2^-23`, so the step is `largest·2^-23` for `largest` the largest
/// magnitude among the values: tight to the coordinate (7e-6° for a CLAT that reaches 58°)
/// where a fixed bound for any position, `360·2^-23`, would allow 4e-5°
/// everywhere. 64-bit values are the doubles a grid file holds, and are 0.
///
/// Every other packing states no bound, and is 0: its values are taken as
/// stated. What a step allows is capped where it is used
/// ([`agreement_cap`]), so a crafted `E` or `D` can't widen it.
fn packing_step(template: &fieldglass_grib2::DataRepresentationTemplate, largest: f64) -> f64 {
    use fieldglass_core::unpacking::{binary_factor, decimal_factor};
    use fieldglass_grib2::DataRepresentationTemplate as T;
    let (e, d) = match template {
        T::Simple(t) => (t.binary_scale_factor, t.decimal_scale_factor),
        T::Complex(t) => (t.binary_scale_factor, t.decimal_scale_factor),
        T::ComplexSpatialDiff(t) => (
            t.complex.binary_scale_factor,
            t.complex.decimal_scale_factor,
        ),
        T::Png(t) => (t.binary_scale_factor, t.decimal_scale_factor),
        T::Ccsds(t) => (t.binary_scale_factor, t.decimal_scale_factor),
        T::SecondOrder(t) => (t.binary_scale_factor, t.decimal_scale_factor),
        // Code table 5.40: 0 is lossless.
        T::Jpeg2000(t) if t.type_of_compression_used == 0 => {
            (t.binary_scale_factor, t.decimal_scale_factor)
        }
        // Code table 5.7: 1 is 32-bit.
        T::Ieee(t) if t.precision == 1 => return largest * f64::from(f32::EPSILON),
        _ => return 0.0,
    };
    binary_factor(e) * decimal_factor(d)
}

/// Why `lat` and `lon` place none of `grid`'s points, or the index they
/// build over the points that have both.
///
/// At least one point must have both. The cells of a grid are each in a
/// place of their own, so the points must have at least as many different
/// positions as there are points, which the two coordinates' counts of
/// different values bound: one constant, or a 1-bit packing that gives a
/// million points four places, places nothing. That is asked before the
/// index is built, so it costs no more than the values already held, and
/// the index costs what the points with both values do, not `grid.points()`.
fn build_index(
    grid: &UnstructuredGrid,
    lat: &Coordinate,
    lon: &Coordinate,
) -> Result<SpatialIndex, String> {
    let pair = pair_name(lat, lon, grid);
    let nothing = || {
        format!(
            "no point of {} has both a latitude and a longitude, so {pair} place nothing",
            describe(grid)
        )
    };
    let crowded = |both: usize| {
        let places = (lat.distinct as u64).saturating_mul(lon.distinct as u64);
        (both > 1 && places < both as u64).then(|| {
            crowded_reason(
                &pair,
                grid,
                both as u64,
                lat.distinct as u64,
                lon.distinct as u64,
            )
        })
    };
    // One row of N cells, as the values decode: never a 2-D shape factored
    // from N, which would offer contours over cells in list order (#1986).
    let index = match (&lat.cells, &lon.cells) {
        (None, None) => {
            if let Some(refusal) = crowded(lat.len()) {
                return Err(refusal);
            }
            SpatialIndex::new(grid.points(), 1, &lat.values, &lon.values)
        }
        _ => {
            let (cells, lats, lons) = both_values(lat, lon);
            if let Some(refusal) = crowded(cells.len()) {
                return Err(refusal);
            }
            SpatialIndex::from_cells(grid.points(), 1, &cells, &lats, &lons)
        }
    }
    .ok_or_else(nothing)?;
    if index.max_chord() == 0.0 {
        return Err(format!(
            "most points of {} share their position with another, so {pair} measure no spacing \
             between cells and place nothing",
            describe(grid)
        ));
    }
    Ok(index)
}

/// The points both coordinates give a value to, in order, with their
/// latitudes and longitudes: a walk of the two in step, so it costs what
/// they hold.
fn both_values(lat: &Coordinate, lon: &Coordinate) -> (Vec<u32>, Vec<f64>, Vec<f64>) {
    // Each coordinate's points, `0..n` for one that gives every point a value.
    fn points(c: &Coordinate) -> Box<dyn Iterator<Item = (u32, f64)> + '_> {
        match &c.cells {
            Some(cells) => Box::new(cells.iter().copied().zip(c.values.iter().copied())),
            // Under §3's point count, a `u32`.
            None => Box::new((0u32..).zip(c.values.iter().copied())),
        }
    }
    let (mut a, mut b) = (points(lat).peekable(), points(lon).peekable());
    let (mut cells, mut lats, mut lons) = (Vec::new(), Vec::new(), Vec::new());
    while let (Some(&(i, la)), Some(&(j, lo))) = (a.peek(), b.peek()) {
        match i.cmp(&j) {
            std::cmp::Ordering::Less => {
                a.next();
            }
            std::cmp::Ordering::Greater => {
                b.next();
            }
            std::cmp::Ordering::Equal => {
                cells.push(i);
                lats.push(la);
                lons.push(lo);
                a.next();
                b.next();
            }
        }
    }
    (cells, lats, lons)
}

/// Whether `grid` is reference 1, a grid's cell centers for DWD and
/// MeteoSwiss, which both publish them as CLAT and CLON; a refusal names
/// reference 1 that way from any center. Another reference is not: DWD's
/// edge midpoints, reference 3, are its ELAT and ELON, and another center
/// numbers its point sets its own way (#2258).
fn on_cell_centers(grid: &UnstructuredGrid) -> bool {
    grid.number_of_grid_in_reference() == 1
}

/// How a refusal names the `axis` half of `grid`'s coordinates, before "of"
/// and the grid: CLAT or CLON for the cell centers, and otherwise the
/// latitudes or the longitudes, with the grid's reference beside them.
fn half_name(axis: UnstructuredAxis, grid: &UnstructuredGrid) -> &'static str {
    match (axis, on_cell_centers(grid)) {
        (UnstructuredAxis::Latitude, true) => "CLAT",
        (_, true) => "CLON",
        (UnstructuredAxis::Latitude, false) => "latitudes",
        (_, false) => "longitudes",
    }
}

/// How a refusal names the message holding the `axis` half of `grid`'s
/// coordinates: the CLAT or CLON message for the cell centers, and
/// otherwise by the axis and the grid's reference, "the reference-3
/// latitude message".
fn message_name(axis: UnstructuredAxis, grid: &UnstructuredGrid) -> String {
    match (axis, on_cell_centers(grid)) {
        (UnstructuredAxis::Latitude, true) => "the CLAT message".to_string(),
        (_, true) => "the CLON message".to_string(),
        (UnstructuredAxis::Latitude, false) => format!(
            "the reference-{} latitude message",
            grid.number_of_grid_in_reference()
        ),
        (_, false) => format!(
            "the reference-{} longitude message",
            grid.number_of_grid_in_reference()
        ),
    }
}

/// How a refusal names a pair of messages of `grid`, as [`message_name`]
/// names each one.
fn message_pair(grid: &UnstructuredGrid) -> String {
    if on_cell_centers(grid) {
        "the CLAT and CLON".to_string()
    } else {
        format!(
            "the reference-{} latitude and longitude messages",
            grid.number_of_grid_in_reference()
        )
    }
}

/// What reading both halves of a grid's coordinates builds for each point:
/// one `f64` a half, whatever width the file stores them in.
const DECODED_BYTES_A_POINT: u64 = 2 * 8;

/// The refusal for `grid` when reading its coordinates would build more than
/// `limit` bytes, asked from the point count its key declares before any of
/// them is read (#2206): `None` without a limit, or within it.
fn past_decoded_limit(grid: &UnstructuredGrid, limit: Option<u64>) -> Option<Error> {
    let limit = limit?;
    let decoded = u64::from(grid.points()).saturating_mul(DECODED_BYTES_A_POINT);
    (decoded > limit).then(|| {
        Error::decode(format!(
            "the coordinates of {} would be read into {decoded} bytes, 8 for each value of its \
             {} in each half, more than the {} allowed here",
            describe(grid),
            counted(grid.points(), "point"),
            counted(limit, "byte")
        ))
    })
}

/// The refusal for coordinates of `grid` that no field in a session on
/// `fields` matches: the field nearest it, and what differs.
fn no_field_matches(grid: &UnstructuredGrid, fields: &[(usize, UnstructuredGrid)]) -> Error {
    let nearest = fields
        .iter()
        .map(|(i, f)| (i, f, differences(grid, f)))
        .min_by_key(|(_, _, d)| d.len());
    let detail = match nearest {
        None => format!(
            "the coordinates are for {}, and no message in this session is on a §3.101 \
             unstructured grid",
            describe(grid)
        ),
        Some((i, field, differ)) => format!(
            "the coordinates are for {}, and no message in this session is on that grid: the \
             nearest, message {i}, is on {} and differs in {}",
            describe(grid),
            describe(field),
            differ.join(", ")
        ),
    };
    Error::InvalidOption {
        detail,
        range_refusal: None,
    }
}

/// Halves of grids read from a file given to [`Session::attach_grid_source`],
/// held until every check on them passes: a refused call keeps nothing.
type Staged = Vec<(UnstructuredGrid, UnstructuredAxis, Arc<Coordinate>)>;

impl Session {
    /// Attach the cell coordinates of an unstructured grid from another file,
    /// so the session's fields on that grid can be drawn (ADR-0019 D2 step 2).
    ///
    /// `bytes` are one of the two files ADR-0019 D1 takes coordinates from:
    ///
    /// - a GRIB2 file holding CLAT or CLON messages, or both: the latitude
    ///   (0/191/1) and longitude (0/191/2) of the points of a §3.101 grid,
    ///   from any center (#2256). DWD publishes each as its own file, so a
    ///   host attaches them one call at a time, in either order. Its other
    ///   messages are not coordinates, and nothing is read from them.
    /// - an ICON grid NetCDF file (#1988), as [`Session::attach_grid_source`]
    ///   reads one. That method reads such a file by range, and a host with a
    ///   large one should hand it a source rather than the whole file.
    ///
    /// A grid with one half stays [`Placement::GridUnresolved`] until the
    /// other arrives, from a later call or from the session's own file.
    ///
    /// A point that either half masks, or gives a `NaN` (as IEEE packing, or
    /// a grid file's variable with no fill value, can), has no position: the
    /// field's value there is never drawn, and the other points keep their
    /// places (#2211).
    ///
    /// Coordinates place the fields in this session that match them on all
    /// four numbers of the grid key: `uuidOfHGrid`, `numberOfGridUsed`,
    /// `numberOfGridInReference` and the point count (D3). A CLAT or CLON
    /// message in `bytes` that matches no field is passed over and named in
    /// the returned [`GridAttachment::skipped`], and the rest are attached,
    /// so a file of coordinates for several of a grid's point sets attaches
    /// the ones a field here is on (#2282). Bytes none of whose coordinates
    /// match are refused. Once both halves of a grid are here, every message
    /// on it is placed: list it again, and its placement reads `placed`. A
    /// call that is refused keeps nothing it was given.
    ///
    /// Two copies of one half of a grid, from one file or two, are the same
    /// coordinate when they give values to the same points and, at each
    /// point, differ by no more than the two packings store them to, and by
    /// no more than a cap. What a packing stores a value to is one step of
    /// its stored integers or 32-bit floats. It is nothing for values stated
    /// exactly, as a grid file's and 64-bit floats are, and for values packed
    /// lossily or by a packing that states no bound, such as JPEG 2000 that
    /// §5 does not call lossless: two such copies must be equal at every
    /// point. Where the packings allow a difference, longitudes are compared
    /// around the circle, so -180° and 180° differ by nothing. The cap is
    /// this reader's, and it may tighten it in any release: today it is
    /// 0.01°, or half the spacing the reader measures between the grid's
    /// cells when that is less and it has both halves of the grid to measure
    /// it from (#2208, #2257). It has both halves when the session has the
    /// grid's other half or these bytes hold it; a half attached before its
    /// other half, and compared then, gets 0.01° alone. So bytes split across
    /// two calls can attach copies that one call with all of them refuses.
    /// Copies that are not the same coordinate have other values.
    ///
    /// A session keeps the first coordinates it has for a grid: CLAT and CLON
    /// in its own file come before any attached, and a half already attached
    /// is not replaced. A half it already has, given again as the same
    /// coordinate, changes nothing and is not refused (#1987), so a host may
    /// attach the same file twice. A half in its own file that gives no
    /// positions, alone or with any other half the session has or is given,
    /// is passed over, and one attached is taken in its place. Several copies
    /// of one half in its own file, or in `bytes`, that are the same
    /// coordinate are one, and the first is used: a file holding the CLAT and
    /// CLON of two ICON-EPS members, which DWD publishes for each member,
    /// places its fields (#2257). Copies with other values are a guess: in
    /// its own file none of them is used, nor any copy of a half one of
    /// whose copies gives no positions, and in `bytes` they are refused.
    /// A copy whose §5, bitmap and §7 are the first's is the same
    /// coordinate, and is not decoded again.
    ///
    /// Reading a coordinate message passes over every point of its grid. A
    /// message that reuses an earlier message's bitmap (§6 indicator 254)
    /// pays for that pass with its §7 alone, and can state a grid of
    /// millions of points in a few bytes. So the reader limits the points it
    /// reads in one call, of `bytes` and of the session's own file, past
    /// the bits those messages store (#2316). The limit is this reader's,
    /// and a release may change it: today 2^25 points. Coordinates with a
    /// bitmap of their own, or none, pay for what they ask, and count
    /// nothing toward it, as DWD's and MeteoSwiss's do. The coordinates in
    /// the session's own file share one such limit over all its grids, and
    /// a half past it is passed over as one that does not decode.
    ///
    /// # Errors
    ///
    /// [`Error::WrongAddressing`] for a session over a container of
    /// variables, asked before the bytes are read.
    /// [`Error::UnsupportedFormat`] for bytes that are neither a GRIB2 file
    /// nor a NetCDF file (a NetCDF file only in a build with the `netcdf`
    /// feature), and what opening them refuses with otherwise.
    /// [`Error::InvalidOption`] when they hold no CLAT or CLON message, or
    /// are a NetCDF file that is no ICON grid file (it lacks `clat`, `clon`,
    /// or the `uuidOfHGrid` or `number_of_grid_used` attribute); when none of
    /// their coordinates match a message in this session, naming the nearest
    /// to the first and the parts of the key that differ; when they hold one
    /// half of a grid twice with other values; and when this session already
    /// has that half of that grid with other values (#2208).
    /// [`Error::Unsupported`] for a grid file whose `centre` attribute is
    /// missing or not DWD's (78). [`Error::Decode`] when a coordinate
    /// message marks no point present, stores less than one bit a present
    /// point or one constant for many; when a grid file's `uuidOfHGrid` is no
    /// UUID, its `number_of_grid_used` no grid number, its `clat` and `clon`
    /// not one value for each cell of one dimension, their units missing or
    /// neither radians nor degrees; when a coordinate
    /// gives a point a latitude past a pole or a longitude more than a full
    /// turn (360°) from the prime meridian, an infinite one included;
    /// and when the grid's two halves, once these bytes complete it, place
    /// nothing: no point has both, or the points all share their places;
    /// and when reading the coordinates would pass the limit above on
    /// points read that their messages' own bytes do not pay for.
    /// [`Error::Canceled`] under a set cancel flag, and then nothing is
    /// kept (#2324). A failure of the source this session is open over,
    /// reading the coordinates in its own file that these are compared
    /// with, is that failure, and then nothing is kept either (#2522):
    /// [`Error::ShortRead`], [`Error::NotFetched`], or [`Error::Decode`]
    /// for an I/O error.
    pub fn attach_grid(&mut self, bytes: Vec<u8>) -> Result<GridAttachment, Error> {
        self.attach_grid_source(bytes)
    }

    /// [`Session::attach_grid`] from a source the host reads through, so a
    /// grid file is read by range rather than handed over whole (#1988,
    /// ADR-0005).
    ///
    /// ICON's grid NetCDF files run from 342 MB (ICON-D2) to 1.86 GB
    /// (global), and the cell centers are two of their many variables. From
    /// such a file this reads the header (for a NetCDF-4 file, its
    /// metadata), and the `clat` and `clon` variables only when the header
    /// matches a field here: never the vertices, the edges or the neighbor
    /// tables. A file of any other format is refused from its first eight
    /// bytes, and the few small reads that look for an HDF5 signature after
    /// a userblock, before any reader is built.
    ///
    /// A grid file names its grid by its `uuidOfHGrid` and
    /// `number_of_grid_used` global attributes, and its point count is the
    /// length of the dimension `clat` and `clon` are on. Its `clat` and
    /// `clon` are the cell centers, which DWD numbers 1 among a grid's point
    /// sets, so they match fields whose `numberOfGridInReference` is 1. That
    /// numbering is DWD's, so a grid file is read only when its `centre`
    /// attribute is 78 (ADR-0019 D3). The values are read with their CF
    /// `scale_factor`, `add_offset` and fill applied, in the units their
    /// `units` attribute names, radians as the ICON files store them or
    /// degrees; a cell either leaves out, or gives a `NaN` that is not its
    /// fill value, has no position, as a masked point of a CLAT or CLON
    /// message has none.
    ///
    /// The grid file states its centers exactly, where DWD's CLAT and CLON
    /// messages pack them at 16 bits; the two agree to within that packing,
    /// so either one after the other changes nothing (#2208).
    /// Everything else, the grid key, the order a session keeps coordinates
    /// in and the refusals, is as [`Session::attach_grid`] says.
    ///
    /// # Errors
    ///
    /// As [`Session::attach_grid`], and any failure of the source.
    pub fn attach_grid_source<S: ByteSource + Send + Sync + 'static>(
        &mut self,
        source: S,
    ) -> Result<GridAttachment, Error> {
        self.attach_grid_source_limited(source, None)
    }

    /// [`Session::attach_grid_source`] for a source nobody chose, such as a
    /// file a host finds beside the one open: a grid whose coordinates would
    /// be read into more than `decoded_limit` bytes is refused before any of
    /// them is read (#2206).
    ///
    /// The limit budgets 16 bytes a point, an `f64` for each half, for the
    /// point count the grid's key declares, which is the count of the field
    /// it matches. What the attach really peaks at is more: the values as
    /// read, the coordinates kept and the index over them come to about 3.5
    /// times that for a grid at the limit (223 to 227 MB for 4 Mi cells under
    /// 64 MiB). That is asked once the source's headers match a
    /// field here, before its CLAT, CLON, `clat` or `clon` values are read,
    /// so a file that declares millions of cells costs its headers. A grid
    /// file can store its centers in far fewer bytes than that, as a
    /// regular grid's deflate to under a bit a cell, so what it stores does
    /// not bound what reading it builds; this does.
    ///
    /// # Errors
    ///
    /// As [`Session::attach_grid_source`], and [`Error::Decode`] when the
    /// grid's coordinates would be read into more than `decoded_limit`
    /// bytes.
    pub fn attach_grid_source_within<S: ByteSource + Send + Sync + 'static>(
        &mut self,
        source: S,
        decoded_limit: u64,
    ) -> Result<GridAttachment, Error> {
        self.attach_grid_source_limited(source, Some(decoded_limit))
    }

    /// [`Session::attach_grid_source`], under `decoded_limit` when there is
    /// one (see [`Session::attach_grid_source_within`]).
    fn attach_grid_source_limited<S: ByteSource + Send + Sync + 'static>(
        &mut self,
        source: S,
        decoded_limit: Option<u64>,
    ) -> Result<GridAttachment, Error> {
        // Asked first, as `message` asks it: a container of variables has no
        // message for coordinates to place, whatever the bytes hold.
        #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
        if matches!(self.reader, Reader::Arrays(_)) {
            return Err(
                Error::wrong_addressing(crate::Addressing::Variables, "attach_grid", None)
                    .with_hint("this session holds none"),
            );
        }
        // Nor has a BUFR file, whose messages are reports (#1997).
        #[cfg(feature = "bufr")]
        if matches!(self.reader, Reader::Bufr(_)) {
            return Err(
                Error::wrong_addressing(crate::Addressing::Features, "attach_grid", None)
                    .with_hint("this session holds none"),
            );
        }
        let source: Bytes = Box::new(source);
        let detection = detect_source(&source)?;
        // A coordinate file has no findings of its own to show a repair in,
        // so one found only after bytes that are not bulletin framing is
        // refused, in the words of that repair (#2245).
        if let Some(repair) = detection.findings().first() {
            return Err(Error::unsupported(format!(
                "grid coordinates are read only from a file that starts with its message or with \
                 bulletin framing, and in these bytes {}",
                repair.message()
            )));
        }
        // Every read this call makes, of these bytes and of the session's
        // own file, shares one budget of unpaid points.
        let spent = AtomicU64::new(0);
        let budget = Budget::for_attach(&spent);
        let (staged, attachment) = match detection.format() {
            CoreFormat::Grib2 => {
                let theirs = fieldglass_grib2::Grib2Reader::from_source(source)?;
                self.stage_messages(&theirs, decoded_limit, &budget)?
            }
            #[cfg(feature = "netcdf")]
            CoreFormat::NetCdf => {
                let reader = fieldglass_netcdf::NetcdfReader::from_source(source)?;
                let arrays = fieldglass_netcdf::NetcdfArrays::open(reader)?;
                (
                    self.stage_grid_file(&arrays, decoded_limit)?,
                    GridAttachment {
                        skipped: Vec::new(),
                        skipped_count: 0,
                    },
                )
            }
            _ => return Err(no_coordinate_format(&detection)),
        };
        self.keep(staged, &budget)?;
        Ok(attachment)
    }

    /// The CLAT and CLON messages in `theirs` that match a field here, read
    /// and checked, and the ones that match none, passed over; or why they
    /// are refused.
    ///
    /// Copies of one half of one grid that agree are one (#2257): the first
    /// is staged, and each other is decoded, compared and let go, unless it
    /// is encoded as the first is ([`Encoding`]). Copies that disagree are a
    /// guess, and refused. Every read is charged to `budget`.
    fn stage_messages(
        &self,
        theirs: &fieldglass_grib2::Grib2Reader<Bytes>,
        decoded_limit: Option<u64>,
        budget: &Budget<'_>,
    ) -> Result<(Staged, GridAttachment), Error> {
        let found: Vec<_> = theirs
            .messages()
            .iter()
            .enumerate()
            .filter_map(|(j, msg)| coordinate_of(msg).map(|(axis, grid)| (j, axis, grid)))
            .collect();
        if found.is_empty() {
            return Err(Error::InvalidOption {
                detail: "these bytes hold no CLAT or CLON message: no latitude (0/191/1) or \
                         longitude (0/191/2) on a §3.101 unstructured grid"
                    .to_string(),
                range_refusal: None,
            });
        }
        let fields = self.unstructured_fields();
        // Looked up once a message, so a file of many costs what it holds.
        let on_a_field: std::collections::HashSet<UnstructuredGrid> =
            fields.iter().map(|(_, f)| *f).collect();
        // Coordinates for a grid no field is on are passed over and named,
        // so a file of several point sets places the ones that are here
        // (#2282); only a file none of whose coordinates are here is
        // refused, naming the first.
        let (found, unmatched): (Vec<_>, Vec<_>) = found
            .into_iter()
            .partition(|(_, _, grid)| on_a_field.contains(grid));
        if found.is_empty() {
            let (_, _, grid) = &unmatched[0];
            return Err(no_field_matches(grid, &fields));
        }
        // Listed up to `MAX_SKIPPED_LISTED`, and each grid's description and
        // reason are worked out once, however many of its messages there
        // are: what a field here is nearest it costs a pass over the fields.
        let mut described: HashMap<(UnstructuredGrid, u16), (UnstructuredGridInfo, String)> =
            HashMap::new();
        let skipped = unmatched
            .iter()
            .take(MAX_SKIPPED_LISTED)
            .map(|(j, _, grid)| {
                let msg = &theirs.messages()[*j];
                let centre = msg.ids().centre;
                let (grid_info, reason) = described
                    .entry((*grid, centre))
                    .or_insert_with(|| {
                        // As `MessageInfo::unstructured_grid` reports it;
                        // the message is on §3.101, so `info` gives it.
                        let grid_info =
                            info(centre, msg.gds()).unwrap_or_else(|| UnstructuredGridInfo {
                                uuid: grid.uuid_text(),
                                number_of_grid_used: grid.number_of_grid_used(),
                                number_of_grid_in_reference: grid.number_of_grid_in_reference(),
                                points: grid.points(),
                                model: None,
                                originating_centre_code: centre,
                            });
                        let reason = match no_field_matches(grid, &fields) {
                            Error::InvalidOption { detail, .. } => detail,
                            other => other.to_string(),
                        };
                        (grid_info, reason)
                    })
                    .clone();
                SkippedCoordinates {
                    // Under the reader's message count, which
                    // `Session::count` gives as a `u32`.
                    message: u32::try_from(*j).unwrap_or(u32::MAX),
                    grid: grid_info,
                    reason,
                }
            })
            .collect();
        let skipped_count = u32::try_from(unmatched.len()).unwrap_or(u32::MAX);
        // The first copy of each half of each grid, in file order; the rest
        // are compared with it once it is read.
        let half_of = |axis: &UnstructuredAxis, grid: &UnstructuredGrid| {
            (*grid, *axis == UnstructuredAxis::Latitude)
        };
        let mut seen = std::collections::HashSet::new();
        let (firsts, copies): (Vec<_>, Vec<_>) = found
            .iter()
            .partition(|(_, axis, grid)| seen.insert(half_of(axis, grid)));
        for (_, _, grid) in &firsts {
            if let Some(refusal) = past_decoded_limit(grid, decoded_limit) {
                return Err(refusal);
            }
        }
        let mine = self.own_messages();
        // A pair in these bytes that would be its grid's only one: when §5
        // and §6 already say it places nothing, refuse it as the decode
        // would, without decoding.
        for (j_lat, _, grid) in firsts
            .iter()
            .filter(|(_, a, _)| *a == UnstructuredAxis::Latitude)
        {
            let in_mine = mine.is_some_and(|r| {
                r.messages()
                    .iter()
                    .any(|m| coordinate_of(m).is_some_and(|(_, g)| g == *grid))
            });
            if in_mine || self.grids.attached.contains_key(grid) {
                continue;
            }
            if let Some((j_lon, _, _)) = firsts
                .iter()
                .find(|(_, a, g)| *a == UnstructuredAxis::Longitude && g == grid)
                && let Some(reason) = crowded_before_decoding(theirs, *j_lat, *j_lon, grid, budget)?
            {
                return Err(Error::decode(reason));
            }
        }
        let mut staged = Staged::new();
        let mut first_of = HashMap::new();
        for (j, axis, grid) in &firsts {
            let values = coordinate_values(theirs, *j, *axis, grid, budget)?;
            first_of.insert(half_of(axis, grid), (*j, staged.len()));
            staged.push((*grid, *axis, values));
        }
        let mut caps: HashMap<UnstructuredGrid, f64> = HashMap::new();
        // Each half's first copy as it was encoded, read when a copy of it
        // first comes up.
        let mut encodings: HashMap<(UnstructuredGrid, bool), Option<Encoding>> = HashMap::new();
        for half in &copies {
            let (j, axis, grid) = *half;
            // The one first copy of this half, staged above.
            let Some(&(j_first, k)) = first_of.get(&half_of(&axis, &grid)) else {
                continue;
            };
            let first = match encodings.entry(half_of(&axis, &grid)) {
                std::collections::hash_map::Entry::Occupied(held) => held.into_mut(),
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(Encoding::of(theirs, j_first)?)
                }
            };
            let encoded_alike = match first {
                Some(first) => first.same_as(theirs, j)?,
                None => false,
            };
            if encoded_alike {
                continue;
            }
            let copy = coordinate_values(theirs, j, axis, &grid, budget)?;
            let agrees = staged[k].2.agreement(&copy, axis).agrees(|| {
                if let Some(&cap) = caps.get(&grid) {
                    return Ok(cap);
                }
                let cap = self.agreement_cap_for(mine, &grid, &staged, budget)?;
                caps.insert(grid, cap);
                Ok(cap)
            })?;
            if !agrees {
                return Err(twice("these bytes hold", axis, &grid));
            }
        }
        Ok((
            staged,
            GridAttachment {
                skipped,
                skipped_count,
            },
        ))
    }

    /// The cell centers of the ICON grid NetCDF file `file`, read and
    /// checked, or why they are refused. Its header is asked everything that
    /// can refuse it before `clat` or `clon` is read.
    #[cfg(feature = "netcdf")]
    fn stage_grid_file(
        &self,
        file: &GridFile,
        decoded_limit: Option<u64>,
    ) -> Result<Staged, Error> {
        use fieldglass_core::array::ArraySource as _;
        let grid = grid_file_key(file.group())?;
        let fields = self.unstructured_fields();
        if !fields.iter().any(|(_, f)| *f == grid) {
            return Err(no_field_matches(&grid, &fields));
        }
        if let Some(refusal) = past_decoded_limit(&grid, decoded_limit) {
            return Err(refusal);
        }
        let mut staged = Staged::new();
        for (name, axis) in [
            ("clat", UnstructuredAxis::Latitude),
            ("clon", UnstructuredAxis::Longitude),
        ] {
            staged.push((grid, axis, grid_file_values(file, name, axis, &grid)?));
        }
        Ok(staged)
    }

    /// The session's own GRIB2 messages, when it is over a GRIB2 file.
    fn own_messages(&self) -> Option<&fieldglass_grib2::Grib2Reader<Bytes>> {
        match &self.reader {
            Reader::Grib2(r) => Some(r),
            #[allow(unreachable_patterns)]
            _ => None,
        }
    }

    /// Keep `staged`, once no half of it differs from one this session
    /// already has and each grid it completes is placed by it. A half the
    /// session already has with the same values, to within what their
    /// packings store, is passed over: attaching it again changes nothing
    /// (#1987, #2208), and the session keeps the first it was given. What
    /// it reads of the session's own file is charged to `budget`.
    fn keep(&mut self, staged: Staged, budget: &Budget<'_>) -> Result<(), Error> {
        let mine = self.own_messages();
        // Measured once a grid, and only for a grid whose copies need it.
        let caps: std::cell::RefCell<HashMap<UnstructuredGrid, f64>> = Default::default();
        let cap_of = |grid: &UnstructuredGrid, staged: &[_]| -> Result<f64, Error> {
            let known = caps.borrow().get(grid).copied();
            if let Some(cap) = known {
                return Ok(cap);
            }
            let cap = self.agreement_cap_for(mine, grid, staged, budget)?;
            caps.borrow_mut().insert(*grid, cap);
            Ok(cap)
        };
        let mut repeated = vec![false; staged.len()];
        for (k, (grid, axis, values)) in staged.iter().enumerate() {
            let other = other_axis(*axis);
            let attached = self.grids.attached.get(grid);
            let cap = || cap_of(grid, &staged);
            // A half this session holds is kept: one already attached, or
            // one in its own file that gives positions with some other half
            // it has or is given here. A half in the file that places
            // nothing with any of them is passed over, and this one taken.
            let mut held = attached.and_then(|h| h.get(*axis)).cloned();
            if held.is_none()
                && let Some(r) = mine
                && let Some(in_file) = in_file_half(r, grid, *axis, &cap, budget)?
            {
                let others: Vec<Arc<Coordinate>> = in_file_half(r, grid, other, &cap, budget)?
                    .into_iter()
                    .chain(attached.and_then(|h| h.get(other)).cloned())
                    .chain(
                        staged
                            .iter()
                            .filter(|(g, a, _)| g == grid && *a == other)
                            .map(|(_, _, v)| v.clone()),
                    )
                    .collect();
                let places = others.is_empty()
                    || others.iter().any(|o| {
                        let (lat, lon) = in_order(*axis, &in_file, o);
                        build_index(grid, lat, lon).is_ok()
                    });
                held = places.then_some(in_file);
            }
            if let Some(held) = held {
                if !held.agreement(values, *axis).agrees(cap)? {
                    return Err(Error::InvalidOption {
                        detail: format!(
                            "this session already has other values for the {} of {}, and \
                             keeps the first it was given",
                            half_name(*axis, grid),
                            describe(grid)
                        ),
                        range_refusal: None,
                    });
                }
                repeated[k] = true;
            }
        }
        let staged: Staged = staged
            .into_iter()
            .zip(repeated)
            .filter_map(|(half, repeated)| (!repeated).then_some(half))
            .collect();
        // Each grid these bytes complete must then be placed by what the
        // session would have: say why not, rather than keep halves that
        // leave it unresolved with no reason given. The index that places
        // it is the one `place_unstructured` would build from the same
        // halves in the same order, so it is kept as the grid's placement
        // rather than built again at the first listing (#2207).
        let mut placements: Vec<(UnstructuredGrid, SpatialIndex)> = Vec::new();
        let mut asked: Vec<UnstructuredGrid> = Vec::new();
        for (grid, _, _) in &staged {
            if asked.contains(grid) {
                continue;
            }
            asked.push(*grid);
            let cap = || cap_of(grid, &staged);
            let half = |axis| -> Result<Vec<Arc<Coordinate>>, Error> {
                let in_file = match mine {
                    Some(r) => in_file_half(r, grid, axis, &cap, budget)?,
                    None => None,
                };
                Ok(in_file
                    .into_iter()
                    .chain(
                        self.grids
                            .attached
                            .get(grid)
                            .and_then(|h| h.get(axis))
                            .cloned(),
                    )
                    .chain(
                        staged
                            .iter()
                            .filter(|(g, a, _)| g == grid && *a == axis)
                            .map(|(_, _, v)| v.clone()),
                    )
                    .collect())
            };
            match first_placing(
                grid,
                &half(UnstructuredAxis::Latitude)?,
                &half(UnstructuredAxis::Longitude)?,
            ) {
                Some(Err(reason)) => return Err(Error::decode(reason)),
                Some(Ok(index)) => placements.push((*grid, index)),
                None => {}
            }
        }
        let placed = self
            .grids
            .placed
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        for (grid, axis, values) in staged {
            self.grids
                .attached
                .entry(grid)
                .or_default()
                .set(axis, values);
            placed.remove(&grid);
        }
        for (grid, index) in placements {
            placed.insert(grid, Some(Arc::new(placement_over(&grid, index))));
        }
        Ok(())
    }

    /// Every message of this session on a §3.101 grid, with its grid.
    fn unstructured_fields(&self) -> Vec<(usize, UnstructuredGrid)> {
        match &self.reader {
            Reader::Grib2(r) => r
                .messages()
                .iter()
                .enumerate()
                .filter_map(|(i, m)| identity(m.gds()).map(|g| (i, g)))
                .collect(),
            // Only GRIB2 has the template.
            #[allow(unreachable_patterns)]
            _ => Vec::new(),
        }
    }

    /// [`agreement_cap`] for `grid`: over the index of its placement when it
    /// has one, and otherwise over the first pair that places it of the
    /// halves at hand, the first copy of each in `mine`, the session's own
    /// file, then those attached, then `staged`. What it reads of `mine` is
    /// charged to `budget`. An error only for a failure of the source, as
    /// [`in_file_first`] says (#2324, #2522).
    fn agreement_cap_for(
        &self,
        mine: Option<&fieldglass_grib2::Grib2Reader<Bytes>>,
        grid: &UnstructuredGrid,
        staged: &[(UnstructuredGrid, UnstructuredAxis, Arc<Coordinate>)],
        budget: &Budget<'_>,
    ) -> Result<f64, Error> {
        if let Some(Some(placed)) = self.grids.placed().get(grid)
            && let GridGeometry::Lookup(index) = &placed.geometry
        {
            return Ok(agreement_cap(Some(index)));
        }
        let half = |axis| -> Result<Vec<Arc<Coordinate>>, Error> {
            let in_file = match mine {
                Some(r) => in_file_first(r, grid, axis, budget)?,
                None => None,
            };
            Ok(in_file
                .into_iter()
                .chain(
                    self.grids
                        .attached
                        .get(grid)
                        .and_then(|h| h.get(axis))
                        .cloned(),
                )
                .chain(
                    staged
                        .iter()
                        .filter(|(g, a, _)| g == grid && *a == axis)
                        .map(|(_, _, v)| v.clone()),
                )
                .collect())
        };
        Ok(spacing_cap(
            grid,
            &half(UnstructuredAxis::Latitude)?,
            &half(UnstructuredAxis::Longitude)?,
        ))
    }

    /// The placement of message `i`'s §3.101 grid, when this session has
    /// coordinates for it that place something: built the first time a grid
    /// is asked about, or by the attach that completes it, and kept
    /// (ADR-0019 D5). `None` for any other template.
    ///
    /// A build canceled partway (#2324) is an error, `canceled`, and so is
    /// one whose source failed (#2522): `short_read`, `not_fetched`, or
    /// `decode` for an I/O error. Either keeps nothing: the grid is built
    /// again by the next call that asks about it, and what the failed build
    /// charged to the session's budget for its own file is given back. Until then a build on another thread can
    /// find those points spent.
    pub(super) fn unstructured_placement(
        &self,
        reader: &fieldglass_grib2::Grib2Reader<Bytes>,
        i: usize,
    ) -> Result<Option<Arc<Georef>>, Error> {
        let Some(grid) = identity(reader.messages()[i].gds()) else {
            return Ok(None);
        };
        if let Some(kept) = self.grids.placed().get(&grid) {
            return Ok(kept.clone());
        }
        // Built with the lock released, so a slow build on one thread does
        // not hold up another's lookup of a grid already placed. Two threads
        // that miss the same grid each build it. The builds are equal unless
        // the session's one budget for its own file runs out between them
        // (`MAX_UNPAID_POINTS`): only a file whose coordinates reuse a
        // bitmap spends it, and there one build can place the grid and the
        // other leave it unresolved, whichever is inserted last kept.
        let budget = Budget::for_own_file(&self.grids.own_unpaid);
        let built = match self.place_unstructured(reader, &grid, &budget) {
            Ok(built) => built.map(Arc::new),
            Err(e) => {
                budget.refund();
                return Err(e);
            }
        };
        self.grids.placed().insert(grid, built.clone());
        Ok(built)
    }

    /// `grid`'s placement from the first coordinates this session has for it
    /// that place something, in the order of ADR-0019 D2: its own file's,
    /// then attached ones.
    ///
    /// The halves are tried in pairs, the file's before attached ones, and
    /// the first pair that gives positions wins: at least one point with
    /// both a latitude and a longitude, and points that do not all share a
    /// place. So a half in the file that does not decode, or that places
    /// nothing with the other, is passed over for one attached, which
    /// [`Session::attach_grid`] accepts in its place. Two messages in the
    /// file for one half are one when they agree, and otherwise a guess, and
    /// neither is used ([`in_file_half`]).
    ///
    /// `None` when no pair places the grid: it stays `grid_unresolved`.
    ///
    /// What it reads of the file is charged to the session's one budget for
    /// its own file, over all its grids ([`MAX_UNPAID_POINTS`]). A half
    /// that would pass it is passed over as one that does not decode is, so
    /// a file whose grids reuse one bitmap places the first grids asked
    /// about and leaves the rest unresolved.
    ///
    /// An error only for a failure of the source: a decode canceled partway
    /// (#2324), or one whose read came back short, named keys the source was
    /// never given, or failed (#2522), is no half that does not decode, and
    /// is passed up rather than over.
    fn place_unstructured(
        &self,
        reader: &fieldglass_grib2::Grib2Reader<Bytes>,
        grid: &UnstructuredGrid,
        budget: &Budget<'_>,
    ) -> Result<Option<Georef>, Error> {
        // With nothing attached, the file's own pair is the only one, so
        // when §5 and §6 already say it places nothing, nothing is decoded.
        // The half in the file is its first copy, so the first copies say.
        if !self.grids.attached.contains_key(grid)
            && let (Some(j_lat), Some(j_lon)) = (
                in_file_messages(reader, grid, UnstructuredAxis::Latitude).next(),
                in_file_messages(reader, grid, UnstructuredAxis::Longitude).next(),
            )
            && crowded_before_decoding(reader, j_lat, j_lon, grid, budget)?.is_some()
        {
            return Ok(None);
        }
        let cap = || self.agreement_cap_for(Some(reader), grid, &[], budget);
        let half = |axis| -> Result<Vec<Arc<Coordinate>>, Error> {
            Ok(in_file_half(reader, grid, axis, &cap, budget)?
                .into_iter()
                .chain(
                    self.grids
                        .attached
                        .get(grid)
                        .and_then(|h| h.get(axis))
                        .cloned(),
                )
                .collect())
        };
        let lats = half(UnstructuredAxis::Latitude)?;
        let lons = half(UnstructuredAxis::Longitude)?;
        Ok(match first_placing(grid, &lats, &lons) {
            Some(Ok(index)) => Some(placement_over(grid, index)),
            _ => None,
        })
    }
}

/// The placement of `grid`'s fields on `index`, the index over its cell
/// centers.
fn placement_over(grid: &UnstructuredGrid, index: SpatialIndex) -> Georef {
    Georef::from_container(
        &GridGeometry::Lookup(index),
        // §3.101 states no scanning mode: the points are in the order of
        // the grid's own list, which is the order `grib2_scan` reads for a
        // template with none.
        Scan::north_down(),
        "unstructured_grid",
        None,
        Placement::NoRaster,
        Some((grid.points(), 1)),
    )
}

/// The `axis` coordinate of `grid` in `reader`'s file, when it holds one
/// message for it, or several that are one coordinate, and that message
/// decodes to positions.
///
/// DWD publishes a CLAT and a CLON for each ICON-EPS member, which differ
/// only in the member's number, so a file of several members' holds each
/// half several times (#2257). Copies that agree ([`Coordinate::agreement`],
/// within `cap`, which is asked only of copies not the same bit for bit)
/// are one coordinate, and the first is used. Copies that disagree are a
/// guess, as [`Session::attach_grid`] refuses two such in one attached
/// file (ADR-0019 D2), so none is used; so is a file where one copy does
/// not decode to positions.
///
/// Each copy after the first is decoded, compared and let go in turn, so
/// at most two are held at once; a copy encoded as the first is
/// ([`Encoding`]) agrees without being decoded. What is read is charged to
/// `budget`, and a half that would pass it is not used.
///
/// A failure of the source in a decode, or in measuring `cap`, is an error
/// rather than a half that is not used: a cancel (#2324), and a short read,
/// keys the source was never given or an I/O error (#2522).
fn in_file_half(
    reader: &fieldglass_grib2::Grib2Reader<Bytes>,
    grid: &UnstructuredGrid,
    axis: UnstructuredAxis,
    cap: &dyn Fn() -> Result<f64, Error>,
    budget: &Budget<'_>,
) -> Result<Option<Arc<Coordinate>>, Error> {
    let mut copies = in_file_messages(reader, grid, axis);
    let Some(j_first) = copies.next() else {
        return Ok(None);
    };
    let Some(first) = passed_over(coordinate_values(reader, j_first, axis, grid, budget))? else {
        return Ok(None);
    };
    let mut measured = None;
    let mut encoding = None;
    for j in copies {
        if encoding.is_none() {
            encoding = Some(Encoding::of(reader, j_first)?);
        }
        if let Some(Some(e)) = &encoding
            && e.same_as(reader, j)?
        {
            continue;
        }
        let Some(copy) = passed_over(coordinate_values(reader, j, axis, grid, budget))? else {
            return Ok(None);
        };
        let agrees = first.agreement(&copy, axis).agrees(|| {
            if let Some(cap) = measured {
                return Ok(cap);
            }
            let cap = cap()?;
            measured = Some(cap);
            Ok(cap)
        })?;
        if !agrees {
            return Ok(None);
        }
    }
    Ok(Some(first))
}

/// The first message in `reader`'s file for the `axis` coordinate of
/// `grid` that decodes to positions, whatever the others say: what the
/// grid's spacing is measured from before its copies are compared
/// ([`agreement_cap`]). What is read is charged to `budget`. An error only
/// for a failure of the source: a cancel (#2324), a short read, keys the
/// source was never given, or an I/O error (#2522).
fn in_file_first(
    reader: &fieldglass_grib2::Grib2Reader<Bytes>,
    grid: &UnstructuredGrid,
    axis: UnstructuredAxis,
    budget: &Budget<'_>,
) -> Result<Option<Arc<Coordinate>>, Error> {
    for j in in_file_messages(reader, grid, axis) {
        if let Some(found) = passed_over(coordinate_values(reader, j, axis, grid, budget))? {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

/// The messages in `reader`'s file for the `axis` coordinate of `grid`, in
/// file order.
fn in_file_messages<'a>(
    reader: &'a fieldglass_grib2::Grib2Reader<Bytes>,
    grid: &'a UnstructuredGrid,
    axis: UnstructuredAxis,
) -> impl Iterator<Item = usize> + 'a {
    reader
        .messages()
        .iter()
        .enumerate()
        .filter(move |(_, m)| coordinate_of(m).is_some_and(|(a, g)| a == axis && g == *grid))
        .map(|(j, _)| j)
}

/// The index of the first pair of halves that places `grid`, latitudes
/// outermost so the first of each list is paired first.
///
/// `None` when either list is empty; otherwise why the first pair places
/// nothing, when none does.
fn first_placing(
    grid: &UnstructuredGrid,
    lats: &[Arc<Coordinate>],
    lons: &[Arc<Coordinate>],
) -> Option<Result<SpatialIndex, String>> {
    let mut first_reason = None;
    for lat in lats {
        for lon in lons {
            match build_index(grid, lat, lon) {
                Ok(index) => return Some(Ok(index)),
                Err(reason) => {
                    first_reason.get_or_insert(reason);
                }
            }
        }
    }
    first_reason.map(Err)
}

/// The other half of a grid's coordinates.
fn other_axis(axis: UnstructuredAxis) -> UnstructuredAxis {
    match axis {
        UnstructuredAxis::Latitude => UnstructuredAxis::Longitude,
        _ => UnstructuredAxis::Latitude,
    }
}

/// `this` (the `axis` half) and `other`, as `(latitudes, longitudes)`.
fn in_order<'a>(
    axis: UnstructuredAxis,
    this: &'a Coordinate,
    other: &'a Coordinate,
) -> (&'a Coordinate, &'a Coordinate) {
    match axis {
        UnstructuredAxis::Latitude => (this, other),
        _ => (other, this),
    }
}

/// The refusal for one half of `grid` given twice with other values, where
/// copies must agree to be one.
fn twice(source: &str, axis: UnstructuredAxis, grid: &UnstructuredGrid) -> Error {
    Error::InvalidOption {
        detail: format!(
            "{source} the {} of {} twice, with other values, and which to keep would be a guess",
            half_name(axis, grid),
            describe(grid)
        ),
        range_refusal: None,
    }
}

/// The refusal for coordinates handed over in bytes `detection` found to be
/// neither of the two ADR-0019 D1 reads them from.
fn no_coordinate_format(detection: &fieldglass_core::Detection) -> Error {
    let what = match detection.format() {
        CoreFormat::NetCdf => "these bytes are a NetCDF file, and this build was compiled \
                               without the `netcdf` feature that reads a grid file"
            .to_string(),
        // The refusal `Session::open` gives, with detection's reason.
        CoreFormat::Unknown => super::no_container(detection),
        other => format!("these bytes are {}", super::format_words(other)),
    };
    Error::UnsupportedFormat {
        detail: format!(
            "grid coordinates are GRIB2 CLAT and CLON messages or an ICON grid NetCDF file, and \
             {what}"
        ),
    }
}

/// The grid an ICON grid NetCDF file states its `clat` and `clon` for, from
/// its header alone: the `uuidOfHGrid` and `number_of_grid_used` global
/// attributes, reference 1 (DWD's number for the cell centers), and the
/// length of the dimension the two are on.
#[cfg(feature = "netcdf")]
fn grid_file_key(group: &fieldglass_core::array::Group) -> Result<UnstructuredGrid, Error> {
    use fieldglass_core::array::{AttributeValue, attribute};
    let not_a_grid_file = |missing: &str| Error::InvalidOption {
        detail: format!(
            "this NetCDF file is no ICON grid file: it has no {missing}, so it gives no cell \
             centers for a named grid"
        ),
        range_refusal: None,
    };
    let uuid = attribute(&group.attributes, "uuidOfHGrid")
        .ok_or_else(|| not_a_grid_file("`uuidOfHGrid` attribute"))?;
    let number = attribute(&group.attributes, "number_of_grid_used")
        .ok_or_else(|| not_a_grid_file("`number_of_grid_used` attribute"))?;
    let clat = group
        .array_qualified("clat")
        .ok_or_else(|| not_a_grid_file("`clat` variable"))?;
    let clon = group
        .array_qualified("clon")
        .ok_or_else(|| not_a_grid_file("`clon` variable"))?;
    // The reference numbering is DWD's (ADR-0019 D3), so the file must say
    // it is one of DWD's grids.
    match attribute(&group.attributes, "centre").and_then(AttributeValue::number) {
        Some(c) if c == f64::from(CENTRE_DWD) => {}
        Some(c) => {
            return Err(Error::unsupported(format!(
                "this grid file is for a grid of center {c}, and this build reads grid files \
                 only for DWD's (78), whose numbering of a grid's point sets it knows"
            )));
        }
        None => {
            return Err(Error::unsupported(
                "this grid file has no numeric `centre` attribute, and this build reads grid \
                 files only for DWD's (78), whose numbering of a grid's point sets it knows",
            ));
        }
    }
    let uuid_bytes = match uuid {
        AttributeValue::Text(text) => parse_uuid(text),
        _ => None,
    }
    .ok_or_else(|| {
        Error::decode(format!(
            "the grid file's `uuidOfHGrid` is {}, not a UUID such as \
             c6b12daa-91ad-6404-5b26-c1b6452a2a20",
            attribute_text(uuid)
        ))
    })?;
    // §3.101 holds the grid number in three octets.
    let number = number
        .number()
        .filter(|n| n.fract() == 0.0 && (0.0..=f64::from(0x00ff_ffff_u32)).contains(n))
        .ok_or_else(|| {
            Error::decode(format!(
                "the grid file's `number_of_grid_used` is {}, not a grid number from 0 to \
                 16777215",
                attribute_text(number)
            ))
        })?;
    if clat.dimensions.len() != 1 || clat.dimensions != clon.dimensions {
        return Err(Error::decode(format!(
            "the grid file's `clat` is on ({}) and its `clon` on ({}), not both on one \
             dimension of cells",
            clat.dimensions.join(", "),
            clon.dimensions.join(", ")
        )));
    }
    let cells = group
        .dimensions
        .iter()
        .find(|d| d.name == clat.dimensions[0])
        .map(|d| d.length)
        .ok_or_else(|| {
            Error::decode(format!(
                "the grid file's `clat` is on a dimension `{}` it does not declare",
                clat.dimensions[0]
            ))
        })?;
    let cells = u32::try_from(cells).map_err(|_| {
        Error::decode(format!(
            "the grid file's `clat` has {cells} cells, more than a GRIB2 field can have points"
        ))
    })?;
    // A whole number from 0 to 2^24 - 1, checked above.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let number = number as u32;
    Ok(UnstructuredGrid::new(uuid_bytes, number, 1, cells))
}

/// An attribute's value as a refusal quotes it.
#[cfg(feature = "netcdf")]
fn attribute_text(value: &fieldglass_core::array::AttributeValue) -> String {
    use fieldglass_core::array::AttributeValue;
    match value {
        AttributeValue::Text(t) => format!("\"{t}\""),
        AttributeValue::Numbers(n) if n.is_empty() => "an empty list".to_string(),
        AttributeValue::Numbers(n) => {
            let numbers: Vec<String> = n.iter().map(ToString::to_string).collect();
            numbers.join(", ")
        }
        AttributeValue::Opaque(o) => o.clone(),
        // `AttributeValue` is `#[non_exhaustive]`.
        #[allow(unreachable_patterns)]
        _ => "a value this build does not read".to_string(),
    }
}

/// The 16 bytes of a UUID written as RFC 9562 text, 8-4-4-4-12 hex digits
/// in either case, as `uuidOfHGrid` is in the ICON grid files.
#[cfg(feature = "netcdf")]
fn parse_uuid(text: &str) -> Option<[u8; 16]> {
    let groups: Vec<&str> = text.trim().split('-').collect();
    if groups.iter().map(|g| g.len()).ne([8, 4, 4, 4, 12]) {
        return None;
    }
    let digits = groups.concat();
    let mut out = [0u8; 16];
    for (k, byte) in out.iter_mut().enumerate() {
        let pair = digits.get(2 * k..2 * k + 2)?;
        if !pair.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        *byte = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(out)
}

/// An ICON grid NetCDF file, as [`Session::attach_grid_source`] opens one.
#[cfg(feature = "netcdf")]
type GridFile = fieldglass_netcdf::NetcdfArrays<
    fieldglass_netcdf::NetcdfReader<Bytes>,
    fieldglass_netcdf::DatasetView,
    Bytes,
>;

/// The grid file's `name` variable as the `axis` half of `grid`, in
/// degrees, read whole and by itself, or why it is no list of positions.
#[cfg(feature = "netcdf")]
fn grid_file_values(
    file: &dyn fieldglass_core::array::ArraySource,
    name: &str,
    axis: UnstructuredAxis,
    grid: &UnstructuredGrid,
) -> Result<Arc<Coordinate>, Error> {
    use fieldglass_core::array::{AttributeValue, attribute};
    let what = format!("the grid file's `{name}`");
    let units = file
        .array(name)
        .and_then(|d| match attribute(&d.attributes, "units") {
            Some(AttributeValue::Text(units)) => Some(units.trim().to_ascii_lowercase()),
            _ => None,
        })
        .ok_or_else(|| {
            Error::decode(format!(
                "{what} states no units, so whether it is in radians or degrees would be a guess"
            ))
        })?;
    let to_degrees = match units.as_str() {
        "radian" | "radians" | "rad" => true,
        "degree" | "degrees" | "degree_north" | "degrees_north" | "degree_east"
        | "degrees_east" => false,
        _ => {
            return Err(Error::decode(format!(
                "{what} is in \"{units}\", which is neither radians nor degrees"
            )));
        }
    };
    // One range for the one axis: the whole variable.
    #[allow(clippy::single_range_in_vec_init)]
    let region = [0..u64::from(grid.points())];
    let mut values = super::read_physical(file, name, &region)?;
    if to_degrees {
        for v in values.iter_mut().flatten() {
            *v = v.to_degrees();
        }
    }
    checked(
        Coordinate::of(values, None).read_from_grid_file(),
        axis,
        &what,
    )
}

#[cfg(test)]
mod one_point {
    /// A GRIB2 message of one point on a 1 by 1 lat/lon grid: eccodes' `GRIB2`
    /// sample with `Ni` and `Nj` set to 1 and one value, 179 bytes, in
    /// simple packing (template 5.0). Written out here because a published
    /// crate's library tests cannot read `tests/fixtures`, which the package
    /// leaves out.
    pub(super) const ONE_POINT: [u8; 179] = [
        0x47, 0x52, 0x49, 0x42, 0xff, 0xff, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0xb3, 0x00, 0x00, 0x00, 0x15, 0x01, 0x00, 0x62, 0x00, 0x00, 0x04, 0x00, 0x01, 0x07, 0xd7,
        0x03, 0x17, 0x0c, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x48, 0x03, 0x00, 0x00, 0x00,
        0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01,
        0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x30, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1e, 0x84, 0x80, 0x00,
        0x1e, 0x84, 0x80, 0x00, 0x00, 0x00, 0x00, 0x22, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0xff, 0x80, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x01, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x15, 0x05, 0x00, 0x00,
        0x00, 0x01, 0x00, 0x00, 0x3f, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x06, 0x06, 0xff, 0x00, 0x00, 0x00, 0x05, 0x07, 0x37, 0x37, 0x37, 0x37,
    ];
}

/// A build with GRIB2 and no NetCDF reader still knows a grid file when it
/// is handed one, and says which feature reads it (#1988).
#[cfg(all(test, not(feature = "netcdf")))]
mod netcdf_compiled_out {
    use super::*;

    // The grid file is refused for its format before the session's
    // messages are asked anything, so any GRIB2 session will do.
    use super::one_point::ONE_POINT;

    #[test]
    fn a_grid_file_is_refused_naming_the_feature_that_reads_it() {
        // A classic NetCDF header is all detection reads.
        let mut grid = b"CDF\x01".to_vec();
        grid.resize(32, 0);
        let mut session = Session::open(ONE_POINT.to_vec()).expect("the field opens");
        match session.attach_grid(grid) {
            Err(Error::UnsupportedFormat { detail }) => assert!(
                detail.contains("NetCDF") && detail.contains("`netcdf`"),
                "{detail}"
            ),
            other => panic!("expected an UnsupportedFormat naming `netcdf`, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod same_coordinate {
    use super::{Agreement, Coordinate, UnstructuredAxis, agreement_cap};

    /// Whether two latitudes are one coordinate with no index to measure
    /// the grid's spacing over: under the fixed limit alone.
    trait Agrees {
        fn agrees_with(&self, other: &Coordinate) -> bool;
    }
    impl Agrees for Coordinate {
        fn agrees_with(&self, other: &Coordinate) -> bool {
            self.agreement(other, UnstructuredAxis::Latitude)
                .agrees(|| Ok(agreement_cap(None)))
                .expect("no cancel")
        }
    }

    /// The same values on other points are another coordinate: attaching one
    /// after the other is no repeat (#1987).
    #[test]
    fn the_same_values_at_other_points_are_not_the_same() {
        let a = Coordinate::of(vec![Some(1.0), None, Some(2.0)], None);
        let b = Coordinate::of(vec![None, Some(1.0), Some(2.0)], None);
        assert!(!a.agrees_with(&b));
        assert!(a.agrees_with(&Coordinate::of(vec![Some(1.0), None, Some(2.0)], None)));
    }

    /// Every point given a value is another coordinate from one that masks
    /// a point, though the values it does give match.
    #[test]
    fn a_masked_point_is_not_the_same_as_every_point() {
        let all = Coordinate::of(vec![Some(1.0), Some(2.0)], None);
        let masked = Coordinate::of(vec![Some(1.0), Some(2.0), None], None);
        assert!(!all.agrees_with(&masked));
        assert!(!masked.agrees_with(&all));
    }

    /// Values stated exactly must be equal, and nothing nearer will do; 0
    /// and -0 are equal, a latitude or longitude of either being the
    /// equator or the prime meridian.
    #[test]
    fn values_stated_exactly_must_be_equal() {
        let a = Coordinate::of(vec![Some(0.0), Some(1.0)], None);
        let b = Coordinate::of(vec![Some(-0.0), Some(1.0)], None);
        assert!(a.agrees_with(&b));
        assert_eq!(
            a.agreement(&b, UnstructuredAxis::Longitude),
            Agreement::Same
        );
        let near = Coordinate::of(vec![Some(0.0), Some(1.0 + f64::EPSILON)], None);
        assert!(!a.agrees_with(&near));
    }

    /// A packed coordinate agrees with another to within the two steps
    /// together, and no further, and never past a hundredth of a degree
    /// (#2208). The values and steps are powers of two, so each sum is exact.
    #[test]
    fn packed_values_agree_to_within_both_steps() {
        const STEP: f64 = 1.0 / 1024.0;
        let exact = |v: f64| Coordinate::of(vec![Some(1.0), Some(v)], None);
        let packed = |v: f64, step: f64| exact(v).packed_to(step);
        assert!(packed(2.0, STEP).agrees_with(&exact(2.0 + STEP)));
        assert!(exact(2.0 - STEP).agrees_with(&packed(2.0, STEP)));
        assert!(!packed(2.0, STEP).agrees_with(&exact(2.0 + 2.0 * STEP)));
        assert!(packed(2.0, STEP).agrees_with(&packed(2.0 + 2.0 * STEP, STEP)));
        assert!(!packed(2.0, STEP).agrees_with(&packed(2.0 + 3.0 * STEP, STEP)));
        // A step past the limit allows the limit.
        assert!(packed(2.0, 1.0).agrees_with(&exact(2.0 + 1.0 / 128.0)));
        assert!(!packed(2.0, 1.0).agrees_with(&exact(2.0 + 1.0 / 64.0)));
        assert!(packed(2.0, 1.0).agrees_with(&exact(2.0099)));
        assert!(!packed(2.0, 1.0).agrees_with(&exact(2.0101)));
        // At other points, the step does not help.
        let elsewhere = Coordinate::of(vec![None, Some(1.0), Some(2.0)], None);
        assert!(!packed(2.0, STEP).agrees_with(&elsewhere.packed_to(STEP)));
    }

    /// The same values bit for bit are the same whatever the cap, which is
    /// then never measured; values that differ within the steps ask it, and
    /// agree only within it (#2257).
    #[test]
    fn the_cap_is_asked_only_of_values_that_differ() {
        let a = Coordinate::of(vec![Some(1.0), Some(2.0)], None).packed_to(0.5);
        let same = Coordinate::of(vec![Some(1.0), Some(2.0)], None).packed_to(0.5);
        assert_eq!(
            a.agreement(&same, UnstructuredAxis::Latitude),
            Agreement::Same
        );
        assert!(
            a.agreement(&same, UnstructuredAxis::Latitude)
                .agrees(|| panic!("measured"))
                .expect("no cancel")
        );
        let off = Coordinate::of(vec![Some(1.0), Some(2.25)], None).packed_to(0.5);
        let compared = a.agreement(&off, UnstructuredAxis::Latitude);
        assert_eq!(compared, Agreement::Within(0.25));
        assert!(compared.agrees(|| Ok(0.25)).expect("no cancel"));
        assert!(!compared.agrees(|| Ok(0.125)).expect("no cancel"));
        // Past both steps is other values, whatever the cap.
        let far = Coordinate::of(vec![Some(1.0), Some(3.5)], None).packed_to(0.5);
        assert_eq!(
            a.agreement(&far, UnstructuredAxis::Latitude),
            Agreement::Differ
        );
    }

    /// Longitudes are compared around the circle: -180° and 180° are one
    /// meridian, and so are 359.999° and 0.001° to within their steps.
    /// Latitudes are not.
    #[test]
    fn longitudes_agree_across_the_antimeridian() {
        const STEP: f64 = 1.0 / 256.0;
        let lon = |v: f64| Coordinate::of(vec![Some(v)], None).packed_to(STEP);
        let compare = |a: f64, b: f64, axis| lon(a).agreement(&lon(b), axis);
        assert_eq!(
            compare(-180.0, 180.0, UnstructuredAxis::Longitude),
            Agreement::Within(0.0)
        );
        assert!(matches!(
            compare(-180.0 + STEP, 180.0, UnstructuredAxis::Longitude),
            Agreement::Within(d) if (d - STEP).abs() < 1e-12
        ));
        assert!(matches!(
            compare(360.0 - STEP, 0.0, UnstructuredAxis::Longitude),
            Agreement::Within(d) if (d - STEP).abs() < 1e-12
        ));
        assert_eq!(
            compare(-180.0, 180.0, UnstructuredAxis::Latitude),
            Agreement::Differ
        );
        assert_eq!(
            compare(-179.0, 180.0, UnstructuredAxis::Longitude),
            Agreement::Differ
        );
    }

    /// The cap is the fixed limit with no index, and half the spacing an
    /// index measures when that is less (#2257). Four points 0.004° apart
    /// along the equator measure 0.004°, so the cap is 0.002°; 0.1° apart,
    /// the limit.
    #[test]
    fn the_cap_is_half_the_spacing_of_a_fine_grid() {
        let row = |spacing: f64| {
            let lons: Vec<f64> = (0..4).map(|k| f64::from(k) * spacing).collect();
            fieldglass_core::SpatialIndex::new(4, 1, &[0.0; 4], &lons).expect("an index")
        };
        assert_eq!(agreement_cap(None), super::AGREEMENT_LIMIT_DEG);
        let fine = agreement_cap(Some(&row(0.004)));
        assert!((fine - 0.002).abs() < 1e-9, "{fine}");
        assert_eq!(agreement_cap(Some(&row(0.1))), super::AGREEMENT_LIMIT_DEG);
    }
}

/// The step each §5 template gives, read from a real §5 by the GRIB2 reader
/// (#2208).
#[cfg(test)]
mod packing_steps {
    use super::one_point::ONE_POINT;
    use super::packing_step;

    /// `ONE_POINT` with its §5 replaced by template `number` and `payload`,
    /// the octets from 12 on, and the template the reader parses from it.
    fn template(number: u16, payload: &[u8]) -> fieldglass_grib2::DataRepresentationTemplate {
        let at = |bytes: &[u8], section: u8| {
            let mut s = 16;
            while bytes[s + 4] != section {
                s += u32::from_be_bytes(bytes[s..s + 4].try_into().expect("4")) as usize;
            }
            s
        };
        let s5 = at(&ONE_POINT, 5);
        let s6 = at(&ONE_POINT, 6);
        let mut section = Vec::new();
        section.extend_from_slice(
            &u32::try_from(11 + payload.len())
                .expect("fits")
                .to_be_bytes(),
        );
        section.push(5);
        section.extend_from_slice(&1u32.to_be_bytes());
        section.extend_from_slice(&number.to_be_bytes());
        section.extend_from_slice(payload);
        let mut bytes = [&ONE_POINT[..s5], &section, &ONE_POINT[s6..]].concat();
        let total = bytes.len() as u64;
        bytes[8..16].copy_from_slice(&total.to_be_bytes());
        let reader = fieldglass_grib2::Grib2Reader::from_bytes(bytes).expect("parses");
        reader.messages()[0].drs().template.clone()
    }

    /// `R` = 1.0, `E` = -3 and `D` = 1 (sign-magnitude), then `rest`.
    fn scaled(rest: &[u8]) -> Vec<u8> {
        let mut p = vec![0x3f, 0x80, 0, 0, 0x80, 3, 0, 1];
        p.extend_from_slice(rest);
        p
    }

    /// 2^-3 · 10^-1.
    const STEP: f64 = 0.125 * 0.1;

    #[test]
    fn each_packing_of_scaled_integers_steps_by_one_integer() {
        // §5.0: bits, type of values.
        let simple = template(0, &scaled(&[16, 0]));
        // §5.2: bits, type, group splitting, missing management, two
        // missing substitutes, group count, reference and bits of the
        // widths, of the lengths, the length increment and last length.
        let complex_rest = [
            16, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0,
            0, 1, 0,
        ];
        let complex = template(2, &scaled(&complex_rest));
        // §5.3: §5.2 then the order of spatial differencing and the extra
        // descriptors' width.
        let mut diff_rest = complex_rest.to_vec();
        diff_rest.extend_from_slice(&[1, 2]);
        let spatial = template(3, &scaled(&diff_rest));
        // §5.41: bits, type.
        let png = template(41, &scaled(&[16, 0]));
        // §5.42: bits, type, CCSDS flags, block size, reference sample
        // interval.
        let ccsds = template(42, &scaled(&[16, 0, 14, 32, 0, 128]));
        // §5.40: bits, type, lossless (0) or lossy (1), compression ratio.
        let lossless = template(40, &scaled(&[16, 0, 0, 255]));
        let lossy = template(40, &scaled(&[16, 0, 1, 10]));
        // §5.50002: bits, type, first-order widths, group splitting, and
        // the rest of the general-extended header.
        let second = template(
            50002,
            &scaled(&[16, 0, 8, 1, 0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0]),
        );
        for (name, t) in [
            ("simple", &simple),
            ("complex", &complex),
            ("spatial differencing", &spatial),
            ("PNG", &png),
            ("CCSDS", &ccsds),
            ("lossless JPEG 2000", &lossless),
            ("second-order", &second),
        ] {
            let step = packing_step(t, 90.0);
            assert!((step - STEP).abs() < 1e-18, "{name}: {step} from {t:?}");
        }
        assert_eq!(
            packing_step(&lossy, 90.0),
            0.0,
            "lossy JPEG 2000 states no bound"
        );
    }

    /// IEEE floating point steps by its rounding: one unit in the last place
    /// of a 32-bit float at the largest value, and nothing at 64 bits.
    #[test]
    fn ieee_values_step_by_the_rounding_of_their_type() {
        let single = template(4, &[1]);
        let double = template(4, &[2]);
        assert_eq!(packing_step(&single, 90.0), 90.0 * 2f64.powi(-23));
        assert_eq!(packing_step(&single, 0.0), 0.0);
        assert_eq!(packing_step(&double, 90.0), 0.0);
        // And a template that states no bound.
        let run_length = template(200, &[8, 0, 0, 0, 0, 0]);
        assert_eq!(packing_step(&run_length, 90.0), 0.0);
    }
}

#[cfg(test)]
mod refusal_words {
    use fieldglass_core::UnstructuredGrid;
    use fieldglass_grib2::UnstructuredAxis;

    use super::{Coordinate, half_name, message_name, pair_name, past_decoded_limit};

    /// The limit is on 16 bytes a point, and a grid that fits it exactly is
    /// read.
    #[test]
    fn the_decoded_limit_is_sixteen_bytes_a_point() {
        let grid = UnstructuredGrid::new([7; 16], 47, 1, 1000);
        assert!(past_decoded_limit(&grid, None).is_none());
        assert!(past_decoded_limit(&grid, Some(16_000)).is_none());
        let refused = past_decoded_limit(&grid, Some(15_999)).expect("refused");
        assert!(
            refused.message().ends_with(
                "would be read into 16000 bytes, 8 for each value of its 1000 points in each \
                 half, more than the 15999 bytes allowed here"
            ),
            "{}",
            refused.message()
        );
    }

    /// A refusal names each half as the message or the grid file's variable
    /// it came from (#2206).
    #[test]
    fn a_pair_is_named_by_where_each_half_came_from() {
        let message = || Coordinate::of(vec![Some(1.0)], None);
        let file = || Coordinate {
            from_grid_file: true,
            ..message()
        };
        let centers = UnstructuredGrid::new([7; 16], 47, 1, 1000);
        assert_eq!(
            pair_name(&message(), &message(), &centers),
            "the CLAT and CLON"
        );
        assert_eq!(
            pair_name(&file(), &file(), &centers),
            "the grid file's `clat` and `clon`"
        );
        assert_eq!(
            pair_name(&message(), &file(), &centers),
            "the CLAT and the grid file's `clon`"
        );
        assert_eq!(
            pair_name(&file(), &message(), &centers),
            "the grid file's `clat` and the CLON"
        );
    }

    /// CLAT and CLON are the cell centers, reference 1. Messages on another
    /// point set, such as DWD's edge midpoints (ELAT and ELON, reference 3),
    /// are named by their axis and their reference instead (#2258).
    #[test]
    fn coordinates_off_the_cell_centers_are_not_named_clat_and_clon() {
        let message = || Coordinate::of(vec![Some(1.0)], None);
        let edges = UnstructuredGrid::new([7; 16], 47, 3, 1000);
        assert_eq!(
            pair_name(&message(), &message(), &edges),
            "the reference-3 latitude and longitude messages"
        );
        assert_eq!(
            message_name(UnstructuredAxis::Latitude, &edges),
            "the reference-3 latitude message"
        );
        assert_eq!(
            message_name(UnstructuredAxis::Longitude, &edges),
            "the reference-3 longitude message"
        );
        assert_eq!(half_name(UnstructuredAxis::Latitude, &edges), "latitudes");
        assert_eq!(half_name(UnstructuredAxis::Longitude, &edges), "longitudes");
        let centers = UnstructuredGrid::new([7; 16], 47, 1, 1000);
        assert_eq!(
            message_name(UnstructuredAxis::Longitude, &centers),
            "the CLON message"
        );
        assert_eq!(half_name(UnstructuredAxis::Latitude, &centers), "CLAT");
    }
}
