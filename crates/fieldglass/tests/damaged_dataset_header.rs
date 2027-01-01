//! A NetCDF-4 / HDF5 dataset whose dataspace or datatype message is damaged
//! is left out, as `unreadable_metadata` with the decoder's reason and the
//! dataset's name, and the rest of the file opens (#2331, owner decision of
//! 2026-12-24). An attribute whose datatype, value or message is damaged is
//! left out of its object and named in the object's note.
//!
//! Each file here is `hdf5_no_userblock_earliest.h5` with one byte range
//! rewritten (`patched`). The oracle is libhdf5 2.0.0 through h5py 3.16.0 on
//! the same bytes: it refuses to open the damaged dataset and opens every
//! other one (`c`, `x`, `y`, or `v` when `y` is the damaged one). For a
//! damaged attribute it refuses to iterate the attributes of its object only.
//! Here the object's other attributes are still read, because each attribute
//! message stands alone (HDF5 file format specification 4.0, IV.A.3.m), and
//! the damaged one is named. netCDF-C fails the whole file on all of them
//! ("NetCDF: HDF error"), as Fieldglass did before #2331 for a dataset.

#![cfg(feature = "netcdf")]

use fieldglass::{
    DecodeOptions, LeftOutCause, ReaderAction, Selection, Session, Severity, Values, rules,
};

const EARLIEST: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_no_userblock_earliest.h5");

/// `v`'s dataspace: version 1, rank 2, maximum dimensions given.
const V_DATASPACE: usize = 824;
/// `v`'s datatype message header (in the header's continuation), and its
/// body: version 1, class 1 (floating point), 4 bytes.
const V_DATATYPE_HEADER: usize = 1672;
const V_DATATYPE: usize = 1680;
/// `y`'s datatype: version 1, class 1, 8 bytes. `y` is a dimension scale.
const Y_DATATYPE: usize = 1456;
/// The `units` attribute message on `v` (version 1): its datatype size field,
/// and its datatype, a 1-byte string.
const UNITS_DATATYPE_SIZE: usize = 1020;
const UNITS_DATATYPE: usize = 1032;
/// The `scale` attribute message on `v` (version 1): its message header's
/// size field, its datatype (an 8-byte float), and its 8-byte value.
const SCALE_MESSAGE_SIZE: usize = 946;
const SCALE_DATATYPE: usize = 968;
const SCALE_VALUE: usize = 1000;
/// The count of messages in `v`'s (version-1) object header.
const V_MESSAGE_COUNT: usize = 802;

/// `EARLIEST` with each `(at, old, new)` applied, `old` checked first so a
/// changed fixture fails here rather than patching the wrong bytes.
fn patched(edits: &[(usize, &[u8], &[u8])]) -> Vec<u8> {
    let mut file = EARLIEST.to_vec();
    for &(at, old, new) in edits {
        assert_eq!(&file[at..at + old.len()], old, "the bytes at {at}");
        file[at..at + new.len()].copy_from_slice(new);
    }
    file
}

/// The names of the listed variables, sorted.
fn variable_names(session: &Session) -> Vec<String> {
    let mut names: Vec<String> = session.variables().into_iter().map(|v| v.name).collect();
    names.sort();
    names
}

/// The dimensions of `name`, by name and length.
fn dims_of(session: &Session, name: &str) -> Vec<(String, u64)> {
    let v = session
        .variables()
        .into_iter()
        .find(|v| v.name == name)
        .unwrap_or_else(|| panic!("{name} is listed"));
    v.dims.into_iter().map(|d| (d.name, d.length)).collect()
}

fn owned(dims: &[(&str, u64)]) -> Vec<(String, u64)> {
    dims.iter().map(|(n, l)| (n.to_string(), *l)).collect()
}

