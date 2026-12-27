//! String attributes the text budget leaves out are reported, not dropped
//! without a word (#1556).
//!
//! One listing keeps at most 16 MiB of string attribute text (#1549). A
//! string that does not fit in what is left is left out, and the listing used
//! to skip it quietly: a time axis whose `calendar` did not fit had its
//! `noleap` times dated as Gregorian (#1033). A variable whose attributes the
//! budget cut is still listed, without them, as 0.6.0 promised for anything
//! but a datatype outside the decoded subset (#1681), and the reader names
//! the attributes it lacks, and why, beside it (#1604). The global
//! attributes are read first, and since the view has nowhere to say one is
//! missing, those the budget leaves out are dropped, the file opens with the
//! rest, and the session names them in one line (#1604). A string left out
//! is charged nothing, so a later one that fits still reads (#1568): one
//! oversized global does not cut every variable's attributes.
//!
//! A string whose global-heap reference is damaged is reported the same
//! way, as damage rather than as text past the budget (#1569), and a string
//! past the budget is refused before its text is read, so a file of many
//! references to one large string reads it once.
//!
//! Whatever a variable loses, descriptive text such as `long_name` or a
//! `units` or `calendar`, it is kept without it and the loss is named on it
//! (#1569, #1681). Nothing leaves a variable out for its attributes.
//!
//! The inputs are built here from `netcdf4_string_attributes.nc` (provenance
//! in the NetCDF fixtures' `NOTICE.md`): a global-heap collection holding one
//! large string is appended, and string attributes are pointed at it, so the
//! text they refer to passes the budget while the file stays small enough to
//! build in a test.

use fieldglass::Selection;
use fieldglass::Session;
use fieldglass_core::array::{ArrayError, AttributeValue, attribute};
use fieldglass_netcdf::{AttributesNotRead, FieldglassError, NetcdfReader};

const STRINGS: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_string_attributes.nc");

/// The one global-heap collection libhdf5 wrote the fixture's strings into.
const COLLECTION: u64 = 2048;

/// The 16 MiB of string text one listing reads.
const BUDGET: usize = 16 << 20;

/// The Jenkins lookup3 hash HDF5 checksums metadata with (`H5_checksum_lookup3`,
/// initial value 0).
fn lookup3(data: &[u8]) -> u32 {
    fn rot(x: u32, k: u32) -> u32 {
        x.rotate_left(k)
    }
    let mut a = 0xdeadbeef_u32.wrapping_add(data.len() as u32);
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
        a = a.wrapping_sub(c);
        a ^= rot(c, 4);
        c = c.wrapping_add(b);
        b = b.wrapping_sub(a);
        b ^= rot(a, 6);
        a = a.wrapping_add(c);
        c = c.wrapping_sub(b);
        c ^= rot(b, 8);
        b = b.wrapping_add(a);
        a = a.wrapping_sub(c);
        a ^= rot(c, 16);
        c = c.wrapping_add(b);
        b = b.wrapping_sub(a);
        b ^= rot(a, 19);
        a = a.wrapping_add(c);
        c = c.wrapping_sub(b);
        c ^= rot(b, 4);
        b = b.wrapping_add(a);
        k = &k[12..];
    }
    if k.is_empty() {
        return c;
    }
    let tail = |s: &[u8]| {
        if s.is_empty() {
            0
        } else {
            word(&s[..s.len().min(4)])
        }
    };
    a = a.wrapping_add(tail(k));
    b = b.wrapping_add(tail(k.get(4..).unwrap_or(&[])));
    c = c.wrapping_add(tail(k.get(8..).unwrap_or(&[])));
    c ^= b;
    c = c.wrapping_sub(rot(b, 14));
    a ^= c;
    a = a.wrapping_sub(rot(c, 11));
    b ^= a;
    b = b.wrapping_sub(rot(a, 25));
    c ^= b;
    c = c.wrapping_sub(rot(b, 16));
    a ^= c;
    a = a.wrapping_sub(rot(c, 4));
    b ^= a;
    b = b.wrapping_sub(rot(a, 14));
    c ^= b;
    c = c.wrapping_sub(rot(b, 24));
    c
}

/// Every object in the fixture's collection: index and data.
fn objects(file: &[u8]) -> Vec<(u32, Vec<u8>)> {
    let at = COLLECTION as usize;
    assert_eq!(&file[at..at + 4], b"GCOL");
    let end = at + u64::from_le_bytes(file[at + 8..at + 16].try_into().unwrap()) as usize;
    let mut pos = at + 16;
    let mut out = Vec::new();
    while pos + 16 <= end {
        let index = u16::from_le_bytes([file[pos], file[pos + 1]]);
        if index == 0 {
            break;
        }
        let size = u64::from_le_bytes(file[pos + 8..pos + 16].try_into().unwrap()) as usize;
        out.push((u32::from(index), file[pos + 16..pos + 16 + size].to_vec()));
        pos += 16 + size.next_multiple_of(8);
    }
    out
}

/// The one place `needle` occurs in `file`.
fn only(file: &[u8], needle: &[u8]) -> usize {
    let at: Vec<usize> = file
        .windows(needle.len())
        .enumerate()
        .filter(|(_, w)| *w == needle)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(
        at.len(),
        1,
        "{:?} occurs once",
        String::from_utf8_lossy(needle)
    );
    at[0]
}

/// A global-heap ID: string length, collection address, object index.
fn heap_id(len: usize, collection: u64, index: u32) -> Vec<u8> {
    let mut id = (len as u32).to_le_bytes().to_vec();
    id.extend_from_slice(&collection.to_le_bytes());
    id.extend_from_slice(&index.to_le_bytes());
    id
}

/// `file` with a collection holding one `size`-byte string of `x` appended,
/// and every string attribute whose text starts with one of `texts` pointed
/// at it.
fn pointed_at_a_large_string(mut file: Vec<u8>, texts: &[&[u8]], size: usize) -> Vec<u8> {
    let objects = objects(&file);
    file.resize(file.len().next_multiple_of(8), 0);
    let large = file.len() as u64;
    let mut collection = b"GCOL".to_vec();
    collection.extend_from_slice(&[1, 0, 0, 0]);
    collection.extend_from_slice(&0u64.to_le_bytes());
    collection.extend_from_slice(&1u16.to_le_bytes());
    collection.extend_from_slice(&[1, 0, 0, 0, 0, 0]);
    collection.extend_from_slice(&(size as u64).to_le_bytes());
    collection.resize(collection.len() + size.next_multiple_of(8), b'x');
    collection.extend_from_slice(&[0u8; 16]);
    let total = collection.len() as u64;
    collection[8..16].copy_from_slice(&total.to_le_bytes());

    let mut pointed = 0;
    for (index, data) in &objects {
        if !texts.iter().any(|t| data.starts_with(t)) {
            continue;
        }
        let at = only(&file, &heap_id(data.len(), COLLECTION, *index));
        patch(&mut file, at, &heap_id(size, large, 1));
        pointed += 1;
    }
    assert!(pointed > 0, "some attribute points at the large string");
    file.extend_from_slice(&collection);
    file
}

