//! In a classic NetCDF file every record comes after all the fixed
//! variables' data (#2453). A record variable whose `begin` lies before the
//! end of the fixed data, and a fixed variable whose data runs into the
//! records, are refused when they are read, at their `begin` field, as a
//! `begin` inside the header is (#2447). One such `begin` does not move
//! where the records are taken to start, so the other record variables are
//! not blamed for it. Driven through `Session::open` and a decode, over CDF-1
//! and CDF-2 files built here.

#![cfg(feature = "netcdf")]

use fieldglass::{DecodeOptions, Selection, Session, Values};

/// STREAMING: `numrecs` with every bit set, a count the file's size gives.
const STREAMING: u32 = 0xFFFF_FFFF;

/// A classic file built field by field, and where its `begin` fields are.
struct File {
    bytes: Vec<u8>,
    /// CDF-2 writes each `begin` in 8 bytes.
    wide: bool,
    /// The offset the header ends at, where the data starts.
    header: u64,
    /// The variables, fixed then record, in header order.
    names: Vec<&'static str>,
    /// How many of `names` are fixed.
    fixed: usize,
    /// Where each variable's `begin` field starts.
    begin_at: Vec<u64>,
}

impl File {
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

    /// Point `name`'s `begin` at `begin`.
    fn set_begin(&mut self, name: &str, begin: u64) {
        let i = self.index(name);
        let at = usize::try_from(self.begin_at[i]).expect("small");
        if self.wide {
            self.bytes[at..at + 8].copy_from_slice(&begin.to_be_bytes());
        } else {
            let begin = u32::try_from(begin).expect("CDF-1 offset");
            self.bytes[at..at + 4].copy_from_slice(&begin.to_be_bytes());
        }
    }

    fn index(&self, name: &str) -> usize {
        self.names
            .iter()
            .position(|&n| n == name)
            .unwrap_or_else(|| panic!("{name} is built"))
    }

    /// Where `name`'s data starts in the file as built: the fixed planes
    /// one after another from the header's end, then the records, each
    /// record variable's 16-byte plane in turn.
    fn begin(&self, name: &str) -> u64 {
        let i = self.index(name) as u64;
        self.header + 16 * i
    }

    /// The values `name`'s plane holds at record `t` in the file as built:
    /// value `i` is the `i`th float after the header.
    fn expected(&self, name: &str, t: Option<u32>) -> Vec<f64> {
        let i = u32::try_from(self.index(name)).expect("few");
        let records = u32::try_from(self.names.len() - self.fixed).expect("few");
        let first = 4 * i + t.map_or(0, |t| 4 * records * t);
        (first..first + 4).map(f64::from).collect()
    }
}

