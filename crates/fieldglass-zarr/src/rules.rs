//! The rules of Zarr this reader repairs or reads past, each declared once,
//! and the findings it keeps for them (ADR-0022, #2338).
//!
//! Every repair the metadata walk makes is pushed here, where it makes it, as
//! a [`Finding`] naming its rule: a document that states no version read as
//! the edition its file name fixes, a key with a leading `/` or an empty segment,
//! attributes that are not an object, and the rest of [`RULES`]. A store
//! whose documents break none of them keeps nothing.
//!
//! The rules cite the Zarr storage specification, version 2, and the Zarr
//! core specification, version 3.0. `.zmetadata` is no specification's:
//! zarr-python 2 writes it, so its rule cites zarr-python's documentation.

use fieldglass_core::{FINDINGS_PER_RULE, FieldglassErrorLocation, Finding, Reference, Rule};
use fieldglass_core::{ReaderAction, quoted};
use serde_json::Value;

/// The edition of the Zarr storage specification the v2 rules cite.
const V2: &str = "Zarr storage specification version 2";
/// The edition of the Zarr core specification the v3 rules cite.
const V3: &str = "Zarr core specification version 3.0";

const V2_ARRAY_METADATA: Reference = Reference::new(
    "Zarr v2, Arrays, Metadata: the keys a .zarray must hold, zarr_format among them",
    V2,
    "https://zarr-specs.readthedocs.io/en/latest/v2/v2.0.html#spec-v2-array-metadata",
);
const V2_GROUPS: Reference = Reference::new(
    "Zarr v2, Hierarchies, Groups: a .zgroup holds zarr_format",
    V2,
    "https://zarr-specs.readthedocs.io/en/latest/v2/v2.0.html#spec-v2-hierarchy-groups",
);
const V2_PATHS: Reference = Reference::new(
    "Zarr v2, Hierarchies, Logical storage paths: a path is normalized, with no leading /",
    V2,
    "https://zarr-specs.readthedocs.io/en/latest/v2/v2.0.html#spec-v2-hierarchy-paths",
);
const V2_ATTRIBUTES: Reference = Reference::new(
    "Zarr v2, Attributes: a .zattrs is a JSON object",
    V2,
    "https://zarr-specs.readthedocs.io/en/latest/v2/v2.0.html#spec-v2-attrs",
);
const V3_ZARR_FORMAT: Reference = Reference::new(
    "Zarr v3 core, Array metadata, zarr_format (mandatory, must be 3)",
    V3,
    "https://zarr-specs.readthedocs.io/en/latest/v3/core/index.html#array-metadata-zarr-format",
);
const V3_NODE_TYPE: Reference = Reference::new(
    "Zarr v3 core, Array metadata, node_type (mandatory, must be array)",
    V3,
    "https://zarr-specs.readthedocs.io/en/latest/v3/core/index.html#array-metadata-node-type",
);
const V3_GROUP: Reference = Reference::new(
    "Zarr v3 core, Group metadata: zarr_format 3 and node_type group are mandatory, and \
     attributes must be an object",
    V3,
    "https://zarr-specs.readthedocs.io/en/latest/v3/core/index.html#group-metadata",
);
const V3_ATTRIBUTES: Reference = Reference::new(
    "Zarr v3 core, Array metadata, attributes: the value must be an object",
    V3,
    "https://zarr-specs.readthedocs.io/en/latest/v3/core/index.html#array-metadata-attributes",
);
const V2_FILL_VALUE: Reference = Reference::new(
    "Zarr v2, Arrays, Metadata, fill_value: a scalar value for uninitialized portions of the \
     array, or null",
    V2,
    "https://zarr-specs.readthedocs.io/en/latest/v2/v2.0.html#spec-v2-array-metadata",
);
const V3_FILL_VALUE: Reference = Reference::new(
    "Zarr v3 data types, Permitted fill values: an integer type's is a JSON number with no \
     fraction or exponent part within the representable range of the data type",
    "Zarr core specification version 3.0, data types",
    "https://zarr-specs.readthedocs.io/en/latest/v3/data-types/index.html",
);
const V3_PATHS: Reference = Reference::new(
    "Zarr v3 core, Concepts, Path: each node has one path, and a non-root path names a node",
    V3,
    "https://zarr-specs.readthedocs.io/en/latest/v3/core/index.html#paths",
);

/// A metadata document states `zarr_format`, the edition its file name is
/// written by: 2 for a `.zarray` or `.zgroup`, 3 for a `zarr.json`.
///
/// Repaired when the document states none: the file name fixes the edition,
/// so it is read as that one (#2291, #2338). Ignored for a group whose
/// stated version is damaged (0, 1, the other edition's number, or not a
/// number): the group, the root included, is listed without its attributes.
/// A version newer than 3 is [`EDITION_LIMIT`]'s.
pub(crate) static ZARR_FORMAT: Rule = Rule::new(
    "zarr.metadata.zarr-format",
    "A metadata document states zarr_format, the edition its file name is written by: 2 for \
     a .zarray or .zgroup, 3 for a zarr.json",
    &[V2_ARRAY_METADATA, V2_GROUPS, V3_ZARR_FORMAT, V3_GROUP],
);

/// A group whose document states a `zarr_format` newer than 3, an edition
/// this reader does not read. Zarr breaks no rule there, so this is a reader
/// limit (ADR-0022): the group is listed without its attributes, and the
/// references are where each edition fixes its own number.
pub(crate) static EDITION_LIMIT: Rule = Rule::new(
    "fieldglass.zarr.edition-limit",
    "Reader limit, not a Zarr rule: this reader reads Zarr editions 2 and 3, and a group \
     whose document states a newer zarr_format is listed without its attributes",
    &[V2_GROUPS, V3_GROUP],
);

/// A node whose path has more segments than [`MAX_NODE_DEPTH`] (#2473).
/// Zarr sets no limit, so this is a reader limit (ADR-0022): the store's
/// tree is a group of groups, and each reader of it goes one call deeper per
/// level, so a path thousands of segments deep would overflow the stack of
/// the host that walks it. A group that deep is ignored, with this finding
/// for each of its documents; an array that deep is left out, as
/// [`LeftOutCause::Unsupported`](fieldglass_core::array::LeftOutCause::Unsupported).
/// The references are where each edition says what a path is.
pub(crate) static DEPTH_LIMIT: Rule = Rule::new(
    "fieldglass.zarr.depth-limit",
    "Reader limit, not a Zarr rule: this reader reads a node whose path has at most 128 \
     segments, where Zarr sets no limit, and a group nested deeper is not read",
    &[V2_PATHS, V3_PATHS],
);

/// The most segments a node's path may have and still be read: `a/b` has
/// two, and the root none. One reader limit for both editions, consolidated
/// or walked ([`DEPTH_LIMIT`]).
///
/// The bound is on the depth of the tree, which is how deep every walk of it
/// recurses: this crate's, core's [`Group`](fieldglass_core::array::Group)
/// listings, and the derived `Clone`, `Debug`, `PartialEq` and drop. 128
/// levels of that fit well inside the smallest stack a host gives, wasm's
/// default of 1 MiB: a debug build opens and walks a tree this deep in
/// under 160 KiB. It is also the nesting serde_json allows in a JSON
/// document.
pub(crate) const MAX_NODE_DEPTH: usize = 128;