/// Each kind of damage to `v`'s dataspace or datatype, with the reason the
/// left-out entry gives.
fn damaged_v() -> Vec<(&'static str, Vec<u8>, &'static str)> {
    vec![
        (
            "a dataspace class the format does not define",
            patched(&[(V_DATASPACE, &[1, 2, 1, 0], &[2, 2, 1, 3])]),
            "parse error: HDF5 dataspace class 3 is not one the format defines (0 to 2)",
        ),
        (
            "dataspace version 0",
            patched(&[(V_DATASPACE, &[1], &[0])]),
            "parse error: HDF5 dataspace message version 0 is not a version (the format \
             specification defines 1 to 2)",
        ),
        (
            "a scalar dataspace stating a rank",
            patched(&[(V_DATASPACE, &[1, 2, 1, 0], &[2, 2, 1, 0])]),
            "parse error: HDF5 scalar dataspace states rank 2; a scalar or null dataspace \
             has no dimensions",
        ),
        (
            "a null dataspace stating a rank",
            patched(&[(V_DATASPACE, &[1, 2, 1, 0], &[2, 2, 1, 2])]),
            "parse error: HDF5 null dataspace states rank 2; a scalar or null dataspace \
             has no dimensions",
        ),
        (
            "dimensions past the end of the dataspace message",
            patched(&[(V_DATASPACE, &[1, 2], &[1, 9])]),
            "",
        ),
        (
            "a datatype class the format reserves",
            patched(&[(V_DATATYPE, &[0x11], &[0x1c])]),
            "parse error: HDF5 datatype class 12 is reserved: the format specification \
             (version 4.0) defines classes 0 to 11",
        ),
        (
            "datatype version 0",
            patched(&[(V_DATATYPE, &[0x11], &[0x01])]),
            "parse error: HDF5 datatype message version 0 is not a version (the format \
             specification defines 1 to 5)",
        ),
        (
            // #2399: HDF5 file format specification 4.0, IV.A.3.b.
            "a current extent past its maximum",
            patched(&[(V_DATASPACE + 24, &[4], &[3])]),
            "parse error: HDF5 dataspace dimension 0 is 4, past its maximum of 3",
        ),
        (
            // #2399, and the five after it: IV.A.3.d, the floating-point
            // bit field and properties.
            "a sign bit outside the element",
            patched(&[(V_DATATYPE + 2, &[31], &[32])]),
            "parse error: floating-point datatype: the sign bit at 32 is outside a 32-bit \
             element",
        ),
        (
            "a mantissa normalization the format reserves",
            patched(&[(V_DATATYPE + 1, &[0x20], &[0x30])]),
            "parse error: floating-point datatype: mantissa normalization 3 is reserved",
        ),
        (
            "byte-order bits the format reserves, in a version-3 message",
            patched(&[(V_DATATYPE, &[0x11, 0x20], &[0x31, 0x60])]),
            "parse error: floating-point datatype: byte-order bit 6 is set without bit 0, a \
             combination the format reserves",
        ),
        (
            "an exponent of no bits",
            patched(&[(V_DATATYPE + 13, &[8], &[0])]),
            "parse error: floating-point datatype: the exponent has no bits",
        ),
        (
            "a mantissa running off the element",
            patched(&[(V_DATATYPE + 14, &[0], &[10])]),
            "parse error: floating-point datatype: a mantissa of 23 bits at bit 10 does not \
             fit a 32-bit element",
        ),
        (
            "an exponent over the mantissa",
            patched(&[(V_DATATYPE + 12, &[23], &[22])]),
            "parse error: floating-point datatype: the exponent (bits 22 to 29) and the \
             mantissa (bits 0 to 22) overlap",
        ),
        (
            "no datatype message",
            // The message's type, 3, as 0 (NIL): the header then holds none.
            patched(&[(V_DATATYPE_HEADER, &[3, 0], &[0, 0])]),
            "parse error: dataset has no datatype message",
        ),
    ]
}

