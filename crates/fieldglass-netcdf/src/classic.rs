//! Pure-Rust reader for the NetCDF classic on-disk format — covering CDF-1
//! (32-bit offsets), CDF-2 (64-bit offsets), and CDF-5 (64-bit sizes / offsets
//! / extended numeric types).
//!
//! [`parse_header`] walks the dim_list, gatt_list, and var_list at the start of
//! the file and exposes their contents as Rust structs;
//! [`decode_variable_raw`] reads a variable's data array from its `begin`
//! offset (fixed-size and interleaved record variables, with `_FillValue`
//! masking).
//!
//! Reference: Unidata classic format spec
//! <https://docs.unidata.ucar.edu/netcdf-c/current/file_format_specifications.html#classic_format_spec>.
//!
//! All multi-byte integers are big-endian. Strings are UTF-8. Everything is
//! padded to 4-byte boundaries — including odd-length strings, attribute
//! values, and the implicit "fill to next word" after each variable record —
//! with one exception: the records of a file's only record variable are not
//! padded. Where each variable's data lies is the `layout` kernel's to say.

use fieldglass_core::error::counted;
use fieldglass_core::quoted;
use std::ops::Range;

use fieldglass_core::array::{ArrayError, ElementType, unsigned_sentinel_stored};
use fieldglass_core::bits::{f64_to_half, half_to_f32, half_to_f64};
use fieldglass_core::bytes::{
    FIRST_WINDOW_BYTES, FileCursor, checked_usize, read_exact, read_head,
};
use fieldglass_core::{ByteRange, ByteSource, FieldglassError, FieldglassErrorLocation};

// The length and offset arithmetic of the data section, proved with Verus
// (#204): see its own docs and `docs/verification.md`.
mod layout;

/// Three on-disk variants of NetCDF classic. They differ in the width of size
/// and offset fields and (for CDF-5) the set of supported numeric types.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassicVersion {
    /// `CDF\x01` — 32-bit `nelems`, dim length, vsize, and var begin.
    Cdf1,
    /// `CDF\x02` — like CDF-1 but `begin` (offset) is 64-bit so files can
    /// exceed 2 GiB.
    Cdf2,
    /// `CDF\x05` — `nelems`, dim length, vsize, and `begin` are all 64-bit;
    /// adds unsigned and 64-bit numeric `nc_type`s.
    Cdf5,
}

impl ClassicVersion {
    /// The version from the magic's fourth byte, or `None` when it names none
    /// of CDF-1, CDF-2 or CDF-5.
    pub(crate) fn from_byte(b: u8) -> Option<Self> {
        match b {
            1 => Some(Self::Cdf1),
            2 => Some(Self::Cdf2),
            5 => Some(Self::Cdf5),
            _ => None,
        }
    }

    /// Width of `NON_NEG` (counts, dim lengths, attribute counts, variable
    /// element counts, vsize): 4 for CDF-1/2, 8 for CDF-5.
    fn nonneg_width(self) -> FieldWidth {
        match self {
            Self::Cdf1 | Self::Cdf2 => FieldWidth::Four,
            Self::Cdf5 => FieldWidth::Eight,
        }
    }

    /// Width of variable `begin` (file offset): 4 for CDF-1, 8 for CDF-2/5.
    fn offset_width(self) -> FieldWidth {
        match self {
            Self::Cdf1 => FieldWidth::Four,
            Self::Cdf2 | Self::Cdf5 => FieldWidth::Eight,
        }
    }
}

/// The only two widths a classic header's version-dependent integer fields
/// take. An enum rather than a `usize` so the reader that dispatches on it has
/// no third arm to explain away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldWidth {
    /// 32-bit: `NON_NEG` in CDF-1/2, `begin` in CDF-1.
    Four,
    /// 64-bit: `NON_NEG` in CDF-5, `begin` in CDF-2/5.
    Eight,
}

/// NetCDF external type codes (`nc_type`). See the Unidata classic format
/// spec; the CDF-5 entries (UBYTE…UINT64) are only legal in CDF-5 files.
/// [`Self::Float16`] is the one type with no code: only an HDF5 file holds it.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NcType {
    /// `NC_BYTE` (1) — signed 8-bit.
    Byte,
    /// `NC_CHAR` (2) — 8-bit text.
    Char,
    /// `NC_SHORT` (3) — signed 16-bit.
    Short,
    /// `NC_INT` (4) — signed 32-bit.
    Int,
    /// `NC_FLOAT` (5) — IEEE 32-bit.
    Float,
    /// `NC_DOUBLE` (6) — IEEE 64-bit.
    Double,
    /// `NC_UBYTE` (7) — unsigned 8-bit. CDF-5 only.
    UByte,
    /// `NC_USHORT` (8) — unsigned 16-bit. CDF-5 only.
    UShort,
    /// `NC_UINT` (9) — unsigned 32-bit. CDF-5 only.
    UInt,
    /// `NC_INT64` (10) — signed 64-bit. CDF-5 only.
    Int64,
    /// `NC_UINT64` (11) — unsigned 64-bit. CDF-5 only.
    UInt64,
    /// IEEE 754 half precision (binary16), as HDF5 stores NumPy's `float16`
    /// (`f2`). NetCDF defines no `nc_type` code for it, so a classic file never
    /// holds one; only an HDF5 (NetCDF-4) file does. Each element is read as
    /// the `f32` it equals, so nothing is rounded (#2064). A classic writer
    /// has no code for it and must refuse it.
    Float16,
}

impl NcType {
    fn from_code(code: u32, version: ClassicVersion) -> Result<Self, FieldglassError> {
        let allow_cdf5 = matches!(version, ClassicVersion::Cdf5);
        match code {
            1 => Ok(Self::Byte),
            2 => Ok(Self::Char),
            3 => Ok(Self::Short),
            4 => Ok(Self::Int),
            5 => Ok(Self::Float),
            6 => Ok(Self::Double),
            7 if allow_cdf5 => Ok(Self::UByte),
            8 if allow_cdf5 => Ok(Self::UShort),
            9 if allow_cdf5 => Ok(Self::UInt),
            10 if allow_cdf5 => Ok(Self::Int64),
            11 if allow_cdf5 => Ok(Self::UInt64),
            _ => Err(FieldglassError::Parse(format!(
                "unknown nc_type code {code}"
            ))),
        }
    }

    /// The netCDF default fill value of this type (`NC_FILL_BYTE` and the
    /// rest, netCDF-C `netcdf.h`), widened to `f64`: what netCDF-C reads
    /// where nothing was written and no fill value is set. `Char`'s is 0.
    /// `None` for [`Self::Float16`], which netCDF does not define.
    pub(crate) fn default_fill(self) -> Option<f64> {
        Some(match self {
            Self::Byte => -127.0,
            Self::Char => 0.0,
            Self::Short => -32767.0,
            Self::Int => -2_147_483_647.0,
            Self::Float => f64::from(9.969_21e36_f32),
            Self::Double => 9.969_209_968_386_869e36,
            Self::UByte => 255.0,
            Self::UShort => 65535.0,
            Self::UInt => 4_294_967_295.0,
            // Widened as a decoded element is, `as` being the read's own
            // rounding to the nearest `f64`.
            Self::Int64 => -9_223_372_036_854_775_806_i64 as f64,
            Self::UInt64 => 18_446_744_073_709_551_614_u64 as f64,
            Self::Float16 => return None,
        })
    }

    /// The value a reader takes as missing in a variable of this type that
    /// sets no `_FillValue` (#2496): its [`default_fill`](Self::default_fill),
    /// as `ncdump` and netCDF4-python treat it. `None` for the one-byte types,
    /// `Byte` and `UByte`, and for `Char`: the netCDF attribute conventions
    /// say that a byte variable with no `_FillValue` has every value valid,
    /// and `ncdump` assumes no default fill for either byte type.
    /// netCDF4-python 1.7.4 masks a byte's default fill when filling is on,
    /// against the conventions it quotes, and 1.7.6 does not; the fixtures'
    /// NOTICE.md records this (#2562). `None` too for [`Self::Float16`], which
    /// has no default fill.
    ///
    /// A variable that states `_Unsigned = "true"` has its stored type's,
    /// compared as the bits it is stored as (#2612); [`Masked::of_variable`]
    /// says why.
    ///
    /// Whether filling was on does not matter. A NetCDF-4 variable made with
    /// `NC_NOFILL` reads with its default fill masked in `ncdump` (netCDF-C
    /// 4.9.2) and netCDF4-python 1.7.4 alike, and a classic file does not
    /// record the fill mode at all.
    pub(crate) fn assumed_missing(self) -> Option<f64> {
        match self {
            Self::Byte | Self::UByte | Self::Char => None,
            other => other.default_fill(),
        }
    }

    /// This type in `fieldglass-core`'s array model. One to one: `Char` is
    /// text, and every numeric type is its signedness and width.
    pub fn element_type(self) -> fieldglass_core::array::ElementType {
        use fieldglass_core::array::ElementType;
        match self {
            Self::Byte => ElementType::Int(8),
            Self::Char => ElementType::Text,
            Self::Short => ElementType::Int(16),
            Self::Int => ElementType::Int(32),
            Self::Float => ElementType::Float(32),
            Self::Double => ElementType::Float(64),
            Self::UByte => ElementType::Uint(8),
            Self::UShort => ElementType::Uint(16),
            Self::UInt => ElementType::Uint(32),
            Self::Int64 => ElementType::Int(64),
            Self::UInt64 => ElementType::Uint(64),
            Self::Float16 => ElementType::Float(16),
        }
    }

    /// The NetCDF type an array-model element type is: the inverse of
    /// [`Self::element_type`]. `Float(16)` maps to [`Self::Float16`], the half
    /// HDF5 stores. `None` otherwise for one NetCDF has no name for — a width
    /// it does not define, or a type the model keeps only as a spelling.
    pub fn from_element_type(element_type: &fieldglass_core::array::ElementType) -> Option<Self> {
        use fieldglass_core::array::ElementType;
        Some(match element_type {
            ElementType::Int(8) => Self::Byte,
            ElementType::Text => Self::Char,
            ElementType::Int(16) => Self::Short,
            ElementType::Int(32) => Self::Int,
            ElementType::Float(32) => Self::Float,
            ElementType::Float(64) => Self::Double,
            ElementType::Uint(8) => Self::UByte,
            ElementType::Uint(16) => Self::UShort,
            ElementType::Uint(32) => Self::UInt,
            ElementType::Int(64) => Self::Int64,
            ElementType::Uint(64) => Self::UInt64,
            ElementType::Float(16) => Self::Float16,
            _ => return None,
        })
    }

    /// Short canonical name used in attribute / variable display.
    pub fn name(self) -> &'static str {
        match self {
            Self::Byte => "byte",
            Self::Char => "char",
            Self::Short => "short",
            Self::Int => "int",
            Self::Float => "float",
            Self::Double => "double",
            Self::UByte => "ubyte",
            Self::UShort => "ushort",
            Self::UInt => "uint",
            Self::Int64 => "int64",
            Self::UInt64 => "uint64",
            Self::Float16 => "float16",
        }
    }

    /// Width in bytes of one element of this type on disk.
    fn element_size(self) -> usize {
        match self {
            Self::Byte | Self::UByte | Self::Char => 1,
            Self::Short | Self::UShort | Self::Float16 => 2,
            Self::Int | Self::UInt | Self::Float => 4,
            Self::Double | Self::Int64 | Self::UInt64 => 8,
        }
    }
}

/// A NetCDF dimension. `is_record == true` for the unlimited / record
/// dimension, which on disk is encoded with `dim_length == 0`.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassicDimension {
    /// The dimension's name as the header declares it.
    pub name: String,
    /// The dimension's length as the header declares it. For the record
    /// dimension this is the on-disk zero; its length at run time is
    /// [`ClassicHeader::numrecs`], which
    /// [`NetcdfReader::variable_shape`](crate::NetcdfReader::variable_shape) reads.
    pub length: u64,
    /// Whether this is the unlimited (record) dimension.
    pub is_record: bool,
}

/// A NetCDF attribute. The raw on-disk bytes are parsed into a single
/// human-readable string — for `Char` attributes this is the UTF-8 text;
/// for numeric types it's a comma-separated decimal list.
#[non_exhaustive]
#[derive(Debug, Clone)]
pub struct ClassicAttribute {
    /// The attribute's name as the header declares it.
    pub name: String,
    /// The attribute's declared external type.
    pub nc_type: NcType,
    /// Number of elements in the attribute's value.
    pub nelems: u64,
    /// Display value: UTF-8 for `Char`, decimal list for numeric types.
    pub value: String,
    /// Every element decoded to `f64` in native domain, in file order. Empty
    /// for `Char` attributes and for a numeric attribute that declares no
    /// elements. Kept alongside the display string so nothing that computes
    /// with an attribute — value decode reading a typed `_FillValue`, the CF
    /// unpack reading `valid_range` — parses it back out of the rendered
    /// decimal text, which for a `float` is the shortest form at 32-bit
    /// precision and so not the value the data is compared against once
    /// widened.
    pub values: Vec<f64>,
}

impl ClassicAttribute {
    /// The first element, widened to `f64`: how a scalar such as `_FillValue`
    /// is read. `None` for text and for an empty value.
    pub fn first_value(&self) -> Option<f64> {
        self.values.first().copied()
    }
}

/// A NetCDF variable. Attribute decoding is shared with global attributes.
/// `begin` and `vsize` come straight from the on-disk record; they locate the
/// variable's data for
/// [`NetcdfReader::decode_variable_raw`](crate::NetcdfReader::decode_variable_raw).
#[non_exhaustive]
#[derive(Debug, Clone)]
pub struct ClassicVariable {
    /// The variable's name as the header declares it.
    pub name: String,
    /// Indices into the parent header's `dimensions` list. May be empty
    /// (scalar variable).
    pub dim_ids: Vec<u32>,
    /// The variable's declared external type.
    pub nc_type: NcType,
    /// Every attribute on the variable, in header order.
    pub attributes: Vec<ClassicAttribute>,
    /// On-disk size in bytes of the variable's data, padded to a 4-byte
    /// boundary — for a record variable, of one record's slab. As the header
    /// states it: the spec calls the field redundant, a lone record variable's
    /// records are not padded although this is, and CDF-1 and CDF-2 store
    /// `2^32 - 1` for a variable too large for the field. So value decode
    /// computes every size from the shape and type and does not read this.
    pub vsize: u64,
    /// Byte offset of the variable's data from the start of the file.
    pub begin: u64,
    /// Where the header writes `begin`, the byte a decode that finds the
    /// variable's data past the end of the file (#2443), inside the header
    /// (#2447), or out of place among the fixed data and the records (#2453),
    /// is placed at. A `u32`, which every header offset fits (a
    /// header is at most [`MAX_HEADER_BYTES`]), so on 64-bit targets the
    /// struct keeps its size: it sits in the padding after `nc_type`. 0 in a
    /// variable built rather than parsed, which also tells such a header
    /// from a parsed one, whose fields all lie past the magic.
    pub(crate) begin_at: u32,
}

impl ClassicVariable {
    /// Typed `_FillValue` (first element, widened to `f64`) when the variable
    /// declares one, as stated. Value decode reports points equal to this as
    /// `None`, matching how `libnetcdf` masks fills. On a variable read as
    /// unsigned, by `_Unsigned = "true"` or as a `byte` whose valid range is
    /// one of unsigned bytes, a value stated past the signed range, such as
    /// 65535 on a `short` or 255 on a byte, masks the stored value whose
    /// bits it is, -1, instead (#2550, #2596). On a `float`, a value that is
    /// no `float`, such as a `double` 1e20, masks the nearest `float`
    /// (#2700). Returns `None` when no
    /// `_FillValue` attribute is present. Value decode then masks the type's
    /// netCDF default fill in its place, except for a one-byte type, and
    /// does so too when the `_FillValue` is no value of the type and not
    /// one a `float` takes as its nearest (#2496). A
    /// variable that states `_Unsigned = "true"` has its stored type's
    /// masked, -32767 in a `short`, which reads as 32769 (#2612).
    pub fn fill_value(&self) -> Option<f64> {
        self.attributes
            .iter()
            .find(|a| a.name == "_FillValue")
            .and_then(ClassicAttribute::first_value)
    }

    /// The sentinel values the variable's attributes declare: the `_FillValue`
    /// and the CF `missing_value` attribute, each contributing its typed first
    /// element, in that order. Value decode masks a point equal to either, as
    /// `libnetcdf`'s tools do, and with no `_FillValue`, or one that is no
    /// value of the variable's type, it masks the type's default fill in its
    /// place (#2496), which this does not list; for a variable that states
    /// `_Unsigned = "true"` that is its stored type's (#2612). These are the
    /// values as stated: one
    /// that an `_Unsigned` variable, or a byte read as unsigned by its
    /// valid range, states past the signed range masks the stored value it
    /// stands for (#2550, #2596), and one on a `float` that is no `float`
    /// masks the nearest `float`, which a `_FillValue` so read is used as
    /// rather than the default fill (#2700). Value decode masks every entry
    /// of a multi-valued `missing_value`, of which this lists the first
    /// (#2782). Empty when the variable declares
    /// neither.
    pub fn missing_sentinels(&self) -> Vec<f64> {
        ["_FillValue", "missing_value"]
            .into_iter()
            .filter_map(|name| self.attributes.iter().find(|a| a.name == name))
            .filter_map(ClassicAttribute::first_value)
            .collect()
    }

    /// Every value value decode masks to `None`, by [`Masked::of_variable`]
    /// over this variable's attributes.
    pub(crate) fn masked_values(&self) -> Masked {
        Masked::of_variable(
            self.nc_type,
            self.attributes.iter().map(|a| MaskSource {
                name: &a.name,
                nc_type: a.nc_type,
                values: &a.values,
                display: &a.value,
            }),
        )
    }
}

/// One attribute as [`Masked::of_variable`] reads it: its name and type, its
/// elements widened to `f64`, and its display text.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MaskSource<'a> {
    pub(crate) name: &'a str,
    pub(crate) nc_type: NcType,
    pub(crate) values: &'a [f64],
    pub(crate) display: &'a str,
}

impl MaskSource<'_> {
    /// Every element, widened to `f64`, with the integer it is exactly, when
    /// it is one.
    ///
    /// For an integer attribute the integer is read from its display text,
    /// which [`render_numeric_values`] writes from the stored bytes as the
    /// type's own decimal, so it holds a 64-bit value that `f64` cannot.
    /// `a_64_bit_attributes_display_text_is_its_exact_integer` pins that
    /// dependency. A float attribute's element is an integer when it is a
    /// whole number, as NumPy casts it.
    ///
    /// A `_FillValue` or `missing_value` stated as text gives the numbers
    /// core's CF rule reads it as, when it reads it
    /// ([`fieldglass_core::array::cf_text_numbers`], #2719), so the decode
    /// masks what the rule masks. Each is the `f64` its text reads as, and
    /// the integer its text states, or failing that the whole number the
    /// `f64` is, so a 64-bit sentinel no `f64` holds masks itself and not
    /// its neighbor. The text is an `NC_CHAR` or an `NC_STRING` attribute,
    /// each of which a listing gives as `Char`. (A `char` variable, whose
    /// `_FillValue` is text of its type, has no values decoded.)
    fn entries(self) -> impl Iterator<Item = (f64, Option<i128>)> {
        // Every finite `f64` below 2^127 in magnitude converts exactly.
        let whole_of = |value: f64| {
            (value.is_finite() && value.fract() == 0.0 && value.abs() < 1.7e38)
                .then_some(value as i128)
        };
        let stated_as_text = if self.nc_type == NcType::Char {
            fieldglass_core::array::cf_text_numbers(self.name, self.display).unwrap_or_default()
        } else {
            Vec::new()
        };
        let integer = !matches!(
            self.nc_type,
            NcType::Float | NcType::Double | NcType::Float16 | NcType::Char
        );
        let mut text = integer.then(|| self.display.split(','));
        self.values
            .iter()
            .map(move |&value| {
                let parsed = text
                    .as_mut()
                    .and_then(|text| text.next()?.trim().parse::<i128>().ok());
                (value, parsed.or_else(|| whole_of(value)))
            })
            .chain(
                stated_as_text
                    .into_iter()
                    .map(move |(value, whole)| (value, whole.or_else(|| whole_of(value)))),
            )
    }
}

/// Whether a sentinel, `value` and the integer it is exactly (`whole`), is
/// a value of `nc_type`: what netCDF4-python asks before it uses a
/// `_FillValue` ("cannot be safely cast" otherwise), and what netCDF-C's
/// conversion of the attribute to the variable's type refuses as out of
/// range (#2496). An integer type takes an integer in its range; a `float`
/// takes a value that is the same once narrowed; a `double` and a half take
/// any.
fn fits(nc_type: NcType, value: f64, whole: Option<i128>) -> bool {
    let within = |low: i128, high: i128| whole.is_some_and(|w| (low..=high).contains(&w));
    match nc_type {
        NcType::Byte => within(i8::MIN.into(), i8::MAX.into()),
        NcType::UByte => within(0, u8::MAX.into()),
        NcType::Char => false,
        NcType::Short => within(i16::MIN.into(), i16::MAX.into()),
        NcType::UShort => within(0, u16::MAX.into()),
        NcType::Int => within(i32::MIN.into(), i32::MAX.into()),
        NcType::UInt => within(0, u32::MAX.into()),
        NcType::Int64 => within(i64::MIN.into(), i64::MAX.into()),
        NcType::UInt64 => within(0, u64::MAX.into()),
        NcType::Float => value.is_nan() || f64::from(value as f32) == value,
        NcType::Double | NcType::Float16 => true,
    }
}

/// A sentinel, `value` and the integer it is exactly, as a value of
/// `nc_type`: itself when it [`fits`], and on a `float` one that does not,
/// the nearest `float`, as the CF rule reads it
/// ([`fieldglass_core::array::narrowed_sentinel`], #2700). `None` for any
/// other, such as a `double` 1e-46 or 1e40 on a `float`, which rounds to
/// zero or past the type's range, or 0.5 on an integer.
fn in_type(nc_type: NcType, (value, whole): (f64, Option<i128>)) -> Option<(f64, Option<i128>)> {
    if fits(nc_type, value, whole) {
        return Some((value, whole));
    }
    // Only a `float` narrows, and a `float` is no 64-bit integer, whose
    // integer alone is read.
    fieldglass_core::array::narrowed_sentinel(&nc_type.element_type(), value)
        .map(|narrowed| (narrowed, None))
}

/// The default fill a variable of type `nc_type` with no usable
/// `_FillValue` has masked, [`NcType::assumed_missing`], with the exact
/// 64-bit fills netCDF-C defines (`NC_FILL_INT64`, `NC_FILL_UINT64`).
fn assumed(nc_type: NcType) -> Option<(f64, Option<i128>)> {
    let value = nc_type.assumed_missing()?;
    let whole = match nc_type {
        NcType::Int64 => Some(-9_223_372_036_854_775_806),
        NcType::UInt64 => Some(18_446_744_073_709_551_614),
        _ => (value.fract() == 0.0).then_some(value as i128),
    };
    Some((value, whole))
}

