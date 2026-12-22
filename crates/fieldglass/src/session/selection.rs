//! Which step of each held axis a slice or a line reads, by the axis's name
//! (#1075).
//!
//! A slice draws two axes of a variable and holds every other one at a step;
//! a line reads one axis whole and holds the rest. A [`Selection`] names the
//! held axes and the step on each, by its index or by its coordinate value,
//! where the API took a list of one index per axis before, with the entries
//! for the drawn axes ignored. That list was a position for position match
//! against the file's own axis order, which a caller had to know, and a list
//! of the right length with two entries swapped read without complaint.
//!
//! Nothing here guesses. A name the variable does not have, an axis the call
//! draws, a held axis left out, and a value no coordinate equals are each
//! refused, naming what was meant where that can be told.

use std::collections::BTreeMap;

#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
use fieldglass_core::array::{ArraySource, Dimension, ElementType};

use crate::error::Error;

/// The step a [`Selection`] holds one axis at: its index, or the value of
/// its coordinate there (#1075).
///
/// **On the wire** it is an object with one key, `{ "index": 3 }` or
/// `{ "value": 500 }`.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
#[non_exhaustive]
pub enum Pick {
    /// The step at this position on the axis, counted from 0.
    Index(u32),
    /// The step whose coordinate is this value, in the coordinate's own units
    /// as `Session::axis_values` gives them (a time is the number the file
    /// stores, such as hours since its reference, not a date).
    ///
    /// The coordinate is the array named as the axis that runs along it
    /// alone. A step matches when its coordinate equals the value. When none
    /// does and the coordinate is stored as a 16- or 32-bit float, a step
    /// matches when the two are equal at that precision, so `0.1` finds a
    /// coordinate stored as a 32-bit float; a coordinate stored at 64 bits,
    /// or as integers, is only matched exactly. A value no step matches is
    /// refused naming the nearest step, and a value two steps match is
    /// refused naming both: neither is moved onto a step it is not. A step
    /// whose coordinate is missing matches nothing, and an axis with no
    /// coordinate array can only be picked by index.
    Value(f64),
}

/// The step on each held axis of a slice or a line, by the axis's name
/// (#1075).
///
/// What [`crate::Session::decode_slice`], [`crate::Session::decode_line`] and
/// the request objects a JavaScript host takes ([`crate::SliceRequest`],
/// [`crate::LineRequest`]) hold a variable's other axes at. A key is a name
/// in the variable's [`crate::VariableInfo::dims`]; an axis the variable
/// uses twice is named `name#2` for its second use, `name#3` for its third,
/// as a saved view names it, skipping a key a dimension of the variable
/// already has (`d, d, d#2` are keyed `d, d#3, d#2`).
///
/// Every held axis of more than one step is named; one of a single step may
/// be left out, since it has one step to hold. The axes the call reads whole
/// (a slice's two, a line's one) are left out. Anything else is
/// [`Error::InvalidOption`]: a name the variable does not have (with the
/// nearest of its names suggested, in a build with `render` or `analysis`),
/// a drawn axis, a held axis of more than one step left out, and a
/// [`Pick::Value`] no step matches. An index past the end of its axis is
/// refused as before, and so is a slice across an axis with no steps.
///
/// **On the wire** it is an object keyed by dimension name:
/// `{ "time": { "index": 3 }, "level": { "value": 500 } }`.
///
/// ```
/// use fieldglass::Selection;
///
/// let at = Selection::new().with_index("time", 3).with_value("level", 500.0);
/// assert_eq!(at.len(), 2);
/// ```
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(transparent)]
#[non_exhaustive]
pub struct Selection {
    picks: BTreeMap<String, Pick>,
}

impl Selection {
    /// A selection that names no axis: the one a variable of two axes, or
    /// one whose other axes all have one step, takes.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// This selection with `dimension` held at `pick`, in place of any pick
    /// it had.
    #[must_use]
    pub fn with(mut self, dimension: impl Into<String>, pick: Pick) -> Self {
        self.picks.insert(dimension.into(), pick);
        self
    }