/// A v2 `.zmetadata` states `zarr_consolidated_format` 1. Repaired, read as
/// 1, when it states none.
pub(crate) static CONSOLIDATED_FORMAT: Rule = Rule::new(
    "zarr.consolidated.format",
    "A Zarr v2 .zmetadata states zarr_consolidated_format 1, the one version zarr-python \
     defines",
    &[Reference::new(
        "zarr-python, zarr.convenience.consolidate_metadata, which writes .zmetadata with \
         zarr_consolidated_format 1 (no Zarr specification defines the document)",
        "zarr-python 2.18.3",
        "https://zarr.readthedocs.io/en/v2.18.3/api/convenience.html\
         #zarr.convenience.consolidate_metadata",
    )],
);

/// A store key is a path from the store's root, normalized as v2 says, and
/// names one node once.
///
/// Repaired for a key with a leading `/` (#1970) or an empty segment
/// (#2402), which is read without them; a v3 consolidated path is written
/// with one leading `/`, which is no repair (a second is, #2467). Ignored for a key that names no node
/// once its slashes are gone, and for one that names a node another key
/// already gave.
pub(crate) static KEY_PATH: Rule = Rule::new(
    "zarr.key.path",
    "A metadata key is a path from the store's root: normalized, with no leading / in v2, \
     and naming one node, once",
    &[V2_PATHS, V3_PATHS],
);

/// A node's attributes (a v2 `.zattrs`, a v3 `attributes`) are a JSON
/// object. Ignored when they are not: the node is listed without them.
pub(crate) static ATTRIBUTES: Rule = Rule::new(
    "zarr.attributes.object",
    "A node's attributes, a v2 .zattrs or a v3 attributes, are a JSON object",
    &[V2_ATTRIBUTES, V3_ATTRIBUTES],
);

/// A v3 `zarr.json` states `node_type` `array` or `group`. Repaired when it
/// states neither: the node is read as a group, so the arrays under it are
/// still listed.
pub(crate) static NODE_TYPE: Rule = Rule::new(
    "zarr.metadata.node-type",
    "A Zarr v3 zarr.json states node_type, array or group",
    &[V3_NODE_TYPE, V3_GROUP],
);

/// An array's `fill_value` is a value of its data type, spelled as the
/// type allows: for an integer type, a whole number in its range; for a
/// `bool`, `false` or `true` (or 0 or 1, as zarr-python reads them); for a
/// float type, a number, one of the strings both editions spell NaN and
/// the infinities with, or v3's bit pattern of the type's width.
///
/// Ignored when it is no value of the type, such as 40000 on an `int16`
/// (#2619): a chunk the store never wrote reads as missing, not as that
/// value, which no stored element holds. zarr-python 3.3.0 refuses to open
/// an integer array whose fill is a number out of range, a fraction or a
/// string that is no integer, such as `"NaN"`, but reads a string that is
/// an integer, such as `"100"` or `"-5"`, as that integer and `true` as 1
/// (#2663). Read as written when it is a bit pattern of another width, such
/// as `"0x3f800000"` on a `float64`: its digits are read as the type's own
/// bits, as v3 states a bit pattern, where zarr-python 3.3.0 reads its
/// width from its digits.
///
/// Repaired when a v2 array's `fill_value` is its `_FillValue` and is a
/// number that is not zero but rounds to zero on a `float32`, such as
/// 1e-46 (#2663), or on any float type, such as 1e-400, which no double
/// holds (#2693): it is read as that zero, as zarr-python 3.3.0 reads it,
/// so a physical read masks every stored zero, as xarray 2026.12.0 does.
/// Elsewhere it is not listed: a v3 float fill "will be rounded to the
/// nearest representable value", so 0 is its value as 0.1's is the nearest
/// `float32`, and as no `_FillValue` it hides nothing.
///
/// Repaired, too, when a v3 integer fill is written with a fraction or an
/// exponent part, such as `100.0` or `1e2`, or a v3 `bool` fill as a
/// number, such as 0 or `1.0` (#2701): v3 permits only "a JSON number with
/// no fraction or exponent part" and "a JSON boolean" there. It is read as
/// the value it is, as zarr-python 3.3.0 reads it. v2 states no spelling for
/// either, so a v2 one is no finding.
pub(crate) static FILL_VALUE: Rule = Rule::new(
    "zarr.metadata.fill-value",
    "An array's fill_value is a value of its data type, spelled as the type allows: for an \
     integer type, a whole number in its range, in v3 with no fraction or exponent part; for a \
     v3 bool, false or true; and for a float's bit pattern, the type's width. A v2 fill_value \
     read as its _FillValue is no number that rounds to zero",
    &[V2_FILL_VALUE, V3_FILL_VALUE],
);

/// A metadata document is JSON, which has no NaN or infinity (#2800).
///
/// Repaired when a document writes Python's bare `NaN`, `Infinity` or
/// `-Infinity` where a value goes: each is read as the float it names, as
/// zarr-python 3.3.0 reads every metadata document with Python's
/// `json.loads`, which takes them. zarr-python 3.3.0 also writes a
/// non-finite attribute so, in a v2 `.zattrs` and a v3 `zarr.json` alike,
/// and so do kerchunk 0.2.10 and ujson, so the document is otherwise read
/// as written: refusing it would lose every attribute in it. Neither
/// edition says how an attribute writes a non-finite float, and v3's
/// `attributes` may hold "an arbitrary JSON literal"; for a `fill_value`
/// both spell one as the string `"NaN"`, `"Infinity"` or `"-Infinity"`.
/// One finding per document, naming each token it writes.
pub(crate) static NON_FINITE_JSON: Rule = Rule::new(
    "zarr.metadata.json",
    "A Zarr metadata document is JSON, which has no NaN or Infinity: a float fill_value's is \
     the string \"NaN\", \"Infinity\" or \"-Infinity\"",
    &[
        Reference::new(
            "RFC 8259, 6 Numbers: numeric values that cannot be represented in the grammar, \
             such as Infinity and NaN, are not permitted",
            "RFC 8259, The JavaScript Object Notation (JSON) Data Interchange Format",
            "https://www.rfc-editor.org/rfc/rfc8259.html#section-6",
        ),
        Reference::new(
            "Zarr v2, Arrays, Metadata, Fill value encoding: a float fill_value's NaN and \
             infinities are the strings \"NaN\", \"Infinity\" and \"-Infinity\"",
            V2,
            "https://zarr-specs.readthedocs.io/en/latest/v2/v2.0.html#fill-value-encoding",
        ),
        Reference::new(
            "Zarr v3 core, Metadata: metadata documents use the JSON type system of RFC 8259",
            V3,
            "https://zarr-specs.readthedocs.io/en/latest/v3/core/index.html#metadata",
        ),
    ],
);