/// A variable whose dataspace or datatype is damaged is left out, named, as
/// `unreadable_metadata` with the decoder's reason. Every other variable,
/// and every dimension, are as in the whole file, as
/// h5py opens every other dataset.
#[test]
fn a_variable_whose_header_is_damaged_is_left_out_and_the_rest_opens() {
    let whole = Session::open(EARLIEST.to_vec()).expect("the fixture opens");
    // The coordinate variables `x` and `y` are listed as dimensions.
    assert_eq!(variable_names(&whole), ["c", "v"]);
    for (what, file, reason) in damaged_v() {
        let session = Session::open(file).unwrap_or_else(|e| panic!("{what}: {e}"));
        assert_eq!(variable_names(&session), ["c"], "{what}");
        let left_out = session.left_out();
        assert_eq!(left_out.len(), 1, "{what}: {left_out:?}");
        assert_eq!(left_out[0].name, "v", "{what}");
        assert_eq!(
            left_out[0].cause,
            LeftOutCause::UnreadableMetadata,
            "{what}"
        );
        if reason.is_empty() {
            assert!(
                left_out[0].reason.starts_with("parse error: "),
                "{what}: {}",
                left_out[0].reason
            );
        } else {
            assert_eq!(left_out[0].reason, reason, "{what}");
        }
        assert!(session.undecodable().is_empty(), "{what}");
        assert_eq!(
            format!("{:?}", session.dimensions()),
            format!("{:?}", whole.dimensions()),
            "{what}"
        );
        assert_eq!(dims_of(&session, "c"), dims_of(&whole, "c"), "{what}");
        assert_eq!(
            session.global_attributes_not_read(),
            whole.global_attributes_not_read(),
            "{what}"
        );
    }
}

/// `c`'s datatype: version 1, class 0 (fixed point), signed, 2 bytes, 16
/// bits at offset 0.
const C_DATATYPE: usize = 6752;

/// A fixed-point element too small for its bits is damage (#2399): `c`'s
/// 16 bits in an element of no bytes is left out as `unreadable_metadata`.
/// libhdf5 2.0.0, through h5py 3.16.0, refuses `c` ("invalid datatype size")
/// and opens `v`, `x` and `y`.
#[test]
fn an_integer_too_small_for_its_bits_is_left_out_as_damage() {
    let session = Session::open(patched(&[(C_DATATYPE + 4, &[2], &[0])])).expect("it opens");
    assert_eq!(variable_names(&session), ["v"]);
    let left_out = session.left_out();
    assert_eq!(left_out.len(), 1, "{left_out:?}");
    assert_eq!(left_out[0].name, "c");
    assert_eq!(left_out[0].cause, LeftOutCause::UnreadableMetadata);
    assert_eq!(
        left_out[0].reason,
        "parse error: fixed-point datatype: 16 bits at offset 0 do not fit a 0-bit element"
    );
}

/// A float layout that keeps to the format's rules but is not IEEE is a
/// valid type this build does not read, so `v` is still declined for its
/// type, not called damaged (#2399). A current extent below its maximum is
/// read. libhdf5 2.0.0, through h5py 3.16.0, opens `v` in every one of
/// these files.
#[test]
fn a_valid_float_layout_or_extent_is_not_called_damaged() {
    for (what, file) in [
        (
            "an f32 layout in a 5-byte element",
            patched(&[(V_DATATYPE + 4, &[4], &[5])]),
        ),
        (
            "an exponent of 1 bit",
            patched(&[(V_DATATYPE + 13, &[8], &[1])]),
        ),
    ] {
        let session = Session::open(file).unwrap_or_else(|e| panic!("{what}: {e}"));
        assert_eq!(variable_names(&session), ["c"], "{what}");
        let left_out = session.left_out();
        assert_eq!(left_out.len(), 1, "{what}: {left_out:?}");
        assert_eq!(left_out[0].name, "v", "{what}");
        assert!(
            matches!(left_out[0].cause, LeftOutCause::UnsupportedDtype { .. }),
            "{what}: {:?}",
            left_out[0].cause
        );
    }
    let session = Session::open(patched(&[(V_DATASPACE + 24, &[4], &[9])])).expect("it opens");
    assert_eq!(variable_names(&session), ["c", "v"]);
    assert_eq!(dims_of(&session, "v"), owned(&[("y", 4), ("x", 5)]));
}

