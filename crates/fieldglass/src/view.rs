//! A view as a document every host reads and writes (#1528, ADR-0023).
//!
//! A [`ViewSpec`] says which field of which source is drawn, and how: the
//! colormap, the scale, the color range, the map target, the window, the
//! layers drawn over it, a difference map, the axis animated and the plots
//! beside it. It is plain data, so it crosses to a host as JSON, is saved as a
//! `.fgview.json` file, and rides inside an exported PNG as an `iTXt` chunk.
//!
//! # Versions
//!
//! [`ViewSpec::version`] is [`VIEW_VERSION`] for everything this build writes.
//! Within a version a key may be added, and a reader ignores a key it does not
//! know. A writer does not keep one either: a view read and written again
//! holds only the keys this build knows. A list of names (the colormaps, the map targets) may grow within a
//! version; a reader that meets a name it does not know refuses the view,
//! naming the value, rather than drawing something else; when the view's
//! [`fieldglass`](ViewSpec::fieldglass) names a newer writer, the refusal
//! says so, so a host can say to update. Removing a key,
//! renaming one, or changing what one means takes a new version. A
//! [`MessageFingerprint`] field is a key of the
//! view too, because [`ViewSelection::Message`] carries one as its
//! [`MessageIdentity`]: renaming one takes a new version.
//!
//! Version 1 was the VS Code extension's own record of a render panel
//! (#1065), kept in the editor's state and never written to a file. Only the
//! extension reads it, and it moves its version 1 records to this version
//! itself. [`read_view`] refuses version 1 with that reason.
//!
//! # A message is found by its identity
//!
//! A view names a GRIB message by its index *and* its identity, the
//! fingerprint `MessageInfo` reports. A host finds the message by its
//! identity, and uses the index only to choose between two messages of one
//! identity. Since views are shared, an identity has to say which parameter,
//! level and time it is: [`read_view`] refuses one that leaves out a key
//! [`IDENTITY_KEYS`] names for its edition, or states one as `null`, and a
//! host matching one compares at least those keys. The one `null` allowed is
//! a GRIB2 message of a product template the reader does not parse: its
//! fingerprint states every key but `discipline` and `referenceTime` as
//! `null`, all of them, and holds the template's octets, parameter, level
//! and time among them, in `productOctets`. The list can only shrink within
//! a version, since a key added to it would refuse views that were read
//! before. Every key an identity states holds the type the fingerprint gives
//! that field, and a key the fingerprint does not have is dropped when the
//! view is read.

use fieldglass_core::error::counted;
use std::collections::BTreeMap;

use fieldglass_core::ScaleMode;
use fieldglass_core::warp::Resampling;
use serde_json::{Map, Value};

use crate::api::{MessageFingerprint, StatisticalStep, SurfaceCodes};
use crate::error::Error;
use crate::render::{Orientation, Projection, ProjectionPreset};

/// The version of [`ViewSpec`] this build reads and writes.
pub const VIEW_VERSION: u32 = 2;

/// The keyword of the PNG `iTXt` chunk that carries a view (#1528).
///
/// Lowercase and namespaced, so it cannot be taken for one of the keywords
/// the PNG specification predefines (`Title`, `Author`, `Software`, …).
pub const VIEW_PNG_KEYWORD: &str = "fieldglass:view";

/// The keys a message identity must hold, by its `edition`: the parameter,
/// the level and the time. A host matching a saved identity against a file's
/// messages compares at least these, and a view whose identity leaves one out
/// or states it as `null` is refused when it is read (#1528), but for the
/// GRIB2 template the module docs describe.
///
/// The names are [`MessageFingerprint`]'s wire
/// names, and the test `identity_keys_are_fingerprint_keys` holds them to it.
pub const IDENTITY_KEYS: &[(&str, &[&str])] = &[
    (
        "grib1",
        &[
            "tableVersion",
            "parameter",
            "levelType",
            "levelOctets",
            "referenceTime",
            "timeUnit",
            "p1",
            "p2",
            "timeRange",
        ],
    ),
    (
        "grib2",
        &[
            "discipline",
            "parameterCategory",
            "parameterNumber",
            "firstSurface",
            "secondSurface",
            "referenceTime",
            "forecastTimeUnit",
            "forecastTime",
        ],
    ),
];

/// A view: which field of which source is drawn, and how (#1528).
///
/// Every group but [`version`](Self::version) is optional. A group left out,
/// or `null`, is the host's default for it, so a view a few lines long names
/// a field and nothing else. A key this build does not know is ignored, as
/// the versioning rule in the module docs says.
///
/// `#[non_exhaustive]`: build one with [`ViewSpec::new`] and assign the
/// groups, which are public fields. [`ViewSpec::default`] is a view of this
/// version that names nothing, every group left to the host.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", default)]
#[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct ViewSpec {
    /// The document's version: [`VIEW_VERSION`] for one this build writes.
    pub version: u32,
    /// The version of Fieldglass that wrote it, such as `0.7.0`, for a
    /// reader to say where a view came from. It decides nothing about
    /// whether a view is read. When [`read_view`] refuses a view of this
    /// version for a name, kind or variant it does not know, and its writer
    /// is newer than this build, the refusal names
    /// the writer ([`newer_writer`](Error::InvalidView::newer_writer)) so a
    /// host can say to update.
    pub fieldglass: Option<String>,
    /// The file or store the field is in.
    pub source: Option<ViewSource>,
    /// Which field of the source.
    pub selection: Option<ViewSelection>,
    /// The colormap and which way it runs.
    pub colormap: Option<ViewColormap>,
    /// Linear or log10.
    #[serde(default, deserialize_with = "crate::vocabulary::named_opt")]
    #[cfg_attr(
        feature = "schema",
        schemars(schema_with = "crate::vocabulary::scale_mode_or_null")
    )]
    pub scale_mode: Option<ScaleMode>,
    /// The color range.
    pub range: Option<ViewRange>,
    /// The map target and how the field is laid on it.
    pub projection: Option<ViewProjection>,
    /// The window on the map.
    pub camera: Option<ViewCamera>,
    /// What is drawn over the field.
    pub overlays: Option<ViewOverlays>,
    /// A difference map, or another combination of two fields.
    pub compare: Option<ViewCompare>,
    /// The axis animated and how it plays.
    pub animation: Option<ViewAnimation>,
    /// The plots beside the map.
    pub plots: Option<ViewPlots>,
}

/// Where the field comes from.
///
/// Tagged by `kind`, so a source that is not a file can be added as a new
/// kind. `uri` is an absolute URI, or a reference relative to the view
/// document's own location, which a host resolves against it: a file beside
/// the view is `./gfs.grib2`, one elsewhere `../data/t2m.nc`, each segment
/// percent-encoded as in any URI. A bare name such as `gfs.grib2` is read the
/// same way, as the file of that name beside the view. A writer uses one
/// only when it has nothing to say where the file was, as the VS Code
/// extension does for an exported PNG whose source shares no folder with it
/// or is not a local file; since another file of that name may stand beside
/// the view, a host that reads one says so. Which schemes and hosts a host
/// opens is the host's to decide: a view is data, and a host does not open
/// a web address or another machine's share on its say-so.
///
/// Each kind is `#[non_exhaustive]`, so it can gain a key: build one with
/// [`ViewSource::file`] or [`ViewSource::store`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ViewSource {
    /// A file: GRIB, NetCDF, GeoTIFF or a zipped Zarr store.
    #[non_exhaustive]
    File {
        /// The file's URI.
        uri: String,
    },
    /// A Zarr store directory.
    #[non_exhaustive]
    Store {
        /// The store directory's URI.
        uri: String,
    },
}

impl ViewSource {
    /// A file at `uri`.
    #[must_use]
    pub fn file(uri: impl Into<String>) -> Self {
        Self::File { uri: uri.into() }
    }

    /// A Zarr store directory at `uri`.
    #[must_use]
    pub fn store(uri: impl Into<String>) -> Self {
        Self::Store { uri: uri.into() }
    }

    /// The URI, of whichever kind.
    #[must_use]
    pub fn uri(&self) -> &str {
        match self {
            Self::File { uri } | Self::Store { uri } => uri,
        }
    }
}

