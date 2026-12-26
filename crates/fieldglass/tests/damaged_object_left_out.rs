//! A NetCDF-4 / HDF5 object whose header framing, links, attribute storage
//! or data layout is damaged is left out, by its path, as
//! `unreadable_metadata` with a reason naming the damage, and the rest of the
//! file opens (#2403, owner decision of 2026-12-24). Damage to the root group
//! still fails the file.
//!
//! Each file is a committed fixture with a few bytes patched here, and a
//! version-2 header chunk re-checksummed where the patch is not meant to be a
//! checksum failure. The fixtures' provenance is in the NetCDF fixtures'
//! `NOTICE.md`. The oracle is libhdf5 2.0.0 through h5py 3.16.0 on the same
//! bytes, run under a 4 GB memory cap: it refuses to open each damaged object
//! named below and opens every other one, except where a test says
//! otherwise. Before #2403 every case here but the layout ones failed the
//! whole file, and the layout ones were listed and refused only on read, or
//! read past their storage.

use fieldglass::netcdf::NetcdfReader;
use fieldglass::{DecodeOptions, FieldglassError, LeftOutCause, Selection, Session};

const EARLIEST: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_no_userblock_earliest.h5");
const LATEST: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_no_userblock_latest.h5");
const SYMBOL_TABLE: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_v1_symboltable.h5");
const GROUPED: &[u8] = include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_grouped.nc");
const DENSE: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_hard_linked_dense_attributes.h5");
const LAYOUTS: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_group_layouts.nc");
const HUGE_LINK_NAME: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_huge_link_name.h5");
const DENSE_SCALE: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_dense_attribute_scale.h5");
const FILTERED_LINKS: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_filtered_link_heap.h5");
const VIRTUAL: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_virtual_dataset.h5");

/// The reason's opening for an object whose header does not read.
const OBJECT: &str = "the object's header is damaged, so whether it is a dataset or a group is \
    not known, and if it is a group, nothing in it is listed: parse error: ";

/// `base` with each `(at, old, new)` applied, `old` checked first so a
/// changed fixture fails here rather than patching the wrong bytes. Each
/// `(start, end)` in `rechecksum` is a version-2 header chunk whose
/// checksum, stored at `end`, is recomputed after the patch.
fn patched(base: &[u8], edits: &[(usize, &[u8], &[u8])], rechecksum: &[(usize, usize)]) -> Vec<u8> {
    let mut file = base.to_vec();
    for &(start, end) in rechecksum {
        let stored = u32::from_le_bytes(file[end..end + 4].try_into().unwrap());
        assert_eq!(lookup3(&file[start..end]), stored, "the chunk at {start}");
    }
    for &(at, old, new) in edits {
        assert_eq!(&file[at..at + old.len()], old, "the bytes at {at}");
        file[at..at + new.len()].copy_from_slice(new);
    }
    for &(start, end) in rechecksum {
        let sum = lookup3(&file[start..end]);
        file[end..end + 4].copy_from_slice(&sum.to_le_bytes());
    }
    file
}

/// The listed variables and the arrays no map is drawn from, by name, sorted.
fn listed(session: &Session) -> Vec<String> {
    let mut names: Vec<String> = session.variables().into_iter().map(|v| v.name).collect();
    names.extend(session.undrawable().into_iter().map(|a| a.name));
    names.sort();
    names
}

/// The one left-out entry: its name, cause and reason.
fn left_out_one(session: &Session) -> (String, LeftOutCause, String) {
    let left_out = session.left_out();
    assert_eq!(left_out.len(), 1, "{left_out:?}");
    let l = left_out.into_iter().next().unwrap();
    (l.name, l.cause, l.reason)
}

/// `name`'s values, as a whole-field decode gives them.
fn values(session: &Session, name: &str) -> String {
    let v = session
        .variables()
        .into_iter()
        .find(|v| v.name == name)
        .unwrap_or_else(|| panic!("{name} is listed"));
    let field = session
        .decode_slice(v.index, 0, 1, &Selection::new(), &DecodeOptions::default())
        .expect("decodes");
    format!("{:?}", field.values)
}

/// Header framing damage to `v` or `y` in the version-1 fixture: a header
/// version of 0, a message that overruns its chunk, and a continuation past
/// the end of the file. h5py refuses each with "bad object header version
/// number", "message not aligned" and "addr overflow".
#[test]
fn a_version_1_header_that_does_not_read_leaves_its_object_out() {
    let whole = Session::open(EARLIEST.to_vec()).expect("the whole file opens");
    for (what, file, name, reason) in [
        (
            "version 0",
            patched(EARLIEST, &[(800, &[1], &[0])], &[]),
            "v",
            "no recognizable object header at offset 800 (expected v1 prefix or OHDR)",
        ),
        (
            "a message overrunning its chunk",
            patched(EARLIEST, &[(818, &[40], &[0xff])], &[]),
            "v",
            "v1 header message data (255 bytes) overruns its chunk",
        ),
        (
            "a continuation past the end",
            patched(
                EARLIEST,
                &[(872, &1672u64.to_le_bytes(), &(1u64 << 40).to_le_bytes())],
                &[],
            ),
            "v",
            "object-header continuation chunk runs past end of file",
        ),
        (
            "a dimension scale's version 0",
            patched(EARLIEST, &[(1400, &[1], &[0])], &[]),
            "y",
            "no recognizable object header at offset 1400 (expected v1 prefix or OHDR)",
        ),
    ] {
        let session = Session::open(file).unwrap_or_else(|e| panic!("{what}: {e}"));
        let (left, cause, why) = left_out_one(&session);
        assert_eq!(left, name, "{what}");
        assert_eq!(cause, LeftOutCause::UnreadableMetadata, "{what}");
        assert_eq!(why, format!("{OBJECT}{reason}"), "{what}");
        let mut expected: Vec<String> = listed(&whole).into_iter().filter(|n| n != name).collect();
        expected.sort();
        assert_eq!(listed(&session), expected, "{what}");
        // The datasets after the one left out keep their slots: `c`'s values
        // are its own.
        assert_eq!(values(&session, "c"), values(&whole, "c"), "{what}");
    }
}

/// The reader refuses a per-variable call on the slot of an object left
/// out, with the header's error, and the slots of the others are unchanged.
#[test]
fn the_slot_of_an_object_left_out_is_refused_and_the_others_keep_theirs() {
    let whole = NetcdfReader::from_bytes(EARLIEST.to_vec()).expect("opens");
    let damaged =
        NetcdfReader::from_bytes(patched(EARLIEST, &[(800, &[1], &[0])], &[])).expect("opens");
    let mut refused = Vec::new();
    for i in 0.. {
        match (whole.variable_shape(i), damaged.variable_shape(i)) {
            (Err(FieldglassError::OutOfRange { .. }), Err(FieldglassError::OutOfRange { .. })) => {
                break;
            }
            (Ok(shape), Ok(same)) => assert_eq!(shape, same, "slot {i}"),
            (Ok(shape), Err(e)) => refused.push((i, shape, e.to_string())),
            other => panic!("slot {i}: {other:?}"),
        }
    }
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0].1, [4, 5], "v's slot");
    assert!(
        refused[0]
            .2
            .contains("no recognizable object header at offset 800"),
        "{}",
        refused[0].2
    );
}