/// `v`'s values as libhdf5 2.0.0, through h5py 3.16.0, reads them from the
/// file as written: 0 to 9.5 in steps of 0.5.
fn v_as_written() -> Vec<f32> {
    (0..20u8).map(|i| f32::from(i) * 0.5).collect()
}

/// `v`'s values, read through `Session::decode_slice`.
fn v_values(session: &Session) -> Vec<f32> {
    let v = session
        .variables()
        .into_iter()
        .find(|v| v.name == "v")
        .expect("v is listed");
    let field = session
        .decode_slice(v.index, 0, 1, &Selection::new(), &DecodeOptions::default())
        .expect("v decodes");
    match field.values {
        Values::F32(values) => values,
        other => panic!("v reads as f32: {other:?}"),
    }
}

/// A float whose bit offset and precision run past its element, or whose
/// byte-order bit 6 is set before datatype message version 3 defines it,
/// still says where its value is: its sign, exponent and mantissa
/// locations are inside the element, and bit 0 gives the order. So `v` is
/// read, and a `repaired` finding names each field read past and what was
/// used in its place (#2413). Before, `v` was declined as non-IEEE.
///
/// The oracle is libhdf5 2.0.0, through h5py 3.16.0, on each file: it opens
/// `v` as `float32` and reads the values this does, in every case. With bit
/// 0 set too it reads `v` as big-endian (`>f4`), each value's bytes
/// reversed, as this does.
#[test]
fn a_float_read_past_its_offset_precision_or_bit_6_says_so() {
    const BITS: &str = "hdf5.datatype.float-bits";
    const ORDER: &str = "hdf5.datatype.float-byte-order";
    // Each finding as (rule, found, expected, used).
    type Expected = &'static [(&'static str, &'static str, &'static str, &'static str)];
    const PAST_32: &str = "offset + precision at most 32";
    const BEFORE_3: &str = "bit 6 clear before version 3";
    let cases: [(&str, Vec<u8>, bool, Expected); 7] = [
        (
            "precision 40",
            patched(&[(V_DATATYPE + 10, &[32], &[40])]),
            false,
            &[(
                BITS,
                "offset 0, precision 40",
                PAST_32,
                "offset 0, precision 32",
            )],
        ),
        (
            "offset 1",
            patched(&[(V_DATATYPE + 8, &[0], &[1])]),
            false,
            &[(
                BITS,
                "offset 1, precision 32",
                PAST_32,
                "offset 0, precision 32",
            )],
        ),
        (
            "offset 200",
            patched(&[(V_DATATYPE + 8, &[0], &[200])]),
            false,
            &[(
                BITS,
                "offset 200, precision 32",
                PAST_32,
                "offset 0, precision 32",
            )],
        ),
        (
            "offset and precision 65535",
            patched(&[(V_DATATYPE + 8, &[0, 0, 32, 0], &[0xff; 4])]),
            false,
            &[(
                BITS,
                "offset 65535, precision 65535",
                PAST_32,
                "offset 0, precision 32",
            )],
        ),
        (
            "bit 6 without bit 0, version 1",
            patched(&[(V_DATATYPE + 1, &[0x20], &[0x60])]),
            false,
            &[(ORDER, "bit 6 set, version 1", BEFORE_3, "little-endian")],
        ),
        (
            "bit 6 without bit 0, version 2",
            patched(&[(V_DATATYPE, &[0x11, 0x20], &[0x21, 0x60])]),
            false,
            &[(ORDER, "bit 6 set, version 2", BEFORE_3, "little-endian")],
        ),
        (
            "bits 6 and 0, version 1, and precision 40",
            patched(&[
                (V_DATATYPE + 1, &[0x20], &[0x61]),
                (V_DATATYPE + 10, &[32], &[40]),
            ]),
            true,
            &[
                (
                    BITS,
                    "offset 0, precision 40",
                    PAST_32,
                    "offset 0, precision 32",
                ),
                (ORDER, "bit 6 set, version 1", BEFORE_3, "big-endian"),
            ],
        ),
    ];
    for (what, file, big_endian, expected) in cases {
        let session = Session::open(file).unwrap_or_else(|e| panic!("{what}: {e}"));
        assert_eq!(variable_names(&session), ["c", "v"], "{what}");
        assert!(
            session.left_out().is_empty(),
            "{what}: {:?}",
            session.left_out()
        );
        let want: Vec<u32> = v_as_written()
            .into_iter()
            .map(|x| {
                if big_endian {
                    x.to_bits().swap_bytes()
                } else {
                    x.to_bits()
                }
            })
            .collect();
        let got: Vec<u32> = v_values(&session).iter().map(|x| x.to_bits()).collect();
        assert_eq!(got, want, "{what}");

        let findings = session.findings();
        let listed: Vec<_> = findings
            .iter()
            .map(|f| (f.rule(), f.found(), f.expected(), f.used()))
            .collect();
        let want: Vec<_> = expected
            .iter()
            .map(|&(rule, found, expect, used)| (rule, Some(found), Some(expect), Some(used)))
            .collect();
        assert_eq!(listed, want, "{what}");
        for f in &findings {
            assert_eq!(f.severity(), Severity::Repaired, "{what}");
            assert_eq!(f.action(), ReaderAction::Repaired, "{what}");
            assert_eq!(f.location().variable.as_deref(), Some("v"), "{what}");
            // At `v`, about its datatype (#2476).
            assert_eq!(f.object(), Some("datatype"), "{what}");
            assert!(
                f.message().starts_with("\"v\"'s floating-point datatype"),
                "{what}"
            );
            assert!(
                rules().iter().any(|r| r.id() == f.rule()),
                "{what}: {} is in the rule table",
                f.rule()
            );
        }
    }
    // The file as written reads the same values, with nothing to say.
    let session = Session::open(EARLIEST.to_vec()).expect("it opens");
    assert_eq!(
        v_values(&session)
            .iter()
            .map(|x| x.to_bits())
            .collect::<Vec<_>>(),
        v_as_written()
            .iter()
            .map(|x| x.to_bits())
            .collect::<Vec<_>>()
    );
    assert!(session.findings().is_empty());
}

