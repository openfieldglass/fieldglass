//! A `_FillValue`, `missing_value`, `valid_min`, `valid_max` or
//! `valid_range` entry that is no value of its variable's stored type is not
//! used, and each one is a finding (#2570), on a signed, unsigned or
//! `_Unsigned` variable alike, in a classic file and a NetCDF-4 one.
//!
//! netCDF4-python 1.7.4 ignores every such entry with a warning that it
//! "cannot be safely cast to variable data type". A bound so ignored bounds
//! nothing: taken as stated, a `valid_min` of 40000 on a `short` masked
//! every value. A sentinel so ignored matches no stored value, and when it
//! is the `_FillValue` the decode reads, netCDF's default fill is masked in
//! its place (#2496), which the finding says.
//!
//! The classic file is built here, as netCDF-C would not write it: netCDF-C
//! refuses a `_FillValue` of another type than its variable, and other
//! writers do not. The NetCDF-4 one is `h5py_default_fill.h5`, from
//! `tools/build_netcdf_default_fill_fixture.py`, whose `_FillValue`
//! attributes of another type h5py wrote (see `tests/fixtures/NOTICE.md`).
//!
//! netCDF4-python 1.7.4 (netCDF-C 4.9.3), reading the same classic bytes
//! written to disk, warns "not used since it cannot be safely cast" for
//! every entry the findings below name, and reads `s` as `[--, 1, 2, 3]`,
//! `mv` and `vmin` as `[5, 6, 7, 8]`, `vmax` as `[5, 6, 7, -1]`,
//! `s3` as `[--, 2, 3, 4]`,
//! `vr`, whose `valid_range` it ignores whole, as `[0, 1, 2, 3]`, `fmin`
//! as `[1, 1.1, 2, 3]`, `sfrac` as `[0, 1, 2, 3]` and `ok` as
//! `[--, 1, 2, 3]`, as Fieldglass does. On bytes holding
//! `[-50, -1, 5, 0]` it reads `bbeside`, `bmixed` and `bmin` as they are
//! and `bbelow` as `[--, -1, 5, 0]`, as Fieldglass does; for `bbeside` it
//! also warns that the `valid_max` of 200 is not used, which Fieldglass,
//! reading the `valid_range` in its place, does not report. Known
//! divergences:
//!
//! - `f`, a `double` `_FillValue` of 1.1 on a float holding the default
//!   fill and the `float` 1.1: netCDF4-python ignores it and reads
//!   `[--, 1.1, 2, 3]`. Fieldglass reads it as the nearest float, as the
//!   CF conventions give a sentinel the type of its variable (#2700), and
//!   reads `[9.96921e36, --, 2, 3]`.
//! - `fmax`, a `double` `valid_max` of 1.1 on a float: netCDF4-python
//!   ignores it and reads `[1, 1.1, 2, 3]`. Fieldglass reads it as the
//!   nearest float, a value of the variable's type, which the NUG says a
//!   bound's type "should match", and reads
//!   `[1, 1.1, --, --]`.
//! - `b`, `b200` and `bfill`, a `short` `valid_range` of unsigned bytes on
//!   a byte: netCDF4-python ignores it and reads the signed values, `b` as
//!   `[0, 1, -1, -128]`, `b200` as `[-50, -1, 5, 0]` and `bfill`, whose fill
//!   is -1, as `[0, --, -128, 5]`. Fieldglass reads them as unsigned, as
//!   the NUG allows for byte data: `[0, 1, 255, 128]`, `[--, --, 5, 0]` and
//!   `[0, --, 128, 5]`.
//! - `bfill255`, the same range with a `short` `_FillValue` of 255, which
//!   netCDF4-python ignores with the range, reading `[-1, 0, -128, 5]`.
//!   Fieldglass reads the byte as unsigned, as above, and its sentinel in
//!   that view too: 255 is the stored -1, masked in the raw decode and the
//!   physical read alike, `[--, 0, 128, 5]`, and reported as a
//!   `netcdf.attribute.unsigned-sentinel` repair (#2596), as an
//!   `_Unsigned` variable's is.
//! - `u`'s `_FillValue` of 65535 on an `_Unsigned` short, which
//!   netCDF4-python ignores and Fieldglass repairs to -1 (#2550), so
//!   netCDF4-python reads `[65535, 1, 2, 65533]` and Fieldglass
//!   `[--, 1, 2, 65533]`. Its `valid_max` of 70000 is ignored by both.
//! - `u2`, a `_FillValue` of 70000 on an `_Unsigned` short holding -32767:
//!   1.7.4 and 1.7.5.1 ignore the fill and mask no default for an
//!   `_Unsigned` variable, reading `[32769, 1, 2, 3]`. 1.7.6 masks the
//!   stored default fill in the fill's place and reads `[--, 1, 2, 3]`, as
//!   Fieldglass does (#2612).
//! - `s2`, a `_FillValue` of 1 and 40000: netCDF4-python ignores the whole
//!   attribute and reads `[1, 2, 3, 4]`. The decode masks the first entry,
//!   1, which is a value, as it did before (#2496), and 40000, no value,
//!   masks nothing, so Fieldglass reads `[--, 2, 3, 4]`. A `_FillValue` is meant to be one
//!   value.

// A region over a one-dimensional array is a slice of one range.
#![allow(clippy::single_range_in_vec_init)]

use fieldglass::Session;
use fieldglass::netcdf::{NetcdfArrays, NetcdfReader};
use fieldglass_core::ReaderAction;
use fieldglass_core::array::ArraySource;

const NC_BYTE: u32 = 1;
const NC_SHORT: u32 = 3;
const NC_INT: u32 = 4;
const NC_FLOAT: u32 = 5;
const NC_DOUBLE: u32 = 6;
const NC_CHAR: u32 = 2;

/// An attribute's value, as a classic header holds it.
enum Value {
    Byte(Vec<i8>),
    Float(Vec<f32>),
    Short(Vec<i16>),
    Int(Vec<i32>),
    Double(Vec<f64>),
    Text(&'static str),
}

impl Value {
    fn nc_type(&self) -> u32 {
        match self {
            Self::Byte(_) => NC_BYTE,
            Self::Float(_) => NC_FLOAT,
            Self::Short(_) => NC_SHORT,
            Self::Int(_) => NC_INT,
            Self::Double(_) => NC_DOUBLE,
            Self::Text(_) => NC_CHAR,
        }
    }