/// [`assumed`] as a finding shows it: an integer type's in its digits,
/// exact at 64 bits, and a float's as the shortest text that reads back as
/// that float (`9.96921e36` for a `float`).
pub(crate) fn assumed_shown(nc_type: NcType) -> Option<String> {
    let (value, whole) = assumed(nc_type)?;
    Some(match (nc_type, whole) {
        (NcType::Float, _) => format!("{:?}", value as f32),
        (NcType::Double, _) => format!("{value:?}"),
        (_, Some(whole)) => whole.to_string(),
        _ => format!("{value:?}"),
    })
}

/// The width in bits of a signed integer type, which `_Unsigned` can turn
/// unsigned (#2550). `None` for every other type.
pub(crate) fn unsigned_width(nc_type: NcType) -> Option<u32> {
    match nc_type {
        NcType::Byte => Some(8),
        NcType::Short => Some(16),
        NcType::Int => Some(32),
        NcType::Int64 => Some(64),
        _ => None,
    }
}

/// Why a signed integer variable's values are read as unsigned, so that a
/// `_FillValue` or `missing_value` stated past the signed range is taken as
/// the stored value it stands for ([`as_stored`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnsignedRead {
    /// It states `_Unsigned = "true"` (#2550), and is this many bits wide.
    Flag(u32),
    /// A `byte` with no `_Unsigned` whose valid range is one of unsigned
    /// bytes, which the NUG lets it state "to specify the intended range"
    /// ([`fieldglass_core::array::nug_unsigned_byte_range`], #2570, #2596).
    ByteRange,
}

impl UnsignedRead {
    /// How a variable of `nc_type` is read, from the text of its
    /// `_Unsigned` attribute, `""` for one that is not text, `None` with
    /// none, and `numbers`, an attribute's numbers by name (empty when it is
    /// absent or not numeric). `None` for a variable read as signed.
    pub(crate) fn of<'a>(
        nc_type: NcType,
        unsigned: Option<&str>,
        numbers: impl Fn(&str) -> &'a [f64],
    ) -> Option<Self> {
        match unsigned {
            Some(text) if fieldglass_core::array::states_unsigned(text) => {
                unsigned_width(nc_type).map(Self::Flag)
            }
            Some(_) => None,
            None => (nc_type == NcType::Byte
                && fieldglass_core::array::nug_unsigned_byte_range(
                    numbers("valid_range"),
                    numbers("valid_min"),
                    numbers("valid_max"),
                ))
            .then_some(Self::ByteRange),
        }
    }

    /// The width in bits of the stored type.
    pub(crate) fn width(self) -> u32 {
        match self {
            Self::Flag(width) => width,
            Self::ByteRange => 8,
        }
    }
}

/// A sentinel of a variable of `width` bits read as unsigned
/// ([`UnsignedRead`]) as the signed value its bits are stored as: a value of
/// the unsigned type past the signed range, such as 65535 on a `short` or
/// 255 on a byte, is that range's two's complement (-1). Every other sentinel, and every sentinel of a variable
/// read as signed (`width` `None`), is kept as it is.
///
/// This is a repair: the attribute is no value of the variable's type, and
/// netCDF4-python does not use it. Each one is reported as a finding
/// ([`UNSIGNED_SENTINEL`](fieldglass_core::array::UNSIGNED_SENTINEL)). The
/// rule is core's ([`unsigned_sentinel_stored`]), so the CF rule and the
/// finding read each entry as this does: only up to 32 bits, where every
/// such value is an exact `f64`, and so is the integer it is, so the two
/// agree; a 64-bit one is not used, as netCDF4-python does not use it.
fn as_stored(width: Option<u32>, (value, whole): (f64, Option<i128>)) -> (f64, Option<i128>) {
    let stored = width
        .and_then(|w| u8::try_from(w).ok())
        .and_then(|w| unsigned_sentinel_stored(&ElementType::Int(w), value));
    match stored {
        // A whole number below 2^32 in magnitude, so exact as an integer.
        Some(stored) => (stored, Some(stored as i128)),
        None => (value, whole),
    }
}

/// Whether `nc_type` is a 64-bit integer, whose values an `f64` does not
/// hold exactly.
pub(crate) fn is_wide_integer(nc_type: NcType) -> bool {
    matches!(nc_type, NcType::Int64 | NcType::UInt64)
}

/// The values a value decode masks to `None` (#2496).
///
/// For every type but the 64-bit integers: two slots compared without a
/// branch, a fill (the `_FillValue`, or the type's default fill in its
/// place) and the first `missing_value`, an absent one held as `NaN`, which
/// equals nothing. The per-element test is the same two comparisons
/// whatever a variable declares. Every further sentinel, the later entries
/// of a multi-valued `missing_value` or `_FillValue`, is held in `rest`,
/// which a decode applies to each slab once it is decoded
/// ([`Self::mask_rest`]), so the raw read masks every entry the CF rule of
/// the physical read masks (#2782). Building it allocates only for such a
/// variable. A `NaN` sentinel on a floating-point variable is held apart, as
/// `nan`, and masks every `NaN` cell in the same pass, as the CF rule and
/// netCDF4-python mask it (#1980, #2788): no `NaN` equals another, so under
/// `==` alone it would mask nothing.
///
/// A 64-bit integer variable is compared in its own domain, by
/// [`contains_bits`](Self::contains_bits): widened to `f64`, `i64::MIN`,
/// the value above it and `NC_FILL_INT64` are one number, and
/// netCDF4-python masks only the fill. Its sentinels are held as
/// two's-complement bits, and they are every one a CF unpack would mask:
/// every `_FillValue` and every `missing_value` entry that is a value of
/// the type. The CF unpack of such a variable then masks none again in
/// `f64` ([`crate::geometry::cf_rule`]).
#[derive(Debug, Clone)]
pub(crate) struct Masked {
    values: [f64; 2],
    /// The sentinels past the two `values`, none of them `NaN`, `-0.0` or
    /// equal to one of `values`, sorted and each once; empty for a 64-bit
    /// integer.
    rest: Vec<f64>,
    /// Whether a sentinel is `NaN`, on a floating-point variable, so every
    /// `NaN` cell is masked.
    nan: bool,
    /// A 64-bit integer's sentinels, ascending and each once, so a long
    /// list is searched rather than scanned (#2789).
    bits: Vec<u64>,
}

impl Masked {
    /// Every attribute [`Self::of_variable`] reads, so a reader that looks
    /// attributes up by name can read these and no others (#2615).
    pub(crate) const ATTRIBUTES: [&'static str; 6] = [
        "_FillValue",
        "missing_value",
        "_Unsigned",
        "valid_range",
        "valid_min",
        "valid_max",
    ];

    /// Nothing masked.
    #[cfg(test)]
    pub(crate) const NONE: Self = Self {
        values: [f64::NAN; 2],
        rest: Vec::new(),
        nan: false,
        bits: Vec::new(),
    };

    /// The mask of a variable of type `nc_type` with `attributes`.
    ///
    /// The fill is the first `_FillValue` when it is a value of the type
    /// ([`fits`]), and otherwise, or with none, the type's default fill
    /// ([`NcType::assumed_missing`], none for a one-byte type), which is
    /// what netCDF4-python and `ncdump` mask. A `_FillValue` of another
    /// type that is a value of this one, such as an `int` fill on an
    /// `int64`, is used. Every `missing_value` entry is masked whatever it
    /// is, and so is every `_FillValue` entry after the first, each read as
    /// the first `missing_value` is (#2782).
    /// On a `float`, a `_FillValue` or `missing_value` that is no `float`,
    /// such as a `double` 1e20, is the nearest `float` ([`in_type`], #2700),
    /// as the conventions give a sentinel the type of its variable; one
    /// that rounds to zero or past the `float` range is not, so such a
    /// `_FillValue` gives way to the default fill. netCDF4-python 1.7.4
    /// uses neither ("cannot be safely cast"), and xarray 2026.12.0 masks
    /// the nearest `float`.
    ///
    /// A signed integer variable that states `_Unsigned = "true"` holds
    /// unsigned values in its bits (#2550). Its default fill is the stored
    /// type's, masked as the bits it is stored as, so the unsigned value
    /// 32769 in a `short` (#2612). The netCDF library pre-fills a cell
    /// nobody wrote with `NC_FILL_SHORT` whatever `_Unsigned` says, and the
    /// conventions call that fill the value "returned when reading values
    /// that were never written"; `_Unsigned` changes how the bits are read,
    /// not which bits mark a cell unwritten. netCDF4-python 1.7.6 masks it
    /// so (Unidata/netcdf4-python#1547), and `ncdump`, which reads the
    /// signed codes, prints it as fill; netCDF4-python 1.7.5.1 and earlier
    /// mask none, and netCDF-Java masks the unsigned type's default (65535)
    /// instead, which an unwritten cell never holds. The fixtures' NOTICE.md
    /// records the evidence. A byte has no default fill masked either way.
    /// A sentinel stated as a value of the
    /// unsigned type past the signed range, such as 65535 on a `short`, is
    /// taken as that unsigned value and compared as the stored bits it is,
    /// up to 32 bits ([`as_stored`]). So is one from 128 to 255 on a `byte`
    /// with no `_Unsigned` read as unsigned because its valid range is one
    /// of unsigned bytes ([`UnsignedRead::ByteRange`], #2596), as the CF
    /// rule reads its values and bounds.
    pub(crate) fn of_variable<'a>(
        nc_type: NcType,
        attributes: impl Iterator<Item = MaskSource<'a>> + Clone,
    ) -> Self {
        let named = |name: &str| {
            debug_assert!(
                Self::ATTRIBUTES.contains(&name),
                "{name} is read for the mask and missing from `Masked::ATTRIBUTES`"
            );
            attributes.clone().find(|a| a.name == name)
        };
        let (fill, missing) = (named("_FillValue"), named("missing_value"));
        // A numeric `_Unsigned` displays as a number, never `true`. A text
        // bound has no values, as the view reads it.
        let read = UnsignedRead::of(nc_type, named("_Unsigned").map(|a| a.display), |name| {
            named(name).map_or(&[][..], |a| a.values)
        });
        let unsigned = read.map(UnsignedRead::width);
        let stored = |entry: (f64, Option<i128>)| as_stored(unsigned, entry);
        let declared = fill
            .and_then(|a| a.entries().next())
            .map(stored)
            .and_then(|entry| in_type(nc_type, entry));
        // The stored type's default fill, `_Unsigned` or not; a byte has
        // none.
        let fill_value = declared.or_else(|| assumed(nc_type));
        // Every sentinel but the fill: the `missing_value` entries, then any
        // `_FillValue` entries after the first, which the CF rule masks too.
        let rest = fill
            .into_iter()
            .flat_map(|a| a.entries().skip(1))
            .chain(missing.into_iter().flat_map(MaskSource::entries))
            .map(stored);
        if !is_wide_integer(nc_type) {
            // A `NaN` is held as `nan`, never in `values` or `rest`; an
            // integer cell is never `NaN`, so there it is left out.
            let mut nan = fill_value.is_some_and(|(value, _)| value.is_nan());
            let mut values = rest
                .map(|entry| in_type(nc_type, entry).unwrap_or(entry).0)
                .filter(|value| {
                    nan |= value.is_nan();
                    !value.is_nan()
                });
            let pair = [
                fill_value.map_or(f64::NAN, |(value, _)| value),
                values.next().unwrap_or(f64::NAN),
            ];
            // Sorted, so a crafted attribute of a million entries costs a
            // search per cell, not a million compares. `-0.0` is held as
            // `0.0`, which `==` takes it for and `total_cmp` does not.
            let mut rest: Vec<f64> = values
                .filter(|value| !pair.contains(value))
                .map(|value| value + 0.0)
                .collect();
            rest.sort_unstable_by(f64::total_cmp);
            rest.dedup();
            let floating = matches!(nc_type, NcType::Float | NcType::Double | NcType::Float16);
            return Self {
                values: pair,
                rest,
                nan: nan && floating,
                bits: Vec::new(),
            };
        }
        let bits = |whole: i128| match nc_type {
            NcType::Int64 => i64::try_from(whole).ok().map(|v| v as u64),
            _ => u64::try_from(whole).ok(),
        };
        let mut bits: Vec<u64> = fill_value
            .into_iter()
            .chain(rest)
            .filter_map(|(_, whole)| bits(whole?))
            .collect();
        bits.sort_unstable();
        bits.dedup();
        Self {
            values: [f64::NAN; 2],
            rest: Vec::new(),
            nan: false,
            bits,
        }
    }

    /// Whether `value` is one of the two sentinels a decode compares each
    /// element with, for a variable that is not a 64-bit integer. The rest
    /// are [`Self::mask_rest`]'s.
    #[inline(always)]
    pub(crate) fn in_pair(&self, value: f64) -> bool {
        (value == self.values[0]) | (value == self.values[1])
    }

    /// Whether `value` is masked, for a variable that is not a 64-bit
    /// integer.
    pub(crate) fn contains(&self, value: f64) -> bool {
        self.in_pair(value) || self.in_rest(value)
    }

    /// Whether `value` is one of the further sentinels, or `NaN` when a
    /// sentinel is.
    fn in_rest(&self, value: f64) -> bool {
        (self.nan && value.is_nan())
            || self
                .rest
                .binary_search_by(|held| held.total_cmp(&(value + 0.0)))
                .is_ok()
    }

    /// Mask each value in `decoded`, which a decode has already masked by
    /// [`Self::in_pair`], that equals a further sentinel, or is `NaN` when a
    /// sentinel is. The common variable has neither, so this costs it one
    /// test per slab, not one per element.
    pub(crate) fn mask_rest(&self, decoded: &mut [Option<f64>]) {
        if self.rest.is_empty() && !self.nan {
            return;
        }
        for cell in decoded {
            if cell.is_some_and(|value| self.in_rest(value)) {
                *cell = None;
            }
        }
    }

    /// Whether a 64-bit integer element, as its two's-complement `bits`, is
    /// masked. A search, so a crafted attribute of a million entries costs
    /// a search per element, not a million compares (#2789). A scan of the
    /// usual one or two is a little faster, but a branch between the two
    /// slowed the decode loop of every other type, which this is inlined
    /// into.
    #[inline(always)]
    pub(crate) fn contains_bits(&self, bits: u64) -> bool {
        self.bits.binary_search(&bits).is_ok()
    }

    /// Whether the default fill of `nc_type`, the variable's own type, is
    /// masked: what a read past a dataset's extent with no fill of its own
    /// asks (#2433).
    pub(crate) fn masks_default(&self, nc_type: NcType) -> bool {
        match nc_type {
            NcType::Int64 => self.contains_bits(-9_223_372_036_854_775_806_i64 as u64),
            NcType::UInt64 => self.contains_bits(18_446_744_073_709_551_614),
            _ => nc_type.default_fill().is_some_and(|v| self.contains(v)),
        }
    }
}

/// Top-level on-disk header for a NetCDF classic / 64-bit / CDF-5 file.
#[non_exhaustive]
#[derive(Clone)]
pub struct ClassicHeader {
    /// Which of the three classic layouts the magic declared.
    pub version: ClassicVersion,
    /// Number of records in the unlimited dimension. For a STREAMING header
    /// (`numrecs` with every bit set, an indeterminate count) the parser
    /// stores the whole records the file's size holds instead (#1008), so a
    /// parsed header always has `Some`. `None` is read as 0 records.
    pub numrecs: Option<u64>,
    /// Every dimension, in header order — the order `dim_ids` indexes into.
    pub dimensions: Vec<ClassicDimension>,
    /// The file-level attributes, in header order.
    pub global_attributes: Vec<ClassicAttribute>,
    /// Every variable, in header order.
    pub variables: Vec<ClassicVariable>,
    /// What every read asks of the header as a whole, worked out on the
    /// first read that asks (#2504).
    pub(crate) layout: HeaderLayout,
}

/// Written rather than derived, so the layout worked out for reads is not
/// printed: it is the header's own fields, read again.
impl std::fmt::Debug for ClassicHeader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClassicHeader")
            .field("version", &self.version)
            .field("numrecs", &self.numrecs)
            .field("dimensions", &self.dimensions)
            .field("global_attributes", &self.global_attributes)
            .field("variables", &self.variables)
            .finish()
    }
}

/// What a read of one variable asks of the whole header: where it ends
/// ([`header_end`]), where the fixed data and the records split
/// ([`data_split`]) and `recsize` ([`record_size`]). Each walks every
/// variable, so worked out for each read they made a listing that reads a
/// coordinate per variable quadratic in the variables' number (#2504). So
/// each is worked out once, on the first read that asks, and kept.
///
/// Only a header that is no longer changed fills it. The parse sets
/// `numrecs` after it has counted a STREAMING file's records, so that count
/// works the split and `recsize`, which depend on `numrecs`, out afresh
/// ([`streaming_record_count`]); the header's end does not depend on it.
#[derive(Clone, Default)]
pub(crate) struct HeaderLayout {
    /// [`header_end`], which reads no `numrecs`.
    end: std::sync::OnceLock<Option<u64>>,
    /// [`data_split`] for the file size it was first asked with.
    split: std::sync::OnceLock<(Option<u64>, Option<DataSplit>)>,
    /// [`record_size`], or `None` when it is an error, which is then worked
    /// out again to be returned.
    recsize: std::sync::OnceLock<Option<u64>>,
}

/// Where a classic header writes `numrecs`: right after the 4-byte magic.
const NUMRECS_AT: u64 = 4;

/// Tag values for component lists in the header.
const NC_DIMENSION: u32 = 0x0A;
const NC_VARIABLE: u32 = 0x0B;
const NC_ATTRIBUTE: u32 = 0x0C;

/// Hard cap on a variable's dimensionality, past which the header is treated
/// as corrupt.
///
/// The format sets no maximum, but netCDF-C refuses a variable of more than
/// `NC_MAX_VAR_DIMS` (1,024) dimensions when it reads a header
/// (`v1h_get_NC_var`, `NC_EMAXDIMS`), so no header the reference library
/// reads reaches this cap (#2508).
pub(crate) const MAX_VAR_DIMS: u64 = 4096;

#[cfg(test)]
/// The most elements `decode_variable_raw` will read for one variable of any
/// type, guarding against a corrupt header that declares a huge shape. This
/// bounds value decode only — header metadata (names, dims, attributes) is
/// capped separately (see [`MAX_NAME_LEN`], [`MAX_VAR_DIMS`]).
///
/// The read itself is bounded in bytes, by
/// [`fieldglass_core::whole_variable_read_bytes`]: a wider type is refused at a
/// smaller count than this, which is the count for a one-byte type (#847).
///
/// An alias of [`fieldglass_core::MAX_VARIABLE_ELEMENTS`] and deliberately
/// **not** of `MAX_FIELD_POINTS`: this is a whole variable, every record and
/// dimension of it, which is routinely an order of magnitude larger than any one
/// slice a viewer draws. It used to say it matched the GRIB2 decode cap, and it
/// did — but that cap was a *grid* cap that had drifted to this number, so the
/// two agreed by accident rather than by concept (#707).
pub(crate) const MAX_VAR_ELEMENTS: usize = fieldglass_core::MAX_VARIABLE_ELEMENTS;

/// Hard cap on the byte length of a single `name` field (variable, dimension,
/// or attribute). Bounding to a constant, rather than the whole file size,
/// keeps a small but malicious header from forcing a large allocation per name.
///
/// The format sets no maximum and libnetcdf reads a name this long, so a
/// name past the cap is a limit of this reader, which says the file may be
/// fine or damaged ([`ArrayError::ListingMayBeTooLarge`], #2508). A name
/// longer than the file is damage.
pub(crate) const MAX_NAME_LEN: u64 = 1 << 20; // 1 MiB

/// The most bytes a classic header may span: its dimensions, attributes and
/// variable records together (#950).
///
/// Every count and length in the header is also checked against the file's
/// size, but over a source read by range that size is what the host declares,
/// not memory anyone holds. A header claiming one attribute as large as a
/// declared terabyte would otherwise be fetched in one read at open, and then
/// widened: a one-byte attribute value becomes an `f64` per element and a
/// rendered string. 16 MiB bounds that at open to a few hundred megabytes in
/// the worst case, and is thousands of times any real header, which is
/// kilobytes even with a long `history`.
///
/// A policy cap, not a format limit: a valid file could pass it, so passing it
/// is [`ArrayError::ListingMayBeTooLarge`](fieldglass_core::array::ArrayError)
/// rather than a parse error. The header's length follows from counts and
/// lengths the header states, which a damaged field states as readily as a
/// large valid one, so the refusal says the file may be fine or may be
/// damaged (#2472).
pub(crate) const MAX_HEADER_BYTES: u64 = 16 << 20;

#[cfg(test)]
/// Parse a NetCDF classic header from the start of `bytes`. Stops walking
/// after `var_list`; the rest of the file is variable data, which we ignore.
///
/// One exception: a STREAMING file (`numrecs` with every bit set) gets its
/// record count from the length of `bytes` (#1008), so pass the whole file.
/// Given only the header, such a file reports 0 records.
pub(crate) fn parse_header(bytes: &[u8]) -> Result<ClassicHeader, FieldglassError> {
    parse_header_from(bytes)
}

#[cfg(test)]
/// [`parse_header`] through a [`ByteSource`]: reads the header and nothing
/// after it (#950).
///
/// The header's length is in no field ahead of it, so it is read in growing
/// windows (see [`FileCursor`]) and costs a few reads of under twice its own
/// length. The variables' data, which is most of a file, is read only when a
/// variable or a region of one is decoded. A STREAMING file's record count
/// comes from `source.size()`, as [`parse_header`]'s does from its slice.
pub(crate) fn parse_header_from<S: ByteSource + ?Sized>(
    source: &S,
) -> Result<ClassicHeader, FieldglassError> {
    walk_header(Parser::new(source)?, source)
}

/// [`parse_header_from`] for a caller that does not yet know the file is
/// classic. `Err` carries the file's first bytes, the header's whole first
/// window ([`FIRST_WINDOW_BYTES`], or the whole file when it is shorter),
/// when they are not a classic magic, found without a request beyond that
/// window (#999). An HDF5 probe reads its superblock from them when they
/// hold it (#2552).
pub(crate) fn try_parse_header_from<S: ByteSource + ?Sized>(
    source: &S,
) -> Result<Result<ClassicHeader, Vec<u8>>, FieldglassError> {
    match Parser::start(source)? {
        Ok(p) => walk_header(p, source).map(Ok),
        Err(head) => Ok(Err(head)),
    }
}

fn walk_header<S: ByteSource + ?Sized>(
    mut p: Parser<'_, S>,
    source: &S,
) -> Result<ClassicHeader, FieldglassError> {
    // numrecs follows the 4-byte magic.
    let numrecs = p.read_numrecs()?;

    let dimensions = p.read_dim_list()?;
    let global_attributes = p.read_att_list()?;
    let variables = p.read_var_list(dimensions.len())?;

    let mut header = ClassicHeader {
        version: p.version,
        numrecs,
        dimensions,
        global_attributes,
        variables,
        layout: HeaderLayout::default(),
    };
    if header.numrecs.is_none() {
        header.numrecs = Some(streaming_record_count(&header, source.size()));
    }
    Ok(header)
}