/// The whole message of each kind of finding, so a host shows what was read
/// past in words.
#[test]
fn a_float_read_past_names_the_fields_and_what_was_used() {
    let messages = |file: Vec<u8>| -> Vec<String> {
        Session::open(file)
            .expect("it opens")
            .findings()
            .iter()
            .map(|f| f.message().to_string())
            .collect()
    };
    assert_eq!(
        messages(patched(&[(V_DATATYPE + 8, &[0], &[1])])),
        [
            "\"v\"'s floating-point datatype states bit offset 1 and precision 32, which run \
          past its 32-bit element; read at offset 0 with precision 32, where its sign, \
          exponent and mantissa are"
        ]
    );
    assert_eq!(
        messages(patched(&[(V_DATATYPE + 1, &[0x20], &[0x60])])),
        [
            "\"v\"'s floating-point datatype sets byte-order bit 6 in a version 1 message, \
          before version 3 defines it; the bit is ignored, and the byte order is \
          little-endian, as bit 0 says"
        ]
    );
}

/// The note on `v` when `y`, a dimension it names, was left out for damage.
/// `v`'s `DIMENSION_LIST` is intact, so the note names `y` rather than
/// calling the list damaged (#2412). Before, it was the note of a damaged
/// list (#1695).
const LEFT_OUT_Y_NOTE: &str = "attribute \"DIMENSION_LIST\" not read: its dimension \"y\" is \
    left out, so its axes are unnamed.";