    fn count(&self) -> usize {
        match self {
            Self::Byte(v) => v.len(),
            Self::Float(v) => v.len(),
            Self::Short(v) => v.len(),
            Self::Int(v) => v.len(),
            Self::Double(v) => v.len(),
            Self::Text(t) => t.len(),
        }
    }

    fn bytes(&self) -> Vec<u8> {
        match self {
            Self::Byte(v) => v.iter().flat_map(|x| x.to_be_bytes()).collect(),
            Self::Float(v) => v.iter().flat_map(|x| x.to_be_bytes()).collect(),
            Self::Short(v) => v.iter().flat_map(|x| x.to_be_bytes()).collect(),
            Self::Int(v) => v.iter().flat_map(|x| x.to_be_bytes()).collect(),
            Self::Double(v) => v.iter().flat_map(|x| x.to_be_bytes()).collect(),
            Self::Text(t) => t.as_bytes().to_vec(),
        }
    }
}

/// A variable: its name, type, data, attributes, and the indexes of its
/// dimensions, the one `x` of 4 unless said.
struct Var {
    name: &'static str,
    nc_type: u32,
    data: Vec<u8>,
    attributes: Vec<(&'static str, Value)>,
    dims: Vec<u32>,
}

fn shorts(name: &'static str, data: [i16; 4], attributes: Vec<(&'static str, Value)>) -> Var {
    Var {
        name,
        nc_type: NC_SHORT,
        data: data.iter().flat_map(|x| x.to_be_bytes()).collect(),
        attributes,
        dims: vec![0],
    }
}

fn floats(name: &'static str, data: [f32; 4], attributes: Vec<(&'static str, Value)>) -> Var {
    Var {
        name,
        nc_type: NC_FLOAT,
        data: data.iter().flat_map(|x| x.to_be_bytes()).collect(),
        attributes,
        dims: vec![0],
    }
}

fn bytes(name: &'static str, data: [i8; 4], attributes: Vec<(&'static str, Value)>) -> Var {
    Var {
        name,
        nc_type: NC_BYTE,
        data: data.iter().flat_map(|x| x.to_be_bytes()).collect(),
        attributes,
        dims: vec![0],
    }
}

fn padded(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(bytes);
    out.resize(out.len().next_multiple_of(4), 0);
}