    /// This selection with `dimension` held at step `index`.
    #[must_use]
    pub fn with_index(self, dimension: impl Into<String>, index: u32) -> Self {
        self.with(dimension, Pick::Index(index))
    }

    /// This selection with `dimension` held at the step whose coordinate is
    /// `value`.
    #[must_use]
    pub fn with_value(self, dimension: impl Into<String>, value: f64) -> Self {
        self.with(dimension, Pick::Value(value))
    }

    /// The selection that holds each axis of `dims` at the index `indices`
    /// gives it, by position, leaving out the axes at `drawn`: the list of
    /// one index per axis 0.6 took, by name, for a caller that keeps its
    /// steps by position (a slider per axis, say).
    ///
    /// `dims` is the variable's [`crate::VariableInfo::dims`]. An axis the
    /// variable uses twice is named as [`Selection`] says.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidOption`] when `indices` does not hold one entry per
    /// axis of `dims`.
    pub fn from_indices(
        dims: &[crate::DimensionInfo],
        drawn: &[u32],
        indices: &[u32],
    ) -> Result<Self, Error> {
        if indices.len() != dims.len() {
            return Err(Error::invalid_option(format!(
                "{} {} given for {} {}; one per dimension",
                indices.len(),
                if indices.len() == 1 {
                    "index"
                } else {
                    "indices"
                },
                dims.len(),
                if dims.len() == 1 {
                    "dimension"
                } else {
                    "dimensions"
                },
            )));
        }
        let keys = dimension_keys(dims.iter().map(|d| d.name.as_str()));
        // Each key names one position, or a pick would land on the wrong one.
        // `dimension_keys` makes them so; this keeps it a refusal rather than
        // a wrong step if that ever stops being true.
        let mut distinct = std::collections::HashSet::new();
        if let Some(key) = keys.iter().find(|k| !distinct.insert(k.as_str())) {
            return Err(Error::invalid_option(format!(
                "two dimensions are both keyed {}",
                fieldglass_core::quoted(key)
            )));
        }
        Ok(keys
            .into_iter()
            .zip(indices)
            .enumerate()
            .filter(|(d, _)| !drawn.iter().any(|&a| a as usize == *d))
            .map(|(_, (key, &i))| (key, Pick::Index(i)))
            .collect())
    }

    /// The pick for `dimension`, if this selection names it.
    #[must_use]
    pub fn get(&self, dimension: &str) -> Option<Pick> {
        self.picks.get(dimension).copied()
    }

    /// Every pick, by dimension name, in name order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, Pick)> {
        self.picks.iter().map(|(name, &pick)| (name.as_str(), pick))
    }

    /// How many axes this selection names.
    #[must_use]
    pub fn len(&self) -> usize {
        self.picks.len()
    }

    /// Whether this selection names no axis.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.picks.is_empty()
    }
}

impl<S: Into<String>> FromIterator<(S, Pick)> for Selection {
    fn from_iter<I: IntoIterator<Item = (S, Pick)>>(picks: I) -> Self {
        Self {
            picks: picks.into_iter().map(|(n, p)| (n.into(), p)).collect(),
        }
    }
}

/// The name a [`Selection`] gives each of `names`, in order: the name itself
/// for its first use, and for a later use the first of `name#2`, `name#3`, …
/// that is no dimension's own name and no earlier key. So every position has
/// a key of its own even when a file names a dimension `d#2` beside two `d`s:
/// `d, d, d#2` are keyed `d, d#3, d#2`. The extension's `dimensionKeys`
/// follows the same rule.
pub(crate) fn dimension_keys<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    use std::collections::{HashMap, HashSet};
    let names: Vec<&str> = names.into_iter().collect();
    let own: HashSet<&str> = names.iter().copied().collect();
    let mut taken: HashSet<String> = HashSet::new();
    let mut uses: HashMap<&str, usize> = HashMap::new();
    names
        .iter()
        .map(|&name| {
            let n = uses.entry(name).or_insert(0);
            *n += 1;
            let key = if *n == 1 {
                name.to_string()
            } else {
                let mut k = *n;
                loop {
                    let key = format!("{name}#{k}");
                    if !own.contains(key.as_str()) && !taken.contains(&key) {
                        break key;
                    }
                    k += 1;
                }
            };
            taken.insert(key.clone());
            key
        })
        .collect()
}