/// Which field of the source: a message by its identity, or a variable by
/// its name and its slice by dimension names.
///
/// Each kind is `#[non_exhaustive]`, so it can gain a key: build one with
/// [`ViewSelection::message`] or [`ViewSelection::variable`].
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ViewSelection {
    /// A GRIB message.
    #[non_exhaustive]
    Message {
        /// Its position in the file, which settles a tie between two
        /// messages of one identity. Never read on its own: a file written
        /// again can hold another field at the same position.
        index: u32,
        /// Its identity: `MessageInfo.fingerprint` as the writer's build
        /// reported it, holding at least the keys [`IDENTITY_KEYS`] names for
        /// its `edition`. A host compares it on the keys both it and the
        /// file's fingerprint have, so one written before a key was added
        /// still finds its message.
        identity: MessageIdentity,
    },
    /// A variable of a NetCDF file, a Zarr store or a GeoTIFF.
    #[non_exhaustive]
    Variable {
        /// The variable's whole name.
        variable: String,
        /// The dimension down the map's rows.
        y: String,
        /// The dimension across its columns.
        x: String,
        /// The step held on each dimension, by dimension name, the map's own
        /// two included. A dimension the variable uses more than once is
        /// named `name#2`, `name#3` for its later uses. A dimension left out
        /// is held at its first step.
        indices: BTreeMap<String, u32>,
    },
}

impl ViewSelection {
    /// The message at `index` whose identity is `identity`.
    #[must_use]
    pub fn message(index: u32, identity: MessageIdentity) -> Self {
        Self::Message { index, identity }
    }

    /// `variable`, its map on the dimensions `y` and `x`, held at `indices`.
    #[must_use]
    pub fn variable(
        variable: impl Into<String>,
        y: impl Into<String>,
        x: impl Into<String>,
        indices: BTreeMap<String, u32>,
    ) -> Self {
        Self::Variable {
            variable: variable.into(),
            y: y.into(),
            x: x.into(),
            indices,
        }
    }
}

/// A GRIB message's identity as a view saves it: the fields of its
/// [`MessageFingerprint`] the writer's build reported, by their wire names,
/// `edition` among them.
///
/// It is not a `MessageFingerprint`, because a view saved before the
/// fingerprint gained a field leaves that field out, and a field left out is
/// not one stated `null`: a saved identity is compared with a file's
/// fingerprint on the fields both have ([`matches`](Self::matches)), so the
/// older view still finds its message.
///
/// Read from a view, it keeps only the fields `MessageFingerprint` has for
/// its edition, and in a field that is an object, such as a surface or a
/// statistical step, only the keys that object has: a view read and written
/// again holds only keys this build knows, and a key left out stays left
/// out. A surface states all three of its keys, and a statistical step its
/// process, unit and length, `null` where the message has none: only the
/// step's increment keys, which 0.6.2 added, may be left out within a field
/// ([`ViewSpec::check`] refuses the rest). `check` also holds each field it
/// states to the type the fingerprint gives that field. Build one from a
/// fingerprint with `From`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(transparent)]
#[non_exhaustive]
pub struct MessageIdentity {
    #[serde(deserialize_with = "known_fields")]
    fields: Map<String, Value>,
}

impl From<&MessageFingerprint> for MessageIdentity {
    fn from(fingerprint: &MessageFingerprint) -> Self {
        Self {
            fields: object_of(fingerprint),
        }
    }
}

impl From<MessageFingerprint> for MessageIdentity {
    fn from(fingerprint: MessageFingerprint) -> Self {
        Self::from(&fingerprint)
    }
}

impl MessageIdentity {
    /// Whether this identity names the message whose fingerprint is
    /// `fingerprint`: it states every field [`IDENTITY_KEYS`] names for its
    /// edition, as [`ViewSpec::check`] requires, and it agrees with
    /// `fingerprint` on every key both have, at every depth. A key only one
    /// side has is not compared, so an identity saved before the fingerprint
    /// gained a field, or a statistical step saved before it gained its
    /// increment keys, still matches. Within a surface or a step every other
    /// key is stated, or the identity does not say which message it is. Lists
    /// agree when they are as long and agree item by item.
    ///
    /// `false` for an identity `check` refuses: one that does not say which
    /// message it is, and one holding a value of another type than its
    /// field's, which no fingerprint's value equals. So
    /// `MessageIdentity::from(&fp).matches(&fp)` is `false` when `fp` states
    /// one of those fields as `None`, such as a GRIB2 `forecastTime` of
    /// `null`, unless the message is of a product template the reader does
    /// not parse, whose identity is its octets.
    #[must_use]
    pub fn matches(&self, fingerprint: &MessageFingerprint) -> bool {
        if says_which_message("identity", &self.fields).is_err() {
            return false;
        }
        let now = object_of(fingerprint);
        self.fields
            .iter()
            .all(|(k, v)| now.get(k).is_none_or(|n| agrees(v, n)))
    }
}

/// Whether `saved` agrees with `now` on every key both have, at every depth:
/// objects on their shared keys, lists item by item when they are as long,
/// anything else when equal. The extension's `sameFingerprint` compares by
/// the same rule.
fn agrees(saved: &Value, now: &Value) -> bool {
    match (saved, now) {
        (Value::Object(saved), Value::Object(now)) => saved
            .iter()
            .all(|(k, v)| now.get(k).is_none_or(|n| agrees(v, n))),
        (Value::Array(saved), Value::Array(now)) => {
            saved.len() == now.len() && saved.iter().zip(now).all(|(v, n)| agrees(v, n))
        }
        _ => saved == now,
    }
}

/// `fingerprint` as the JSON object a view saves it as.
fn object_of(fingerprint: &MessageFingerprint) -> Map<String, Value> {
    match serde_json::to_value(fingerprint) {
        Ok(Value::Object(fields)) => fields,
        // An internally tagged enum of numbers, strings, arrays and structs
        // serializes to an object, always.
        other => unreachable!("a fingerprint serializes to an object, not {other:?}"),
    }
}

/// A fingerprint of each edition with every field stated: its keys are the
/// fields an identity of that edition may hold. Its values are there only to
/// be replaced: [`read_as_field`] swaps in one field of an identity and
/// reads the result as a `MessageFingerprint`, so each field is held to the
/// type the fingerprint itself declares for it. Every object within it is
/// stated too, a statistical step among them, so [`misfit`] can put one
/// key or item of an identity's object in place of the template's and read
/// the rest from it.
fn fingerprint_templates() -> [Map<String, Value>; 2] {
    let surface = SurfaceCodes {
        surface_type: 255,
        scale_factor: None,
        scaled_value: None,
    };
    [
        object_of(&MessageFingerprint::Grib1 {
            table_version: 0,
            parameter: 0,
            local_centre: None,
            level_type: 0,
            level_octets: [0, 0],
            reference_time: String::new(),
            time_unit: 0,
            p1: 0,
            p2: 0,
            time_range: 0,
            extension_octets: None,
            grid_type: None,
            grid_number: None,
            dimensions: None,
        }),
        object_of(&MessageFingerprint::Grib2 {
            discipline: 0,
            product_template: 0,
            product_octets: None,
            ensemble_type: None,
            ensemble_member: None,
            derived_forecast: None,
            local_centre: None,
            parameter_category: None,
            parameter_number: None,
            first_surface: Some(surface),
            second_surface: Some(surface),
            reference_time: String::new(),
            forecast_time_unit: None,
            forecast_time: None,
            range_end: None,
            statistics: vec![StatisticalStep {
                process: 0,
                length_unit: 0,
                length: 0,
                increment_type: Some(0),
                increment_unit: Some(0),
                increment: Some(0),
            }],
            grid_template: 0,
            dimensions: None,
            data_points: 0,
        }),
    ]
}

/// The template of `edition`, when a fingerprint has that edition.
fn fingerprint_template(edition: &str) -> Option<Map<String, Value>> {
    fingerprint_templates()
        .into_iter()
        .find(|t| t.get("edition").and_then(Value::as_str) == Some(edition))
}