/// A dimension scale whose header is damaged is left out, and so is its
/// dimension. The variable that names it keeps its values on anonymous
/// axes, with a note naming the dimension left out, as h5py opens `v` and
/// refuses `y`.
#[test]
fn a_dimension_scale_whose_header_is_damaged_leaves_its_variable_on_anonymous_axes() {
    let session = Session::open(patched(&[(Y_DATATYPE, &[0x11], &[0x1c])])).expect("it opens");
    assert_eq!(variable_names(&session), ["c", "v"]);
    let left_out = session.left_out();
    assert_eq!(left_out.len(), 1, "{left_out:?}");
    assert_eq!(left_out[0].name, "y");
    assert_eq!(left_out[0].cause, LeftOutCause::UnreadableMetadata);
    assert!(
        session.dimensions().iter().all(|d| d.name != "y"),
        "{:?}",
        session.dimensions()
    );
    let v = session
        .variables()
        .into_iter()
        .find(|v| v.name == "v")
        .expect("v is listed");
    assert_eq!(v.attributes_not_read.as_deref(), Some(LEFT_OUT_Y_NOTE));
    assert_eq!(v.units.as_deref(), Some("K"));
    assert_eq!(
        dims_of(&session, "v"),
        owned(&[("phony_dim_3", 4), ("phony_dim_4", 5)])
    );
}

/// `x`'s dataspace rank byte. Rank 3 runs its dimensions past the message,
/// so `x` is left out for damage, as h5py refuses it.
const X_RANK: usize = 6281;

/// The note on `v` names the dimension left out, the first in axis order
/// when two are, and a list damaged on another axis is still called damaged
/// (#2412), whichever axis comes first (#2291).
#[test]
fn the_note_names_the_first_dimension_left_out_unless_the_list_is_damaged() {
    // `v`'s anonymous axes are numbered past the dimension scales still
    // read, one when one is left out and none when both are (#2752), and
    // past `c`'s two.
    let note = |file: Vec<u8>, scales_read: u64| {
        let session = Session::open(file).expect("it opens");
        let v = session
            .variables()
            .into_iter()
            .find(|v| v.name == "v")
            .expect("v is listed");
        let first = scales_read + 2;
        assert_eq!(
            dims_of(&session, "v"),
            [
                (format!("phony_dim_{first}"), 4),
                (format!("phony_dim_{}", first + 1), 5)
            ]
        );
        v.attributes_not_read
    };
    let x_left_out = (X_RANK, &[1u8][..], &[3u8][..]);
    let y_left_out = (Y_DATATYPE, &[0x11u8][..], &[0x1cu8][..]);
    assert_eq!(
        note(patched(&[x_left_out]), 1).as_deref(),
        Some(
            "attribute \"DIMENSION_LIST\" not read: its dimension \"x\" is left out, so its \
             axes are unnamed."
        )
    );
    assert_eq!(
        note(patched(&[x_left_out, y_left_out]), 0).as_deref(),
        Some(LEFT_OUT_Y_NOTE)
    );
    // `v`'s second heap ID names object 1, and `x`'s object is renumbered 1,
    // so two objects carry the index the second axis names: damage to the
    // list, after the axis whose dimension is left out.
    let repeated_index = [
        (2200, &2u16.to_le_bytes()[..], &1u16.to_le_bytes()[..]),
        (1792 + 12, &2u32.to_le_bytes()[..], &1u32.to_le_bytes()[..]),
    ];
    assert_eq!(
        note(
            patched(&[y_left_out, repeated_index[0], repeated_index[1]]),
            1
        )
        .as_deref(),
        Some(
            "attribute \"DIMENSION_LIST\" not read: the file's record of the variable's \
             dimensions is damaged, so its axes are unnamed."
        )
    );
}

