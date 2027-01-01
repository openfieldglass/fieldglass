//! A `_FillValue`, `missing_value`, `valid_min`, `valid_max` or
//! `valid_range` a netCDF file states as text on a numeric variable is read
//! as the numbers it holds, when it holds as many as the attribute takes
//! and nothing else, and is not used otherwise; either way it is one
//! `cf.attribute.value-of-type` finding, a repair when the rule uses a
//! number of it (#2719). Before, the text was passed over without a word.
//! The raw read masks a text sentinel as the physical read does.
//!
//! netCDF4-python 1.7.4 uses none of these ("cannot be safely cast"), and
//! xarray 2026.7.0 applies no valid range and masks no text sentinel. The
//! conventions give each attribute the type of its variable, and a text
//! that holds numbers alone says which, so Fieldglass reads it and says so.
//!
//! The file is a minimal CDF-1 dataset built here and read through the real
//! reader: on `x` (5), the `short`s `a` to `d` of -50, 0, 5000, 10000 and
//! 15000, `e` and `g` of the same but -32767, netCDF's default `short`
//! fill, for -50, the `byte` `f` of 0, 1, -1, -128, 2, and `h` as `a`.

use fieldglass_core::ReaderAction;
use fieldglass_core::array::ArraySource;
use fieldglass_netcdf::{NetcdfArrays, NetcdfReader};

const NC_BYTE: u32 = 1;
const NC_CHAR: u32 = 2;
const NC_SHORT: u32 = 3;
const NC_DIMENSION: u32 = 0x0A;
const NC_VARIABLE: u32 = 0x0B;
const NC_ATTRIBUTE: u32 = 0x0C;