/// Header framing damage to `v` in the version-2 fixture: its signature, a
/// version above the newest, its checksum, and its continuation chunk's
/// signature. A version above the newest may come from a newer edition, so
/// that one is left out as unsupported. h5py refuses each ("bad object
/// header version number", "incorrect metadata checksum", "wrong object
/// header chunk signature").
#[test]
fn a_version_2_header_that_does_not_read_leaves_its_object_out() {
    for (what, file, cause, reason) in [
        (
            "its signature",
            patched(LATEST, &[(179, b"O", b"N")], &[]),
            LeftOutCause::UnreadableMetadata,
            format!(
                "{OBJECT}no recognizable object header at offset 179 (expected v1 prefix or OHDR)"
            ),
        ),
        (
            "its checksum",
            patched(LATEST, &[(187, &[LATEST[187]], &[LATEST[187] ^ 1])], &[]),
            LeftOutCause::UnreadableMetadata,
            format!("{OBJECT}object-header chunk checksum mismatch"),
        ),
        (
            "its continuation's signature",
            patched(LATEST, &[(715, b"O", b"N")], &[(715, 815)]),
            LeftOutCause::UnreadableMetadata,
            format!("{OBJECT}v2 continuation chunk missing OCHK signature"),
        ),
        (
            "version 3",
            patched(LATEST, &[(183, &[2], &[3])], &[(179, 443)]),
            LeftOutCause::Unsupported,
            "the object's header is in a form this build does not read, so whether it is a \
             dataset or a group is not known, and if it is a group, nothing in it is listed: \
             unsupported: HDF5 version 2 object header version 3 is above the highest this \
             build knows (2)"
                .to_string(),
        ),
    ] {
        let session = Session::open(file).unwrap_or_else(|e| panic!("{what}: {e}"));
        let (left, got, why) = left_out_one(&session);
        assert_eq!((left.as_str(), got), ("v", cause), "{what}");
        assert!(why.starts_with(&reason), "{what}: {why}");
        assert!(listed(&session).contains(&"c".to_string()), "{what}");
    }
}

/// A nested group whose header, or whose links, do not read is left out by
/// its path, the reason says nothing in it is listed, and its parent's
/// other members are listed. h5py refuses to open the group with the
/// damaged header, and opens the other and refuses to iterate its links
/// ("bad version number for message").
#[test]
fn a_nested_group_that_does_not_read_is_left_out_with_all_inside_it() {
    let whole = Session::open(GROUPED.to_vec()).expect("the whole file opens");
    assert!(
        listed(&whole).contains(&"PRODUCT/SUPPORT_DATA/surface_altitude".to_string()),
        "{:?}",
        listed(&whole)
    );
    for (what, file, reason) in [
        (
            "its header",
            patched(GROUPED, &[(10336, b"O", b"N")], &[]),
            OBJECT.to_string(),
        ),
        (
            "its links",
            patched(GROUPED, &[(10397, &[1], &[0])], &[(10336, 10523)]),
            "the group's links are damaged, so nothing in it is listed: parse error: HDF5 link \
             message version 0"
                .to_string(),
        ),
    ] {
        let session = Session::open(file).unwrap_or_else(|e| panic!("{what}: {e}"));
        let (left, cause, why) = left_out_one(&session);
        assert_eq!(left, "PRODUCT/SUPPORT_DATA", "{what}");
        assert_eq!(cause, LeftOutCause::UnreadableMetadata, "{what}");
        assert!(why.starts_with(&reason), "{what}: {why}");
        let expected: Vec<String> = listed(&whole)
            .into_iter()
            .filter(|n| !n.starts_with("PRODUCT/SUPPORT_DATA/"))
            .collect();
        assert_eq!(listed(&session), expected, "{what}");
    }
}

/// Damage to the root group's header still fails the file, as it fails
/// h5py's open.
#[test]
fn a_root_group_that_does_not_read_fails_the_file() {
    let err = Session::open(patched(EARLIEST, &[(96, &[1], &[0])], &[]))
        .expect_err("the root is damaged");
    assert_eq!(err.code(), "decode", "{err:?}");
}

/// Damage to a dataset's dense attribute storage, its fractal heap or its
/// attribute-name B-tree, leaves the dataset out under both of its names.
/// h5py opens the dataset, reads its values and refuses its attributes;
/// reading it without them was ruled out, as a lost `scale_factor` or
/// `_FillValue` draws plausible wrong values.
#[test]
fn a_dataset_whose_dense_attribute_storage_is_damaged_is_left_out() {
    for (what, file, damage) in [
        (
            "the fractal heap",
            patched(DENSE, &[(585, b"F", b"X")], &[]),
            "expected signature \"FRHP\", got \"XRHP\"",
        ),
        (
            "the name B-tree",
            patched(DENSE, &[(731, b"B", b"X")], &[]),
            "expected signature \"BTHD\", got \"XTHD\"",
        ),
    ] {
        let session = Session::open(file).unwrap_or_else(|e| panic!("{what}: {e}"));
        let left_out = session.left_out();
        let names: Vec<&str> = left_out.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["v", "w"], "{what}");
        for l in &left_out {
            assert_eq!(l.cause, LeftOutCause::UnreadableMetadata, "{what}");
            assert_eq!(
                l.reason,
                format!("parse error: the dataset's attribute storage is damaged: {damage}"),
                "{what}"
            );
        }
    }
}