/// The [`NON_FINITE_JSON`] finding for the document `key`, of the array
/// `array` when it is one's, which writes each of `tokens` bare, as many
/// times as its count.
pub(crate) fn non_finite_finding(
    key: &DocKey,
    array: Option<&str>,
    tokens: &[(&str, usize)],
) -> Finding {
    let shown: Vec<String> = tokens
        .iter()
        .map(|(token, n)| match n {
            1 => (*token).to_string(),
            n => format!("{token} ({n} times)"),
        })
        .collect();
    let shown = match shown.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => shown.concat(),
    };
    let found: Vec<&str> = tokens.iter().map(|(token, _)| *token).collect();
    finding_in(
        &NON_FINITE_JSON,
        ReaderAction::Repaired,
        key.object(),
        array,
        format!(
            "{doc} writes {shown} bare, as Python's json module writes a number JSON has no \
             way to write; each is read as the float it names, as zarr-python reads it",
            doc = key.shown(),
        ),
    )
    .with_found(found.join(", "))
    .with_expected("a JSON value")
    .with_used(found.join(", "))
}

/// The CF conventions' `_FillValue`, the value that marks a stored element
/// missing.
const CF_FILL_VALUE: Reference = Reference::new(
    "CF Conventions, 2.5.1 Missing data, valid and actual range of data: _FillValue marks \
     a value missing",
    "CF Conventions 1.11",
    "https://cfconventions.org/Data/cf-conventions/cf-conventions-1.11/cf-conventions.html#missing-data",
);

/// A v2 array that states a `_FillValue` attribute beside its `fill_value`
/// states one value in both, as netCDF-C 4.9.3's NCZarr writes them
/// (#2692).
///
/// The Zarr v2 spec makes `fill_value` the value of "uninitialized portions
/// of the array", and the CF conventions make `_FillValue` the value that
/// marks a stored element missing, so neither spec ties the two. Read as
/// written when they differ: a physical read masks the value the attribute
/// states, and a chunk the store never wrote holds the `fill_value`, as
/// netCDF-C 4.9.3 reads such a store. xarray 2026.7.0 takes a v2
/// `fill_value` as the `_FillValue` whatever the attribute says, so it
/// masks the `fill_value` and reads the attribute's value as data. A reader
/// cannot tell from the store which was meant, so the finding names both.
///
/// Not listed when the attribute states no value the CF rule uses, whose
/// own finding says why, nor when the `fill_value` is null or no value of
/// its type. Nor in v3, whose `fill_value` xarray 2026.7.0 does not take
/// as the `_FillValue` by default, and which no reader here presents as one.
pub(crate) static FILL_VALUE_ATTRIBUTE: Rule = Rule::new(
    "zarr.attributes.fill-value",
    "A Zarr v2 array that states a _FillValue attribute states the same value as its \
     fill_value, as netCDF-C writes them; where they differ, readers differ on which one \
     marks a value missing",
    &[V2_FILL_VALUE, CF_FILL_VALUE],
);

/// A kerchunk reference's `fill_value` of 0, read as the array's
/// `_FillValue`, masks every stored 0 of the file it points into, which
/// that file may keep as a value (#2777).
///
/// kerchunk 0.2.10 writes the fill of the file it reads as the array's
/// `fill_value` and states no `_FillValue`. For a plain HDF5 dataset that
/// is its fill value, the value an element never written reads as: all
/// zero bytes unless the file sets one, as h5py writes every dataset by
/// default, and it marks no stored value missing. netCDF4-python 1.7.4
/// reads those zeros as values. For a NetCDF-4 variable it is the
/// `_FillValue`, cast to the array's type, and for a classic netCDF
/// variable the `_FillValue` or `missing_value`, the attribute dropped;
/// the file masks those zeros too, but one whose `_FillValue` only rounds
/// to 0 in its type, such as 1e-46 on a `float`, which kerchunk casts to
/// 0. A v2 array's `fill_value` is read as its `_FillValue` when it states
/// none, as xarray reads it, so a reference cannot tell these apart. Read
/// as written: the reference states the `fill_value`.
///
/// So listed only over a kerchunk reference, for a `fill_value` of 0 read
/// as the array's `_FillValue`, when the reference reads a chunk of the
/// array, whichever it is, out of part of another object, `[url, offset,
/// length]`, or holds the array's chunks inline and reads some other key
/// so (#2785). A coordinate is listed too: placement and its axis values
/// keep its zeros (#1305, #2796), but its own read masks them. A whole
/// object, `[url]`, as `single_zarr` refers to a Zarr store's chunks, is
/// not listed, nor is an inline chunk of a reference with no range, as
/// `MultiZarrToZarr` writes over those. An array the reference holds no
/// chunk of is listed as one it holds inline (#2803): kerchunk writes no
/// key for a chunk no one wrote, so a dataset never written reads as the
/// `fill_value` throughout, where the file reads it as its fill, unless
/// the array's stated shape has no cells. A fill value of another number is
/// not listed: the reference cannot tell it from a `_FillValue`. Nor is a `fill_value`
/// the reference states as a number that rounds to 0, such as 1e-46: the
/// walk's [`FILL_VALUE`] finding says it masks every stored zero.
pub(crate) static REFERENCE_FILL_VALUE: Rule = Rule::new(
    "zarr.reference.fill-value",
    "A kerchunk reference's fill_value of 0, read as the array's _FillValue, marks a stored 0 \
     missing, where the file it points into may keep it as a value",
    &[
        V2_FILL_VALUE,
        Reference::new(
            "HDF5 file format specification 4.0, IV.A.3.f The Data Storage - Fill Value \
             Message: the value returned when an uninitialized element is read, all zero \
             bytes when no message is present",
            "HDF5 file format specification version 4.0",
            "https://support.hdfgroup.org/documentation/hdf5/latest/_f_m_t4.html\
             #subsubsec_fmt4_dataobject_hdr_msg_fvmessage",
        ),
    ],
);

/// The [`FILL_VALUE_ATTRIBUTE`] finding for the array `array` of
/// `type_name`, whose document `key` states the `fill_value` `fill` where
/// its `_FillValue` attribute states `stated`, which a physical read masks
/// as `used`, each as a finding shows it. `unwritten` says a chunk the
/// store never wrote holds the fill, which a v2 `bool` array's does not
/// (#2699).
pub(crate) fn fill_attribute_finding(
    key: &DocKey,
    array: Option<&str>,
    type_name: &str,
    fill: &str,
    stated: &str,
    used: &str,
    unwritten: bool,
) -> Finding {
    let chunk = if unwritten {
        ", and a chunk the store never wrote holds the fill_value"
    } else {
        ""
    };
    finding_in(
        &FILL_VALUE_ATTRIBUTE,
        ReaderAction::ReadAsWritten,
        key.object(),
        array,
        format!(
            "the fill_value {fill} in {doc} of {array} is not its _FillValue attribute, \
             {stated}; a physical read masks {used}, as netCDF-C reads the two{chunk}, where \
             xarray masks {fill} and reads {used} as a value",
            doc = key.shown(),
            array = typed_array(type_name, array),
        ),
    )
    .with_found(fill)
    .with_expected(used)
    .with_used(used)
}