fn u32_be(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn pad(out: &mut Vec<u8>) {
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

fn name(out: &mut Vec<u8>, s: &str) {
    u32_be(out, u32::try_from(s.len()).unwrap());
    out.extend_from_slice(s.as_bytes());
    pad(out);
}

/// Text attributes, each `NC_CHAR`.
fn attributes(out: &mut Vec<u8>, list: &[(&str, &str)]) {
    u32_be(out, NC_ATTRIBUTE);
    u32_be(out, u32::try_from(list.len()).unwrap());
    for (n, text) in list {
        name(out, n);
        u32_be(out, NC_CHAR);
        u32_be(out, u32::try_from(text.len()).unwrap());
        out.extend_from_slice(text.as_bytes());
        pad(out);
    }
}

/// One variable: its name, type, text attributes and stored bytes.
type Var<'a> = (&'a str, u32, &'a [(&'a str, &'a str)], Vec<u8>);

fn shorts(values: &[i16]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}

fn dataset() -> Vec<u8> {
    let stored = shorts(&[-50, 0, 5000, 10000, 15000]);
    let d = stored.clone();
    let vars: [Var<'_>; 8] = [
        (
            "a",
            NC_SHORT,
            &[("valid_range", "[    0 10000]")],
            stored.clone(),
        ),
        ("b", NC_SHORT, &[("missing_value", "5000")], stored.clone()),
        ("c", NC_SHORT, &[("valid_min", "zero")], stored.clone()),
        ("d", NC_SHORT, &[("valid_max", "40000")], d),
        (
            "e",
            NC_SHORT,
            &[("_FillValue", "5000")],
            shorts(&[-32767, 0, 5000, 10000, 15000]),
        ),
        (
            "f",
            NC_BYTE,
            &[("valid_range", "0 255")],
            vec![0, 1, 0xFF, 0x80, 2],
        ),
        (
            "g",
            NC_SHORT,
            &[("_FillValue", "40000")],
            shorts(&[-32767, 0, 5000, 10000, 15000]),
        ),
        ("h", NC_SHORT, &[("_FillValue", "5e3")], stored.clone()),
    ];
    // Each variable's data is padded to four bytes.
    let size = |bytes: &[u8]| u32::try_from(bytes.len().next_multiple_of(4)).unwrap();
    let header = |begins: &[u32]| {
        let mut out = b"CDF\x01".to_vec();
        u32_be(&mut out, 0); // numrecs
        u32_be(&mut out, NC_DIMENSION);
        u32_be(&mut out, 1);
        name(&mut out, "x");
        u32_be(&mut out, 5);
        u32_be(&mut out, 0); // no global attributes
        u32_be(&mut out, 0);
        u32_be(&mut out, NC_VARIABLE);
        u32_be(&mut out, u32::try_from(vars.len()).unwrap());
        for ((n, nc_type, attrs, bytes), begin) in vars.iter().zip(begins) {
            name(&mut out, n);
            u32_be(&mut out, 1);
            u32_be(&mut out, 0);
            attributes(&mut out, attrs);
            u32_be(&mut out, *nc_type);
            u32_be(&mut out, size(bytes));
            u32_be(&mut out, *begin);
        }
        out
    };
    let mut begin = u32::try_from(header(&[0; 8]).len()).unwrap();
    let mut begins = [0; 8];
    for (slot, (_, _, _, bytes)) in begins.iter_mut().zip(&vars) {
        *slot = begin;
        begin += size(bytes);
    }
    let mut out = header(&begins);
    for (_, _, _, bytes) in &vars {
        out.extend_from_slice(bytes);
        pad(&mut out);
    }
    out
}

fn arrays() -> NetcdfArrays {
    NetcdfArrays::open(NetcdfReader::from_bytes(dataset()).expect("the file opens"))
        .expect("a view")
}

#[test]
fn a_text_cf_attribute_is_read_as_its_numbers_or_not_used_and_said() {
    let arrays = arrays();
    let physical = |name: &str| {
        arrays
            .read_region_physical(name, std::slice::from_ref(&(0..5)))
            .expect("reads")
    };
    // The range's two numbers bound the values.
    assert_eq!(
        physical("a"),
        [None, Some(0.0), Some(5000.0), Some(10000.0), None]
    );
    // The text sentinel masks its number.
    assert_eq!(
        physical("b"),
        [Some(-50.0), Some(0.0), None, Some(10000.0), Some(15000.0)]
    );
    // A text of no number bounds nothing.
    assert_eq!(
        physical("c"),
        [
            Some(-50.0),
            Some(0.0),
            Some(5000.0),
            Some(10000.0),
            Some(15000.0)
        ]
    );
    // Its number is no `short`, so it bounds nothing either.
    assert_eq!(physical("d"), physical("c"));
    // The text `_FillValue` is the fill, in place of the default.
    assert_eq!(
        physical("e"),
        [
            Some(-32767.0),
            Some(0.0),
            None,
            Some(10000.0),
            Some(15000.0)
        ]
    );
    // 255 is no `byte`, so the range is not used and the bytes stay signed.
    assert_eq!(
        physical("f"),
        [Some(0.0), Some(1.0), Some(-1.0), Some(-128.0), Some(2.0)]
    );
    // 40000 is no `short`, so the default fill is masked in its place.
    assert_eq!(
        physical("g"),
        [None, Some(0.0), Some(5000.0), Some(10000.0), Some(15000.0)]
    );
    // The raw read masks each text sentinel as the physical read does.
    // A fill written as a float is the whole number it reads as, a
    // `short`, so it is the fill in place of the default.
    assert_eq!(physical("h"), physical("b"));
    for name in ["b", "e", "g", "h"] {
        let raw = arrays
            .read_region(name, std::slice::from_ref(&(0..5)))
            .expect("reads");
        assert_eq!(raw, physical(name), "{name}: raw and physical");
    }

    let found: Vec<_> = arrays
        .findings()
        .into_iter()
        .map(|f| {
            assert_eq!(f.rule().id(), "cf.attribute.value-of-type");
            (
                f.location().variable.clone().unwrap_or_default(),
                f.action(),
                f.object().unwrap_or_default().to_string(),
                f.found().unwrap_or_default().to_string(),
                f.used().map(str::to_string),
                f.message().to_string(),
            )
        })
        .collect();
    let text = |var: &str, attribute: &str, text: &str, ty: &str, read: Result<&str, &str>| {
        let what = match read {
            Ok(numbers) => format!("; it is read as the numbers it holds, {numbers}"),
            Err(why) => format!(", and {why}, so it is not used"),
        };
        (
            var.to_string(),
            if read.is_ok() {
                ReaderAction::Repaired
            } else {
                ReaderAction::Ignored
            },
            format!("attribute \"{attribute}\""),
            text.to_string(),
            read.ok().map(str::to_string),
            format!(
                "{attribute} is stated as the text \"{text}\" on the {ty} \"{var}\", not as \
                 numbers of its type{what}"
            ),
        )
    };
    let mut fill = text(
        "g",
        "_FillValue",
        "40000",
        "short",
        Err("holds 40000, where 40000 is no value of its type"),
    );
    fill.4 = Some("-32767".to_string());
    fill.5
        .push_str("; its default fill -32767 is masked in its place");
    assert_eq!(
        found,
        [
            text("a", "valid_range", "[    0 10000]", "short", Ok("0, 10000")),
            text("b", "missing_value", "5000", "short", Ok("5000")),
            text(
                "c",
                "valid_min",
                "zero",
                "short",
                Err("holds no numbers alone")
            ),
            text(
                "d",
                "valid_max",
                "40000",
                "short",
                Err("holds 40000, where 40000 is no value of its type")
            ),
            text("e", "_FillValue", "5000", "short", Ok("5000")),
            text(
                "f",
                "valid_range",
                "0 255",
                "byte",
                Err("holds 0, 255, where 255 is no value of its type")
            ),
            fill,
            text("h", "_FillValue", "5e3", "short", Ok("5000")),
        ]
    );
}

/// 2^53 and 2^53 + 1, which read as the same `f64`.
const WIDE: i64 = 1 << 53;

/// A finding as these tests compare it: its action, `used` and message.
type Found = (ReaderAction, Option<String>, String);

/// The variable `name` of `file`, read raw and physical, and its findings.
fn read_wide(file: &[u8], name: &str) -> (Vec<Option<f64>>, Vec<Option<f64>>, Vec<Found>) {
    let arrays =
        NetcdfArrays::open(NetcdfReader::from_bytes(file.to_vec()).expect("the file opens"))
            .expect("a view");
    let all = std::slice::from_ref(&(0..4));
    let raw = arrays.read_region(name, all).expect("reads");
    let physical = arrays.read_region_physical(name, all).expect("reads");
    let found = arrays
        .findings()
        .into_iter()
        .filter(|f| f.location().variable.as_deref() == Some(name))
        .map(|f| {
            assert_eq!(f.rule().id(), "cf.attribute.value-of-type");
            (
                f.action(),
                f.used().map(str::to_string),
                f.message().to_string(),
            )
        })
        .collect();
    (raw, physical, found)
}

/// The finding for a `missing_value` stated as `text` on the `ty` `name`,
/// read as `read`.
fn repaired(name: &str, ty: &str, text: &str) -> Found {
    (
        ReaderAction::Repaired,
        Some(text.to_string()),
        format!(
            "missing_value is stated as the text \"{text}\" on the {ty} \"{name}\", not as \
             numbers of its type; it is read as the numbers it holds, {text}"
        ),
    )
}

#[test]
fn a_64_bit_text_sentinel_masks_itself_and_not_its_neighbor() {
    // `text_sentinel_cdf5.nc` states the `missing_value` of its `int64` `t`
    // as the `NC_CHAR` text "9007199254740993", 2^53 + 1; so does the
    // NetCDF-4 `c`, which HDF5 holds as a fixed-length string, and `t`
    // there holds it as an `NC_STRING`. Each is 2^53, 2^53 + 1, 1, 2.
    let cdf5 = include_bytes!("fixtures/text_sentinel_cdf5.nc").as_slice();
    let netcdf4 = include_bytes!("fixtures/text_sentinel_netcdf4.nc").as_slice();
    #[expect(clippy::cast_precision_loss, reason = "2^53 is an `f64` exactly")]
    let expected = vec![Some(WIDE as f64), None, Some(1.0), Some(2.0)];
    for (file, label, name) in [
        (cdf5, "CDF-5", "t"),
        (netcdf4, "NetCDF-4", "c"),
        (netcdf4, "NetCDF-4", "t"),
    ] {
        let (raw, physical, found) = read_wide(file, name);
        assert_eq!(raw, expected, "{label} {name}: raw");
        assert_eq!(physical, expected, "{label} {name}: physical");
        assert_eq!(
            found,
            [repaired(name, "int64", &(WIDE + 1).to_string())],
            "{label} {name}"
        );
    }
}

#[test]
fn an_nc_string_sentinel_masks_as_its_finding_says() {
    // The `short` `u` of -50, 0, 5000 and 10000 states its `missing_value`
    // as the `NC_STRING` "5000", a variable-length string, which the value
    // decode reads beside the numbers.
    let file = include_bytes!("fixtures/text_sentinel_netcdf4.nc");
    let (raw, physical, found) = read_wide(file, "u");
    let expected = vec![Some(-50.0), Some(0.0), None, Some(10000.0)];
    assert_eq!(raw, expected, "raw");
    assert_eq!(physical, expected, "physical");
    assert_eq!(found, [repaired("u", "short", "5000")]);
}

#[test]
fn a_64_bit_text_sentinel_past_its_type_masks_nothing_and_says_so() {
    // `p` is an `int64` of 2^63 - 1, 1, 2, 3 with `missing_value` the text
    // "9223372036854775808", 2^63, and `q` a `uint64` of 2^64 - 1, 1, 2, 3
    // with "18446744073709551616", 2^64: each one past its type, and the
    // `f64` its largest value widens to. On CDF-5 the text is `NC_CHAR`;
    // in the NetCDF-4 file `p` and `q` hold it as `NC_STRING`, and `pc`
    // and `qc` as a fixed-length string. netCDF4-python raises
    // `OverflowError` reading any of them.
    let cdf5 = include_bytes!("fixtures/text_sentinel_cdf5.nc").as_slice();
    let netcdf4 = include_bytes!("fixtures/text_sentinel_netcdf4.nc").as_slice();
    #[expect(clippy::cast_precision_loss, reason = "as the reader widens them")]
    let cases = [
        ("p", "int64", i64::MAX as f64, (1_i128 << 63).to_string()),
        ("q", "uint64", u64::MAX as f64, (1_i128 << 64).to_string()),
    ];
    for (name, ty, largest, text) in &cases {
        for (file, label, var) in [
            (cdf5, "CDF-5", name.to_string()),
            (netcdf4, "NetCDF-4 NC_STRING", name.to_string()),
            (netcdf4, "NetCDF-4 NC_CHAR", format!("{name}c")),
        ] {
            let (raw, physical, found) = read_wide(file, &var);
            let expected = vec![Some(*largest), Some(1.0), Some(2.0), Some(3.0)];
            assert_eq!(raw, expected, "{label} {var}: raw");
            assert_eq!(physical, expected, "{label} {var}: physical");
            assert_eq!(
                found,
                [(
                    ReaderAction::Ignored,
                    None,
                    format!(
                        "missing_value is stated as the text \"{text}\" on the {ty} \"{var}\", \
                         not as numbers of its type, and holds {text}, where {text} is no value \
                         of its type, so it is not used"
                    )
                )],
                "{label} {var}"
            );
        }
    }
}

/// A finding as the byte tests compare it: its rule id, action and message.
type ByteFound = (String, ReaderAction, String);

/// The variable `name` of `file`, read raw and physical over its 4 cells,
/// and its findings.
fn read_byte(file: &[u8], name: &str) -> (Vec<Option<f64>>, Vec<Option<f64>>, Vec<ByteFound>) {
    let arrays =
        NetcdfArrays::open(NetcdfReader::from_bytes(file.to_vec()).expect("the file opens"))
            .expect("a view");
    let all = std::slice::from_ref(&(0..4));
    let raw = arrays.read_region(name, all).expect("reads");
    let physical = arrays.read_region_physical(name, all).expect("reads");
    let found = arrays
        .findings()
        .into_iter()
        .filter(|f| f.location().variable.as_deref() == Some(name))
        .map(|f| {
            (
                f.rule().id().to_string(),
                f.action(),
                f.message().to_string(),
            )
        })
        .collect();
    (raw, physical, found)
}

#[test]
fn a_byte_range_stated_as_text_reads_the_bytes_as_signed_and_says_so() {
    // Each file holds `byte`s of the stored bits 0, 100, -128 and -1
    // (#2784). `n` states `valid_range` as the `short`s 0 and 255 and
    // `missing_value` as the `short` 255: the NUG lets a byte's bounds be
    // "of a signed integral type to specify the intended range", so its
    // bytes read as unsigned, 0, 100, 128 and 255, and 255 is masked. `t`
    // states the same as the text "0 255" and "255". A text is of no
    // integral type, and its numbers are read as the variable's type
    // (#2719), where 255 is no `byte`: both are ignored, each with a
    // finding, and nothing is masked. netCDF-C refuses to read either text
    // as numbers, and netCDF4-python 1.7.4 uses neither range and raises
    // `OverflowError` on the text "255".
    let classic = include_bytes!("fixtures/text_byte_range_classic.nc").as_slice();
    let netcdf4 = include_bytes!("fixtures/text_byte_range_netcdf4.nc").as_slice();
    let ignored = |attribute: &str, text: &str| {
        (
            "cf.attribute.value-of-type".to_string(),
            ReaderAction::Ignored,
            format!(
                "{attribute} is stated as the text \"{text}\" on the byte \"t\", not as numbers \
                 of its type, and holds {}, where 255 is no value of its type, so it is not used",
                text.replace(' ', ", ")
            ),
        )
    };
    for (file, label) in [(classic, "classic"), (netcdf4, "NetCDF-4")] {
        let (raw, physical, found) = read_byte(file, "t");
        let signed = vec![Some(0.0), Some(100.0), Some(-128.0), Some(-1.0)];
        assert_eq!(raw, signed, "{label} t: raw");
        assert_eq!(physical, signed, "{label} t: physical");
        assert_eq!(
            found,
            [
                ignored("missing_value", "255"),
                ignored("valid_range", "0 255")
            ],
            "{label} t"
        );

        let (raw, physical, found) = read_byte(file, "n");
        assert_eq!(
            raw,
            [Some(0.0), Some(100.0), Some(-128.0), None],
            "{label} n: raw"
        );
        assert_eq!(
            physical,
            [Some(0.0), Some(100.0), Some(128.0), None],
            "{label} n: physical"
        );
        assert_eq!(
            found
                .iter()
                .map(|(rule, action, _)| (rule.as_str(), *action))
                .collect::<Vec<_>>(),
            [("netcdf.attribute.unsigned-sentinel", ReaderAction::Repaired)],
            "{label} n"
        );
    }
}

#[test]
fn a_byte_made_unsigned_by_numeric_bounds_reads_its_text_range_as_unsigned() {
    // The same files' `m` states `valid_range` as the text "0 255" beside
    // `valid_min` and `valid_max` as the `short`s 0 and 255. The numeric
    // bounds make the byte unsigned (#2570), so the text range is read as
    // unsigned bytes, 0 to 255, and used: a repair (#2784). `h` states
    // `valid_min` as the text "0" beside `valid_max` as the `short` 255.
    // Only a bound stated as numbers can make a byte unsigned, and one of
    // the two is text, so `h` stays signed: its `valid_min` of 0 is read
    // and used, masking the two negative bytes, and its 255 is no byte.
    let classic = include_bytes!("fixtures/text_byte_range_classic.nc").as_slice();
    let netcdf4 = include_bytes!("fixtures/text_byte_range_netcdf4.nc").as_slice();
    let rules = |found: &[ByteFound]| -> Vec<(String, ReaderAction)> {
        found
            .iter()
            .map(|(rule, action, _)| (rule.clone(), *action))
            .collect()
    };
    let value_of_type = |action| ("cf.attribute.value-of-type".to_string(), action);
    for (file, label) in [(classic, "classic"), (netcdf4, "NetCDF-4")] {
        let (raw, physical, found) = read_byte(file, "m");
        assert_eq!(
            raw,
            [Some(0.0), Some(100.0), Some(-128.0), Some(-1.0)],
            "{label} m: raw"
        );
        assert_eq!(
            physical,
            [Some(0.0), Some(100.0), Some(128.0), Some(255.0)],
            "{label} m: physical"
        );
        assert_eq!(
            rules(&found),
            [value_of_type(ReaderAction::Repaired)],
            "{label} m: {found:?}"
        );
        assert!(
            found[0].2.starts_with("valid_range "),
            "{label} m: {found:?}"
        );

        let (raw, physical, found) = read_byte(file, "h");
        assert_eq!(
            raw,
            [Some(0.0), Some(100.0), Some(-128.0), Some(-1.0)],
            "{label} h: raw"
        );
        assert_eq!(
            physical,
            [Some(0.0), Some(100.0), None, None],
            "{label} h: physical"
        );
        assert_eq!(
            rules(&found),
            [
                value_of_type(ReaderAction::Repaired),
                value_of_type(ReaderAction::Ignored)
            ],
            "{label} h: {found:?}"
        );
        assert!(found[0].2.starts_with("valid_min "), "{label} h: {found:?}");
        assert!(found[1].2.contains("valid_max"), "{label} h: {found:?}");
    }
}