/// A data layout that does not hold the dataset it describes leaves the
/// dataset out when the file is listed. Before, it was listed and refused
/// only on read, or read past its storage.
///
/// * No layout message: h5py refuses to open the dataset ("message type not
///   found").
/// * `c`'s rank set to 1, against rank-2 chunks: h5py opens it and grows
///   without bound reading it, killed at the 4 GB cap. Rank 0: h5py refuses
///   to open it ("number of dimensions cannot be zero").
/// * `c`'s chunk element size set to 4 for its 2-byte type: h5py refuses to
///   open it ("stored datatype size in chunk layout does not match").
/// * A compact dataset holding 3 of its 4 bytes: h5py refuses to open it
///   ("bad value from dataset header - size of compact data").
/// * `x`'s contiguous storage size set to 32 of its 40 bytes, or `x` made
///   5 x 5 over its 40: h5py ignores the size and reads 5 values, or 25 of
///   which 20 are the bytes that follow. The specification gives the field
///   as the size allocated to store the raw data (4.0, IV.A.3.i), so
///   Fieldglass reads no further, a divergence the fixtures' `NOTICE.md`
///   records.
/// * Missing its dataspace: h5py opens it as a dataset and refuses the read.
///   Before, a header with a layout and no dataspace was taken for a named
///   datatype and not listed at all.
#[test]
fn a_layout_that_does_not_hold_its_dataset_leaves_it_out() {
    for (what, file, name, reason) in [
        (
            "no layout",
            patched(EARLIEST, &[(912, &[8, 0], &[0, 0])], &[]),
            "v",
            "dataset has no data layout",
        ),
        (
            "rank 1 over rank-2 chunks",
            patched(EARLIEST, &[(6705, &[2], &[1])], &[]),
            "c",
            "chunk rank 2 disagrees with dataset rank 1",
        ),
        (
            "rank 0 over rank-2 chunks",
            patched(EARLIEST, &[(6705, &[2], &[0])], &[]),
            "c",
            "chunk rank 2 disagrees with dataset rank 0",
        ),
        (
            "a chunk element of another size",
            patched(
                EARLIEST,
                &[(6851, &2u32.to_le_bytes(), &4u32.to_le_bytes())],
                &[],
            ),
            "c",
            "chunk element size 4 disagrees with datatype size 2",
        ),
        (
            "contiguous storage smaller than the dataset",
            patched(
                EARLIEST,
                &[(6370, &40u64.to_le_bytes(), &32u64.to_le_bytes())],
                &[],
            ),
            "x",
            "contiguous storage of 32 bytes is smaller than the dataset, 40 bytes",
        ),
        (
            "a dataspace past its contiguous storage",
            patched(
                EARLIEST,
                &[
                    (6281, &[1, 1], &[2, 0]),
                    (6296, &5u64.to_le_bytes(), &5u64.to_le_bytes()),
                ],
                &[],
            ),
            "x",
            "contiguous storage of 40 bytes is smaller than the dataset, 200 bytes",
        ),
        (
            "no dataspace",
            patched(EARLIEST, &[(6696, &[1, 0], &[0, 0])], &[]),
            "c",
            "dataset has no dataspace message",
        ),
    ] {
        let session = Session::open(file).unwrap_or_else(|e| panic!("{what}: {e}"));
        let (left, cause, why) = left_out_one(&session);
        assert_eq!(left, name, "{what}");
        assert_eq!(cause, LeftOutCause::UnreadableMetadata, "{what}");
        assert_eq!(why, format!("parse error: {reason}"), "{what}");
    }

    let compact = patched(
        LAYOUTS,
        &[(24052, &4u16.to_le_bytes(), &3u16.to_le_bytes())],
        &[],
    );
    let session = Session::open(compact).expect("the file opens");
    let (left, cause, why) = left_out_one(&session);
    assert_eq!(left, "compact_flags");
    assert_eq!(cause, LeftOutCause::UnreadableMetadata);
    assert_eq!(why, "parse error: compact dataset holds 3 bytes, needs 4");
}

/// Layouts that do hold their dataset are listed and read as before: more
/// contiguous storage than the values need, storage not yet allocated, and
/// `x` made 5 x 1 over its 40 bytes. h5py reads each whole.
#[test]
fn a_layout_that_holds_its_dataset_is_listed() {
    let whole = Session::open(EARLIEST.to_vec()).expect("the whole file opens");
    for (what, file) in [
        (
            "more storage than needed",
            patched(
                EARLIEST,
                &[(6370, &40u64.to_le_bytes(), &48u64.to_le_bytes())],
                &[],
            ),
        ),
        (
            "storage not allocated",
            patched(
                EARLIEST,
                &[
                    (6362, &8304u64.to_le_bytes(), &u64::MAX.to_le_bytes()),
                    (6370, &40u64.to_le_bytes(), &0u64.to_le_bytes()),
                ],
                &[],
            ),
        ),
        (
            "5 x 1 over 40 bytes",
            patched(
                EARLIEST,
                &[
                    (6281, &[1, 1], &[2, 0]),
                    (6296, &5u64.to_le_bytes(), &1u64.to_le_bytes()),
                ],
                &[],
            ),
        ),
    ] {
        let session = Session::open(file).unwrap_or_else(|e| panic!("{what}: {e}"));
        assert!(
            session.left_out().is_empty(),
            "{what}: {:?}",
            session.left_out()
        );
        assert_eq!(listed(&session), listed(&whole), "{what}");
        assert_eq!(values(&session, "v"), values(&whole, "v"), "{what}");
    }
}

/// `file` with `pad` zero bytes appended and its superblock's end-of-file
/// address moved to the new end, so a length the patch states lies in the
/// file as both readers see it: version 0 keeps it at 40, version 3 at 28
/// under the superblock's checksum at 44.
fn padded(mut file: Vec<u8>, pad: usize) -> Vec<u8> {
    file.resize(file.len() + pad, 0);
    let end = (file.len() as u64).to_le_bytes();
    match file[8] {
        0 => file[40..48].copy_from_slice(&end),
        3 => {
            file[28..36].copy_from_slice(&end);
            let sum = lookup3(&file[..44]);
            file[44..48].copy_from_slice(&sum.to_le_bytes());
        }
        other => panic!("superblock version {other}"),
    }
    file
}

/// What an object whose header is past what this reader holds is left out
/// with: not called damage, as a valid file can hold such a header, and not
/// called fine, as a damaged size field reads the same (#2472).
const TOO_LARGE: &str = "the object's header is larger than the 16 MiB this reader holds of \
    one header, so whether it is a dataset or a group is not known, and if it is a group, \
    nothing in it is listed. The file may be fine, or it may be damaged.";

/// A valid header past the 16 MiB this reader holds of one: `v`'s
/// continuation chunk copied to the end of the file and followed by 272 NIL
/// messages of 65,528 bytes, its continuation message and message count
/// raised to match, about 17 MiB in all. libhdf5 writes headers this large,
/// as a version-1 header keeps every attribute in it. h5py reads `v` whole
/// with its 3 attributes. Fieldglass leaves `v` out as one it does not read,
/// not as damaged, and lists the rest; before, the file was refused as too
/// large to list. Reading it is a known divergence from libhdf5.
#[test]
fn a_valid_header_past_what_this_reader_holds_leaves_its_object_out_unsupported() {
    const NILS: u64 = 272;
    let mut file = EARLIEST.to_vec();
    assert_eq!(
        &file[872..888],
        &[1672u64.to_le_bytes(), 136u64.to_le_bytes()].concat()
    );
    let chunk = file[1672..1672 + 136].to_vec();
    let at = file.len() as u64;
    file.extend_from_slice(&chunk);
    for _ in 0..NILS {
        file.extend_from_slice(&[0, 0, 0xf8, 0xff, 0, 0, 0, 0]);
        file.resize(file.len() + 65_528, 0);
    }
    file[872..880].copy_from_slice(&at.to_le_bytes());
    file[880..888].copy_from_slice(&(136 + NILS * 65_536).to_le_bytes());
    let count = u16::from_le_bytes([file[802], file[803]]);
    assert_eq!(count, 10, "v's message count");
    file[802..804].copy_from_slice(&(count + NILS as u16).to_le_bytes());
    let file = padded(file, 0);

    let session = Session::open(file).expect("the file opens");
    let (left, cause, why) = left_out_one(&session);
    assert_eq!((left.as_str(), cause), ("v", LeftOutCause::Unsupported));
    assert_eq!(why, TOO_LARGE);
    assert!(listed(&session).contains(&"c".to_string()));
}

