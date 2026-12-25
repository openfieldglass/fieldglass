//! A classic record variable whose `begin` lies before the end of the fixed
//! data is refused at its `begin` field (#2453), by the whole-variable
//! decode and both fetch plans, which `Session` does not reach for a
//! variable it draws. Over the issue's probe: the scalar record variable
//! `r_s`'s `begin` set to the header's end, where the fixed variable `v`'s
//! data is, with `numrecs` 3 of the 2 records held. The region decode is
//! driven through `Session` in the umbrella's
//! `tests/classic_begin_in_fixed_data.rs`.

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
/// double `r_s(t)`, so a record is 40 bytes, holding 2 records. The data
/// starts right after the header, `v` first; double `i` after the header is
/// `i`. Returns the bytes, the header's length, and where each variable's
/// `begin` field starts.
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

/// The issue's probe. `r_s`, at the header's end, is refused at its `begin`
/// field by the decode and both plans, rather than reading `v`'s bytes and
/// then `r_hi`'s. `r_hi`, which the records starting at `r_s` blamed at its
/// own correct `begin`, is refused at `numrecs` instead, for the third
/// record the file does not hold; with `numrecs` 2 every other variable
/// reads.
#[test]
fn a_record_variable_in_the_fixed_data_is_at_its_begin_field() {
    let (mut bytes, header, begins) = file();
    set(&mut bytes, begins[3], header);
    set(&mut bytes, 4, 3);
    let reader = NetcdfReader::from_bytes(bytes.clone()).expect("opens");
    let expected = format!(
        "parse error: variable \"r_s\": its records at offset {header} (its begin) would start \
         before the end of the fixed variables' data, at offset {}",
        header + 16
    );
    let err = reader
        .decode_variable_raw(3)
        .expect_err("r_s is in the fixed data");
    assert_eq!(place(&err), (Some("r_s"), Some(begins[3])), "{err}");
    assert!(err.to_string().starts_with(&expected), "{err}");
    let err = reader.fetch_plan(3).expect_err("r_s is in the fixed data");
    assert_eq!(place(&err), (Some("r_s"), Some(begins[3])), "{err}");
    let err = reader
        .region_fetch_plan(3, std::slice::from_ref(&(1..2)))
        .expect_err("r_s is in the fixed data");
    assert_eq!(place(&err), (Some("r_s"), Some(begins[3])), "{err}");
    let err = reader
        .decode_region_raw(3, std::slice::from_ref(&(0..1)))
        .expect_err("r_s is in the fixed data");
    assert_eq!(place(&err), (Some("r_s"), Some(begins[3])), "{err}");

    for (index, name) in [(1, "r_lo"), (2, "r_hi")] {
        let err = reader
            .decode_variable_raw(index)
            .expect_err("numrecs says 3, and 2 are held");
        assert_eq!(place(&err), (Some(name), Some(4)), "{err}");
        let err = reader
            .fetch_plan(index)
            .expect_err("numrecs says 3, and 2 are held");
        assert_eq!(place(&err), (Some(name), Some(4)), "{err}");
    }

    set(&mut bytes, 4, 2);
    let reader = NetcdfReader::from_bytes(bytes).expect("opens");
    assert_eq!(values(&reader, 0), [0.0, 1.0]);
    assert_eq!(values(&reader, 1), [2.0, 3.0, 7.0, 8.0]);
    assert_eq!(values(&reader, 2), [4.0, 5.0, 9.0, 10.0]);
    reader.fetch_plan(2).expect("r_hi plans");
    reader
        .region_fetch_plan(2, &[1..2, 0..2])
        .expect("r_hi plans");
    reader
        .decode_variable_raw(3)
        .expect_err("r_s is still out of place");
}