/// A classic file of `version` 1 or 2 with dimensions `t` (unlimited), `y`
/// of 2 and `x` of 2, the fixed floats `fixed`, each `(y, x)`, and the
/// record floats `records`, each `(t, y, x)`, holding 2 records, with
/// `numrecs` written as `numrecs`. Every plane is 16 bytes, and the data is
/// laid out as [`File::begin`] says.
fn file(version: u8, numrecs: u32, fixed: &[&'static str], records: &[&'static str]) -> File {
    let mut f = File {
        bytes: vec![b'C', b'D', b'F', version],
        wide: version == 2,
        header: 0,
        names: fixed.iter().chain(records).copied().collect(),
        fixed: fixed.len(),
        begin_at: Vec::new(),
    };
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
    f.u32(u32::try_from(f.names.len()).expect("few"));
    for i in 0..f.names.len() {
        let dims: &[u32] = if i < f.fixed { &[1, 2] } else { &[0, 1, 2] };
        f.name(f.names[i]);
        f.u32(u32::try_from(dims.len()).expect("few"));
        for &d in dims {
            f.u32(d);
        }
        f.u32(0); // attributes ABSENT
        f.u32(0);
        f.u32(5); // NC_FLOAT
        f.u32(16); // vsize
        let at = f.u32(0);
        if f.wide {
            f.u32(0);
        }
        f.begin_at.push(at);
    }
    f.header = f.bytes.len() as u64;
    for name in f.names.clone() {
        f.set_begin(name, f.begin(name));
    }
    let floats = 4 * (f.fixed + 2 * records.len());
    for i in 0..floats {
        #[allow(clippy::cast_precision_loss)]
        f.bytes.extend_from_slice(&(i as f32).to_be_bytes());
    }
    f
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

/// Every variable of `f` but those in `skip` reads what [`file`] wrote, at
/// both records.
fn the_others_read(session: &Session, f: &File, skip: &[&str], why: &str) {
    for (i, &name) in f.names.iter().enumerate() {
        if skip.contains(&name) {
            continue;
        }
        let records: &[Option<u32>] = if i < f.fixed {
            &[None]
        } else {
            &[Some(0), Some(1)]
        };
        for &t in records {
            let got = plane(session, name, t)
                .unwrap_or_else(|e| panic!("{why}: {name} at {t:?} reads: {e}"));
            assert_eq!(got, f.expected(name, t), "{why}: {name} at {t:?}");
        }
    }
}

/// Assert that reading `name` at `t` is refused at its `begin` field with
/// `detail`.
fn refused_at_begin(session: &Session, f: &File, name: &str, t: Option<u32>, detail: &str) {
    let err = plane(session, name, t).expect_err("out of place");
    let at = f.begin_at[f.index(name)];
    assert_eq!(place(&err), (Some(name), Some(at)), "{err}");
    assert_eq!(
        err.message(),
        format!("parse error: variable \"{name}\": {detail} (at variable \"{name}\", byte {at})"),
        "{err}"
    );
}

/// The files the cases below damage open and read whole, as CDF-1 and
/// CDF-2, with `numrecs` written and as STREAMING.
#[test]
fn the_whole_files_read() {
    for version in [1, 2] {
        for numrecs in [2, STREAMING] {
            let why = format!("CDF-{version}, numrecs {numrecs:#x}");
            let f = file(version, numrecs, &["v"], &["r_lo", "r_hi", "r_s"]);
            let session = Session::open(f.bytes.clone()).expect("opens");
            the_others_read(&session, &f, &[], &why);
            let f = file(version, numrecs, &["v", "w"], &["a", "b"]);
            let session = Session::open(f.bytes.clone()).expect("opens");
            the_others_read(&session, &f, &[], &why);
        }
    }
}

/// The issue's case: `r_s`'s `begin` is the header's end, where `v`'s data
/// is. It is refused at its `begin` field rather than reading `v`'s bytes,
/// and the other record variables read where they are. With `numrecs` 3 of
/// the 2 records held, a third record of `r_lo` or `r_hi` is `numrecs`'
/// fault (byte 4), not their `begin`'s, which the records starting at `r_s`
/// blamed.
#[test]
fn a_record_variable_in_the_fixed_data_is_at_its_begin_field() {
    for version in [1, 2] {
        for numrecs in [2, STREAMING, 3] {
            let why = format!("CDF-{version}, numrecs {numrecs:#x}");
            let mut f = file(version, numrecs, &["v"], &["r_lo", "r_hi", "r_s"]);
            f.set_begin("r_s", f.header);
            let session = Session::open(f.bytes.clone()).expect("opens");
            let detail = format!(
                "its records at offset {} (its begin) would start before the end of the fixed \
                 variables' data, at offset {}",
                f.header,
                f.header + 16
            );
            refused_at_begin(&session, &f, "r_s", Some(0), &detail);
            if numrecs == 3 {
                for name in ["r_lo", "r_hi"] {
                    let got = plane(&session, name, Some(1)).expect("a held record reads");
                    assert_eq!(got, f.expected(name, Some(1)), "{why}: {name}");
                    let err = plane(&session, name, Some(2)).expect_err("record 2 is not held");
                    assert_eq!(place(&err), (Some(name), Some(4)), "{why}: {err}");
                }
            } else {
                the_others_read(&session, &f, &["r_s"], &why);
            }
        }
    }
}

/// The two-variable probe from the issue's comment: record variables `a`
/// and `b` after fixed `v`, `w` and `u`, `a`'s `begin` past the header but
/// inside `v`'s data, and `numrecs` 3 of the 2 records held. `a` is refused
/// at its `begin`, and `b`'s `begin` is not blamed: its first two records
/// read, and the third is `numrecs`' fault.
///
/// As STREAMING, with `b`'s `begin` inside `v`'s data instead, the count is
/// the 2 records the file holds from `a`'s `begin`, not the 3 that would
/// fit from `b`'s.
#[test]
fn a_correct_record_variable_is_not_blamed() {
    for version in [1, 2] {
        let why = format!("CDF-{version}");
        let mut f = file(version, 3, &["v", "w", "u"], &["a", "b"]);
        f.set_begin("a", f.header + 8);
        let session = Session::open(f.bytes.clone()).expect("opens");
        let detail = format!(
            "its records at offset {} (its begin) would start before the end of the fixed \
             variables' data, at offset {}",
            f.header + 8,
            f.header + 48
        );
        refused_at_begin(&session, &f, "a", Some(0), &detail);
        for t in [0, 1] {
            let got = plane(&session, "b", Some(t)).expect("a held record reads");
            assert_eq!(got, f.expected("b", Some(t)), "{why}: b at {t}");
        }
        let err = plane(&session, "b", Some(2)).expect_err("record 2 is not held");
        assert_eq!(place(&err), (Some("b"), Some(4)), "{why}: {err}");
        assert!(
            err.message().contains("numrecs says 3 records, and the "),
            "{why}: {err}"
        );

        let mut f = file(version, STREAMING, &["v", "w", "u"], &["a", "b"]);
        f.set_begin("b", f.header + 8);
        let session = Session::open(f.bytes.clone()).expect("opens");
        let t = session
            .dimensions()
            .into_iter()
            .find(|d| d.name == "t")
            .expect("t is listed");
        assert_eq!(t.length, 2, "{why}: STREAMING counts from a");
        refused_at_begin(&session, &f, "b", Some(0), &detail);
        the_others_read(&session, &f, &["b"], &why);
    }
}

/// A fixed variable whose `begin` puts its data among the records is the
/// one refused, at its `begin` field, rather than the record variables it
/// overlaps, which read.
#[test]
fn a_fixed_variable_among_the_records_is_at_its_begin_field() {
    for version in [1, 2] {
        let why = format!("CDF-{version}");
        let mut f = file(version, 2, &["v", "w"], &["a", "b"]);
        let records = f.begin("a");
        f.set_begin("w", records + 16);
        let session = Session::open(f.bytes.clone()).expect("opens");
        let detail = format!(
            "its data at offset {} (its begin) lies among the records, which start at offset \
             {records}",
            records + 16
        );
        refused_at_begin(&session, &f, "w", None, &detail);
        the_others_read(&session, &f, &["w"], &why);

        // Its data may end exactly at the end of the file, and it is still
        // in the file.
        let mut f = file(version, 2, &["v", "w"], &["a", "b"]);
        let size = f.bytes.len() as u64;
        f.set_begin("w", size - 16);
        let session = Session::open(f.bytes.clone()).expect("opens");
        let detail = format!(
            "its data at offset {} (its begin) lies among the records, which start at offset \
             {records}",
            size - 16
        );
        refused_at_begin(&session, &f, "w", None, &detail);
        the_others_read(&session, &f, &["w"], &why);
    }
}

/// The review's probe: two record variables, `a` and `b`, with wrong
/// `begin`s inside the fixed `v`'s data, and `c` where it should be. Taking
/// the records to start at `a` would leave `c`'s slab outside its record,
/// so `a` and `b` are the ones out of place, not `v`: `v` and `c` read.
#[test]
fn record_variables_in_the_fixed_data_do_not_outvote_it() {
    for version in [1, 2] {
        let why = format!("CDF-{version}");
        let mut f = file(version, 2, &["v"], &["a", "b", "c"]);
        f.set_begin("a", f.header);
        f.set_begin("b", f.header + 8);
        let session = Session::open(f.bytes.clone()).expect("opens");
        for (name, begin) in [("a", f.header), ("b", f.header + 8)] {
            let detail = format!(
                "its records at offset {begin} (its begin) would start before the end of the \
                 fixed variables' data, at offset {}",
                f.header + 16
            );
            refused_at_begin(&session, &f, name, Some(0), &detail);
        }
        the_others_read(&session, &f, &["a", "b"], &why);
    }
}

/// A record variable whose `begin` is past its record, and inside the file,
/// is refused at its `begin`, rather than reading the next record's bytes.
#[test]
fn a_record_variable_past_its_record_is_at_its_begin_field() {
    for version in [1, 2] {
        let why = format!("CDF-{version}");
        let mut f = file(version, 2, &["v"], &["a", "b"]);
        let records = f.begin("a");
        f.set_begin("b", records + 32);
        let session = Session::open(f.bytes.clone()).expect("opens");
        let detail = format!(
            "its 16 bytes per record at offset {} (its begin) run past the end of the 32-byte \
             record that starts at offset {records}",
            records + 32
        );
        refused_at_begin(&session, &f, "b", Some(0), &detail);
        the_others_read(&session, &f, &["b"], &why);
    }
}

/// With one fixed and one record variable at the same `begin`, either could
/// be the wrong one. The format puts the fixed data first, so the record
/// variable is refused and the fixed one reads.
#[test]
fn a_fixed_and_a_record_variable_at_one_begin_refuse_the_record_variable() {
    for version in [1, 2] {
        let why = format!("CDF-{version}");
        let mut f = file(version, 2, &["v"], &["r"]);
        f.set_begin("r", f.header);
        let session = Session::open(f.bytes.clone()).expect("opens");
        let detail = format!(
            "its records at offset {} (its begin) would start before the end of the fixed \
             variables' data, at offset {}",
            f.header,
            f.header + 16
        );
        refused_at_begin(&session, &f, "r", Some(1), &detail);
        the_others_read(&session, &f, &["r"], &why);
    }
}

/// A fixed variable whose data runs past the end of the file says nothing
/// about where the records start: it is refused for that, and the record
/// variables, all below its `begin`, read, as written and as STREAMING,
/// whose count is still the 2 records held.
#[test]
fn a_fixed_variable_past_the_end_does_not_move_the_records() {
    for version in [1, 2] {
        let why = format!("CDF-{version}");
        for numrecs in [2, STREAMING] {
            let why = format!("{why}, numrecs {numrecs:#x}");
            let mut f = file(version, numrecs, &["v"], &["r"]);
            let size = f.bytes.len() as u64;
            f.set_begin("v", size - 8);
            let session = Session::open(f.bytes.clone()).expect("opens");
            let t = session
                .dimensions()
                .into_iter()
                .find(|d| d.name == "t")
                .expect("t is listed");
            assert_eq!(t.length, 2, "{why}");
            let detail = format!(
                "its 16 bytes of data at offset {} (its begin) run past the end of the \
                 {size}-byte file",
                size - 8
            );
            refused_at_begin(&session, &f, "v", None, &detail);
            the_others_read(&session, &f, &["v"], &why);
        }
    }
}

/// Nor does a fixed variable whose `begin` lies inside the header: it is
/// refused for that (#2447), and the record variable, whose `begin` is
/// below where that `begin` would put the end of its data, reads.
#[test]
fn a_fixed_variable_in_the_header_does_not_move_the_records() {
    for version in [1, 2] {
        let why = format!("CDF-{version}");
        let mut f = file(version, 2, &["v"], &["r"]);
        f.set_begin("v", f.header - 4);
        f.set_begin("r", f.header + 8);
        let session = Session::open(f.bytes.clone()).expect("opens");
        let detail = format!(
            "its data at offset {} (its begin) lies inside the header, which ends at offset {}",
            f.header - 4,
            f.header
        );
        refused_at_begin(&session, &f, "v", None, &detail);
        for t in [0, 1] {
            let got = plane(&session, "r", Some(t)).expect("r reads");
            let first = 2 + 4 * t;
            let want: Vec<f64> = (first..first + 4).map(f64::from).collect();
            assert_eq!(got, want, "{why}: r at {t}");
        }
    }
}