fn be(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn name(out: &mut Vec<u8>, name: &str) {
    be(out, u32::try_from(name.len()).unwrap());
    padded(out, name.as_bytes());
}

/// A CDF-1 file of `vars` on the one dimension `x` of 4.
fn classic(vars: &[Var]) -> Vec<u8> {
    classic_on(&[("x", 4)], vars)
}

/// A CDF-1 file of `vars` on `dims`, with each variable's data after the
/// header in order.
fn classic_on(dims: &[(&str, u32)], vars: &[Var]) -> Vec<u8> {
    let header = |begins: &[u32]| {
        let mut out = b"CDF\x01".to_vec();
        be(&mut out, 0); // numrecs
        be(&mut out, 0x0A); // NC_DIMENSION
        be(&mut out, u32::try_from(dims.len()).unwrap());
        for (dim, length) in dims {
            name(&mut out, dim);
            be(&mut out, *length);
        }
        out.extend_from_slice(&[0; 8]); // no global attributes
        be(&mut out, 0x0B); // NC_VARIABLE
        be(&mut out, u32::try_from(vars.len()).unwrap());
        for (var, &begin) in vars.iter().zip(begins) {
            name(&mut out, var.name);
            be(&mut out, u32::try_from(var.dims.len()).unwrap());
            for &dim in &var.dims {
                be(&mut out, dim);
            }
            be(&mut out, 0x0C); // NC_ATTRIBUTE
            be(&mut out, u32::try_from(var.attributes.len()).unwrap());
            for (attribute, value) in &var.attributes {
                name(&mut out, attribute);
                be(&mut out, value.nc_type());
                be(&mut out, u32::try_from(value.count()).unwrap());
                padded(&mut out, &value.bytes());
            }
            be(&mut out, var.nc_type);
            let vsize = var.data.len().next_multiple_of(4);
            be(&mut out, u32::try_from(vsize).unwrap());
            be(&mut out, begin);
        }
        out
    };
    let length = header(&vec![0; vars.len()]).len();
    let mut begins = Vec::new();
    let mut at = length;
    for var in vars {
        begins.push(u32::try_from(at).unwrap());
        at += var.data.len().next_multiple_of(4);
    }
    let mut out = header(&begins);
    for var in vars {
        padded(&mut out, &var.data);
    }
    out
}

/// netCDF's default `float` fill, as the reader widens it.
const FLOAT_FILL: f32 = 9.969_21e36;

fn classic_file() -> Vec<u8> {
    let float = [FLOAT_FILL, 1.1, 2.0, 3.0];
    classic(&[
        // Signed: a `_FillValue` no `short` is, so -32767 is masked instead.
        shorts(
            "s",
            [-32767, 1, 2, 3],
            vec![("_FillValue", Value::Int(vec![40000]))],
        ),
        shorts(
            "mv",
            [5, 6, 7, 8],
            vec![("missing_value", Value::Int(vec![70000]))],
        ),
        shorts(
            "vmin",
            [5, 6, 7, 8],
            vec![("valid_min", Value::Int(vec![40000]))],
        ),
        shorts(
            "vmax",
            [5, 6, 7, -1],
            vec![("valid_max", Value::Int(vec![32768]))],
        ),
        shorts(
            "vr",
            [0, 1, 2, 3],
            vec![("valid_range", Value::Int(vec![1, 40000]))],
        ),
        // A double `_FillValue` on a float that is no float once narrowed.
        floats("f", float, vec![("_FillValue", Value::Double(vec![1.1]))]),
        // `_Unsigned`: 65535 is repaired to -1, a finding of its own, and a
        // `valid_max` of 70000 is no value of the stored type either.
        shorts(
            "u",
            [-1, 1, 2, -3],
            vec![
                ("_Unsigned", Value::Text("true")),
                ("_FillValue", Value::Int(vec![65535])),
                ("valid_max", Value::Int(vec![70000])),
            ],
        ),
        // An `_Unsigned` short masks its stored default fill, -32767, in the
        // place of a `_FillValue` that is no value (#2612).
        shorts(
            "u2",
            [-32767, 1, 2, 3],
            vec![
                ("_Unsigned", Value::Text("true")),
                ("_FillValue", Value::Int(vec![70000])),
            ],
        ),
        // The decode reads the first `_FillValue` entry alone: only that
        // one, when it is no value, has the default fill in its place.
        shorts(
            "s2",
            [1, 2, 3, 4],
            vec![("_FillValue", Value::Int(vec![1, 40000]))],
        ),
        shorts(
            "s3",
            [-32767, 2, 3, 4],
            vec![("_FillValue", Value::Int(vec![40000, 40000, 50000]))],
        ),
        // A `float`'s bound past its range is not used; one inside it that
        // is no `float` is read as the nearest, so the stored 1.1 is inside
        // a `valid_max` of 1.1.
        floats(
            "fmin",
            [1.0, 1.1, 2.0, 3.0],
            vec![("valid_min", Value::Double(vec![1e40]))],
        ),
        floats(
            "fmax",
            [1.0, 1.1, 2.0, 3.0],
            vec![("valid_max", Value::Double(vec![1.1]))],
        ),
        // A fraction is no value of an integer type.
        shorts(
            "sfrac",
            [0, 1, 2, 3],
            vec![("valid_min", Value::Double(vec![0.5]))],
        ),
        // The NUG's byte exception: a `short` range of 0 to 255 on a `byte`
        // is the range of unsigned bytes, so -1 is 255 and inside it.
        bytes(
            "b",
            [0, 1, -1, -128],
            vec![("valid_range", Value::Short(vec![0, 255]))],
        ),
        bytes(
            "b200",
            [-50, -1, 5, 0],
            vec![("valid_range", Value::Short(vec![0, 200]))],
        ),
        // The range read is decided first: only one of unsigned bytes is
        // read as such, and any other bound past a byte flips nothing.
        bytes(
            "bbeside",
            [-50, -1, 5, 0],
            vec![
                ("valid_range", Value::Byte(vec![-100, 100])),
                ("valid_max", Value::Short(vec![200])),
            ],
        ),
        bytes(
            "bmixed",
            [-50, -1, 5, 0],
            vec![("valid_range", Value::Short(vec![-10, 200]))],
        ),
        bytes(
            "bmin",
            [-50, -1, 5, 0],
            vec![("valid_min", Value::Short(vec![200]))],
        ),
        bytes(
            "bbelow",
            [-50, -1, 5, 0],
            vec![
                ("valid_min", Value::Byte(vec![-1])),
                ("valid_max", Value::Short(vec![255])),
            ],
        ),
        // Under the unsigned view the stated fill -1 is still the stored
        // 0xFF, so it stays masked.
        bytes(
            "bfill",
            [0, -1, -128, 5],
            vec![
                ("valid_range", Value::Short(vec![0, 255])),
                ("_FillValue", Value::Byte(vec![-1])),
            ],
        ),
        // And a `_FillValue` stated as the unsigned byte 255 is the stored
        // -1, so it is masked and reported as a repair (#2596).
        bytes(
            "bfill255",
            [-1, 0, -128, 5],
            vec![
                ("valid_range", Value::Short(vec![0, 255])),
                ("_FillValue", Value::Short(vec![255])),
            ],
        ),
        // Values of the type: nothing to say.
        shorts(
            "ok",
            [-1, 1, 2, 3],
            vec![
                ("_FillValue", Value::Short(vec![-1])),
                ("valid_range", Value::Short(vec![-32768, 32767])),
            ],
        ),
    ])
}

fn arrays(file: &[u8]) -> NetcdfArrays {
    NetcdfArrays::open(NetcdfReader::from_bytes(file.to_vec()).expect("opens")).expect("lists")
}

/// Every `cf.attribute.value-of-type` finding: its variable, object, found,
/// expected and used values. Each is ignored but a `float` bound read as
/// the nearest `float`, which is repaired.
fn out_of_type(source: &dyn ArraySource) -> Vec<[String; 5]> {
    source
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == "cf.attribute.value-of-type")
        .map(|f| {
            let narrowed = f.message().contains("read as the nearest");
            let action = if narrowed {
                ReaderAction::Repaired
            } else {
                ReaderAction::Ignored
            };
            assert_eq!(f.action(), action, "{f:?}");
            [
                f.location().variable.clone().unwrap_or_default(),
                f.object().unwrap_or_default().to_string(),
                f.found().unwrap_or_default().to_string(),
                f.expected().unwrap_or_default().to_string(),
                f.used().unwrap_or_default().to_string(),
            ]
        })
        .collect()
}

fn row(var: &str, attribute: &str, found: &str, ty: &str, used: &str) -> [String; 5] {
    [
        var.to_string(),
        format!("attribute \"{attribute}\""),
        found.to_string(),
        format!("a value of {ty}"),
        used.to_string(),
    ]
}

fn physical(source: &NetcdfArrays, array: &str) -> Vec<Option<f64>> {
    source
        .read_region_physical(array, &[0..4])
        .unwrap_or_else(|e| panic!("{array} reads: {e}"))
}

fn raw(source: &NetcdfArrays, array: &str) -> Vec<Option<f64>> {
    source
        .read_region(array, &[0..4])
        .unwrap_or_else(|e| panic!("{array} reads: {e}"))
}