/// An identity as a view states it, less the fields a fingerprint of its
/// edition does not have, and each field it keeps as the fingerprint holds
/// it ([`canonical`]). A field of another type than its own is kept as
/// stated, for [`ViewSpec::check`] to refuse by name. An identity of no
/// edition, or of one no fingerprint has, is kept whole: `check` refuses it,
/// naming the edition, so none of it is written.
fn known_fields<'de, D>(deserializer: D) -> Result<Map<String, Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let fields = <Map<String, Value> as serde::Deserialize>::deserialize(deserializer)?;
    let template = fields
        .get("edition")
        .and_then(Value::as_str)
        .and_then(fingerprint_template);
    let Some(template) = template else {
        return Ok(fields);
    };
    Ok(fields
        .into_iter()
        .filter(|(k, _)| template.contains_key(k))
        .map(|(k, v)| {
            let v = if k == "edition" {
                v
            } else {
                canonical(&template, &k, &v).unwrap_or(v)
            };
            (k, v)
        })
        .collect())
}

/// `value` as a fingerprint of `template`'s edition holds its field `key`:
/// read as that field, written back, and cut to the keys `value` states, so
/// a key an object within it does not have is dropped and none is added.
/// `None` when `value` is not of the field's type, or is written in another
/// shape than the fingerprint writes it, such as a surface as a list of its
/// values, which serde reads but a view does not hold: it is kept as stated,
/// for [`ViewSpec::check`] to refuse.
fn canonical(template: &Map<String, Value>, key: &str, value: &Value) -> Option<Value> {
    let read = read_as_field(template, key, value).ok()?;
    same_shape(&read, value).then(|| cut_to(read, value))
}

/// Whether `stated` is written as `read` is: an object where it has an
/// object, a list as long where it has a list, at every depth.
fn same_shape(read: &Value, stated: &Value) -> bool {
    match (read, stated) {
        (Value::Object(r), Value::Object(s)) => s
            .iter()
            .all(|(k, v)| r.get(k).is_none_or(|rv| same_shape(rv, v))),
        (Value::Array(r), Value::Array(s)) => {
            r.len() == s.len() && r.iter().zip(s).all(|(rv, v)| same_shape(rv, v))
        }
        (Value::Object(_) | Value::Array(_), _) | (_, Value::Object(_) | Value::Array(_)) => false,
        _ => true,
    }
}

/// `value` read as `template`'s field `key` of a `MessageFingerprint` and
/// written back; or why it can't be read as one, a required key left out
/// among the reasons.
fn read_as_field(
    template: &Map<String, Value>,
    key: &str,
    value: &Value,
) -> Result<Value, serde_json::Error> {
    let mut whole = template.clone();
    whole.insert(key.to_string(), value.clone());
    let fingerprint = serde_json::from_value::<MessageFingerprint>(Value::Object(whole))?;
    Ok(object_of(&fingerprint).remove(key).unwrap_or(Value::Null))
}

/// `value` with each key `template` has and an object within `value` leaves
/// out filled from `template`, at every depth, each item of a list from the
/// template's first. Only for [`misfit`], to find which key of a value is of
/// the wrong type: a key left out is refused by [`says_which_message`] and
/// by the read itself, never filled.
fn filled(value: &Value, template: &Value) -> Value {
    match (value, template) {
        (Value::Object(v), Value::Object(t)) => {
            let mut out = t.clone();
            for (k, x) in v {
                let x = t.get(k).map_or_else(|| x.clone(), |tk| filled(x, tk));
                out.insert(k.clone(), x);
            }
            Value::Object(out)
        }
        (Value::Array(v), Value::Array(t)) => match t.first() {
            Some(first) => Value::Array(v.iter().map(|x| filled(x, first)).collect()),
            None => value.clone(),
        },
        _ => value.clone(),
    }
}

/// `value` with only the keys `like` states, at every depth.
fn cut_to(value: Value, like: &Value) -> Value {
    match (value, like) {
        (Value::Object(v), Value::Object(l)) => Value::Object(
            v.into_iter()
                .filter_map(|(k, x)| {
                    let lk = l.get(&k)?;
                    Some((k, cut_to(x, lk)))
                })
                .collect(),
        ),
        (Value::Array(v), Value::Array(l)) => {
            Value::Array(v.into_iter().zip(l).map(|(x, lx)| cut_to(x, lx)).collect())
        }
        (v, _) => v,
    }
}

/// Where `value`, at `place` (a JSON pointer) within `template`'s field
/// `key`, is not of its type: the innermost key or item that is not, named
/// as `path` names `value`, with what it holds and serde's account of what
/// was wanted. `None` when `value` is of its type there.
fn misfit(
    template: &Map<String, Value>,
    key: &str,
    place: &str,
    path: &str,
    value: &Value,
) -> Option<(String, Value, String)> {
    let field = template.get(key)?;
    let here = field.pointer(place)?;
    let mut probe = field.clone();
    *probe.pointer_mut(place)? = filled(value, here);
    let why = read_as_field(template, key, &probe).err()?;
    match (value, here) {
        (Value::Object(v), Value::Object(t)) => {
            for (k, x) in v {
                if t.contains_key(k)
                    && let Some(found) = misfit(
                        template,
                        key,
                        &format!("{place}/{k}"),
                        &format!("{path}.{k}"),
                        x,
                    )
                {
                    return Some(found);
                }
            }
        }
        (Value::Array(v), Value::Array(t)) if !t.is_empty() => {
            for (i, x) in v.iter().enumerate() {
                if let Some(found) = misfit(
                    template,
                    key,
                    &format!("{place}/0"),
                    &format!("{path}[{i}]"),
                    x,
                ) {
                    return Some(found);
                }
            }
        }
        _ => {}
    }
    Some((path.to_string(), value.clone(), why.to_string()))
}

/// What `value` is, in words.
fn described(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => format!("the number {n}"),
        Value::String(s) => format!("the text {}", fieldglass_core::quoted(s)),
        Value::Array(a) => format!("a list of {}", a.len()),
        Value::Object(_) => "an object".to_string(),
    }
}

/// What a field holds, in words, from serde's account of what it wanted
/// (`invalid type: string "1", expected u8`): the account itself when it
/// names a type this does not know.
fn wanted(serde: &str) -> String {
    let want = serde.rsplit_once(", expected ").map_or(serde, |(_, w)| w);
    match want {
        "u8" => "a whole number from 0 to 255".to_string(),
        "i8" => "a whole number from -128 to 127".to_string(),
        "u16" => "a whole number from 0 to 65535".to_string(),
        "u32" => "a whole number from 0 to 4294967295".to_string(),
        "i64" => "a whole number".to_string(),
        "a string" => "text".to_string(),
        "a sequence" => "a list".to_string(),
        w if w.starts_with("struct ") => "an object".to_string(),
        w => match w.strip_suffix(" elements in sequence") {
            Some(n) => format!("a list of {n}"),
            None => w.to_string(),
        },
    }
}

/// The colormap.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", default)]
#[non_exhaustive]
pub struct ViewColormap {
    /// Its name: one of `fieldglass::colormaps()`, or the name of a color
    /// table the user imported, which a host that does not have it reports.
    pub name: Option<String>,
    /// Whether it runs from the high end to the low end.
    pub reverse: bool,
}

/// Whether a range or a window is the field's own or the user's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ViewMode {
    /// The field's own: its range, or its grid's extent.
    #[default]
    Auto,
    /// The ends the view states.
    Manual,
}

/// The color range.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", default)]
#[non_exhaustive]
pub struct ViewRange {
    /// Automatic or manual. The two ends are read only when manual.
    pub mode: ViewMode,
    /// The low end. `null` under manual leaves it to the field.
    pub min: Option<f64>,
    /// The high end, likewise.
    pub max: Option<f64>,
}

