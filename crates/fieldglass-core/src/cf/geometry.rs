//! Functions that find which axes of an array are horizontal, vertical or
//! time, and list the arrays that can be drawn.
//!
//! An array is often 3-D or 4-D, such as time × level × latitude × longitude,
//! and only conventions say which axis is which. CF says it on each axis's 1-D
//! coordinate array, through its `units`, `standard_name` and `axis`
//! attributes:
//!
//! - [`detect_axis`] finds the latitude and longitude axes, as an
//!   [`AxisKind`].
//! - [`is_time_axis`] finds a time axis.
//! - [`vertical_axis`] finds a vertical axis and which way its values
//!   increase, as a [`VerticalAxis`].
//!
//! Some grids aren't regular and give a latitude and longitude for every cell,
//! in a pair of 2-D arrays a `coordinates` attribute names.
//! [`curvilinear_pair`] finds that pair as a [`CurvilinearPair`], and
//! [`curvilinear_axes`] says which of the array's axes it covers.
//!
//! [`renderable_arrays`] lists the arrays a map can be drawn from: numeric, at
//! least 2-D, and not themselves coordinates. [`undrawable_arrays`] lists the
//! rest with the reason for each, so a host can show why an array isn't
//! offered.
//!
//! For a slice on a regular latitude and longitude grid,
//! [`corner_and_regularity`] reads a coordinate's first and last values and
//! whether its spacing is even, and [`synthesize_geometry`] builds the grid
//! from the two coordinates as a [`SliceGeometry`]. [`read_plane`] reads one
//! 2-D plane of an array through a region read, and [`extract_plane`] cuts one
//! out of an array already in memory.

use crate::FieldglassError;
use crate::array::{
    ArrayDescription, Attribute, AttributeValue, Dimension, ElementType, Group, LeftOut,
    LeftOutCause, attribute,
};
use crate::bytes::checked_usize;
use crate::error::counted;
use crate::error::quoted;
use std::collections::HashMap;

/// The horizontal axis a coordinate array represents. Spelled `"latitude"`
/// and `"longitude"` with serde, as [`LeftOutCause::GridCoordinate`] names
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum AxisKind {
    /// The array is the grid's latitude / y axis.
    Latitude,
    /// The array is the grid's longitude / x axis.
    Longitude,
}

/// A text attribute. A number stored under the name is not text, however it
/// would print; the CF attributes this reads are text by definition.
fn text<'a>(array: &'a ArrayDescription, name: &str) -> Option<&'a str> {
    attribute(&array.attributes, name).and_then(AttributeValue::text)
}

/// Classify a coordinate array's axis by CF conventions, in priority order:
/// `units` → `standard_name` → `axis` → a name heuristic. Returns `None` for a
/// coordinate that matches none (e.g. a vertical or time axis).
pub fn detect_axis(array: &ArrayDescription) -> Option<AxisKind> {
    axis_from_attributes(array).or_else(|| axis_from_name(&array.name))
}

/// What [`detect_axis`] says, when it says it from the array's name alone:
/// none of `units`, `standard_name` or `axis` named the axis, and the name is
/// one of the spellings it reads, such as `lat`, `y`, `lon` or `x` (#1687).
///
/// A name is the weakest evidence of the four. A projected `x` in meters is
/// read as longitude by it, so a caller that knows those attributes were not
/// all read can say the axis was placed by its name.
pub fn axis_by_name_alone(array: &ArrayDescription) -> Option<AxisKind> {
    match axis_from_attributes(array) {
        Some(_) => None,
        None => axis_from_name(&array.name),
    }
}

/// Whether `array` says in its own CF attributes that it is a latitude: a
/// `units` of `degrees_north` or a spelling of it [`detect_axis`] reads, or a
/// `standard_name` of `latitude` (CF §4.1).
///
/// Narrower than [`detect_axis`] on purpose. An `axis` of `Y` names a
/// vertical image axis, which a projected `y` in meters also is, and a name
/// is the weakest evidence there is, so neither says the values must be
/// degrees. A coordinate that says so and holds a value no latitude can is
/// wrong per CF, and placement refuses it rather than showing the field
/// unplaced (#1305).
pub(crate) fn states_latitude(array: &ArrayDescription) -> bool {
    text(array, "units").and_then(axis_from_units) == Some(AxisKind::Latitude)
        || text(array, "standard_name").map(str::trim) == Some("latitude")
}

/// How far past a pole a latitude may sit and still be read as one: a pole
/// stored as `f32`, or scaled from a packed integer, can land a little past 90.
const POLE_SLACK: f64 = 1e-3;

/// `lat` read as a latitude: a value within [`POLE_SLACK`] past a pole is
/// that pole, exactly, and one further out is `None` (#1305).
///
/// A pole stored as `f32` or scaled from a packed integer lands a hair past
/// 90, and placed as it was stored, it is a row no box up to the pole holds.
pub(crate) fn pole_snapped(lat: f64) -> Option<f64> {
    if lat > 90.0 {
        (lat <= 90.0 + POLE_SLACK).then_some(90.0)
    } else if lat < -90.0 {
        (lat >= -90.0 - POLE_SLACK).then_some(-90.0)
    } else {
        Some(lat)
    }
}

/// Every latitude within [`POLE_SLACK`] past a pole set to that pole, and the
/// rest left as they are, for [`values_out_of_range`] to judge (#1305).
pub(crate) fn snap_to_poles(lats: &mut [f64]) {
    for lat in lats {
        if let Some(snapped) = pole_snapped(*lat) {
            *lat = snapped;
        }
    }
}

/// How far a 1-D longitude axis may run, first value to last, and how far
/// from zero any of its values may sit: twice around the globe. A wider axis
/// repeats every longitude more than twice, which no grid of distinct columns
/// needs; one with a halo of a few repeated columns, or stored as 0 to 720 or
/// -180 to 540, stays inside it.
const LONGITUDE_TURNS: f64 = 720.0;

/// Whether `values` hold no `kind` in degrees: `Some` with their lowest and
/// highest finite value when they don't, `None` when they may (#1719).
///
/// A latitude lies in -90 to 90. A longitude is periodic, so every value
/// names one, and an axis stored past 360 is still a longitude: what no
/// longitude axis does is run more than twice around the globe, or sit more
/// than twice around it from zero, outside -720 to 720. That is a rule for
/// one 1-D axis. The longitudes of a 2-D grid can run wider: RTOFS's
/// tripolar grid stores 74 to 1019 across its Arctic fold.
///
/// Non-finite values are skipped, since a 2-D coordinate may be masked
/// outside a swath. A projected `x` or `y` in meters, read as a longitude or
/// latitude from its name alone, usually fails one of these.
pub fn values_out_of_range(kind: AxisKind, values: &[f64]) -> Option<(f64, f64)> {
    let (min, max) =
        values
            .iter()
            .filter(|v| v.is_finite())
            .fold(None, |range: Option<(f64, f64)>, &v| match range {
                None => Some((v, v)),
                Some((min, max)) => Some((min.min(v), max.max(v))),
            })?;
    let past = match kind {
        AxisKind::Latitude => min < -90.0 - POLE_SLACK || max > 90.0 + POLE_SLACK,
        AxisKind::Longitude => {
            max - min > LONGITUDE_TURNS || min < -LONGITUDE_TURNS || max > LONGITUDE_TURNS
        }
    };
    past.then_some((min, max))
}

/// The CF attribute steps of [`detect_axis`]: `units`, then
/// `standard_name`, then `axis`.
fn axis_from_attributes(array: &ArrayDescription) -> Option<AxisKind> {
    if let Some(units) = text(array, "units")
        && let Some(kind) = axis_from_units(units)
    {
        return Some(kind);
    }
    if let Some(std) = text(array, "standard_name") {
        match std.trim() {
            "latitude" => return Some(AxisKind::Latitude),
            "longitude" => return Some(AxisKind::Longitude),
            _ => {}
        }
    }
    match text(array, "axis").map(str::trim) {
        Some("Y") => Some(AxisKind::Latitude),
        Some("X") => Some(AxisKind::Longitude),
        _ => None,
    }
}

/// Whether a coordinate array is a time axis by CF conventions (§4.4):
/// `axis = "T"`, `standard_name = "time"`, or `units` of the form
/// `<time unit> since <reference>`, the one form CF requires of a time
/// coordinate (OISST states nothing else).
///
/// Separate from [`detect_axis`] rather than a third [`AxisKind`], because that
/// enum answers where a field sits on the Earth, and a time axis places nothing.
pub fn is_time_axis(array: &ArrayDescription) -> bool {
    if text(array, "axis").map(str::trim) == Some("T")
        || text(array, "standard_name").map(str::trim) == Some("time")
    {
        return true;
    }
    text(array, "units").is_some_and(|units| {
        let lower = units.trim().to_ascii_lowercase();
        lower.split_once(" since ").is_some_and(|(unit, _)| {
            matches!(
                unit.trim(),
                "second"
                    | "seconds"
                    | "sec"
                    | "secs"
                    | "s"
                    | "minute"
                    | "minutes"
                    | "min"
                    | "mins"
                    | "hour"
                    | "hours"
                    | "hr"
                    | "hrs"
                    | "h"
                    | "day"
                    | "days"
                    | "d"
                    | "week"
                    | "weeks"
                    | "month"
                    | "months"
                    | "year"
                    | "years"
            )
        })
    })
}