/// The [`REFERENCE_FILL_VALUE`] finding for the array `array` of
/// `type_name` of a kerchunk reference, whose document `key` states a
/// `fill_value` of 0 that it is read as the `_FillValue` of. `unheld` says
/// the reference holds no chunk of the array (#2803).
pub(crate) fn reference_fill_finding(
    key: &DocKey,
    array: Option<&str>,
    type_name: &str,
    unheld: bool,
) -> Finding {
    let chunk = if unheld {
        ". The reference holds no chunk of this array, so each chunk reads as the \
         fill_value, and so as missing, where the file reads a chunk nobody wrote as its \
         fill value, 0 for an HDF5 dataset that sets none"
    } else {
        ""
    };
    finding_in(
        &REFERENCE_FILL_VALUE,
        ReaderAction::ReadAsWritten,
        key.object(),
        array,
        format!(
            "the fill_value 0 in {doc} of {array} is read as the array's _FillValue, as \
             xarray reads it, so a stored 0 reads as missing. In a coordinate, placement \
             and its axis values still keep its zeros, but the array's own read masks them. \
             The file this reference points into may keep those zeros as values: kerchunk writes 0 there for an HDF5 dataset that sets no fill value, \
             as 0 is HDF5's default. It writes a netCDF variable's _FillValue or \
             missing_value there too, cast to the array's type, which the file masks as \
             well{chunk}",
            doc = key.shown(),
            array = typed_array(type_name, array),
        ),
    )
    .with_found("0")
    .with_used("0")
}

/// An array as a finding names it, with its type: `the float32 "v"`, or
/// `the float32 array` at the store's root.
fn typed_array(type_name: &str, array: Option<&str>) -> String {
    let name = array.map_or_else(|| " array".to_string(), |name| format!(" {}", quoted(name)));
    format!("the {type_name}{name}")
}

/// An array that names a dimension of its group gives it the length the
/// group's other arrays give it, as a netCDF dimension has one length.
/// Zarr itself places no such restriction on a name, and xarray refuses a
/// store whose arrays disagree.
///
/// Repaired when an axis is shorter than its dimension (#2694): the array
/// is read at the dimension's length, and past its own shape as a chunk the
/// store never wrote. That is how netCDF-C reads a NetCDF-4 variable written
/// to fewer records than its unlimited dimension, which kerchunk's
/// reference states at its own length, a coordinate's as any other's
/// (#2746). Only a store opened over a reference is read so. In another
/// store an axis of another length than its dimension is not a finding:
/// the array is listed on anonymous axes with a note
/// ([`ArraySource::attributes_not_read`](fieldglass_core::array::ArraySource::attributes_not_read), #2459).
pub(crate) static DIMENSION_LENGTH: Rule = Rule::new(
    "zarr.dimension.length",
    "Every array of a group that names a dimension gives it one length, as a netCDF \
     dimension has one; the length of an unlimited one is its number of records",
    &[
        Reference::new(
            "NetCDF Users Guide, Variables: the length of the unlimited dimension is the \
             number of records",
            "NetCDF Users Guide",
            "https://docs.unidata.ucar.edu/nug/current/netcdf_data_set_components.html",
        ),
        Reference::new(
            "Zarr v3 core, Array metadata, dimension_names: no restriction on one name \
             across arrays, which applications may place",
            V3,
            "https://zarr-specs.readthedocs.io/en/latest/v3/core/index.html#dimension-names",
        ),
    ],
);

/// The [`DIMENSION_LENGTH`] finding for the array `array`, whose document
/// `key` states an axis of `own` values on the dimension `dimension`, named
/// by its path in the tree (`g/y` for the group `g`'s `y`), read
/// as the `given` the dimension has, in the array's group or one enclosing
/// it (#2751).
pub(crate) fn short_axis_finding(
    key: &DocKey,
    array: &str,
    dimension: &str,
    own: u64,
    given: u64,
) -> Finding {
    finding_in(
        &DIMENSION_LENGTH,
        ReaderAction::Repaired,
        key.object(),
        Some(array),
        format!(
            "the axis of {array} on its dimension {dimension} has {own} in {doc}, where the \
             dimension has {given}; it is read {given} long, and missing past its own values",
            array = quoted(array),
            dimension = quoted(dimension),
            own = fieldglass_core::error::counted(own, "value"),
            doc = key.shown(),
        ),
    )
    .with_found(own.to_string())
    .with_expected(given.to_string())
    .with_used(given.to_string())
}

/// A NetCDF-4 coordinate variable of more than one dimension, such as
/// `lat(lat, lon)`, is an HDF5 dimension scale whose first axis is its own
/// dimension; netCDF-C names the others in the hidden
/// `_Netcdf4Coordinates` attribute.
///
/// Repaired over a kerchunk reference (#2802). kerchunk 0.2.10 names every
/// axis of a scale after the scale itself and drops
/// `_Netcdf4Coordinates`, so the reference states `["lat", "lat"]`. An
/// axis after the first is read on the one dimension of its group of its
/// length, chosen by length alone, or as unnamed when none fits; the
/// finding names the axis and what it was read on, as the choice can be
/// wrong: another dimension of that length, or a real repeat such as
/// `t(t, t)`, reads the same in the reference. An axis of the first
/// axis's length where more than one dimension has its length keeps the
/// array's own name, with the finding too. The finding is given on a
/// correct read as well, as the reference cannot show the choice is right;
/// only an axis no dimension has the length of, kept as stated, has none.
pub(crate) static REFERENCE_SCALE_AXIS: Rule = Rule::new(
    "zarr.reference.scale-axis",
    "A NetCDF-4 coordinate variable of more than one dimension is a dimension scale on its own \
     dimension first; a kerchunk reference names its other axes after the variable itself",
    &[Reference::new(
        "NetCDF-4 format, HDF5 dimension scales: a netCDF-4 shared dimension is an HDF5 \
         dimension scale, and a coordinate variable is its dimension's scale",
        "netCDF-C 4.9.3 documentation",
        "https://docs.unidata.ucar.edu/netcdf-c/4.9.3/file_format_specifications.html",
    )],
);