/// The map target and how the field is laid on it.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", default)]
#[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct ViewProjection {
    /// The map target, as `RenderOptions.projection` names it.
    #[serde(default, deserialize_with = "crate::vocabulary::named_opt")]
    #[cfg_attr(feature = "schema", schemars(with = "Option<Projection>"))]
    pub target: Option<Projection>,
    /// The polar hemisphere, for the polar-stereographic target.
    #[serde(default, deserialize_with = "crate::vocabulary::named_opt")]
    #[cfg_attr(feature = "schema", schemars(with = "Option<ProjectionPreset>"))]
    pub preset: Option<ProjectionPreset>,
    /// The orthographic target's center latitude, in degrees.
    pub center_lat: Option<f64>,
    /// The center longitude in degrees: the orthographic target's center,
    /// and the central meridian of the polar and world targets.
    pub center_lon: Option<f64>,
    /// Nearest or bilinear.
    #[serde(default, deserialize_with = "crate::vocabulary::named_opt")]
    #[cfg_attr(
        feature = "schema",
        schemars(schema_with = "crate::vocabulary::resampling_or_null")
    )]
    pub resampling: Option<Resampling>,
    /// Which way up the rows are drawn.
    #[serde(default, deserialize_with = "crate::vocabulary::named_opt")]
    #[cfg_attr(feature = "schema", schemars(with = "Option<Orientation>"))]
    pub orientation: Option<Orientation>,
}

/// The window on the map, for the latitude and longitude targets.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", default)]
#[non_exhaustive]
pub struct ViewCamera {
    /// The grid's own extent, or the four edges below. A manual window
    /// names all four, or none for the grid's own extent; a reader refuses
    /// one with only some of them.
    pub mode: ViewMode,
    /// The south edge, in degrees.
    pub lat_min: Option<f64>,
    /// The north edge.
    pub lat_max: Option<f64>,
    /// The west edge. The window runs east from it, so an east edge below
    /// it names a window across the antimeridian (`179` to `-179.5`), as
    /// does either longitude past ±180 (`179` to `180.5`).
    pub lon_min: Option<f64>,
    /// The east edge.
    pub lon_max: Option<f64>,
}

/// What is drawn over the field.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", default)]
#[non_exhaustive]
pub struct ViewOverlays {
    /// The map layers by name: `coastlines`, `borders`, `lakes`, `rivers` and
    /// `graticule` in this build, named as the theme colors that draw them
    /// are. A host draws the ones it has and reports a name it does not.
    pub layers: BTreeMap<String, ViewLayer>,
    /// The graticule's spacing in degrees.
    pub graticule_spacing: Option<f64>,
    /// The field's isolines.
    pub contours: Option<ViewContours>,
    /// Arrows of a vector field over the field drawn, from the u and v
    /// components it names.
    pub arrows: Option<ViewArrows>,
}

/// One map layer.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", default)]
#[non_exhaustive]
pub struct ViewLayer {
    /// Whether it is drawn.
    pub on: bool,
    /// Its color as `#rrggbb`, when the user picked one. `null` follows the
    /// host's theme.
    pub color: Option<String>,
    /// Its line weight in CSS pixels.
    pub width: Option<f64>,
}

/// The field's isolines.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", default)]
#[non_exhaustive]
pub struct ViewContours {
    /// Whether they are drawn.
    pub on: bool,
    /// Their color as `#rrggbb`, when the user picked one.
    pub color: Option<String>,
    /// Their line weight in CSS pixels.
    pub width: Option<f64>,
    /// The spacing between levels. `null` picks the automatic levels.
    pub interval: Option<f64>,
    /// Whether the isolines are drawn without the colored field.
    pub only: bool,
}

/// Arrows of a vector field.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", default)]
#[non_exhaustive]
pub struct ViewArrows {
    /// Whether they are drawn.
    pub on: bool,
    /// The u component, named as [`ViewSpec::selection`] names a field: a
    /// message, or a variable (#1048). `null` is the field drawn, which is
    /// what a view written before u could be picked drew.
    ///
    /// Arrows are drawn at the slice the map draws, so a variable is held
    /// where the map is: its `y`, `x` and `indices` must equal those of
    /// [`selection`](ViewSpec::selection), which must be a variable too, even
    /// on a dimension the component does not have. A view that says anything
    /// else is refused, naming the key, rather than drawn at the map's slice.
    pub u: Option<ViewSelection>,
    /// The v component, named as [`ViewSpec::selection`] names a field, and
    /// held where the map is as [`u`](Self::u) is.
    pub v: Option<ViewSelection>,
    /// Whether the user picked the pair (#1048). A host keeps a picked pair
    /// when the view steps to another field on the same grid. A pair the
    /// host started on by itself, the u/v pair it found on the grid, steps
    /// with the field drawn instead, so the arrows stay at its level.
    pub picked: bool,
    /// The spacing between arrows, in CSS pixels.
    pub spacing: Option<f64>,
    /// Their color as `#rrggbb`, when the user picked one.
    pub color: Option<String>,
    /// Their line weight in CSS pixels.
    pub width: Option<f64>,
}

/// A combination of the field drawn (A) with a second field (B).
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", default)]
#[non_exhaustive]
pub struct ViewCompare {
    /// The operation, as `fieldglass::combine_ops()` names it (`a_minus_b`).
    /// `null` draws A alone.
    pub op: Option<String>,
    /// Field B, named as [`ViewSpec::selection`] names a field.
    pub field_b: Option<ViewSelection>,
}

/// The axis animated and how it plays.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", default)]
#[non_exhaustive]
pub struct ViewAnimation {
    /// The dimension stepped through, by name. `null` is the host's choice.
    pub dim: Option<String>,
    /// Steps a second.
    pub speed: Option<f64>,
    /// Whether it starts again from the first step after the last.
    #[serde(rename = "loop")]
    #[cfg_attr(feature = "schema", schemars(rename = "loop"))]
    pub looped: bool,
}

/// The plots beside the map.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", default)]
#[non_exhaustive]
pub struct ViewPlots {
    /// The zonal average.
    pub zonal: bool,
    /// The line through the point probed.
    pub line: bool,
    /// The dimension the line runs along, by name.
    pub line_axis: Option<String>,
}

impl Default for ViewSpec {
    /// A view of [`VIEW_VERSION`] that names no writer, source or field, every
    /// group left to the host: one [`ViewSpec::check`] passes.
    fn default() -> Self {
        Self {
            version: VIEW_VERSION,
            fieldglass: None,
            source: None,
            selection: None,
            colormap: None,
            scale_mode: None,
            range: None,
            projection: None,
            camera: None,
            overlays: None,
            compare: None,
            animation: None,
            plots: None,
        }
    }
}

impl ViewSpec {
    /// A view of `selection` in `source`, of this version, naming this
    /// build's version as its writer, with every other group left to the
    /// host's defaults.
    #[must_use]
    pub fn new(source: ViewSource, selection: ViewSelection) -> Self {
        Self {
            version: VIEW_VERSION,
            fieldglass: Some(env!("CARGO_PKG_VERSION").to_string()),
            source: Some(source),
            selection: Some(selection),
            ..Self::default()
        }
    }

