//! A classic variable whose `begin` lies inside the header is refused at its
//! `begin` field (#2447), by the whole-variable decode and both fetch plans,
//! which `Session` does not reach for a variable it draws. Over the issue's
//! shape: a scalar record variable at `begin` 0 beside two record variables
//! that read. The region decode is driven through `Session` in the
//! umbrella's `tests/classic_begin_in_header.rs`.

use fieldglass_netcdf::NetcdfReader;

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
/// `v(x)`, record doubles `r_lo(t, x)` and `r_hi(t, x)` and a scalar record
/// double `r_s(t)`, so a record is 40 bytes, holding the 2 records `numrecs`
/// says. The data starts right after the header, `v` first; double `i`
/// after the header is `i`. Returns the bytes, the header's length, and
/// where each variable's `begin` field starts.
fn file() -> (Vec<u8>, u32, [u64; 4]) {
    let mut b = b"CDF\x01".to_vec();
    u32_at(&mut b, 2);
    for v in [0x0A, 2, 1] {
        u32_at(&mut b, v); // NC_DIMENSION, two, name length 1
    }
    b.extend_from_slice(b"t\0\0\0");
    u32_at(&mut b, 0); // unlimited
    u32_at(&mut b, 1);
    b.extend_from_slice(b"x\0\0\0");
    u32_at(&mut b, 2);
    for v in [0, 0, 0x0B, 4] {
        u32_at(&mut b, v); // global attributes ABSENT, NC_VARIABLE, four
    }
    let mut begins = [0; 4];
    let vars: [(&[u8], &[u32], u32); 4] = [
        (b"v", &[1], 16),
        (b"r_lo", &[0, 1], 16),
        (b"r_hi", &[0, 1], 16),
        (b"r_s", &[0], 8),
    ];
    for (i, (name, dims, vsize)) in vars.into_iter().enumerate() {
        u32_at(&mut b, u32::try_from(name.len()).expect("short"));
        b.extend_from_slice(name);
        while !b.len().is_multiple_of(4) {
            b.push(0);
        }
        u32_at(&mut b, u32::try_from(dims.len()).expect("few"));
        for &d in dims {
            u32_at(&mut b, d);
        }
        for v in [0, 0, 6, vsize] {
            u32_at(&mut b, v); // attributes ABSENT; NC_DOUBLE; vsize
        }
        begins[i] = u32_at(&mut b, 0);
    }
    let header = u32::try_from(b.len()).expect("small");
    for (at, offset) in begins.into_iter().zip([0, 16, 32, 48]) {
        set(&mut b, at, header + offset);
    }
    for i in 0..2 + 2 * 5 {
        b.extend_from_slice(&f64::from(i).to_be_bytes());
    }
    (b, header, begins)
}

fn place(err: &fieldglass_core::FieldglassError) -> (Option<&str>, Option<u64>) {
    let location = err.location().expect("a location");
    (location.variable.as_deref(), location.byte_offset)
}

fn values(reader: &NetcdfReader, index: usize) -> Vec<f64> {
    reader
        .decode_variable_raw(index)
        .unwrap_or_else(|e| panic!("variable {index} decodes: {e}"))
        .into_iter()
        .map(|v| v.expect("no fill"))
        .collect()
}

#[test]
fn the_whole_file_decodes() {
    let (bytes, _, _) = file();
    let reader = NetcdfReader::from_bytes(bytes).expect("opens");
    assert_eq!(values(&reader, 0), [0.0, 1.0]);
    assert_eq!(values(&reader, 1), [2.0, 3.0, 7.0, 8.0]);
    assert_eq!(values(&reader, 2), [4.0, 5.0, 9.0, 10.0]);
    assert_eq!(values(&reader, 3), [6.0, 11.0]);
}