/// How an axis that a kerchunk reference names after its array itself was
/// read ([`scale_axis_finding`]). Each dimension is named by its path in
/// the tree, `g/y` for the group `g`'s `y`.
pub(crate) enum ScaleAxisRead<'a> {
    /// On the one dimension of its length, not on another axis of the
    /// array, that the array's group has or that an array of the group is
    /// on in a group enclosing it.
    Chosen(&'a str),
    /// On the array's own dimension, as stated, where more than one such
    /// dimension has its length.
    Kept(&'a str),
    /// Unnamed, on the anonymous dimension given here, where no such
    /// dimension has its length, or more than one does.
    Unnamed {
        /// More than one has it.
        several: bool,
        /// The anonymous dimension.
        name: &'a str,
    },
}

/// The [`REFERENCE_SCALE_AXIS`] finding for the array `array`, whose
/// document `key` names its axis `axis`, of `length` values, after the
/// array itself, read as `read` says. Its `used` is the dimension the axis
/// is read on.
pub(crate) fn scale_axis_finding(
    key: &DocKey,
    array: &str,
    axis: usize,
    length: u64,
    read: &ScaleAxisRead<'_>,
) -> Finding {
    const AMONG: &str = "among the dimensions of the array's group and those of enclosing \
                         groups that its arrays are on";
    let (said, used) = match read {
        ScaleAxisRead::Chosen(dimension) => (
            format!(
                "it is read on {}, the one dimension of that length {AMONG} that no other axis \
                 of the array is on, chosen by length alone",
                quoted(dimension)
            ),
            *dimension,
        ),
        ScaleAxisRead::Kept(dimension) => (
            format!(
                "more than one dimension of that length is {AMONG}, so it keeps the array's own \
                 name, {}, as stated",
                quoted(dimension)
            ),
            *dimension,
        ),
        ScaleAxisRead::Unnamed { several, name } => (
            format!(
                "{} {AMONG}, so it is read unnamed, as {}",
                if *several {
                    "more than one dimension has that length"
                } else {
                    "no dimension has that length"
                },
                quoted(name)
            ),
            *name,
        ),
    };
    finding_in(
        &REFERENCE_SCALE_AXIS,
        ReaderAction::Repaired,
        key.object(),
        Some(array),
        format!(
            "axis {axis} of {name}, of {length}, is named after the array itself in {doc}, as \
             kerchunk names every axis of a dimension scale; {said}",
            name = quoted(array),
            length = fieldglass_core::error::counted(length, "value"),
            doc = key.shown(),
        ),
    )
    .with_found(array)
    .with_used(used)
}

/// The [`FILL_VALUE`] finding for the array `array` (`None` at the store's
/// root), whose document `key` states the `fill_value` that `problem`
/// describes. A [`FillProblem::Zeroed`](crate::metadata::FillProblem)
/// is listed only for a `fill_value` that is the array's `_FillValue`.
pub(crate) fn fill_finding(
    key: &DocKey,
    array: Option<&str>,
    problem: &crate::metadata::FillProblem,
) -> Finding {
    use crate::metadata::FillProblem;
    let named = |type_name: &str| {
        let name = array.map_or_else(|| " array".to_string(), |name| format!(" {}", quoted(name)));
        format!("the {type_name}{name}")
    };
    match problem {
        FillProblem::OutOfType { stated, type_name } => finding_in(
            &FILL_VALUE,
            ReaderAction::Ignored,
            key.object(),
            array,
            format!(
                "the fill_value{stated} in {doc} of {array} is no value of its data type, so a \
                 chunk the store never wrote reads as missing",
                stated = stated.written,
                doc = key.shown(),
                array = named(type_name),
            ),
        )
        .with_found(stated.found.clone())
        .with_expected(format!("a value of {type_name}"))
        .with_used("missing"),
        FillProblem::HexWidth {
            stated,
            type_name,
            digits,
            width,
            value,
        } => finding_in(
            &FILL_VALUE,
            ReaderAction::ReadAsWritten,
            key.object(),
            array,
            format!(
                "the fill_value{stated} in {doc} of {array} is a bit pattern of {digits} hex \
                 digits, where a {type_name}'s has {width}; it is read as those bits, {value}",
                stated = stated.written,
                value = shown_number(*value),
                doc = key.shown(),
                array = named(type_name),
            ),
        )
        .with_found(stated.found.clone())
        .with_expected(format!("{width} hex digits"))
        .with_used(shown_number(*value)),
        FillProblem::Zeroed {
            stated,
            type_name,
            value,
        } => {
            let zero = shown_number(*value);
            finding_in(
                &FILL_VALUE,
                ReaderAction::Repaired,
                key.object(),
                array,
                format!(
                    "the fill_value{stated} in {doc} of {array} rounds to {zero} in its data \
                     type, so it is read as {zero}, and as the array's _FillValue it masks every \
                     stored zero in a physical read",
                    stated = stated.written,
                    doc = key.shown(),
                    array = named(type_name),
                ),
            )
            .with_found(stated.found.clone())
            .with_expected(format!("a value of {type_name}"))
            .with_used(zero)
        }
        FillProblem::Respelled {
            stated,
            type_name,
            value,
        } => {
            let (written, expected, used) = if *type_name == "bool" {
                let used = if *value == 0.0 { "false" } else { "true" };
                ("a number", "false or true", used.to_string())
            } else {
                (
                    "written with a fraction or an exponent part",
                    "a number with no fraction or exponent part",
                    shown_number(*value),
                )
            };
            finding_in(
                &FILL_VALUE,
                ReaderAction::Repaired,
                key.object(),
                array,
                format!(
                    "the fill_value{stated} in {doc} of {array} is {written}, where v3 writes \
                     {type_name} fills as {expected}; it is read as {used}",
                    stated = stated.written,
                    doc = key.shown(),
                    array = named(type_name),
                ),
            )
            .with_found(stated.found.clone())
            .with_expected(expected)
            .with_used(used)
        }
    }
}

/// A number as a finding shows it: as written in decimal (`1`, `0.5`),
/// unless that would run to many zeros, as a tiny bit pattern's value
/// would, which is shown with an exponent (`5.263544247e-315`).
pub(crate) fn shown_number(value: f64) -> String {
    let magnitude = value.abs();
    if !value.is_finite() || magnitude == 0.0 || (1e-5..1e16).contains(&magnitude) {
        format!("{value}")
    } else {
        format!("{value:e}")
    }
}

/// Every rule this crate's findings can cite, each once: its own, and
/// core's [`VALUE_OF_TYPE`](fieldglass_core::array::VALUE_OF_TYPE),
/// [`PACKING_TYPE`](fieldglass_core::array::PACKING_TYPE) and
/// [`UNSIGNED_SENTINEL`](fieldglass_core::array::UNSIGNED_SENTINEL), which
/// another reader may cite too.
pub static RULES: &[&Rule] = &[
    &fieldglass_core::array::VALUE_OF_TYPE,
    &fieldglass_core::array::PACKING_TYPE,
    &fieldglass_core::array::UNSIGNED_SENTINEL,
    &ZARR_FORMAT,
    &EDITION_LIMIT,
    &DEPTH_LIMIT,
    &CONSOLIDATED_FORMAT,
    &KEY_PATH,
    &ATTRIBUTES,
    &NODE_TYPE,
    &FILL_VALUE,
    &NON_FINITE_JSON,
    &FILL_VALUE_ATTRIBUTE,
    &REFERENCE_FILL_VALUE,
    &DIMENSION_LENGTH,
    &REFERENCE_SCALE_AXIS,
    #[cfg(feature = "zip")]
    &crate::zip::NAME_SEPARATOR,
];

/// The document a finding is about, as the finding's `object` and as its
/// message names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DocKey {
    /// A document stored under this key, which is both.
    Stored(String),
    /// The document a v3 root's `consolidated_metadata` holds under this
    /// key, as written there (#2511). Its bytes are in the root's
    /// `zarr.json`, which is the `object`, as no key of the store holds the
    /// document on its own: a store built from references may hold only the
    /// root's. The message names the entry.
    Entry(String),
    /// The document a v2 `.zmetadata` holds under this store key (#2577).
    /// Its bytes are in the `.zmetadata`, which is the `object`, as #2511
    /// has it for a v3 entry: the walk reads the document from there, and a
    /// store may hold no key of that name. The message names the entry by
    /// its key, which is the document's store key, so it still says what
    /// kind of document it is.
    Zmetadata(String),
}