    /// Whether this view holds only values a reader takes: the version this
    /// build writes, a source URI that is not blank, a message identity that
    /// names its parameter, level and time with each field of the type its
    /// fingerprint gives it, a variable's map on two different named
    /// dimensions, finite numbers, latitudes from -90 to 90, a manual range
    /// whose low end is below its high end, a manual window with all four
    /// edges or none, its south edge below its north edge, and its east edge
    /// above its west edge or below it by less than a turn (a window across
    /// the date line, as `RenderOptions` reads it), positive widths,
    /// spacings, intervals and speeds, `#rrggbb` colors, and a combination
    /// `combine_ops()` names.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidView`] naming the first value refused.
    pub fn check(&self) -> Result<(), Error> {
        if self.version != VIEW_VERSION {
            return Err(Error::invalid_view(format!(
                "the view states version {}; this build reads and writes version {VIEW_VERSION}",
                self.version
            )));
        }
        if let Some(source) = &self.source
            && source.uri().trim().is_empty()
        {
            return Err(Error::invalid_view(if source.uri().is_empty() {
                "source.uri is empty"
            } else {
                "source.uri holds only white space"
            }));
        }
        if let Some(selection) = &self.selection {
            check_selection("selection", selection)?;
        }
        if let Some(range) = &self.range {
            finite("range.min", range.min)?;
            finite("range.max", range.max)?;
            if range.mode == ViewMode::Manual {
                in_order("range.min", range.min, "range.max", range.max)?;
            }
        }
        if let Some(p) = &self.projection {
            latitude("projection.centerLat", p.center_lat)?;
            finite("projection.centerLon", p.center_lon)?;
        }
        if let Some(c) = &self.camera {
            latitude("camera.latMin", c.lat_min)?;
            latitude("camera.latMax", c.lat_max)?;
            finite("camera.lonMin", c.lon_min)?;
            finite("camera.lonMax", c.lon_max)?;
            if c.mode == ViewMode::Manual {
                all_four_or_none(c)?;
                in_order("camera.latMin", c.lat_min, "camera.latMax", c.lat_max)?;
                eastward("camera.lonMin", c.lon_min, "camera.lonMax", c.lon_max)?;
            }
        }
        if let Some(o) = &self.overlays {
            for (name, layer) in &o.layers {
                color(&format!("overlays.layers.{name}.color"), &layer.color)?;
                positive(&format!("overlays.layers.{name}.width"), layer.width)?;
            }
            positive("overlays.graticuleSpacing", o.graticule_spacing)?;
            if let Some(c) = &o.contours {
                color("overlays.contours.color", &c.color)?;
                positive("overlays.contours.width", c.width)?;
                positive("overlays.contours.interval", c.interval)?;
            }
            if let Some(v) = &o.arrows {
                for (key, field) in [("overlays.arrows.u", &v.u), ("overlays.arrows.v", &v.v)] {
                    if let Some(field) = field {
                        check_selection(key, field)?;
                        held_where_the_map_is(key, field, self.selection.as_ref())?;
                    }
                }
                positive("overlays.arrows.spacing", v.spacing)?;
                color("overlays.arrows.color", &v.color)?;
                positive("overlays.arrows.width", v.width)?;
            }
        }
        if let Some(c) = &self.compare {
            if let Some(op) = &c.op {
                op.parse::<fieldglass_core::combine::CombineOp>()
                    .map_err(|e| Error::invalid_view(format!("compare.op: {e}")))?;
            }
            if let Some(field) = &c.field_b {
                check_selection("compare.fieldB", field)?;
            }
        }
        if let Some(a) = &self.animation {
            positive("animation.speed", a.speed)?;
        }
        Ok(())
    }

    /// The refusal [`check`](Self::check) gives a name no list of this build
    /// holds that serde does not already refuse: a compare op, or a message
    /// identity's edition. `None` when every such name is known.
    fn unknown_name(&self) -> Option<Error> {
        if let Some(op) = self.compare.as_ref().and_then(|c| c.op.as_ref())
            && let Err(e) = op.parse::<fieldglass_core::combine::CombineOp>()
        {
            return Some(Error::invalid_view(format!("compare.op: {e}")));
        }
        let selections = [
            ("selection", self.selection.as_ref()),
            (
                "overlays.arrows.u",
                self.overlays
                    .as_ref()
                    .and_then(|o| o.arrows.as_ref())
                    .and_then(|v| v.u.as_ref()),
            ),
            (
                "overlays.arrows.v",
                self.overlays
                    .as_ref()
                    .and_then(|o| o.arrows.as_ref())
                    .and_then(|v| v.v.as_ref()),
            ),
            (
                "compare.fieldB",
                self.compare.as_ref().and_then(|c| c.field_b.as_ref()),
            ),
        ];
        selections.into_iter().find_map(|(key, selection)| {
            let selection = selection?;
            let ViewSelection::Message { identity, .. } = selection else {
                return None;
            };
            let edition = identity.fields.get("edition").and_then(Value::as_str)?;
            if IDENTITY_KEYS.iter().any(|(e, _)| *e == edition) {
                return None;
            }
            check_selection(key, selection).err()
        })
    }
}

/// The refusal for `key` holding `what`.
fn refused(key: &str, what: impl std::fmt::Display) -> Error {
    Error::invalid_view(format!("{key} {what}"))
}

fn finite(key: &str, v: Option<f64>) -> Result<(), Error> {
    match v {
        Some(x) if !x.is_finite() => Err(refused(key, format_args!("is {x}, not a number"))),
        _ => Ok(()),
    }
}

/// Refuses a latitude that is not a number or is past a pole, in the words
/// the renderer refuses the same value in (#2810).
fn latitude(key: &str, v: Option<f64>) -> Result<(), Error> {
    match v.and_then(crate::latitude::refused_latitude) {
        Some(why) => Err(refused(key, why)),
        None => Ok(()),
    }
}

/// Refuses a low end `lo` that is not below its high end `hi`, as the
/// renderer does: a range or a window of no extent draws nothing. An end
/// left `null` is in order with anything.
fn in_order(lo_key: &str, lo: Option<f64>, hi_key: &str, hi: Option<f64>) -> Result<(), Error> {
    match (lo, hi) {
        (Some(lo), Some(hi)) if lo > hi => Err(refused(
            lo_key,
            format_args!("is {lo}, above {hi_key} ({hi})"),
        )),
        (Some(lo), Some(hi)) if lo >= hi => Err(refused(
            lo_key,
            format_args!(
                "is {lo}, the same as {hi_key}: a manual window or range needs two different ends"
            ),
        )),
        _ => Ok(()),
    }
}

/// Refuses a manual window with one to three of its four edges `null`,
/// naming the ones left out, as `RenderOptions` refuses the same box (#2766,
/// #2791). No edge at all is the grid's own window there, and is taken here.
fn all_four_or_none(c: &ViewCamera) -> Result<(), Error> {
    let edges = [
        ("camera.latMin", c.lat_min),
        ("camera.latMax", c.lat_max),
        ("camera.lonMin", c.lon_min),
        ("camera.lonMax", c.lon_max),
    ];
    let missing: Vec<&str> = edges
        .iter()
        .filter(|(_, edge)| edge.is_none())
        .map(|(key, _)| *key)
        .collect();
    let Some((last, rest)) = missing.split_last() else {
        return Ok(());
    };
    if missing.len() == edges.len() {
        return Ok(());
    }
    let named = if rest.is_empty() {
        format!("{last} is")
    } else {
        format!("{} and {last} are", rest.join(", "))
    };
    Err(Error::invalid_view(format!(
        "{named} missing: a manual window needs all four edges, or none for the grid's own window"
    )))
}

/// Refuses a west edge `lo` and an east edge `hi` that enclose no longitude,
/// as `RenderOptions` does (#2695). Longitude runs east from the west edge,
/// so an east edge below the west one names a window across the date line,
/// `179` to `-179.5` being `179` to `180.5`, and is taken. Refused are two
/// equal edges, and an east edge a whole turn or more below the west one,
/// which is still not east of it after the turn. An edge left `null` is in
/// order with anything.
fn eastward(lo_key: &str, lo: Option<f64>, hi_key: &str, hi: Option<f64>) -> Result<(), Error> {
    let (Some(lo), Some(hi)) = (lo, hi) else {
        return Ok(());
    };
    if lo == hi {
        return Err(refused(
            lo_key,
            format_args!(
                "is {lo}, the same as {hi_key}: a manual window needs two different longitudes"
            ),
        ));
    }
    if hi < lo && hi + 360.0 <= lo {
        return Err(refused(
            hi_key,
            format_args!(
                "is {hi}, a whole turn or more west of {lo_key} ({lo}): a window runs east \
                 from its west edge, so its east edge must lie less than a turn west of it"
            ),
        ));
    }
    Ok(())
}

fn positive(key: &str, v: Option<f64>) -> Result<(), Error> {
    finite(key, v)?;
    match v {
        Some(x) if x <= 0.0 => Err(refused(key, format_args!("is {x}; it must be above 0"))),
        _ => Ok(()),
    }
}

fn color(key: &str, v: &Option<String>) -> Result<(), Error> {
    match v {
        Some(c)
            if !(c.len() == 7
                && c.starts_with('#')
                && c[1..].bytes().all(|b| b.is_ascii_hexdigit())) =>
        {
            Err(refused(
                key,
                format_args!(
                    "is {}, not a color written #rrggbb",
                    fieldglass_core::quoted(c)
                ),
            ))
        }
        _ => Ok(()),
    }
}

