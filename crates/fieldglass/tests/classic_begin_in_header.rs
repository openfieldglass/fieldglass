//! A classic NetCDF variable whose `begin` lies inside the header is refused
//! when it is read, at its `begin` field (#2447), as a `begin` past the end
//! of the file is (#2443). It stays listed, and the other variables still
//! read: the records start at the lowest record `begin` after the header, so
//! the other record variables are not blamed for it. Driven through
//! `Session::open` and a decode, over files built here.

#![cfg(feature = "netcdf")]

use fieldglass::{DecodeOptions, Selection, Session, Values};

/// STREAMING: `numrecs` with every bit set, a count the file's size gives.
const STREAMING: u32 = 0xFFFF_FFFF;

/// A CDF-1 file's bytes, built field by field.
#[derive(Default)]
struct Cdf {
    bytes: Vec<u8>,
}

impl Cdf {
    /// Write `v` and say where it starts.
    fn u32(&mut self, v: u32) -> u64 {
        let at = self.bytes.len() as u64;
        self.bytes.extend_from_slice(&v.to_be_bytes());
        at
    }

    fn set(&mut self, at: u64, v: u32) {
        let at = usize::try_from(at).expect("small");
        self.bytes[at..at + 4].copy_from_slice(&v.to_be_bytes());
    }

    fn name(&mut self, name: &str) {
        self.u32(u32::try_from(name.len()).expect("short"));
        self.bytes.extend_from_slice(name.as_bytes());
        while !self.bytes.len().is_multiple_of(4) {
            self.bytes.push(0);
        }
    }
}

/// The variables of [`file`], in header order.
const NAMES: [&str; 4] = ["v", "r_lo", "r_hi", "r_bad"];

/// A CDF-1 file with dimensions `t` (unlimited), `y` of 2 and `x` of 2, a
/// fixed float `v(y, x)` and three record floats `r_lo`, `r_hi` and `r_bad`,
/// each `(t, y, x)`, so a record is 48 bytes, holding 2 records. `numrecs`
/// is written as `numrecs`. The data starts right after the header, `v`
/// first, and every value is distinct: value `i` is the `i`th float after
/// the header. Returns the bytes, the header's length, and where each
/// variable's `begin` field starts.
fn file(numrecs: u32) -> (Vec<u8>, u32, [u64; 4]) {
    let mut f = Cdf::default();
    f.bytes.extend_from_slice(b"CDF\x01");
    f.u32(numrecs);
    f.u32(0x0A); // NC_DIMENSION
    f.u32(3);
    for (name, len) in [("t", 0), ("y", 2), ("x", 2)] {
        f.name(name);
        f.u32(len);
    }
    f.u32(0); // global attributes ABSENT
    f.u32(0);
    f.u32(0x0B); // NC_VARIABLE
    f.u32(4);
    let mut begins = [0; 4];
    for (i, name) in NAMES.into_iter().enumerate() {
        let dims: &[u32] = if i == 0 { &[1, 2] } else { &[0, 1, 2] };
        f.name(name);
        f.u32(u32::try_from(dims.len()).expect("few"));
        for &d in dims {
            f.u32(d);
        }
        f.u32(0); // attributes ABSENT
        f.u32(0);
        f.u32(5); // NC_FLOAT
        f.u32(16); // vsize
        begins[i] = f.u32(0);
    }
    let header = u32::try_from(f.bytes.len()).expect("small");
    for (i, &at) in begins.iter().enumerate() {
        f.set(at, header + 16 * u32::try_from(i).expect("few"));
    }
    // `v`, then 2 records of the three record variables.
    for i in 0..4 + 2 * 12 {
        #[allow(clippy::cast_precision_loss)]
        f.bytes.extend_from_slice(&(i as f32).to_be_bytes());
    }
    (f.bytes, header, begins)
}

fn variable(session: &Session, name: &str) -> u32 {
    session
        .variables()
        .iter()
        .position(|v| v.name == name)
        .map(|i| u32::try_from(i).expect("few"))
        .unwrap_or_else(|| panic!("{name} is listed"))
}

/// Decode the `y`, `x` plane of `name`, at record `t` when it has one.
fn plane(session: &Session, name: &str, t: Option<u32>) -> Result<Vec<f64>, fieldglass::Error> {
    let index = variable(session, name);
    let selection = match t {
        Some(t) => Selection::new().with_index("t", t),
        None => Selection::new(),
    };
    let axes = u32::from(t.is_some());
    session
        .decode_slice(index, axes, axes + 1, &selection, &DecodeOptions::default())
        .map(|field| match field.values {
            Values::F32(v) => v.into_iter().map(f64::from).collect(),
            Values::F64(v) => v,
            other => panic!("{other:?}"),
        })
}

/// The values `name`'s plane holds at record `t` in [`file`].
fn expected(name: &str, t: Option<u32>) -> Vec<f64> {
    let first = match (name, t) {
        ("v", None) => 0,
        (name, Some(t)) => {
            let k = NAMES.iter().position(|&n| n == name).expect("named");
            4 + 12 * t + 4 * u32::try_from(k - 1).expect("few")
        }
        other => panic!("{other:?}"),
    };
    (first..first + 4).map(f64::from).collect()
}