/// The way a vertical coordinate's values increase, as CF's `positive`
/// attribute states it (§4.3): `Up` for a height, `Down` for a depth or a
/// pressure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Positive {
    /// Values increase upward: a height above the surface.
    Up,
    /// Values increase downward: a depth below the surface, or a pressure.
    Down,
}

/// A vertical coordinate, as CF §4.3 identifies one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerticalAxis {
    /// Which way the values increase, or `None` for a vertical axis nothing
    /// orients: an `axis = "Z"` with no `positive`, no pressure units and no
    /// standard name that fixes a direction.
    pub positive: Option<Positive>,
    /// Whether a profile along it is spaced by the logarithm of its values: an
    /// atmospheric pressure. A sea pressure (`dbar`, `decibar`) is a pressure
    /// too, and runs down, but is drawn linear like the depth it stands for.
    pub log_pressure: bool,
}

/// Whether a coordinate array is a vertical axis, and which way its values
/// increase, by CF conventions (§4.3, "Vertical (Height or Depth)
/// Coordinate", and Appendix D for the parametric coordinates).
///
/// CF §4.3: "A vertical coordinate will be identifiable by: units of pressure;
/// or the presence of the positive attribute with a value of up or down (case
/// insensitive)", and "the vertical type may be indicated additionally by
/// providing the standard_name attribute … and/or the axis attribute with the
/// value Z". `positive` is required unless the units are a pressure.
///
/// So the direction is read, in order, from:
/// 1. `positive`, `up` or `down`;
/// 2. units of pressure, which is `Down`, since pressure falls with height;
/// 3. a `standard_name` whose definition fixes the direction: `depth`, the
///    pressures and the atmosphere sigma coordinates grow downward; `height`,
///    `altitude`, the ln-pressure, hybrid-height, ocean sigma and ocean s
///    coordinates grow upward, each from its Appendix D formula;
///
/// and an `axis = "Z"` coordinate none of those orient is vertical with no
/// direction (`positive: None`): a host leaves it in storage order rather than
/// guess. Anything else is `None`.
///
/// One rule for every oriented axis: a `Down` axis is drawn with its values
/// increasing down the page. That puts the surface at the bottom of a pressure
/// axis (1000 hPa below 10 hPa) and at the top of a depth axis (0 m above
/// 5000 m), from the file's own attributes.
pub fn vertical_axis(array: &ArrayDescription) -> Option<VerticalAxis> {
    let units = text(array, "units")
        .map(pressure_unit)
        .unwrap_or(PressureUnit::None);
    let stated = match text(array, "positive").map(|p| p.trim().to_ascii_lowercase()) {
        Some(p) if p == "up" => Some(Positive::Up),
        Some(p) if p == "down" => Some(Positive::Down),
        _ => None,
    };
    let named = text(array, "standard_name").and_then(standard_name_direction);
    let positive = stated
        .or((units != PressureUnit::None).then_some(Positive::Down))
        .or(named);
    let z = text(array, "axis").map(str::trim) == Some("Z");
    if positive.is_none() && !z {
        return None;
    }
    Some(VerticalAxis {
        positive,
        log_pressure: units == PressureUnit::Atmospheric,
    })
}

/// The direction a CF standard name fixes for a vertical coordinate, from its
/// definition, for the names a file states without `positive`:
///
/// * `depth`, and the pressures `air_pressure` and `sea_water_pressure`, grow
///   downward.
/// * `height` and `altitude` grow upward.
/// * The parametric coordinates of Appendix D, from their formulas:
///   `atmosphere_sigma_coordinate` (`p = ptop + sigma·(ps − ptop)`) and
///   `atmosphere_hybrid_sigma_pressure_coordinate` (`p = a·p0 + b·ps`) grow
///   with pressure, so downward. `atmosphere_ln_pressure_coordinate`
///   (`p = p0·exp(−lev)`) grows as pressure falls, so upward.
///   `atmosphere_hybrid_height_coordinate` (`z = a + b·orog`, `a` a height)
///   grows upward. `ocean_sigma_coordinate` (`z = eta + sigma·(depth + eta)`,
///   `z` positive upwards) and the s-coordinates (`ocean_s_coordinate`,
///   `ocean_s_coordinate_g1`, `ocean_s_coordinate_g2`, where
///   `−1 ≤ s ≤ 0`, 0 at the surface and −1 at the bottom) grow upward.
///
/// Others are not guessed at: `ocean_sigma_z_coordinate` states its direction
/// in `positive` (Appendix D requires it), and `atmosphere_sleve_coordinate`
/// and `ocean_double_sigma_coordinate` define their heights through functions
/// whose direction the formula alone does not fix.
fn standard_name_direction(name: &str) -> Option<Positive> {
    match name.trim() {
        "depth"
        | "air_pressure"
        | "sea_water_pressure"
        | "atmosphere_sigma_coordinate"
        | "atmosphere_hybrid_sigma_pressure_coordinate" => Some(Positive::Down),
        "height"
        | "altitude"
        | "atmosphere_ln_pressure_coordinate"
        | "atmosphere_hybrid_height_coordinate"
        | "ocean_sigma_coordinate"
        | "ocean_s_coordinate"
        | "ocean_s_coordinate_g1"
        | "ocean_s_coordinate_g2" => Some(Positive::Up),
        _ => None,
    }
}

/// Whether a coordinate array is an air pressure stated in pascals, which a
/// host may show in hectopascals: `units` is `Pa` and no `standard_name`
/// says it is something else, or `standard_name` is `air_pressure` and
/// `units` is `Pa`, `pascal` or `pascals`.
///
/// Narrower than [`vertical_axis`]'s test for a pressure: a `standard_name`
/// of any other quantity (a stress in `Pa`, say), a scale factor (`100 Pa`)
/// or a different pressure unit is `false`. The array's values are not
/// converted here.
#[must_use]
pub fn is_pressure_in_pascals(array: &ArrayDescription) -> bool {
    let units = text(array, "units").map(str::trim);
    match attribute(&array.attributes, "standard_name") {
        None => units == Some("Pa"),
        Some(name) => {
            name.text().map(str::trim) == Some("air_pressure")
                && matches!(units, Some("Pa" | "pascal" | "pascals"))
        }
    }
}

/// What kind of pressure a `units` string names, if any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PressureUnit {
    /// Not a pressure.
    None,
    /// A pressure drawn on log spacing: the pascal family, the bar and
    /// millibar, the atmosphere and the mercury columns.
    Atmospheric,
    /// The decibar, the ocean's pressure unit: about a metre of sea water.
    Sea,
}

/// Whether `units` names a pressure, the test CF §4.3 makes with UDUNITS. The
/// spellings files use rather than all UDUNITS parses: the pascal with its
/// common prefixes and as `N m-2`, the bar family (`mb` as the millibar it
/// means on a vertical axis, not UDUNITS' millibarn), the atmosphere, the torr
/// and the mercury columns. A leading scale factor (`100 Pa`) is allowed.
/// Case-insensitive, since every spelling here is a pressure in either case.
fn pressure_unit(units: &str) -> PressureUnit {
    let lower = units.trim().to_ascii_lowercase();
    // `100 Pa`, `1e2 Pa`: a positive number, then the unit.
    let unit = match lower.split_once(char::is_whitespace) {
        Some((factor, rest)) if factor.parse::<f64>().is_ok_and(|f| f > 0.0) => rest.trim(),
        _ => lower.as_str(),
    };
    match unit {
        "pa" | "hpa" | "kpa" | "mpa" | "dapa" | "pascal" | "pascals" | "hectopascal"
        | "hectopascals" | "kilopascal" | "kilopascals" | "n m-2" | "n/m2" | "n m^-2"
        | "n m**-2" | "n.m-2" | "bar" | "bars" | "mbar" | "mb" | "millibar" | "millibars"
        | "cbar" | "atm" | "atmosphere" | "atmospheres" | "torr" | "mmhg" | "mm hg" | "inhg"
        | "in hg" => PressureUnit::Atmospheric,
        "dbar" | "decibar" | "decibars" => PressureUnit::Sea,
        _ => PressureUnit::None,
    }
}

/// CF latitude/longitude `units` test. Accepts the canonical `degrees_north` /
/// `degrees_east` family and the spelling variants CF permits
/// (`degree_north`, `degreesN`, `degree_N`, …). Case-insensitive on the
/// direction token; a leading `degree`/`degrees` (singular or plural) is
/// required so a bare `"north"` does not match.
fn axis_from_units(units: &str) -> Option<AxisKind> {
    let u = units.trim();
    let rest = u
        .strip_prefix("degrees")
        .or_else(|| u.strip_prefix("degree"))?;
    // Allow an optional separator between the degree token and the direction.
    let dir = rest.trim_start_matches(['_', ' ']);
    match dir.to_ascii_lowercase().as_str() {
        "north" | "n" => Some(AxisKind::Latitude),
        "east" | "e" => Some(AxisKind::Longitude),
        _ => None,
    }
}

/// Last-resort name heuristic when CF metadata is absent. Recognizes the common
/// `lat`/`latitude`/`y` and `lon`/`longitude`/`x` spellings.
fn axis_from_name(name: &str) -> Option<AxisKind> {
    match name.to_ascii_lowercase().as_str() {
        "lat" | "latitude" | "y" | "nav_lat" | "yc" => Some(AxisKind::Latitude),
        "lon" | "long" | "longitude" | "x" | "nav_lon" | "xc" => Some(AxisKind::Longitude),
        _ => None,
    }
}