/// The step on each of `dims` that `selection` picks, in declared order, with
/// the entries at `drawn` 0: the list of one index per axis the readers take.
///
/// `what` names the call in a refusal (`"slice"`, `"line"`). Each `drawn`
/// position is inside `dims`; the caller checks that first, so a refusal for
/// an axis that is not there comes before one about the selection.
///
/// An axis of length 0 left out is given 0, so that the reader's own check
/// refuses it as an axis with nothing to draw (#1425) rather than this one
/// asking for a step it does not have.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
pub(crate) fn resolve(
    source: &dyn ArraySource,
    array: &str,
    dims: &[Dimension],
    drawn: &[usize],
    selection: &Selection,
    what: &str,
) -> Result<Vec<u32>, Error> {
    let keys = dimension_keys(dims.iter().map(|d| d.name.as_str()));
    let mut at: Vec<Option<u32>> = vec![None; dims.len()];
    for (name, pick) in selection.iter() {
        let Some(d) = keys.iter().position(|k| k == name) else {
            return Err(no_such_dimension(array, name, &keys));
        };
        if drawn.contains(&d) {
            return Err(Error::invalid_option(format!(
                "dimension {} of {} is read whole by this {what}, so it takes no step; leave \
                 it out of the selection",
                fieldglass_core::quoted(name),
                fieldglass_core::quoted(array)
            )));
        }
        at[d] = Some(match pick {
            Pick::Index(i) => i,
            Pick::Value(v) => value_index(source, array, name, &dims[d], v)?,
        });
    }
    let missing: Vec<String> = (0..dims.len())
        .filter(|d| !drawn.contains(d) && at[*d].is_none() && dims[*d].length > 1)
        .map(|d| {
            format!(
                "{} ({} steps)",
                fieldglass_core::quoted(&keys[d]),
                dims[d].length
            )
        })
        .collect();
    if !missing.is_empty() {
        return Err(Error::invalid_option(format!(
            "no step chosen for {} of {}: name {} in the selection, by index or by coordinate \
             value",
            missing.join(" and "),
            fieldglass_core::quoted(array),
            if missing.len() == 1 { "it" } else { "each" }
        )));
    }
    Ok(at.into_iter().map(|i| i.unwrap_or(0)).collect())
}

/// The refusal for a selection key `name` that is none of `keys`, the
/// variable's own dimension names, with the nearest when one is near.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn no_such_dimension(array: &str, name: &str, keys: &[String]) -> Error {
    let listed = if keys.is_empty() {
        "it has none".to_string()
    } else {
        let names: Vec<String> = keys.iter().map(|k| fieldglass_core::quoted(k)).collect();
        format!("its dimensions are {}", names.join(", "))
    };
    #[cfg(any(feature = "render", feature = "analysis"))]
    let near = {
        let names: Vec<&str> = keys.iter().map(String::as_str).collect();
        fieldglass_core::unknown_name::nearest(name, &names)
            .map(|s| format!("; did you mean {}?", fieldglass_core::quoted(s)))
            .unwrap_or_default()
    };
    #[cfg(not(any(feature = "render", feature = "analysis")))]
    let near = String::new();
    Error::invalid_option(format!(
        "{} has no dimension {}{near} ({listed})",
        fieldglass_core::quoted(array),
        fieldglass_core::quoted(&shown(name)),
    ))
}

/// `name` as a refusal shows it: whole, or its first 64 characters and `…`,
/// so a megabyte sent as a name is not a megabyte of message.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn shown(name: &str) -> std::borrow::Cow<'_, str> {
    match name.char_indices().nth(64) {
        None => std::borrow::Cow::Borrowed(name),
        Some((cut, _)) => std::borrow::Cow::Owned(format!("{}…", &name[..cut])),
    }
}