/// The record count of a STREAMING file: the whole records its size holds
/// (#1008).
///
/// STREAMING (`numrecs` with every bit set) is the format's indeterminate
/// record count, written by a file still being appended to. The specification
/// leaves the count to "other means, such as ... computing the current number
/// of records from the file length and other information in the header". The
/// record data starts at the lowest `begin` of the record variables (of those
/// in place, past the header and the fixed data, #2447, #2453) and is
/// `recsize` per record, so the count is the bytes from there to the end of
/// the file over `recsize`, rounded down. A last record cut short by an
/// interrupted write is not counted, and nothing of it is read. netCDF-Java
/// infers the count the same way (`N3header`). When the record variable
/// that comes first in each record is the one out of place, the records are
/// taken to start at the next one's `begin`, as the header no longer says
/// where they start, and the last whole record can go uncounted.
///
/// No record variables, a `recsize` of 0, or one that overflows (which every
/// read of a record variable refuses anyway) is 0 records, so the fixed
/// variables still read. The count is never more than the file holds, so the
/// record reads' checks against the source's size (#1000) hold by
/// construction for a well-formed header.
fn streaming_record_count(header: &ClassicHeader, file_size: u64) -> u64 {
    // Worked out afresh rather than kept: `numrecs` is set from this, and
    // both depend on it.
    let start = records_start_by(header, Some(file_size), split_data);
    match (start, measure_record_size(header)) {
        (Some(start), Ok(recsize)) if recsize > 0 => file_size.saturating_sub(start) / recsize,
        _ => 0,
    }
}

/// The offset where a parsed header ends: the byte after the last variable's
/// `begin`, which is the last field of the header (`var_list` is its last
/// list, and `begin` each entry's last field). `None` for a header built
/// rather than parsed, whose variables do not know where their `begin` is,
/// and for one with no variables, which has no data to place.
fn header_end(header: &ClassicHeader) -> Option<u64> {
    *header.layout.end.get_or_init(|| {
        let last = header
            .variables
            .iter()
            .map(|v| v.begin_at)
            .max()
            .filter(|&at| at > 0)?;
        let width = match header.version.offset_width() {
            FieldWidth::Four => 4,
            FieldWidth::Eight => 8,
        };
        Some(u64::from(last) + width)
    })
}

/// Whether `var`'s `begin` lies inside the header that ends at `end` (#2447).
/// The format puts every variable's data after the header, so such a `begin`
/// is wrong, and reading there would read header bytes as values.
fn begins_in_header(end: u64, var: &ClassicVariable) -> bool {
    var.begin < end
}

/// Where the fixed variables' data ends and the records start, judged from
/// the `begin`s (#2453).
///
/// The format lays out every fixed variable's data after the header, and
/// every record after all of it, each record variable's slab inside one
/// record. Here `at` is the offset that splits them: a record variable whose
/// `begin` is below it or whose slab does not fit in the record that starts
/// at `records_start`, or a fixed variable whose data runs past it, is out
/// of place, and is refused when it is read.
#[derive(Clone, Copy)]
struct DataSplit {
    /// No record starts below this offset.
    at: u64,
    /// The end of the fixed data in place, padded: the highest end at or
    /// below `at`.
    fixed_end: Option<u64>,
    /// The lowest `begin` of a record variable at or above `at`.
    records_start: Option<u64>,
    /// `recsize`, when it can be computed and is not 0.
    recsize: Option<u64>,
}

/// The bytes of data that the dimensions `dim_ids` of `var` give, as the
/// decode computes them: a fixed variable's whole data, or with the record
/// dimension left out, one record's slab. `None` when a dimension is
/// missing or the count overflows a `u64`, which the decode refuses for its
/// own reasons.
fn data_bytes(header: &ClassicHeader, var: &ClassicVariable, dim_ids: &[u32]) -> Option<u64> {
    let numrecs = header.numrecs.unwrap_or(0);
    let mut count = Some(1u64);
    let mut empty = false;
    for &dim_id in dim_ids {
        let dim = header.dimensions.get(dim_id as usize)?;
        let len = if dim.is_record { numrecs } else { dim.length };
        empty |= len == 0;
        count = count.and_then(|c| c.checked_mul(len));
    }
    if empty {
        return Some(0);
    }
    layout::slab_bytes(count?, var.nc_type.element_size() as u64)
}

/// The bytes of one record of a record variable's data.
fn record_slab_bytes(header: &ClassicHeader, var: &ClassicVariable) -> Option<u64> {
    data_bytes(header, var, var.dim_ids.get(1..).unwrap_or_default())
}

/// Where a fixed variable's data ends, padded to 4 bytes as the format lays
/// it out, when the split is judged from it: it has data, its `begin` is
/// past the header that ends at `header_end`, and, with the file's size,
/// all of its data is in the file (the padding after the last fixed
/// variable need not be). A fixed variable that fails that reads nothing
/// or is refused by its own check, and its `begin` says nothing about where
/// the records are.
fn fixed_data_end(
    header: &ClassicHeader,
    var: &ClassicVariable,
    header_end: u64,
    file_size: Option<u64>,
) -> Option<u64> {
    if is_record_variable(header, var) || begins_in_header(header_end, var) {
        return None;
    }
    let len = data_bytes(header, var, &var.dim_ids).filter(|&len| len > 0)?;
    var.begin
        .checked_add(len)
        .filter(|&end| file_size.is_none_or(|size| end <= size))?
        .checked_next_multiple_of(4)
}

/// A count of set positions, by prefix (a Fenwick tree).
struct Counts(Vec<usize>);

impl Counts {
    fn add(&mut self, i: usize) {
        let mut i = i + 1;
        while let Some(slot) = self.0.get_mut(i - 1) {
            *slot += 1;
            i += i & i.wrapping_neg();
        }
    }

    /// How many positions below `end` are set.
    fn below(&self, end: usize) -> usize {
        let (mut i, mut n) = (end, 0);
        while i > 0 {
            n += self.0[i - 1];
            i &= i - 1;
        }
        n
    }
}

/// For each `k`, how many of the record variables from the `k`th on
/// (`records` is each one's `begin` and the end of its slab, sorted by
/// `begin`) have a slab that does not fit in a record of `recsize` bytes
/// starting at the `k`th `begin`. The record ends rise with `k`, so the
/// slabs that end past one are added in order of their ends, from the last
/// `k` down, and each count is a suffix of the tree: `O(n log n)`.
fn misfits(records: &[(u64, u128)], recsize: u64) -> Vec<usize> {
    let m = records.len();
    let mut by_end: Vec<usize> = (0..m).collect();
    by_end.sort_unstable_by_key(|&i| std::cmp::Reverse(records[i].1));
    let mut set = Counts(vec![0; m]);
    let mut next = by_end.iter().peekable();
    let mut out = vec![0; m];
    for k in (0..m).rev() {
        let record_end = u128::from(records[k].0) + u128::from(recsize);
        while let Some(&&i) = next.peek() {
            if records[i].1 <= record_end {
                break;
            }
            set.add(i);
            next.next();
        }
        out[k] = set.below(m) - set.below(k);
    }
    out
}

/// Split the fixed data from the records (#2453), or `None` for a header
/// built rather than parsed, or with no record variable whose `begin` is
/// past the header.
///
/// One wrong `begin` must not move the split so that the variables around
/// it are blamed. So the split is the offset that leaves the fewest
/// variables out of place: the fixed variables whose data ends past it,
/// the record variables whose `begin` is below it, and those whose slab
/// does not fit in the record that starts at the lowest record `begin` at
/// or above it. On a tie it is the offset that leaves the fewest fixed
/// variables out of place, so a record variable whose `begin` lies in the
/// fixed data is the one out of place, not the fixed variable whose data is
/// there, and then the lowest, so the records start where the fixed data
/// ends and a record variable past its record is the one out of place, not
/// the one at the start of the records. Only the `begin`s of
/// [`fixed_data_end`]'s fixed variables, and of record variables past the
/// header, take part. When as many record variables are wrong as right,
/// the count cannot tell them apart either, and the tie decides.
///
/// The candidates are the header's end, every fixed end and every record
/// `begin`, and each is counted with binary searches and [`misfits`], so a
/// header of `n` variables costs `O(n log n)`.
fn data_split(header: &ClassicHeader, file_size: Option<u64>) -> Option<DataSplit> {
    let (size, split) = header
        .layout
        .split
        .get_or_init(|| (file_size, split_data(header, file_size)));
    if *size == file_size {
        *split
    } else {
        split_data(header, file_size)
    }
}

/// [`data_split`], worked out from the header.
fn split_data(header: &ClassicHeader, file_size: Option<u64>) -> Option<DataSplit> {
    let header_end = header_end(header)?;
    let recsize = measure_record_size(header).ok().filter(|&r| r > 0);
    let mut records: Vec<(u64, u128)> = header
        .variables
        .iter()
        .filter(|v| is_record_variable(header, v) && !begins_in_header(header_end, v))
        .map(|v| {
            let len = record_slab_bytes(header, v).unwrap_or(0);
            (v.begin, u128::from(v.begin) + u128::from(len))
        })
        .collect();
    if records.is_empty() {
        return None;
    }
    let mut ends: Vec<u64> = header
        .variables
        .iter()
        .filter_map(|v| fixed_data_end(header, v, header_end, file_size))
        .collect();
    records.sort_unstable();
    ends.sort_unstable();
    let misfit = recsize.map_or_else(|| vec![0; records.len()], |r| misfits(&records, r));
    // The fixed variables, then the record variables, out of place.
    let out_of_place = |at: u64| {
        let k = records.partition_point(|&(b, _)| b < at);
        (
            ends.len() - ends.partition_point(|&e| e <= at),
            k + misfit.get(k).copied().unwrap_or(0),
        )
    };
    let at = std::iter::once(header_end)
        .chain(ends.iter().copied())
        .chain(records.iter().map(|&(b, _)| b))
        .min_by_key(|&at| {
            let (fixed, records) = out_of_place(at);
            (fixed + records, fixed, at)
        })
        .unwrap_or(header_end);
    let fixed_end = ends
        .partition_point(|&e| e <= at)
        .checked_sub(1)
        .map(|i| ends[i]);
    let records_start = records
        .get(records.partition_point(|&(b, _)| b < at))
        .map(|&(b, _)| b);
    Some(DataSplit {
        at,
        fixed_end,
        records_start,
        recsize,
    })
}

/// Where the records start: the lowest `begin` at or above the split
/// between the fixed data and the records (#2453), so past the header
/// (#2447), in a file of `file_size` bytes when that is known. A `begin`
/// out of place is refused when its own variable is read, and is not where
/// any record is. `None` when no record variable is in place. A header
/// built rather than parsed knows no header end, and its records start at
/// the lowest record `begin`.
fn records_start(header: &ClassicHeader, file_size: Option<u64>) -> Option<u64> {
    records_start_by(header, file_size, data_split)
}

/// [`records_start`], with the split from `split`.
fn records_start_by(
    header: &ClassicHeader,
    file_size: Option<u64>,
    split: fn(&ClassicHeader, Option<u64>) -> Option<DataSplit>,
) -> Option<u64> {
    if header_end(header).is_none() {
        return header
            .variables
            .iter()
            .filter(|v| is_record_variable(header, v))
            .map(|v| v.begin)
            .min();
    }
    split(header, file_size).and_then(|split| split.records_start)
}