#[test]
fn a_classic_entry_of_no_value_of_its_type_is_not_used_and_said() {
    let file = classic_file();
    let source = arrays(&file);
    assert_eq!(
        out_of_type(&source),
        [
            row("s", "_FillValue", "40000", "short", "-32767"),
            row("mv", "missing_value", "70000", "short", ""),
            row("vmin", "valid_min", "40000", "short", ""),
            row("vmax", "valid_max", "32768", "short", ""),
            row("vr", "valid_range", "40000", "short", ""),
            row("f", "_FillValue", "1.1", "float", "1.100000023841858"),
            row("u", "valid_max", "70000", "short", ""),
            row("u2", "_FillValue", "70000", "short", "-32767"),
            row("s2", "_FillValue", "40000", "short", ""),
            row("s3", "_FillValue", "40000", "short", "-32767"),
            row("s3", "_FillValue", "40000", "short", ""),
            row("s3", "_FillValue", "50000", "short", ""),
            row("fmin", "valid_min", "1e40", "float", ""),
            row("fmax", "valid_max", "1.1", "float", "1.100000023841858"),
            row("sfrac", "valid_min", "0.5", "short", ""),
            row("bmixed", "valid_range", "200", "byte", ""),
            row("bmin", "valid_min", "200", "byte", ""),
            row("bbelow", "valid_max", "255", "byte", ""),
        ]
    );
    // The values: a bound that is no value bounds nothing. `vmin` was
    // masked whole before.
    let some = |v: [f64; 4]| v.map(Some).to_vec();
    assert_eq!(physical(&source, "vmin"), some([5.0, 6.0, 7.0, 8.0]));
    assert_eq!(physical(&source, "vmax"), some([5.0, 6.0, 7.0, -1.0]));
    // A `valid_range` with an end that is no value is not used at all.
    assert_eq!(physical(&source, "vr"), some([0.0, 1.0, 2.0, 3.0]));
    let stored = f64::from(1.1_f32);
    assert_eq!(physical(&source, "fmin"), some([1.0, stored, 2.0, 3.0]));
    assert_eq!(
        physical(&source, "fmax"),
        [Some(1.0), Some(stored), None, None]
    );
    assert_eq!(physical(&source, "sfrac"), some([0.0, 1.0, 2.0, 3.0]));
    // NUG Appendix A: "for byte data, these can be of a signed integral
    // type to specify the intended range".
    assert_eq!(physical(&source, "b"), some([0.0, 1.0, 255.0, 128.0]));
    assert_eq!(
        physical(&source, "b200"),
        [None, None, Some(5.0), Some(0.0)]
    );
    let signed = some([-50.0, -1.0, 5.0, 0.0]);
    for name in ["bbeside", "bmixed", "bmin"] {
        assert_eq!(physical(&source, name), signed, "{name}");
    }
    assert_eq!(
        physical(&source, "bbelow"),
        [None, Some(-1.0), Some(5.0), Some(0.0)]
    );
    assert_eq!(
        physical(&source, "bfill"),
        [Some(0.0), None, Some(128.0), Some(5.0)]
    );
    assert_eq!(physical(&source, "mv"), some([5.0, 6.0, 7.0, 8.0]));
    // The sentinel the decode reads is replaced by the default fill, but
    // for one a `float` reads as its nearest, which is used (#2700).
    assert_eq!(raw(&source, "s"), [None, Some(1.0), Some(2.0), Some(3.0)]);
    assert_eq!(
        raw(&source, "f"),
        [Some(f64::from(FLOAT_FILL)), None, Some(2.0), Some(3.0)]
    );
    // `_Unsigned`: -1 is the repaired fill, -3 is 65533, and the bound of
    // 70000 is not used.
    assert_eq!(
        physical(&source, "u"),
        [None, Some(1.0), Some(2.0), Some(65533.0)]
    );
    assert_eq!(
        physical(&source, "bfill255"),
        [None, Some(0.0), Some(128.0), Some(5.0)]
    );
    assert_eq!(
        raw(&source, "bfill255"),
        [None, Some(0.0), Some(-128.0), Some(5.0)]
    );
    let repaired: Vec<_> = source
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == "netcdf.attribute.unsigned-sentinel")
        .map(|f| f.location().variable.clone().unwrap_or_default())
        .collect();
    assert_eq!(repaired, ["u", "bfill255"]);
    assert_eq!(raw(&source, "ok"), [None, Some(1.0), Some(2.0), Some(3.0)]);
    assert_eq!(raw(&source, "u2"), [None, Some(1.0), Some(2.0), Some(3.0)]);
    assert_eq!(raw(&source, "s2"), [None, Some(2.0), Some(3.0), Some(4.0)]);
    assert_eq!(raw(&source, "s3"), [None, Some(2.0), Some(3.0), Some(4.0)]);

    // The message, and the same findings through a `Session`, which a host
    // reads them from.
    let first = source
        .findings()
        .into_iter()
        .find(|f| f.rule().id() == "cf.attribute.value-of-type")
        .expect("a finding");
    assert_eq!(
        first.message(),
        "_FillValue 40000 on the short \"s\" is no value of its type, so no stored value \
         matches it; its default fill -32767 is masked in its place"
    );
    let session = Session::open(file).expect("opens");
    let wire: Vec<_> = session
        .findings()
        .into_iter()
        .filter(|f| f.rule() == "cf.attribute.value-of-type")
        .collect();
    assert_eq!(wire.len(), 18);
    assert_eq!(
        wire[2].message(),
        "valid_min 40000 on the short \"vmin\" is no value of its type, so it is not used"
    );
    assert_eq!(
        wire[4].message(),
        "valid_range 40000 on the short \"vr\" is no value of its type, so the range is not \
         used"
    );
    assert!(
        fieldglass::rules()
            .iter()
            .filter(|r| r.id() == "cf.attribute.value-of-type")
            .count()
            == 1
    );
}

/// A netCDF byte with a valid range of unsigned bytes is listed with that
/// range and placed by it as its data is read (#2570): the Session listing
/// and coordinate placement read the netCDF reader's rule, not one with no
/// NUG exception. Here the byte `b` lists 0 to 255, `bmixed`, whose range
/// is not used, lists none, and a byte latitude of stored -1 to -4, 255 to 252
/// unsigned, scaled by 0.5 from -90, is placed at 37.5 to 36. Read signed,
/// it was -90.5, past the pole.
#[test]
fn a_netcdf_byte_with_an_unsigned_range_is_listed_and_placed_by_it() {
    let grid = |name, nc_type, data: Vec<u8>, attributes| Var {
        name,
        nc_type,
        data,
        attributes,
        dims: vec![0, 1],
    };
    let f4 = |v: [f32; 4]| v.iter().flat_map(|x| x.to_be_bytes()).collect::<Vec<u8>>();
    let file = classic_on(
        &[("y", 2), ("x", 2)],
        &[
            grid(
                "lat2d",
                NC_BYTE,
                [-1i8, -2, -3, -4]
                    .iter()
                    .flat_map(|x| x.to_be_bytes())
                    .collect(),
                vec![
                    ("units", Value::Text("degrees_north")),
                    ("scale_factor", Value::Float(vec![0.5])),
                    ("add_offset", Value::Float(vec![-90.0])),
                    ("valid_range", Value::Short(vec![0, 255])),
                ],
            ),
            grid(
                "lon2d",
                NC_FLOAT,
                f4([20.0, 21.0, 20.0, 21.0]),
                vec![("units", Value::Text("degrees_east"))],
            ),
            grid(
                "t",
                NC_FLOAT,
                f4([1.0, 2.0, 3.0, 4.0]),
                vec![("coordinates", Value::Text("lat2d lon2d"))],
            ),
            grid(
                "b",
                NC_BYTE,
                vec![0, 1, 0xFF, 0x80],
                vec![("valid_range", Value::Short(vec![0, 255]))],
            ),
            grid(
                "bmixed",
                NC_BYTE,
                vec![0, 1, 0xFF, 0x80],
                vec![("valid_range", Value::Short(vec![-10, 200]))],
            ),
        ],
    );
    let session = Session::open(file).expect("opens");
    let listed = |name: &str| {
        session
            .variables()
            .into_iter()
            .find(|v| v.name == name)
            .unwrap_or_else(|| panic!("{name} is listed"))
            .valid_range
    };
    assert_eq!(listed("b"), Some([0.0, 255.0]));
    assert_eq!(listed("bmixed"), None);
    let t = session
        .variables()
        .iter()
        .position(|v| v.name == "t")
        .expect("t is listed");
    let placed = session
        .place_slice(u32::try_from(t).unwrap(), 0, 1)
        .expect("places");
    let forward = placed.geometry().forward_at();
    let latitudes: Vec<f64> = (0..2)
        .flat_map(|j| (0..2).map(move |i| (i, j)))
        .map(|(i, j)| forward(i, j).expect("a position").0)
        .collect();
    assert_eq!(latitudes, [37.5, 37.0, 36.5, 36.0]);
}