/// The index on `dim` whose coordinate is `value`, by the rule
/// [`Pick::Value`] states.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn value_index(
    source: &dyn ArraySource,
    array: &str,
    key: &str,
    dim: &Dimension,
    value: f64,
) -> Result<u32, Error> {
    let named = || {
        format!(
            "dimension {} of {}",
            fieldglass_core::quoted(key),
            fieldglass_core::quoted(array)
        )
    };
    if !value.is_finite() {
        return Err(Error::invalid_option(format!(
            "{value} is not a coordinate value, for {}",
            named()
        )));
    }
    let Some((coordinates, stored)) = coordinate_values(source, dim)? else {
        return Err(Error::invalid_option(format!(
            "{} has no coordinate array to find {value} in; pick its step by index",
            named()
        )));
    };
    let matches = steps_at(&coordinates, &stored, value);
    match matches.as_slice() {
        // An axis's length fits a `u32` once it is in a selection's reach:
        // the reader refuses a longer one before a step on it is read.
        [i] => Ok(u32::try_from(*i).unwrap_or(u32::MAX)),
        [] => {
            // The nearest, the first of two equally near.
            let nearest = coordinates
                .iter()
                .enumerate()
                .filter_map(|(i, c)| c.filter(|c| c.is_finite()).map(|c| (i, c)))
                .min_by(|(_, a), (_, b)| (a - value).abs().total_cmp(&(b - value).abs()));
            let nearest = match nearest {
                Some((i, c)) => format!("the nearest is {c} (index {i})"),
                None => "it holds no value".to_string(),
            };
            Err(Error::invalid_option(format!(
                "no coordinate of {} is {value}; {nearest}",
                named()
            )))
        }
        several => {
            let listed: Vec<String> = several.iter().take(8).map(usize::to_string).collect();
            Err(Error::invalid_option(format!(
                "{} has {value} at more than one step (indices {}{}); pick its step by index",
                named(),
                listed.join(", "),
                if several.len() > 8 { ", …" } else { "" }
            )))
        }
    }
}

/// The steps of `coordinates` whose value is `value`, then, if none is and
/// the coordinate is `stored` narrower than an `f64`, those equal to it at
/// the stored precision.
///
/// A coordinate stored as a 32-bit float is read as the `f64` nearest it,
/// which is rarely the decimal a person types. One stored at 64 bits, or as
/// integers, is what it says, and narrowing it would find a step the value is
/// not (an epoch second, a tiny value against 0). A missing coordinate
/// matches nothing.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn steps_at(coordinates: &[Option<f64>], stored: &ElementType, value: f64) -> Vec<usize> {
    let at = |test: &dyn Fn(f64) -> bool| -> Vec<usize> {
        (0..coordinates.len())
            .filter(|&i| coordinates[i].is_some_and(test))
            .collect()
    };
    let exact = at(&|c| c == value);
    if !exact.is_empty() {
        return exact;
    }
    match stored {
        #[allow(clippy::cast_possible_truncation)]
        ElementType::Float(32) => at(&|c| c as f32 == value as f32),
        ElementType::Float(16) => {
            let half = fieldglass_core::bits::f64_to_half;
            at(&|c| half(c) == half(value))
        }
        _ => Vec::new(),
    }
}

/// A coordinate array's values, `None` where one is missing, and the type
/// it is stored as.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
type Coordinates = (Vec<Option<f64>>, ElementType);