/// Every structure signature in the fixture, for finding where one ends.
const SIGNATURES: [&[u8; 4]; 8] = [
    b"OHDR", b"OCHK", b"GCOL", b"FRHP", b"FHDB", b"FHIB", b"BTHD", b"BTLF",
];

/// Write `bytes` at `at`, and re-checksum the version-2 object-header chunk
/// or the fractal heap direct block holding them, if one does: a chunk ends
/// in a lookup3 checksum of everything before it, and a direct block keeps
/// one of the whole block, read with its own four bytes as zero, after its
/// header address and block offset (#2518). Nothing else here is patched.
fn patch(file: &mut [u8], at: usize, bytes: &[u8]) {
    let signature_at = |pos: usize| SIGNATURES.iter().any(|s| file[pos..].starts_with(*s));
    let start = (0..at).rev().find(|&pos| signature_at(pos));
    if let Some(block) = start.filter(|&pos| file[pos..].starts_with(b"FHDB")) {
        let (sum_at, size) = direct_block_checksum(file, block);
        file[at..at + bytes.len()].copy_from_slice(bytes);
        assert!(
            at + bytes.len() <= block + size,
            "the patch is in the block"
        );
        let image = &mut file[block..block + size];
        image[sum_at..sum_at + 4].fill(0);
        let sum = lookup3(image);
        image[sum_at..sum_at + 4].copy_from_slice(&sum.to_le_bytes());
        return;
    }
    let next = (at..file.len() - 4)
        .find(|&pos| signature_at(pos))
        .unwrap_or(file.len() - 4);
    let chunk =
        start.filter(|&pos| file[pos..].starts_with(b"OHDR") || file[pos..].starts_with(b"OCHK"));
    let end = chunk.map(|chunk| {
        (at + bytes.len()..=next)
            .find(|&end| {
                lookup3(&file[chunk..end])
                    == u32::from_le_bytes(file[end..end + 4].try_into().unwrap())
            })
            .expect("the chunk's checksum")
    });
    file[at..at + bytes.len()].copy_from_slice(bytes);
    if let (Some(chunk), Some(end)) = (chunk, end) {
        let sum = lookup3(&file[chunk..end]);
        file[end..end + 4].copy_from_slice(&sum.to_le_bytes());
    }
}

/// Where the direct block at `block` keeps its checksum, and its size: the
/// block offset is one to eight bytes and the size a power of two, so the
/// pair whose checksum matches is the block's.
fn direct_block_checksum(file: &[u8], block: usize) -> (usize, usize) {
    for sum_at in 14..=21 {
        let stored =
            u32::from_le_bytes(file[block + sum_at..block + sum_at + 4].try_into().unwrap());
        for size in (6..=16).map(|bits| 1usize << bits) {
            let Some(image) = file.get(block..block + size) else {
                break;
            };
            let mut image = image.to_vec();
            image[sum_at..sum_at + 4].fill(0);
            if lookup3(&image) == stored {
                return (sum_at, size);
            }
        }
    }
    panic!("no checksum found for the direct block at {block}");
}

/// `file` with its variable `dense` renamed `tense`, so it is listed after
/// `temperature` and before `time`. The root group's links are in its
/// version-2 object header, whose chunk is checksummed.
fn dense_renamed_tense(mut file: Vec<u8>) -> Vec<u8> {
    let at = only(&file, b"\x05dense");
    patch(&mut file, at + 1, b"t");
    file
}

/// The fixture with `tense`'s twelve notes, and `time`'s `calendar`, each
/// 1.5 MiB, nineteen and a half in all. The budget runs out on `tense`,
/// after `lat`, `lon` and `temperature`: ten notes fit and two do not. What
/// is left, under 1 MiB, is not room for `time`'s `calendar`, but is for its
/// short `units` and `standard_name`.
fn variables_past_the_budget() -> Vec<u8> {
    let file = dense_renamed_tense(STRINGS.to_vec());
    pointed_at_a_large_string(file, &[b"dense note", b"noleap"], 3 << 19)
}

/// The fixture with its string globals, `title` and the two `keywords`, each
/// 6 MiB: past the budget before any variable is read.
fn globals_past_the_budget() -> Vec<u8> {
    pointed_at_a_large_string(
        STRINGS.to_vec(),
        &[b"fieldglass NC_STRING", b"one", b"two"],
        6 << 20,
    )
}

/// `file` with the link named `temperature` pointed at the object `time`
/// names, so that one dataset is reached by two hard links and
/// `temperature`'s own object by none. `temperature`'s link is in a
/// checksummed continuation chunk; `time`'s is only read.
fn temperature_linked_to_time(mut file: Vec<u8>) -> Vec<u8> {
    let time = only(&file, b"\x04time") + 5;
    let target = file[time..time + 8].to_vec();
    assert_eq!(target, 409u64.to_le_bytes(), "`time`'s object header");
    let temperature = only(&file, b"\x0btemperature") + 12;
    patch(&mut file, temperature, &target);
    file
}

/// `file` with `time` made the pure-dimension placeholder netCDF-C writes for
/// a dimension with no coordinate variable. Its object header has a 120-byte
/// null message, which becomes a `NAME` attribute holding the placeholder
/// text. Header messages are listed before the dense attributes, so it is
/// the `NAME` read; `time`'s own string attributes stay dense.
fn time_made_a_pure_dimension(mut file: Vec<u8>) -> Vec<u8> {
    const TIME_HEADER: usize = 409;
    const NULL_MESSAGE: usize = 547;
    const BODY: usize = 120;
    assert_eq!(&file[TIME_HEADER..TIME_HEADER + 4], b"OHDR");
    assert_eq!(file[NULL_MESSAGE], 0, "a null message");
    assert_eq!(
        u16::from_le_bytes([file[NULL_MESSAGE + 1], file[NULL_MESSAGE + 2]]),
        BODY as u16
    );
    let text_len = BODY - 26;
    let mut message = vec![0x0c, BODY as u8, 0, 0, 0, 0];
    // Version 3, no flags, name 5, datatype 8 and dataspace 4 bytes, ASCII.
    message.extend_from_slice(&[3, 0, 5, 0, 8, 0, 4, 0, 0]);
    message.extend_from_slice(b"NAME\0");
    // A null-terminated fixed-length string, and a scalar dataspace.
    message.extend_from_slice(&[0x13, 0, 0, 0]);
    message.extend_from_slice(&(text_len as u32).to_le_bytes());
    message.extend_from_slice(&[2, 0, 0, 0]);
    let mut text = format!(
        "This is a netCDF dimension but not a netCDF variable.{:>10}",
        3
    )
    .into_bytes();
    text.resize(text_len, 0);
    message.extend_from_slice(&text);
    assert_eq!(message.len(), 6 + BODY);
    patch(&mut file, NULL_MESSAGE, &message);
    file
}

/// The global-heap object headers one listing scans, across every
/// collection (`MAX_GLOBAL_HEAP_OBJECTS`).
const OBJECT_BUDGET: usize = 1 << 20;