const H5PY: &[u8] = include_bytes!("../../fieldglass-netcdf/tests/fixtures/h5py_default_fill.h5");

#[test]
fn a_netcdf4_entry_of_no_value_of_its_type_is_said() {
    let source = arrays(H5PY);
    // In the view's order. Each `_FillValue` here is the one the decode
    // reads, so each not used names the default fill masked in its place;
    // `fpoint`'s 1.1 is read as the nearest `float` (#2700), and `fi32`'s
    // int -7 and `fexact`'s 1.5 are values of their types.
    let float_fill = "9.96921e36";
    assert_eq!(
        out_of_type(&source),
        [
            row(
                "fhalf",
                "_FillValue",
                "0.5",
                "int64",
                "-9223372036854775806"
            ),
            row("fneg", "_FillValue", "-1", "uint64", "18446744073709551614"),
            row("fpoint", "_FillValue", "1.1", "float", "1.100000023841858"),
            row("ftiny", "_FillValue", "1e-46", "float", float_fill),
            row("shalf", "_FillValue", "0.5", "short", "-32767"),
        ]
    );
}

/// A `double` `missing_value` of 0.1 on a netCDF `float` is read as the
/// nearest `float`, so it masks the stored 0.1, and is reported as repaired
/// (#2700): the CF conventions give a sentinel the type of its variable, and
/// xarray 2026.12.0 reads it so (pydata/xarray#11824). netCDF4-python 1.7.4
/// and 1.7.6 warn "missing_value not used since it cannot be safely cast to
/// variable data type" and mask nothing, as xarray 2026.7.0 did. A Zarr
/// store, whose numbers have no type, reads such a sentinel so too
/// (`zarr_float32_sentinels_and_fill_values_through_a_session`).
#[test]
fn a_netcdf_double_sentinel_on_a_float_is_its_nearest_float() {
    let file = classic(&[floats(
        "fmv",
        [0.1, 2.0, 3.0, 4.0],
        vec![("missing_value", Value::Double(vec![0.1]))],
    )]);
    let source = arrays(&file);
    let values = vec![None, Some(2.0), Some(3.0), Some(4.0)];
    assert_eq!(physical(&source, "fmv"), values);
    assert_eq!(raw(&source, "fmv"), values);
    assert_eq!(
        out_of_type(&source),
        [row(
            "fmv",
            "missing_value",
            "0.1",
            "float",
            "0.10000000149011612"
        )]
    );

    // Placement reads a coordinate's so too: the stored 0.1 is no
    // longitude. It is the second entry, which the decode does not mask, and
    // a longitude is placed by no CF rule, so placement reads it as the
    // nearest `float` itself.
    let file = classic_on(
        &[("y", 2), ("x", 2)],
        &[Var {
            dims: vec![0, 1],
            ..floats(
                "lon",
                [0.1, 10.0, 20.0, 30.0],
                vec![
                    ("units", Value::Text("degrees_east")),
                    ("missing_value", Value::Double(vec![-999.0, 0.1])),
                ],
            )
        }],
    );
    let placed = fieldglass_core::cf::coordinate_plane(&arrays(&file), "lon").expect("placed");
    assert!(placed[0].is_nan(), "{placed:?}");
    assert_eq!(placed[1..], [10.0, 20.0, 30.0]);
}