/// The issue's probe: the scalar record variable `r_s` at `begin` 0 is
/// refused at its `begin` field by the decode and both plans, rather than
/// reading header bytes, and `r_lo` and `r_hi`, which the records starting
/// at 0 blamed, read where they are.
#[test]
fn a_scalar_record_variable_at_begin_0_is_at_its_begin_field() {
    let (mut bytes, header, begins) = file();
    set(&mut bytes, begins[3], 0);
    let reader = NetcdfReader::from_bytes(bytes).expect("opens");
    let expected = format!(
        "parse error: variable \"r_s\": its data at offset 0 (its begin) lies inside the header, \
         which ends at offset {header}"
    );
    let err = reader
        .decode_variable_raw(3)
        .expect_err("r_s is in the header");
    assert_eq!(place(&err), (Some("r_s"), Some(begins[3])), "{err}");
    assert!(err.to_string().starts_with(&expected), "{err}");
    let err = reader.fetch_plan(3).expect_err("r_s is in the header");
    assert_eq!(place(&err), (Some("r_s"), Some(begins[3])), "{err}");
    let err = reader
        .region_fetch_plan(3, std::slice::from_ref(&(1..2)))
        .expect_err("r_s is in the header");
    assert_eq!(place(&err), (Some("r_s"), Some(begins[3])), "{err}");
    let err = reader
        .decode_region_raw(3, std::slice::from_ref(&(0..1)))
        .expect_err("r_s is in the header");
    assert_eq!(place(&err), (Some("r_s"), Some(begins[3])), "{err}");

    assert_eq!(values(&reader, 0), [0.0, 1.0]);
    assert_eq!(values(&reader, 1), [2.0, 3.0, 7.0, 8.0]);
    assert_eq!(values(&reader, 2), [4.0, 5.0, 9.0, 10.0]);
    reader.fetch_plan(2).expect("r_hi plans");
    reader
        .region_fetch_plan(2, &[1..2, 0..2])
        .expect("r_hi plans");
}

/// A fixed variable at `begin` 0 is refused at its `begin` field by the
/// decode and both plans, and the record variables read.
#[test]
fn a_fixed_variable_at_begin_0_is_at_its_begin_field() {
    let (mut bytes, _, begins) = file();
    set(&mut bytes, begins[0], 0);
    let reader = NetcdfReader::from_bytes(bytes).expect("opens");
    let err = reader
        .decode_variable_raw(0)
        .expect_err("v is in the header");
    assert_eq!(place(&err), (Some("v"), Some(begins[0])), "{err}");
    let err = reader.fetch_plan(0).expect_err("v is in the header");
    assert_eq!(place(&err), (Some("v"), Some(begins[0])), "{err}");
    let err = reader
        .region_fetch_plan(0, std::slice::from_ref(&(1..2)))
        .expect_err("v is in the header");
    assert_eq!(place(&err), (Some("v"), Some(begins[0])), "{err}");
    for index in 1..4 {
        values(&reader, index);
    }
}

/// Every record variable's `begin` in the header leaves no records: the
/// fixed variable still reads, and a STREAMING count is 0, not the records
/// from byte 0.
#[test]
fn no_record_variable_after_the_header_is_no_records() {
    let (mut bytes, _, begins) = file();
    set(&mut bytes, 4, 0xFFFF_FFFF);
    for &at in &begins[1..] {
        set(&mut bytes, at, 0);
    }
    let reader = NetcdfReader::from_bytes(bytes).expect("opens");
    assert_eq!(values(&reader, 0), [0.0, 1.0]);
    for index in 1..4 {
        assert!(
            reader
                .decode_variable_raw(index)
                .expect("no records")
                .is_empty(),
            "{index}"
        );
    }
}