/// Join a group path and a name the way [`Group::arrays_qualified`] does.
fn qualify(path: &str, name: &str) -> String {
    if path.is_empty() {
        name.to_string()
    } else {
        format!("{path}/{name}")
    }
}

/// One array as the CF rules see it: its qualified name, the group it sits
/// in, its description, and its axes with their lengths.
#[derive(Debug)]
pub(crate) struct Entry<'g> {
    /// Path-qualified, as [`Group::arrays_qualified`] spells it.
    pub(crate) name: String,
    /// The path of the group holding it, empty for the root.
    pub(crate) group: String,
    pub(crate) array: &'g ArrayDescription,
    /// Its axes in declared order, each named as the group that declares it
    /// qualifies it and sized from that group's dimensions: its own group,
    /// or the nearest enclosing one that declares the name, as netCDF-4
    /// scopes a dimension (#2751). One that no such group declares is named
    /// as its own group qualifies it, `0` long, as the NetCDF view always
    /// did.
    pub(crate) dims: Vec<Dimension>,
}

impl Entry<'_> {
    /// A coordinate array is 1-D and shares its name with its single axis (a
    /// `lat(lat)` array).
    fn is_coordinate(&self) -> bool {
        self.dims.len() == 1 && self.dims[0].name == self.name
    }

    fn dim_names(&self) -> impl Iterator<Item = &str> {
        self.dims.iter().map(|d| d.name.as_str())
    }
}

/// Every array in a group tree, flattened, with the root group's attributes
/// — where WRF keeps its projection.
#[derive(Debug)]
pub(crate) struct Catalog<'g> {
    pub(crate) entries: Vec<Entry<'g>>,
    pub(crate) globals: &'g [Attribute],
    /// The positions of `entries` in the order of their names, ties in
    /// listing order, built once lookups by name have searched them in turn
    /// [`SEARCHES_BEFORE_SORTING`] times: one placement looks up a few names,
    /// and a listing looks up every array's (#2495).
    by_name: std::cell::OnceCell<Vec<u32>>,
    /// How many lookups by name have searched `entries` in turn.
    searches: std::cell::Cell<u32>,
}

/// How many searches of a [`Catalog`]'s entries in turn it takes before it
/// sorts them: a placement asks for a handful of names, and sorting costs
/// more than that many searches.
const SEARCHES_BEFORE_SORTING: u32 = 8;

/// The fewest items a list of names holds before it is looked up by name
/// rather than searched in turn (#2495). Below it a search is as quick, and
/// a small tree allocates what it did before.
const INDEXED_FROM: usize = 64;

impl<'g> Catalog<'g> {
    pub(crate) fn new(root: &'g Group) -> Self {
        /// One group of the walk, with the path it is qualified by and the
        /// group enclosing it. The chain lives on the stack, so a walk whose
        /// names are all in their own group allocates nothing for it.
        struct Scope<'s, 'g> {
            path: &'s str,
            group: &'g Group,
            /// The first of a name the group declares, as a search of its
            /// dimensions in turn finds it: through a map when there are
            /// many, rather than a search per axis (#2495).
            lengths: Option<HashMap<&'g str, u64>>,
            up: Option<&'s Scope<'s, 'g>>,
        }
        impl<'s, 'g> Scope<'s, 'g> {
            fn length(&self, name: &str) -> Option<u64> {
                match &self.lengths {
                    Some(lengths) => lengths.get(name).copied(),
                    None => self
                        .group
                        .dimensions
                        .iter()
                        .find(|d| d.name == name)
                        .map(|d| d.length),
                }
            }
        }
        fn walk<'g>(
            group: &'g Group,
            path: &str,
            up: Option<&Scope<'_, 'g>>,
            out: &mut Vec<Entry<'g>>,
        ) {
            let lengths = (group.dimensions.len() >= INDEXED_FROM).then(|| {
                let mut lengths = HashMap::with_capacity(group.dimensions.len());
                for d in &group.dimensions {
                    lengths.entry(d.name.as_str()).or_insert(d.length);
                }
                lengths
            });
            let scope = Scope {
                path,
                group,
                lengths,
                up,
            };
            for array in &group.arrays {
                let dims = array
                    .dimensions
                    .iter()
                    .map(|name| {
                        // Its own group's, or the nearest enclosing group's
                        // that declares the name, as netCDF-4 scopes a
                        // dimension (#2751); its own, `0` long, when none
                        // does. The groups above are looked at only for a
                        // name its own group lacks.
                        let (home, length) = match scope.length(name) {
                            Some(length) => (path, length),
                            None => std::iter::successors(scope.up, |s| s.up)
                                .find_map(|s| Some((s.path, s.length(name)?)))
                                .unwrap_or((path, 0)),
                        };
                        Dimension {
                            name: qualify(home, name),
                            length,
                        }
                    })
                    .collect();
                out.push(Entry {
                    name: qualify(path, &array.name),
                    group: path.to_string(),
                    array,
                    dims,
                });
            }
            for child in &group.groups {
                let child_path = if child.name.is_empty() {
                    path.to_string()
                } else {
                    qualify(path, &child.name)
                };
                walk(child, &child_path, Some(&scope), out);
            }
        }
        let mut entries = Vec::new();
        walk(root, "", None, &mut entries);
        Self {
            entries,
            globals: &root.attributes,
            by_name: std::cell::OnceCell::new(),
            searches: std::cell::Cell::new(0),
        }
    }

    /// The first entry, in listing order, named `name` that `keep` keeps:
    /// searched in turn for the first few lookups, and then in the names'
    /// order.
    fn first_named(&self, name: &str, keep: impl Fn(&Entry<'g>) -> bool) -> Option<&Entry<'g>> {
        let sorted = self.by_name.get().or_else(|| {
            let searches = self.searches.get();
            // Past `u32::MAX` entries a position does not fit: searched in
            // turn, which no tree that fits in memory reaches.
            if searches < SEARCHES_BEFORE_SORTING
                || self.entries.len() < INDEXED_FROM
                || u32::try_from(self.entries.len()).is_err()
            {
                self.searches.set(searches.saturating_add(1));
                return None;
            }
            Some(self.by_name.get_or_init(|| {
                let mut order: Vec<u32> = (0..self.entries.len())
                    .map(|i| u32::try_from(i).unwrap_or(u32::MAX))
                    .collect();
                // Stable, so a name listed twice keeps its listing order.
                order.sort_by(|&a, &b| self.entry(a).name.cmp(&self.entry(b).name));
                order
            }))
        });
        match sorted {
            None => self.entries.iter().find(|e| e.name == name && keep(e)),
            Some(order) => {
                let first = order.partition_point(|&i| self.entry(i).name.as_str() < name);
                order[first..]
                    .iter()
                    .map(|&i| self.entry(i))
                    .take_while(|e| e.name == name)
                    .find(|e| keep(e))
            }
        }
    }

    /// The entry at a position `by_name` holds, which is always one.
    fn entry(&self, i: u32) -> &Entry<'g> {
        &self.entries[i as usize]
    }

    /// An array by its qualified name.
    pub(crate) fn find(&self, name: &str) -> Option<&Entry<'g>> {
        self.first_named(name, |_| true)
    }

    /// An array an attribute names, looked up in the group of the array that
    /// named it.
    pub(crate) fn resolve(&self, group: &str, name: &str) -> Option<&Entry<'g>> {
        self.find(&qualify(group, name))
    }

    /// The coordinate array of an axis, if it has one: 1-D, and named for it.
    pub(crate) fn coordinate_of(&self, dim_name: &str) -> Option<&Entry<'g>> {
        self.first_named(dim_name, Entry::is_coordinate)
    }

    /// Every axis with a coordinate array, and the horizontal kind that array
    /// is. Non-horizontal axes (time, level) are absent.
    fn axis_by_dim(&self) -> Vec<(&str, AxisKind)> {
        self.entries
            .iter()
            .filter(|e| e.is_coordinate())
            .filter_map(|e| detect_axis(e.array).map(|kind| (e.name.as_str(), kind)))
            .collect()
    }

    /// The 2-D lat/lon pair an array's CF `coordinates` attribute names, with
    /// the two axes they span.
    ///
    /// CF lets an array point at coordinates it is not indexed by
    /// (`coordinates = "Longitude Latitude Date"` is what RTOFS writes, and
    /// `Date` is a time), so every name is resolved and then kept only if it is
    /// a 2-D array over two of the array's *own* axes. What survives is
    /// classified by [`detect_axis`].
    ///
    /// `None` unless exactly one latitude and one longitude survive **and they
    /// agree on their axes**. Two latitudes, a lone longitude, or a pair laid
    /// out over different axes describe a grid this cannot place, and guessing
    /// would put the field somewhere wrong rather than leaving it in the source
    /// projection where the user can see it is unplaced.
    pub(crate) fn curvilinear(&self, entry: &Entry<'_>) -> Option<CurvilinearPair> {
        let named = text(entry.array, "coordinates")?;
        let (mut lat, mut lon) = (None, None);
        for name in named.split_whitespace() {
            let Some(candidate) = self.resolve(&entry.group, name) else {
                continue;
            };
            // Two axes, both the array's own: a `coordinates` list may name a
            // 1-D time axis alongside the spatial pair.
            let own: Vec<&str> = entry.dim_names().collect();
            if candidate.dims.len() != 2 || !candidate.dim_names().all(|d| own.contains(&d)) {
                continue;
            }
            let found = Some((candidate.name.clone(), candidate.dims.clone()));
            match detect_axis(candidate.array) {
                Some(AxisKind::Latitude) if lat.is_none() => lat = found,
                Some(AxisKind::Longitude) if lon.is_none() => lon = found,
                // A second array of a kind already found: the attribute names
                // two latitudes, and which one places the grid is not something
                // to pick by declaration order.
                Some(_) => return None,
                None => {}
            }
        }
        let (lat, lat_dims) = lat?;
        let (lon, lon_dims) = lon?;
        // The pair must be laid out the same way, or there is no single raster
        // for them to describe.
        if lat_dims != lon_dims {
            return None;
        }
        Some(CurvilinearPair {
            lat,
            lon,
            y_dim: lat_dims[0].name.clone(),
            x_dim: lat_dims[1].name.clone(),
        })
    }
}