/// `file` with a collection appended that holds `count` empty objects and
/// then `noleap`, and `time`'s `calendar` pointed at that last object. The
/// empty objects' indices repeat, as a valid file's never would, but none is
/// the one looked up, so no lookup is refused for a repeat.
fn calendar_behind_empty_objects(file: Vec<u8>, count: usize) -> Vec<u8> {
    text_behind_empty_objects(file, b"noleap", count)
}

/// `file` with a collection appended that holds `count` empty objects and
/// then `text`, and the string attribute whose text it is pointed at that
/// last object, as [`calendar_behind_empty_objects`] does for `noleap`.
fn text_behind_empty_objects(mut file: Vec<u8>, text: &[u8], count: usize) -> Vec<u8> {
    let (index, data) = objects(&file)
        .into_iter()
        .find(|(_, data)| data == text)
        .expect("the text's object");
    file.resize(file.len().next_multiple_of(8), 0);
    let large = file.len() as u64;
    let mut collection = b"GCOL".to_vec();
    collection.extend_from_slice(&[1, 0, 0, 0]);
    collection.extend_from_slice(&0u64.to_le_bytes());
    for k in 0..count {
        let index = 2 + (k % 65_000) as u16;
        collection.extend_from_slice(&index.to_le_bytes());
        collection.extend_from_slice(&[1, 0, 0, 0, 0, 0]);
        collection.extend_from_slice(&0u64.to_le_bytes());
    }
    collection.extend_from_slice(&1u16.to_le_bytes());
    collection.extend_from_slice(&[1, 0, 0, 0, 0, 0]);
    collection.extend_from_slice(&(data.len() as u64).to_le_bytes());
    collection.extend_from_slice(&data);
    collection.resize(collection.len().next_multiple_of(8), 0);
    collection.extend_from_slice(&[0u8; 16]);
    let total = collection.len() as u64;
    collection[8..16].copy_from_slice(&total.to_le_bytes());
    let at = only(&file, &heap_id(data.len(), COLLECTION, index));
    patch(&mut file, at, &heap_id(data.len(), large, 1));
    file.extend_from_slice(&collection);
    file
}

/// The calendar behind the whole object budget: the scan for it passes the
/// budget before it gets there.
fn calendar_past_the_object_budget() -> Vec<u8> {
    calendar_behind_empty_objects(STRINGS.to_vec(), OBJECT_BUDGET)
}

fn reader(file: Vec<u8>) -> NetcdfReader<Vec<u8>> {
    NetcdfReader::from_bytes(file).expect("the file opens")
}

/// The text budget's refusal, as a note names it.
fn past_the_text_budget() -> String {
    FieldglassError::Array(ArrayError::listing_may_be_too_large(
        "bytes of HDF5 string attribute text in one listing",
        BUDGET as u64,
        None,
    ))
    .to_string()
}

#[test]
fn the_variables_the_budget_cut_are_named_with_what_they_lack() {
    let (view, unread) = reader(variables_past_the_budget())
        .view_with_unread()
        .expect("the view resolves");
    // No variable is left out for what it lost (#1681).
    assert!(view.unsupported.is_empty(), "{:?}", view.unsupported);
    let vars: Vec<&str> = view.vars.iter().map(|v| v.array.name.as_str()).collect();
    assert_eq!(vars, ["lat", "lon", "temperature", "tense", "time"]);
    // Only what does not fit is cut: `time`'s short `standard_name` and
    // `units` still fit after its `calendar` did not (#1568).
    let time = &view.vars[4].array;
    assert!(attribute(&time.attributes, "calendar").is_none());
    assert!(attribute(&time.attributes, "units").is_some());
    assert!(attribute(&time.attributes, "standard_name").is_some());
    let refusal = past_the_text_budget();
    assert_eq!(
        unread.variable("time"),
        Some(format!("attribute \"calendar\" not read: {refusal}").as_str())
    );

    // What the budget did not cut is all there: the variables read before
    // it ran out, the dimension `time` names, and the global attributes,
    // which are read first. `tense` lost two notes, the last two in the
    // dense store's order, and is named with them.
    let notes: Vec<&str> = view.vars[3]
        .array
        .attributes
        .iter()
        .map(|a| a.name.as_str())
        .filter(|n| n.starts_with("note_"))
        .collect();
    assert_eq!(notes.len(), 10, "{notes:?}");
    assert!(!notes.contains(&"note_08") && !notes.contains(&"note_10"));
    assert_eq!(
        unread.variable("tense"),
        Some(format!("attributes \"note_08\", \"note_10\" not read: {refusal}").as_str())
    );
    assert_eq!(unread.variables().count(), 2, "{unread:?}");
    assert_eq!(unread.global(), None);
    let temperature = &view.vars[2].array;
    assert_eq!(temperature.dimensions, ["time", "lat", "lon"]);
    assert_eq!(
        attribute(&temperature.attributes, "units").and_then(AttributeValue::text),
        Some("K")
    );
    assert!(view.dims.iter().any(|d| d.name == "time" && d.length == 3));
    for name in ["title", "keywords", "history"] {
        assert!(
            view.global_attrs.iter().any(|a| a.name == name),
            "global {name}"
        );
    }
}

/// A dataset reached by two hard links is listed, and named with what it
/// lacks, under both names, not only the first one it was described under.
/// Here `temperature` is linked to `time`'s object, whose `calendar` is
/// damaged.
#[test]
fn a_cut_dataset_is_named_under_each_of_its_links() {
    let (view, unread) = reader(temperature_linked_to_time(strings_damaged(&[b"noleap"])))
        .view_with_unread()
        .expect("the view resolves");
    assert!(view.unsupported.is_empty(), "{:?}", view.unsupported);
    let vars: Vec<&str> = view.vars.iter().map(|v| v.array.name.as_str()).collect();
    assert_eq!(vars, ["dense", "lat", "lon", "temperature", "time"]);
    let names: Vec<&str> = unread.variables().map(|(name, _)| name).collect();
    assert_eq!(names, ["temperature", "time"], "{unread:?}");
    assert_eq!(unread.variable("temperature"), unread.variable("time"));
    assert_eq!(
        unread.variable("time"),
        Some("attribute \"calendar\" not read: the file's record of the text is damaged.")
    );
}

/// A pure-dimension placeholder whose string attributes the budget cut is
/// still a dimension, and is not listed as a variable left out: none of its
/// attributes would be shown, so the cut loses nothing.
#[test]
fn a_cut_pure_dimension_is_not_listed_as_a_variable() {
    let view = reader(time_made_a_pure_dimension(variables_past_the_budget()))
        .view()
        .expect("the view resolves");
    // `tense` lost two notes, and is kept (#1569).
    assert!(view.unsupported.is_empty(), "{:?}", view.unsupported);
    let vars: Vec<&str> = view.vars.iter().map(|v| v.array.name.as_str()).collect();
    assert_eq!(vars, ["lat", "lon", "temperature", "tense"]);
    assert_eq!(view.vars[2].array.dimensions, ["time", "lat", "lon"]);
    assert!(view.dims.iter().any(|d| d.name == "time" && d.length == 3));
}