/// A header length past the same 16 MiB, in a file padded by 40 MiB so the
/// length lies in it: `v`'s version-1 header size, its version-2 chunk-0
/// size (the size field widened to 4 bytes over the first message's type),
/// and a continuation's length. Each is refused before the bytes are read,
/// so it is left out as one this reader does not hold, whether or not the
/// bytes would parse. h5py refuses `v` for what it then finds there ("message
/// not aligned", a checksum mismatch) or, for the continuation, reads it.
#[test]
fn a_header_length_past_what_this_reader_holds_leaves_its_object_out() {
    const BIG: u32 = 17 << 20;
    const PAD: usize = 40 << 20;
    for (what, file) in [
        (
            "a version-1 header size",
            padded(
                patched(
                    EARLIEST,
                    &[(808, &256u32.to_le_bytes(), &BIG.to_le_bytes())],
                    &[],
                ),
                PAD,
            ),
        ),
        (
            "a version-2 chunk-0 size",
            padded(
                patched(
                    LATEST,
                    &[
                        (184, &[1], &[2]),
                        (185, &LATEST[185..189], &BIG.to_le_bytes()),
                    ],
                    &[],
                ),
                PAD,
            ),
        ),
        (
            "a continuation's length",
            padded(
                patched(
                    EARLIEST,
                    &[(880, &136u64.to_le_bytes(), &u64::from(BIG).to_le_bytes())],
                    &[],
                ),
                PAD,
            ),
        ),
    ] {
        let session = Session::open(file).unwrap_or_else(|e| panic!("{what}: {e}"));
        let (left, cause, why) = left_out_one(&session);
        assert_eq!(left, "v", "{what}");
        assert_eq!(cause, LeftOutCause::Unsupported, "{what}");
        assert_eq!(why, TOO_LARGE, "{what}");
        assert!(listed(&session).contains(&"c".to_string()), "{what}");
    }
}

/// `hdf5_v1_symboltable.h5` with the version-1 headers of its first `n`
/// datasets of five continued over 17 more chunks of 1 MiB each, about
/// 17 MiB a header, as libhdf5 writes a header when attributes are added
/// to it over many sessions: chunk 0's first NIL message of 40 bytes or
/// more split into a continuation and a NIL, each chunk 16 NILs of 65,528
/// bytes and a continuation to the next, the message counts raised to
/// match, and the superblock's end-of-file address moved to the new end.
/// h5py reads each such dataset whole, through all 18 chunks.
fn chained(n: usize) -> Vec<u8> {
    const DATASETS: [usize; 5] = [8000, 4912, 7728, 5360, 4640];
    const NILS: usize = 16;
    const CHUNKS: usize = 17;
    const CHUNK: usize = NILS * 65_536 + 24;
    fn nil(size: u16) -> Vec<u8> {
        let mut m = vec![0, 0];
        m.extend_from_slice(&size.to_le_bytes());
        m.resize(8 + usize::from(size), 0);
        m
    }
    fn continuation(at: usize, len: usize) -> Vec<u8> {
        let mut m = vec![0x10, 0, 16, 0, 0, 0, 0, 0];
        m.extend_from_slice(&(at as u64).to_le_bytes());
        m.extend_from_slice(&(len as u64).to_le_bytes());
        m
    }
    let mut file = SYMBOL_TABLE.to_vec();
    for &header in &DATASETS[..n] {
        let u16_at = |f: &[u8], i: usize| usize::from(u16::from_le_bytes([f[i], f[i + 1]]));
        let mut at = header + 16;
        while !(u16_at(&file, at) == 0 && u16_at(&file, at + 2) >= 40) {
            at += 8 + u16_at(&file, at + 2);
        }
        let size = u16_at(&file, at + 2);
        file.resize(file.len().next_multiple_of(8), 0);
        let start = file.len();
        let split = [continuation(start, CHUNK), nil(size as u16 - 24)].concat();
        file[at..at + 8 + size].copy_from_slice(&split);
        for i in 0..CHUNKS {
            for _ in 0..NILS {
                file.extend_from_slice(&nil(65_528));
            }
            if i + 1 == CHUNKS {
                file.extend_from_slice(&nil(16));
            } else {
                file.extend_from_slice(&continuation(start + (i + 1) * CHUNK, CHUNK));
            }
        }
        let count = u16_at(&file, header + 2) + 1 + CHUNKS * (NILS + 1);
        file[header + 2..header + 4].copy_from_slice(&(count as u16).to_le_bytes());
    }
    padded(file, 0)
}

/// Headers past what this reader holds, each read across many chunks
/// before it reaches the cap, count toward the 64 MiB the headers a
/// listing leaves out may read. Four of about 15 MiB each stay under it
/// and are left out as unsupported. Five pass it, and the file is refused
/// as too large to list, not as damaged, since h5py reads all five. Nor is
/// it called fine: a damaged size reads the same (#2472).
#[test]
fn many_chunked_headers_past_what_this_reader_holds_are_not_called_damage() {
    let session = Session::open(chained(4)).expect("four open");
    let left_out = session.left_out();
    assert_eq!(left_out.len(), 4, "{left_out:?}");
    for l in &left_out {
        assert_eq!(l.cause, LeftOutCause::Unsupported, "{l:?}");
        assert_eq!(l.reason, TOO_LARGE, "{l:?}");
    }
    assert!(listed(&session).contains(&"temp_f64".to_string()));

    let e = Session::open(chained(5)).expect_err("five pass the cap");
    assert_eq!(
        e.message(),
        "this file has more than 67108864 bytes in object headers it could not read, which is \
         more than this reader holds at once. The file may be fine, or it may be damaged."
    );
    assert_eq!(
        e.code(),
        "unsupported",
        "a resource refusal, not damage: {e:?}"
    );
}

/// A dimension scale whose header is past what this reader holds is left
/// out as unsupported, and the variable naming it is kept on anonymous axes
/// with a note that says the list names an object this build did not read,
/// not that the list is damaged.
#[test]
fn a_scale_past_what_this_reader_holds_is_not_called_damage_in_the_note() {
    let file = padded(
        patched(
            EARLIEST,
            &[(1408, &256u32.to_le_bytes(), &(17u32 << 20).to_le_bytes())],
            &[],
        ),
        40 << 20,
    );
    let session = Session::open(file).expect("the file opens");
    let (left, cause, _) = left_out_one(&session);
    assert_eq!((left.as_str(), cause), ("y", LeftOutCause::Unsupported));
    let v = session
        .variables()
        .into_iter()
        .find(|v| v.name == "v")
        .expect("v is listed");
    assert_eq!(
        v.attributes_not_read.as_deref(),
        Some(
            "attribute \"DIMENSION_LIST\" not read: a dimension it names was not read, so its \
             axes are unnamed."
        )
    );
}