/// Refuse a read of `var` whose `begin` is out of place, placed at its
/// `begin` field as a `begin` past the end of the file is (#2443): one that
/// lies inside the header (#2447); a record variable's that lies before the
/// split, or whose slab does not fit in its record; and a fixed variable's
/// whose data runs into the records (#2453), split as [`data_split`] says.
/// `file_size` is the file's size, when it is known. The variable is still
/// listed, and every other variable still reads.
fn begin_in_place(
    header: &ClassicHeader,
    var: &ClassicVariable,
    file_size: Option<u64>,
) -> Result<(), FieldglassError> {
    let Some(end) = header_end(header) else {
        return Ok(());
    };
    let refuse = |detail: String| {
        Err(
            FieldglassError::Parse(format!("variable {}: {detail}", quoted(&var.name))).at(
                FieldglassErrorLocation::variable(&var.name).at_offset(u64::from(var.begin_at)),
            ),
        )
    };
    if begins_in_header(end, var) {
        return refuse(format!(
            "its data at offset {} (its begin) lies inside the header, which ends at offset \
             {end}",
            var.begin
        ));
    }
    let Some(split) = data_split(header, file_size) else {
        return Ok(());
    };
    let records_start = split.records_start.unwrap_or(split.at);
    if is_record_variable(header, var) {
        if var.begin < split.at {
            return match split.fixed_end.filter(|&e| e > var.begin) {
                Some(fixed_end) => refuse(format!(
                    "its records at offset {} (its begin) would start before the end of the \
                     fixed variables' data, at offset {fixed_end}",
                    var.begin
                )),
                None => refuse(format!(
                    "its records at offset {} (its begin) would start before the records, \
                     which start at offset {records_start}",
                    var.begin
                )),
            };
        }
        if let (Some(recsize), Some(len)) = (split.recsize, record_slab_bytes(header, var))
            && u128::from(var.begin) + u128::from(len)
                > u128::from(records_start) + u128::from(recsize)
        {
            return refuse(format!(
                "its {} per record at offset {} (its begin) run past the end of the \
                 {recsize}-byte record that starts at offset {records_start}",
                counted(len, "byte"),
                var.begin
            ));
        }
    } else if let Some(data_end) = fixed_data_end(header, var, end, file_size)
        && data_end > split.at
    {
        return if var.begin < records_start {
            refuse(format!(
                "its {} of data at offset {} (its begin) run past offset {records_start}, \
                 where the records start",
                counted(
                    data_bytes(header, var, &var.dim_ids).unwrap_or_default(),
                    "byte"
                ),
                var.begin
            ))
        } else {
            refuse(format!(
                "its data at offset {} (its begin) lies among the records, which start at \
                 offset {records_start}",
                var.begin
            ))
        };
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Value decode
// ---------------------------------------------------------------------------

/// Resolve a variable's runtime shape: every fixed dimension contributes its
/// declared length, and the unlimited / record dimension contributes the
/// header's `numrecs` (0 for an empty file). Returned in declared
/// (C / row-major) order.
pub(crate) fn variable_shape(
    header: &ClassicHeader,
    var_index: usize,
) -> Result<Vec<u64>, FieldglassError> {
    let var = header
        .variables
        .get(var_index)
        .ok_or_else(|| FieldglassError::out_of_range(var_index, header.variables.len()))?;
    let numrecs = header.numrecs.unwrap_or(0);
    var.dim_ids
        .iter()
        .map(|&dim_id| {
            let dim = header.dimensions.get(dim_id as usize).ok_or_else(|| {
                FieldglassError::Parse(format!(
                    "variable {} references dim id {dim_id} but only {} {}",
                    quoted(&var.name),
                    counted(header.dimensions.len(), "dimension"),
                    if header.dimensions.len() == 1 {
                        "exists"
                    } else {
                        "exist"
                    }
                ))
            })?;
            Ok(if dim.is_record { numrecs } else { dim.length })
        })
        .collect()
}

#[cfg(test)]
/// Decode one classic variable's values into row-major (C / on-disk order)
/// `Vec<Option<f64>>`, mirroring the GRIB `decode_message_values` surface:
/// `Some(v)` for a present point, `None` where the on-disk element equals the
/// variable's `_FillValue`. Numeric `nc_type`s widen to `f64`.
///
/// `data` must be the whole file `header` was parsed from. `char` variables
/// hold text (decoded into the attribute/header path), not numbers, and are
/// rejected here.
pub(crate) fn decode_variable_raw(
    header: &ClassicHeader,
    data: &[u8],
    var_index: usize,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    decode_variable_raw_from(header, &data, var_index)
}

#[cfg(test)]
/// The byte ranges a decode of `var_index` will read, derived from the header
/// alone (#438).
///
/// NetCDF classic is the one format Fieldglass reads for which ADR-0005's
/// *strong* form holds: every offset is in the header, so a complete fetch plan
/// exists before a single data byte is touched. A fixed variable is one
/// contiguous range; a record variable is `numrecs` ranges a `recsize` stride
/// apart, because classic interleaves each record variable's per-record slab.
///
/// This is the function a remote transport calls to know what to fetch, and
/// `decode_variable_raw_from` reads exactly these ranges and no others —
/// which is asserted rather than assumed, in `classic_byte_source.rs`.
///
/// The plan is what the header claims, not what the file has proved: nothing
/// here knows the file's size, so a record variable gets a range for every
/// record `numrecs` states, up to the whole-variable budget. A caller holding
/// the source should check the ranges against its size, as the decode does
/// before it builds them (#1000).
pub(crate) fn variable_plan(
    header: &ClassicHeader,
    var_index: usize,
) -> Result<Vec<ByteRange>, FieldglassError> {
    let (var, layout) = variable_layout(header, var_index, None)?;
    let _ = var;
    Ok(layout.ranges)
}

/// Decode a variable's values through a [`ByteSource`].
///
/// Prefetches the whole plan in one call, then reads it back synchronously —
/// the shape ADR-0005 fixes. For an in-memory source the prefetch is a no-op
/// and each read is a slice, so the local path costs exactly what it did before
/// the seam existed.
pub(crate) fn decode_variable_raw_from<S: ByteSource>(
    header: &ClassicHeader,
    source: &S,
    var_index: usize,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    // Every slab lies inside the file, checked in the layout against the
    // source's size before a range is built or anything fetched.
    let (var, layout) = variable_layout(header, var_index, Some(source.size()))?;
    if layout.total == 0 {
        return Ok(Vec::new());
    }

    // One resolve for the whole variable, before any of it is read. A remote
    // source turns this into its requests; `Vec<u8>` ignores it.
    source.prefetch(&layout.ranges)?;

    let fills = var.masked_values();
    let mut out: Vec<Option<f64>> = Vec::with_capacity(layout.total);
    for range in &layout.ranges {
        // Once a record, or once for a variable stored in one run (#1527).
        fieldglass_core::cancel::check()?;
        // `read_exact` rather than `read`: the one silent-truncation path the
        // seam introduces, closed where the shortfall is still measured in
        // bytes at a known offset. `decode_slab` does not bounds-check — the
        // range was bounded when the source served it — so a source that
        // returns fewer bytes than it was asked for would otherwise yield a
        // short variable that looks like a complete one. An in-memory source
        // cannot do that; a transport with a truncated response can, and it
        // gets `FieldglassError::ShortRead` so a host can retry rather than
        // report a corrupt file (#707).
        let bytes = read_exact(source, *range)?;
        decode_slab(&bytes, var.nc_type, &fills, &mut out);
    }
    // The last slab stops short when canceled, rather than refuse a count.
    fieldglass_core::cancel::check()?;

    // Every range came back whole, so a short total is no longer a short read:
    // it means a range this module planned was not a whole number of elements,
    // which `variable_layout` does not do. Kept as the assertion that says so.
    if out.len() != layout.total {
        return Err(FieldglassError::Parse(format!(
            "variable {} decoded {} of {} from ranges that were all served in full, \
             so the plan did not name whole elements",
            quoted(&var.name),
            out.len(),
            counted(layout.total, "element")
        )));
    }
    Ok(out)
}

/// What a decode of one variable needs: its ranges and its element count.
struct VariableLayout {
    ranges: Vec<ByteRange>,
    total: usize,
}

/// Resolve a variable's fetch plan and element count without reading any data.
///
/// Split out of the decode so the plan can be asked for on its own — a remote
/// transport wants the ranges without the values, and the test that the two
/// agree needs both from one place. The arithmetic is the `layout` kernel's,
/// proved not to overflow and to compute the spec's offsets.
///
/// With the file's size, `file_size`, every slab is checked to lie inside the
/// file before the ranges are built (#1000). A record variable has a range per
/// record, and `numrecs` is the header's claim: a file of a few hundred bytes
/// can state 100 M records, and building their ranges first allocated 1.6 GB
/// before the check refused them. The slabs are a formula until then, and
/// checking the formula costs nothing. Without a size, which is the plan
/// alone, the ranges are the header's, bounded only by the whole-variable
/// budget.
fn variable_layout(
    header: &ClassicHeader,
    var_index: usize,
    file_size: Option<u64>,
) -> Result<(&ClassicVariable, VariableLayout), FieldglassError> {
    let var = numeric_variable(header, var_index)?;
    let is_record_var = is_record_variable(header, var);

    let shape = variable_shape(header, var_index)?;
    let total_u64 = layout::element_count(&shape).ok_or_else(|| {
        FieldglassError::Parse(format!(
            "variable {} shape {} overflows the element count",
            quoted(&var.name),
            fieldglass_core::error::shape_words(&shape)
        ))
    })?;
    // The output and the stored bytes both count: a classic file holds every
    // byte it declares, but a one-byte type still widens seventeen-fold.
    fieldglass_core::whole_variable_read_bytes(total_u64, var.nc_type.element_size() as u64)?;
    let total = checked_usize(total_u64, "NetCDF variable element count")?;
    if total == 0 {
        return Ok((
            var,
            VariableLayout {
                ranges: Vec::new(),
                total: 0,
            },
        ));
    }

    begin_in_place(header, var, file_size)?;

    // A fixed variable is one contiguous slab at `begin`. A record variable is
    // `numrecs` slabs of one record's worth, `recsize` apart, because classic
    // interleaves the record variables record by record.
    let (count, records, stride) = if is_record_var {
        let numrecs = checked_usize(header.numrecs.unwrap_or(0), "NetCDF numrecs")?;
        // `shape[0]` is `numrecs`; the rest is one record's slab.
        let per_record =
            layout::element_count(shape.get(1..).unwrap_or_default()).ok_or_else(|| {
                FieldglassError::Parse(format!(
                    "variable {}: the element count of one record overflows",
                    quoted(&var.name)
                ))
            })?;
        (per_record, numrecs, record_size(header)?)
    } else {
        (total_u64, 1, 0)
    };
    let elem = var.nc_type.element_size() as u64;
    let len = layout::slab_bytes(count, elem)
        .ok_or_else(|| FieldglassError::Parse("variable slab size overflows u64".to_string()))?;
    // A header that points past the end is a malformed file, and a remote
    // source should not be asked for bytes that are not there.
    if let Some(size) = file_size
        && !layout::slabs_within(var.begin, stride, records, len, size)
    {
        let recsize = is_record_var.then_some(stride);
        return Err(past_the_end(header, var, Some(len), recsize, size));
    }
    let ranges = layout::slab_ranges(var.begin, stride, records, len)
        .ok_or_else(|| {
            FieldglassError::Parse(format!(
                "variable {} has a slab whose end overflows u64 \
                 ({records} slab(s) of {counted_a} from {} at stride {stride})",
                quoted(&var.name),
                var.begin,
                counted_a = counted(len, "byte")
            ))
        })?
        // `(u64, u64)` and `ByteRange` have one size and alignment, so this
        // collects in place, into the allocation the kernel made.
        .into_iter()
        .map(|(start, len)| ByteRange::new(start, len))
        .collect();

    Ok((var, VariableLayout { ranges, total }))
}

/// The refusal of a read of `var` that runs past the end of a file of `size`
/// bytes, placed at the header field that is wrong (#2443), as a header
/// error is placed at its field (#2286).
///
/// `len` is the bytes of the variable's whole data for a fixed variable, or
/// of one record for a record variable, and `None` when the shape gives more
/// than a `u64` counts: that is the dimensions' fault, not one field's, so it
/// carries the variable alone. `recsize` is a record variable's stride.
///
/// The refusal is at `begin` when that first slab is not all in the file, or
/// when a record variable's slab runs past the end of its record: classic
/// lays every record variable's slab inside one record, the records starting
/// at the lowest record `begin` in place (past the header and the fixed
/// data, #2447, #2453), `recsize` apart. A
/// truncated file and a wrong `begin` look the same, and `begin` is the field
/// that says where the data is. Otherwise the slab is where its record says, the first record is
/// in the file and a later one `numrecs` counts is not, and the refusal is at
/// `numrecs`.
fn past_the_end(
    header: &ClassicHeader,
    var: &ClassicVariable,
    len: Option<u64>,
    recsize: Option<u64>,
    size: u64,
) -> FieldglassError {
    let refuse = |detail: String, at: Option<u64>| variable_fault(&var.name, &detail, at);
    let Some(len) = len else {
        return refuse(SHAPE_PAST_ANY_FILE.to_string(), None);
    };
    let begin_at = Some(u64::from(var.begin_at));
    let slab_end = var.begin.checked_add(len);
    if let Some(recsize) = recsize {
        // Where the records start: the lowest record `begin` in place,
        // this variable's among them.
        let records_start = records_start(header, Some(size)).unwrap_or(var.begin);
        let record_end = records_start.checked_add(recsize);
        if slab_end.is_none() || record_end.is_none_or(|record_end| slab_end > Some(record_end)) {
            return refuse(
                format!(
                    "its {} per record at offset {} (its begin) run past the end of the \
                     {}-byte record that starts at offset {records_start}",
                    counted(len, "byte"),
                    var.begin,
                    recsize
                ),
                begin_at,
            );
        }
    }
    match (slab_end.filter(|&end| end <= size), recsize) {
        (Some(end), Some(recsize)) if recsize > 0 => refuse(
            format!(
                "numrecs says {}, and the {size}-byte file holds {} of this variable's records",
                counted(header.numrecs.unwrap_or(0), "record"),
                (size - end) / recsize + 1
            ),
            Some(NUMRECS_AT),
        ),
        (_, Some(_)) => refuse(
            run_past_the_file(
                &format!("the {} of its first record", counted(len, "byte")),
                var.begin,
                "its begin",
                size,
            ),
            begin_at,
        ),
        (_, None) => refuse(
            run_past_the_file(
                &format!("its {} of data", counted(len, "byte")),
                var.begin,
                "its begin",
                size,
            ),
            begin_at,
        ),
    }
}

/// What a variable whose shape gives more bytes than a `u64` counts is
/// refused with: no one address is at fault.
pub(crate) const SHAPE_PAST_ANY_FILE: &str = "its shape gives more bytes than any file can hold";

/// The words for `data` (`"its 16 bytes of data"`) that run past the end of
/// a `size`-byte file from offset `at`, which the header field `field` states
/// (#2443). Classic and NetCDF-4 variables share them (#2458).
pub(crate) fn run_past_the_file(
    data: &str,
    at: impl std::fmt::Display,
    field: &str,
    size: impl std::fmt::Display,
) -> String {
    format!("{data} at offset {at} ({field}) run past the end of the {size}-byte file")
}

/// A parse error in the variable `name`, at byte `at` when the reader knows
/// the field's.
pub(crate) fn variable_fault(name: &str, detail: &str, at: Option<u64>) -> FieldglassError {
    let mut location = FieldglassErrorLocation::variable(name);
    if let Some(at) = at {
        location = location.at_offset(at);
    }
    FieldglassError::Parse(format!("variable {}: {detail}", quoted(name))).at(location)
}

/// The variable at `var_index`, checked as a value decode needs it: numeric,
/// and with the unlimited dimension, if it has one, first.
fn numeric_variable(
    header: &ClassicHeader,
    var_index: usize,
) -> Result<&ClassicVariable, FieldglassError> {
    let var = header
        .variables
        .get(var_index)
        .ok_or_else(|| FieldglassError::out_of_range(var_index, header.variables.len()))?;

    if matches!(var.nc_type, NcType::Char) {
        return Err(FieldglassError::UnsupportedSection(format!(
            "variable {} is char (text); numeric value decode does not apply",
            quoted(&var.name)
        )));
    }

    // The unlimited dimension, when present, must be the most significant
    // (first) axis — NetCDF classic stores records by interleaving each record
    // variable's per-record slab, so a record dim anywhere else is malformed.
    for (axis, &dim_id) in var.dim_ids.iter().enumerate() {
        let is_record = header
            .dimensions
            .get(dim_id as usize)
            .is_some_and(|d| d.is_record);
        if is_record && axis != 0 {
            return Err(FieldglassError::Parse(format!(
                "variable {} places the unlimited dimension at axis {axis}; \
                 NetCDF classic requires it first",
                quoted(&var.name)
            )));
        }
    }
    Ok(var)
}

#[cfg(test)]
/// The byte ranges a decode of `region` of `var_index` will read, derived from
/// the header alone (#939) — [`variable_plan`] for part of a variable.
///
/// `region` holds one half-open element range per dimension, in declared
/// order. Each range is one contiguous run of the region in the file: a run
/// along the last dimension, or along an outer one when every dimension inside
/// it is covered whole. A record variable's records are `recsize` apart, so a
/// run never crosses from one record into the next. The ranges are in the
/// region's C order, which is the order [`decode_region_raw_from`] decodes
/// them in.
///
/// Like [`variable_plan`], the ranges are the header's claim, not checked
/// against the file's size, which nothing here knows.
pub(crate) fn region_plan(
    header: &ClassicHeader,
    var_index: usize,
    region: &[Range<u64>],
) -> Result<Vec<ByteRange>, FieldglassError> {
    Ok(region_layout(header, var_index, region, None)?.1.ranges)
}

/// Decode `region` of one variable through a [`ByteSource`], reading only the
/// bytes [`region_plan`] names (#939).
///
/// The values are what [`decode_variable_raw_from`] returns for the same
/// elements — widened to `f64`, fill and missing sentinels masked — in the
/// region's C order. A region of more than
/// [`MAX_FIELD_POINTS`](fieldglass_core::MAX_FIELD_POINTS) elements is refused,
/// as one field is; the variable's own size does not matter, which is the point.
pub(crate) fn decode_region_raw_from<S: ByteSource>(
    header: &ClassicHeader,
    source: &S,
    var_index: usize,
    region: &[Range<u64>],
) -> Result<Vec<Option<f64>>, FieldglassError> {
    // Every range lies inside the file, checked in the layout before a range is
    // built or anything fetched, for the reason `decode_variable_raw_from`
    // checks its slabs.
    let (var, layout) = region_layout(header, var_index, region, Some(source.size()))?;
    if layout.total == 0 {
        return Ok(Vec::new());
    }
    source.prefetch(&layout.ranges)?;

    let fills = var.masked_values();
    let mut out: Vec<Option<f64>> = Vec::with_capacity(layout.total);
    for range in &layout.ranges {
        // Once a record, or once for a variable stored in one run (#1527).
        fieldglass_core::cancel::check()?;
        // `read_exact` for the reason the whole-variable decode gives (#707).
        let bytes = read_exact(source, *range)?;
        decode_slab(&bytes, var.nc_type, &fills, &mut out);
    }
    // The last slab stops short when canceled, rather than refuse a count.
    fieldglass_core::cancel::check()?;
    if out.len() != layout.total {
        return Err(FieldglassError::Parse(format!(
            "variable {} decoded {} of the region's {}",
            quoted(&var.name),
            out.len(),
            counted(layout.total, "element")
        )));
    }
    Ok(out)
}

/// A region's fetch plan and element count, without reading any data.
///
/// With the file's size, `file_size`, the region's last byte is checked to lie
/// inside the file before any range is built, as [`variable_layout`] checks a
/// whole variable's slabs (#1000). The ranges run in increasing order, so the
/// last one ends last and that one check covers them all. Up to then the
/// region is arithmetic; a region of every record of a record variable is a
/// range per record, and `numrecs` is only the header's claim.
fn region_layout<'h>(
    header: &'h ClassicHeader,
    var_index: usize,
    region: &[Range<u64>],
    file_size: Option<u64>,
) -> Result<(&'h ClassicVariable, RegionLayout), FieldglassError> {
    let var = numeric_variable(header, var_index)?;
    let shape = variable_shape(header, var_index)?;
    let total = crate::region::element_count(&shape, region)?;
    if total == 0 {
        return Ok((
            var,
            RegionLayout {
                ranges: Vec::new(),
                total,
            },
        ));
    }
    // The whole variable's element count must be a `u64` for every offset in
    // it to be one; the region's runs are computed inside that.
    layout::element_count(&shape).ok_or_else(|| {
        FieldglassError::Parse(format!(
            "variable {} shape {} overflows the element count",
            quoted(&var.name),
            fieldglass_core::error::shape_words(&shape)
        ))
    })?;
    begin_in_place(header, var, file_size)?;
    let elem = var.nc_type.element_size() as u64;
    let overflow = || {
        FieldglassError::Parse(format!(
            "variable {}: a region offset overflows u64",
            quoted(&var.name)
        ))
    };
    // A fixed variable is one C-order array at `begin`. A record variable is
    // one such array per record, the rest of its shape, `recsize` apart.
    let record_base = |record: u64, recsize: u64| {
        record
            .checked_mul(recsize)
            .and_then(|o| var.begin.checked_add(o))
            .ok_or_else(overflow)
    };
    let (records, inner_shape, inner_region) = if is_record_variable(header, var) {
        let recsize = record_size(header)?;
        (
            Some((region[0].clone(), recsize)),
            &shape[1..],
            &region[1..],
        )
    } else {
        (None, &shape[..], region)
    };
    if let Some(size) = file_size {
        // The last record's array, and the end of the region's last element in
        // it. The region is not empty, so every range has a last element. An
        // end past `u64` is past the end of any file.
        let last_base = match &records {
            Some((records, recsize)) => record_base(records.end - 1, *recsize).ok(),
            None => Some(var.begin),
        };
        let end = last_base.and_then(|base| {
            crate::region::end(inner_shape, inner_region)
                .and_then(|e| e.checked_mul(elem))
                .and_then(|e| base.checked_add(e))
        });
        if end.is_none_or(|end| end > size) {
            // The whole of a fixed variable's data, or a record variable's
            // first record, which the region's place is judged against.
            let first = layout::element_count(inner_shape)
                .and_then(|count| layout::slab_bytes(count, elem));
            let recsize = records.as_ref().map(|(_, recsize)| *recsize);
            return Err(past_the_end(header, var, first, recsize, size));
        }
    }
    let bases = match records {
        Some((records, recsize)) => records
            .map(|record| record_base(record, recsize))
            .collect::<Result<Vec<u64>, _>>()?,
        None => vec![var.begin],
    };
    let runs = crate::region::runs(inner_shape, inner_region)?;
    let mut ranges = Vec::with_capacity(bases.len().saturating_mul(runs.len()));
    for &base in &bases {
        for &(offset, len) in &runs {
            let start = offset
                .checked_mul(elem)
                .and_then(|o| base.checked_add(o))
                .ok_or_else(overflow)?;
            let len = len.checked_mul(elem).ok_or_else(overflow)?;
            start.checked_add(len).ok_or_else(overflow)?;
            ranges.push(ByteRange::new(start, len));
        }
    }
    Ok((var, RegionLayout { ranges, total }))
}

/// What a decode of one region of a variable needs: its ranges and its element
/// count.
struct RegionLayout {
    ranges: Vec<ByteRange>,
    total: usize,
}

/// The byte ranges [`decode_variable_raw_from`] fetches for `var_index`
/// from a file of `file_size` bytes (#2059): the plan it builds, by the same
/// function, so the slabs are checked to lie inside the file as the decode
/// checks them.
pub(crate) fn fetch_plan(
    header: &ClassicHeader,
    var_index: usize,
    file_size: u64,
) -> Result<Vec<ByteRange>, FieldglassError> {
    Ok(variable_layout(header, var_index, Some(file_size))?
        .1
        .ranges)
}

/// The byte ranges [`decode_region_raw_from`] fetches for `region` of
/// `var_index` from a file of `file_size` bytes (#2059), by the function it
/// builds them with.
pub(crate) fn region_fetch_plan(
    header: &ClassicHeader,
    var_index: usize,
    region: &[Range<u64>],
    file_size: u64,
) -> Result<Vec<ByteRange>, FieldglassError> {
    Ok(region_layout(header, var_index, region, Some(file_size))?
        .1
        .ranges)
}

/// How `var_index` is stored (#2059): contiguous at `begin` for a fixed
/// variable, a slab per record for a record variable, whose record axis is
/// the one unlimited axis. A classic file has no chunks and no filters.
pub(crate) fn variable_storage(
    header: &ClassicHeader,
    var_index: usize,
) -> Result<crate::storage::VariableStorage, FieldglassError> {
    use crate::storage::{StorageLayout, VariableStorage};
    let var = header
        .variables
        .get(var_index)
        .ok_or_else(|| FieldglassError::out_of_range(var_index, header.variables.len()))?;
    let shape = variable_shape(header, var_index)?;
    // `variable_shape` resolved every dimension id, so each lookup succeeds.
    let max_shape = var
        .dim_ids
        .iter()
        .zip(&shape)
        .map(|(&id, &len)| {
            let unlimited = header
                .dimensions
                .get(id as usize)
                .is_some_and(|d| d.is_record);
            (!unlimited).then_some(len)
        })
        .collect();
    let layout = if is_record_variable(header, var) {
        StorageLayout::Interleaved
    } else {
        StorageLayout::Contiguous
    };
    Ok(VariableStorage::new(
        shape,
        max_shape,
        layout,
        None,
        Vec::new(),
    ))
}

/// Whether `var` is a record variable: its first dimension is the unlimited
/// one.
fn is_record_variable(header: &ClassicHeader, var: &ClassicVariable) -> bool {
    var.dim_ids
        .first()
        .and_then(|&d| header.dimensions.get(d as usize))
        .is_some_and(|d| d.is_record)
}

/// `recsize`, the byte stride from one record to the next.
///
/// Computed from each record variable's shape and type, never from its
/// `vsize`: with exactly one record variable the spec has writers store the
/// padded size in `vsize` but lay the records out unpadded, and tells readers
/// to ignore `vsize` (#204). The rule itself is the `layout` kernel's
/// `record_size`.
///
/// Worked out once and kept ([`HeaderLayout`]); an error is worked out again
/// on each call, to be returned.
fn record_size(header: &ClassicHeader) -> Result<u64, FieldglassError> {
    match header
        .layout
        .recsize
        .get_or_init(|| measure_record_size(header).ok())
    {
        Some(recsize) => Ok(*recsize),
        None => measure_record_size(header),
    }
}

/// [`record_size`], worked out from the header.
fn measure_record_size(header: &ClassicHeader) -> Result<u64, FieldglassError> {
    let numrecs = header.numrecs.unwrap_or(0);
    let mut slabs = Vec::new();
    for v in header
        .variables
        .iter()
        .filter(|v| is_record_variable(header, v))
    {
        // The dimensions after the record one. A second unlimited dimension is
        // malformed, and counts as `numrecs` as it does in `variable_shape`.
        let mut rest = Vec::with_capacity(v.dim_ids.len().saturating_sub(1));
        for &dim_id in v.dim_ids.iter().skip(1) {
            let dim = header.dimensions.get(dim_id as usize).ok_or_else(|| {
                FieldglassError::Parse(format!(
                    "variable {} references dim id {dim_id} but only {} {}",
                    quoted(&v.name),
                    counted(header.dimensions.len(), "dimension"),
                    if header.dimensions.len() == 1 {
                        "exists"
                    } else {
                        "exist"
                    }
                ))
            })?;
            rest.push(if dim.is_record { numrecs } else { dim.length });
        }
        let slab = layout::element_count(&rest)
            .and_then(|count| layout::slab_bytes(count, v.nc_type.element_size() as u64))
            .ok_or_else(|| {
                FieldglassError::Parse(format!(
                    "record variable {}: its bytes per record overflow u64",
                    quoted(&v.name)
                ))
            })?;
        slabs.push(slab);
    }
    layout::record_size(&slabs)
        .ok_or_else(|| FieldglassError::Parse("record size sum overflows u64".to_string()))
}

/// Decode a fetched slab: every whole element in `bytes`, widened to `f64`,
/// with any sentinel (`fills`) masked to `None`, appended to `out`.
///
/// The element width is `nc_type`'s and nothing else's — there is no second
/// parameter that could disagree with it and walk a chunk off its end.
///
/// No bounds check, because there is nothing left to check — the range was
/// bounded when [`ByteSource::read`] served it, and a short read is that
/// function's error to report, not this one's. A trailing partial element is
/// dropped rather than read out of bounds; `variable_layout` only ever asks for
/// whole elements, so it cannot happen from a plan this module built.
///
/// The type is matched once per slab, and each type runs its own loop: a
/// match per element costs every type about 9%, which the compiler stops
/// hoisting for itself as `NcType` grows (#2064).
fn decode_slab(bytes: &[u8], nc_type: NcType, fills: &Masked, out: &mut Vec<Option<f64>>) {
    let start = out.len();
    match nc_type {
        NcType::Byte => slab::<1>(bytes, fills, out, |b| f64::from(b[0] as i8)),
        // `Char` is defensive: value decode rejects it before reaching here.
        NcType::UByte | NcType::Char => slab::<1>(bytes, fills, out, |b| f64::from(b[0])),
        NcType::Short => slab(bytes, fills, out, |b| f64::from(i16::from_be_bytes(b))),
        NcType::UShort => slab(bytes, fills, out, |b| f64::from(u16::from_be_bytes(b))),
        NcType::Int => slab(bytes, fills, out, |b| f64::from(i32::from_be_bytes(b))),
        NcType::UInt => slab(bytes, fills, out, |b| f64::from(u32::from_be_bytes(b))),
        NcType::Float => slab(bytes, fills, out, |b| f64::from(f32::from_be_bytes(b))),
        NcType::Double => slab(bytes, fills, out, f64::from_be_bytes),
        NcType::Int64 => slab_bits(bytes, fills, out, |bits| bits as i64 as f64),
        NcType::UInt64 => slab_bits(bytes, fills, out, |bits| bits as f64),
        NcType::Float16 => slab(bytes, fills, out, |b| half_to_f64(u16::from_be_bytes(b))),
    }
    // A 64-bit integer has none: every sentinel is among its bits.
    fills.mask_rest(&mut out[start..]);
}

/// [`decode_slab`] for one type, `N` bytes wide, read by `read`.
#[inline(always)]
fn slab<const N: usize>(
    bytes: &[u8],
    fills: &Masked,
    out: &mut Vec<Option<f64>>,
    read: impl Fn([u8; N]) -> f64,
) {
    let (elements, _partial) = bytes.as_chunks::<N>();
    // A slab may be a whole variable, so it is checked every so many
    // elements. A canceled slab is short, and the caller refuses it (#1527).
    for block in elements.chunks(fieldglass_core::cancel::STRIDE) {
        if fieldglass_core::cancel::is_canceled() {
            return;
        }
        for &element in block {
            let v = read(element);
            // Mask on value equality, as netCDF4-python compares a masked
            // array against `_FillValue` / `missing_value`. A `NaN` sentinel,
            // which `==` never matches, is `Masked::mask_rest`'s. The compare
            // is in the `f64` domain, which holds every value of these types
            // exactly; `int64` and `uint64` go through `slab_bits` instead.
            out.push(if fills.in_pair(v) { None } else { Some(v) });
        }
    }
}

/// [`slab`] for a 64-bit integer type, masked by [`Masked::contains_bits`]
/// on the element's own bits and widened by `widen` (#2496).
#[inline(always)]
fn slab_bits(bytes: &[u8], fills: &Masked, out: &mut Vec<Option<f64>>, widen: impl Fn(u64) -> f64) {
    let (elements, _partial) = bytes.as_chunks::<8>();
    for block in elements.chunks(fieldglass_core::cancel::STRIDE) {
        if fieldglass_core::cancel::is_canceled() {
            return;
        }
        for &element in block {
            let bits = u64::from_be_bytes(element);
            out.push(if fills.contains_bits(bits) {
                None
            } else {
                Some(widen(bits))
            });
        }
    }
}

/// Decode the first element of `nc_type` from the big-endian `bytes` into
/// `f64`, or `None` when `bytes` is shorter than that type's `element_size()`.
/// Integer types widen (`i64`/`u64` may lose precision beyond 2^53, as
/// elsewhere in the `f64` value pipeline).
///
/// Each arm takes its own width from `first_chunk`, so the read cannot outrun
/// the slice however the caller sized it.
fn decode_element_f64(bytes: &[u8], nc_type: NcType) -> Option<f64> {
    Some(match nc_type {
        NcType::Byte => (*bytes.first()? as i8) as f64,
        // `Char` is defensive: value decode rejects it before reaching here.
        NcType::UByte | NcType::Char => *bytes.first()? as f64,
        NcType::Short => i16::from_be_bytes(*bytes.first_chunk()?) as f64,
        NcType::UShort => u16::from_be_bytes(*bytes.first_chunk()?) as f64,
        NcType::Int => i32::from_be_bytes(*bytes.first_chunk()?) as f64,
        NcType::UInt => u32::from_be_bytes(*bytes.first_chunk()?) as f64,
        NcType::Float => f32::from_be_bytes(*bytes.first_chunk()?) as f64,
        NcType::Double => f64::from_be_bytes(*bytes.first_chunk()?),
        NcType::Int64 => i64::from_be_bytes(*bytes.first_chunk()?) as f64,
        NcType::UInt64 => u64::from_be_bytes(*bytes.first_chunk()?) as f64,
        NcType::Float16 => half_to_f64(u16::from_be_bytes(*bytes.first_chunk()?)),
    })
}

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

/// The header walk, over the file's bytes through a [`ByteSource`] (#950).
///
/// The header's length is not stated anywhere before it is walked, so the
/// bytes come through a [`FileCursor`], whose windows start small and grow:
/// a header of `H` bytes costs `log2(H)` reads of under `2H` bytes in all,
/// and the data section after it is not read.
struct Parser<'a, S: ByteSource + ?Sized> {
    cursor: FileCursor<'a, S>,
    /// The file's size, which every count and length below is checked
    /// against: nothing the header names can be larger than the file.
    size: u64,
    version: ClassicVersion,
}

impl<'a, S: ByteSource + ?Sized> Parser<'a, S> {
    #[cfg(test)]
    fn new(source: &'a S) -> Result<Self, FieldglassError> {
        if source.size() < 4 {
            return Err(FieldglassError::Parse(
                "NetCDF classic header requires at least the 4-byte magic".to_string(),
            ));
        }
        // The error shows the first few bytes, as a buffer parse did.
        Self::start(source)?.map_err(|head| FieldglassError::invalid_magic("CDF", &head))
    }