/// Under the budget, the placeholder surgery reads back as netCDF-C's own:
/// `time` is a dimension with no variable.
#[test]
fn the_built_pure_dimension_reads_as_one() {
    let view = reader(time_made_a_pure_dimension(STRINGS.to_vec()))
        .view()
        .expect("the view resolves");
    assert!(view.unsupported.is_empty(), "{:?}", view.unsupported);
    assert!(view.vars.iter().all(|v| v.array.name != "time"));
    assert!(view.dims.iter().any(|d| d.name == "time" && d.length == 3));
}

/// A string attribute whose object lies past the global-heap object budget
/// is reported like one past the text budget: the budget is a policy cap
/// (ADR-0016 decision 4), so it is `ListingTooLarge`, and the attribute is
/// named on `time` rather than dropped without a word. `time` stays listed
/// (#1681), so its values still label the axis.
#[test]
fn a_calendar_past_the_object_budget_is_reported() {
    let file = calendar_past_the_object_budget();
    let (view, unread) = reader(file.clone())
        .view_with_unread()
        .expect("the view resolves");
    assert!(view.unsupported.is_empty(), "{:?}", view.unsupported);
    let refusal = FieldglassError::Array(ArrayError::ListingTooLarge {
        what: "HDF5 global-heap objects",
        limit: OBJECT_BUDGET as u64,
    })
    .to_string();
    let note = format!("attribute \"calendar\" not read: {refusal}");
    assert_eq!(unread.variable("time"), Some(note.as_str()));
    let session = Session::open(file).expect("the file opens");
    assert!(session.left_out().is_empty(), "{:?}", session.left_out());
    let temperature = session
        .variables()
        .iter()
        .position(|v| v.name == "temperature")
        .expect("temperature is renderable") as u32;
    let time = session.axis_values(temperature, 0).expect("the time axis");
    assert!(time.coordinates.is_some(), "time keeps its values");
    assert_eq!(time.calendar, None, "the calendar was not read");
}

/// String attributes share one global-heap object budget across every
/// collection they name (ADR-0016 decision 4). Here `temperature`'s `units`
/// and `time`'s `calendar` each sit in a collection of their own, behind a
/// little over half the budget of empty objects. Each collection alone is
/// within the budget, but the two together pass it. `temperature` is read
/// first, so its `units` reads, and `time` is kept with a note that its
/// `calendar` was not read.
///
/// `DIMENSION_LIST` resolution counts the budget per collection instead
/// (#1698). 0.6.0 read no string attribute from the global heap, so this
/// shared budget hides nothing 0.6.0 showed.
#[test]
fn string_attributes_share_the_object_budget_across_collections() {
    let half = OBJECT_BUDGET / 2 + 1_000;
    let file = text_behind_empty_objects(
        calendar_behind_empty_objects(STRINGS.to_vec(), half),
        b"K",
        half,
    );
    let (view, unread) = reader(file.clone())
        .view_with_unread()
        .expect("the view resolves");
    assert!(view.unsupported.is_empty(), "{:?}", view.unsupported);
    let temperature = view.vars.iter().find(|v| v.array.name == "temperature");
    let units = attribute(&temperature.unwrap().array.attributes, "units");
    assert_eq!(units.and_then(AttributeValue::text), Some("K"));
    assert_eq!(unread.variable("temperature"), None);
    let time = view.vars.iter().find(|v| v.array.name == "time").unwrap();
    assert_eq!(attribute(&time.array.attributes, "calendar"), None);
    let refusal = FieldglassError::Array(ArrayError::ListingTooLarge {
        what: "HDF5 global-heap objects",
        limit: OBJECT_BUDGET as u64,
    })
    .to_string();
    let note = format!("attribute \"calendar\" not read: {refusal}");
    assert_eq!(unread.variable("time"), Some(note.as_str()));
    let session = Session::open(file).expect("the file opens");
    assert!(session.left_out().is_empty(), "{:?}", session.left_out());
    assert_eq!(note_on(&session, "temperature"), None);
}

/// The same input with a thousand objects fewer reads whole: the calendar's
/// new home holds `noleap`, read past every empty object before it, so the
/// budget is what the test above meets.
#[test]
fn a_calendar_within_the_object_budget_reads() {
    let file = calendar_behind_empty_objects(STRINGS.to_vec(), OBJECT_BUDGET - 1_000);
    let view = reader(file).view().expect("the view resolves");
    assert!(view.unsupported.is_empty(), "{:?}", view.unsupported);
    let time = view.vars.iter().find(|v| v.array.name == "time").unwrap();
    assert_eq!(
        attribute(&time.array.attributes, "calendar").and_then(AttributeValue::text),
        Some("noleap")
    );
}

/// The #1033 case: the time variable whose `calendar` the budget cut is
/// listed, and the reader says on it that its `calendar` was not read and
/// why (#1604, #1681). `time` is a coordinate, which the session does not
/// offer as a variable, so the note is the view's, as the metadata page
/// shows it.
#[test]
fn a_later_calendar_the_budget_cut_is_named_on_its_variable() {
    let file = variables_past_the_budget();
    let session = Session::open(file.clone()).expect("the file opens");
    assert!(session.left_out().is_empty(), "{:?}", session.left_out());
    let note = not_read(file, "time").expect("time names what it lacks");
    assert_eq!(
        note,
        format!(
            "attribute \"calendar\" not read: {}",
            past_the_text_budget()
        )
    );
    assert!(
        note.ends_with("The file may be fine, or it may be damaged."),
        "{note}"
    );
    let temperature = session
        .variables()
        .iter()
        .position(|v| v.name == "temperature")
        .expect("temperature is renderable") as u32;
    let time = session.axis_values(temperature, 0).expect("the time axis");
    assert_eq!(time.dimension, "time");
    assert_eq!(time.length, 3);
    assert_eq!(time.calendar, None);
    assert_time_not_dated(&session, "its calendar was not read");
}

/// The time axis of `temperature` is not dated, and says why, on its axis
/// and on a line along it (#1687). Its `units` read whole, and its calendar
/// is `None`, which a host would read as `standard`: without the note, its
/// `noleap` days would be dated as Gregorian. The structured names say the
/// calendar was lost, which is what the session decides from.
fn assert_time_not_dated(session: &Session, why: &str) {
    let temperature = session
        .variables()
        .iter()
        .position(|v| v.name == "temperature")
        .expect("temperature is renderable") as u32;
    let note = format!("not shown as a date: {why}");
    let time = session.axis_values(temperature, 0).expect("the time axis");
    assert_eq!(time.units.as_deref(), Some("days since 2000-01-01"));
    assert_eq!(time.not_dated.as_deref(), Some(note.as_str()));
    let line = session
        .decode_line(
            temperature,
            0,
            &first_steps(session, temperature, &[0]),
            &fieldglass::DecodeOptions::default(),
        )
        .expect("a line through time");
    assert_eq!(line.coordinate_calendar, None);
    assert_eq!(line.coordinate_not_dated.as_deref(), Some(note.as_str()));
    let json = serde_json::to_value(&line).expect("serializes");
    assert_eq!(json["coordinateNotDated"], note.as_str(), "{json}");
    // The latitude and longitude axes lost nothing, and say nothing.
    for dim in [1, 2] {
        let axis = session.axis_values(temperature, dim).expect("an axis");
        assert_eq!(axis.not_dated, None, "{}", axis.dimension);
    }
}