/// `v`'s `begin` moved into the records, where `r_hi`'s data is: `v` is
/// refused at its `begin` field by the decode and both plans, and the record
/// variables read.
#[test]
fn a_fixed_variable_among_the_records_is_at_its_begin_field() {
    let (mut bytes, header, begins) = file();
    set(&mut bytes, begins[0], header + 32);
    let reader = NetcdfReader::from_bytes(bytes).expect("opens");
    let err = reader
        .decode_variable_raw(0)
        .expect_err("v is among the records");
    assert_eq!(place(&err), (Some("v"), Some(begins[0])), "{err}");
    assert!(
        err.to_string().contains(&format!(
            "its data at offset {} (its begin) lies among the records, which start at offset {}",
            header + 32,
            header + 16
        )),
        "{err}"
    );
    let err = reader.fetch_plan(0).expect_err("v is among the records");
    assert_eq!(place(&err), (Some("v"), Some(begins[0])), "{err}");
    let err = reader
        .region_fetch_plan(0, std::slice::from_ref(&(1..2)))
        .expect_err("v is among the records");
    assert_eq!(place(&err), (Some("v"), Some(begins[0])), "{err}");
    assert_eq!(values(&reader, 1), [2.0, 3.0, 7.0, 8.0]);
    assert_eq!(values(&reader, 2), [4.0, 5.0, 9.0, 10.0]);
    assert_eq!(values(&reader, 3), [6.0, 11.0]);
}

/// A CDF-1 file with the dimensions `dims` (a length of 0 is the unlimited
/// one), the variables `vars` (name, dimension ids, `nc_type`), `numrecs`
/// 2, and `data` after the header. Every `begin` is 0. Returns the bytes,
/// the header's length, and where each variable's `begin` field starts.
fn build(
    dims: &[(&str, u32)],
    vars: &[(&str, &[u32], u32)],
    data: &[u8],
) -> (Vec<u8>, u32, Vec<u64>) {
    fn name(b: &mut Vec<u8>, name: &str) {
        u32_at(b, u32::try_from(name.len()).expect("short"));
        b.extend_from_slice(name.as_bytes());
        while !b.len().is_multiple_of(4) {
            b.push(0);
        }
    }
    let mut b = b"CDF\x01".to_vec();
    u32_at(&mut b, 2);
    u32_at(&mut b, 0x0A);
    u32_at(&mut b, u32::try_from(dims.len()).expect("few"));
    for &(n, len) in dims {
        name(&mut b, n);
        u32_at(&mut b, len);
    }
    for v in [0, 0, 0x0B, u32::try_from(vars.len()).expect("few")] {
        u32_at(&mut b, v); // global attributes ABSENT, NC_VARIABLE, the count
    }
    let mut begins = Vec::new();
    for &(n, ids, nc_type) in vars {
        name(&mut b, n);
        u32_at(&mut b, u32::try_from(ids.len()).expect("few"));
        for &d in ids {
            u32_at(&mut b, d);
        }
        for v in [0, 0, nc_type, 0] {
            u32_at(&mut b, v); // attributes ABSENT; the type; vsize, not read
        }
        begins.push(u32_at(&mut b, 0));
    }
    let header = u32::try_from(b.len()).expect("small");
    b.extend_from_slice(data);
    (b, header, begins)
}

/// The fixed data ends where its padding to 4 bytes ends. A byte variable
/// `v` of 3 bytes at the header's end is followed by a byte of padding, and
/// a record variable whose `begin` is that byte is inside the fixed data:
/// it is refused, and the records start at `r1`, which reads.
#[test]
fn the_fixed_data_ends_after_its_padding() {
    let mut data = vec![1, 2, 3, 0];
    for record in 0..2u8 {
        for var in [10.0, 20.0] {
            data.extend_from_slice(&(var + f64::from(record)).to_be_bytes());
        }
    }
    let (mut bytes, header, begins) = build(
        &[("t", 0), ("n", 3)],
        &[("v", &[1], 1), ("r1", &[0], 6), ("r2", &[0], 6)],
        &data,
    );
    for (&at, offset) in begins.iter().zip([0, 4, 12]) {
        set(&mut bytes, at, header + offset);
    }
    let reader = NetcdfReader::from_bytes(bytes.clone()).expect("opens");
    assert_eq!(values(&reader, 0), [1.0, 2.0, 3.0]);
    assert_eq!(values(&reader, 1), [10.0, 11.0]);
    assert_eq!(values(&reader, 2), [20.0, 21.0]);

    set(&mut bytes, begins[2], header + 3);
    let reader = NetcdfReader::from_bytes(bytes).expect("opens");
    let err = reader
        .decode_variable_raw(2)
        .expect_err("r2 is in the fixed data's padding");
    assert_eq!(place(&err), (Some("r2"), Some(begins[2])), "{err}");
    assert!(
        err.to_string().contains(&format!(
            "its records at offset {} (its begin) would start before the end of the fixed \
             variables' data, at offset {}",
            header + 3,
            header + 4
        )),
        "{err}"
    );
    assert_eq!(values(&reader, 0), [1.0, 2.0, 3.0]);
    assert_eq!(values(&reader, 1), [10.0, 11.0]);
}