/// The error's variable and byte, after checking it is a decode error.
fn place(err: &fieldglass::Error) -> (Option<&str>, Option<u64>) {
    assert_eq!(err.code(), "decode", "{err}");
    let location = err.location().expect("a location");
    (location.variable.as_deref(), location.byte_offset)
}

/// Every variable but `skip` reads what [`file`] wrote, at every record.
fn the_others_read(session: &Session, skip: &str, why: &str) {
    for name in NAMES.into_iter().filter(|&n| n != skip) {
        let records: &[Option<u32>] = if name == "v" {
            &[None]
        } else {
            &[Some(0), Some(1)]
        };
        for &t in records {
            let got = plane(session, name, t)
                .unwrap_or_else(|e| panic!("{why}: {name} at {t:?} reads: {e}"));
            assert_eq!(got, expected(name, t), "{why}: {name} at {t:?}");
        }
    }
}

/// The file the cases below damage opens and reads whole, its data starting
/// at the header's last byte, with `numrecs` written and as STREAMING.
#[test]
fn the_whole_file_reads() {
    for numrecs in [2, STREAMING] {
        let (bytes, _, _) = file(numrecs);
        let session = Session::open(bytes).expect("opens");
        the_others_read(&session, "", &format!("numrecs {numrecs:#x}"));
    }
}

/// The issue's case: a record variable whose `begin` is 0 is refused at its
/// `begin` field rather than decoding the header as its values, and the
/// other record variables, which the records starting at 0 blamed, read.
/// With `numrecs` written, and as STREAMING, whose count the records' start
/// gives.
#[test]
fn a_record_variable_at_begin_0_is_at_its_begin_field() {
    for numrecs in [2, STREAMING] {
        let (mut bytes, header, begins) = file(numrecs);
        let at = usize::try_from(begins[3]).expect("small");
        bytes[at..at + 4].copy_from_slice(&0u32.to_be_bytes());
        let session = Session::open(bytes).expect("opens");
        for t in [0, 1] {
            let err =
                plane(&session, "r_bad", Some(t)).expect_err("r_bad's begin is in the header");
            assert_eq!(place(&err), (Some("r_bad"), Some(begins[3])), "{err}");
            assert_eq!(
                err.message(),
                format!(
                    "parse error: variable \"r_bad\": its data at offset 0 (its begin) lies \
                     inside the header, which ends at offset {header} (at variable \"r_bad\", \
                     byte {})",
                    begins[3]
                ),
                "{err}"
            );
        }
        the_others_read(&session, "r_bad", &format!("numrecs {numrecs:#x}"));
    }
}

/// The same for a fixed variable, and the record variables still read.
#[test]
fn a_fixed_variable_at_begin_0_is_at_its_begin_field() {
    let (mut bytes, header, begins) = file(2);
    let at = usize::try_from(begins[0]).expect("small");
    bytes[at..at + 4].copy_from_slice(&0u32.to_be_bytes());
    let session = Session::open(bytes).expect("opens");
    let err = plane(&session, "v", None).expect_err("v's begin is in the header");
    assert_eq!(place(&err), (Some("v"), Some(begins[0])), "{err}");
    assert!(
        err.message().contains(&format!(
            "its data at offset 0 (its begin) lies inside the header, which ends at offset \
             {header}"
        )),
        "{err}"
    );
    the_others_read(&session, "v", "v at 0");
}

/// A `begin` one float short of the header's end is inside it too. The
/// whole file, which reads, has `v` at the header's end.
#[test]
fn a_begin_just_inside_the_header_is_refused() {
    let (mut bytes, header, begins) = file(2);
    let at = usize::try_from(begins[0]).expect("small");
    bytes[at..at + 4].copy_from_slice(&(header - 4).to_be_bytes());
    let session = Session::open(bytes).expect("opens");
    let err = plane(&session, "v", None).expect_err("v's begin is in the header");
    assert_eq!(place(&err), (Some("v"), Some(begins[0])), "{err}");
}

/// With `r_bad` at `begin` 0 and `numrecs` saying 3 of the 2 records held,
/// a third record of `r_lo` or `r_hi` is `numrecs`' fault (byte 4), not
/// their `begin`'s: their slabs sit in the records that start at the lowest
/// `begin` after the header.
#[test]
fn the_other_record_variables_are_not_blamed() {
    let (mut bytes, _, begins) = file(3);
    let at = usize::try_from(begins[3]).expect("small");
    bytes[at..at + 4].copy_from_slice(&0u32.to_be_bytes());
    let session = Session::open(bytes).expect("opens");
    for name in ["r_lo", "r_hi"] {
        plane(&session, name, Some(1)).expect("a held record reads");
        let err = plane(&session, name, Some(2)).expect_err("record 2 is not held");
        assert_eq!(place(&err), (Some(name), Some(4)), "{err}");
    }
}