/// The names the session decides from are the reader's structured record,
/// every one of them, not the note's words (#1687): `time` lost its
/// `calendar` to the budget, and `tense` its two notes.
#[test]
fn the_names_the_budget_cut_are_given_whole() {
    use fieldglass_core::array::ArraySource;
    let (view, unread) = reader(variables_past_the_budget())
        .view_with_unread()
        .expect("the view resolves");
    let names = |variable: &str| -> Vec<String> {
        unread
            .variable_names(variable)
            .map(|n| n.names().map(str::to_string).collect())
            .unwrap_or_default()
    };
    assert_eq!(names("time"), ["calendar"]);
    assert_eq!(names("tense"), ["note_08", "note_10"]);
    assert_eq!(names("temperature"), Vec::<String>::new());
    let keys: Vec<&str> = unread.names().map(|(name, _)| name).collect();
    let notes: Vec<&str> = unread.variables().map(|(name, _)| name).collect();
    assert_eq!(keys, notes, "one entry beside each note");
    let time = unread.variable_names("time").unwrap();
    assert_eq!(time.read_in_part().count(), 0);
    assert_eq!(time.unnamed(), 0);

    // Through the seam, under the names it presents.
    let reader = reader(variables_past_the_budget());
    let arrays = fieldglass_netcdf::NetcdfArrays::new(&reader, &view).with_unread(unread.clone());
    let seam = arrays
        .unread_attribute_names("time")
        .expect("time lost one");
    assert_eq!(seam.names().collect::<Vec<_>>(), ["calendar"]);
    assert_eq!(arrays.unread_attribute_names("lat"), None);
    assert_eq!(
        arrays.unread_attribute_names("time").is_some(),
        arrays.attributes_not_read("time").is_some()
    );
}

/// A cut that names more than the note's eight attributes still names every
/// one in the structured record (#1687): the note counts the rest.
#[test]
fn every_name_past_the_notes_eight_is_given() {
    // `tense`'s twelve notes, every one past what is left of the budget.
    let file = pointed_at_a_large_string(
        dense_renamed_tense(STRINGS.to_vec()),
        &[b"dense note"],
        17 << 20,
    );
    let (_, unread) = reader(file).view_with_unread().expect("the view resolves");
    let note = unread.variable("tense").expect("tense lost its notes");
    let names: Vec<&str> = unread
        .variable_names("tense")
        .expect("named")
        .names()
        .collect();
    assert_eq!(names.len(), 12, "{names:?}");
    assert!(names.contains(&"note_11"), "{names:?}");
    assert!(
        note.contains("and 4 more") && !note.contains("note_11"),
        "{note}"
    );
}

/// Global attributes past the budget do not refuse the file: it opens with
/// the globals that fit, and the ones the budget cut are left out. The view
/// has nowhere to say a global attribute is missing, so the session names
/// them in one line beside it (#1604).
#[test]
fn global_attributes_past_the_budget_are_left_out_and_the_file_opens() {
    let view = reader(globals_past_the_budget())
        .view()
        .map_err(|err| err.to_string())
        .expect("the file opens");
    let globals: Vec<&str> = view.global_attrs.iter().map(|a| a.name.as_str()).collect();
    // `title`'s 6 MiB fit; `keywords`, two more of 6 MiB, do not.
    assert_eq!(globals, ["history", "title"]);
    assert_eq!(
        attribute(&view.global_attrs, "history").and_then(AttributeValue::text),
        Some("written by tools/build_netcdf4_string_attribute_fixtures.py")
    );
    let title = attribute(&view.global_attrs, "title").and_then(AttributeValue::text);
    assert_eq!(title.map(str::len), Some(6 << 20));
    let session = Session::open(globals_past_the_budget())
        .map_err(|err| err.to_string())
        .expect("the session opens");
    let note = session
        .global_attributes_not_read()
        .expect("the cut globals are named");
    assert!(note.contains("\"keywords\""), "{note}");
    assert!(!note.contains("\"title\""), "{note}");
}