    /// Begin a header walk, or hand back the file's first bytes, the cursor's
    /// whole first window ([`FIRST_WINDOW_BYTES`], or the whole file when it
    /// is shorter), when they are not a classic magic, so a caller that goes
    /// on to look for another format does not read them again (#999, #2552).
    ///
    /// The magic is the first thing the cursor takes, so it comes out of the
    /// cursor's first window: opening a classic file needs no request of its
    /// own to find out that it is one. An unknown version byte is still an
    /// error, not "not classic": the file says `CDF`.
    fn start(source: &'a S) -> Result<Result<Self, Vec<u8>>, FieldglassError> {
        let size = source.size();
        if size < 4 {
            return Ok(Err(read_head(source, 0, 8)?.to_vec()));
        }
        let mut cursor = FileCursor::at(source, 0)?;
        // The whole first window, which the first read fills whatever is
        // asked of it, so a caller that finds no classic magic is handed all
        // of it at no cost.
        let head = cursor.peek_up_to(FIRST_WINDOW_BYTES)?;
        if !head.starts_with(b"CDF") {
            return Ok(Err(head.to_vec()));
        }
        let version_byte = head[3];
        cursor.take(4)?;
        // The NetCDF format specification defines versions 1, 2 and 5. A
        // byte above 5 may be a newer version: valid, and not read here. One
        // below it that is none of those (0, 3 or 4, which were never
        // assigned) is no version, so the file is damaged (#1061, #2260).
        let version = ClassicVersion::from_byte(version_byte).ok_or_else(|| {
            if version_byte > 5 {
                FieldglassError::UnsupportedSection(format!(
                    "NetCDF classic version byte 0x{version_byte:02x} is above the highest \
                     this build knows (5), so it may come from a newer version of the format"
                ))
            } else {
                FieldglassError::Parse(format!(
                    "NetCDF classic version byte 0x{version_byte:02x} is not a version (the \
                     format defines 1, 2 and 5)"
                ))
            }
        })?;
        Ok(Ok(Self {
            cursor,
            size,
            version,
        }))
    }

    /// The cursor's offset in the file.
    fn pos(&self) -> u64 {
        self.cursor.position()
    }

    /// `read`'s result, with an error placed at `at`, where the field it
    /// read or checked starts (#2286). An error that already says where it
    /// is keeps its own offset.
    fn at<T>(at: u64, read: Result<T, FieldglassError>) -> Result<T, FieldglassError> {
        read.map_err(|e| e.at(FieldglassErrorLocation::default().at_offset(at)))
    }

    /// Take the next `n` bytes, refusing with the header's own message when
    /// the file ends first.
    fn take(&mut self, n: usize) -> Result<&[u8], FieldglassError> {
        // `n as u64` cannot wrap: `usize` is at most 64 bits wide.
        if n as u64 > self.cursor.remaining() {
            return Err(FieldglassError::Parse(format!(
                "truncated NetCDF header: needed {counted_a}, only {} {}",
                self.cursor.remaining(),
                if self.cursor.remaining() == 1 {
                    "remains"
                } else {
                    "remain"
                },
                counted_a = counted(n, "byte")
            )));
        }
        // Checked before the read, so a header past the cap costs nothing to
        // refuse, however large the source says it is.
        if self
            .pos()
            .checked_add(n as u64)
            .is_none_or(|end| end > MAX_HEADER_BYTES)
        {
            return Err(FieldglassError::Array(
                ArrayError::listing_may_be_too_large(
                    "bytes of classic NetCDF header",
                    MAX_HEADER_BYTES,
                    None,
                ),
            ));
        }
        self.cursor.take(n)
    }

    /// Take the next `N` bytes at the cursor as a fixed-size array, advancing
    /// past them.
    fn take_array<const N: usize>(&mut self) -> Result<[u8; N], FieldglassError> {
        self.take(N)?.try_into().map_err(|_| {
            FieldglassError::Parse(format!("truncated NetCDF header: needed {N} bytes"))
        })
    }

    fn read_u32_be(&mut self) -> Result<u32, FieldglassError> {
        Ok(u32::from_be_bytes(self.take_array()?))
    }

    fn read_u64_be(&mut self) -> Result<u64, FieldglassError> {
        Ok(u64::from_be_bytes(self.take_array()?))
    }

    /// Read one version-dependent integer field, widened to `u64`.
    fn read_field(&mut self, width: FieldWidth) -> Result<u64, FieldglassError> {
        match width {
            FieldWidth::Four => Ok(self.read_u32_be()? as u64),
            FieldWidth::Eight => self.read_u64_be(),
        }
    }

    /// `NON_NEG`: 4 bytes for CDF-1/2, 8 bytes for CDF-5. Always returned as
    /// `u64` for uniformity.
    fn read_nonneg(&mut self) -> Result<u64, FieldglassError> {
        self.read_field(self.version.nonneg_width())
    }

    /// Variable `begin` field width depends on the version.
    fn read_offset(&mut self) -> Result<u64, FieldglassError> {
        self.read_field(self.version.offset_width())
    }

    /// Read `n` bytes verbatim, then advance past zero padding so the cursor
    /// returns to a 4-byte boundary.
    fn read_bytes_padded(&mut self, n: usize) -> Result<&[u8], FieldglassError> {
        // Pad to the next 4-byte boundary. The value and its padding are one
        // take, so the bytes handed back are still the cursor's when used.
        let pad = (4 - (n % 4)) % 4;
        let padded = n.checked_add(pad).ok_or_else(|| {
            FieldglassError::Parse(format!("NetCDF read length {n} overflows usize"))
        })?;
        Ok(&self.take(padded)?[..n])
    }

    /// Read a `name` field: NON_NEG length, then UTF-8 bytes, then padding.
    fn read_name(&mut self) -> Result<String, FieldglassError> {
        let n = self.read_nonneg()?;
        // Bound by the file size and a constant. A name can't be longer than
        // the bytes that hold it, so one past the file is damage; one past
        // the constant may be a valid long name, so it is a limit (#2508).
        if n > self.size {
            return Err(FieldglassError::Parse(format!(
                "name length {n} runs past the end of the file, {}",
                counted(self.size, "byte")
            )));
        }
        if n > MAX_NAME_LEN {
            return Err(FieldglassError::Array(
                ArrayError::listing_may_be_too_large(
                    "bytes in one classic NetCDF name",
                    MAX_NAME_LEN,
                    Some(n),
                ),
            ));
        }
        let raw = self.read_bytes_padded(checked_usize(n, "NetCDF name length")?)?;
        Ok(String::from_utf8_lossy(raw).into_owned())
    }

    /// `numrecs`: width matches NON_NEG. The value `0xFFFFFFFF` (CDF-1/2) or
    /// `0xFFFFFFFFFFFFFFFF` (CDF-5) means "streaming, count not known yet",
    /// which we surface as `None` for `parse_header_from` to count.
    fn read_numrecs(&mut self) -> Result<Option<u64>, FieldglassError> {
        let at = self.pos();
        // The one header read with no location added, so its refusal keeps
        // the offset in the text.
        let v = self.read_nonneg().map_err(|e| match e {
            FieldglassError::Parse(detail) => {
                FieldglassError::Parse(format!("{detail} (at offset {at})"))
            }
            other => other,
        })?;
        let streaming = match self.version {
            ClassicVersion::Cdf1 | ClassicVersion::Cdf2 => v == 0xFFFF_FFFF,
            ClassicVersion::Cdf5 => v == u64::MAX,
        };
        Ok(if streaming { None } else { Some(v) })
    }

    /// Read a list header: either `NC_<TAG>` followed by a NON_NEG count, or
    /// `ABSENT` (two zero NON_NEGs) — return `None` for absent. A list's
    /// count comes with the offset it was read at.
    ///
    /// An error is placed at the field it is about: the tag, or the count.
    fn read_list_header(
        &mut self,
        expected_tag: u32,
    ) -> Result<Option<(u64, u64)>, FieldglassError> {
        let tag_at = self.pos();
        let tag = Self::at(tag_at, self.read_u32_be())?;
        let count_at = self.pos();
        if tag == 0 {
            // ABSENT: the count word that follows must also be zero.
            let zero = Self::at(count_at, self.read_nonneg())?;
            if zero != 0 {
                return Self::at(
                    count_at,
                    Err(FieldglassError::Parse(format!(
                        "ABSENT list tag followed by non-zero count {zero}"
                    ))),
                );
            }
            return Ok(None);
        }
        if tag != expected_tag {
            return Self::at(
                tag_at,
                Err(FieldglassError::Parse(format!(
                    "expected list tag 0x{expected_tag:02x} (or ABSENT), got 0x{tag:08x}"
                ))),
            );
        }
        let n = Self::at(count_at, self.read_nonneg())?;
        Ok(Some((n, count_at)))
    }

    /// A list's `count`, read at `at`, held to the file's size and to
    /// `usize`; a refusal is placed at the count.
    fn list_count(&self, count: u64, at: u64, list: &str) -> Result<usize, FieldglassError> {
        if count > self.size {
            return Self::at(
                at,
                Err(FieldglassError::Parse(format!(
                    "{list} count {count} exceeds file size"
                ))),
            );
        }
        // The label is built only for the refusal: a successful open reads
        // one list per variable, and formatting it eagerly cost an
        // allocation each (#2377).
        match usize::try_from(count) {
            Ok(count) => Ok(count),
            Err(_) => Self::at(at, checked_usize(count, &format!("NetCDF {list}"))),
        }
    }

    fn read_dim_list(&mut self) -> Result<Vec<ClassicDimension>, FieldglassError> {
        let (count, at) = match self.read_list_header(NC_DIMENSION)? {
            Some(n) => n,
            None => return Ok(Vec::new()),
        };
        // Sanity-cap: dim count can't exceed remaining bytes.
        let count = self.list_count(count, at, "dim_list")?;
        // No with_capacity — count is wire-derived; let push grow naturally.
        let mut dims = Vec::new();
        for _ in 0..count {
            let at = self.pos();
            let name = Self::at(at, self.read_name())?;
            let at = self.pos();
            let length = Self::at(at, self.read_nonneg())?;
            dims.push(ClassicDimension {
                name,
                length,
                is_record: length == 0,
            });
        }
        Ok(dims)
    }

    fn read_att_list(&mut self) -> Result<Vec<ClassicAttribute>, FieldglassError> {
        let (count, at) = match self.read_list_header(NC_ATTRIBUTE)? {
            Some(n) => n,
            None => return Ok(Vec::new()),
        };
        let count = self.list_count(count, at, "att_list")?;
        let mut atts = Vec::new();
        for _ in 0..count {
            atts.push(self.read_attribute()?);
        }
        Ok(atts)
    }

    /// One attribute. An error is placed at the field it is about: the
    /// name, the `nc_type`, the element count, or the value.
    fn read_attribute(&mut self) -> Result<ClassicAttribute, FieldglassError> {
        let at = self.pos();
        let name = Self::at(at, self.read_name())?;
        let at = self.pos();
        let type_code = Self::at(at, self.read_u32_be())?;
        let nc_type = Self::at(at, NcType::from_code(type_code, self.version))?;
        let at = self.pos();
        let nelems = Self::at(at, self.read_nonneg())?;

        let nelems_usize = Self::at(at, checked_usize(nelems, "NetCDF attribute element count"))?;
        let total_bytes = Self::at(
            at,
            nelems_usize
                .checked_mul(nc_type.element_size())
                .ok_or_else(|| {
                    FieldglassError::Parse(format!(
                        "attribute {name} declares element count {nelems} that overflows usize",
                        name = quoted(&name)
                    ))
                }),
        )?;
        if total_bytes as u64 > self.size {
            return Self::at(
                at,
                Err(FieldglassError::Parse(format!(
                    "attribute {name} value ({total_bytes} bytes) exceeds file size",
                    name = quoted(&name)
                ))),
            );
        }
        let at = self.pos();
        let raw = Self::at(at, self.read_bytes_padded(total_bytes))?;

        let value = match nc_type {
            NcType::Char => {
                // Trim trailing NULs which some writers emit.
                let s = String::from_utf8_lossy(raw);
                s.trim_end_matches('\0').to_string()
            }
            _ => render_numeric_values(raw, nc_type),
        };

        // Every element typed, for whatever computes with the attribute rather
        // than showing it: value decode recognizing `_FillValue`, the CF unpack
        // reading `valid_range`. Skipped for `Char` (text, not numbers); an
        // empty value falls out on its own, since no whole element fits in it.
        let values = match nc_type {
            NcType::Char => Vec::new(),
            _ => decode_elements_f64(raw, nc_type),
        };

        Ok(ClassicAttribute {
            name,
            nc_type,
            nelems,
            value,
            values,
        })
    }

    fn read_var_list(&mut self, num_dims: usize) -> Result<Vec<ClassicVariable>, FieldglassError> {
        let (count, at) = match self.read_list_header(NC_VARIABLE)? {
            Some(n) => n,
            None => return Ok(Vec::new()),
        };
        let count = self.list_count(count, at, "var_list")?;
        let mut vars = Vec::new();
        for _ in 0..count {
            vars.push(self.read_variable(num_dims)?);
        }
        Ok(vars)
    }

    /// One variable. An error after its name is read names it, as the
    /// variable its location is in, and is placed at the field it is about
    /// (#2286): the dimension count, a dimension id, an attribute's field,
    /// the `nc_type`, `vsize` or `begin`.
    fn read_variable(&mut self, num_dims: usize) -> Result<ClassicVariable, FieldglassError> {
        let at = self.pos();
        let name = Self::at(at, self.read_name())?;
        let named = |e: FieldglassError| e.at(FieldglassErrorLocation::variable(&name));
        let at = self.pos();
        let dimensionality = Self::at(at, self.read_nonneg()).map_err(named)?;
        if dimensionality > MAX_VAR_DIMS {
            return Self::at(
                at,
                Err(FieldglassError::Parse(format!(
                    "variable {name} declares {dimensionality} dimensions, exceeds cap of {MAX_VAR_DIMS}",
                    name = quoted(&name)
                ))),
            )
            .map_err(named);
        }
        let dimensionality = Self::at(
            at,
            checked_usize(dimensionality, "NetCDF variable dimensionality"),
        )
        .map_err(named)?;
        let mut dim_ids = Vec::with_capacity(dimensionality);
        for _ in 0..dimensionality {
            // `dimid` is `NON_NEG`: 4 bytes for CDF-1/2, 8 bytes for CDF-5
            // (matching what `libnetcdf` and PnetCDF write — verified against
            // a CDF-5 file produced by the canonical `netCDF4` Python writer).
            let at = self.pos();
            let raw = Self::at(at, self.read_nonneg()).map_err(named)?;
            if raw >= num_dims as u64 {
                return Self::at(
                    at,
                    Err(FieldglassError::Parse(format!(
                        "variable {name} references dim id {raw} but only {} {}",
                        counted(num_dims, "dimension"),
                        if num_dims == 1 { "exists" } else { "exist" },
                        name = quoted(&name)
                    ))),
                )
                .map_err(named);
            }
            dim_ids.push(raw as u32);
        }
        let attributes = self.read_att_list().map_err(named)?;
        let at = self.pos();
        let type_code = Self::at(at, self.read_u32_be()).map_err(named)?;
        let nc_type = Self::at(at, NcType::from_code(type_code, self.version)).map_err(named)?;
        let at = self.pos();
        let vsize = Self::at(at, self.read_nonneg()).map_err(named)?;
        let at = self.pos();
        let begin = Self::at(at, self.read_offset()).map_err(named)?;
        // `take` refused anything past `MAX_HEADER_BYTES` (16 MiB), so the
        // offset of a field it read fits a `u32`.
        let begin_at = Self::at(
            at,
            u32::try_from(at).map_err(|_| {
                FieldglassError::Parse(format!("NetCDF header offset {at} overflows u32"))
            }),
        )
        .map_err(named)?;
        Ok(ClassicVariable {
            name,
            dim_ids,
            nc_type,
            attributes,
            vsize,
            begin,
            begin_at,
        })
    }
}

/// Render a numeric attribute value as a comma-separated decimal string. Each
/// chunk of `element_size` bytes is decoded according to `nc_type`. Truncated
/// trailing bytes are silently ignored — the caller has already verified the
/// length matches `nelems * element_size`.
/// Every whole element of `nc_type` in `raw`, widened to `f64`: the numbers
/// [`render_numeric_values`] prints, before they are printed. A trailing
/// partial element is dropped, as it is there.
pub(crate) fn decode_elements_f64(raw: &[u8], nc_type: NcType) -> Vec<f64> {
    let elem = nc_type.element_size();
    if elem == 0 {
        return Vec::new();
    }
    raw.chunks_exact(elem)
        .filter_map(|chunk| decode_element_f64(chunk, nc_type))
        .collect()
}

pub(crate) fn render_numeric_values(raw: &[u8], nc_type: NcType) -> String {
    let elem = nc_type.element_size();
    if elem == 0 {
        return String::new();
    }
    let mut parts: Vec<String> = Vec::with_capacity(raw.len() / elem);
    for chunk in raw.chunks_exact(elem) {
        // As in `decode_element_f64`, each arm takes its own width from
        // `first_chunk`: `chunks_exact` already yields it, so a `None` here is
        // unreachable, and skipping beats a panic if that ever stops holding.
        let Some(s) = render_element(chunk, nc_type) else {
            continue;
        };
        parts.push(s);
    }
    parts.join(", ")
}

/// Render the first element of `nc_type` from `raw`, or `None` when `raw` is
/// shorter than that type's `element_size()`.
fn render_element(raw: &[u8], nc_type: NcType) -> Option<String> {
    Some(match nc_type {
        NcType::Byte => (*raw.first()? as i8).to_string(),
        NcType::UByte => raw.first()?.to_string(),
        // Handled by the caller, but be defensive.
        NcType::Char => (*raw.first()? as char).to_string(),
        NcType::Short => i16::from_be_bytes(*raw.first_chunk()?).to_string(),
        NcType::UShort => u16::from_be_bytes(*raw.first_chunk()?).to_string(),
        NcType::Int => i32::from_be_bytes(*raw.first_chunk()?).to_string(),
        NcType::UInt => u32::from_be_bytes(*raw.first_chunk()?).to_string(),
        NcType::Float => format_float(f32::from_be_bytes(*raw.first_chunk()?)),
        NcType::Double => format_float(f64::from_be_bytes(*raw.first_chunk()?)),
        NcType::Int64 => i64::from_be_bytes(*raw.first_chunk()?).to_string(),
        NcType::UInt64 => u64::from_be_bytes(*raw.first_chunk()?).to_string(),
        NcType::Float16 => format_half(u16::from_be_bytes(*raw.first_chunk()?)),
    })
}

/// A half as the shortest decimal that reads back as the same half, as
/// NumPy prints a `float16` (0.1, not the `f32` 0.099975586), written as
/// [`format_float`] writes. Every digit before the point is kept, so the
/// largest half is 65504, where NumPy prints 65500. A half has at most 5
/// significant digits.
fn format_half(bits: u16) -> String {
    let value = f64::from(half_to_f32(bits));
    if !value.is_finite() {
        return format_float(half_to_f32(bits));
    }
    // The digits after the first in the integer part: 4 for 65504.
    let whole = if value.abs() >= 1.0 {
        value.abs().log10().floor() as usize
    } else {
        0
    };
    for digits in whole..5 {
        // The nearest decimal of `digits + 1` significant digits, then its
        // neighbors in the last digit: at a power of two the gap below a half
        // is half the gap above, so the nearest can miss where the next one
        // up reads back (0.015625 is 0.01563).
        let nearest = format!("{:.digits$e}", value.abs());
        let Some((mantissa, exponent)) = nearest.split_once('e') else {
            continue;
        };
        let (Ok(mantissa), Ok(exponent)) = (
            mantissa.replace('.', "").parse::<u64>(),
            exponent.parse::<i32>(),
        ) else {
            continue;
        };
        let sign = if value.is_sign_negative() { "-" } else { "" };
        let scale = exponent - digits as i32;
        for candidate in [Some(mantissa), mantissa.checked_sub(1), Some(mantissa + 1)] {
            if let Some(m) = candidate
                && let Ok(shorter) = format!("{sign}{m}e{scale}").parse::<f64>()
                && f64_to_half(shorter) == bits
            {
                return format_float(shorter);
            }
        }
    }
    format_float(value)
}