/// Refuses an arrow component `field`, under `key`, that is a variable held
/// anywhere but where the map's `selection` is (#1048): arrows are drawn at
/// the map's slice, so any other would be drawn there all the same.
fn held_where_the_map_is(
    key: &str,
    field: &ViewSelection,
    selection: Option<&ViewSelection>,
) -> Result<(), Error> {
    let ViewSelection::Variable { y, x, indices, .. } = field else {
        return Ok(());
    };
    let Some(ViewSelection::Variable {
        y: map_y,
        x: map_x,
        indices: map_indices,
        ..
    }) = selection
    else {
        return Err(refused(
            key,
            "is a variable, and only a variable's slice can hold one: selection is not a variable",
        ));
    };
    let differs = |what: &str| {
        refused(
            &format!("{key}.{what}"),
            format_args!(
                "differs from selection.{what}: arrows are drawn at the slice the map draws"
            ),
        )
    };
    if y != map_y {
        return Err(differs("y"));
    }
    if x != map_x {
        return Err(differs("x"));
    }
    if indices != map_indices {
        return Err(differs("indices"));
    }
    Ok(())
}

/// Whether `selection` names a field a reader can find.
fn check_selection(key: &str, selection: &ViewSelection) -> Result<(), Error> {
    match selection {
        ViewSelection::Message { identity, .. } => check_identity(key, identity),
        ViewSelection::Variable { variable, y, x, .. } => {
            if variable.is_empty() {
                return Err(refused(key, "names a variable with no name"));
            }
            for (axis, name) in [("y", y), ("x", x)] {
                if name.is_empty() {
                    return Err(refused(
                        &format!("{key}.{axis}"),
                        "is empty: the map is laid on two named dimensions",
                    ));
                }
            }
            if y == x {
                return Err(refused(
                    key,
                    format_args!(
                        "lays the map on {} twice; its rows and columns need two dimensions",
                        fieldglass_core::quoted(y)
                    ),
                ));
            }
            Ok(())
        }
    }
}

/// Whether `identity`, of the message `key` names, says which message it
/// is ([`says_which_message`]), with every field of the type the
/// fingerprint gives it.
fn check_identity(key: &str, identity: &MessageIdentity) -> Result<(), Error> {
    let identity = &identity.fields;
    let edition = says_which_message(key, identity)?;
    // Every edition `IDENTITY_KEYS` names is one a fingerprint has, which
    // the test `identity_keys_are_fingerprint_keys` holds.
    let Some(template) = fingerprint_template(edition) else {
        return Ok(());
    };
    for (k, v) in identity {
        if k == "edition" || !template.contains_key(k) {
            continue;
        }
        if let Some((path, held, why)) = misfit(&template, k, "", &format!("{key}.identity.{k}"), v)
        {
            return Err(refused(
                &path,
                format_args!(
                    "holds {}, where a {edition} message has {}",
                    described(&held),
                    wanted(&why)
                ),
            ));
        }
    }
    Ok(())
}

/// The edition of `identity`, of the message `key` names, when it says
/// which message it is: an edition [`IDENTITY_KEYS`] covers, and every key
/// it names for that edition, none `null` but the unparsed template's.
fn says_which_message<'a>(key: &str, identity: &'a Map<String, Value>) -> Result<&'a str, Error> {
    let Some(edition) = identity.get("edition").and_then(Value::as_str) else {
        return Err(refused(
            key,
            "names a message whose identity states no edition",
        ));
    };
    let Some((_, keys)) = IDENTITY_KEYS.iter().find(|(e, _)| *e == edition) else {
        return Err(refused(
            key,
            format_args!(
                "names a message of edition {}, which no list of identity keys covers",
                fieldglass_core::quoted(edition)
            ),
        ));
    };
    let missing: Vec<&str> = keys
        .iter()
        .copied()
        .filter(|k| !identity.contains_key(*k))
        .collect();
    if !missing.is_empty() {
        return Err(refused(
            key,
            format_args!(
                "names a message whose identity leaves out {}: a shared view has to say \
                 which parameter, level and time it is",
                missing.join(", ")
            ),
        ));
    }
    let null: Vec<&str> = keys
        .iter()
        .copied()
        .filter(|k| identity.get(*k).is_some_and(Value::is_null))
        .collect();
    if !(null.is_empty() || unparsed_template(edition, keys, &null, identity)) {
        return Err(refused(
            key,
            format_args!(
                "names a message whose identity states {} as null: a shared view has to say \
                 which parameter, level and time it is",
                null.join(", ")
            ),
        ));
    }
    let partial = match nested_left_out(identity) {
        Ok(partial) => partial,
        Err((path, held, wants)) => {
            return Err(refused(
                &format!("{key}.identity.{path}"),
                format_args!(
                    "holds {}, where a {edition} message has {wants}",
                    described(held)
                ),
            ));
        }
    };
    if !partial.is_empty() {
        return Err(refused(
            key,
            format_args!(
                "names a message whose identity leaves out {}: a shared view has to say \
                 which parameter, level and time it is",
                partial.join(", ")
            ),
        ));
    }
    Ok(edition)
}

/// The keys of a surface (`SurfaceCodes`), which a surface an identity
/// states must state, `null` where the message has none.
const SURFACE_KEYS: &[&str] = &["surfaceType", "scaleFactor", "scaledValue"];

/// The keys of a statistical step (`StatisticalStep`) a step an identity
/// states must state: all but the increment keys, which 0.6.2 added, so a
/// step saved before then leaves them out.
const STEP_KEYS: &[&str] = &["process", "lengthUnit", "length"];

/// The keys an object within `identity` leaves out and must state, by
/// their paths: [`SURFACE_KEYS`] of each surface, and [`STEP_KEYS`] of each
/// statistical step. A surface is an object or `null` and a step an object,
/// written by its keys: serde would read either from a list of its values
/// in order, which a view does not write, so the first that is not is the
/// error, with its path, the value and what the field holds.
fn nested_left_out(
    identity: &Map<String, Value>,
) -> Result<Vec<String>, (String, &Value, &'static str)> {
    let mut out = Vec::new();
    let mut need = |path: String, value: &Value, keys: &[&str]| match value {
        Value::Object(o) => {
            out.extend(
                keys.iter()
                    .filter(|k| !o.contains_key(**k))
                    .map(|k| format!("{path}.{k}")),
            );
            Ok(())
        }
        _ => Err(path),
    };
    for field in ["firstSurface", "secondSurface"] {
        match identity.get(field) {
            None | Some(Value::Null) => {}
            Some(surface) => need(field.to_string(), surface, SURFACE_KEYS)
                .map_err(|path| (path, surface, "an object or null"))?,
        }
    }
    if let Some(Value::Array(steps)) = identity.get("statistics") {
        for (i, step) in steps.iter().enumerate() {
            need(format!("statistics[{i}]"), step, STEP_KEYS)
                .map_err(|path| (path, step, "an object"))?;
        }
    }
    Ok(out)
}

/// Whether `null`, the required keys an identity states as `null`, are those
/// of a GRIB2 message of a product template the reader does not parse: every
/// required key but `discipline` and `referenceTime`, with the template's
/// octets in `productOctets`, which then say the parameter, level and time.
fn unparsed_template(
    edition: &str,
    keys: &[&str],
    null: &[&str],
    identity: &Map<String, Value>,
) -> bool {
    edition == "grib2"
        && keys
            .iter()
            .all(|k| matches!(*k, "discipline" | "referenceTime") != null.contains(k))
        && identity
            .get("productOctets")
            .and_then(Value::as_str)
            .is_some_and(|octets| !octets.is_empty())
}

