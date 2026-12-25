//! A classic NetCDF variable whose data runs past the end of the file is
//! refused at the header field that is wrong (#2443), as a header error is
//! placed at its field (#2286): its `begin` when its data, or its first
//! record, does not fit, and `numrecs` when the first record fits and a later
//! one the header counts does not. Driven through `Session::open` and a
//! decode, over files built here, cut short or with a `begin` past the end.

#![cfg(feature = "netcdf")]

use fieldglass::{DecodeOptions, Selection, Session, Values};

/// Where `numrecs` is written: right after the 4-byte magic.
const NUMRECS_AT: u64 = 4;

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

/// A CDF-1 file with dimensions `t` (unlimited), `y` of 2 and `x` of 2, a
/// fixed float `v(y, x)` and a record float `r(t, y, x)`, holding `held`
/// records while its `numrecs` says `numrecs`. Returns the bytes and where
/// `v`'s and `r`'s `begin` fields start.
fn file(numrecs: u32, held: u32) -> (Vec<u8>, u64, u64) {
    let mut f = Cdf::default();
    f.bytes.extend_from_slice(b"CDF\x01");
    assert_eq!(f.u32(numrecs), NUMRECS_AT);
    f.u32(0x0A); // NC_DIMENSION
    f.u32(3);
    for (name, len) in [("t", 0), ("y", 2), ("x", 2)] {
        f.name(name);
        f.u32(len);
    }
    f.u32(0); // global attributes ABSENT
    f.u32(0);
    f.u32(0x0B); // NC_VARIABLE
    f.u32(2);
    let mut begins = Vec::new();
    for (name, dims) in [("v", &[1, 2][..]), ("r", &[0, 1, 2][..])] {
        f.name(name);
        f.u32(u32::try_from(dims.len()).expect("few"));
        for &d in dims {
            f.u32(d);
        }
        f.u32(0); // attributes ABSENT
        f.u32(0);
        f.u32(5); // NC_FLOAT
        f.u32(16); // vsize
        begins.push(f.u32(0));
    }
    let v_data = u32::try_from(f.bytes.len()).expect("small");
    f.set(begins[0], v_data);
    f.set(begins[1], v_data + 16);
    // `v`, then `held` records of `r`, each value distinct.
    let values = 4 * (1 + held);
    for i in 0..values {
        #[allow(clippy::cast_precision_loss)]
        f.bytes.extend_from_slice(&(i as f32).to_be_bytes());
    }
    (f.bytes, begins[0], begins[1])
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

/// The error's variable and byte, after checking it is a decode error.
fn place(err: &fieldglass::Error) -> (Option<&str>, Option<u64>) {
    assert_eq!(err.code(), "decode", "{err}");
    let location = err.location().expect("a location");
    (location.variable.as_deref(), location.byte_offset)
}

/// The file the cases below damage opens, and every plane decodes, so each
/// refusal is the damage's.
#[test]
fn the_whole_file_decodes() {
    let (bytes, _, _) = file(2, 2);
    let session = Session::open(bytes).expect("opens");
    let v = plane(&session, "v", None).expect("v decodes");
    assert_eq!(v, [0.0, 1.0, 2.0, 3.0]);
    let r = plane(&session, "r", Some(1)).expect("the last record decodes");
    assert_eq!(r, [8.0, 9.0, 10.0, 11.0]);
}

/// The issue's case: a fixed variable whose `begin` points past the end of
/// the file is refused at its `begin` field, and says so.
#[test]
fn a_fixed_variable_begin_past_the_file_is_at_its_begin_field() {
    let (mut bytes, v_begin, _) = file(2, 2);
    let at = usize::try_from(v_begin).expect("small");
    bytes[at..at + 4].copy_from_slice(&10_000u32.to_be_bytes());
    let size = bytes.len();
    let session = Session::open(bytes).expect("opens");
    let err = plane(&session, "v", None).expect_err("v's data is not in the file");
    assert_eq!(place(&err), (Some("v"), Some(v_begin)), "{err}");
    assert_eq!(
        err.message(),
        format!(
            "parse error: variable \"v\": its 16 bytes of data at offset 10000 (its begin) run \
             past the end of the {size}-byte file (at variable \"v\", byte {v_begin})"
        ),
        "{err}"
    );
}

/// A fixed variable cut short by the end of the file, its `begin` inside
/// it, is the `begin` field's fault too: nothing else in the header places
/// it.
#[test]
fn a_fixed_variable_cut_short_is_at_its_begin_field() {
    let (mut bytes, v_begin, _) = file(0, 0);
    bytes.truncate(bytes.len() - 1);
    let session = Session::open(bytes).expect("opens");
    let err = plane(&session, "v", None).expect_err("v is cut short");
    assert_eq!(place(&err), (Some("v"), Some(v_begin)), "{err}");
}

/// A record variable whose first record does not fit is refused at its
/// `begin`, whichever record is read: no record of it is in the file.
#[test]
fn a_record_variable_begin_past_the_file_is_at_its_begin_field() {
    let (mut bytes, _, r_begin) = file(2, 2);
    let at = usize::try_from(r_begin).expect("small");
    bytes[at..at + 4].copy_from_slice(&10_000u32.to_be_bytes());
    let session = Session::open(bytes).expect("opens");
    for t in [0, 1] {
        let err = plane(&session, "r", Some(t)).expect_err("r's data is not in the file");
        assert_eq!(place(&err), (Some("r"), Some(r_begin)), "record {t}: {err}");
        assert!(
            err.message()
                .contains("the 16 bytes of its first record at offset 10000 (its begin) run past"),
            "{err}"
        );
    }
}

/// A file that holds fewer records than its `numrecs` says is refused at
/// `numrecs` for a record past those it holds, and still reads the ones it
/// holds.
#[test]
fn a_record_past_the_file_is_at_numrecs() {
    let (bytes, _, _) = file(3, 2);
    let size = bytes.len();
    let session = Session::open(bytes).expect("opens");
    plane(&session, "r", Some(1)).expect("a held record decodes");
    let err = plane(&session, "r", Some(2)).expect_err("record 2 is not in the file");
    assert_eq!(place(&err), (Some("r"), Some(NUMRECS_AT)), "{err}");
    assert_eq!(
        err.message(),
        format!(
            "parse error: variable \"r\": numrecs says 3 records, and the {size}-byte file holds 2 \
             of this variable's records (at variable \"r\", byte 4)"
        ),
        "{err}"
    );
}