/// The values of `dim`'s coordinate array, in physical units, `None` where
/// one is missing, and the type it is stored as; `Ok(None)` when no array of
/// the axis's own name runs along it alone.
///
/// A read failure is the error it is, such as an object a host has not
/// fetched yet, not "no coordinates": the axis has them, this read could not
/// see them.
#[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
fn coordinate_values(
    source: &dyn ArraySource,
    dim: &Dimension,
) -> Result<Option<Coordinates>, Error> {
    let Some(array) = source.array(&dim.name) else {
        return Ok(None);
    };
    if array.dimensions.len() != 1 || array.dimensions[0] != dim.name {
        return Ok(None);
    }
    let stored = array.element_type.clone();
    let whole = 0..dim.length;
    super::read_physical(source, &dim.name, std::slice::from_ref(&whole))
        .map(|values| Some((values, stored)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dimension_used_twice_is_numbered_from_its_second_use() {
        assert_eq!(
            dimension_keys(["time", "x", "x", "y", "x"]),
            vec!["time", "x", "x#2", "y", "x#3"]
        );
    }

    /// A value is narrowed to the precision its coordinate is stored at, and
    /// only then: a half finds the decimal typed for it, a 64-bit or integer
    /// coordinate only an exact value.
    #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
    #[test]
    fn a_value_is_narrowed_to_the_stored_precision_only() {
        let half =
            |v: f64| fieldglass_core::bits::half_to_f64(fieldglass_core::bits::f64_to_half(v));
        let halves = [Some(half(0.0)), Some(half(0.1)), Some(half(0.2))];
        assert_eq!(steps_at(&halves, &ElementType::Float(16), 0.1), vec![1]);
        assert_eq!(
            steps_at(&halves, &ElementType::Float(32), 0.1),
            Vec::<usize>::new()
        );
        let singles = [Some(f64::from(0.1f32)), Some(f64::from(0.2f32))];
        assert_eq!(steps_at(&singles, &ElementType::Float(32), 0.2), vec![1]);
        let doubles = [Some(0.0), Some(1.0)];
        assert!(steps_at(&doubles, &ElementType::Float(64), 1e-50).is_empty());
        assert!(steps_at(&doubles, &ElementType::Int(32), 1e-50).is_empty());
        assert_eq!(steps_at(&doubles, &ElementType::Float(64), 1.0), vec![1]);
    }

    /// A generated key skips a name a dimension has, so no two positions
    /// share one and no pick lands on the wrong axis.
    #[test]
    fn a_generated_key_skips_a_name_already_taken() {
        assert_eq!(
            dimension_keys(["d", "d", "d#2", "y", "x"]),
            vec!["d", "d#3", "d#2", "y", "x"]
        );
        assert_eq!(
            dimension_keys(["d#2", "d", "d", "d#3", "d"]),
            vec!["d#2", "d", "d#4", "d#3", "d#5"]
        );
        let dims: Vec<crate::DimensionInfo> = ["d", "d", "d#2", "y", "x"]
            .iter()
            .map(|n| {
                serde_json::from_value(serde_json::json!({ "name": n, "length": 4 }))
                    .expect("a dimension")
            })
            .collect();
        let picked = Selection::from_indices(&dims, &[3, 4], &[1, 2, 3, 0, 0]).expect("keyed");
        assert_eq!(picked.get("d"), Some(Pick::Index(1)));
        assert_eq!(picked.get("d#3"), Some(Pick::Index(2)));
        assert_eq!(picked.get("d#2"), Some(Pick::Index(3)));
    }

    #[test]
    fn a_selection_reads_and_writes_its_wire_form() {
        let at = Selection::new()
            .with_index("time", 3)
            .with_value("level", 500.5);
        let json = serde_json::to_value(&at).expect("writes");
        assert_eq!(
            json,
            serde_json::json!({ "time": { "index": 3 }, "level": { "value": 500.5 } })
        );
        let back: Selection = serde_json::from_value(json).expect("reads");
        assert_eq!(back, at);
    }

    #[test]
    fn a_pick_that_is_neither_an_index_nor_a_value_is_refused() {
        for bad in [
            serde_json::json!({ "time": 3 }),
            serde_json::json!({ "time": { "idx": 3 } }),
            serde_json::json!({ "time": { "index": -1 } }),
            serde_json::json!({ "time": { "index": 1, "value": 2 } }),
        ] {
            assert!(
                serde_json::from_value::<Selection>(bad.clone()).is_err(),
                "{bad} was read"
            );
        }
    }
}