/// The key of a v3 root's document, which holds its `consolidated_metadata`.
pub(crate) const V3_ROOT: &str = "zarr.json";

/// The key of a v2 store's consolidated metadata.
pub(crate) const V2_CONSOLIDATED: &str = ".zmetadata";

/// What a refusal calls a [`DocKey::Entry`] after "this", where a stored
/// document is called by its file name (#2579).
pub(crate) const ENTRY: &str = "entry";

/// How a message about a node names the entry it was read from (#2511).
pub(crate) const ITS_ENTRY: &str = "its entry in the root's consolidated_metadata";

impl DocKey {
    /// The store key a finding names as its `object`.
    pub(crate) fn object(&self) -> &str {
        match self {
            Self::Stored(key) => key,
            Self::Entry(_) => V3_ROOT,
            Self::Zmetadata(_) => V2_CONSOLIDATED,
        }
    }

    /// How a message names the document: its key, quoted, or the entry of
    /// the root's `zarr.json` or of the `.zmetadata` that holds it.
    pub(crate) fn shown(&self) -> String {
        match self {
            Self::Stored(key) => quoted(key),
            Self::Entry(key) => format!(
                "the consolidated_metadata entry {} of {}",
                quoted(key),
                quoted(V3_ROOT)
            ),
            Self::Zmetadata(key) => format!(
                "the metadata entry {} of {}",
                quoted(key),
                quoted(V2_CONSOLIDATED)
            ),
        }
    }

    /// The file name of the document's kind: the key's last segment, or
    /// `zarr.json` for a v3 entry, which holds what a node's `zarr.json`
    /// does. A `.zmetadata` entry is keyed by its store key, which names it.
    pub(crate) fn file(&self) -> &str {
        match self {
            Self::Stored(key) | Self::Zmetadata(key) => key.rsplit('/').next().unwrap_or(key),
            Self::Entry(_) => V3_ROOT,
        }
    }

    /// What a refusal of the document calls it after "this": its file name,
    /// or `entry` for a v3 entry, which has no file of its own (#2579).
    pub(crate) fn this(&self) -> &str {
        match self {
            Self::Stored(_) | Self::Zmetadata(_) => self.file(),
            Self::Entry(_) => ENTRY,
        }
    }

    /// How a note on the node names the document it read: `its zarr.json`,
    /// or a v3 node's entry, as such a node has no document of its own
    /// (#2511). A `.zmetadata` entry is keyed by the document's store key,
    /// so the note names the document, `its .zattrs`, as a walk's does.
    pub(crate) fn its(&self) -> String {
        match self {
            Self::Stored(_) | Self::Zmetadata(_) => format!("its {}", self.file()),
            Self::Entry(_) => ITS_ENTRY.to_string(),
        }
    }
}

/// A repair or loss the walk met, at the store key `key`, with what the
/// document had and what the reader read in its place. About no one array:
/// a group's document, the root's, or a key the walk does not read as an
/// array's.
pub(crate) fn finding(
    rule: &'static Rule,
    action: ReaderAction,
    key: &str,
    message: impl Into<String>,
) -> Finding {
    finding_in(rule, action, key, None, message)
}

/// [`finding`], located at `array` when it is about that array's document
/// (#2476): a key the walk reads as the document of the array of that name.
/// `None` for any other document, and for an array at the store's root,
/// which has no name in the store.
pub(crate) fn finding_in(
    rule: &'static Rule,
    action: ReaderAction,
    key: &str,
    array: Option<&str>,
    message: impl Into<String>,
) -> Finding {
    let location = match array {
        Some(name) => FieldglassErrorLocation::variable(name),
        None => FieldglassErrorLocation::default(),
    };
    Finding::new(rule, action, location, message).with_object(key)
}

/// The name a finding is located at for a document of the node `name`
/// ([`finding_in`]): the node's, when it is an array and not the root.
pub(crate) fn array_named(name: &str, is_array: bool) -> Option<&str> {
    (is_array && !name.is_empty()).then_some(name)
}

/// The findings a walk kept: at most [`FINDINGS_PER_RULE`] of each rule, in
/// the order they were met, and a count of the rest (ADR-0022). None of
/// them is a refusal, so one cap per rule covers them.
///
/// This caps as findings arrive rather than collecting them all for
/// [`fieldglass_core::capped`], which takes the whole list: a crafted store
/// with a repair on every one of thousands of nodes would hold every
/// finding until the end, and the perf gate counts allocations.
#[derive(Debug, Default)]
pub(crate) struct Found {
    kept: Vec<Finding>,
    counts: Counts,
}