/// The two 2-D auxiliary coordinate arrays a CF `coordinates` attribute
/// names, and the two axes they span (#445).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurvilinearPair {
    /// The qualified name of the 2-D latitude array.
    pub lat: String,
    /// The qualified name of the 2-D longitude array.
    pub lon: String,
    /// The axis the pair's rows run along — their first dimension.
    pub y_dim: String,
    /// The axis the pair's columns run along — their second dimension.
    pub x_dim: String,
}

/// The 2-D coordinate pair `array` names, if it names a usable one — see
/// [`CurvilinearPair`].
pub fn curvilinear_pair(root: &Group, array: &str) -> Option<CurvilinearPair> {
    let catalog = Catalog::new(root);
    catalog.curvilinear(catalog.find(array)?)
}

/// [`curvilinear_pair`] for every array of the tree that names a usable pair,
/// by its qualified name, reading the tree once (#2495).
///
/// What a caller asking of many arrays uses: [`curvilinear_pair`] reads the
/// whole tree for each array it is asked about, so asking it of every array
/// in turn is quadratic in their number.
pub fn curvilinear_pairs(root: &Group) -> HashMap<String, CurvilinearPair> {
    let catalog = Catalog::new(root);
    let mut pairs = HashMap::new();
    for entry in &catalog.entries {
        // Only the first array of a name, which is the one `curvilinear_pair`
        // resolves the name to, whether or not it names a pair.
        if !catalog
            .find(&entry.name)
            .is_some_and(|first| std::ptr::eq(first, entry))
        {
            continue;
        }
        if let Some(pair) = catalog.curvilinear(entry) {
            pairs.insert(entry.name.clone(), pair);
        }
    }
    pairs
}

/// Which of `array`'s axes are its image axes when its position comes from 2-D
/// coordinates, as `(y, x)` positions in its own axes (#218).
///
/// An array placed by a 2-D pair has no 1-D coordinate to detect an axis from,
/// so a slice picker had nothing to pre-select and fell back to the first two
/// axes — for an ocean field shaped `(time, Y, X)` the length-1 time axis. The
/// pair already names the answer: it spans exactly the image's two axes, in
/// that order.
pub fn curvilinear_axes(root: &Group, array: &str) -> Option<(usize, usize)> {
    let catalog = Catalog::new(root);
    let entry = catalog.find(array)?;
    let pair = catalog.curvilinear(entry)?;
    let position = |name: &str| entry.dim_names().position(|d| d == name);
    Some((position(&pair.y_dim)?, position(&pair.x_dim)?))
}

/// An array a slice picker can draw, with its axes and the detected horizontal
/// axis positions (`None` when CF detection found no matching axis — the user
/// picks them by hand).
#[derive(Debug, Clone, PartialEq)]
pub struct RenderableArray {
    /// The array's qualified name.
    pub name: String,
    /// Its element type.
    pub element_type: ElementType,
    /// Its axes in declared (C) order — the order `detected_y_dim` and
    /// `detected_x_dim` index into — each named as the group that declares
    /// it qualifies it: the array's own, or the nearest enclosing group that
    /// declares the name (#2751).
    pub dims: Vec<Dimension>,
    /// Position of the latitude axis within `dims`.
    pub detected_y_dim: Option<usize>,
    /// Position of the longitude axis within `dims`.
    pub detected_x_dim: Option<usize>,
    /// Position of the time axis within `dims`: the axis whose coordinate array
    /// [`is_time_axis`], or failing that one named `time` in any case, which is
    /// how WRF names its record axis with no coordinate array behind it. Never
    /// one of the two image axes. `None` when the array has no such axis.
    pub detected_time_dim: Option<usize>,
}

/// Every array some *other* array names as its 2-D lat/lon pair. These are
/// coordinates, not fields, and a picker offering them puts a picture of
/// latitude in front of the user before anything else — RTOFS lists
/// `Latitude` first, so it was the default a file opened on (#218).
///
/// Each is named once, with the first array that names it, in the order the
/// container lists them: what a host says it is the latitude or longitude of.
///
/// Looked up by the plane's qualified name, so a listing asks of each array
/// whether it is one without searching them all (#2495).
fn coordinate_planes(catalog: &Catalog<'_>) -> CoordinatePlanes {
    let mut planes = CoordinatePlanes::default();
    for entry in &catalog.entries {
        let Some(pair) = catalog.curvilinear(entry) else {
            continue;
        };
        for (name, axis) in [
            (pair.lat, AxisKind::Latitude),
            (pair.lon, AxisKind::Longitude),
        ] {
            planes.insert_first(name, || CoordinatePlane {
                axis,
                of: entry.name.clone(),
            });
        }
    }
    planes
}

/// Items by name, in the order they were first named: searched in turn
/// while there are few, so a small tree allocates what it did, and looked up
/// through a map once there are [`INDEXED_FROM`] (#2495).
#[derive(Debug)]
struct Named<K, V> {
    items: Vec<(K, V)>,
    /// Each name's position in `items`, once there are many.
    index: Option<HashMap<K, usize>>,
}

impl<K, V> Default for Named<K, V> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            index: None,
        }
    }
}

impl<K: std::borrow::Borrow<str> + std::hash::Hash + Eq + Clone, V> Named<K, V> {
    /// What `name` holds, the first it was given.
    fn get(&self, name: &str) -> Option<&V> {
        let at = match &self.index {
            Some(index) => *index.get(name)?,
            None => self.items.iter().position(|(k, _)| k.borrow() == name)?,
        };
        self.items.get(at).map(|(_, v)| v)
    }

    /// Hold `value()` under `name`, unless it holds something already.
    fn insert_first(&mut self, name: K, value: impl FnOnce() -> V) {
        if self.get(name.borrow()).is_some() {
            return;
        }
        if let Some(index) = &mut self.index {
            index.insert(name.clone(), self.items.len());
        }
        self.items.push((name, value()));
        if self.index.is_none() && self.items.len() >= INDEXED_FROM {
            let mut index = HashMap::with_capacity(self.items.len());
            for (at, (k, _)) in self.items.iter().enumerate() {
                index.entry(k.clone()).or_insert(at);
            }
            self.index = Some(index);
        }
    }
}

/// One half of another array's 2-D lat/lon pair (#218), under its qualified
/// name.
#[derive(Debug)]
struct CoordinatePlane {
    /// Whether it holds the latitudes or the longitudes.
    axis: AxisKind,
    /// The first array, by the container's order, that it places.
    of: String,
}

/// [`coordinate_planes`]' list.
type CoordinatePlanes = Named<String, CoordinatePlane>;

/// Which rule keeps an array off the map. Plain and `Copy`, so
/// [`renderable_arrays`] asks it of every array without allocating; only
/// [`undrawable_arrays`] turns one into a code and prose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Undrawable {
    Text,
    OtherType,
    Coordinate,
    CoordinatePlane,
    TooFewDimensions,
}

/// Why `entry` is not an array a map can be drawn from, or `None` when it is
/// one. The one rule [`renderable_arrays`] and [`undrawable_arrays`] both
/// apply, so every readable array is in exactly one of the two.
///
/// The order is the more useful answer first: text is text whatever its
/// rank, and a 1-D `lat(lat)` is better called a coordinate than a line.
fn undrawable(entry: &Entry<'_>, coordinate_planes: &CoordinatePlanes) -> Option<Undrawable> {
    match &entry.array.element_type {
        ElementType::Int(_) | ElementType::Uint(_) | ElementType::Float(_) => {}
        ElementType::Text => return Some(Undrawable::Text),
        ElementType::Other(_) => return Some(Undrawable::OtherType),
    }
    if entry.is_coordinate() {
        return Some(Undrawable::Coordinate);
    }
    if coordinate_planes.get(&entry.name).is_some() {
        return Some(Undrawable::CoordinatePlane);
    }
    if entry.dims.len() < 2 {
        return Some(Undrawable::TooFewDimensions);
    }
    None
}