/// Edges of #2700's narrowing, in a classic file read as a host reads it.
///
/// A `double` sentinel just past the `float` range as stated that rounds
/// to the largest `float` is that `float` (#2717): a `missing_value` of
/// 3.4028235e38 masks the stored `f32::MAX`, and a `_FillValue` or
/// `missing_value` of -3.40282346638529e38, `-FLT_MAX` printed to 15
/// significant digits, masks the stored `-f32::MAX`. Each is reported as
/// repaired. A bound so is that `float` too, so a `valid_range` with it for
/// an end is used. One that rounds past the range, to an infinity, such as
/// 1e40, is kept as stated and ignored. xarray 2026.12.0 checks the stated
/// value against the range instead and masks none of these, a known
/// divergence (the NetCDF fixtures' NOTICE.md).
///
/// An `int` `missing_value` of 16777217 on a `float` is no `float`, and is
/// read as the nearest one, 16777216, which it masks, as the CF conventions
/// give a sentinel the type of its variable. Neither netCDF4-python 1.7.4
/// nor xarray 2026.12.0 masks it, a known divergence (the fixtures'
/// NOTICE.md).
#[test]
fn a_float_sentinel_is_kept_only_when_it_rounds_past_the_range_and_an_int_one_is_narrowed() {
    const NEG_MAX: f64 = -3.402_823_466_385_29e38;
    let file = classic(&[
        floats(
            "fover",
            [f32::MAX, 1.0, 2.0, 3.0],
            vec![("missing_value", Value::Double(vec![3.402_823_5e38]))],
        ),
        floats(
            "fneg",
            [-f32::MAX, 1.0, 2.0, 3.0],
            vec![("_FillValue", Value::Double(vec![NEG_MAX]))],
        ),
        floats(
            "fnegm",
            [1.0, -f32::MAX, 2.0, 3.0],
            vec![("missing_value", Value::Double(vec![NEG_MAX]))],
        ),
        floats(
            "finf",
            [f32::MAX, 1.0, 2.0, 3.0],
            vec![("missing_value", Value::Double(vec![1e40]))],
        ),
        floats(
            "frange",
            [-f32::MAX, 5.0, 20.0, 1.0],
            vec![("valid_range", Value::Double(vec![NEG_MAX, 10.0]))],
        ),
        floats(
            "fint",
            [16_777_216.0, 1.0, 2.0, 3.0],
            vec![("missing_value", Value::Int(vec![16_777_217]))],
        ),
    ]);
    let source = arrays(&file);
    let max = f64::from(f32::MAX);
    let first_masked = vec![None, Some(1.0), Some(2.0), Some(3.0)];
    for name in ["fover", "fneg", "fint"] {
        assert_eq!(physical(&source, name), first_masked, "{name}");
        assert_eq!(raw(&source, name), first_masked, "{name}");
    }
    let second_masked = vec![Some(1.0), None, Some(2.0), Some(3.0)];
    assert_eq!(physical(&source, "fnegm"), second_masked);
    assert_eq!(raw(&source, "fnegm"), second_masked);
    let kept = vec![Some(max), Some(1.0), Some(2.0), Some(3.0)];
    assert_eq!(physical(&source, "finf"), kept);
    assert_eq!(raw(&source, "finf"), kept);
    assert_eq!(
        physical(&source, "frange"),
        [Some(-max), Some(5.0), None, Some(1.0)]
    );
    let max_used = format!("{max:?}");
    let neg_used = format!("{:?}", -max);
    assert_eq!(
        out_of_type(&source),
        [
            row("fover", "missing_value", "3.4028235e38", "float", &max_used),
            row(
                "fneg",
                "_FillValue",
                "-3.40282346638529e38",
                "float",
                &neg_used
            ),
            row(
                "fnegm",
                "missing_value",
                "-3.40282346638529e38",
                "float",
                &neg_used
            ),
            row("finf", "missing_value", "1e40", "float", ""),
            row(
                "frange",
                "valid_range",
                "-3.40282346638529e38",
                "float",
                &neg_used
            ),
            row("fint", "missing_value", "16777217", "float", "16777216.0"),
        ]
    );
    // The same through a `Session`.
    let session = Session::open(file).expect("opens");
    let actions: Vec<_> = session
        .findings()
        .into_iter()
        .filter(|f| f.rule() == "cf.attribute.value-of-type")
        .map(|f| f.action())
        .collect();
    assert_eq!(
        actions,
        [
            ReaderAction::Repaired,
            ReaderAction::Repaired,
            ReaderAction::Repaired,
            ReaderAction::Ignored,
            ReaderAction::Repaired,
            ReaderAction::Repaired,
        ]
    );
}