/// A second hard link to a nested group whose links do not read is left out
/// too, by its own path: `PRODUCT/scanline` repointed at
/// `PRODUCT/SUPPORT_DATA`, whose link message is damaged. h5py opens both
/// names as the one group and refuses to iterate its links.
#[test]
fn a_second_link_to_a_group_left_out_is_left_out() {
    let file = patched(
        GROUPED,
        &[
            (10397, &[1], &[0]),
            (4875, &3193u64.to_le_bytes(), &10336u64.to_le_bytes()),
        ],
        &[(10336, 10523), (4846, 4916)],
    );
    let session = Session::open(file).expect("the file opens");
    let mut left: Vec<String> = session.left_out().into_iter().map(|l| l.name).collect();
    left.sort();
    assert_eq!(left, ["PRODUCT/SUPPORT_DATA", "PRODUCT/scanline"]);
    for l in session.left_out() {
        assert!(
            l.reason
                .starts_with("the group's links are damaged, so nothing in it is listed"),
            "{}: {}",
            l.name,
            l.reason
        );
    }
}

/// A dimension scale whose header is in a version above the newest is left
/// out as unsupported, and the variable naming it is kept on anonymous axes
/// with a note that does not call its dimension list damaged: the list is
/// intact, and names a scale this build does not read.
#[test]
fn a_scale_in_a_newer_header_version_is_not_called_damage_in_the_note() {
    let file = patched(LATEST, &[(451, &[2], &[3])], &[(447, 711)]);
    let session = Session::open(file).expect("the file opens");
    let (left, cause, _) = left_out_one(&session);
    assert_eq!((left.as_str(), cause), ("y", LeftOutCause::Unsupported));
    let v = session
        .variables()
        .into_iter()
        .find(|v| v.name == "v")
        .expect("v is listed");
    assert!(
        v.dims.iter().all(|d| d.name.starts_with("phony_dim_")),
        "{:?}",
        v.dims
    );
    let note = v.attributes_not_read.expect("v's note");
    assert!(!note.contains("damaged"), "{note}");
    assert_eq!(
        note,
        "attribute \"DIMENSION_LIST\" not read: the file's record of the variable's \
         dimensions is written in a version Fieldglass doesn't read, so its axes are unnamed."
    );
}

/// The read refuses the layout too: `x`'s slot, read by index through the
/// reader, is refused rather than read past its storage, though the listing
/// that leaves it out is not consulted on that path.
#[test]
fn a_read_by_index_refuses_contiguous_storage_smaller_than_the_dataset() {
    let file = patched(
        EARLIEST,
        &[
            (6281, &[1, 1], &[2, 0]),
            (6296, &5u64.to_le_bytes(), &5u64.to_le_bytes()),
        ],
        &[],
    );
    let whole = NetcdfReader::from_bytes(EARLIEST.to_vec()).expect("opens");
    let damaged = NetcdfReader::from_bytes(file).expect("opens");
    let x = (0..)
        .take_while(|&i| whole.variable_shape(i).is_ok())
        .find(|&i| whole.variable_shape(i).unwrap() == [5])
        .expect("x's slot");
    let err = damaged
        .decode_variable_raw(x)
        .expect_err("x is past its storage");
    assert!(
        err.to_string()
            .contains("contiguous storage of 40 bytes is smaller than the dataset, 200 bytes"),
        "{err}"
    );
}

/// The version-1 object headers of `hdf5_v1_symboltable.h5`'s datasets
/// with a NIL message of 40 bytes or more in chunk 0, by name, in the
/// order a listing reads them.
const V1_DATASETS: [(&str, usize); 8] = [
    ("compressed", 8000),
    ("label", 4912),
    ("masked", 7728),
    ("record", 5360),
    ("scalar_i32", 4640),
    ("temp_be_i32", 1608),
    ("temp_f32", 4096),
    ("temp_i32", 1008),
];

/// A version-1 NIL message of `size` body bytes.
fn nil(size: u16) -> Vec<u8> {
    let mut m = vec![0, 0];
    m.extend_from_slice(&size.to_le_bytes());
    m.resize(8 + usize::from(size), 0);
    m
}

/// A version-1 continuation message naming `len` bytes at `at`.
fn continuation(at: usize, len: usize) -> Vec<u8> {
    let mut m = vec![0x10, 0, 16, 0, 0, 0, 0, 0];
    m.extend_from_slice(&(at as u64).to_le_bytes());
    m.extend_from_slice(&(len as u64).to_le_bytes());
    m
}

/// `file` with the version-1 header at `header` continued over `runs`,
/// each `(bytes, messages)`: chunk 0's first NIL of 40 bytes or more split
/// into a continuation and a NIL, and each run but the last followed by a
/// continuation to the next, all appended at the end of the file, the
/// message count raised to match. The caller moves the end-of-file address
/// ([`padded`]).
fn continued(file: &mut Vec<u8>, header: usize, runs: &[(Vec<u8>, usize)]) {
    let u16_at = |f: &[u8], i: usize| usize::from(u16::from_le_bytes([f[i], f[i + 1]]));
    let mut at = header + 16;
    while !(u16_at(file, at) == 0 && u16_at(file, at + 2) >= 40) {
        at += 8 + u16_at(file, at + 2);
    }
    let size = u16_at(file, at + 2);
    file.resize(file.len().next_multiple_of(8), 0);
    let mut start = file.len();
    let len = |i: usize| runs[i].0.len() + if i + 1 < runs.len() { 40 } else { 0 };
    let split = [continuation(start, len(0)), nil(size as u16 - 24)].concat();
    file[at..at + 8 + size].copy_from_slice(&split);
    let mut count = u16_at(file, header + 2) + 1;
    for (i, (run, messages)) in runs.iter().enumerate() {
        file.extend_from_slice(run);
        count += messages;
        if i + 1 < runs.len() {
            start += len(i);
            file.extend_from_slice(&continuation(start, len(i + 1)));
            file.extend_from_slice(&nil(8));
            count += 2;
        }
    }
    file[header + 2..header + 4].copy_from_slice(&(count as u16).to_le_bytes());
}

/// `hdf5_v1_symboltable.h5` with `compressed`'s header continued over `n`
/// chunks of 40 bytes, as #2489 reported it: each a continuation to the
/// next and a NIL, the last two NILs. About 200 KB for 5,000 chunks.
fn many_chunks(n: usize) -> Vec<u8> {
    let mut file = SYMBOL_TABLE.to_vec();
    let mut runs = vec![(Vec::new(), 0); n];
    runs[n - 1] = ([nil(16), nil(8)].concat(), 2);
    continued(&mut file, 8000, &runs);
    padded(file, 0)
}