/// Read `text`, a view document, as a view of this version.
///
/// The version is read first, so a view a newer Fieldglass wrote is refused
/// as newer, with its version, rather than for a key this build reads
/// another way. A key this build does not know is ignored. Then the view is
/// held to [`ViewSpec::check`].
///
/// # Errors
///
/// [`Error::InvalidView`]: not JSON, not an object, no version or one that is
/// not a whole number, version 1 (the VS Code extension's own record), a
/// newer version (with [`newer_version`](Error::InvalidView::newer_version)
/// set), a value of the wrong type, a name no list holds, or a value
/// [`ViewSpec::check`] refuses. A refusal for a name, kind or variant this
/// build does not know names the writer in
/// [`newer_writer`](Error::InvalidView::newer_writer) when the view's
/// `fieldglass` is a version newer than this build; a value out of range
/// does not, since it is wrong whoever wrote it.
pub fn read_view(text: &str) -> Result<ViewSpec, Error> {
    let value: Value = serde_json::from_str(text)
        .map_err(|e| Error::invalid_view(format!("the view is not JSON: {e}")))?;
    let Some(object) = value.as_object() else {
        return Err(Error::invalid_view(
            "the view is not a JSON object".to_string(),
        ));
    };
    let Some(version) = object.get("version") else {
        return Err(Error::invalid_view("the view states no version"));
    };
    let version = match version.as_u64().map(u32::try_from) {
        Some(Ok(v)) if v >= 1 => v,
        _ => {
            return Err(Error::invalid_view(format!(
                "the view's version {version} is not a version"
            )));
        }
    };
    if version > VIEW_VERSION {
        return Err(Error::newer_view(version, VIEW_VERSION));
    }
    if version < VIEW_VERSION {
        return Err(Error::invalid_view(format!(
            "version {version} is the VS Code extension's own record of a panel, which only \
             the extension reads; open it there and save the view again"
        )));
    }
    // A name, kind or variant this build does not know is what a newer
    // writer can cause, so only that refusal names a newer writer. A value
    // out of range is wrong whoever wrote it.
    let writer = newer_writer(object);
    let hint = |e: Error| match (e, writer.clone()) {
        (Error::InvalidView { detail, .. }, Some(writer)) => Error::InvalidView {
            detail: format!(
                "{detail}; it was written by Fieldglass {writer}, newer than this build ({}), \
                 which may know what this one does not: update Fieldglass to read it",
                env!("CARGO_PKG_VERSION")
            ),
            newer_version: None,
            newer_writer: Some(writer),
        },
        (e, _) => e,
    };
    let view: ViewSpec = serde_json::from_value(value).map_err(|e| {
        // serde's own refusal of a variant (`unknown variant ...`), or a
        // vocabulary's `UnknownName` (`unknown scale mode ...`). Neither type
        // nor value errors start so: `invalid type`, `invalid value`,
        // `missing field`. Unknown fields are ignored, never refused.
        let text = e.to_string();
        let unknown = text.starts_with("unknown ");
        let e = Error::invalid_view(e.to_string());
        if unknown { hint(e) } else { e }
    })?;
    if let Some(e) = view.unknown_name() {
        return Err(hint(e));
    }
    view.check()?;
    Ok(view)
}

/// The `fieldglass` version `object` says wrote it, when that is newer than
/// this build's. `None` when it names none, or one that is not
/// `MAJOR.MINOR.PATCH` (a pre-release suffix is set aside), or one this
/// build's is as new as.
fn newer_writer(object: &serde_json::Map<String, Value>) -> Option<String> {
    let writer = object.get("fieldglass")?.as_str()?;
    let theirs = release_of(writer)?;
    let ours = release_of(env!("CARGO_PKG_VERSION"))?;
    (theirs > ours).then(|| writer.to_string())
}

/// `MAJOR.MINOR.PATCH` of a version, with any pre-release or build suffix
/// set aside.
fn release_of(version: &str) -> Option<(u64, u64, u64)> {
    let core = version.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| {
        (!p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
            .then(|| p.parse::<u64>().ok())
            .flatten()
    });
    let release = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(release)
}

/// `view` as the document [`read_view`] reads: pretty-printed JSON with a
/// final newline. Every key is written, a group left out as `null`.
///
/// # Errors
///
/// [`Error::InvalidView`] when [`ViewSpec::check`] refuses it, so a document
/// this writes is always one [`read_view`] reads.
pub fn write_view(view: &ViewSpec) -> Result<String, Error> {
    view.check()?;
    let mut text = serde_json::to_string_pretty(view)
        .map_err(|e| Error::invalid_view(format!("the view could not be written: {e}")))?;
    text.push('\n');
    Ok(text)
}

// ---------------------------------------------------------------------------
// A view inside a PNG
// ---------------------------------------------------------------------------

/// The eight bytes every PNG starts with (ISO/IEC 15948 §5.2).
const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// The longest chunk the PNG specification allows: 2³¹ − 1 bytes (§5.3).
const MAX_CHUNK: u32 = 0x7FFF_FFFF;

/// One chunk of a PNG, as it lies in the bytes.
struct Chunk<'a> {
    kind: [u8; 4],
    data: &'a [u8],
    /// The whole chunk: length, type, data and CRC.
    whole: &'a [u8],
    /// Whether its CRC is the CRC of its type and data.
    crc_ok: bool,
}

/// The chunks of `png` up to and including `IEND`, and the bytes after it.
fn chunks(png: &[u8]) -> Result<(Vec<Chunk<'_>>, &[u8]), Error> {
    if png.len() < PNG_SIGNATURE.len() || png[..8] != PNG_SIGNATURE {
        return Err(Error::UnsupportedFormat {
            detail: "the bytes are not a PNG: they do not start with its signature".to_string(),
        });
    }
    let mut out = Vec::new();
    let mut at = PNG_SIGNATURE.len();
    loop {
        let Some(head) = png.get(at..at + 8) else {
            return Err(Error::decode(format!(
                "the PNG ends at byte {} inside a chunk's length and type, before IEND",
                png.len()
            )));
        };
        let length = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
        if length > MAX_CHUNK {
            return Err(Error::decode(format!(
                "the PNG chunk at byte {at} states {}, more than a chunk may hold",
                counted(length, "byte")
            )));
        }
        let end = (at + 12)
            .checked_add(length as usize)
            .filter(|&e| e <= png.len())
            .ok_or_else(|| {
                Error::decode(format!(
                    "the PNG chunk at byte {at} states {} and the file ends first",
                    counted(length, "byte")
                ))
            })?;
        let kind = [head[4], head[5], head[6], head[7]];
        let data = &png[at + 8..end - 4];
        let stated = u32::from_be_bytes([png[end - 4], png[end - 3], png[end - 2], png[end - 1]]);
        let crc_ok = crc32(&[&kind, data]) == stated;
        if out.is_empty() && &kind != b"IHDR" {
            return Err(Error::decode(
                "the PNG's first chunk is not IHDR".to_string(),
            ));
        }
        out.push(Chunk {
            kind,
            data,
            whole: &png[at..end],
            crc_ok,
        });
        at = end;
        if &kind == b"IEND" {
            return Ok((out, &png[at..]));
        }
    }
}

/// Where the keyword of `chunk` ends when it is an `iTXt` chunk of
/// [`VIEW_PNG_KEYWORD`], `None` for any other chunk. Nothing past the keyword
/// is checked.
fn view_keyword_end(chunk: &Chunk<'_>) -> Option<usize> {
    if &chunk.kind != b"iTXt" {
        return None;
    }
    let nul = chunk.data.iter().position(|&b| b == 0)?;
    (&chunk.data[..nul] == VIEW_PNG_KEYWORD.as_bytes()).then_some(nul)
}