/// With `r_s` at `begin` 0, a record the file does not hold is still
/// `numrecs`' fault, not `r_lo`'s or `r_hi`'s `begin`: their slabs sit in
/// the records that start at the lowest `begin` after the header. And as
/// STREAMING the count is the 2 records the file holds from there, not the
/// records from byte 0, so `r_lo` and `r_hi` read whole.
#[test]
fn the_other_record_variables_are_not_blamed() {
    let (mut bytes, _, begins) = file();
    set(&mut bytes, begins[3], 0);
    set(&mut bytes, 4, 3);
    let reader = NetcdfReader::from_bytes(bytes.clone()).expect("opens");
    for (index, name) in [(1, "r_lo"), (2, "r_hi")] {
        let err = reader
            .decode_variable_raw(index)
            .expect_err("numrecs says 3, and 2 are held");
        assert_eq!(place(&err), (Some(name), Some(4)), "{err}");
        assert!(
            err.to_string()
                .contains("holds 2 of this variable's records"),
            "{err}"
        );
    }

    set(&mut bytes, 4, 0xFFFF_FFFF);
    let reader = NetcdfReader::from_bytes(bytes).expect("opens");
    assert_eq!(values(&reader, 1), [2.0, 3.0, 7.0, 8.0]);
    assert_eq!(values(&reader, 2), [4.0, 5.0, 9.0, 10.0]);
}

/// A CDF-2 file with dimension `x` of 2 and fixed doubles `a(x)` and `b(x)`,
/// whose `begin` fields are 8 bytes wide, `a`'s data right after the header
/// and `b`'s after it. Returns the bytes, the header's length, and where `b`'s
/// `begin` field starts.
fn cdf2() -> (Vec<u8>, u64, u64) {
    let mut b = b"CDF\x02".to_vec();
    for v in [0, 0x0A, 1, 1] {
        u32_at(&mut b, v); // numrecs, NC_DIMENSION, one, name length 1
    }
    b.extend_from_slice(b"x\0\0\0");
    for v in [2, 0, 0, 0x0B, 2] {
        u32_at(&mut b, v); // length 2, global attributes ABSENT, NC_VARIABLE, two
    }
    let mut begins = [0; 2];
    for (i, name) in [b"a\0\0\0", b"b\0\0\0"].into_iter().enumerate() {
        u32_at(&mut b, 1);
        b.extend_from_slice(name);
        for v in [1, 0, 0, 0, 6, 16] {
            u32_at(&mut b, v); // one dim x; attributes ABSENT; NC_DOUBLE; vsize
        }
        begins[i] = b.len() as u64;
        b.extend_from_slice(&0u64.to_be_bytes());
    }
    let header = b.len() as u64;
    for (at, offset) in begins.into_iter().zip([0, 16]) {
        let at = usize::try_from(at).expect("small");
        b[at..at + 8].copy_from_slice(&(header + offset).to_be_bytes());
    }
    for i in 0..4 {
        b.extend_from_slice(&f64::from(i).to_be_bytes());
    }
    (b, header, begins[1])
}

/// In CDF-2 a `begin` is 8 bytes, so the header ends 8 bytes after the last
/// `begin` field starts: a `begin` 4 bytes short of that end is inside it.
#[test]
fn a_cdf2_begin_just_inside_the_header_is_refused() {
    let (bytes, header, b_begin) = cdf2();
    let reader = NetcdfReader::from_bytes(bytes.clone()).expect("opens");
    assert_eq!(values(&reader, 0), [0.0, 1.0]);
    assert_eq!(values(&reader, 1), [2.0, 3.0]);

    let mut bytes = bytes;
    let at = usize::try_from(b_begin).expect("small");
    bytes[at..at + 8].copy_from_slice(&(header - 4).to_be_bytes());
    let reader = NetcdfReader::from_bytes(bytes).expect("opens");
    let err = reader
        .decode_variable_raw(1)
        .expect_err("b's begin is in the header");
    assert_eq!(place(&err), (Some("b"), Some(b_begin)), "{err}");
    assert!(
        err.to_string().contains(&format!(
            "its data at offset {} (its begin) lies inside the header, which ends at offset \
             {header}",
            header - 4
        )),
        "{err}"
    );
    assert_eq!(values(&reader, 0), [0.0, 1.0]);
}