/// One global too large for what is left of the budget is left out, and
/// charged nothing: the variables, read after it, keep every attribute they
/// have (#1568). Charged, it put the count past the budget, so every later
/// string was refused however short, and every variable with a string
/// attribute was left out, `time` with its `calendar`.
#[test]
fn an_oversized_global_leaves_the_variables_their_attributes() {
    let view = reader(globals_past_the_budget())
        .view()
        .map_err(|err| err.to_string())
        .expect("the file opens");
    assert!(view.unsupported.is_empty(), "{:?}", view.unsupported);
    // Every variable is as the fixture has it, attributes and all.
    let plain = reader(STRINGS.to_vec()).view().expect("the fixture opens");
    let described = |vars: &[fieldglass_netcdf::VarView]| {
        vars.iter()
            .map(|v| (v.array.name.clone(), v.array.attributes.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(described(&view.vars), described(&plain.vars));
    let time = view.vars.iter().find(|v| v.array.name == "time").unwrap();
    assert_eq!(
        attribute(&time.array.attributes, "calendar").and_then(AttributeValue::text),
        Some("noleap")
    );
    // The text kept is within the budget: `title`'s 6 MiB and everything
    // short, not `keywords`' 12 MiB too.
    let text: usize = view
        .global_attrs
        .iter()
        .chain(view.vars.iter().flat_map(|v| &v.array.attributes))
        .filter_map(|a| a.value.text())
        .map(str::len)
        .sum();
    assert!(text <= BUDGET, "{text} bytes of text kept");
    assert!(text > 6 << 20, "{text} bytes of text kept");
}

/// The surgery leaves the file valid: under the budget, every attribute it
/// touches reads back as the large string.
#[test]
fn the_built_inputs_read_back_under_the_budget() {
    let file = pointed_at_a_large_string(
        dense_renamed_tense(STRINGS.to_vec()),
        &[b"dense note 0"],
        1 << 20,
    );
    let view = reader(file).view().expect("the view resolves");
    assert!(view.unsupported.is_empty(), "{:?}", view.unsupported);
    let tense = view
        .vars
        .iter()
        .find(|v| v.array.name == "tense")
        .expect("dense is renamed tense");
    let note = attribute(&tense.array.attributes, "note_00").and_then(AttributeValue::text);
    assert_eq!(note.map(str::len), Some(1 << 20));
    let time = view.vars.iter().find(|v| v.array.name == "time").unwrap();
    assert_eq!(
        attribute(&time.array.attributes, "calendar").and_then(AttributeValue::text),
        Some("noleap")
    );
}

/// The fixture with object 5, `time`'s `standard_name`, renumbered 4, the
/// index of its `calendar`: the #1557 repeated index, on the time axis. The
/// collection is not checksummed.
fn calendar_index_repeated() -> Vec<u8> {
    const OBJECT_5: usize = 2192;
    let mut file = STRINGS.to_vec();
    let found = objects(&file);
    assert!(found.contains(&(4, b"noleap".to_vec())));
    assert!(found.contains(&(5, b"time".to_vec())));
    assert_eq!(&file[OBJECT_5..OBJECT_5 + 2], &5u16.to_le_bytes());
    patch(&mut file, OBJECT_5, &4u16.to_le_bytes());
    file
}

/// A `calendar` whose global-heap reference is damaged, here an index two
/// objects carry (#1557), is reported, not dropped without a word (#1569):
/// dropped, `time`'s `noleap` days were dated as Gregorian. `time` stays
/// listed (#1681) and says which attributes it lost, and why.
#[test]
fn a_damaged_calendar_is_named_on_its_variable() {
    let session = Session::open(calendar_index_repeated()).expect("the file opens");
    assert!(session.left_out().is_empty(), "{:?}", session.left_out());
    assert_eq!(
        not_read(calendar_index_repeated(), "time").as_deref(),
        Some(
            "attributes \"calendar\", \"standard_name\" not read: the file's record of the \
             text is damaged."
        )
    );
    let temperature = session
        .variables()
        .iter()
        .position(|v| v.name == "temperature")
        .expect("temperature is renderable") as u32;
    let time = session.axis_values(temperature, 0).expect("the time axis");
    assert_eq!(time.dimension, "time");
    assert_eq!(time.length, 3);
    assert_eq!(time.calendar, None);
    assert_time_not_dated(&session, "its calendar was not read");
}

/// A `units` lost to a damaged reference says so on any axis, even with no
/// `since` left to say it is a time (#1687): `time`'s units and calendar
/// both lost give one note, and `lat`'s units, lost alone, give theirs.
#[test]
fn a_lost_units_says_so_on_its_axis() {
    let session =
        Session::open(strings_damaged(&[b"noleap", b"degrees_north"])).expect("the file opens");
    let temperature = session
        .variables()
        .iter()
        .position(|v| v.name == "temperature")
        .expect("temperature is renderable") as u32;
    let lat = session.axis_values(temperature, 1).expect("lat");
    assert_eq!(lat.units, None);
    assert_eq!(
        lat.not_dated.as_deref(),
        Some("its units were not read, so it is not shown as a date")
    );
    assert_eq!(
        session
            .axis_values(temperature, 0)
            .expect("time")
            .not_dated
            .as_deref(),
        Some("not shown as a date: its calendar was not read")
    );
    assert_eq!(
        session.axis_values(temperature, 2).expect("lon").not_dated,
        None
    );
    // `lat` is still read as latitude, by its name now, and the variable
    // drawn over it says so.
    let listed = session
        .variables()
        .into_iter()
        .find(|v| v.name == "temperature")
        .unwrap();
    assert_eq!(listed.detected_y_dim, Some(1));
    assert_eq!(
        listed.placed_by_name.as_deref(),
        Some(
            "\"lat\" is read as latitude from its name alone: its attribute \"units\" was not read"
        )
    );
}

/// Every string attribute pointed at one 12 MiB object, the twelve notes of
/// `dense` and `time`'s `calendar`: the first fits the budget and the rest
/// do not. Each is refused before its object is read, so the view reads it
/// once (#1569). Read first and then refused, every reference read it.
#[test]
fn strings_past_the_budget_are_not_read() {
    const LARGE: usize = 12 << 20;
    let file = pointed_at_a_large_string(STRINGS.to_vec(), &[b"dense note", b"noleap"], LARGE);
    let source = fieldglass_core::testing::Recording::new(file.as_slice());
    let (view, unread) = NetcdfReader::from_source(&source)
        .expect("the file opens")
        .view_with_unread()
        .expect("the view resolves");
    assert!(view.unsupported.is_empty(), "{:?}", view.unsupported);
    let names: Vec<&str> = unread.variables().map(|(name, _)| name).collect();
    assert_eq!(names, ["dense", "time"], "{unread:?}");
    let reads = source.reads();
    let read: u64 = reads.iter().map(|r| r.len).sum();
    let large = reads.iter().filter(|r| r.len >= LARGE as u64).count();
    eprintln!("{read} bytes read, {large} reads of the large object");
    assert_eq!(
        large, 1,
        "the large object is read once ({read} bytes read)"
    );
    assert!(read < 2 * LARGE as u64, "{read} bytes read");
}

/// The fixture with the heap ID of each string in `texts` stating one byte
/// more than its object holds: a damaged reference, so each attribute that
/// names one is lost (#1557, #1569).
fn strings_damaged(texts: &[&[u8]]) -> Vec<u8> {
    let mut file = STRINGS.to_vec();
    for text in texts {
        let (index, data) = objects(&file)
            .into_iter()
            .find(|(_, data)| data == text)
            .unwrap_or_else(|| panic!("{:?}", String::from_utf8_lossy(text)));
        let at = only(&file, &heap_id(data.len(), COLLECTION, index));
        patch(&mut file, at, &heap_id(data.len() + 1, COLLECTION, index));
    }
    file
}

/// `temperature`'s `long_name`.
const LONG_NAME: &[u8] = "température de l’air".as_bytes();

/// The variables a session opens with, and those it leaves out.
fn opened(file: Vec<u8>) -> (Vec<String>, Vec<String>) {
    let session = Session::open(file).expect("the file opens");
    let kept = session.variables().into_iter().map(|v| v.name).collect();
    let left_out = session.left_out().into_iter().map(|a| a.name).collect();
    (kept, left_out)
}

/// What `file`'s view says `variable` lacks.
fn not_read(file: Vec<u8>, variable: &str) -> Option<String> {
    let (_, unread): (_, AttributesNotRead) =
        reader(file).view_with_unread().expect("the view resolves");
    unread.variable(variable).map(str::to_string)
}

/// The note the session lists `variable` with.
fn note_on(session: &Session, variable: &str) -> Option<String> {
    session
        .variables()
        .into_iter()
        .find(|v| v.name == variable)
        .and_then(|v| v.attributes_not_read)
}

/// The attribute names `variable` is listed with.
fn attribute_names(file: Vec<u8>, variable: &str) -> Vec<String> {
    let view = reader(file).view().expect("the view resolves");
    let var = view
        .vars
        .iter()
        .find(|v| v.array.name == variable)
        .unwrap_or_else(|| panic!("{variable} is listed"));
    var.array
        .attributes
        .iter()
        .map(|a| a.name.clone())
        .collect()
}

/// A variable that loses its `long_name`, here `temperature`'s, is kept
/// without it, as every variable that loses an attribute is (#1681), and
/// the loss is named on it rather than dropped without a word (#1569).
#[test]
fn a_variable_that_loses_only_its_long_name_is_kept() {
    let file = strings_damaged(&[LONG_NAME]);
    let (kept, left_out) = opened(file.clone());
    assert!(kept.iter().any(|n| n == "temperature"), "{kept:?}");
    assert!(left_out.is_empty(), "{left_out:?}");
    let names = attribute_names(file.clone(), "temperature");
    assert!(!names.iter().any(|n| n == "long_name"), "{names:?}");
    assert!(names.iter().any(|n| n == "units"), "{names:?}");
    assert_eq!(
        not_read(file, "temperature").as_deref(),
        Some("attribute \"long_name\" not read: the file's record of the text is damaged.")
    );
}

/// Lost beside its `long_name`, a `units` keeps the variable too (#1681),
/// and the note names both, so a host can say the values are shown without
/// their unit.
#[test]
fn a_variable_that_loses_its_units_too_is_kept_and_named() {
    let file = strings_damaged(&[LONG_NAME, b"K"]);
    let (kept, left_out) = opened(file.clone());
    assert!(kept.iter().any(|n| n == "temperature"), "{kept:?}");
    assert!(left_out.is_empty(), "{left_out:?}");
    let names = attribute_names(file.clone(), "temperature");
    assert!(
        !names.iter().any(|n| n == "long_name" || n == "units"),
        "{names:?}"
    );
    let note = "attributes \"long_name\", \"units\" not read: the file's record of the text is \
                damaged.";
    assert_eq!(not_read(file.clone(), "temperature").as_deref(), Some(note));
    // And through the session, on the variable it offers.
    let session = Session::open(file).expect("the file opens");
    assert_eq!(note_on(&session, "temperature").as_deref(), Some(note));
}

/// `dense` keeps its place without `note_00`, and the loss is named on it
/// (#1569, #1681).
#[test]
fn a_variable_that_loses_a_note_is_kept() {
    let file = strings_damaged(&[b"dense note 0"]);
    let (_, left_out) = opened(file.clone());
    assert!(left_out.is_empty(), "{left_out:?}");
    let names = attribute_names(file.clone(), "dense");
    assert!(!names.iter().any(|n| n == "note_00"), "{names:?}");
    assert!(names.iter().any(|n| n == "note_01"), "{names:?}");
    assert_eq!(
        not_read(file, "dense").as_deref(),
        Some("attribute \"note_00\" not read: the file's record of the text is damaged.")
    );
}

/// Any attribute lost keeps the variable and is named on it (#1681): here
/// `temperature`'s `flag_meanings_list`, which no list of descriptive text
/// names.
#[test]
fn a_variable_that_loses_any_attribute_is_kept_and_named() {
    let file = strings_damaged(&[b"good"]);
    let (kept, left_out) = opened(file.clone());
    assert!(kept.iter().any(|n| n == "temperature"), "{kept:?}");
    assert!(left_out.is_empty(), "{left_out:?}");
    let names = attribute_names(file.clone(), "temperature");
    assert!(
        !names.iter().any(|n| n == "flag_meanings_list"),
        "{names:?}"
    );
    assert!(names.iter().any(|n| n == "units"), "{names:?}");
    assert_eq!(
        not_read(file, "temperature").as_deref(),
        Some(
            "attribute \"flag_meanings_list\" not read: the file's record of the text is damaged."
        )
    );
}

/// Two separate losses on one variable: `temperature`'s `long_name` past
/// the heap-object cap, and its `units` damaged. It is kept, and the note
/// names each with its own reason.
#[test]
fn a_variable_with_two_losses_names_each_with_its_reason() {
    let file = pointed_at_a_large_string(strings_damaged(&[b"K"]), &[LONG_NAME], BUDGET + 8);
    let (kept, left_out) = opened(file.clone());
    assert!(kept.iter().any(|n| n == "temperature"), "{kept:?}");
    assert!(left_out.is_empty(), "{left_out:?}");
    let note = not_read(file, "temperature").expect("temperature names what it lacks");
    let object = FieldglassError::Array(ArrayError::listing_may_be_too_large(
        "bytes in one HDF5 global-heap object",
        BUDGET as u64,
        None,
    ))
    .to_string();
    assert_eq!(
        note,
        format!(
            "attribute \"units\" not read: the file's record of the text is damaged; \
             attribute \"long_name\" not read: {object}"
        )
    );
}

/// The fixture's `title`, the global the damaged-text fixture loses.
const TITLE: &[u8] = b"fieldglass NC_STRING attribute fixture";

/// The committed fixture a host's tests open (#1604): `temperature`'s
/// `long_name` and the global `title` damaged, as [`strings_damaged`] damages
/// them. Compared here with what this file builds, so the bytes and the
/// recipe cannot drift apart.
const DAMAGED_TEXT: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_damaged_text.nc");

/// Rewrites the fixture when `FIELDGLASS_UPDATE_FIXTURE` is set, and fails
/// that run, so a recording is never taken for a pass.
#[test]
fn the_damaged_text_fixture_is_what_this_builds() {
    let built = strings_damaged(&[LONG_NAME, TITLE]);
    if std::env::var_os("FIELDGLASS_UPDATE_FIXTURE").is_some() {
        let path = "../fieldglass-netcdf/tests/fixtures/netcdf4_damaged_text.nc";
        std::fs::write(path, &built).expect("the fixture is written");
        panic!("{path} rewritten: unset FIELDGLASS_UPDATE_FIXTURE and run again");
    }
    assert!(
        built == DAMAGED_TEXT,
        "rebuild with FIELDGLASS_UPDATE_FIXTURE=1"
    );
}

/// A variable kept without an attribute it could not read says which, and
/// why, where it is listed (#1604). Before, the attribute was gone from the
/// listing with nothing to say it had been there.
#[test]
fn a_kept_variable_names_the_attribute_it_lacks() {
    let session = Session::open(DAMAGED_TEXT.to_vec()).expect("the file opens");
    let note = temperature_note(&session).expect("temperature names what it lacks");
    // The whole note: the parse error that says where in the bytes is left
    // to the library, and the reader is told only that the text is damaged.
    assert_eq!(
        note,
        "attribute \"long_name\" not read: the file's record of the text is damaged."
    );
    for v in session
        .variables()
        .iter()
        .filter(|v| v.name != "temperature")
    {
        assert_eq!(v.attributes_not_read, None, "{}", v.name);
    }
}

/// A variable that lost an attribute and whose `DIMENSION_LIST` is damaged
/// too has one note naming both, the lost attribute first (#1695).
/// `temperature`'s first axis is its heap ID of one reference, object 29,
/// made to claim two.
#[test]
fn a_damaged_dimension_list_joins_the_note_on_a_lost_attribute() {
    let lost = temperature_note(&Session::open(DAMAGED_TEXT.to_vec()).expect("the file opens"))
        .expect("temperature names what it lacks");
    let mut file = DAMAGED_TEXT.to_vec();
    let at = only(&file, &heap_id(1, COLLECTION, 29));
    patch(&mut file, at, &2u32.to_le_bytes());
    let session = Session::open(file).expect("the file opens");
    assert_eq!(
        temperature_note(&session),
        Some(format!(
            "{}; attribute \"DIMENSION_LIST\" not read: the file's record of the \
             variable's dimensions is damaged, so its axes are unnamed.",
            lost.strip_suffix('.').unwrap()
        ))
    );
}

/// The same join when the lost attributes are the budget's: its note ends in
/// a period of its own, which does not sit before the `; ` (#1677), and the
/// joined note ends in one period.
#[test]
fn a_damaged_dimension_list_joins_the_note_on_attributes_the_budget_cut() {
    let cut = not_read(variables_past_the_budget(), "tense").expect("tense lost its notes");
    assert!(
        cut.ends_with("The file may be fine, or it may be damaged."),
        "{cut}"
    );
    let mut file = variables_past_the_budget();
    let at = only(&file, &heap_id(1, COLLECTION, 32));
    patch(&mut file, at, &2u32.to_le_bytes());
    let joined = not_read(file, "tense").expect("tense names what it lacks");
    assert_eq!(
        joined,
        format!("{}; {DAMAGED_LIST}", cut.strip_suffix('.').unwrap())
    );
    assert!(!joined.contains(".;") && !joined.contains(".."), "{joined}");
    assert!(joined.ends_with("unnamed."), "{joined}");
}

/// The note on a variable whose `DIMENSION_LIST` is damaged (#1695).
const DAMAGED_LIST: &str = "attribute \"DIMENSION_LIST\" not read: the file's record of \
    the variable's dimensions is damaged, so its axes are unnamed.";

/// Where a second collection is planted, in the free space of the first,
/// which runs from 2944 to 6144.
const INNER: u64 = 4096;

/// The fixture with a second collection inside the first one's free space,
/// holding copies of the first's objects 29 (`temperature`'s first axis)
/// and 32 (`dense`'s only axis), and the heap ID naming object `moved` in
/// the first pointed at the second. The two blocks overlap, so neither
/// collection's objects can be trusted to be the ones the writer put there.
fn list_in_an_overlapping_collection(moved: u32) -> Vec<u8> {
    let mut file = STRINGS.to_vec();
    let mut collection = b"GCOL\x01\0\0\0".to_vec();
    collection.extend_from_slice(&0u64.to_le_bytes());
    for (index, data) in objects(&file).iter().filter(|(i, _)| [29, 32].contains(i)) {
        collection.extend_from_slice(&(*index as u16).to_le_bytes());
        collection.extend_from_slice(&[1, 0, 0, 0, 0, 0]);
        collection.extend_from_slice(&(data.len() as u64).to_le_bytes());
        collection.extend_from_slice(data);
        collection.resize(collection.len().next_multiple_of(8), 0);
    }
    collection.extend_from_slice(&[0u8; 16]); // free-space object
    let total = collection.len() as u64;
    collection[8..16].copy_from_slice(&total.to_le_bytes());
    let at = INNER as usize;
    assert!(file[at..at + collection.len()].iter().all(|&b| b == 0));
    file[at..at + collection.len()].copy_from_slice(&collection);
    let id = only(&file, &heap_id(1, COLLECTION, moved));
    patch(&mut file, id, &heap_id(1, INNER, moved));
    file
}

/// Each variable's name and its axes' names, in the reader's order.
fn axes(file: &[u8]) -> (Vec<(String, Vec<String>)>, AttributesNotRead) {
    let (meta, unread) = reader(file.to_vec())
        .hdf5_metadata_with_unread()
        .expect("the file opens");
    let axes = meta
        .variables
        .into_iter()
        .map(|v| (v.name, v.dimensions))
        .collect();
    (axes, unread)
}

/// That both variables with a `DIMENSION_LIST` in `file`, `dense` and
/// `temperature`, are on anonymous axes with the note, and every other
/// variable as the whole file has it. The session lists `temperature`
/// alone, so the reader is asked.
fn assert_both_lists_fall_back(file: &[u8]) {
    let (whole, whole_unread) = axes(STRINGS);
    assert!(whole_unread.is_empty(), "{whole_unread:?}");
    let (got, unread) = axes(file);
    let names =
        |axes: &[(String, Vec<String>)]| axes.iter().map(|a| a.0.clone()).collect::<Vec<_>>();
    assert_eq!(names(&got), names(&whole));
    assert!(names(&got).contains(&"dense".to_string()));
    for ((name, dims), (_, whole_dims)) in got.iter().zip(&whole) {
        if name == "dense" || name == "temperature" {
            assert_eq!(dims.len(), whole_dims.len(), "{name}");
            assert!(
                dims.iter().all(|d| d.starts_with("phony_dim_")),
                "{name}: {dims:?}"
            );
            assert_eq!(unread.variable(name), Some(DAMAGED_LIST), "{name}");
        } else {
            assert_eq!(dims, whole_dims, "{name}");
            assert_eq!(unread.variable(name), None, "{name}");
        }
    }
    assert_eq!(unread.variables().count(), 2, "{unread:?}");
    assert_eq!(unread.global(), None);
    // The session opens it too, with the same note on `temperature`.
    let session = Session::open(file.to_vec()).expect("the file opens");
    assert_eq!(
        note_on(&session, "temperature").as_deref(),
        Some(DAMAGED_LIST)
    );
}

/// A collection found to overlap another refuses both, so every variable
/// whose `DIMENSION_LIST` draws from either one falls back, including one
/// read before the overlap was found (#1695 review). `dense`, listed first,
/// reads object 32 from the first collection; `temperature`'s first axis is
/// pointed at the second, where the overlap is found.
#[test]
fn an_overlap_found_later_takes_back_the_list_read_from_the_first_collection() {
    assert_both_lists_fall_back(&list_in_an_overlapping_collection(29));
}

/// The same with the order swapped: `dense`'s axis is pointed at the second
/// collection, which it reads first, and the overlap is found when
/// `temperature` reads the first.
#[test]
fn an_overlap_found_later_takes_back_the_list_read_from_the_second_collection() {
    assert_both_lists_fall_back(&list_in_an_overlapping_collection(32));
}

/// The global attributes left out are named in one line, with the reason
/// (#1604), and the rest are listed as before.
#[test]
fn the_global_attributes_left_out_are_named() {
    let session = Session::open(DAMAGED_TEXT.to_vec()).expect("the file opens");
    let note = session
        .global_attributes_not_read()
        .expect("the lost title is named");
    assert_eq!(
        note,
        "attribute \"title\" not read: the file's record of the text is damaged."
    );

    let (view, unread) = reader(DAMAGED_TEXT.to_vec())
        .view_with_unread()
        .expect("the view resolves");
    assert!(!view.global_attrs.iter().any(|a| a.name == "title"));
    assert!(view.global_attrs.iter().any(|a| a.name == "history"));
    assert_eq!(unread.global(), Some(note.as_str()));
    assert_eq!(
        unread.variable("temperature"),
        temperature_note(&session).as_deref()
    );

    // An undamaged file has nothing to say.
    let whole = Session::open(STRINGS.to_vec()).expect("the file opens");
    assert_eq!(whole.global_attributes_not_read(), None);
    assert!(
        whole
            .variables()
            .iter()
            .all(|v| v.attributes_not_read.is_none())
    );
}

/// `temperature`'s note as the session lists it.
fn temperature_note(session: &Session) -> Option<String> {
    session
        .variables()
        .into_iter()
        .find(|v| v.name == "temperature")
        .and_then(|v| v.attributes_not_read)
}

/// Every axis of `variable` but the `drawn` ones held at its first step.
fn first_steps(session: &Session, variable: u32, drawn: &[u32]) -> Selection {
    let dims = &session.variables()[variable as usize].dims;
    Selection::from_indices(dims, drawn, &vec![0; dims.len()]).expect("one index per axis")
}