/// FNV-1a, 64 bits: what ties a built file to the one the oracle read.
fn fnv1a(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// A header continued over more chunks than the 4,096 this reader follows
/// in one is left out as one it does not read, not as damaged (#2489):
/// `compressed` over 5,000 chunks of 40 bytes. libhdf5 2.0.0 through h5py
/// 3.16.0 reads it whole, shape (8, 8), values 0 to 63, as it does the same
/// header over 100 chunks, which this reader lists with the same values.
/// The oracle's file is the one built here (its FNV-1a hash is pinned), from
/// `tools/hdf5_many_chunk_header_oracle.py`; `NOTICE.md` records the run.
#[test]
fn a_header_of_more_chunks_than_this_reader_follows_is_not_called_damage() {
    let file = many_chunks(5000);
    assert_eq!(file.len(), 211_216, "the file the oracle read");
    assert_eq!(
        fnv1a(&file),
        0x0aac_0d19_603b_d0c1,
        "the file the oracle read"
    );
    let session = Session::open(file).expect("the file opens");
    let (left, cause, why) = left_out_one(&session);
    assert_eq!(left, "compressed");
    assert_eq!(cause, LeftOutCause::Unsupported);
    assert_eq!(
        why,
        "the object's header has more than the 4096 chunks this reader follows in one header, \
         so whether it is a dataset or a group is not known, and if it is a group, nothing in \
         it is listed. The file may be fine, or it may be damaged."
    );
    assert!(listed(&session).contains(&"temp_f64".to_string()));

    let whole = Session::open(SYMBOL_TABLE.to_vec()).expect("the fixture opens");
    let hundred = Session::open(many_chunks(100)).expect("100 chunks open");
    assert!(hundred.left_out().is_empty(), "{:?}", hundred.left_out());
    assert_eq!(values(&hundred, "compressed"), values(&whole, "compressed"));
}

/// `hdf5_no_userblock_latest.h5` with `v`'s version-2 continuation chunk
/// (at 715, 104 bytes) copied to the end of the file with 65,537 NIL
/// messages of no body added, and chunk 0's continuation message moved to
/// it, both chunks re-checksummed. h5py reads `v` whole.
fn v2_messages_past_the_limit() -> Vec<u8> {
    const NILS: usize = 65_537;
    let mut file = LATEST.to_vec();
    let at = file.len() as u64;
    let mut chunk = LATEST[715..815].to_vec();
    assert_eq!(&chunk[..4], b"OCHK");
    chunk.resize(chunk.len() + 4 * NILS, 0);
    let sum = lookup3(&chunk);
    chunk.extend_from_slice(&sum.to_le_bytes());
    let len = chunk.len() as u64;
    file.extend_from_slice(&chunk);
    let old = [715u64.to_le_bytes(), 104u64.to_le_bytes()].concat();
    let new = [at.to_le_bytes(), len.to_le_bytes()].concat();
    padded(patched(&file, &[(388, &old, &new)], &[(179, 443)]), 0)
}

/// A version-2 header of more messages than the 65,536 this reader holds of
/// one is left out as one it does not read, not as damaged (#2489).
#[test]
fn a_header_of_more_messages_than_this_reader_holds_is_not_called_damage() {
    let session = Session::open(v2_messages_past_the_limit()).expect("the file opens");
    let (left, cause, why) = left_out_one(&session);
    assert_eq!((left.as_str(), cause), ("v", LeftOutCause::Unsupported));
    assert_eq!(
        why,
        "the object's header has more than the 65536 messages this reader holds of one header, \
         so whether it is a dataset or a group is not known, and if it is a group, nothing in \
         it is listed. The file may be fine, or it may be damaged."
    );
    assert!(listed(&session).contains(&"c".to_string()));
}

/// `hdf5_v1_symboltable.h5` with `compressed`'s version-1 header continued
/// into one chunk of `n` NIL messages of no body, its two-byte message count
/// wrapping past 65,535 as libhdf5 writes it: h5py with `libver="earliest"`
/// writes a dataset of 66,000 attributes with a count of 472, and reads them
/// all back.
fn v1_messages(n: usize) -> Vec<u8> {
    let mut file = SYMBOL_TABLE.to_vec();
    continued(&mut file, 8000, &[(nil(0).repeat(n), n)]);
    padded(file, 0)
}

/// A version-1 header of more messages than the 65,536 this reader holds of
/// one is left out as one it does not read, not as damaged: its count can't
/// state that many, but libhdf5 writes and reads such headers (#2489).
/// h5py reads `compressed` whole from the file built here; `NOTICE.md`
/// records the run.
#[test]
fn a_version_1_header_of_more_messages_than_its_count_states_is_not_called_damage() {
    let file = v1_messages(65_537);
    assert_eq!(fnv1a(&file), V1_MESSAGES_FNV, "the file the oracle read");
    let session = Session::open(file).expect("the file opens");
    let (left, cause, why) = left_out_one(&session);
    assert_eq!(
        (left.as_str(), cause),
        ("compressed", LeftOutCause::Unsupported)
    );
    assert_eq!(
        why,
        "the object's header has more than the 65536 messages this reader holds of one header, \
         so whether it is a dataset or a group is not known, and if it is a group, nothing in \
         it is listed. The file may be fine, or it may be damaged."
    );
    let whole = Session::open(SYMBOL_TABLE.to_vec()).expect("the fixture opens");
    let within = Session::open(v1_messages(65_000)).expect("65,000 messages open");
    assert!(within.left_out().is_empty(), "{:?}", within.left_out());
    assert_eq!(values(&within, "compressed"), values(&whole, "compressed"));
}

/// The FNV-1a hash of `v1_messages(65_537)`, the file the oracle read.
const V1_MESSAGES_FNV: u64 = 0x7d5b_94fb_be10_db79;

/// `hdf5_v1_symboltable.h5` with each named dataset's header continued
/// over chunks of about 1 MiB (16 NILs of 65,528 bytes each), so each reads
/// about 15 MiB before it stops: `big` over 17 chunks, past the 16 MiB this
/// reader holds of one header (h5py reads it whole), `damaged` over 15 whose
/// last ends in a message that overruns it (h5py refuses it: "message size
/// exceeds buffer end").
/// A listing stops once the headers it leaves out have read 64 MiB between
/// them, so at the fifth such header in the order it reads them.
fn past_the_bound(big: &[&str], damaged: &[&str]) -> Vec<u8> {
    let full = || {
        let mut run = Vec::new();
        for _ in 0..16 {
            run.extend_from_slice(&nil(65_528));
        }
        (run, 16)
    };
    let mut file = SYMBOL_TABLE.to_vec();
    for &(name, header) in &V1_DATASETS {
        let runs = if big.contains(&name) {
            vec![full(); 17]
        } else if damaged.contains(&name) {
            let mut runs = vec![full(); 15];
            let last = &mut runs[14].0;
            last.truncate(last.len() - 65_536);
            // A NIL stating 64 bytes of body with 8 left in the chunk.
            last.extend_from_slice(&[0, 0, 64, 0, 0, 0, 0, 0]);
            last.extend_from_slice(&[0; 8]);
            runs
        } else {
            continue;
        };
        continued(&mut file, header, &runs);
    }
    padded(file, 0)
}

/// The refusal past the 64 MiB bound when some of the headers it left out
/// were damaged and some past what this reader holds of one header (#2489).
const DAMAGED_AND_TOO_LARGE: &str = "the object headers that could not be read came to more \
    than 64 MiB, so the file is not listed: some of them are damaged, and some are larger \
    than this reader holds of one header";

/// The refusal past the bound when every header it left out was damaged.
const TOO_DAMAGED: &str = "the object headers that could not be read came to more than 64 MiB; the file is too \
     damaged to list";

/// Past the 64 MiB bound, a damaged header read before the bound is met
/// makes the refusal damage, which it is, whether it comes before or after
/// a header past the cap, and the message names both causes when both were
/// read (#2489, #2472). Before, the file was called fine once one header
/// past the cap had been read. Only the headers read before the bound count:
/// five past the cap meet it on their own, a damaged one after them is
/// never read, and the file is refused as one that may be fine.
#[test]
fn past_the_bound_damage_read_before_it_decides_the_refusal() {
    let names: Vec<&str> = V1_DATASETS.iter().map(|&(n, _)| n).collect();
    // Five headers, all read before the bound is met: the one past the cap
    // first, or last.
    for (big, damaged) in [(&names[..1], &names[1..5]), (&names[4..5], &names[..4])] {
        let e = Session::open(past_the_bound(big, damaged)).expect_err("past the bound");
        assert_eq!(e.code(), "decode", "{big:?}: {e:?}");
        assert_eq!(
            e.message(),
            format!("parse error: {DAMAGED_AND_TOO_LARGE}"),
            "{big:?}"
        );
    }
    // Six: five damaged ones meet the bound before the one past the cap,
    // after them, is read. The file is damaged either way, and is said to be.
    let e = Session::open(past_the_bound(&names[5..6], &names[..5])).expect_err("past the bound");
    assert_eq!(e.code(), "decode", "{e:?}");
    assert_eq!(e.message(), format!("parse error: {TOO_DAMAGED}"));
    let e = Session::open(past_the_bound(&names[..1], &names[1..6])).expect_err("past the bound");
    assert_eq!(e.code(), "decode", "{e:?}");
    assert_eq!(e.message(), format!("parse error: {DAMAGED_AND_TOO_LARGE}"));
    // Five past the cap meet the bound before the damaged sixth is read.
    let e = Session::open(past_the_bound(&names[..5], &names[5..6])).expect_err("past the bound");
    assert_eq!(e.code(), "unsupported", "{e:?}");
    assert_eq!(
        e.message(),
        "this file has more than 67108864 bytes in object headers it could not read, which is \
         more than this reader holds at once. The file may be fine, or it may be damaged."
    );
    // Four damaged ones stay under the bound and are left out as damaged.
    let session = Session::open(past_the_bound(&[], &names[..4])).expect("four open");
    let left_out = session.left_out();
    assert_eq!(left_out.len(), 4, "{left_out:?}");
    for l in &left_out {
        assert_eq!(l.cause, LeftOutCause::UnreadableMetadata, "{l:?}");
    }
}

/// What a version-2 B-tree header states its node size past the 1 MiB
/// this reader holds is refused with: a limit, which a damaged size reads the
/// same as (#2489, #2472).
const NODE_PAST_LIMIT: &str = "this file has more than 1048576 bytes in one HDF5 version-2 \
    B-tree node, which is more than this reader holds at once. The file may be fine, or it \
    may be damaged.";

/// `file` with the version-2 B-tree header at `at` stating a node size of
/// 1 MiB and a byte, past the 1 MiB this reader holds, where it states 512,
/// re-checksummed, and the file padded by 2 MiB so the root node lies in it.
fn node_past_limit(file: &[u8], at: usize) -> Vec<u8> {
    let size = at + 6;
    let past = (1u32 << 20) + 1;
    padded(
        patched(
            file,
            &[(size, &512u32.to_le_bytes(), &past.to_le_bytes())],
            &[(at, at + 34)],
        ),
        2 << 20,
    )
}

/// A dataset whose dense attribute storage is past one of this reader's
/// limits is left out as one this build does not read, not as damaged
/// (#2489): the name index of `hdf5_hard_linked_dense_attributes.h5` with
/// [`node_past_limit`]. h5py reads both datasets' attributes: libhdf5 reads
/// a node of that size. Before, both were left out as damaged. Unpadded, the
/// root node runs past the end of the file, which is damage, and they are.
#[test]
fn a_dataset_whose_attribute_storage_is_past_a_limit_is_left_out_unsupported() {
    let file = node_past_limit(DENSE, 731);
    let session = Session::open(file).expect("the file opens");
    let left_out = session.left_out();
    let names: Vec<&str> = left_out.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names, ["v", "w"]);
    for l in &left_out {
        assert_eq!(l.cause, LeftOutCause::Unsupported, "{l:?}");
        assert_eq!(
            l.reason,
            format!(
                "the dataset's attribute storage is past a limit of this reader: {NODE_PAST_LIMIT}"
            )
        );
    }
    let unpadded = patched(
        DENSE,
        &[(
            737,
            &512u32.to_le_bytes(),
            &((1u32 << 20) + 1).to_le_bytes(),
        )],
        &[(731, 765)],
    );
    let session = Session::open(unpadded).expect("the file opens");
    for l in session.left_out() {
        assert_eq!(l.cause, LeftOutCause::UnreadableMetadata, "{l:?}");
        assert_eq!(
            l.reason,
            "parse error: the dataset's attribute storage is damaged: B-tree v2 root node runs \
             past end of file"
        );
    }
}

