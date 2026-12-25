//! A classic variable whose data runs past the end of the file is refused at
//! the header field that is wrong (#2443): its `begin` when its data, or its
//! first record, does not fit, and `numrecs` when its first record fits and
//! a later one the header counts does not. The whole-variable decode and the
//! fetch plans, which `Session` does not reach for a variable it draws,
//! through `NetcdfReader` over files built here. The region decode is
//! driven through `Session` in the umbrella's
//! `tests/classic_data_past_the_end.rs`.

use fieldglass_netcdf::NetcdfReader;

/// Where `numrecs` is written: right after the 4-byte magic.
const NUMRECS_AT: u64 = 4;

fn u32_at(bytes: &mut Vec<u8>, v: u32) -> u64 {
    let at = bytes.len() as u64;
    bytes.extend_from_slice(&v.to_be_bytes());
    at
}

fn set(bytes: &mut [u8], at: u64, v: u32) {
    let at = usize::try_from(at).expect("small");
    bytes[at..at + 4].copy_from_slice(&v.to_be_bytes());
}

/// A CDF-1 file with dimensions `t` (unlimited) and `x` of 2, a fixed double
/// `v(x)` and a record double `r(t, x)`, holding `held` records while
/// `numrecs` says `numrecs`. Returns the bytes and where `v`'s and `r`'s
/// `begin` fields start.
fn file(numrecs: u32, held: u32) -> (Vec<u8>, u64, u64) {
    let mut b = b"CDF\x01".to_vec();
    assert_eq!(u32_at(&mut b, numrecs), NUMRECS_AT);
    for v in [0x0A, 2, 1] {
        u32_at(&mut b, v); // NC_DIMENSION, two, name length 1
    }
    b.extend_from_slice(b"t\0\0\0");
    u32_at(&mut b, 0); // unlimited
    u32_at(&mut b, 1);
    b.extend_from_slice(b"x\0\0\0");
    u32_at(&mut b, 2);
    for v in [0, 0, 0x0B, 2] {
        u32_at(&mut b, v); // global attributes ABSENT, NC_VARIABLE, two
    }
    let mut begins = Vec::new();
    for (name, dims) in [(b"v\0\0\0", &[1][..]), (b"r\0\0\0", &[0, 1][..])] {
        u32_at(&mut b, 1);
        b.extend_from_slice(name);
        u32_at(&mut b, u32::try_from(dims.len()).expect("few"));
        for &d in dims {
            u32_at(&mut b, d);
        }
        for v in [0, 0, 6, 16] {
            u32_at(&mut b, v); // attributes ABSENT, NC_DOUBLE, vsize
        }
        begins.push(u32_at(&mut b, 0));
    }
    let data = u32::try_from(b.len()).expect("small");
    set(&mut b, begins[0], data);
    set(&mut b, begins[1], data + 16);
    for i in 0..2 * (1 + held) {
        b.extend_from_slice(&f64::from(i).to_be_bytes());
    }
    (b, begins[0], begins[1])
}

/// The error's variable and byte.
fn place(err: &fieldglass_core::FieldglassError) -> (Option<&str>, Option<u64>) {
    let location = err.location().expect("a location");
    (location.variable.as_deref(), location.byte_offset)
}

#[test]
fn the_whole_file_decodes() {
    let (bytes, _, _) = file(2, 2);
    let reader = NetcdfReader::from_bytes(bytes).expect("opens");
    assert_eq!(
        reader.decode_variable_raw(0).expect("v"),
        [Some(0.0), Some(1.0)]
    );
    assert_eq!(reader.decode_variable_raw(1).expect("r").len(), 4);
    reader.fetch_plan(1).expect("a plan");
}

/// A fixed variable whose `begin` is past the end: the whole decode and both
/// plans are refused at its `begin` field.
// A one-axis region is one range, not a mistyped `Vec` of its values.
#[allow(clippy::single_range_in_vec_init)]
#[test]
fn a_fixed_begin_past_the_file_is_at_its_begin_field() {
    let (mut bytes, v_begin, _) = file(2, 2);
    set(&mut bytes, v_begin, 10_000);
    let size = bytes.len();
    let reader = NetcdfReader::from_bytes(bytes).expect("opens");
    let err = reader.decode_variable_raw(0).expect_err("past the end");
    assert_eq!(place(&err), (Some("v"), Some(v_begin)), "{err}");
    assert_eq!(
        err.to_string(),
        format!(
            "parse error: variable \"v\": its data, 16 bytes from its begin offset 10000, \
             runs past the end of the {size}-byte file (at variable \"v\", byte {v_begin})"
        )
    );
    let err = reader.fetch_plan(0).expect_err("past the end");
    assert_eq!(place(&err), (Some("v"), Some(v_begin)), "{err}");
    let err = reader
        .region_fetch_plan(0, &[1..2])
        .expect_err("past the end");
    assert_eq!(place(&err), (Some("v"), Some(v_begin)), "{err}");
}

/// A record variable whose first record does not fit is refused at its
/// `begin`, not at `numrecs`.
#[test]
fn a_record_begin_past_the_file_is_at_its_begin_field() {
    let (mut bytes, _, r_begin) = file(2, 2);
    // One byte short of the first record.
    let short = u32::try_from(bytes.len() - 15).expect("small");
    set(&mut bytes, r_begin, short);
    let reader = NetcdfReader::from_bytes(bytes).expect("opens");
    let err = reader.decode_variable_raw(1).expect_err("past the end");
    assert_eq!(place(&err), (Some("r"), Some(r_begin)), "{err}");
    assert!(
        err.to_string().contains(&format!(
            "its first record, 16 bytes from its begin offset {short},"
        )),
        "{err}"
    );
}

/// A file that holds fewer records than `numrecs` says: the whole decode and
/// the plan are refused at `numrecs`, and the message counts the records the
/// file holds.
#[test]
fn records_past_the_file_are_at_numrecs() {
    for held in [0, 1, 2] {
        // With no record held the first record does not fit: `begin`'s fault.
        let (bytes, _, r_begin) = file(3, held);
        let size = bytes.len();
        let reader = NetcdfReader::from_bytes(bytes).expect("opens");
        let err = reader.decode_variable_raw(1).expect_err("past the end");
        let at = if held == 0 { r_begin } else { NUMRECS_AT };
        assert_eq!(place(&err), (Some("r"), Some(at)), "{held}: {err}");
        let err = reader.fetch_plan(1).expect_err("past the end");
        assert_eq!(place(&err), (Some("r"), Some(at)), "{held}: {err}");
        if held > 0 {
            assert!(
                err.to_string().contains(&format!(
                    "numrecs says 3 records, and the {size}-byte file holds {held} of its records"
                )),
                "{err}"
            );
        }
    }
}

/// A record the region reads past those the file holds is at `numrecs`, and
/// a held one plans.
#[test]
fn a_region_past_the_held_records_is_at_numrecs() {
    let (bytes, _, _) = file(3, 2);
    let reader = NetcdfReader::from_bytes(bytes).expect("opens");
    reader
        .region_fetch_plan(1, &[1..2, 0..2])
        .expect("record 1 is held");
    let err = reader
        .region_fetch_plan(1, &[2..3, 0..1])
        .expect_err("record 2 is not");
    assert_eq!(place(&err), (Some("r"), Some(NUMRECS_AT)), "{err}");
    let err = reader
        .decode_region_raw(1, &[1..3, 0..2])
        .expect_err("record 2 is not");
    assert_eq!(place(&err), (Some("r"), Some(NUMRECS_AT)), "{err}");
}