/// Format a float as the shortest decimal string that round-trips at its own
/// precision — Rust's `Display`, which trims trailing zeros and never uses
/// exponent notation. Formatting from the native type (not a widened `f64`)
/// keeps small magnitudes exact: a GOES `scale_factor` ≈ 6.7e-7 prints in full
/// rather than rounding to `0.000001`, so the metadata table is lossless.
/// Signed zero normalizes to `0`.
fn format_float<T: std::fmt::Display>(v: T) -> String {
    let s = v.to_string();
    if s == "-0" { "0".to_string() } else { s }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A header cut one byte into `numrecs` or into a list tag, and a list tag
    /// that is not the one expected: each names its byte once (#2366).
    #[test]
    fn a_refusal_states_its_offset_once() {
        let error = parse_header(b"CDF\x01\0").unwrap_err();
        assert_eq!(
            error.to_string(),
            "parse error: truncated NetCDF header: needed 4 bytes, only 1 remains (at offset 4)"
        );
        let error = parse_header(b"CDF\x01\0\0\0\0\0").unwrap_err();
        assert_eq!(
            error.to_string(),
            "parse error: truncated NetCDF header: needed 4 bytes, only 1 remains (at byte 8)"
        );
        let error = parse_header(b"CDF\x01\0\0\0\0\0\0\0\x0b\0\0\0\0").unwrap_err();
        assert_eq!(
            error.to_string(),
            "parse error: expected list tag 0x0a (or ABSENT), got 0x0000000b (at byte 8)"
        );
    }

    /// This crate's element cap is core's, and it is the **whole-variable** one.
    ///
    /// The distinction is the whole reason #707 put two constants in core rather
    /// than one. Every other reader's cap bounds one *field* — a GRIB message's
    /// grid, a Zarr region — which is what a viewer draws, and 64 Mi of
    /// `Option<f64>` is a gigabyte of it. This one bounds an entire variable,
    /// every record and dimension, which for a reanalysis file is routinely an
    /// order of magnitude larger than any one slice of it. It used to say it
    /// matched the GRIB2 decode cap, and it did — but that was a *grid* cap that
    /// had drifted to this number, so they agreed by accident. Aliasing
    /// `MAX_FIELD_POINTS` instead would refuse files that read today.
    #[test]
    fn the_element_cap_is_cores_whole_variable_cap_not_its_field_cap() {
        assert_eq!(MAX_VAR_ELEMENTS, fieldglass_core::MAX_VARIABLE_ELEMENTS);
        // A `const` block, so the ordering is a compile-time claim: swapping
        // this alias to `MAX_FIELD_POINTS` would not build rather than not pass.
        const {
            assert!(
                MAX_VAR_ELEMENTS > fieldglass_core::MAX_FIELD_POINTS,
                "a whole variable is a bigger question than one field of it"
            );
        }
    }

    /// Build the smallest plausible CDF-1 file: magic, numrecs=0, no dims, no
    /// global atts, no vars.
    fn empty_cdf1() -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(b"CDF\x01");
        v.extend_from_slice(&0u32.to_be_bytes()); // numrecs
        v.extend_from_slice(&0u32.to_be_bytes()); // dim_list ABSENT tag
        v.extend_from_slice(&0u32.to_be_bytes()); // dim_list count 0
        v.extend_from_slice(&0u32.to_be_bytes()); // gatt_list ABSENT tag
        v.extend_from_slice(&0u32.to_be_bytes()); // gatt_list count 0
        v.extend_from_slice(&0u32.to_be_bytes()); // var_list ABSENT tag
        v.extend_from_slice(&0u32.to_be_bytes()); // var_list count 0
        v
    }

    #[test]
    fn float_attr_display_preserves_small_magnitudes() {
        // A GOES-style scale_factor ≈ 6.67e-7 stored as float32 must not round
        // to "0.000001"; it keeps its full float32 precision.
        let goes = (6.666_666_7e-7_f32).to_be_bytes();
        assert_eq!(
            render_numeric_values(&goes, NcType::Float),
            "0.00000066666666"
        );
        // Integer-valued floats stay clean (no trailing ".0"), and a two-element
        // array joins with ", ".
        let mut pair = Vec::new();
        pair.extend_from_slice(&(-89.0_f32).to_be_bytes());
        pair.extend_from_slice(&(89.0_f32).to_be_bytes());
        assert_eq!(render_numeric_values(&pair, NcType::Float), "-89, 89");
        // float64 keeps double precision; signed zero normalizes to "0".
        assert_eq!(
            render_numeric_values(&(0.1_f64).to_be_bytes(), NcType::Double),
            "0.1"
        );
        assert_eq!(
            render_numeric_values(&(-0.0_f64).to_be_bytes(), NcType::Double),
            "0"
        );
    }

    /// Every element decode takes its width from the type, so a slice too
    /// short for that type is `None` rather than an out-of-bounds read. This
    /// is what lets `decode_slab` drop its `elem` parameter: there is no second
    /// width left to disagree with `nc_type`.
    #[test]
    fn a_slice_shorter_than_its_type_decodes_to_none() {
        for nc_type in [
            NcType::Byte,
            NcType::UByte,
            NcType::Char,
            NcType::Short,
            NcType::UShort,
            NcType::Int,
            NcType::UInt,
            NcType::Float,
            NcType::Double,
            NcType::Int64,
            NcType::UInt64,
        ] {
            let elem = nc_type.element_size();
            let short = vec![0u8; elem - 1];
            assert_eq!(
                decode_element_f64(&short, nc_type),
                None,
                "{} accepted {} bytes",
                nc_type.name(),
                elem - 1
            );
            assert_eq!(render_element(&short, nc_type), None, "{}", nc_type.name());
            // Exactly its own width still decodes, and extra bytes past the
            // first element are ignored rather than refused.
            let whole = vec![0u8; elem];
            assert_eq!(decode_element_f64(&whole, nc_type), Some(0.0));
            assert!(decode_element_f64(&[0u8; 9], nc_type).is_some());
        }
    }

    /// A trailing partial element is dropped, not read past its end — the
    /// documented contract of both slab decode and attribute rendering.
    #[test]
    fn a_trailing_partial_element_is_dropped() {
        let mut raw = 1i32.to_be_bytes().to_vec();
        raw.extend_from_slice(&[0, 0]); // half of a second int
        assert_eq!(render_numeric_values(&raw, NcType::Int), "1");

        let mut out = Vec::new();
        decode_slab(&raw, NcType::Int, &Masked::NONE, &mut out);
        assert_eq!(out, vec![Some(1.0)]);
    }

    /// `decode_slab` runs its own loop per type (#2064), so it is a second
    /// copy of `decode_element_f64`. For every type, over pseudo-random
    /// bytes, at lengths around one element and the whole buffer, and with a
    /// fill that is in the data, NaN, and one that is not, the two agree bit
    /// for bit, and a value is masked exactly when it is a fill.
    #[test]
    fn decode_slab_agrees_with_decode_element_f64_for_every_type() {
        // xorshift64: reproducible and needs no crate.
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut bytes: Vec<u8> = (0..32 * 1024)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 24) as u8
            })
            .collect();
        // A signaling-NaN half first, big-endian, as a classic slab holds it.
        bytes[..2].copy_from_slice(&0x7c01u16.to_be_bytes());
        for nc_type in [
            NcType::Byte,
            NcType::Char,
            NcType::Short,
            NcType::Int,
            NcType::Float,
            NcType::Double,
            NcType::UByte,
            NcType::UShort,
            NcType::UInt,
            NcType::Int64,
            NcType::UInt64,
            NcType::Float16,
        ] {
            let w = nc_type.element_size();
            let present = decode_element_f64(&bytes[w..], nc_type).unwrap();
            // A 64-bit element's exact text, as an attribute renders it.
            let exact = render_element(&bytes[w..], nc_type).expect("an element");
            let wide = is_wide_integer(nc_type);
            for (fill, text) in [
                (present, exact),
                (f64::NAN, "NaN".to_string()),
                (0.123_456_789, "0.123456789".to_string()),
            ] {
                let fills = Masked::of_variable(
                    nc_type,
                    std::iter::once(MaskSource {
                        name: "_FillValue",
                        nc_type,
                        values: &[fill],
                        display: &text,
                    }),
                );
                for len in [0, 1, w - 1, w, w + 1, bytes.len()] {
                    let slab = &bytes[..len];
                    let mut got = Vec::new();
                    decode_slab(slab, nc_type, &fills, &mut got);
                    let want: Vec<f64> = slab
                        .chunks_exact(w)
                        .filter_map(|c| decode_element_f64(c, nc_type))
                        .collect();
                    assert_eq!(got.len(), want.len(), "{nc_type:?} {len}");
                    for (i, (got, want)) in got.iter().zip(&want).enumerate() {
                        // A 64-bit element is masked by its own bits, not by
                        // every one that widens alike (#2496).
                        let masked = if wide {
                            let element = slab[i * w..(i + 1) * w].try_into().expect("8 bytes");
                            fills.contains_bits(u64::from_be_bytes(element))
                        } else {
                            fills.contains(*want)
                        };
                        if masked {
                            assert_eq!(*got, None, "{nc_type:?} {len} [{i}]");
                        } else {
                            let got = got.unwrap_or_else(|| panic!("{nc_type:?} {len} [{i}]"));
                            assert_eq!(got.to_bits(), want.to_bits(), "{nc_type:?} {len} [{i}]");
                        }
                    }
                }
            }
        }
    }

    /// A numeric attribute declaring zero elements has no first value: the
    /// empty byte slice is simply too short for one element.
    #[test]
    fn a_zero_element_numeric_attribute_has_no_first_value() {
        let mut v = Vec::new();
        v.extend_from_slice(b"CDF\x01");
        v.extend_from_slice(&0u32.to_be_bytes()); // numrecs
        v.extend_from_slice(&0u32.to_be_bytes()); // dim_list ABSENT tag
        v.extend_from_slice(&0u32.to_be_bytes()); // dim_list count 0
        v.extend_from_slice(&NC_ATTRIBUTE.to_be_bytes()); // gatt_list
        v.extend_from_slice(&1u32.to_be_bytes()); // one attribute
        v.extend_from_slice(&4u32.to_be_bytes()); // name length
        v.extend_from_slice(b"none"); // name, already word-aligned
        v.extend_from_slice(&4u32.to_be_bytes()); // nc_type = NC_INT
        v.extend_from_slice(&0u32.to_be_bytes()); // nelems = 0
        v.extend_from_slice(&0u32.to_be_bytes()); // var_list ABSENT tag
        v.extend_from_slice(&0u32.to_be_bytes()); // var_list count 0

        let h = parse_header(&v).unwrap();
        let att = &h.global_attributes[0];
        assert_eq!(att.name, "none");
        assert_eq!(att.nelems, 0);
        assert_eq!(att.value, "");
        assert!(att.values.is_empty());
        assert_eq!(att.first_value(), None);
    }

    /// Every element of a numeric attribute is kept, at the precision it was
    /// stored in. The display text is not that: a `float` prints in its
    /// shortest 32-bit form, which parses back to a different `f64` than the
    /// stored value widened — and widened is what the data is compared with.
    #[test]
    fn a_numeric_attribute_keeps_every_element_at_its_stored_precision() {
        let (low, high) = (0.1f32, 6.7e-7f32);
        let mut v = Vec::new();
        v.extend_from_slice(b"CDF\x01");
        v.extend_from_slice(&0u32.to_be_bytes()); // numrecs
        v.extend_from_slice(&0u32.to_be_bytes()); // dim_list ABSENT tag
        v.extend_from_slice(&0u32.to_be_bytes()); // dim_list count 0
        v.extend_from_slice(&NC_ATTRIBUTE.to_be_bytes()); // gatt_list
        v.extend_from_slice(&1u32.to_be_bytes()); // one attribute
        v.extend_from_slice(&11u32.to_be_bytes()); // name length
        v.extend_from_slice(b"valid_range\0"); // name, padded to a word
        v.extend_from_slice(&5u32.to_be_bytes()); // nc_type = NC_FLOAT
        v.extend_from_slice(&2u32.to_be_bytes()); // nelems = 2
        v.extend_from_slice(&low.to_be_bytes());
        v.extend_from_slice(&high.to_be_bytes());
        v.extend_from_slice(&0u32.to_be_bytes()); // var_list ABSENT tag
        v.extend_from_slice(&0u32.to_be_bytes()); // var_list count 0

        let h = parse_header(&v).unwrap();
        let att = &h.global_attributes[0];
        assert_eq!(att.values, vec![f64::from(low), f64::from(high)]);
        assert_eq!(att.first_value(), Some(f64::from(low)));
        assert_eq!(att.value, format!("{low}, {high}"));
        assert_ne!(
            format!("{low}").parse::<f64>().unwrap(),
            f64::from(low),
            "the display text is not the stored value"
        );
    }

    /// A half's text is the shortest decimal that reads back as it, as NumPy
    /// prints a `float16`, not the `f32` it widens to, keeping its integer
    /// part whole.
    #[test]
    fn a_half_renders_as_its_shortest_decimal() {
        for (bits, text) in [
            (0x2e66, "0.1"),
            (0x3c00, "1"),
            (0x3e00, "1.5"),
            (0x0001, "0.00000006"),
            (0x7bff, "65504"),
            (0xf0e2, "-10000"),
            (0x3555, "0.3333"),
            (0x63d1, "1000.5"),
            (0x8000, "0"),
            (0xfc00, "-inf"),
            (0x7e00, "NaN"),
        ] {
            assert_eq!(format_half(bits), text, "{bits:#06x}");
        }
        assert_eq!(format_half(0x2400), "0.01563");
        assert_eq!(format_half(0xa400), "-0.01563");
        for bits in (0..0x7c00u16).chain(0x8000..0xfc00) {
            let text = format_half(bits);
            let back = f64_to_half(text.parse().unwrap());
            assert!(
                back == bits || (bits == 0x8000 && back == 0),
                "{bits:#06x} {text}"
            );
            // As few significant digits as any decimal that reads back as the
            // half (what NumPy prints), found here by search, not by
            // `format_half`; but never fewer than the integer part has.
            let value = f64::from(half_to_f32(bits));
            let whole = if value.abs() >= 1.0 {
                value.abs().log10().floor() as usize + 1
            } else {
                1
            };
            assert_eq!(
                significant_digits(&text),
                shortest_digits(bits).max(whole),
                "{bits:#06x} {text}"
            );
        }
    }

    /// The fewest significant digits of a decimal that rounds to the half
    /// `bits`, by trying every mantissa of each length near the value.
    fn shortest_digits(bits: u16) -> usize {
        let value = f64::from(half_to_f32(bits)).abs();
        if value == 0.0 {
            return 1;
        }
        let sign = if bits & 0x8000 != 0 { "-" } else { "" };
        let top = value.log10().floor() as i32;
        (1..=5)
            .find(|&k| {
                // Both decades the value might be written in: a mantissa of
                // `k` digits times a power of ten, two either side of it.
                [top, top + 1].into_iter().any(|e| {
                    let scale = e - k as i32 + 1;
                    let middle = (value / 10f64.powi(scale)).round() as i64;
                    (middle - 2..=middle + 2).any(|m| {
                        m > 0
                            && m < 10i64.pow(k as u32)
                            && format!("{sign}{m}e{scale}")
                                .parse::<f64>()
                                .is_ok_and(|d| f64_to_half(d) == bits)
                    })
                })
            })
            .expect("five digits name every half")
    }

    /// The significant digits a plain decimal (no exponent) is written with:
    /// leading zeros dropped; an integer keeps its trailing zeros.
    fn significant_digits(text: &str) -> usize {
        let digits = text.trim_start_matches('-');
        if digits == "0" {
            return 1;
        }
        match digits.split_once('.') {
            Some(("0", frac)) => frac.trim_start_matches('0').len(),
            Some((int, frac)) => int.len() + frac.len(),
            None => digits.len(),
        }
    }

    #[test]
    fn every_nc_type_maps_to_an_element_type_and_back() {
        for nc_type in [
            NcType::Byte,
            NcType::Char,
            NcType::Short,
            NcType::Int,
            NcType::Float,
            NcType::Double,
            NcType::UByte,
            NcType::UShort,
            NcType::UInt,
            NcType::Int64,
            NcType::UInt64,
            NcType::Float16,
        ] {
            assert_eq!(
                NcType::from_element_type(&nc_type.element_type()),
                Some(nc_type)
            );
        }
        let odd_width = fieldglass_core::array::ElementType::Int(24);
        assert_eq!(NcType::from_element_type(&odd_width), None);
    }

    #[test]
    fn empty_header_round_trips() {
        let h = parse_header(&empty_cdf1()).unwrap();
        assert_eq!(h.version, ClassicVersion::Cdf1);
        assert_eq!(h.numrecs, Some(0));
        assert!(h.dimensions.is_empty());
        assert!(h.global_attributes.is_empty());
        assert!(h.variables.is_empty());
    }

    #[test]
    fn truncated_after_magic_errors() {
        let bytes = b"CDF\x01\x00\x00";
        let err = parse_header(bytes).unwrap_err();
        assert!(matches!(err, FieldglassError::Parse(_)));
    }

    /// Versions 1, 2 and 5 are defined. A byte above 5 may be a newer
    /// version; 0, 3 and 4 were never assigned, so they are damage (#2260).
    #[test]
    fn a_version_byte_follows_the_specification() {
        for (version, damaged) in [(0u8, true), (3, true), (4, true), (6, false), (9, false)] {
            let mut bytes = b"CDF\x00\x00\x00\x00\x00".to_vec();
            bytes[3] = version;
            let err = parse_header(&bytes).unwrap_err();
            if damaged {
                assert!(
                    matches!(err, FieldglassError::Parse(_)),
                    "{version}: {err:?}"
                );
            } else {
                assert!(
                    matches!(err, FieldglassError::UnsupportedSection(_)),
                    "{version}: {err:?}"
                );
            }
        }
    }

    #[test]
    fn bogus_magic_errors() {
        let bytes = b"NOPE\x00\x00\x00\x00";
        let err = parse_header(bytes).unwrap_err();
        assert!(matches!(err, FieldglassError::InvalidMagic { .. }));
    }

    #[test]
    fn streaming_numrecs_without_record_variables_is_zero() {
        let mut v = Vec::new();
        v.extend_from_slice(b"CDF\x01");
        v.extend_from_slice(&0xFFFF_FFFFu32.to_be_bytes());
        v.extend_from_slice(&0u32.to_be_bytes()); // ABSENT dim
        v.extend_from_slice(&0u32.to_be_bytes());
        v.extend_from_slice(&0u32.to_be_bytes()); // ABSENT gatt
        v.extend_from_slice(&0u32.to_be_bytes());
        v.extend_from_slice(&0u32.to_be_bytes()); // ABSENT var
        v.extend_from_slice(&0u32.to_be_bytes());
        let h = parse_header(&v).unwrap();
        assert_eq!(h.numrecs, Some(0));
    }

    /// The streaming count is whole records from the lowest record `begin`,
    /// and 0 wherever there is no record to count (#1008).
    #[test]
    fn a_streaming_count_is_the_whole_records_from_the_first_record_variable() {
        // Two record variables, 8 + 4 = 12 bytes a record, the first record
        // starting at 100 whichever variable is declared first.
        let two = vec![
            var("b", vec![0, 1], NcType::Int, 4, 108),
            var("a", vec![0], NcType::Double, 8, 100),
            var("fixed", vec![1], NcType::Int, 4, 96),
        ];
        let header = record_header(0, 1, two);
        for (size, want) in [
            (0, 0),
            (99, 0),
            (100, 0),
            (111, 0),
            (112, 1),
            (123, 1),
            (124, 2),
            (100 + 12 * 1000 + 11, 1000),
            (u64::MAX, (u64::MAX - 100) / 12),
        ] {
            assert_eq!(streaming_record_count(&header, size), want, "size {size}");
        }
        // Exactly one record variable of bytes or shorts: its records are
        // unpadded (#204), so `recsize` is 3 bytes or 2, not the padded 4.
        let bytes = record_header(0, 3, vec![var("b", vec![0, 1], NcType::Byte, 4, 100)]);
        let shorts = record_header(0, 1, vec![var("s", vec![0, 1], NcType::Short, 4, 100)]);
        for (size, want_bytes, want_shorts) in [
            (100, 0, 0),
            (102, 0, 1),
            (103, 1, 1),
            (108, 2, 4),
            (109, 3, 4),
        ] {
            assert_eq!(
                streaming_record_count(&bytes, size),
                want_bytes,
                "byte, size {size}"
            );
            assert_eq!(
                streaming_record_count(&shorts, size),
                want_shorts,
                "short, size {size}"
            );
        }
        // No record variable: nothing to count.
        let fixed = record_header(0, 1, vec![var("f", vec![1], NcType::Int, 4, 96)]);
        assert_eq!(streaming_record_count(&fixed, 1 << 40), 0);
        // A record slab that overflows `u64` has no `recsize`, and every read
        // of a record variable refuses it; the count is 0, not an error.
        let huge = ClassicHeader {
            dimensions: vec![
                record_dims(1).remove(0),
                ClassicDimension {
                    name: "y".to_string(),
                    length: u64::MAX,
                    is_record: false,
                },
            ],
            ..record_header(0, 1, vec![var("h", vec![0, 1], NcType::Double, 0, 0)])
        };
        assert!(record_size(&huge).is_err());
        assert_eq!(streaming_record_count(&huge, u64::MAX), 0);
    }

    // -- value decode -------------------------------------------------------
    //
    // The bundled fixtures all have `numrecs == 0`, so the record-interleave
    // path is exercised here against hand-built headers + data buffers, with
    // public struct fields standing in for the parser. (The fixtures cover
    // fixed-variable decode against a `netCDF4` oracle.)

    fn var(
        name: &str,
        dim_ids: Vec<u32>,
        nc_type: NcType,
        vsize: u64,
        begin: u64,
    ) -> ClassicVariable {
        ClassicVariable {
            name: name.to_string(),
            dim_ids,
            nc_type,
            attributes: Vec::new(),
            vsize,
            begin,
            begin_at: 0,
        }
    }

    fn fill_attr(value: f64, nc_type: NcType) -> ClassicAttribute {
        named_attr("_FillValue", value, nc_type)
    }

    fn named_attr(name: &str, value: f64, nc_type: NcType) -> ClassicAttribute {
        ClassicAttribute {
            name: name.to_string(),
            nc_type,
            nelems: 1,
            value: value.to_string(),
            values: vec![value],
        }
    }

    #[test]
    fn missing_sentinels_collect_fill_and_missing_value() {
        let mut v = var("t", vec![0], NcType::Short, 4, 0);
        assert!(v.missing_sentinels().is_empty(), "no attrs -> no sentinels");
        v.attributes
            .push(named_attr("missing_value", -8.0, NcType::Short));
        v.attributes.push(fill_attr(-9.0, NcType::Short));
        // _FillValue first, then missing_value, regardless of declaration order.
        assert_eq!(v.missing_sentinels(), vec![-9.0, -8.0]);
    }

    #[test]
    fn fixed_variable_masks_missing_value() {
        // A variable that marks gaps with `missing_value` and no `_FillValue`
        // still masks them (the gap this fixes).
        let mut v = var("t", vec![0], NcType::Float, 8, 4);
        v.attributes
            .push(named_attr("missing_value", -1.0, NcType::Float));
        let header = ClassicHeader {
            version: ClassicVersion::Cdf1,
            numrecs: Some(0),
            dimensions: vec![ClassicDimension {
                name: "x".to_string(),
                length: 2,
                is_record: false,
            }],
            global_attributes: Vec::new(),
            variables: vec![v],
            layout: HeaderLayout::default(),
        };
        let mut data = vec![0u8; 4];
        data.extend_from_slice(&7.5f32.to_be_bytes());
        data.extend_from_slice(&(-1.0f32).to_be_bytes());
        let out = decode_variable_raw(&header, &data, 0).unwrap();
        assert_eq!(out, vec![Some(7.5), None]);
    }

    /// A classic whole-variable read meets the byte budget for its own type
    /// (#943): 100 M `double`s, 2.4 GB at 24 bytes each, are refused where 100 M
    /// `byte`s, 1.7 GB at 17, are not. The header is all `variable_plan` reads,
    /// so no data is needed. A region of the refused variable still plans,
    /// since a region is bounded by itself (#939).
    // `&[5..10]` is a region of one axis, not a mistyped `Vec` of its values.
    #[allow(clippy::single_range_in_vec_init)]
    #[test]
    fn a_whole_read_meets_the_byte_budget_for_its_type() {
        use fieldglass_core::array::ArrayError;

        const COUNT: u64 = 100_000_000;
        let header = |nc_type: NcType, is_record: bool| ClassicHeader {
            version: ClassicVersion::Cdf5,
            numrecs: Some(if is_record { COUNT } else { 0 }),
            dimensions: vec![ClassicDimension {
                name: "n".to_string(),
                length: if is_record { 0 } else { COUNT },
                is_record,
            }],
            global_attributes: Vec::new(),
            variables: vec![var("v", vec![0], nc_type, 0, 1024)],
            layout: HeaderLayout::default(),
        };
        for is_record in [false, true] {
            let refused = variable_plan(&header(NcType::Double, is_record), 0)
                .expect_err("2.4 GB of doubles is past the budget");
            assert!(
                matches!(
                    refused,
                    FieldglassError::Array(ArrayError::VariableTooLarge {
                        elements: COUNT,
                        element_bytes: 8,
                        ..
                    })
                ),
                "record {is_record}: {refused:?}"
            );
            // A record variable's plan is a range per record, 100 M of them,
            // so the narrower type is checked on the fixed variable alone.
            if !is_record {
                assert!(
                    variable_plan(&header(NcType::Byte, is_record), 0).is_ok(),
                    "1.7 GB of bytes is inside the budget"
                );
            }
            let plane = region_plan(&header(NcType::Double, is_record), 0, &[5..10])
                .expect("a region is not held to the whole-variable budget");
            assert_eq!(plane.iter().map(|r| r.len).sum::<u64>(), 5 * 8);
        }
    }

    #[test]
    fn fixed_variable_decodes_contiguously() {
        let header = ClassicHeader {
            version: ClassicVersion::Cdf1,
            numrecs: Some(0),
            dimensions: vec![ClassicDimension {
                name: "z".to_string(),
                length: 3,
                is_record: false,
            }],
            global_attributes: Vec::new(),
            variables: vec![var("z", vec![0], NcType::Double, 24, 8)],
            layout: HeaderLayout::default(),
        };
        let mut data = vec![0u8; 8];
        for v in [1.5f64, -2.0, 4.25] {
            data.extend_from_slice(&v.to_be_bytes());
        }
        let out = decode_variable_raw(&header, &data, 0).unwrap();
        assert_eq!(out, vec![Some(1.5), Some(-2.0), Some(4.25)]);
    }

    #[test]
    fn fixed_variable_masks_fill() {
        let mut v = var("t", vec![0], NcType::Float, 8, 4);
        v.attributes.push(fill_attr(-999.0, NcType::Float));
        let header = ClassicHeader {
            version: ClassicVersion::Cdf1,
            numrecs: Some(0),
            dimensions: vec![ClassicDimension {
                name: "x".to_string(),
                length: 2,
                is_record: false,
            }],
            global_attributes: Vec::new(),
            variables: vec![v],
            layout: HeaderLayout::default(),
        };
        let mut data = vec![0u8; 4];
        data.extend_from_slice(&12.5f32.to_be_bytes());
        data.extend_from_slice(&(-999.0f32).to_be_bytes());
        let out = decode_variable_raw(&header, &data, 0).unwrap();
        assert_eq!(out, vec![Some(12.5), None]);
    }

    #[test]
    fn record_variables_interleave() {
        // Two record variables share a 3-record unlimited dim. Per-record
        // layout: [a: 1 double = 8B][b: 2 doubles = 16B], recsize = 24.
        let dimensions = vec![
            ClassicDimension {
                name: "time".to_string(),
                length: 0,
                is_record: true,
            },
            ClassicDimension {
                name: "z".to_string(),
                length: 2,
                is_record: false,
            },
        ];
        let begin_a = 100u64;
        let begin_b = 108u64; // begin_a + vsize_a (8)
        let mut b = var("b", vec![0, 1], NcType::Double, 16, begin_b);
        b.attributes.push(fill_attr(-1.0, NcType::Double));
        let header = ClassicHeader {
            version: ClassicVersion::Cdf1,
            numrecs: Some(3),
            dimensions,
            global_attributes: Vec::new(),
            variables: vec![var("a", vec![0], NcType::Double, 8, begin_a), b],
            layout: HeaderLayout::default(),
        };

        let recsize = 24usize;
        let mut data = vec![0u8; 100 + 3 * recsize];
        for r in 0..3usize {
            let base = 100 + r * recsize;
            data[base..base + 8].copy_from_slice(&((r as f64) * 10.0).to_be_bytes());
            let b0 = (r as f64) * 10.0 + 1.0;
            // Mask the very first b element to exercise fill handling.
            let b0 = if r == 0 { -1.0 } else { b0 };
            data[base + 8..base + 16].copy_from_slice(&b0.to_be_bytes());
            data[base + 16..base + 24].copy_from_slice(&((r as f64) * 10.0 + 2.0).to_be_bytes());
        }

        let a = decode_variable_raw(&header, &data, 0).unwrap();
        assert_eq!(a, vec![Some(0.0), Some(10.0), Some(20.0)]);
        assert_eq!(variable_shape(&header, 0).unwrap(), vec![3]);

        let b = decode_variable_raw(&header, &data, 1).unwrap();
        assert_eq!(
            b,
            vec![
                None,       // record 0, z=0 — masked fill
                Some(2.0),  // record 0, z=1
                Some(11.0), // record 1, z=0
                Some(12.0),
                Some(21.0),
                Some(22.0),
            ]
        );
        assert_eq!(variable_shape(&header, 1).unwrap(), vec![3, 2]);
    }

    #[test]
    fn single_record_variable_has_unpadded_stride() {
        // One record variable of an odd byte width: `vsize` is the unpadded
        // 2-byte slab, so recsize == 2 and records pack with no padding.
        let header = ClassicHeader {
            version: ClassicVersion::Cdf1,
            numrecs: Some(3),
            dimensions: vec![ClassicDimension {
                name: "time".to_string(),
                length: 0,
                is_record: true,
            }],
            global_attributes: Vec::new(),
            variables: vec![var("s", vec![0], NcType::Short, 2, 0)],
            layout: HeaderLayout::default(),
        };
        let mut data = Vec::new();
        for s in [7i16, -8, 9] {
            data.extend_from_slice(&s.to_be_bytes());
        }
        let out = decode_variable_raw(&header, &data, 0).unwrap();
        assert_eq!(out, vec![Some(7.0), Some(-8.0), Some(9.0)]);
    }

    #[test]
    fn empty_record_variable_decodes_to_nothing() {
        let header = ClassicHeader {
            version: ClassicVersion::Cdf1,
            numrecs: Some(0),
            dimensions: vec![ClassicDimension {
                name: "time".to_string(),
                length: 0,
                is_record: true,
            }],
            global_attributes: Vec::new(),
            variables: vec![var("a", vec![0], NcType::Double, 8, 8)],
            layout: HeaderLayout::default(),
        };
        let out = decode_variable_raw(&header, &[0u8; 8], 0).unwrap();
        assert!(out.is_empty());
    }

    #[test]
    fn char_variable_is_rejected() {
        let header = ClassicHeader {
            version: ClassicVersion::Cdf1,
            numrecs: Some(0),
            dimensions: vec![ClassicDimension {
                name: "n".to_string(),
                length: 4,
                is_record: false,
            }],
            global_attributes: Vec::new(),
            variables: vec![var("label", vec![0], NcType::Char, 4, 8)],
            layout: HeaderLayout::default(),
        };
        let err = decode_variable_raw(&header, &[0u8; 12], 0).unwrap_err();
        assert!(matches!(err, FieldglassError::UnsupportedSection(_)));
    }

    #[test]
    fn out_of_range_index_errors() {
        let header = ClassicHeader {
            version: ClassicVersion::Cdf1,
            numrecs: Some(0),
            dimensions: Vec::new(),
            global_attributes: Vec::new(),
            variables: Vec::new(),
            layout: HeaderLayout::default(),
        };
        // The header declares no variables, so index 0 is already past the
        // end — and the error now says so rather than only that something was
        // out of range.
        let err = decode_variable_raw(&header, &[], 0).unwrap_err();
        assert!(
            matches!(err, FieldglassError::OutOfRange { index: 0, bound: 0 }),
            "expected OutOfRange {{ index: 0, bound: 0 }}, got {err:?}"
        );
    }

    #[test]
    fn data_region_past_eof_errors() {
        let header = ClassicHeader {
            version: ClassicVersion::Cdf1,
            numrecs: Some(0),
            dimensions: vec![ClassicDimension {
                name: "z".to_string(),
                length: 4,
                is_record: false,
            }],
            global_attributes: Vec::new(),
            variables: vec![var("z", vec![0], NcType::Double, 32, 8)],
            layout: HeaderLayout::default(),
        };
        // Declares 4 doubles at offset 8 but the buffer is far too short.
        let err = decode_variable_raw(&header, &[0u8; 16], 0).unwrap_err();
        assert!(matches!(err.kind(), FieldglassError::Parse(_)), "{err}");
    }

    // #204: the record stride comes from shapes and types, never from `vsize`.

    fn record_dims(x: u64) -> Vec<ClassicDimension> {
        vec![
            ClassicDimension {
                name: "time".to_string(),
                length: 0,
                is_record: true,
            },
            ClassicDimension {
                name: "x".to_string(),
                length: x,
                is_record: false,
            },
        ]
    }

    fn record_header(numrecs: u64, x: u64, variables: Vec<ClassicVariable>) -> ClassicHeader {
        ClassicHeader {
            version: ClassicVersion::Cdf1,
            numrecs: Some(numrecs),
            dimensions: record_dims(x),
            global_attributes: Vec::new(),
            variables,
            layout: HeaderLayout::default(),
        }
    }

    /// The split between the fixed data and the records is kept for the file
    /// size it was worked out at, and worked out again at another (#2504).
    /// Here the record variable `r` begins inside the fixed variable `a`'s
    /// data: in the whole 40-byte file `a` is in place and `r` is refused for
    /// starting before `a` ends, while in a file cut to 34 bytes `a` runs
    /// past the end and so places nothing, and `r` is refused for running
    /// past the end instead.
    #[test]
    fn the_kept_split_is_the_one_for_the_size_read() {
        let header = || {
            let mut a = var("a", vec![1], NcType::Double, 8, 28);
            a.begin_at = 20;
            let mut r = var("r", vec![0], NcType::Double, 8, 32);
            r.begin_at = 24;
            record_header(1, 1, vec![a, r])
        };
        let printed = |r: Result<Vec<Option<f64>>, FieldglassError>| match r {
            Ok(v) => format!("{v:?}"),
            Err(e) => format!("{e}"),
        };
        let bytes = [0u8; 40];
        let kept = header();
        let whole = printed(decode_variable_raw(&kept, &bytes, 1));
        assert!(whole.contains("before the end of the fixed"), "{whole}");
        for size in [34, 40, 34] {
            let data = &bytes[..size];
            assert_eq!(
                printed(decode_variable_raw(&kept, data, 1)),
                printed(decode_variable_raw(&header(), data, 1)),
                "a {size}-byte file"
            );
        }
        let cut = printed(decode_variable_raw(&kept, &bytes[..34], 1));
        assert!(!cut.contains("before the end of the fixed"), "{cut}");
    }

    #[test]
    fn a_lone_record_variable_ignores_its_padded_vsize() {
        // One `short` per record. The spec has the writer store `vsize = 4`,
        // the padded size, and lay the records 2 bytes apart; reading them 4
        // apart ran off the end of the file.
        let header = record_header(3, 1, vec![var("s", vec![0], NcType::Short, 4, 0)]);
        let mut data = Vec::new();
        for s in [7i16, -8, 9] {
            data.extend_from_slice(&s.to_be_bytes());
        }
        let out = decode_variable_raw(&header, &data, 0).unwrap();
        assert_eq!(out, vec![Some(7.0), Some(-8.0), Some(9.0)]);
    }

    #[test]
    fn a_wrong_vsize_does_not_move_the_records() {
        // `vsize` is redundant; CDF-1 and CDF-2 even store 2^32 - 1 in it for
        // a variable too large for the field. Two record variables of 1 and 2
        // doubles are 24 bytes a record whatever their `vsize` says.
        let header = record_header(
            2,
            2,
            vec![
                var("a", vec![0], NcType::Double, 0xFFFF_FFFF, 0),
                var("b", vec![0, 1], NcType::Double, 0, 8),
            ],
        );
        let mut data = Vec::new();
        for v in [1.0f64, 2.0, 3.0, 4.0, 5.0, 6.0] {
            data.extend_from_slice(&v.to_be_bytes());
        }
        assert_eq!(
            decode_variable_raw(&header, &data, 0).unwrap(),
            vec![Some(1.0), Some(4.0)]
        );
        assert_eq!(
            decode_variable_raw(&header, &data, 1).unwrap(),
            vec![Some(2.0), Some(3.0), Some(5.0), Some(6.0)]
        );
    }

    #[test]
    fn a_slab_whose_end_overflows_is_an_error() {
        let header = ClassicHeader {
            version: ClassicVersion::Cdf5,
            numrecs: Some(0),
            dimensions: record_dims(1)[1..].to_vec(),
            global_attributes: Vec::new(),
            variables: vec![var("z", vec![0], NcType::Double, 8, u64::MAX - 3)],
            layout: HeaderLayout::default(),
        };
        let err = variable_plan(&header, 0).unwrap_err();
        assert!(format!("{err}").contains("overflows u64"), "{err}");
    }

    /// A shape a refusal quotes reads `a × b`, not as a Rust list.
    #[test]
    fn a_shape_that_overflows_reads_in_words() {
        let mut dims = record_dims(1 << 40)[1..].to_vec();
        dims.push(ClassicDimension {
            name: "y".to_string(),
            length: 1 << 40,
            is_record: false,
        });
        let header = ClassicHeader {
            version: ClassicVersion::Cdf5,
            numrecs: Some(0),
            dimensions: dims,
            global_attributes: Vec::new(),
            variables: vec![var("z", vec![0, 1], NcType::Double, 8, 0)],
            layout: HeaderLayout::default(),
        };
        let err = variable_plan(&header, 0).unwrap_err().to_string();
        assert!(
            err.contains("shape 1099511627776 × 1099511627776 overflows"),
            "{err}"
        );
        assert!(!err.contains('['), "{err}");
    }

    #[test]
    fn a_record_offset_that_overflows_is_an_error() {
        // The second record variable is 2^62 bytes a record, so record 4 of
        // the first starts past `u64::MAX`.
        let mut dims = record_dims(1);
        dims.push(ClassicDimension {
            name: "huge".to_string(),
            length: 1 << 59,
            is_record: false,
        });
        let header = ClassicHeader {
            version: ClassicVersion::Cdf5,
            numrecs: Some(5),
            dimensions: dims,
            global_attributes: Vec::new(),
            variables: vec![
                var("a", vec![0], NcType::Double, 8, 0),
                var("big", vec![0, 2], NcType::Double, 0, 8),
            ],
            layout: HeaderLayout::default(),
        };
        let err = variable_plan(&header, 0).unwrap_err();
        assert!(format!("{err}").contains("overflows u64"), "{err}");
    }

    #[test]
    fn a_record_slab_that_overflows_fails_the_stride() {
        // Another record variable's shape overflows, so no record stride
        // exists and no record variable can be placed.
        let mut dims = record_dims(1);
        dims.push(ClassicDimension {
            name: "huge".to_string(),
            length: u64::MAX / 2,
            is_record: false,
        });
        let header = ClassicHeader {
            version: ClassicVersion::Cdf5,
            numrecs: Some(1),
            dimensions: dims,
            global_attributes: Vec::new(),
            variables: vec![
                var("a", vec![0], NcType::Double, 8, 0),
                var("big", vec![0, 2, 2], NcType::Double, 0, 8),
            ],
            layout: HeaderLayout::default(),
        };
        let err = variable_plan(&header, 0).unwrap_err();
        assert!(
            format!("{err}").contains("its bytes per record overflow"),
            "{err}"
        );
    }

    #[test]
    fn a_plan_past_the_end_of_the_source_fails_before_any_read() {
        // Three records of one double, 8 bytes apart, from offset 8: the file
        // needs 32 bytes and has 31.
        let header = record_header(3, 1, vec![var("a", vec![0], NcType::Double, 8, 8)]);
        let err = decode_variable_raw(&header, &[0u8; 31], 0).unwrap_err();
        assert!(
            format!("{err}").contains("numrecs says 3 records, and the 31-byte file holds 2"),
            "{err}"
        );
        assert!(decode_variable_raw(&header, &[0u8; 32], 0).is_ok());
    }

    /// A region whose last record's offset overflows `u64` is past the end of
    /// any file, and is refused at `numrecs` when the first record fits, as a
    /// record past the end is (#2443), not as an overflow with no place.
    // A one-axis region is one range, not a mistyped `Vec` of its values.
    #[allow(clippy::single_range_in_vec_init)]
    #[test]
    fn a_region_record_past_u64_is_at_numrecs() {
        let mut header = record_header(1, 1, vec![var("a", vec![0], NcType::Double, 8, 8)]);
        header.numrecs = Some(u64::MAX / 4);
        let last = u64::MAX / 4 - 1;
        let err = region_fetch_plan(&header, 0, &[last..last + 1], 16).unwrap_err();
        let location = err.location().expect("a location");
        assert_eq!(location.byte_offset, Some(NUMRECS_AT), "{err}");
        assert_eq!(location.variable.as_deref(), Some("a"), "{err}");
        assert!(
            format!("{err}").contains("file holds 1 of this variable's records"),
            "{err}"
        );
    }

    /// `begin_at` sits in the padding after `nc_type`, so a parsed header
    /// costs what it did before it was kept (#2443): the perf gate's peak
    /// heap rows count every byte of every variable.
    #[cfg(target_pointer_width = "64")]
    #[test]
    fn keeping_where_begin_is_does_not_grow_a_variable() {
        assert_eq!(std::mem::size_of::<ClassicVariable>(), 96);
    }

    /// A parsed variable knows where its `begin` field is.
    #[test]
    fn a_parsed_variable_knows_where_its_begin_is() {
        const ERSST: &[u8] = include_bytes!("../tests/fixtures/ersst_v5_187001_cdf1.nc");
        let header = parse_header(ERSST).expect("classic header");
        assert!(!header.variables.is_empty());
        for v in &header.variables {
            // CDF-1 writes `begin` in 4 bytes.
            let at = v.begin_at as usize;
            let raw: [u8; 4] = ERSST[at..at + 4].try_into().expect("4 bytes");
            assert_eq!(u64::from(u32::from_be_bytes(raw)), v.begin, "{}", v.name);
        }
    }

    // NetCDF classic decodes through the `ByteSource` seam (#438, ADR-0005).
    //
    // ADR-0005 asks decoders to record the addresses they discover so a fetch plan
    // can be replayed without re-traversing, and credits NetCDF classic with the
    // *strong* form of that: every offset is in the header, so a complete plan
    // exists before a data byte is touched.
    //
    // This file is where that claim is checked rather than asserted. The plan must
    // be exactly what the decode reads — not a superset, which would make a remote
    // transport fetch bytes nobody wants, and not a subset, which would make it
    // miss some and fall back to a per-slab round trip.
    //
    // Moved here from `tests/classic_byte_source.rs` (#1076): every test compares
    // crate-private entry points (`variable_plan`, the slice and `ByteSource`
    // decodes over a separately parsed header), which the public reader does not
    // expose.
    mod byte_source {
        use super::super::*;
        use fieldglass_core::testing::{Fetching, Recording, Short};

        /// A classic file with a record (unlimited) variable, so the multi-range plan is
        /// exercised and not just the contiguous one.
        const WRF: &[u8] = include_bytes!("../tests/fixtures/wrf_lambert.nc");
        /// A classic file with only fixed variables.
        const ERSST: &[u8] = include_bytes!("../tests/fixtures/ersst_v5_187001_cdf1.nc");

        /// A header that has kept its layout reads every variable as a header
        /// parsed afresh does (#2504): at every file size, after reads at
        /// another size, and for the plan, which knows no size. Each read is
        /// compared by what it returns, values or refusal.
        #[test]
        fn a_kept_layout_reads_as_a_fresh_header_does() {
            for bytes in [WRF, ERSST] {
                let kept = parse_header(bytes).expect("classic header");
                let header_len = u64::from(
                    kept.variables
                        .iter()
                        .map(|v| v.begin_at)
                        .max()
                        .expect("variables"),
                );
                let len = bytes.len() as u64;
                let sizes = [len, len - 1, len / 2, header_len + 8, len, len / 3];
                let printed = |r: Result<Vec<Option<f64>>, FieldglassError>| match r {
                    Ok(v) => format!("{} values, first {:?}", v.len(), v.first()),
                    Err(e) => format!("{e}"),
                };
                for size in sizes {
                    let data = &bytes[..usize::try_from(size).expect("small")];
                    let fresh = parse_header(bytes).expect("classic header");
                    for index in 0..kept.variables.len() {
                        assert_eq!(
                            printed(decode_variable_raw(&kept, data, index)),
                            printed(decode_variable_raw(&fresh, data, index)),
                            "variable {index} of a {size}-byte file"
                        );
                        assert_eq!(
                            format!("{:?}", variable_plan(&kept, index)),
                            format!("{:?}", variable_plan(&fresh, index)),
                            "the plan of variable {index}"
                        );
                    }
                }
            }
        }

        /// Every variable of both fixtures, so a plan bug in one shape cannot hide
        /// behind the other.
        fn each_variable(bytes: &[u8], mut check: impl FnMut(&ClassicHeader, usize)) {
            let header = parse_header(bytes).expect("classic header");
            assert!(
                !header.variables.is_empty(),
                "fixture has no variables, so this proves nothing"
            );
            for index in 0..header.variables.len() {
                check(&header, index);
            }
        }

        /// The plan is exactly what the decode reads — same ranges, same order.
        ///
        /// This is the property a remote transport depends on: fetch the plan, and the
        /// decode that follows asks for nothing else.
        #[test]
        fn the_plan_is_exactly_what_the_decode_reads() {
            let mut checked = 0usize;
            for bytes in [WRF, ERSST] {
                each_variable(bytes, |header, index| {
                    let Ok(plan) = variable_plan(header, index) else {
                        return; // char/text variables have no numeric plan
                    };
                    let source = Recording::new(bytes);
                    if decode_variable_raw_from(header, &source, index).is_err() {
                        return;
                    }
                    assert_eq!(
                        source.reads(),
                        plan,
                        "variable {index} of a {} byte file read something its plan did not name",
                        bytes.len()
                    );
                    checked += 1;
                });
            }
            assert!(checked > 5, "only {checked} variables were compared");
        }

        /// The whole plan is resolved in one batch, before any of it is read.
        ///
        /// Prefetch-then-decode is the shape ADR-0005 fixes; a decode that prefetched
        /// per slab would be the per-read design the record rejects, and would work
        /// locally while being one round trip per record remotely.
        #[test]
        fn the_whole_plan_is_prefetched_once_before_any_read() {
            let header = parse_header(WRF).expect("classic header");
            let index = header
                .variables
                .iter()
                .position(|v| v.name == "T2")
                .expect("T2 is a record variable in this fixture");

            let source = Recording::new(WRF);
            decode_variable_raw_from(&header, &source, index).expect("decode");

            let prefetches = source.prefetches();
            assert_eq!(
                prefetches.len(),
                1,
                "expected one batch, got {prefetches:?}"
            );
            assert_eq!(
                prefetches[0],
                variable_plan(&header, index).expect("plan"),
                "the batch must be the whole plan"
            );
            assert_eq!(source.reads(), prefetches[0]);
        }

        /// Decoding the same variable twice reads the same ranges and discovers nothing
        /// new — the header was traversed once, and the plan is replayable.
        #[test]
        fn a_repeated_decode_re_traverses_nothing() {
            let header = parse_header(WRF).expect("classic header");
            let index = header
                .variables
                .iter()
                .position(|v| v.name == "T2")
                .expect("T2");

            let first = Recording::new(WRF);
            let a = decode_variable_raw_from(&header, &first, index).expect("decode");
            let second = Recording::new(WRF);
            let b = decode_variable_raw_from(&header, &second, index).expect("decode");

            assert_eq!(
                first.reads(),
                second.reads(),
                "the second decode read differently"
            );
            assert_eq!(a, b, "the second decode produced different values");
            // And the plan itself needs no source at all: it comes from the header.
            assert_eq!(variable_plan(&header, index).expect("plan"), first.reads());
        }

        /// A record variable really does produce one range per record, not one big one.
        ///
        /// Classic interleaves each record variable's per-record slab, so a decode that
        /// asked for `[begin, begin + total)` would read its neighbors' bytes and
        /// return them as values. That is the bug this shape exists to make impossible,
        /// so the shape is pinned.
        #[test]
        fn a_record_variable_plans_one_range_per_record() {
            let header = parse_header(WRF).expect("classic header");
            let numrecs = header
                .numrecs
                .expect("the fixture has an unlimited dimension");
            assert!(numrecs >= 1);
            let index = header
                .variables
                .iter()
                .position(|v| v.name == "T2")
                .expect("T2");

            let plan = variable_plan(&header, index).expect("plan");
            assert_eq!(plan.len(), numrecs as usize, "one range per record");

            // The ranges are a constant stride apart and none of them overlap — the
            // interleaving, seen from the plan.
            if plan.len() > 1 {
                let stride = plan[1].start - plan[0].start;
                assert!(
                    stride >= plan[0].len,
                    "records overlap: stride {stride} < len {}",
                    plan[0].len
                );
                for pair in plan.windows(2) {
                    assert_eq!(
                        pair[1].start - pair[0].start,
                        stride,
                        "uneven record stride"
                    );
                    assert_eq!(pair[1].len, pair[0].len, "uneven record length");
                }
            }
        }

        /// A fixed variable is one contiguous range.
        #[test]
        fn a_fixed_variable_plans_one_contiguous_range() {
            let header = parse_header(ERSST).expect("classic header");
            let index = header
                .variables
                .iter()
                .position(|v| v.name == "lat")
                .expect("lat");
            let plan = variable_plan(&header, index).expect("plan");
            assert_eq!(plan.len(), 1);
            assert_eq!(plan[0].start, header.variables[index].begin);
        }

        /// The slice entry point and the `ByteSource` one agree, for every variable of
        /// both fixtures. That is what makes the migration invisible to callers.
        #[test]
        fn the_slice_and_byte_source_paths_agree() {
            for bytes in [WRF, ERSST] {
                each_variable(bytes, |header, index| {
                    let via_slice = decode_variable_raw(header, bytes, index);
                    let via_source = decode_variable_raw_from(header, &bytes.to_vec(), index);
                    match (via_slice, via_source) {
                        (Ok(a), Ok(b)) => assert_eq!(a, b, "variable {index} decoded differently"),
                        (Err(_), Err(_)) => {}
                        (a, b) => panic!(
                            "variable {index}: one path succeeded and the other did not: {a:?} / {b:?}"
                        ),
                    }
                });
            }
        }

        /// A source that refuses a range fails the decode rather than returning short
        /// or partial values. A remote fetch that 404s or truncates is the realistic
        /// version of this.
        #[test]
        fn a_source_that_cannot_serve_a_range_fails_the_decode() {
            let header = parse_header(ERSST).expect("classic header");
            let index = header
                .variables
                .iter()
                .position(|v| v.name == "lat")
                .expect("lat");

            // The file, one byte short of what the plan asks for.
            let plan = variable_plan(&header, index).expect("plan");
            let truncated = &ERSST[..(plan[0].end().expect("end") as usize - 1)];
            let err = decode_variable_raw_from(&header, &truncated.to_vec(), index)
                .expect_err("a short source must not decode");
            assert!(
                format!("{err}").contains("run past the end of the"),
                "unexpected error: {err}"
            );
        }

        /// A source shaped like the remote one that does not exist yet: it holds
        /// nothing until `prefetch` fills a cache, and serves **owned** bytes out of
        /// it.
        ///
        /// This is the test the local-only mock above cannot be. Every other source
        /// here is backed by a slice, so every read comes back `Cow::Borrowed`, and a
        /// decode path that had quietly assumed borrowing would pass. This one cannot
        /// borrow: `read(&self)` cannot hand a reference out of a `RefCell` guard, so a
        /// cache-backed implementation is *forced* to clone — which is the shape any
        /// HTTP-range or object-store source will have, and the reason `read` returns
        /// `Cow` rather than `&[u8]`.
        ///
        /// The cost that fixes in place: a remote source copies once per slab. Against
        /// a network fetch that is nothing, and it buys the local path a plain slice.
        /// The trait is implementable by something that owns nothing until asked, and
        /// the decode is identical through it.
        ///
        /// This is the closest thing to an answer for "will the shape survive its first
        /// remote implementation" that can be written before there is one.
        #[test]
        fn a_cache_backed_source_that_never_borrows_decodes_identically() {
            for bytes in [WRF, ERSST] {
                each_variable(bytes, |header, index| {
                    let expected = decode_variable_raw(header, bytes, index);
                    let source = Fetching::new(bytes);
                    let got = decode_variable_raw_from(header, &source, index);
                    match (expected, got) {
                        (Ok(a), Ok(b)) => {
                            assert_eq!(
                                a, b,
                                "variable {index} decoded differently through a cache"
                            );
                            // One batch for the whole variable, and nothing fetched
                            // singly afterwards: every read was a cache hit.
                            assert_eq!(
                                source.fetches(),
                                1,
                                "variable {index} went back to the origin after prefetching"
                            );
                        }
                        (Err(_), Err(_)) => {}
                        (a, b) => panic!("variable {index}: paths disagree: {a:?} / {b:?}"),
                    }
                });
            }
        }

        /// `read` works without `prefetch`. The batch is advisory — a source that
        /// ignores it must still be correct, and a decoder that forgot to call it must
        /// still work, just slower.
        #[test]
        fn reads_work_without_a_prefetch() {
            let header = parse_header(ERSST).expect("classic header");
            let index = header
                .variables
                .iter()
                .position(|v| v.name == "lat")
                .expect("lat");
            let plan = variable_plan(&header, index).expect("plan");

            let source = Fetching::new(ERSST);
            // Deliberately skip the batch and read cold.
            for range in &plan {
                assert!(
                    source.read(*range).is_ok(),
                    "{range:?} failed without a prefetch"
                );
            }
            assert_eq!(
                source.fetches(),
                plan.len(),
                "each read should have gone to the origin"
            );
        }

        /// A source that under-delivers is an error, not a short variable.
        ///
        /// `decode_slab` does not bounds-check — the range was bounded when the source
        /// served it — so a source returning fewer bytes than asked is the one way the
        /// seam could silently truncate a variable where the old slice path could not.
        /// An in-memory source cannot do it; a transport with a truncated response can,
        /// which is exactly the case that has no test until there is a transport.
        #[test]
        fn a_short_serving_source_is_an_error_not_a_short_variable() {
            let header = parse_header(ERSST).expect("classic header");
            let index = header
                .variables
                .iter()
                .position(|v| v.name == "lat")
                .expect("lat");
            let full = decode_variable_raw(&header, ERSST, index).expect("decode");
            assert!(
                !full.is_empty(),
                "the fixture variable is empty, so this proves nothing"
            );

            let err = decode_variable_raw_from(&header, &Short::new(ERSST, 0, 4), index)
                .expect_err("a short-serving source must not produce a variable at all");
            assert!(
                matches!(err, FieldglassError::ShortRead { .. }),
                "a truncated transfer is its own error, not a malformed file: {err}"
            );
        }

        /// The plan and the decode agree about which variables have no plan at all —
        /// `char` (text) variables and any shape the decode rejects.
        #[test]
        fn the_plan_refuses_exactly_what_the_decode_refuses() {
            for bytes in [WRF, ERSST] {
                each_variable(bytes, |header, index| {
                    let plan = variable_plan(header, index);
                    let decoded = decode_variable_raw(header, bytes, index);
                    assert_eq!(
                        plan.is_ok(),
                        decoded.is_ok(),
                        "variable {index}: plan and decode disagree about whether it is decodable"
                    );
                });
            }
        }
    }

    /// The mask of a variable of `nc_type` whose attributes are `attributes`,
    /// each a name, a type, its widened values and its display text.
    fn mask_of(nc_type: NcType, attributes: &[(&str, NcType, &[f64], &str)]) -> Masked {
        Masked::of_variable(
            nc_type,
            attributes
                .iter()
                .map(|&(name, nc_type, values, display)| MaskSource {
                    name,
                    nc_type,
                    values,
                    display,
                }),
        )
    }

    /// Past the two compared per element, every further sentinel is masked
    /// in the decoded slab: each `missing_value` entry and each `_FillValue`
    /// entry after the first, which netCDF-C will not write but the CF rule
    /// masks (#2782). A `NaN` entry is held apart and masks every `NaN`
    /// cell (#2788), and one of the two is not held again.
    #[test]
    fn a_mask_holds_every_sentinel_past_the_first_two() {
        let masked = mask_of(
            NcType::Short,
            &[
                ("_FillValue", NcType::Short, &[5.0, 6.0], "5, 6"),
                (
                    "missing_value",
                    NcType::Short,
                    &[1.0, 2.0, 5.0, -32767.0],
                    "1, 2, 5, -32767",
                ),
            ],
        );
        assert_eq!(masked.rest, [-32767.0, 1.0, 2.0]);
        assert!(masked.in_pair(5.0) && masked.in_pair(6.0));
        // The default fill is no fill here, but a `missing_value` entry.
        assert!(masked.masks_default(NcType::Short));
        let bytes: Vec<u8> = [0_i16, 1, 2, 3, 5, 6, -32767, 7]
            .iter()
            .flat_map(|v| v.to_be_bytes())
            .collect();
        // A slab decoded after another masks only its own cells again.
        let mut out = vec![Some(1.0)];
        decode_slab(&bytes, NcType::Short, &masked, &mut out);
        assert_eq!(
            out,
            [
                Some(1.0),
                Some(0.0),
                None,
                None,
                Some(3.0),
                None,
                None,
                None,
                Some(7.0)
            ]
        );
        let float = mask_of(
            NcType::Float,
            &[(
                "missing_value",
                NcType::Double,
                &[f64::NAN, 1.0, f64::NAN, 1e20, -0.0, 1e20],
                "NaN, 1, NaN, 1e20, -0, 1e20",
            )],
        );
        // Once each, sorted, and `-0.0` held as the `0.0` it equals.
        assert_eq!(float.rest, [0.0, f64::from(1e20_f32)]);
        assert!(float.rest[0].is_sign_positive());
        assert!(float.nan && float.contains(1.0) && float.contains(f64::NAN));
        assert!(float.contains(0.0) && float.contains(-0.0));
        let mut out = Vec::new();
        let floats: Vec<u8> = [-0.0_f32, 0.0, 1e20, 2.0, f32::NAN, -f32::NAN]
            .iter()
            .flat_map(|v| v.to_be_bytes())
            .collect();
        decode_slab(&floats, NcType::Float, &float, &mut out);
        assert_eq!(out, [None, None, None, Some(2.0), None, None]);
    }

    /// A `NaN` sentinel masks every `NaN` cell, and only on a
    /// floating-point variable, whose cells can be one (#2788): as the
    /// `_FillValue`, as the one `missing_value`, and on a `double` and a
    /// half. A `NaN` cell is kept when no sentinel is `NaN`, and an integer
    /// variable's mask is not made to scan each slab for `NaN`.
    #[test]
    fn a_nan_sentinel_masks_every_nan_cell() {
        let nan = |name, nc_type| mask_of(nc_type, &[(name, NcType::Double, &[f64::NAN], "NaN")]);
        for nc_type in [NcType::Float, NcType::Double, NcType::Float16] {
            for name in ["_FillValue", "missing_value"] {
                let masked = nan(name, nc_type);
                assert!(masked.nan && masked.rest.is_empty(), "{nc_type:?} {name}");
                let mut cells = vec![Some(1.0), Some(f64::NAN), Some(-f64::NAN), None];
                masked.mask_rest(&mut cells);
                assert_eq!(cells, [Some(1.0), None, None, None], "{nc_type:?} {name}");
            }
        }
        // The NaN fill stands in for the default, which is data again.
        assert!(!nan("_FillValue", NcType::Float).contains(9.969_209_968_386_869e36));
        // A `missing_value` NaN leaves the default fill masked.
        assert!(nan("missing_value", NcType::Float).masks_default(NcType::Float));
        let plain = mask_of(
            NcType::Float,
            &[("_FillValue", NcType::Float, &[-999.0], "-999")],
        );
        assert!(!plain.nan && !plain.contains(f64::NAN));
        let mut cells = vec![Some(f64::NAN), Some(-999.0)];
        plain.mask_rest(&mut cells);
        assert!(cells[0].is_some_and(f64::is_nan));
        for nc_type in [NcType::Short, NcType::Int, NcType::UByte] {
            assert!(!nan("missing_value", nc_type).nan, "{nc_type:?}");
        }
    }

    /// A 64-bit mask holds the integers themselves: the default fill and
    /// not its neighbors, a `missing_value` of 0 and not 1, and every entry of
    /// a multi-valued `missing_value` (#2496).
    #[test]
    fn a_64_bit_mask_compares_integers_and_holds_every_missing_value() {
        let default = -9_223_372_036_854_775_806_i64 as u64;
        assert!(!Masked::NONE.contains_bits(0));
        let masked = mask_of(NcType::Int64, &[]);
        assert!(masked.contains_bits(default));
        assert!(!masked.contains_bits(i64::MIN as u64));
        assert!(!masked.contains_bits(0));
        assert!(masked.masks_default(NcType::Int64));
        let masked = mask_of(
            NcType::Int64,
            &[
                ("_FillValue", NcType::Int64, &[1.0], "1"),
                (
                    "missing_value",
                    NcType::Int64,
                    &[0.0, -9.223372036854776e18],
                    "0, -9223372036854775807",
                ),
            ],
        );
        assert!(masked.contains_bits(1));
        assert!(masked.contains_bits(0));
        assert!(masked.contains_bits((i64::MIN + 1) as u64));
        assert!(!masked.contains_bits(i64::MIN as u64));
        assert!(!masked.contains_bits(default));
        assert!(!masked.masks_default(NcType::Int64));
        let masked = mask_of(NcType::UInt64, &[]);
        assert!(masked.contains_bits(u64::MAX - 1));
        assert!(!masked.contains_bits(u64::MAX));
    }

    /// A 64-bit list of any length masks what a scan of its entries masks:
    /// sorted, each once, and searched (#2789), with the extremes of both
    /// types and repeats.
    #[test]
    fn a_long_64_bit_list_masks_what_a_scan_masks() {
        let mut state = 2789u64;
        let mut next = || {
            state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };
        const HAZARDS: [i128; 8] = [
            i64::MIN as i128,
            i64::MIN as i128 + 1,
            i64::MAX as i128,
            i64::MAX as i128 - 1,
            u64::MAX as i128,
            u64::MAX as i128 - 1,
            0,
            -1,
        ];
        for trial in 0..400 {
            let nc_type = if trial % 2 == 0 {
                NcType::Int64
            } else {
                NcType::UInt64
            };
            let len = (next() % 30) as usize;
            let entries: Vec<i128> = (0..len)
                .map(|_| match next() % 3 {
                    0 => HAZARDS[(next() % 8) as usize],
                    1 => i128::from(next() % 7),
                    _ => i128::from(next() as i64),
                })
                .collect();
            let values: Vec<f64> = entries.iter().map(|&w| w as f64).collect();
            let display: Vec<String> = entries.iter().map(i128::to_string).collect();
            let display = display.join(",");
            let masked = mask_of(nc_type, &[("missing_value", nc_type, &values, &display)]);
            assert!(masked.bits.is_sorted() && masked.bits.windows(2).all(|w| w[0] != w[1]));
            // What of_variable keeps, before it was sorted: the default fill
            // and each entry that is a value of the type, as its bits.
            let default = match nc_type {
                NcType::Int64 => -9_223_372_036_854_775_806_i128,
                _ => 18_446_744_073_709_551_614,
            };
            let as_bits = |w: i128| match nc_type {
                NcType::Int64 => i64::try_from(w).ok().map(|v| v as u64),
                _ => u64::try_from(w).ok(),
            };
            let kept: Vec<u64> = std::iter::once(default)
                .chain(entries.iter().copied())
                .filter_map(as_bits)
                .collect();
            let mut probes: Vec<u64> = kept.clone();
            probes.extend(kept.iter().map(|b| b.wrapping_add(1)));
            probes.extend((0..32).map(|_| next()));
            probes.extend(HAZARDS.iter().map(|&w| w as u64));
            for bits in probes {
                assert_eq!(
                    masked.contains_bits(bits),
                    kept.contains(&bits),
                    "{nc_type:?} {entries:?} at {bits:#x}"
                );
            }
        }
    }

    /// An `_Unsigned` signed integer masks its stored type's default fill,
    /// as stored (#2612), and takes a sentinel stated past the signed range
    /// as the stored bits of that unsigned value, up to 32 bits (#2550).
    #[test]
    fn an_unsigned_mask_has_its_stored_default_fill_and_wraps_unsigned_sentinels() {
        let flag = ("_Unsigned", NcType::Char, &[][..], "true");
        let short = mask_of(NcType::Short, &[flag]);
        assert!(short.contains(-32767.0) && !short.contains(-1.0));
        assert!(short.masks_default(NcType::Short));
        let int = mask_of(NcType::Int, &[flag]);
        assert!(int.contains(-2_147_483_647.0) && int.masks_default(NcType::Int));
        // A byte has none, `_Unsigned` or not.
        let byte = mask_of(NcType::Byte, &[flag]);
        assert!(!byte.contains(-127.0) && !byte.contains(-1.0));
        let short = mask_of(
            NcType::Short,
            &[
                flag,
                ("_FillValue", NcType::Int, &[65535.0], "65535"),
                ("missing_value", NcType::Int, &[65534.0], "65534"),
            ],
        );
        assert!(short.contains(-1.0) && short.contains(-2.0));
        assert!(!short.contains(65535.0) && !short.contains(-32767.0));
        // Not text: no flag.
        let numeric = mask_of(NcType::Short, &[("_Unsigned", NcType::Int, &[1.0], "1")]);
        assert!(numeric.contains(-32767.0));
        // An unsigned type has nothing to turn.
        assert!(mask_of(NcType::UShort, &[flag]).contains(65535.0));
        let wide = mask_of(
            NcType::Int64,
            &[
                flag,
                (
                    "_FillValue",
                    NcType::UInt64,
                    &[1.8e19, 3.0],
                    "18446744073709551615, 3",
                ),
                (
                    "missing_value",
                    NcType::UInt64,
                    &[1.8e19],
                    "18446744073709551614",
                ),
            ],
        );
        // 64 bits: a sentinel past the signed range is not repaired, and
        // not used, as netCDF4-python does not use it, so the default fill
        // is masked in the first one's place. The rest of the `_FillValue`
        // is used.
        assert!(!wide.contains_bits(u64::MAX));
        assert!(wide.contains_bits(3));
        assert!(!wide.contains_bits(u64::MAX - 1));
        assert!(wide.masks_default(NcType::Int64));
        let wide = mask_of(NcType::Int64, &[flag]);
        assert!(wide.masks_default(NcType::Int64) && !wide.contains_bits(u64::MAX - 1));
    }

    /// A `_FillValue` that is no value of the variable's type gives way to
    /// the default fill, as netCDF4-python ("cannot be safely cast") and
    /// `ncdump` read it; one of another type that is a value of this one is
    /// used (#2496).
    #[test]
    fn a_fill_value_the_type_cannot_hold_masks_the_default_fill() {
        let fill = |nc_type, values: &'static [f64], text: &'static str| {
            [("_FillValue", nc_type, values, text)]
        };
        // An `int64` with 0.5, a `uint64` with -1, past both 64-bit types.
        for (nc_type, attribute) in [
            (NcType::Int64, fill(NcType::Double, &[0.5], "0.5")),
            (NcType::UInt64, fill(NcType::Int64, &[-1.0], "-1")),
            (
                NcType::Int64,
                fill(
                    NcType::Double,
                    &[1.8446744073709552e19],
                    "1.8446744073709552e19",
                ),
            ),
        ] {
            let masked = mask_of(nc_type, &attribute);
            assert!(masked.masks_default(nc_type), "{nc_type:?} {attribute:?}");
            assert!(!masked.contains_bits(0), "{nc_type:?} {attribute:?}");
            assert!(!masked.contains_bits(u64::MAX), "{nc_type:?} {attribute:?}");
        }
        // Every other type: a fraction and 40000 on a `short`, -1 on a
        // `uint`, 1e300 on a `float`.
        for (nc_type, attribute) in [
            (NcType::Short, fill(NcType::Double, &[0.5], "0.5")),
            (NcType::Short, fill(NcType::Int, &[40000.0], "40000")),
            (NcType::UInt, fill(NcType::Int, &[-1.0], "-1")),
            (NcType::Float, fill(NcType::Double, &[1e300], "1e300")),
        ] {
            let masked = mask_of(nc_type, &attribute);
            assert!(masked.masks_default(nc_type), "{nc_type:?} {attribute:?}");
        }
        // A byte has no default to fall back on.
        let masked = mask_of(NcType::Byte, &fill(NcType::Int, &[300.0], "300"));
        assert!(!masked.contains(-127.0) && !masked.contains(300.0));
        // Another type's value that this type holds is used, not the default.
        let masked = mask_of(NcType::Int64, &fill(NcType::Int, &[-7.0], "-7"));
        assert!(masked.contains_bits(-7_i64 as u64));
        assert!(!masked.masks_default(NcType::Int64));
        let masked = mask_of(NcType::Float, &fill(NcType::Double, &[-999.0], "-999"));
        assert!(masked.contains(-999.0) && !masked.masks_default(NcType::Float));
    }

    /// The 64-bit mask reads an integer attribute's exact value from its
    /// display text ([`MaskSource::entries`]), so that text must be the
    /// stored integer's own decimal, every digit of it, which an `f64` does
    /// not hold. If this fails, the mask needs the attribute's bytes.
    #[test]
    fn a_64_bit_attributes_display_text_is_its_exact_integer() {
        let low = [i64::MIN, i64::MIN + 1, -9_223_372_036_854_775_806]
            .iter()
            .flat_map(|v| v.to_be_bytes())
            .collect::<Vec<u8>>();
        assert_eq!(
            render_numeric_values(&low, NcType::Int64),
            "-9223372036854775808, -9223372036854775807, -9223372036854775806"
        );
        let high = [u64::MAX, u64::MAX - 1]
            .iter()
            .flat_map(|v| v.to_be_bytes())
            .collect::<Vec<u8>>();
        assert_eq!(
            render_numeric_values(&high, NcType::UInt64),
            "18446744073709551615, 18446744073709551614"
        );
    }

    /// netCDF's default fills, each as netCDF4-python 1.7.4 (netCDF-C
    /// 4.9.3) gives it in `default_fillvals`, widened to `f64` by NumPy
    /// (#2433).
    #[test]
    fn the_default_fills_are_netcdf_cs() {
        for (nc_type, fill) in [
            (NcType::Byte, -127.0),
            (NcType::Char, 0.0),
            (NcType::Short, -32767.0),
            (NcType::Int, -2147483647.0),
            (NcType::Float, 9.969209968386869e36),
            (NcType::Double, 9.969209968386869e36),
            (NcType::UByte, 255.0),
            (NcType::UShort, 65535.0),
            (NcType::UInt, 4294967295.0),
            (NcType::Int64, -9.223372036854776e18),
            (NcType::UInt64, 1.8446744073709552e19),
        ] {
            assert_eq!(nc_type.default_fill(), Some(fill), "{nc_type:?}");
        }
        assert_eq!(NcType::Float16.default_fill(), None);
    }
}