/// A dimension scale whose dense attribute storage is past one of this
/// reader's limits is left out as one this build does not read, and the
/// variable whose `DIMENSION_LIST` names it says its dimension was not read,
/// not that it was left out for damage (#2489): `hdf5_dense_attribute_scale.h5`
/// with [`node_past_limit`] on `x`'s name index (at 731). h5py reads `x`'s
/// attributes and `t`'s scale through it.
#[test]
fn a_scale_whose_attribute_storage_is_past_a_limit_is_a_dimension_not_read() {
    let whole = Session::open(DENSE_SCALE.to_vec()).expect("the fixture opens");
    assert!(whole.left_out().is_empty(), "{:?}", whole.left_out());
    let session = Session::open(node_past_limit(DENSE_SCALE, 731)).expect("the file opens");
    let (left, cause, why) = left_out_one(&session);
    assert_eq!((left.as_str(), cause), ("x", LeftOutCause::Unsupported));
    assert_eq!(
        why,
        format!(
            "the dataset's attribute storage is past a limit of this reader: {NODE_PAST_LIMIT}"
        )
    );
    let (_, unread) = NetcdfReader::from_bytes(node_past_limit(DENSE_SCALE, 731))
        .expect("the reader opens")
        .view_with_unread()
        .expect("the view resolves");
    assert_eq!(
        unread.variable("t"),
        Some(
            "attribute \"DIMENSION_LIST\" not read: a dimension it names was not read, so its \
             axes are unnamed."
        )
    );
}