/// The code and the prose a [`LeftOut`] carries for `entry`, kept off the map
/// by `rule`. `planes` are the group's [`coordinate_planes`].
fn undrawable_left_out(entry: &Entry<'_>, rule: Undrawable, planes: &CoordinatePlanes) -> LeftOut {
    let (cause, reason) = match rule {
        Undrawable::Text => (LeftOutCause::Text, "holds text, not numbers".to_string()),
        Undrawable::OtherType => {
            let dtype = match &entry.array.element_type {
                ElementType::Other(dtype) => dtype.clone(),
                _ => "an unnamed element type".to_string(),
            };
            let why = format!(
                "its element type {dtype} is not one a decode turns into numbers",
                dtype = quoted(&dtype)
            );
            (LeftOutCause::unsupported_dtype(dtype), why)
        }
        Undrawable::Coordinate => (
            LeftOutCause::Coordinate,
            format!(
                "a coordinate: the values along the {} axis",
                quoted(&entry.name)
            ),
        ),
        Undrawable::CoordinatePlane => {
            let reason =
                "a coordinate: the latitude or longitude of another array's grid".to_string();
            // `undrawable` found it among the planes, so this always matches.
            match planes.get(&entry.name) {
                Some(plane) => (
                    LeftOutCause::grid_coordinate(plane.axis, plane.of.clone()),
                    reason,
                ),
                None => (LeftOutCause::Coordinate, reason),
            }
        }
        Undrawable::TooFewDimensions => {
            let rank = entry.dims.len();
            (
                LeftOutCause::too_few_dimensions(u32::try_from(rank).unwrap_or(u32::MAX)),
                format!("has {rank} dimension(s), and a map needs two"),
            )
        }
    };
    LeftOut {
        name: entry.name.clone(),
        reason,
        cause,
    }
}

/// The readable arrays a map cannot be drawn from, each with why (#1129): the
/// complement of [`renderable_arrays`] within the container's
/// [`Group`] tree, in the order the container lists them.
///
/// Text, a type no decode turns into numbers, a coordinate, or fewer than two
/// dimensions. An array the container did not read at all is not here; that
/// is [`ArraySource::left_out`](crate::array::ArraySource::left_out), and the
/// two lists together name every array a picker does not offer.
pub fn undrawable_arrays(root: &Group) -> Vec<LeftOut> {
    let catalog = Catalog::new(root);
    let coordinate_planes = coordinate_planes(&catalog);
    catalog
        .entries
        .iter()
        .filter_map(|e| {
            Some(undrawable_left_out(
                e,
                undrawable(e, &coordinate_planes)?,
                &coordinate_planes,
            ))
        })
        .collect()
}

/// The arrays a slice picker can draw: numeric, at least 2-D, and neither a
/// coordinate array nor half of another array's 2-D coordinate pair. Each
/// carries the detected horizontal axis positions so the picker can pre-fill
/// its X / Y selectors. In the order the container lists them.
pub fn renderable_arrays(root: &Group) -> Vec<RenderableArray> {
    let catalog = Catalog::new(root);
    let coordinate_planes = coordinate_planes(&catalog);
    let axes = catalog.axis_by_dim();
    let lat_dim = axes
        .iter()
        .find(|(_, k)| *k == AxisKind::Latitude)
        .map(|(n, _)| *n);
    let lon_dim = axes
        .iter()
        .find(|(_, k)| *k == AxisKind::Longitude)
        .map(|(n, _)| *n);
    let mut time_dims: Named<&str, ()> = Named::default();
    for e in &catalog.entries {
        if e.is_coordinate() && is_time_axis(e.array) {
            time_dims.insert_first(e.name.as_str(), || ());
        }
    }

    catalog
        .entries
        .iter()
        .filter(|e| undrawable(e, &coordinate_planes).is_none())
        .map(|e| {
            let position = |dim: Option<&str>| dim.and_then(|d| e.dim_names().position(|n| n == d));
            // An array placed by a 2-D pair has no 1-D coordinate to detect, so
            // its axes come from the pair instead — otherwise the picker falls
            // back to the first two axes and lands on a time axis (#218).
            let curvilinear = catalog.curvilinear(e).and_then(|pair| {
                let at = |name: &str| e.dim_names().position(|d| d == name);
                Some((at(&pair.y_dim)?, at(&pair.x_dim)?))
            });
            let detected_y_dim = position(lat_dim).or(curvilinear.map(|(y, _)| y));
            let detected_x_dim = position(lon_dim).or(curvilinear.map(|(_, x)| x));
            let image = |i: usize| Some(i) == detected_y_dim || Some(i) == detected_x_dim;
            let names: Vec<&str> = e.dim_names().collect();
            let detected_time_dim = names
                .iter()
                .position(|d| time_dims.get(d).is_some())
                .or_else(|| {
                    names.iter().position(|d| {
                        d.rsplit('/')
                            .next()
                            .is_some_and(|n| n.eq_ignore_ascii_case("time"))
                    })
                })
                .filter(|&i| !image(i));
            RenderableArray {
                name: e.name.clone(),
                element_type: e.array.element_type.clone(),
                dims: e.dims.clone(),
                detected_y_dim,
                detected_x_dim,
                detected_time_dim,
            }
        })
        .collect()
}

/// First and last value of a coordinate array plus whether its spacing is
/// regular (uniform deltas within tolerance). The synthesized `"latlon"`
/// geometry assumes uniform spacing; an irregular axis (a Gaussian latitude
/// row, say) still renders via the corner mapping but the panel flags it as
/// approximate. A constant or single-point axis is treated as regular.
pub fn corner_and_regularity(coord: &[f64]) -> Option<(f64, f64, bool)> {
    let first = *coord.first()?;
    let last = *coord.last()?;
    if coord.len() < 3 {
        return Some((first, last, true));
    }
    let mean_delta = (last - first) / (coord.len() as f64 - 1.0);
    if mean_delta == 0.0 {
        return Some((first, last, true));
    }
    // Tolerate a small fraction of the mean step; floating-point coordinate
    // arrays rarely have bit-identical deltas even when uniform.
    let tol = mean_delta.abs() * 1e-3;
    let regular = coord
        .windows(2)
        .all(|w| ((w[1] - w[0]) - mean_delta).abs() <= tol);
    Some((first, last, regular))
}

/// The axis assignment and held-index count of a plane of a `rank`-axis
/// array, refused as [`extract_plane`]'s `# Errors` says.
fn check_plane_axes(
    rank: usize,
    y_dim: usize,
    x_dim: usize,
    fixed: &[usize],
) -> Result<(), FieldglassError> {
    if y_dim >= rank || x_dim >= rank {
        return Err(FieldglassError::out_of_range(y_dim.max(x_dim), rank));
    }
    if y_dim == x_dim {
        return Err(FieldglassError::invalid_request(format!(
            "Y and X are both dimension {y_dim}; a plane draws two different dimensions"
        )));
    }
    if fixed.len() != rank {
        return Err(crate::array::ArrayError::WrongRank {
            expected: rank,
            found: fixed.len(),
        }
        .into());
    }
    Ok(())
}

/// A held index past the end of axis `axis`, which has `extent` elements.
fn held_index_past(axis: usize, index: usize, extent: u64) -> FieldglassError {
    crate::array::ArrayError::PointOutOfRange {
        axis,
        index: index as u64,
        extent,
    }
    .into()
}

/// Extract one 2-D plane (`y_dim × x_dim`) from a row-major (C-order) N-D
/// array. `shape` is the array's axis lengths in declared order; `fixed` gives
/// the held index for every non-horizontal axis (its entry for `x_dim` /
/// `y_dim` is ignored). The output is row-major over the synthesized grid —
/// `nj` rows (one per `y_dim` index) of `ni` values (one per `x_dim` index) —
/// matching how the warp reads a `"latlon"` field. Works for any axis
/// positions, so an X-before-Y assignment transposes correctly.
///
/// # Errors
///
/// The caller's arguments, each as the kind its sibling calls use (#2697):
/// an axis at or past the rank is [`FieldglassError::OutOfRange`], naming
/// the larger of the two; the same axis twice is
/// [`FieldglassError::InvalidRequest`], as
/// [`slice_placement`](crate::cf::slice_placement) refuses it; a `fixed` of
/// other than one entry per axis is
/// [`ArrayError::WrongRank`](crate::array::ArrayError::WrongRank); and a held
/// index past its axis is
/// [`ArrayError::PointOutOfRange`](crate::array::ArrayError::PointOutOfRange).
/// Then a shape too large to address, as [`FieldglassError::Parse`].
pub fn extract_plane(
    values: &[Option<f64>],
    shape: &[u64],
    y_dim: usize,
    x_dim: usize,
    fixed: &[usize],
) -> Result<Vec<Option<f64>>, FieldglassError> {
    let rank = shape.len();
    check_plane_axes(rank, y_dim, x_dim, fixed)?;
    // C-order strides: stride[d] = product of shape[d+1..].
    let mut strides = vec![1usize; rank];
    for d in (0..rank.saturating_sub(1)).rev() {
        strides[d] = strides[d + 1]
            .checked_mul(checked_usize(shape[d + 1], "NetCDF dimension length")?)
            .ok_or_else(|| FieldglassError::Parse("variable shape overflows usize".into()))?;
    }
    // Base offset from the held (non-horizontal) indices.
    let mut base = 0usize;
    for d in 0..rank {
        if d == x_dim || d == y_dim {
            continue;
        }
        if fixed[d] >= checked_usize(shape[d], "NetCDF dimension length")? {
            return Err(held_index_past(d, fixed[d], shape[d]));
        }
        base += fixed[d] * strides[d];
    }

    let nj = checked_usize(shape[y_dim], "NetCDF dimension length")?;
    let ni = checked_usize(shape[x_dim], "NetCDF dimension length")?;
    let mut out = Vec::with_capacity(nj * ni);
    for j in 0..nj {
        let row = base + j * strides[y_dim];
        for i in 0..ni {
            let idx = row + i * strides[x_dim];
            out.push(values.get(idx).copied().flatten());
        }
    }
    Ok(out)
}