/// Each kind of damage to one of `v`'s attributes, the attribute it leaves
/// out, and the note on `v`.
fn damaged_attribute() -> Vec<(&'static str, Vec<u8>, &'static str)> {
    let count = u16::from_le_bytes([EARLIEST[V_MESSAGE_COUNT], EARLIEST[V_MESSAGE_COUNT + 1]]);
    vec![
        (
            "a datatype class the format reserves",
            patched(&[(UNITS_DATATYPE, &[0x13], &[0x1c])]),
            "attribute \"units\" not read: the file's record of the attribute's type is \
             damaged.",
        ),
        (
            "a fixed-point datatype of zero bits",
            // `scale`'s float as a fixed-point type, its bit precision 0.
            patched(&[
                (SCALE_DATATYPE, &[0x11], &[0x10]),
                (SCALE_DATATYPE + 10, &[0x40, 0], &[0, 0]),
            ]),
            "attribute \"scale\" not read: the file's record of the attribute's type is \
             damaged.",
        ),
        (
            "a value shorter than its type and shape",
            // `scale`'s message ends before its 8-byte value, and the 8 bytes
            // it held become a NIL message of their own, counted in the
            // header, so the header still walks.
            patched(&[
                (SCALE_MESSAGE_SIZE, &[56, 0], &[48, 0]),
                (
                    SCALE_VALUE,
                    &EARLIEST[SCALE_VALUE..SCALE_VALUE + 8],
                    &[0; 8],
                ),
                (
                    V_MESSAGE_COUNT,
                    &count.to_le_bytes(),
                    &(count + 1).to_le_bytes(),
                ),
            ]),
            "attribute \"scale\" not read: the file's record of the attribute's value is \
             damaged.",
        ),
        (
            // #2399: before, a float attribute of a layout the format rules
            // out was declined, and left out unsaid.
            "a float whose sign bit is outside the element",
            patched(&[(SCALE_DATATYPE + 2, &[63], &[64])]),
            "attribute \"scale\" not read: the file's record of the attribute's type is \
             damaged.",
        ),
        (
            "a datatype larger than its message",
            patched(&[(UNITS_DATATYPE_SIZE, &[8, 0], &[0xff, 0])]),
            "attribute \"units\" not read: the file's record of the attribute is damaged.",
        ),
    ]
}

/// An attribute whose datatype, value or message is damaged is left out of
/// its variable and named in the variable's note. Before #2331 it was left
/// out without a word. The variable, its other attributes and its
/// dimensions are read.
#[test]
fn an_attribute_whose_type_or_value_is_damaged_is_named() {
    let whole = Session::open(EARLIEST.to_vec()).expect("the fixture opens");
    let whole_v = whole
        .variables()
        .into_iter()
        .find(|v| v.name == "v")
        .expect("v is listed");
    assert_eq!(whole_v.attributes_not_read, None);
    assert_eq!(whole_v.units.as_deref(), Some("K"));
    for (what, file, note) in damaged_attribute() {
        let session = Session::open(file).unwrap_or_else(|e| panic!("{what}: {e}"));
        assert_eq!(variable_names(&session), ["c", "v"], "{what}");
        assert!(session.left_out().is_empty(), "{what}");
        let v = session
            .variables()
            .into_iter()
            .find(|v| v.name == "v")
            .expect("v is listed");
        assert_eq!(v.attributes_not_read.as_deref(), Some(note), "{what}");
        // `units` is the one attribute a variable's description shows.
        let units = if note.contains("\"units\"") {
            None
        } else {
            Some("K")
        };
        assert_eq!(v.units.as_deref(), units, "{what}");
        assert_eq!(
            dims_of(&session, "v"),
            owned(&[("y", 4), ("x", 5)]),
            "{what}"
        );
    }
}

/// Every float32 in `hdf5_float_offset_attributes.h5` states bit offset 1,
/// running past its 32-bit element: the dataset `v`, its `_FillValue` (-999)
/// and `scale_factor` (2), and the attributes `offset_global` on the root
/// group and `offset_group` on group `g` (`tools/build_hdf5_float_offset_fixture.py`).
const FLOAT_OFFSET: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_float_offset_attributes.h5");

