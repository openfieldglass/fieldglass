//! A classic NetCDF header that fails on a variable names it, and says at
//! which byte (#2286): the error's location carries the variable and the
//! offset of the field the reader refused, as an HDF5 dataset's does by name
//! (#2340). Driven through `Session::open` over headers built here.

#![cfg(feature = "netcdf")]

use fieldglass::Session;

/// A CDF-1 file's bytes, built field by field, remembering where a field
/// starts.
#[derive(Default)]
struct Cdf {
    bytes: Vec<u8>,
}

impl Cdf {
    fn u32(&mut self, v: u32) -> u64 {
        let at = self.bytes.len() as u64;
        self.bytes.extend_from_slice(&v.to_be_bytes());
        at
    }

    fn name(&mut self, name: &str) {
        self.u32(u32::try_from(name.len()).expect("short"));
        self.bytes.extend_from_slice(name.as_bytes());
        while !self.bytes.len().is_multiple_of(4) {
            self.bytes.push(0);
        }
    }
}

/// What the test writes in place of the second variable's good fields.
enum Damage {
    /// Its `nc_type` is this code, which no version defines.
    VariableType(u32),
    /// It has one attribute, of this type code.
    AttributeType(u32),
    /// It names dimension id 7 of the one there is.
    DimensionId,
    /// Its attribute list counts more attributes than the file has bytes.
    AttributeCount,
}

/// A CDF-1 file of one dimension `x` of 2 and two float variables on it,
/// a good `x` and a `v` damaged by `damage`, and where the damaged field
/// starts.
fn file(damage: &Damage) -> (Vec<u8>, u64) {
    let mut f = Cdf::default();
    f.bytes.extend_from_slice(b"CDF\x01");
    f.u32(0); // numrecs
    f.u32(0x0A); // NC_DIMENSION
    f.u32(1);
    f.name("x");
    f.u32(2);
    f.u32(0); // global attributes ABSENT
    f.u32(0);
    f.u32(0x0B); // NC_VARIABLE
    f.u32(2);
    let mut damaged = 0;
    let mut begins = Vec::new();
    for var in ["x", "v"] {
        let bad = var == "v";
        f.name(var);
        f.u32(1);
        let dim = f.u32(0);
        if bad && matches!(damage, Damage::DimensionId) {
            f.bytes[dim as usize + 3] = 7;
            damaged = dim;
        }
        match damage {
            Damage::AttributeCount if bad => {
                f.u32(0x0C); // NC_ATTRIBUTE
                damaged = f.u32(0x7FFF_FFFF);
            }
            Damage::AttributeType(code) if bad => {
                f.u32(0x0C); // NC_ATTRIBUTE
                f.u32(1);
                f.name("units");
                damaged = f.u32(*code);
                f.u32(1);
                f.bytes.extend_from_slice(b"K\0\0\0");
            }
            _ => {
                f.u32(0);
                f.u32(0);
            }
        }
        let ty = f.u32(5); // NC_FLOAT
        if let (true, Damage::VariableType(code)) = (bad, damage) {
            f.bytes[ty as usize..ty as usize + 4].copy_from_slice(&code.to_be_bytes());
            damaged = ty;
        }
        f.u32(8); // vsize
        begins.push(f.u32(0));
    }
    for at in begins {
        let begin = u32::try_from(f.bytes.len()).expect("small");
        f.bytes[at as usize..at as usize + 4].copy_from_slice(&begin.to_be_bytes());
        f.bytes.extend_from_slice(&[0; 8]);
    }
    (f.bytes, damaged)
}

fn refused(damage: &Damage) -> (fieldglass::Error, u64) {
    let (bytes, at) = file(damage);
    let err = Session::open(bytes).expect_err("the header is damaged");
    (err, at)
}

#[test]
fn a_variable_type_no_version_defines_names_the_variable_and_its_byte() {
    let (err, at) = refused(&Damage::VariableType(99));
    assert_eq!(err.code(), "decode", "{err}");
    let location = err.location().expect("a location");
    assert_eq!(location.variable.as_deref(), Some("v"), "{err}");
    assert_eq!(location.byte_offset, Some(at), "{err}");
    assert!(err.message().contains("99"), "{err}");
}

#[test]
fn an_attribute_type_no_version_defines_names_its_variable_and_its_byte() {
    let (err, at) = refused(&Damage::AttributeType(77));
    assert_eq!(err.code(), "decode", "{err}");
    let location = err.location().expect("a location");
    assert_eq!(location.variable.as_deref(), Some("v"), "{err}");
    assert_eq!(location.byte_offset, Some(at), "{err}");
}

#[test]
fn a_dimension_id_past_the_list_names_the_variable_and_its_byte() {
    let (err, at) = refused(&Damage::DimensionId);
    assert_eq!(err.code(), "decode", "{err}");
    let location = err.location().expect("a location");
    assert_eq!(location.variable.as_deref(), Some("v"), "{err}");
    assert_eq!(location.byte_offset, Some(at), "{err}");
}

/// The good file the damage is made in opens, so each refusal above is the
/// damage's.
#[test]
fn the_undamaged_file_opens() {
    let (bytes, _) = file(&Damage::AttributeType(2));
    Session::open(bytes).expect("opens");
}

/// An attribute list's count is refused at the count, four bytes after the
/// list's tag, not at the tag.
#[test]
fn an_attribute_count_past_the_file_names_the_variable_and_the_counts_byte() {
    let (err, at) = refused(&Damage::AttributeCount);
    assert_eq!(err.code(), "decode", "{err}");
    let location = err.location().expect("a location");
    assert_eq!(location.variable.as_deref(), Some("v"), "{err}");
    assert_eq!(location.byte_offset, Some(at), "{err}");
    assert!(err.message().contains("att_list count"), "{err}");
}