/// Read one 2-D plane (`y_dim × x_dim`) of an array through a region read,
/// rather than out of the whole array as [`extract_plane`] does (#939).
///
/// `shape` is the array's axis lengths in declared order, and `y_dim`,
/// `x_dim` and `fixed` are as [`extract_plane`] takes them. `read` is asked
/// for one region — the full extent of the two horizontal axes and one index
/// of every other — so a container that reads by chunk or by offset reads only
/// the plane. The region comes back in the array's declared axis order, so an
/// array whose X axis precedes its Y is transposed into rows here; the output
/// is `nj` rows of `ni` values, exactly what [`extract_plane`] returns for the
/// same arguments.
///
/// One implementation for every container: `Session` reads a plane through
/// `ArraySource::read_region` with it, and the NetCDF reader through its own
/// region decode.
///
/// # Errors
///
/// The axis assignment and the held indices are checked before `read` is
/// called, and refused as [`extract_plane`] refuses them; then whatever
/// `read` returns, and a region read that comes back the wrong length.
pub fn read_plane(
    shape: &[u64],
    y_dim: usize,
    x_dim: usize,
    fixed: &[usize],
    read: impl FnOnce(&[std::ops::Range<u64>]) -> Result<Vec<Option<f64>>, FieldglassError>,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    let rank = shape.len();
    check_plane_axes(rank, y_dim, x_dim, fixed)?;
    let mut region = Vec::with_capacity(rank);
    for (d, &extent) in shape.iter().enumerate() {
        if d == y_dim || d == x_dim {
            region.push(0..extent);
            continue;
        }
        let at = fixed[d] as u64;
        if at >= extent {
            return Err(held_index_past(d, fixed[d], extent));
        }
        region.push(at..at + 1);
    }
    let raw = read(&region)?;
    let ni = checked_usize(shape[x_dim], "NetCDF dimension length")?;
    let nj = checked_usize(shape[y_dim], "NetCDF dimension length")?;
    if Some(raw.len()) != ni.checked_mul(nj) {
        return Err(FieldglassError::Parse(format!(
            "a {nj} x {ni} plane read back {}",
            counted(raw.len(), "value")
        )));
    }
    if y_dim < x_dim {
        return Ok(raw);
    }
    // Stored with `x` outer and `y` inner: `raw[i·nj + j]` is the cell at row
    // `j`, column `i`.
    let mut rows = Vec::with_capacity(raw.len());
    for j in 0..nj {
        for i in 0..ni {
            rows.push(raw[i * nj + j]);
        }
    }
    Ok(rows)
}

/// The synthesized geometry of a 2-D slice — a regular `"latlon"` grid plus a
/// flag for the picker when the coordinate spacing is irregular (so geolocation
/// is approximate).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SliceGeometry {
    /// Columns in the slice — the length of its longitude axis.
    pub ni: u32,
    /// Rows in the slice — the length of its latitude axis.
    pub nj: u32,
    /// Latitude of the first row, degrees.
    pub lat_first: f64,
    /// Latitude of the last row, degrees.
    pub lat_last: f64,
    /// Longitude of the first column, degrees.
    pub lon_first: f64,
    /// Longitude of the last column, degrees.
    pub lon_last: f64,
    /// `true` when either coordinate axis has non-uniform spacing.
    pub irregular: bool,
    /// `true` when the longitude axis is monotonically decreasing
    /// (east-to-west). The west-to-east inverse map would misread such an
    /// axis as an antimeridian wrap, so the render seam keeps these files in
    /// the source projection. (A wrapped-storage axis that jumps back across
    /// 0° — 180°..359.75°, 0°..179.75° — is not monotonic and stays `false`;
    /// its descending corner pair really is a wrap.) Descending *latitude*
    /// axes are common and handled; this flags longitude only.
    ///
    /// **The rule this exists for:** a slice is reprojectable exactly when
    /// `!lon_descending`. That mirrors the GRIB scanning-mode gate, and a host
    /// that offers reprojection on a descending-longitude slice draws the
    /// field mirrored. Read it, don't re-derive it from the corner pair —
    /// `lon_first > lon_last` is also true of a genuine wrap, which does
    /// reproject.
    pub lon_descending: bool,
    /// `true` when the latitude axis runs south to north, i.e. row 0 is the
    /// *southern* edge. This is the corner comparison `lat_first < lat_last`,
    /// deliberately not the strict monotonicity [`Self::lon_descending`] uses:
    /// latitude has no wrap to be confused with, so the corners settle the row
    /// order on their own.
    ///
    /// **The rule this exists for:** a container of named arrays carries no
    /// scanning mode, so this is what GRIB reads from flag 0x40 — the raster has
    /// to be flipped to face north-up when it is `true`. CF's common ordering
    /// is ascending, so that is the usual case (#286). Only meaningful when the
    /// slice's Y axis really is a latitude; a cross-section against level or
    /// time has no north to face and stays in storage order.
    pub lat_ascending: bool,
}