/// An attribute's float with the same fault is read as the dataset's is,
/// and named (#2413). Were the `_FillValue` and `scale_factor` dropped, `v`
/// would read `[0, 1, -999, 3]`, unscaled and with the fill shown, which the
/// first version of this change did; read, they mask the fill and scale the
/// rest. libhdf5 2.0.0, through h5py 3.16.0, reads every one of these values
/// as written.
#[test]
fn an_attribute_float_read_past_its_offset_is_read_and_named() {
    let session = Session::open(FLOAT_OFFSET.to_vec()).expect("it opens");
    let v = session
        .variables()
        .into_iter()
        .find(|v| v.name == "v")
        .expect("v is listed");
    assert_eq!(v.attributes_not_read, None);
    let field = session
        .decode_slice(v.index, 0, 1, &Selection::new(), &DecodeOptions::default())
        .expect("v decodes");
    let values = match field.values {
        Values::F32(values) => values,
        other => panic!("v reads as f32: {other:?}"),
    };
    let read: Vec<Option<f32>> = values
        .iter()
        .zip(&field.mask)
        .map(|(&x, &m)| (m == 1).then_some(x))
        .collect();
    assert_eq!(read, [Some(0.0), Some(2.0), None, Some(6.0)]);

    let findings: Vec<_> = session
        .findings()
        .into_iter()
        .map(|f| {
            assert_eq!(f.rule(), "hdf5.datatype.float-bits");
            assert_eq!(f.action(), ReaderAction::Repaired);
            assert_eq!(f.found(), Some("offset 1, precision 32"));
            assert_eq!(f.used(), Some("offset 0, precision 32"));
            (
                f.location().variable.clone(),
                f.object().map(str::to_string),
                f.message().to_string(),
            )
        })
        .collect();
    let tail = "states bit offset 1 and precision 32, which run past its 32-bit element; \
                read at offset 0 with precision 32, where its sign, exponent and mantissa \
                are";
    // A variable's are at the variable, about its datatype or the
    // attribute; a group's at no variable, about the group's attribute
    // (#2476).
    let v = Some("v".to_string());
    let object = |o: &str| Some(o.to_string());
    assert_eq!(
        findings,
        [
            (
                v.clone(),
                object("datatype"),
                format!("\"v\"'s floating-point datatype {tail}")
            ),
            (
                v.clone(),
                object("attribute \"_FillValue\""),
                format!("the floating-point datatype of \"v\"'s attribute \"_FillValue\" {tail}")
            ),
            (
                v.clone(),
                object("attribute \"scale_factor\""),
                format!("the floating-point datatype of \"v\"'s attribute \"scale_factor\" {tail}")
            ),
            (
                None,
                object("/ attribute \"offset_global\""),
                format!(
                    "the floating-point datatype of the global attribute \"offset_global\" {tail}"
                )
            ),
            (
                None,
                object("/g attribute \"offset_group\""),
                format!(
                    "the floating-point datatype of group \"/g\"'s attribute \"offset_group\" {tail}"
                )
            ),
        ]
    );
}

/// An attribute the listing does not read gives no finding that says it was
/// read (#2413 review). Here `_FillValue`'s dataspace is made version 9,
/// which no edition defines (byte 1000 of `hdf5_float_offset_attributes.h5`):
/// the attribute is left out and named in `v`'s note, so a finding that it
/// was read at offset 0 would be untrue. The other four still read and are
/// listed.
#[test]
fn an_attribute_left_out_gives_no_repair_finding() {
    let mut file = FLOAT_OFFSET.to_vec();
    assert_eq!(file[1000], 1, "_FillValue's dataspace version");
    file[1000] = 9;
    let session = Session::open(file).expect("it opens");
    let v = session
        .variables()
        .into_iter()
        .find(|v| v.name == "v")
        .expect("v is listed");
    let note = v.attributes_not_read.expect("_FillValue is named");
    assert!(note.contains("\"_FillValue\" not read"), "{note}");
    let findings = session.findings();
    let messages: Vec<&str> = findings.iter().map(|f| f.message()).collect();
    assert_eq!(messages.len(), 4, "{messages:#?}");
    assert!(
        messages.iter().all(|m| !m.contains("_FillValue")),
        "{messages:#?}"
    );
    assert!(
        messages.iter().any(|m| m.contains("\"scale_factor\"")),
        "{messages:#?}"
    );
}