/// A 48-byte fixed variable `big` whose `begin` makes its data cover the
/// first two record variables' `begin`s is refused, and the message says
/// it runs into the records, which the three record variables say start
/// where they are.
#[test]
fn a_fixed_variable_that_runs_into_the_records_is_at_its_begin_field() {
    let mut data = Vec::new();
    for i in 0..6 + 2 * 3 {
        data.extend_from_slice(&f64::from(i).to_be_bytes());
    }
    let (mut bytes, header, begins) = build(
        &[("t", 0), ("z", 6)],
        &[
            ("big", &[1], 6),
            ("a", &[0], 6),
            ("b", &[0], 6),
            ("c", &[0], 6),
        ],
        &data,
    );
    for (&at, offset) in begins.iter().zip([0, 48, 56, 64]) {
        set(&mut bytes, at, header + offset);
    }
    let reader = NetcdfReader::from_bytes(bytes.clone()).expect("opens");
    assert_eq!(values(&reader, 0), [0.0, 1.0, 2.0, 3.0, 4.0, 5.0]);

    set(&mut bytes, begins[0], header + 16);
    let reader = NetcdfReader::from_bytes(bytes).expect("opens");
    let err = reader
        .decode_variable_raw(0)
        .expect_err("big runs into the records");
    assert_eq!(place(&err), (Some("big"), Some(begins[0])), "{err}");
    assert!(
        err.to_string().contains(&format!(
            "its 48 bytes of data at offset {} (its begin) run past offset {}, where the \
             records start",
            header + 16,
            header + 48
        )),
        "{err}"
    );
    assert_eq!(values(&reader, 1), [6.0, 9.0]);
    assert_eq!(values(&reader, 2), [7.0, 10.0]);
    assert_eq!(values(&reader, 3), [8.0, 11.0]);
}

/// A scalar fixed `s` at the header's end, then `big`, then the records.
/// With `big`'s `begin` past the end of the file, the fixed data in place
/// ends after `s`. A record variable `a` whose `begin` is `big`'s old place
/// would put `b` and `c` outside their record, so `a` is the one out of
/// place, and as its `begin` is past the fixed data, the message says it
/// starts before the records.
#[test]
fn a_record_variable_before_the_records_is_at_its_begin_field() {
    let mut data = Vec::new();
    for i in 0..1 + 6 + 2 * 3 {
        data.extend_from_slice(&f64::from(i).to_be_bytes());
    }
    let (mut bytes, header, begins) = build(
        &[("t", 0), ("z", 6)],
        &[
            ("s", &[], 6),
            ("big", &[1], 6),
            ("a", &[0], 6),
            ("b", &[0], 6),
            ("c", &[0], 6),
        ],
        &data,
    );
    for (&at, offset) in begins.iter().zip([0, 8, 56, 64, 72]) {
        set(&mut bytes, at, header + offset);
    }
    let reader = NetcdfReader::from_bytes(bytes.clone()).expect("opens");
    assert_eq!(values(&reader, 2), [7.0, 10.0]);

    set(&mut bytes, begins[1], header + 1000);
    set(&mut bytes, begins[2], header + 8);
    let reader = NetcdfReader::from_bytes(bytes).expect("opens");
    let err = reader
        .decode_variable_raw(2)
        .expect_err("a is before the records");
    assert_eq!(place(&err), (Some("a"), Some(begins[2])), "{err}");
    assert!(
        err.to_string().contains(&format!(
            "its records at offset {} (its begin) would start before the records, which \
             start at offset {}",
            header + 8,
            header + 64
        )),
        "{err}"
    );
    assert_eq!(values(&reader, 0), [0.0]);
    assert_eq!(values(&reader, 3), [8.0, 11.0]);
    assert_eq!(values(&reader, 4), [9.0, 12.0]);
}