/// Synthesize the grid geometry from the decoded latitude and longitude
/// coordinate arrays. `ni = lon.len()`, `nj = lat.len()`; corners are the first
/// and last of each. Errors if either array is empty, or holds a value that is
/// not finite: a NaN corner places nothing, and a NaN between two finite
/// corners would be placed from them as if the axis were whole (#1172).
pub fn synthesize_geometry(lat: &[f64], lon: &[f64]) -> Result<SliceGeometry, FieldglassError> {
    for (name, axis) in [("latitude", lat), ("longitude", lon)] {
        if let Some((at, v)) = axis.iter().enumerate().find(|(_, v)| !v.is_finite()) {
            return Err(FieldglassError::Parse(format!(
                "the {name} coordinate holds {v} at index {at}, not a position"
            )));
        }
    }
    let (lat_first, lat_last, lat_regular) = corner_and_regularity(lat)
        .ok_or_else(|| FieldglassError::Parse("empty latitude coordinate array".into()))?;
    let (lon_first, lon_last, lon_regular) = corner_and_regularity(lon)
        .ok_or_else(|| FieldglassError::Parse("empty longitude coordinate array".into()))?;
    let lon_descending = lon.len() >= 2 && lon.windows(2).all(|w| w[1] < w[0]);
    // `SliceGeometry` counts points in `u32`, the width every grid type in the
    // workspace uses. A coordinate array longer than that is not a grid this
    // renderer can describe, so say so rather than wrapping the count.
    let (Ok(ni), Ok(nj)) = (u32::try_from(lon.len()), u32::try_from(lat.len())) else {
        return Err(FieldglassError::Parse(format!(
            "coordinate arrays {}×{} exceed the u32 grid dimensions",
            lon.len(),
            lat.len()
        )));
    };
    Ok(SliceGeometry {
        ni,
        nj,
        lat_first,
        lat_last,
        lon_first,
        lon_last,
        irregular: !(lat_regular && lon_regular),
        lon_descending,
        lat_ascending: lat_first < lat_last,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::array::Attribute;

    fn coordinate(attributes: &[(&str, &str)]) -> ArrayDescription {
        ArrayDescription {
            name: "t".to_string(),
            element_type: ElementType::Float(8),
            dimensions: vec!["t".to_string()],
            attributes: attributes
                .iter()
                .map(|(name, value)| Attribute::text(*name, *value))
                .collect(),
            chunk_grid: None,
        }
    }

    #[test]
    fn a_time_axis_is_recognized_by_any_one_cf_marker() {
        for attrs in [
            &[("axis", "T")][..],
            &[("standard_name", "time")],
            &[("units", "hours since 2020-01-01 00:00:00")],
            &[("units", "  Days Since 1854-01-01")],
            &[("units", "s since 1970-01-01T00:00:00Z")],
        ] {
            assert!(is_time_axis(&coordinate(attrs)), "{attrs:?}");
        }
    }

    /// `axis_by_name_alone` is `detect_axis` when the name decides it, and
    /// `None` when an attribute does or nothing does (#1687).
    #[test]
    fn an_axis_is_by_name_alone_only_when_no_attribute_says() {
        let named = |name: &str, attributes: &[(&str, &str)]| {
            let mut array = coordinate(attributes);
            array.name = name.to_string();
            array
        };
        for (name, kind) in [("y", AxisKind::Latitude), ("x", AxisKind::Longitude)] {
            let bare = named(name, &[]);
            assert_eq!(axis_by_name_alone(&bare), Some(kind), "{name}");
            assert_eq!(detect_axis(&bare), Some(kind), "{name}");
            // A projected axis's own attributes name no latitude or
            // longitude, so the name still decides.
            let projected = named(
                name,
                &[("units", "m"), ("standard_name", "projection_x_coordinate")],
            );
            assert_eq!(axis_by_name_alone(&projected), Some(kind), "{name}");
        }
        for attributes in [
            &[("units", "degrees_north")][..],
            &[("standard_name", "latitude")],
            &[("axis", "Y")],
        ] {
            let decided = named("x", attributes);
            assert_eq!(axis_by_name_alone(&decided), None, "{attributes:?}");
            assert_eq!(detect_axis(&decided), Some(AxisKind::Latitude));
        }
        assert_eq!(axis_by_name_alone(&named("depth", &[])), None);
    }

    #[test]
    fn a_since_that_is_not_a_time_unit_is_not_time() {
        for attrs in [
            &[][..],
            &[("units", "degrees_north")],
            &[("units", "m since the surface")],
            &[("units", "hours")],
            &[("axis", "Z")],
            &[("standard_name", "time_bounds")],
        ] {
            assert!(!is_time_axis(&coordinate(attrs)), "{attrs:?}");
        }
    }

    #[test]
    fn a_vertical_axis_is_oriented_by_positive_then_pressure_then_standard_name() {
        let v = |positive, log_pressure| {
            Some(VerticalAxis {
                positive,
                log_pressure,
            })
        };
        let (up, down) = (Some(Positive::Up), Some(Positive::Down));
        let of = |attrs: &[(&str, &str)]| vertical_axis(&coordinate(attrs));
        // NCEP/NCAR reanalysis `level`: every marker at once.
        let ncep = [("units", "millibar"), ("positive", "down"), ("axis", "Z")];
        assert_eq!(of(&ncep), v(down, true));
        // A pressure with no `positive`, which CF allows, falls with height.
        for units in [
            "hPa",
            " Pa ",
            "100 Pa",
            "N m-2",
            "atmosphere",
            "mmHg",
            "inHg",
        ] {
            assert_eq!(of(&[("units", units)]), v(down, true), "{units}");
        }
        // A sea pressure runs down too, but is not drawn on log pressure.
        assert_eq!(of(&[("units", "dbar")]), v(down, false));
        assert_eq!(of(&[("units", "decibar"), ("axis", "Z")]), v(down, false));
        // An ocean depth: `positive` is required, and says down.
        assert_eq!(of(&[("units", "m"), ("positive", "DOWN")]), v(down, false));
        // A height.
        assert_eq!(of(&[("units", "m"), ("positive", "up")]), v(up, false));
        // A dimensionless sigma level states `positive` and no units.
        assert_eq!(of(&[("positive", "down")]), v(down, false));
        // `positive` wins over a standard name that says otherwise.
        let stated = [("standard_name", "depth"), ("positive", "up")];
        assert_eq!(of(&stated), v(up, false));
    }

    #[test]
    fn pascal_pressure_is_told_from_other_units_and_other_quantities() {
        let of = |attrs: &[(&str, &str)]| is_pressure_in_pascals(&coordinate(attrs));
        for attrs in [
            &[("units", "Pa")][..],
            &[("units", " Pa ")],
            &[("units", "Pa"), ("standard_name", "air_pressure")],
            &[("units", "pascal"), ("standard_name", "air_pressure")],
            &[("units", "pascals"), ("standard_name", " air_pressure ")],
        ] {
            assert!(of(attrs), "{attrs:?}");
        }
        for attrs in [
            &[][..],
            &[("standard_name", "air_pressure")],
            &[("units", "hPa")],
            &[("units", "hPa"), ("standard_name", "air_pressure")],
            &[("units", "PA")],
            &[("units", "100 Pa")],
            &[("units", "kPa"), ("standard_name", "air_pressure")],
            &[("units", "pascal")],
            &[
                ("units", "Pa"),
                ("standard_name", "surface_downward_eastward_stress"),
            ],
            &[("units", "Pa"), ("standard_name", "sea_water_pressure")],
            &[("units", "Pa"), ("standard_name", "")],
        ] {
            assert!(!of(attrs), "{attrs:?}");
        }
    }

    #[test]
    fn a_z_axis_with_no_positive_is_oriented_by_its_standard_name_or_not_at_all() {
        let of = |attrs: &[(&str, &str)]| vertical_axis(&coordinate(attrs)).map(|v| v.positive);
        // A depth that leaves out `positive`: down, from its standard name.
        let depth = [("units", "m"), ("axis", "Z"), ("standard_name", "depth")];
        assert_eq!(of(&depth), Some(Some(Positive::Down)));
        for (name, positive) in [
            ("air_pressure", Positive::Down),
            ("sea_water_pressure", Positive::Down),
            ("atmosphere_sigma_coordinate", Positive::Down),
            (
                "atmosphere_hybrid_sigma_pressure_coordinate",
                Positive::Down,
            ),
            ("height", Positive::Up),
            ("altitude", Positive::Up),
            // p = p0·exp(−lev): lev grows as pressure falls.
            ("atmosphere_ln_pressure_coordinate", Positive::Up),
            ("atmosphere_hybrid_height_coordinate", Positive::Up),
            ("ocean_sigma_coordinate", Positive::Up),
            ("ocean_s_coordinate", Positive::Up),
            ("ocean_s_coordinate_g1", Positive::Up),
            ("ocean_s_coordinate_g2", Positive::Up),
        ] {
            assert_eq!(
                of(&[("axis", "Z"), ("standard_name", name)]),
                Some(Some(positive)),
                "{name}"
            );
        }
        // A Z axis nothing orients is vertical, with no direction to draw.
        assert_eq!(of(&[("axis", "Z"), ("units", "m")]), Some(None));
        assert_eq!(
            of(&[("axis", "Z"), ("standard_name", "ocean_sigma_z_coordinate")]),
            Some(None)
        );
    }

    #[test]
    fn an_axis_with_no_vertical_marker_is_not_vertical() {
        for attrs in [
            &[][..],
            &[("units", "degrees_north"), ("axis", "Y")],
            &[("units", "hours since 2020-01-01")],
            &[("units", "m")],
            &[("positive", "sideways")],
            &[("units", "Pascal's triangle")],
        ] {
            assert_eq!(vertical_axis(&coordinate(attrs)), None, "{attrs:?}");
        }
    }

    fn array(name: &str, element_type: ElementType, dims: &[&str]) -> ArrayDescription {
        ArrayDescription {
            name: name.to_string(),
            element_type,
            dimensions: dims.iter().map(|d| (*d).to_string()).collect(),
            attributes: Vec::new(),
            chunk_grid: None,
        }
    }

    /// Every readable array is either drawable or named with why, and the
    /// two lists never share a name (#1129).
    #[test]
    fn every_array_a_picker_does_not_offer_is_named_with_why() {
        let mut swath = array("swath", ElementType::Float(32), &["row", "col"]);
        swath
            .attributes
            .push(Attribute::text("coordinates", "plane_lat plane_lon"));
        let mut plane_lat = array("plane_lat", ElementType::Float(32), &["row", "col"]);
        plane_lat
            .attributes
            .push(Attribute::text("units", "degrees_north"));
        let mut plane_lon = array("plane_lon", ElementType::Float(32), &["row", "col"]);
        plane_lon
            .attributes
            .push(Attribute::text("units", "degrees_east"));
        let dim = |name: &str, length| Dimension {
            name: name.to_string(),
            length,
        };
        let root = Group {
            dimensions: vec![dim("lat", 3), dim("lon", 4), dim("row", 2), dim("col", 2)],
            arrays: vec![
                array("lat", ElementType::Float(64), &["lat"]),
                array("t", ElementType::Float(32), &["lat", "lon"]),
                array("names", ElementType::Text, &["lat"]),
                array(
                    "packed",
                    ElementType::Other("compound".into()),
                    &["lat", "lon"],
                ),
                array("series", ElementType::Int(16), &["lon"]),
                array("scalar", ElementType::Float(64), &[]),
                swath,
                plane_lat,
                plane_lon,
            ],
            ..Group::default()
        };

        let drawable: Vec<String> = renderable_arrays(&root)
            .into_iter()
            .map(|a| a.name)
            .collect();
        assert_eq!(drawable, ["t", "swath"]);
        let undrawable: Vec<(String, LeftOutCause)> = undrawable_arrays(&root)
            .into_iter()
            .map(|l| {
                assert!(!l.reason.is_empty(), "{}: a reason", l.name);
                (l.name, l.cause)
            })
            .collect();
        let named = |name: &str, cause| (name.to_string(), cause);
        assert_eq!(
            undrawable,
            [
                named("lat", LeftOutCause::Coordinate),
                named("names", LeftOutCause::Text),
                named("packed", LeftOutCause::unsupported_dtype("compound")),
                named("series", LeftOutCause::too_few_dimensions(1)),
                named("scalar", LeftOutCause::too_few_dimensions(0)),
                // A plane of positions names the array it places (#2389).
                named(
                    "plane_lat",
                    LeftOutCause::grid_coordinate(AxisKind::Latitude, "swath")
                ),
                named(
                    "plane_lon",
                    LeftOutCause::grid_coordinate(AxisKind::Longitude, "swath")
                ),
            ]
        );
    }

    #[test]
    fn a_coordinate_that_is_not_finite_synthesizes_no_grid() {
        let lon = [0.0, 90.0, 180.0];
        for (lat, says) in [
            (
                &[f64::NAN, f64::NAN][..],
                "latitude coordinate holds NaN at index 0",
            ),
            (
                &[10.0, f64::NAN, 30.0],
                "latitude coordinate holds NaN at index 1",
            ),
            (
                &[10.0, f64::INFINITY],
                "latitude coordinate holds inf at index 1",
            ),
        ] {
            let err = synthesize_geometry(lat, &lon).expect_err("no grid");
            assert!(err.to_string().contains(says), "{err}");
        }
        let err =
            synthesize_geometry(&[10.0, 20.0], &[0.0, f64::NEG_INFINITY]).expect_err("no grid");
        assert!(
            err.to_string()
                .contains("longitude coordinate holds -inf at index 1"),
            "{err}"
        );
        assert!(synthesize_geometry(&[10.0, 20.0], &lon).is_ok());
    }

    /// A tree for the catalog's lookups: 2-D fields on a curvilinear pair
    /// and on 1-D axes, a name held twice where only the second is a
    /// coordinate, a field named twice where only the second names a pair,
    /// a group, and `fill` fields more so its lookups go past the searches
    /// it makes in turn.
    fn lookups(fill: usize) -> Group {
        let with = |mut a: ArrayDescription, attrs: &[(&str, &str)]| {
            a.attributes
                .extend(attrs.iter().map(|(k, v)| Attribute::text(*k, *v)));
            a
        };
        let f32 = ElementType::Float(32);
        let mut arrays = vec![
            with(array("x", f32.clone(), &["y", "x"]), &[]),
            with(
                array("x", f32.clone(), &["x"]),
                &[("units", "degrees_east")],
            ),
            with(
                array("y", f32.clone(), &["y"]),
                &[("units", "degrees_north")],
            ),
            with(
                array("plat", f32.clone(), &["j", "i"]),
                &[("units", "degrees_north")],
            ),
            with(
                array("plon", f32.clone(), &["j", "i"]),
                &[("units", "degrees_east")],
            ),
            with(array("twice", f32.clone(), &["j", "i"]), &[]),
            with(
                array("twice", f32.clone(), &["j", "i"]),
                &[("coordinates", "plat plon")],
            ),
        ];
        for i in 0..fill {
            let coordinates = if i % 2 == 0 { "plon plat" } else { "nothing" };
            arrays.push(with(
                array(&format!("f{i}"), f32.clone(), &["j", "i"]),
                &[("coordinates", coordinates)],
            ));
            arrays.push(array(&format!("g{i}"), f32.clone(), &["y", "x"]));
        }
        let dim = |name: &str, length| Dimension {
            name: name.to_string(),
            length,
        };
        Group {
            dimensions: vec![
                dim("y", 2),
                dim("x", 3),
                dim("j", 4),
                dim("i", 5),
                dim("x", 9),
            ],
            arrays,
            groups: vec![Group {
                name: "sub".into(),
                dimensions: vec![dim("j", 6), dim("i", 7)],
                arrays: vec![
                    with(
                        array("plat", f32.clone(), &["j", "i"]),
                        &[("units", "degrees_north")],
                    ),
                    with(
                        array("plon", f32.clone(), &["j", "i"]),
                        &[("units", "degrees_east")],
                    ),
                    with(
                        array("f", f32, &["j", "i"]),
                        &[("coordinates", "plat plon")],
                    ),
                ],
                ..Group::default()
            }],
            ..Group::default()
        }
    }

    /// A name an array's own group lacks is the dimension of the nearest
    /// group enclosing it that declares it, not of a farther one (#2751):
    /// `g/h/a`'s `t` is `g`'s, 5 long, not the root's, 2 long.
    #[test]
    fn a_name_its_group_lacks_is_the_nearest_enclosing_groups() {
        let dim = |name: &str, length| Dimension {
            name: name.to_string(),
            length,
        };
        let f32 = ElementType::Float(32);
        let root = Group {
            dimensions: vec![dim("t", 2)],
            groups: vec![Group {
                name: "g".into(),
                dimensions: vec![dim("t", 5)],
                groups: vec![Group {
                    name: "h".into(),
                    dimensions: vec![dim("x", 3)],
                    arrays: vec![array("a", f32, &["t", "x"])],
                    ..Group::default()
                }],
                ..Group::default()
            }],
            ..Group::default()
        };
        let catalog = Catalog::new(&root);
        let entry = catalog
            .entries
            .iter()
            .find(|e| e.name == "g/h/a")
            .expect("g/h/a is listed");
        let dims: Vec<(&str, u64)> = entry
            .dims
            .iter()
            .map(|d| (d.name.as_str(), d.length))
            .collect();
        assert_eq!(dims, [("g/t", 5), ("g/h/x", 3)]);
    }

    /// Once sorted, the catalog finds what a search in turn does: the first
    /// of a name, the first of a name that is a coordinate, and nothing for
    /// a name it does not hold (#2495).
    #[test]
    fn a_sorted_catalog_finds_what_a_search_in_turn_finds() {
        for fill in [0, 50] {
            let root = lookups(fill);
            let catalog = Catalog::new(&root);
            let mut names: Vec<String> = catalog.entries.iter().map(|e| e.name.clone()).collect();
            names.extend(["", "sub", "sub/", "zz", "j"].map(String::from));
            // Twice over, so the second pass runs sorted whatever the first did.
            for pass in 0..2 {
                for name in &names {
                    let find = catalog.entries.iter().find(|e| e.name == *name);
                    let coordinate = catalog
                        .entries
                        .iter()
                        .find(|e| e.is_coordinate() && e.name == *name);
                    fn ptr(e: Option<&Entry<'_>>) -> Option<*const ()> {
                        e.map(|e| std::ptr::from_ref(e).cast())
                    }
                    assert_eq!(ptr(catalog.find(name)), ptr(find), "{pass} {name:?}");
                    assert_eq!(
                        ptr(catalog.coordinate_of(name)),
                        ptr(coordinate),
                        "{pass} {name:?}"
                    );
                }
            }
            assert_eq!(
                catalog.by_name.get().is_some(),
                catalog.entries.len() >= INDEXED_FROM,
                "fill {fill}: sorted only when large"
            );
        }
    }

    /// A field's axis takes the first length its group declares for the
    /// name, as before the lengths were kept by name.
    #[test]
    fn an_axis_takes_the_first_length_declared() {
        for more in [0, INDEXED_FROM] {
            let mut root = lookups(0);
            // Enough more for the lengths to be kept by name.
            root.dimensions.extend((0..more).map(|i| Dimension {
                name: format!("d{i}"),
                length: 1,
            }));
            let catalog = Catalog::new(&root);
            let x = catalog.find("x").expect("listed");
            assert_eq!(x.dims[1].length, 3, "{more}");
            let sub = catalog.find("sub/f").expect("listed");
            assert_eq!((sub.dims[0].length, sub.dims[1].length), (6, 7), "{more}");
        }
    }

    /// A named list answers the first value given a name, before and after
    /// it holds enough to look names up through a map.
    #[test]
    fn a_named_list_keeps_the_first_of_each_name() {
        let mut named: Named<String, usize> = Named::default();
        for i in 0..3 * INDEXED_FROM {
            named.insert_first(format!("n{}", i % (2 * INDEXED_FROM)), || i);
            if i == INDEXED_FROM - 2 {
                assert!(named.index.is_none());
            }
        }
        assert!(named.index.is_some());
        assert_eq!(named.items.len(), 2 * INDEXED_FROM);
        for i in 0..2 * INDEXED_FROM {
            assert_eq!(named.get(&format!("n{i}")), Some(&i), "n{i}");
        }
        assert_eq!(named.get("n"), None);
    }

    /// `curvilinear_pairs` holds what `curvilinear_pair` answers for every
    /// array, and only those: for a name held twice, the first one's.
    #[test]
    fn every_pair_is_the_one_asked_one_at_a_time() {
        let root = lookups(20);
        let pairs = curvilinear_pairs(&root);
        let mut named = 0;
        for (name, _) in root.arrays_qualified() {
            assert_eq!(
                pairs.get(&name),
                curvilinear_pair(&root, &name).as_ref(),
                "{name}"
            );
            named += usize::from(pairs.contains_key(&name));
        }
        assert_eq!(pairs.len(), named);
        // The first `twice` names no pair; the ten even fields and `sub/f` do.
        assert!(!pairs.contains_key("twice"));
        assert_eq!(named, 11);
    }

    /// The planes and the time axes kept by name give the listing they
    /// gave as lists: a plane is left out, and a field on it is listed.
    #[test]
    fn planes_and_time_axes_by_name_list_as_before() {
        let root = lookups(3);
        let drawable: Vec<String> = renderable_arrays(&root)
            .into_iter()
            .map(|a| a.name)
            .collect();
        assert!(
            !drawable.iter().any(|n| n == "plat" || n == "sub/plon"),
            "{drawable:?}"
        );
        assert!(drawable.iter().any(|n| n == "sub/f") && drawable.iter().any(|n| n == "f0"));
        let planes: Vec<(String, LeftOutCause)> = undrawable_arrays(&root)
            .into_iter()
            .filter(|l| l.name.contains("pl"))
            .map(|l| (l.name, l.cause))
            .collect();
        assert_eq!(
            planes,
            [
                (
                    "plat".to_string(),
                    LeftOutCause::grid_coordinate(AxisKind::Latitude, "twice")
                ),
                (
                    "plon".to_string(),
                    LeftOutCause::grid_coordinate(AxisKind::Longitude, "twice")
                ),
                (
                    "sub/plat".to_string(),
                    LeftOutCause::grid_coordinate(AxisKind::Latitude, "sub/f")
                ),
                (
                    "sub/plon".to_string(),
                    LeftOutCause::grid_coordinate(AxisKind::Longitude, "sub/f")
                ),
            ]
        );
    }
}