/// A group whose dense links sit in a deflate-filtered fractal heap lists
/// every link, and the heap header's checksum, which follows its filter
/// fields, guards them: `hdf5_filtered_link_heap.h5`, whose heap header (at
/// 4948) is 166 bytes before its checksum, 24 of them the root block's
/// filtered size and mask and the 12-byte pipeline. Its last byte, the high
/// byte of deflate's level, changed without a new checksum still parses as
/// a pipeline, so only the checksum tells it is damaged, and the group is
/// left out as damaged, with all it holds.
#[test]
fn a_filtered_link_heap_lists_every_link_and_its_checksum_covers_the_filter() {
    let at = 4948;
    assert_eq!(&FILTERED_LINKS[at..at + 4], b"FRHP");
    assert_eq!(&FILTERED_LINKS[at + 7..at + 9], &12u16.to_le_bytes());
    let stored = u32::from_le_bytes(FILTERED_LINKS[at + 166..at + 170].try_into().unwrap());
    assert_eq!(
        lookup3(&FILTERED_LINKS[at..at + 166]),
        stored,
        "the checksum follows the filter"
    );

    let session = Session::open(FILTERED_LINKS.to_vec()).expect("the fixture opens");
    assert!(session.left_out().is_empty(), "{:?}", session.left_out());
    let names = listed(&session);
    assert_eq!(names.len(), 40, "{names:?}");
    assert!(names.iter().all(|n| n.starts_with("g/d")), "{names:?}");

    let damaged = patched(FILTERED_LINKS, &[(at + 165, &[0], &[1])], &[]);
    let session = Session::open(damaged).expect("the file opens");
    let (left, cause, why) = left_out_one(&session);
    assert_eq!(
        (left.as_str(), cause),
        ("g", LeftOutCause::UnreadableMetadata)
    );
    assert!(
        why.contains("fractal heap header checksum mismatch"),
        "{why}"
    );
    assert!(listed(&session).is_empty(), "{:?}", listed(&session));
}

/// A version-2 B-tree or fractal-heap header whose field reads past a limit
/// but whose checksum no longer matches is damage, not a limit: the
/// checksum is checked first (#2489). h5py refuses both ("incorrect
/// metadata checksum"). `hdf5_hard_linked_dense_attributes.h5` with the
/// name index's node size (at 737) made 1 MiB and a byte, padded so the
/// node lies in the file, and with the fractal heap's table width (at 695)
/// made 2048, neither re-checksummed.
#[test]
fn a_dense_store_header_past_a_limit_that_fails_its_checksum_is_damage() {
    let past = ((1u32 << 20) + 1).to_le_bytes();
    let node = padded(
        patched(DENSE, &[(737, &512u32.to_le_bytes(), &past)], &[]),
        2 << 20,
    );
    let width = patched(
        DENSE,
        &[(695, &4u16.to_le_bytes(), &2048u16.to_le_bytes())],
        &[],
    );
    for (what, file, damage) in [
        ("node size", node, "B-tree v2 header checksum mismatch"),
        (
            "table width",
            width,
            "fractal heap header checksum mismatch",
        ),
    ] {
        let session = Session::open(file).expect("the file opens");
        let left_out = session.left_out();
        let names: Vec<&str> = left_out.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["v", "w"], "{what}");
        for l in &left_out {
            assert_eq!(l.cause, LeftOutCause::UnreadableMetadata, "{what}: {l:?}");
            assert!(
                l.reason.starts_with(&format!(
                    "parse error: the dataset's attribute storage is damaged: {damage}"
                )),
                "{what}: {}",
                l.reason
            );
        }
    }
}

/// A nested group whose links are past one of this reader's limits is left
/// out as one this build does not read, with nothing in it listed (#2489):
/// `g`'s link-name index in `hdf5_huge_link_name.h5` with
/// [`node_past_limit`]. h5py lists `g`'s ten links. Before, `g` was left out
/// as damaged.
#[test]
fn a_group_whose_links_are_past_a_limit_is_left_out_unsupported() {
    let file = node_past_limit(HUGE_LINK_NAME, 1843);
    let session = Session::open(file).expect("the file opens");
    let (left, cause, why) = left_out_one(&session);
    assert_eq!((left.as_str(), cause), ("g", LeftOutCause::Unsupported));
    assert_eq!(
        why,
        format!(
            "the group's links are past a limit of this reader, so nothing in it is listed: \
             {NODE_PAST_LIMIT}"
        )
    );
}

/// Bob Jenkins' lookup3 `hashlittle` with seed 0, the checksum of a
/// version-2 object-header chunk (HDF5 file format specification 4.0, III.E).
fn lookup3(data: &[u8]) -> u32 {
    let mut a = 0xdead_beef_u32.wrapping_add(data.len() as u32);
    let (mut b, mut c) = (a, a);
    let word = |s: &[u8]| {
        let mut w = [0u8; 4];
        w[..s.len()].copy_from_slice(s);
        u32::from_le_bytes(w)
    };
    let mut k = data;
    while k.len() > 12 {
        a = a.wrapping_add(word(&k[0..4]));
        b = b.wrapping_add(word(&k[4..8]));
        c = c.wrapping_add(word(&k[8..12]));
        a = a.wrapping_sub(c) ^ c.rotate_left(4);
        c = c.wrapping_add(b);
        b = b.wrapping_sub(a) ^ a.rotate_left(6);
        a = a.wrapping_add(c);
        c = c.wrapping_sub(b) ^ b.rotate_left(8);
        b = b.wrapping_add(a);
        a = a.wrapping_sub(c) ^ c.rotate_left(16);
        c = c.wrapping_add(b);
        b = b.wrapping_sub(a) ^ a.rotate_left(19);
        a = a.wrapping_add(c);
        c = c.wrapping_sub(b) ^ b.rotate_left(4);
        b = b.wrapping_add(a);
        k = &k[12..];
    }
    if k.is_empty() {
        return c;
    }
    a = a.wrapping_add(word(&k[..k.len().min(4)]));
    b = b.wrapping_add(k.get(4..).map_or(0, |s| word(&s[..s.len().min(4)])));
    c = c.wrapping_add(k.get(8..).map_or(0, word));
    c ^= b;
    c = c.wrapping_sub(b.rotate_left(14));
    a ^= c;
    a = a.wrapping_sub(c.rotate_left(11));
    b ^= a;
    b = b.wrapping_sub(a.rotate_left(25));
    c ^= b;
    c = c.wrapping_sub(b.rotate_left(16));
    a ^= c;
    a = a.wrapping_sub(c.rotate_left(4));
    b ^= a;
    b = b.wrapping_sub(a.rotate_left(14));
    c ^= b;
    c = c.wrapping_sub(b.rotate_left(24));
    c
}

/// `mosaic`'s layout message, at 1625 in the header chunk at 1519, is
/// `version 4, class 3`. HDF5 file format specification 4.0, IV.A.3.i: the
/// layout classes of a version 3 message are 0 to 2, and "Virtual: This is
/// only supported for version 4 of the Data Layout message". So the same
/// message at version 3 is damage, not a virtual dataset (#2563). libhdf5
/// refuses it too (`H5O__layout_decode`, "invalid layout version with virtual
/// layout").
#[test]
fn a_virtual_layout_class_at_message_version_3_is_damage() {
    let file = patched(VIRTUAL, &[(1625, &[4, 3], &[3, 3])], &[(1519, 1799)]);
    let session = Session::open(file).expect("the rest of the file opens");
    let (name, cause, reason) = left_out_one(&session);
    assert_eq!(name, "mosaic");
    assert_eq!(cause, LeftOutCause::UnreadableMetadata);
    assert_eq!(
        reason,
        "parse error: HDF5 virtual dataset layout (class 3) in a version 3 data \
         layout message, which the format defines from version 4"
    );
    assert!(session.undecodable().is_empty());
    assert_eq!(listed(&session), ["east", "field", "west", "x", "y"]);
}