/// The Zarr fixes of #2619 and #2620 as a host reads them, through a
/// `Session`: a `fill_value` that is no value of an `int16` leaves the
/// absent chunk missing and is a finding, a `float32` `fill_value` of 0.1
/// presented as the v2 `_FillValue` masks the stored 0.1, and a v3
/// `missing_value` of 0.1 on a `float32` masks the stored 0.1 and is a
/// repair.
#[cfg(feature = "zarr")]
#[test]
fn zarr_float32_sentinels_and_fill_values_through_a_session() {
    use fieldglass::{DecodeOptions, Selection, Values};
    let zarray = |dtype: &str, fill: &str| {
        format!(
            r#"{{"zarr_format":2,"shape":[2,2],"chunks":[1,2],"dtype":"{dtype}",
                "compressor":null,"fill_value":{fill},"filters":null,"order":"C"}}"#
        )
        .into_bytes()
    };
    let zattrs = |more: &str| format!(r#"{{"_ARRAY_DIMENSIONS":["y","x"]{more}}}"#).into_bytes();
    let f32s = |v: &[f32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    let session = Session::open_store(fieldglass::MemoryObjects::from_iter(vec![
        (".zgroup".to_string(), br#"{"zarr_format":2}"#.to_vec()),
        ("s/.zarray".to_string(), zarray("<i2", "40000")),
        ("s/.zattrs".to_string(), zattrs("")),
        (
            "s/0.0".to_string(),
            [1_i16, 2].iter().flat_map(|x| x.to_le_bytes()).collect(),
        ),
        ("f/.zarray".to_string(), zarray("<f4", "0.1")),
        ("f/.zattrs".to_string(), zattrs("")),
        ("f/0.0".to_string(), f32s(&[0.1, 2.0])),
        ("m/.zarray".to_string(), zarray("<f4", "null")),
        ("m/.zattrs".to_string(), zattrs(r#","missing_value":0.1"#)),
        ("m/0.0".to_string(), f32s(&[0.1, 2.0])),
        ("m/1.0".to_string(), f32s(&[3.0, 0.1])),
    ]))
    .expect("opens");
    let plane = |name: &str| {
        let index = session
            .variables()
            .iter()
            .position(|v| v.name == name)
            .map(|i| u32::try_from(i).expect("few"))
            .unwrap_or_else(|| panic!("{name} is listed"));
        let field = session
            .decode_slice(index, 0, 1, &Selection::new(), &DecodeOptions::default())
            .expect("decodes");
        let values = match field.values {
            Values::F32(v) => v.into_iter().map(f64::from).collect::<Vec<_>>(),
            Values::F64(v) => v,
            other => panic!("{other:?}"),
        };
        // An absent cell still has a slot: the mask says which.
        values
            .into_iter()
            .zip(field.mask)
            .map(|(v, present)| (present == 1).then_some(v))
            .collect::<Vec<_>>()
    };
    assert_eq!(plane("s"), [Some(1.0), Some(2.0), None, None]);
    assert_eq!(plane("f"), [None, Some(2.0), None, None]);
    assert_eq!(plane("m"), [None, Some(2.0), Some(3.0), None]);
    let wire: Vec<_> = session
        .findings()
        .into_iter()
        .filter(|f| f.rule().starts_with("zarr.metadata.fill") || f.rule().starts_with("cf."))
        .map(|f| {
            (
                f.rule().to_string(),
                f.action(),
                f.object().unwrap_or_default().to_string(),
                f.found().unwrap_or_default().to_string(),
            )
        })
        .collect();
    assert_eq!(
        wire,
        // The walk's findings, the fill value's among them, come first.
        [
            (
                "zarr.metadata.fill-value".to_string(),
                ReaderAction::Ignored,
                "s/.zarray".to_string(),
                "40000".to_string(),
            ),
            (
                "cf.attribute.value-of-type".to_string(),
                ReaderAction::Repaired,
                "attribute \"missing_value\"".to_string(),
                "0.1".to_string(),
            ),
        ]
    );
    assert_eq!(
        fieldglass::rules()
            .iter()
            .filter(|r| r.id() == "zarr.metadata.fill-value")
            .count(),
        1
    );
}

/// A Zarr v2 `.zattrs` `_FillValue` or `missing_value` of
/// -3.40282346638529e+38 on a `<f4`, `-FLT_MAX` printed to 15 significant
/// digits, rounds to `-f32::MAX`, so it masks the stored `-f32::MAX` and is
/// reported as repaired, as the same number as the `.zarray` `fill_value`
/// masks it (#2717). One of 1e40, which rounds to an infinity, is kept as
/// stated and ignored. xarray 2026.12.0 checks the attribute's value as
/// stated against the range and masks nothing for it, a known divergence.
#[cfg(feature = "zarr")]
#[test]
fn a_zarr_sentinel_that_rounds_to_the_largest_float_masks_it() {
    use fieldglass::{DecodeOptions, Selection, Values};
    let zarray = |fill: &str| {
        format!(
            r#"{{"zarr_format":2,"shape":[2,2],"chunks":[1,2],"dtype":"<f4",
                "compressor":null,"fill_value":{fill},"filters":null,"order":"C"}}"#
        )
        .into_bytes()
    };
    let zattrs = |more: &str| format!(r#"{{"_ARRAY_DIMENSIONS":["y","x"]{more}}}"#).into_bytes();
    let f32s = |v: &[f32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    let mut objects = vec![(".zgroup".to_string(), br#"{"zarr_format":2}"#.to_vec())];
    for (name, fill, more, first) in [
        (
            "fv",
            "null",
            r#","_FillValue":-3.40282346638529e+38"#,
            -f32::MAX,
        ),
        (
            "mv",
            "null",
            r#","missing_value":-3.40282346638529e+38"#,
            -f32::MAX,
        ),
        ("big", "null", r#","missing_value":1e40"#, f32::MAX),
        ("fill", "-3.40282346638529e+38", "", -f32::MAX),
    ] {
        objects.push((format!("{name}/.zarray"), zarray(fill)));
        objects.push((format!("{name}/.zattrs"), zattrs(more)));
        objects.push((format!("{name}/0.0"), f32s(&[first, 2.0])));
        // `fill`'s second chunk is never written, so it holds the fill.
        if name != "fill" {
            objects.push((format!("{name}/1.0"), f32s(&[3.0, 4.0])));
        }
    }
    let session =
        Session::open_store(fieldglass::MemoryObjects::from_iter(objects)).expect("opens");
    let plane = |name: &str| {
        let index = session
            .variables()
            .iter()
            .position(|v| v.name == name)
            .map(|i| u32::try_from(i).expect("few"))
            .unwrap_or_else(|| panic!("{name} is listed"));
        let field = session
            .decode_slice(index, 0, 1, &Selection::new(), &DecodeOptions::default())
            .expect("decodes");
        let values = match field.values {
            Values::F32(v) => v.into_iter().map(f64::from).collect::<Vec<_>>(),
            Values::F64(v) => v,
            other => panic!("{other:?}"),
        };
        values
            .into_iter()
            .zip(field.mask)
            .map(|(v, present)| (present == 1).then_some(v))
            .collect::<Vec<_>>()
    };
    let masked = [None, Some(2.0), Some(3.0), Some(4.0)];
    assert_eq!(plane("fv"), masked);
    assert_eq!(plane("mv"), masked);
    let max = f64::from(f32::MAX);
    assert_eq!(plane("big"), [Some(max), Some(2.0), Some(3.0), Some(4.0)]);
    assert_eq!(plane("fill"), [None, Some(2.0), None, None]);
    let mut wire: Vec<_> = session
        .findings()
        .into_iter()
        .filter(|f| f.rule() == "cf.attribute.value-of-type")
        .map(|f| {
            (
                f.location().variable.clone().unwrap_or_default(),
                f.action(),
                f.object().unwrap_or_default().to_string(),
                f.found().unwrap_or_default().to_string(),
                f.used().unwrap_or_default().to_string(),
            )
        })
        .collect();
    wire.sort_by(|a, b| a.0.cmp(&b.0));
    let neg = format!("{:?}", -max);
    let row = |var: &str, action, attribute: &str, found: &str, used: &str| {
        (
            var.to_string(),
            action,
            format!("attribute \"{attribute}\""),
            found.to_string(),
            used.to_string(),
        )
    };
    assert_eq!(
        wire,
        [
            row("big", ReaderAction::Ignored, "missing_value", "1e40", ""),
            row(
                "fv",
                ReaderAction::Repaired,
                "_FillValue",
                "-3.40282346638529e38",
                &neg
            ),
            row(
                "mv",
                ReaderAction::Repaired,
                "missing_value",
                "-3.40282346638529e38",
                &neg
            ),
        ]
    );
}

/// A v2 `float32` `fill_value` that is not zero but rounds to zero, 1e-46,
/// masks every stored zero through a `Session`, as xarray 2026.12.0 does,
/// and the `Session` lists why (#2663). A string fill on an `int16` is
/// written in its quotes.
#[cfg(feature = "zarr")]
#[test]
fn a_zarr_fill_value_that_rounds_to_zero_is_said_through_a_session() {
    use fieldglass::{DecodeOptions, Selection, Values};
    let zarray = |dtype: &str, fill: &str| {
        format!(
            r#"{{"zarr_format":2,"shape":[2,2],"chunks":[1,2],"dtype":"{dtype}",
                "compressor":null,"fill_value":{fill},"filters":null,"order":"C"}}"#
        )
        .into_bytes()
    };
    let zattrs = br#"{"_ARRAY_DIMENSIONS":["y","x"]}"#.to_vec();
    let f32s = |v: &[f32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    let session = Session::open_store(fieldglass::MemoryObjects::from_iter(vec![
        (".zgroup".to_string(), br#"{"zarr_format":2}"#.to_vec()),
        ("z/.zarray".to_string(), zarray("<f4", "1e-46")),
        ("z/.zattrs".to_string(), zattrs.clone()),
        ("z/0.0".to_string(), f32s(&[0.0, 2.0])),
        ("z/1.0".to_string(), f32s(&[0.0, 3.0])),
        ("s/.zarray".to_string(), zarray("<i2", r#""100""#)),
        ("s/.zattrs".to_string(), zattrs),
    ]))
    .expect("opens");
    let index = session
        .variables()
        .iter()
        .position(|v| v.name == "z")
        .map(|i| u32::try_from(i).expect("few"))
        .expect("z is listed");
    let field = session
        .decode_slice(index, 0, 1, &Selection::new(), &DecodeOptions::default())
        .expect("decodes");
    let values = match field.values {
        Values::F32(v) => v.into_iter().map(f64::from).collect::<Vec<_>>(),
        Values::F64(v) => v,
        other => panic!("{other:?}"),
    };
    let plane: Vec<_> = values
        .into_iter()
        .zip(field.mask)
        .map(|(v, present)| (present == 1).then_some(v))
        .collect();
    assert_eq!(plane, [None, Some(2.0), None, Some(3.0)]);
    let wire: Vec<_> = session
        .findings()
        .into_iter()
        .filter(|f| f.rule() == "zarr.metadata.fill-value")
        .map(|f| {
            (
                f.action(),
                f.object().unwrap_or_default().to_string(),
                f.found().unwrap_or_default().to_string(),
                f.used().unwrap_or_default().to_string(),
                f.message().to_string(),
            )
        })
        .collect();
    assert_eq!(
        wire,
        [
            (
                ReaderAction::Ignored,
                "s/.zarray".to_string(),
                "100".to_string(),
                "missing".to_string(),
                "the fill_value \"100\" in \"s/.zarray\" of the int16 \"s\" is no value of its \
                 data type, so a chunk the store never wrote reads as missing"
                    .to_string(),
            ),
            (
                ReaderAction::Repaired,
                "z/.zarray".to_string(),
                "1e-46".to_string(),
                "0".to_string(),
                "the fill_value 1e-46 in \"z/.zarray\" of the float32 \"z\" rounds to 0 in its \
                 data type, so it is read as 0, and as the array's _FillValue it masks every \
                 stored zero in a physical read"
                    .to_string(),
            ),
        ]
    );
}

/// A v2 `float64` `fill_value` too small for a double, 1e-400, which the
/// JSON parser reads as 0, masks every stored zero through a `Session`, as
/// xarray 2026.12.0 does, and the `Session` lists why, naming the number as
/// written (#2693).
#[cfg(feature = "zarr")]
#[test]
fn a_zarr_fill_value_too_small_for_a_double_is_said_through_a_session() {
    use fieldglass::{DecodeOptions, Selection, Values};
    let zarray = br#"{"zarr_format":2,"shape":[2,2],"chunks":[1,2],"dtype":"<f8",
        "compressor":null,"fill_value":1e-400,"filters":null,"order":"C"}"#
        .to_vec();
    let f64s = |v: &[f64]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    let session = Session::open_store(fieldglass::MemoryObjects::from_iter(vec![
        (".zgroup".to_string(), br#"{"zarr_format":2}"#.to_vec()),
        ("d/.zarray".to_string(), zarray),
        (
            "d/.zattrs".to_string(),
            br#"{"_ARRAY_DIMENSIONS":["y","x"]}"#.to_vec(),
        ),
        ("d/0.0".to_string(), f64s(&[0.0, 2.0])),
    ]))
    .expect("opens");
    let field = session
        .decode_slice(0, 0, 1, &Selection::new(), &DecodeOptions::default())
        .expect("decodes");
    let values = match field.values {
        Values::F32(v) => v.into_iter().map(f64::from).collect::<Vec<_>>(),
        Values::F64(v) => v,
        other => panic!("{other:?}"),
    };
    let plane: Vec<_> = values
        .into_iter()
        .zip(field.mask)
        .map(|(v, present)| (present == 1).then_some(v))
        .collect();
    assert_eq!(plane, [None, Some(2.0), None, None]);
    let wire: Vec<_> = session
        .findings()
        .into_iter()
        .filter(|f| f.rule() == "zarr.metadata.fill-value")
        .map(|f| {
            (
                f.action(),
                f.found().unwrap_or_default().to_string(),
                f.used().unwrap_or_default().to_string(),
                f.message().to_string(),
            )
        })
        .collect();
    assert_eq!(
        wire,
        [(
            ReaderAction::Repaired,
            "1e-400".to_string(),
            "0".to_string(),
            "the fill_value 1e-400 in \"d/.zarray\" of the float64 \"d\" rounds to 0 in its \
             data type, so it is read as 0, and as the array's _FillValue it masks every \
             stored zero in a physical read"
                .to_string(),
        )]
    );
}

/// A v2 `bool` array's `fill_value` hides none of its stored values
/// through a Session (#2699). A Session draws no `bool` array, so the read
/// is of `level`, a `bool` coordinate whose fill is `false`, as the axis of
/// `t`: its stored `false` is 0, its stored `true` 1, and only the chunk the
/// store never wrote is missing. The `uint8` `count`, whose fill is 0,
/// still hides its stored zeros (`tools/build_zarr_bool_fill_fixture.py`).
#[cfg(feature = "zarr")]
#[test]
fn a_zarr_v2_bool_fill_value_hides_no_stored_value_through_a_session() {
    use fieldglass::{DecodeOptions, Selection, Values};
    const ZIPPED: &[u8] =
        include_bytes!("../../fieldglass-zarr/tests/fixtures/zips/bool_fill_v2.zarr.zip");
    let session = Session::open(ZIPPED.to_vec()).expect("opens");
    let index = |name: &str| {
        session
            .variables()
            .iter()
            .position(|v| v.name == name)
            .map(|i| u32::try_from(i).expect("few"))
            .unwrap_or_else(|| panic!("{name} is listed"))
    };
    let axis = session.axis_values(index("t"), 0).expect("reads");
    assert_eq!(axis.dimension, "level");
    assert_eq!(axis.coordinates, None);
    let gaps = axis.coordinates_with_gaps.expect("one gap");
    assert_eq!(
        (gaps.values, gaps.mask),
        (vec![0.0, 1.0, 0.0], vec![1, 1, 0])
    );
    let field = session
        .decode_slice(
            index("count"),
            0,
            1,
            &Selection::new(),
            &DecodeOptions::default(),
        )
        .expect("decodes");
    let values = match field.values {
        Values::F32(v) => v.into_iter().map(f64::from).collect::<Vec<_>>(),
        Values::F64(v) => v,
        other => panic!("{other:?}"),
    };
    let plane: Vec<_> = values
        .into_iter()
        .zip(field.mask)
        .map(|(v, present)| (present == 1).then_some(v))
        .collect();
    assert_eq!(plane, [None, Some(1.0), Some(2.0), None, None, None]);
}
