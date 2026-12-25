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
            "its 16 bytes of data at offset {} (its begin) run past offset {}, where the \
             records start",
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