/// The text of `chunk` when it is an `iTXt` chunk of [`VIEW_PNG_KEYWORD`],
/// `None` for any other chunk.
fn view_text<'a>(chunk: &Chunk<'a>) -> Result<Option<&'a [u8]>, Error> {
    let Some(nul) = view_keyword_end(chunk) else {
        return Ok(None);
    };
    let data = chunk.data;
    if !chunk.crc_ok {
        return Err(Error::decode(
            "the PNG's view chunk fails its CRC: the file is damaged".to_string(),
        ));
    }
    // Keyword, NUL, compression flag, compression method, language tag, NUL,
    // translated keyword, NUL, text (§11.3.4.5).
    let rest = &data[nul + 1..];
    let [flag, _method, tail @ ..] = rest else {
        return Err(Error::decode(
            "the PNG's view chunk ends before its compression flag".to_string(),
        ));
    };
    // The method is not read for uncompressed text: "decoders shall ignore
    // it" (§11.3.4.5).
    if *flag > 1 {
        return Err(Error::decode(format!(
            "the PNG's view chunk states compression flag {flag}, which is neither 0 nor 1"
        )));
    }
    if *flag != 0 {
        return Err(Error::unsupported(
            "the PNG's view chunk is compressed; Fieldglass writes and reads it uncompressed"
                .to_string(),
        ));
    }
    let mut fields = tail.splitn(3, |&b| b == 0);
    let (Some(_language), Some(_translated), Some(text)) =
        (fields.next(), fields.next(), fields.next())
    else {
        return Err(Error::decode(
            "the PNG's view chunk ends before its text".to_string(),
        ));
    };
    Ok(Some(text))
}

/// `png` with `view` in an `iTXt` chunk of [`VIEW_PNG_KEYWORD`], placed just
/// before `IEND`.
///
/// A view chunk `png` already holds, damaged or not, is replaced rather than
/// kept beside the new one, so a PNG exported again names one view. Every other chunk, and
/// any bytes after `IEND`, are kept as they are. The text is the view as
/// compact JSON, uncompressed, with no language tag.
///
/// # Errors
///
/// [`Error::UnsupportedFormat`] when `png` is not a PNG, [`Error::Decode`]
/// when its chunks run past its end or do not start with `IHDR`, and
/// [`Error::InvalidView`] when [`ViewSpec::check`] refuses `view`.
pub fn png_with_view(png: &[u8], view: &ViewSpec) -> Result<Vec<u8>, Error> {
    view.check()?;
    let text = serde_json::to_string(view)
        .map_err(|e| Error::invalid_view(format!("the view could not be written: {e}")))?;
    let (chunks, trailing) = chunks(png)?;
    let mut data = Vec::with_capacity(VIEW_PNG_KEYWORD.len() + 5 + text.len());
    data.extend_from_slice(VIEW_PNG_KEYWORD.as_bytes());
    // NUL, compression flag 0, method 0, empty language tag, empty
    // translated keyword.
    data.extend_from_slice(&[0, 0, 0, 0, 0]);
    data.extend_from_slice(text.as_bytes());
    let length = u32::try_from(data.len())
        .ok()
        .filter(|&l| l <= MAX_CHUNK)
        .ok_or_else(|| Error::invalid_view("the view is too long for one PNG chunk"))?;

    let mut out = Vec::with_capacity(png.len() + data.len() + 12);
    out.extend_from_slice(&PNG_SIGNATURE);
    for chunk in &chunks {
        // Whatever state it is in: a damaged or compressed view is replaced
        // as a sound one is.
        if view_keyword_end(chunk).is_some() {
            continue;
        }
        if &chunk.kind == b"IEND" {
            out.extend_from_slice(&length.to_be_bytes());
            out.extend_from_slice(b"iTXt");
            out.extend_from_slice(&data);
            out.extend_from_slice(&crc32(&[b"iTXt", &data]).to_be_bytes());
        }
        out.extend_from_slice(chunk.whole);
    }
    out.extend_from_slice(trailing);
    Ok(out)
}

/// The view `png` carries in an `iTXt` chunk of [`VIEW_PNG_KEYWORD`], read
/// as [`read_view`] reads a document, or `None` when it carries none.
///
/// # Errors
///
/// [`Error::UnsupportedFormat`] when `png` is not a PNG; [`Error::Decode`]
/// when its chunks run past its end or the view chunk fails its CRC;
/// [`Error::Unsupported`] for a compressed view chunk; and
/// [`Error::InvalidView`] for a view chunk whose text is not UTF-8, for two
/// view chunks, and for a view [`read_view`] refuses.
pub fn view_in_png(png: &[u8]) -> Result<Option<ViewSpec>, Error> {
    let (chunks, _) = chunks(png)?;
    let mut found: Option<&[u8]> = None;
    for chunk in &chunks {
        if let Some(text) = view_text(chunk)? {
            if found.is_some() {
                return Err(Error::invalid_view(
                    "the PNG carries two view chunks, and nothing says which is its view",
                ));
            }
            found = Some(text);
        }
    }
    let Some(text) = found else {
        return Ok(None);
    };
    let text = std::str::from_utf8(text)
        .map_err(|e| Error::invalid_view(format!("the PNG's view chunk is not UTF-8: {e}")))?;
    read_view(text).map(Some)
}

/// The CRC-32 of the PNG specification (ISO 3309, polynomial 0xEDB88320,
/// §5.5) over `parts` in order.
fn crc32(parts: &[&[u8]]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0u32; 256];
        let mut n = 0;
        while n < 256 {
            let mut c = n as u32;
            let mut k = 0;
            while k < 8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
                k += 1;
            }
            table[n] = c;
            n += 1;
        }
        table
    };
    let mut c = 0xFFFF_FFFFu32;
    for part in parts {
        for &b in *part {
            c = TABLE[((c ^ u32::from(b)) & 0xFF) as usize] ^ (c >> 8);
        }
    }
    c ^ 0xFFFF_FFFF
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_one_byte_chunk_cut_short_is_named_in_the_singular() {
        let mut png = PNG_SIGNATURE.to_vec();
        png.extend_from_slice(b"\0\0\0\x01IHDR");
        let error = chunks(&png).err().expect("cut short");
        assert_eq!(
            error.message(),
            "the PNG chunk at byte 8 states 1 byte and the file ends first"
        );
    }

    #[test]
    fn the_crc_is_the_png_crc() {
        // The IEND chunk's CRC, which every PNG ends with.
        assert_eq!(crc32(&[b"IEND"]), 0xAE42_6082);
        // The standard check value of CRC-32/ISO-HDLC.
        assert_eq!(crc32(&[b"123456789"]), 0xCBF4_3926);
        assert_eq!(crc32(&[b"1234", b"56789"]), 0xCBF4_3926);
    }

    /// A field is read as it is stated, nothing filled in: one that leaves
    /// out a key its type requires is not read, and only a step's increment
    /// keys may be left out (#2153).
    #[test]
    fn a_field_is_read_with_nothing_filled_in() {
        let template = fingerprint_template("grib2").unwrap();
        let surface = serde_json::json!({"surfaceType": 100, "scaleFactor": 0, "scaledValue": 200});
        assert_eq!(
            canonical(&template, "firstSurface", &surface),
            Some(surface)
        );
        assert_eq!(
            canonical(
                &template,
                "firstSurface",
                &serde_json::json!({"scaleFactor": 0, "scaledValue": 200})
            ),
            None
        );
        let before = serde_json::json!([{"process": 1, "lengthUnit": 1, "length": 6}]);
        assert_eq!(canonical(&template, "statistics", &before), Some(before));
        assert_eq!(
            canonical(
                &template,
                "statistics",
                &serde_json::json!([{"lengthUnit": 1, "length": 6}])
            ),
            None
        );
    }

    /// A surface's keys are all required, and a step's are all but the
    /// increment keys: a key `SurfaceCodes` or `StatisticalStep` gains must
    /// be placed in one list or the other's exception on purpose (#2153).
    #[test]
    fn the_nested_keys_required_are_the_fingerprints() {
        let template = fingerprint_template("grib2").unwrap();
        let keys = |v: &Value| -> Vec<String> {
            let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
            k.sort_unstable();
            k
        };
        let mut surface: Vec<String> = SURFACE_KEYS.iter().map(|k| (*k).to_string()).collect();
        surface.sort_unstable();
        assert_eq!(keys(&template["firstSurface"]), surface);
        assert_eq!(keys(&template["secondSurface"]), surface);
        let mut step: Vec<String> = STEP_KEYS
            .iter()
            .chain(&["incrementType", "incrementUnit", "increment"])
            .map(|k| (*k).to_string())
            .collect();
        step.sort_unstable();
        assert_eq!(keys(&template["statistics"][0]), step);
    }
}