/// For each rule met: how many were kept, and how many more were not.
type Counts = Vec<(&'static Rule, usize, u64)>;

/// A [`Found`] as it stood when [`Found::mark`] took this.
#[derive(Debug)]
pub(crate) struct Mark {
    kept: usize,
    counts: Counts,
}

impl Found {
    /// One for a caller that keeps findings across many of these and
    /// already has the most of each rule in `full`: one of those met here
    /// is counted, not kept, and [`unkept`](Self::unkept) says how many
    /// (#2419).
    pub(crate) fn past(full: &[&'static Rule]) -> Self {
        Self {
            kept: Vec::new(),
            counts: full
                .iter()
                .map(|&rule| (rule, FINDINGS_PER_RULE, 0))
                .collect(),
        }
    }

    /// Whether a finding of `rule` met now would be kept, so is worth
    /// building. When it would not, it is counted as met, as
    /// [`push`](Self::push) counts one past the cap.
    pub(crate) fn wants(&mut self, rule: &'static Rule) -> bool {
        match self
            .counts
            .iter_mut()
            .find(|(r, ..)| std::ptr::eq(*r, rule))
        {
            Some((_, kept, more)) if *kept >= FINDINGS_PER_RULE => {
                *more += 1;
                false
            }
            _ => true,
        }
    }

    /// How many were counted of each rule none of whose findings is kept
    /// here, as for a rule [`past`](Self::past) was given: what
    /// [`findings`](Self::findings) has no finding to count them on.
    pub(crate) fn unkept(&self) -> Vec<(&'static Rule, u64)> {
        self.counts
            .iter()
            .filter(|&&(rule, _, more)| {
                more > 0 && !self.kept.iter().any(|f| std::ptr::eq(f.rule(), rule))
            })
            .map(|&(rule, _, more)| (rule, more))
            .collect()
    }

    /// Keep `finding`, or count it when its rule already has the most kept.
    pub(crate) fn push(&mut self, finding: Finding) {
        let rule = finding.rule();
        let at = match self
            .counts
            .iter()
            .position(|(r, ..)| std::ptr::eq(*r, rule))
        {
            Some(at) => at,
            None => {
                self.counts.push((rule, 0, 0));
                self.counts.len() - 1
            }
        };
        let (_, kept, more) = &mut self.counts[at];
        if *kept < FINDINGS_PER_RULE {
            *kept += 1;
            self.kept.push(finding);
        } else {
            *more += 1;
        }
    }

    /// Whether no finding is kept.
    pub(crate) fn is_empty(&self) -> bool {
        self.kept.is_empty()
    }

    /// Where this one stands now, for [`truncate`](Self::truncate) to go
    /// back to.
    pub(crate) fn mark(&self) -> Mark {
        Mark {
            kept: self.kept.len(),
            counts: self.counts.clone(),
        }
    }

    /// Forget every finding met since `mark`, which [`mark`](Self::mark)
    /// took from this one: the findings kept and each rule's counts are as
    /// they were then. Not for a mark taken after the one last truncated to,
    /// before that truncate.
    pub(crate) fn truncate(&mut self, mark: Mark) {
        debug_assert!(mark.kept <= self.kept.len());
        debug_assert!(
            mark.counts.len() <= self.counts.len()
                && mark
                    .counts
                    .iter()
                    .zip(&self.counts)
                    .all(|(a, b)| std::ptr::eq(a.0, b.0) && a.1 <= b.1 && a.2 <= b.2)
        );
        self.kept.truncate(mark.kept);
        self.counts = mark.counts;
    }

    /// The kept findings, the last of each rule counting those not kept.
    pub(crate) fn findings(&self) -> Vec<Finding> {
        let mut out = self.kept.clone();
        for &(rule, _, more) in &self.counts {
            if more == 0 {
                continue;
            }
            if let Some(last) = out.iter_mut().rev().find(|f| std::ptr::eq(f.rule(), rule)) {
                *last = last.clone().with_unlisted(more);
            }
        }
        out
    }
}

/// The finding for a v3 `zarr.json` document, `key`, whose `node_type` is
/// left out, or is one v3 does not have, read as a group.
pub(crate) fn read_as_group(key: &DocKey, node_type: Option<&Value>) -> Finding {
    let mut finding = finding(
        &NODE_TYPE,
        ReaderAction::Repaired,
        key.object(),
        format!(
            "{} states {}; read as a group",
            key.shown(),
            node_type.map_or_else(
                || "no node_type".to_string(),
                |t| { format!("node_type {}", crate::json::text(t)) }
            )
        ),
    )
    .with_expected("array or group")
    .with_used("group");
    if let Some(t) = node_type {
        finding = finding.with_found(bare(t));
    }
    finding
}

/// A JSON value as a finding's `found` gives it (#2408): a string without
/// its quotes, escaped as [`quoted`] escapes it so a control or invisible
/// character shows, and an empty one as `an empty string`; a number, `true`,
/// `false` or `null` as JSON writes them; and a list or an object, which
/// holds no one value, by its kind.
pub(crate) fn bare(value: &Value) -> String {
    // Python's bare token, as the document wrote it (#2800).
    if let Some((token, _)) = crate::json::non_finite(value) {
        return token.to_string();
    }
    match value {
        Value::String(s) => fieldglass_core::bare_text(s),
        Value::Array(_) => "a list".to_string(),
        Value::Object(_) => "an object".to_string(),
        scalar => scalar.to_string(),
    }
}

/// A JSON value as a finding's message writes it: a string in quotes,
/// escaped as [`quoted`] escapes it, so the string `"100"` is not taken for
/// the number 100 (#2663); a number, `true`, `false` or `null` as JSON
/// writes them; and a list or an object by its kind, as [`bare`] gives it.
pub(crate) fn as_written(value: &Value) -> String {
    match value {
        Value::String(s) if crate::json::non_finite(value).is_none() => quoted(s),
        other => bare(other),
    }
}

/// The finding for a document, `key`, that states no `zarr_format`, read as
/// `edition`, which its file name fixes; at `array` when it is that
/// array's document ([`finding_in`]).
pub(crate) fn no_zarr_format(key: &DocKey, edition: u8, array: Option<&str>) -> Finding {
    finding_in(
        &ZARR_FORMAT,
        ReaderAction::Repaired,
        key.object(),
        array,
        format!(
            "{key} states no zarr_format; read as {edition}, {why}",
            key = key.shown(),
            // An entry's edition is the root's, which holds it.
            why = match key {
                DocKey::Stored(_) | DocKey::Zmetadata(_) => {
                    format!("the only edition that writes a {}", key.file())
                }
                DocKey::Entry(_) => format!("the edition of the {V3_ROOT} that holds it"),
            },
        ),
    )
    .with_expected(edition.to_string())
    .with_used(edition.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The depth limit's title states the number the reader holds to.
    #[test]
    fn the_depth_limit_states_its_number() {
        let number = format!("at most {MAX_NODE_DEPTH} segments");
        assert!(
            DEPTH_LIMIT.title().contains(&number),
            "{}",
            DEPTH_LIMIT.title()
        );
    }

    /// A node type's `found` is the value bare: a string without its JSON
    /// quotes but escaped as `quoted` escapes it, an empty one in words, a
    /// number as JSON writes it, and the kind only of a list or an object,
    /// which hold no one value (#2408). The message still quotes what the
    /// document states.
    #[test]
    fn a_node_types_found_is_its_value_bare() {
        let found =
            |t: Option<Value>| read_as_group(&DocKey::Stored("a/zarr.json".into()), t.as_ref());
        let cases = [
            (Some(serde_json::json!("table")), Some("table")),
            (Some(serde_json::json!("a\nb")), Some("a\\nb")),
            (Some(serde_json::json!("a\u{200b}b")), Some("a\\u{200b}b")),
            (Some(serde_json::json!("")), Some("an empty string")),
            (Some(serde_json::json!(5)), Some("5")),
            (Some(serde_json::json!(false)), Some("false")),
            (Some(serde_json::json!(null)), Some("null")),
            (Some(serde_json::json!(["array"])), Some("a list")),
            (Some(serde_json::json!({"a": 1})), Some("an object")),
            (None, None),
        ];
        for (stated, bare) in cases {
            let f = found(stated.clone());
            assert_eq!(f.found(), bare, "{stated:?}");
            assert_eq!(f.expected(), Some("array or group"));
            assert_eq!(f.used(), Some("group"));
        }
        assert_eq!(
            found(Some(serde_json::json!("table"))).message(),
            "\"a/zarr.json\" states node_type \"table\"; read as a group"
        );
    }

    /// Ids are unique, lowercase and start with the format, or with `cf.`
    /// for core's CF rule (#2570). The one other is core's
    /// `UNSIGNED_SENTINEL`, named for netCDF's `_Unsigned` convention, which
    /// a Zarr array follows when it states it (#2718), so a core rule with
    /// another stray prefix still fails here. Every rule cites a document,
    /// with an edition and an https link.
    #[test]
    fn every_rule_is_cited_and_named_once() {
        let mut ids: Vec<&str> = RULES.iter().map(|r| r.id()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), RULES.len(), "an id is listed twice");
        for rule in RULES {
            // A reader limit is this reader's, and says so (ADR-0022 §2).
            let limit = rule.id().starts_with("fieldglass.zarr.");
            assert!(
                limit
                    || rule.id().starts_with("zarr.")
                    || rule.id().starts_with("zip.")
                    || rule.id().starts_with("cf.")
                    || std::ptr::eq(*rule, &fieldglass_core::array::UNSIGNED_SENTINEL),
                "{}",
                rule.id()
            );
            assert_eq!(
                limit,
                rule.title().starts_with("Reader limit"),
                "{}",
                rule.id()
            );
            assert_eq!(rule.id(), rule.id().to_lowercase());
            assert!(!rule.references().is_empty(), "{}", rule.id());
            for r in rule.references() {
                assert!(!r.edition().is_empty() && r.url().starts_with("https://"));
            }
        }
    }

    /// Truncated to a mark, the findings and each rule's count are as they
    /// were at the mark. A rule with two kept before it still has room for
    /// two fewer than the cap, asked through `wants` or `push` (#2442).
    #[test]
    fn truncated_findings_are_as_they_were_at_the_mark() {
        let at = |i: usize| no_zarr_format(&DocKey::Stored(format!("{i}/zarr.json")), 3, None);
        let other = finding(&KEY_PATH, ReaderAction::Ignored, "/", "x");
        let mut found = Found::default();
        found.push(at(0));
        found.push(other.clone());
        found.push(at(1));
        let mark = found.mark();
        // Fill the rule after the mark, then count past the cap both ways.
        for i in 2..FINDINGS_PER_RULE + 3 {
            found.push(at(i));
        }
        assert!(!found.wants(&ZARR_FORMAT));
        assert_eq!(found.findings().last().map(Finding::unlisted), Some(4));

        found.truncate(mark);
        assert_eq!(found.findings(), [at(0), other.clone(), at(1)]);

        for i in 2..FINDINGS_PER_RULE {
            assert!(found.wants(&ZARR_FORMAT), "{i}");
            found.push(at(i));
        }
        assert!(!found.wants(&ZARR_FORMAT));
        found.push(at(FINDINGS_PER_RULE));
        let out = found.findings();
        assert_eq!(out.len(), FINDINGS_PER_RULE + 1);
        assert_eq!(
            out[FINDINGS_PER_RULE],
            at(FINDINGS_PER_RULE - 1).with_unlisted(2)
        );
    }

    /// Truncating one made by `past` keeps what it was given as full, and
    /// what it counted of those before the mark (#2449).
    #[test]
    fn truncated_findings_past_a_full_rule_stay_past_it() {
        let mut found = Found::past(&[&ZARR_FORMAT]);
        assert!(!found.wants(&ZARR_FORMAT));
        let mark = found.mark();
        assert!(!found.wants(&ZARR_FORMAT));
        found.push(finding(&KEY_PATH, ReaderAction::Ignored, "/", "x"));

        found.truncate(mark);
        assert_eq!(unkept_ids(&found), [(ZARR_FORMAT.id(), 1)]);
        assert!(found.findings().is_empty());
        assert!(!found.wants(&ZARR_FORMAT));
        assert_eq!(unkept_ids(&found), [(ZARR_FORMAT.id(), 2)]);
    }

    /// A mark taken past the cap keeps the count of those not kept, and
    /// forgets what was met after it, of another rule too (#2449).
    #[test]
    fn a_mark_past_the_cap_keeps_the_count() {
        let at = |i: usize| no_zarr_format(&DocKey::Stored(format!("{i}/zarr.json")), 3, None);
        let mut found = Found::default();
        for i in 0..=FINDINGS_PER_RULE {
            found.push(at(i));
        }
        let mark = found.mark();
        let before = found.findings();
        found.push(finding(&KEY_PATH, ReaderAction::Ignored, "/", "x"));
        found.push(at(FINDINGS_PER_RULE + 1));

        found.truncate(mark);
        assert_eq!(found.findings(), before);
        assert_eq!(before.len(), FINDINGS_PER_RULE);
        assert_eq!(before[FINDINGS_PER_RULE - 1].unlisted(), 1);
    }

    /// Of two marks, the later cannot be gone back to after the earlier.
    #[cfg(debug_assertions)]
    #[cfg(not(target_family = "wasm"))]
    #[test]
    #[should_panic(expected = "mark.counts")]
    fn a_mark_truncated_past_is_caught() {
        let mut found = Found::past(&[&ZARR_FORMAT]);
        let first = found.mark();
        assert!(!found.wants(&ZARR_FORMAT));
        let second = found.mark();
        found.truncate(first);
        found.truncate(second);
    }

    /// A mark holding more kept findings than there are is not this one's.
    #[cfg(debug_assertions)]
    #[cfg(not(target_family = "wasm"))]
    #[test]
    #[should_panic(expected = "mark.kept")]
    fn a_mark_of_more_kept_findings_is_caught() {
        let mut other = Found::default();
        other.push(no_zarr_format(&DocKey::Stored("zarr.json".into()), 3, None));
        Found::past(&[&ZARR_FORMAT]).truncate(other.mark());
    }

    /// A mark from another set is caught when it counts a rule this one does
    /// not, another rule in its place, or more of one kept.
    /// Skipped on wasm, where a panic aborts, as are the two above.
    #[cfg(debug_assertions)]
    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn a_mark_from_another_set_is_caught() {
        let zarr = || no_zarr_format(&DocKey::Stored("zarr.json".into()), 3, None);
        let key = || finding(&KEY_PATH, ReaderAction::Ignored, "/", "x");
        let set = |findings: Vec<Finding>| {
            let mut found = Found::default();
            findings.into_iter().for_each(|f| found.push(f));
            found
        };
        let cases = [
            (Found::default(), Found::past(&[&ZARR_FORMAT])),
            (Found::past(&[&KEY_PATH]), Found::past(&[&ZARR_FORMAT])),
            (
                set(vec![zarr(), key(), key()]),
                set(vec![zarr(), zarr(), key()]),
            ),
        ];
        for (i, (mut found, other)) in cases.into_iter().enumerate() {
            let mark = other.mark();
            let caught = std::panic::catch_unwind(move || found.truncate(mark));
            assert!(caught.is_err(), "case {i}");
        }
    }

    fn unkept_ids(found: &Found) -> Vec<(&'static str, u64)> {
        found
            .unkept()
            .into_iter()
            .map(|(rule, more)| (rule.id(), more))
            .collect()
    }

    /// Past the cap a finding is counted, on the last one kept of its rule,
    /// and another rule's are kept on.
    #[test]
    fn findings_past_the_cap_are_counted_not_kept() {
        let mut found = Found::default();
        for i in 0..FINDINGS_PER_RULE + 3 {
            found.push(no_zarr_format(
                &DocKey::Stored(format!("{i}/zarr.json")),
                3,
                None,
            ));
        }
        found.push(finding(&KEY_PATH, ReaderAction::Ignored, "/", "x"));
        let out = found.findings();
        assert_eq!(out.len(), FINDINGS_PER_RULE + 1);
        assert_eq!(out[FINDINGS_PER_RULE - 1].unlisted(), 3);
        assert_eq!(out[FINDINGS_PER_RULE].unlisted(), 0);
        assert!(
            out[..FINDINGS_PER_RULE - 1]
                .iter()
                .all(|f| f.unlisted() == 0)
        );
    }
}
