//! The reader over made-up messages: broken framing, editions it doesn't
//! read, sections that don't add up, and descriptor lists that can't be
//! expanded or are too large (#1994). Nothing here panics, and every `BUFR`
//! found is listed.
#![cfg(feature = "wmo-tables")]

use std::time::{Duration, Instant};

use fieldglass_bufr::{
    BufrReader, Descriptor, Entry, FieldglassError, MAX_EXPANDED_DESCRIPTORS,
    MAX_MESSAGE_DESCRIPTORS, MAX_NESTING, MAX_SUBSET_DESCRIPTORS, Message, Node, Refusal,
    RefusalKind, Value, Year,
};

fn d(number: u32) -> Descriptor {
    Descriptor::from_fxxyyy(number).unwrap()
}

/// The parts of a made-up message that a test changes.
#[derive(Clone)]
struct Spec {
    edition: u8,
    master_table: u8,
    category: u8,
    version: u8,
    subsets: u16,
    descriptors: Vec<u32>,
    local_section: bool,
    compressed: bool,
    /// Section 4's data, after its four-octet header.
    data: Vec<u8>,
}

impl Default for Spec {
    fn default() -> Self {
        Self {
            edition: 4,
            master_table: 0,
            category: 0,
            version: 38,
            subsets: 1,
            descriptors: vec![301001, 12101],
            local_section: false,
            compressed: false,
            data: vec![0; 8],
        }
    }
}

fn section(body: &[u8]) -> Vec<u8> {
    let len = (body.len() + 3) as u32;
    let mut out = len.to_be_bytes()[1..].to_vec();
    out.extend_from_slice(body);
    out
}

fn section_1(spec: &Spec) -> Vec<u8> {
    let flag = if spec.local_section { 0x80 } else { 0 };
    let body = if spec.edition == 3 {
        vec![
            spec.master_table,
            0,
            98,
            0,
            flag,
            spec.category,
            7,
            spec.version,
            0,
            26,
            12,
            11,
            6,
            30,
        ]
    } else {
        vec![
            spec.master_table,
            0,
            98,
            0,
            0,
            0,
            flag,
            spec.category,
            3,
            7,
            spec.version,
            0,
            0x07,
            0xEA,
            12,
            11,
            6,
            30,
            15,
        ]
    };
    section(&body)
}

fn section_3(spec: &Spec) -> Vec<u8> {
    let mut body = vec![0];
    body.extend_from_slice(&spec.subsets.to_be_bytes());
    body.push(if spec.compressed { 0xC0 } else { 0x80 });
    for &n in &spec.descriptors {
        body.extend_from_slice(&d(n).bits().to_be_bytes());
    }
    section(&body)
}

/// A message from its sections 1 to 4, with section 0 stating the length
/// they add up to.
fn assemble(edition: u8, sections: &[Vec<u8>]) -> Vec<u8> {
    let body: Vec<u8> = sections.concat();
    let total = (8 + body.len() + 4) as u32;
    let mut out = b"BUFR".to_vec();
    out.extend_from_slice(&total.to_be_bytes()[1..]);
    out.push(edition);
    out.extend(body);
    out.extend_from_slice(b"7777");
    out
}

fn message(spec: &Spec) -> Vec<u8> {
    let mut sections = vec![section_1(spec)];
    if spec.local_section {
        sections.push(section(&[0, 1, 2, 3]));
    }
    sections.push(section_3(spec));
    let mut data = vec![0];
    data.extend_from_slice(&spec.data);
    sections.push(section(&data));
    assemble(spec.edition, &sections)
}

fn open(bytes: Vec<u8>) -> BufrReader {
    BufrReader::from_bytes(bytes).expect("only a source error fails the open")
}

fn only(bytes: Vec<u8>) -> Message {
    let reader = open(bytes);
    assert_eq!(reader.message_count(), 1);
    reader.messages()[0].clone()
}

fn refusal(message: &Message) -> &Refusal {
    message.refusal().expect("a refusal")
}

fn with(descriptors: &[u32]) -> Message {
    only(message(&Spec {
        descriptors: descriptors.to_vec(),
        ..Spec::default()
    }))
}

fn expand(descriptors: &[u32]) -> Result<Vec<Node>, FieldglassError> {
    open(message(&Spec {
        descriptors: descriptors.to_vec(),
        ..Spec::default()
    }))
    .expanded_descriptors(0)
    .map(|e| e.nodes().to_vec())
}

/// The least of `runs` timings each of `small` and `big`, taken alternately
/// (small, big, small, big, ...), so a burst of load on the machine falls on
/// both sides and not on one. The least is the run a busy runner, or a
/// coverage build, disturbed least.
/// If the least big run so far, after the second round or any later one, is
/// already over `give_up` times the least small run (taken as at least 2 ms),
/// the rounds stop there:
/// the caller's assertion fails on those timings at once, instead of the
/// remaining rounds running a regression that takes minutes each, which under
/// a slow coverage job would end in the job's timeout and not in the
/// assertion.
fn alternating<S, B>(
    runs: u32,
    give_up: u32,
    mut small: impl FnMut() -> S,
    mut big: impl FnMut() -> B,
) -> (Duration, Duration) {
    let (mut least_small, mut least_big) = (Duration::MAX, Duration::MAX);
    for round in 1..=runs {
        let start = Instant::now();
        std::hint::black_box(small());
        least_small = least_small.min(start.elapsed());
        let start = Instant::now();
        std::hint::black_box(big());
        least_big = least_big.min(start.elapsed());
        if round >= 2 && least_big > least_small.max(Duration::from_millis(2)) * give_up {
            break;
        }
    }
    (least_small, least_big)
}

/// Work that grows `k` times in size must not cost much more than `k` times
/// the time: a linear cost gives a ratio near `k`, a sort or a map a little
/// over it, and a quadratic one near `k * k`, so the ceiling is three times
/// `k`. With `k` of 8 that is 24 against 64. The ratio is of two timings from
/// this run on this machine, so a slow or instrumented runner moves both. The
/// 2 ms floor on the small timing keeps a case too quick to measure from
/// making the ratio noise; it raises the ceiling when it applies, and the
/// failure message prints the ceiling that was used.
#[track_caller]
fn assert_scales_linearly(what: &str, k: u32, small: Duration, big: Duration) {
    let floor = Duration::from_millis(2);
    let ceiling = small.max(floor) * (3 * k);
    println!(
        "margin {}: {:.2}",
        what,
        ceiling.as_secs_f64() / big.as_secs_f64()
    );
    assert!(
        big <= ceiling,
        "{what}: {k}x the input took {big:?} against {small:?} for the first, over the \
         {ceiling:?} that three times a linear cost allows"
    );
}

#[test]
fn a_well_formed_message_reads_whole() {
    for edition in [3, 4] {
        let m = only(message(&Spec {
            edition,
            local_section: true,
            ..Spec::default()
        }));
        assert_eq!(m.refusal(), None);
        assert_eq!(m.edition(), Some(edition));
        let id = m.identification().unwrap();
        assert_eq!((id.centre(), id.data_category()), (98, 0));
        assert_eq!(id.local_subcategory(), 7);
        assert_eq!(id.international_subcategory(), (edition == 4).then_some(3));
        assert!(id.has_local_section());
        assert_eq!(m.local_section().unwrap().len, 7);
        let year = id.typical_time().year();
        assert_eq!(
            year,
            if edition == 3 {
                Year::OfCentury(26)
            } else {
                Year::Full(2026)
            }
        );
        let data = m.data_section().unwrap();
        assert_eq!(data.start + data.len, m.length().unwrap() - 4);
    }
}

#[test]
fn nothing_but_garbage_opens_with_no_messages() {
    assert_eq!(open(Vec::new()).message_count(), 0);
    assert_eq!(open(b"GRIB and some text, BUF".to_vec()).message_count(), 0);
    let reader = open(b"x".to_vec());
    assert!(matches!(
        reader.message(0),
        Err(FieldglassError::OutOfRange { index: 0, bound: 0 })
    ));
    assert!(reader.expanded_descriptors(3).is_err());
}

/// A `BUFR` too near the end to hold section 0 is listed, not dropped.
#[test]
fn a_bufr_at_the_end_of_the_source_is_listed() {
    let mut bytes = message(&Spec::default());
    bytes.extend_from_slice(b"junkBUFR\0\x01");
    let reader = open(bytes);
    assert_eq!(reader.message_count(), 2);
    let cut = &reader.messages()[1];
    assert_eq!((cut.edition(), cut.length()), (None, None));
    assert_eq!(refusal(cut).kind(), RefusalKind::Malformed);
    assert!(reader.expanded_descriptors(1).is_err());
}

/// A message whose length is wrong is listed with a refusal, and the scan
/// finds the next one after it, as in a DWD bulletin seen while choosing
/// the fixtures: a message cut short 59 bytes in, then the next whole one.
#[test]
fn a_wrong_length_hides_no_message_after_it() {
    let good = message(&Spec::default());
    for stated in [good.len() as u32 + 1000, good.len() as u32 - 1, 11, 0] {
        let mut broken = good.clone();
        broken[4..7].copy_from_slice(&stated.to_be_bytes()[1..]);
        let mut bytes = b"head".to_vec();
        bytes.extend_from_slice(&broken[..40]);
        bytes.extend_from_slice(b"\r\r\n");
        bytes.extend_from_slice(&good);
        bytes.extend_from_slice(&good);
        let reader = open(bytes);
        assert_eq!(reader.message_count(), 3, "stated {stated}");
        let first = &reader.messages()[0];
        assert_eq!(first.length(), Some(u64::from(stated)));
        assert_eq!(refusal(first).kind(), RefusalKind::Malformed);
        for m in &reader.messages()[1..] {
            assert_eq!(m.refusal(), None, "stated {stated}");
        }
        assert_eq!(reader.messages()[1].offset(), 4 + 40 + 3);
    }
}

/// A scan from `start` does not look at the bytes before it, so a `BUFR`
/// among them whose length is wrong is not listed (#2265). Offsets are still
/// the file's, and a start past the end finds nothing.
#[test]
fn a_scan_from_a_start_does_not_read_what_is_before_it() {
    let good = message(&Spec::default());
    let bytes = [&b"\0junkBUFR\0\0\x0c\x04"[..], &good].concat();
    assert_eq!(open(bytes.clone()).message_count(), 2);
    let reader = BufrReader::from_source_starting_at(bytes.clone(), 13).expect("reads from 13");
    assert_eq!(reader.message_count(), 1);
    assert_eq!(reader.messages()[0].offset(), 13);
    assert_eq!(reader.messages()[0].refusal(), None);
    let past = BufrReader::from_source_starting_at(bytes.clone(), bytes.len() as u64 + 1).unwrap();
    assert_eq!(past.message_count(), 0);
}

/// A length that overlaps the next message and happens to end on its
/// `7777` doesn't swallow it: the sections don't add up to that length, so
/// the scan goes on from inside the first message, not from where the
/// length says it ends.
#[test]
fn a_length_ending_on_a_later_7777_hides_no_message() {
    let a = message(&Spec::default());
    let b = message(&Spec {
        version: 38,
        ..Spec::default()
    });
    let mut first = a.clone();
    let stated = (a.len() + b.len()) as u32;
    first[4..7].copy_from_slice(&stated.to_be_bytes()[1..]);
    let reader = open([first, b.clone(), b].concat());
    assert_eq!(reader.message_count(), 3);
    let m = &reader.messages()[0];
    assert_eq!(m.length(), Some(u64::from(stated)));
    assert_eq!(refusal(m).kind(), RefusalKind::Malformed);
    assert_eq!(reader.messages()[1].offset(), a.len() as u64);
    for m in &reader.messages()[1..] {
        assert_eq!(m.refusal(), None);
        assert_eq!(m.identification().unwrap().master_table_version(), 38);
    }
}

/// A stated length too short to hold sections 0 and 5 is wrong even when
/// the four bytes it ends on read `7777`: here they are the edition octet
/// and the three after it.
#[test]
fn a_length_shorter_than_sections_0_and_5_is_malformed() {
    let m = only(b"BUFR\x00\x00\x0b7777".to_vec());
    assert_eq!(m.length(), Some(11));
    assert_eq!(m.edition(), Some(b'7'));
    assert_eq!(refusal(&m).kind(), RefusalKind::Malformed);
}

/// The sections of a message that is cut short still read as far as they
/// go.
#[test]
fn a_message_with_no_7777_keeps_what_its_sections_say() {
    let mut bytes = message(&Spec::default());
    let n = bytes.len();
    bytes[n - 1] = b'6';
    let m = only(bytes);
    assert_eq!(refusal(&m).kind(), RefusalKind::Malformed);
    assert!(refusal(&m).reason().contains("7777"));
    assert!(m.identification().is_some());
    let description = m.description().unwrap();
    assert_eq!(description.subset_count(), 1);
    // The list isn't read from a message that isn't whole.
    assert_eq!(description.descriptors(), None);
}

#[test]
fn editions_other_than_3_and_4_are_listed_and_stepped_over() {
    // Edition 0 and 1 state no total length: the scan looks again after
    // `BUFR`, and finds the edition 4 message that follows.
    let mut bytes = b"BUFR\0\0\x12\x01".to_vec();
    bytes.extend_from_slice(&[0; 20]);
    bytes.extend_from_slice(&message(&Spec::default()));
    let reader = open(bytes);
    assert_eq!(reader.message_count(), 2);
    let old = &reader.messages()[0];
    assert_eq!((old.edition(), old.length()), (Some(1), None));
    assert_eq!(refusal(old).kind(), RefusalKind::Unsupported);
    assert_eq!(reader.messages()[1].refusal(), None);

    // Edition 2 and 5 state one, and are stepped over by it: a `BUFR` inside
    // isn't listed.
    for edition in [2, 5] {
        let mut inner = message(&Spec::default());
        inner.truncate(20);
        let mut bytes = assemble(edition, &[section(&inner)]);
        bytes.extend_from_slice(&message(&Spec::default()));
        let reader = open(bytes);
        assert_eq!(reader.message_count(), 2, "edition {edition}");
        let m = &reader.messages()[0];
        assert_eq!(refusal(m).kind(), RefusalKind::Unsupported);
        assert!(refusal(m).reason().contains(&format!("edition {edition}")));
        assert!(m.identification().is_none());
        assert!(reader.expanded_descriptors(0).is_err());
    }
}

#[test]
fn sections_that_do_not_add_up_are_malformed() {
    let spec = Spec::default();
    let cases: Vec<(&str, Vec<Vec<u8>>)> = vec![
        // Section 1 shorter than edition 4's 22 octets.
        ("short section 1", vec![section(&[0; 10])]),
        // Section 3 claims more than the message holds.
        ("section 3 runs past", {
            let mut s3 = section_3(&spec);
            s3[0] = 0x10;
            vec![section_1(&spec), s3, section(&[0; 9])]
        }),
        // Section 4 missing.
        ("no section 4", vec![section_1(&spec), section_3(&spec)]),
        // Bytes left over after section 4.
        (
            "left over",
            vec![
                section_1(&spec),
                section_3(&spec),
                section(&[0; 9]),
                vec![0; 5],
            ],
        ),
        // Section 2 flagged, and not there.
        (
            "no section 2",
            vec![
                section_1(&Spec {
                    local_section: true,
                    ..spec.clone()
                }),
                vec![0xff, 0xff, 0xff],
            ],
        ),
    ];
    for (name, sections) in cases {
        let m = only(assemble(4, &sections));
        assert_eq!(refusal(&m).kind(), RefusalKind::Malformed, "{name}");
        assert!(
            matches!(m.refusal_error(), Some(FieldglassError::Located { .. })),
            "{name}"
        );
    }
    let m = only(assemble(4, &[section(&[0; 10])]));
    assert!(m.identification().is_none());
}

/// A master table other than 0 is refused before any table is looked at.
#[test]
fn master_table_10_is_refused_before_any_lookup() {
    // 3 63 255 isn't in Table D, so a lookup would have refused it as that.
    let m = only(message(&Spec {
        master_table: 10,
        descriptors: vec![363255],
        ..Spec::default()
    }));
    assert!(refusal(&m).reason().contains("master table 10"));
    assert_eq!(refusal(&m).descriptor(), None);
    assert_eq!(
        m.identification().unwrap().master_table_version_used(),
        None
    );
    let reader = open(message(&Spec {
        master_table: 10,
        ..Spec::default()
    }));
    let error = reader.expanded_descriptors(0).unwrap_err();
    assert!(error.to_string().contains("master table 10"), "{error}");
}

/// A tables message (data category 11) is read for the entries it defines
/// (`tests/local.rs`); one that defines none is no refusal.
#[test]
fn a_tables_message_with_no_entries_is_not_refused() {
    let m = only(message(&Spec {
        category: 11,
        ..Spec::default()
    }));
    assert_eq!(m.refusal(), None);
}

/// Zero subsets and an empty descriptor list are valid: NCEP writes
/// messages of no subsets that carry only a time.
#[test]
fn zero_subsets_and_no_descriptors_are_no_refusal() {
    let m = only(message(&Spec {
        subsets: 0,
        descriptors: vec![],
        ..Spec::default()
    }));
    assert_eq!(m.refusal(), None);
    assert_eq!(m.description().unwrap().subset_count(), 0);
    assert_eq!(expand(&[]).unwrap(), []);
}

/// A version the tables weren't built from reads with the next one up, and
/// one newer than the latest with the latest; both are said, neither is
/// refused.
#[test]
fn the_version_used_is_listed_beside_the_one_named() {
    for (named, used) in [(0, 2), (12, 13), (38, 38), (200, 47)] {
        let m = only(message(&Spec {
            version: named,
            ..Spec::default()
        }));
        let id = m.identification().unwrap();
        assert_eq!(id.master_table_version(), named);
        assert_eq!(id.master_table_version_used(), Some(used));
        assert_eq!(m.refusal(), None, "v{named}");
    }
}

#[test]
fn an_element_or_sequence_the_tables_lack_is_named() {
    // Not local, and not in Table B: refused, and the list still expands.
    let m = with(&[12101, 9]);
    assert_eq!(refusal(&m).descriptor(), Some(d(9)));
    assert!(!refusal(&m).reason().contains("local"));
    assert!(expand(&[12101, 9]).is_ok());
    // Local: said so.
    let m = with(&[12101, 12250]);
    assert_eq!(refusal(&m).descriptor(), Some(d(12250)));
    assert!(refusal(&m).reason().contains("local use"));
    // After a sequence ends, an element the message names is the message's.
    let m = with(&[301001, 12250]);
    assert!(
        refusal(&m)
            .reason()
            .starts_with("element 0 12 250 is not in Table B"),
        "{}",
        refusal(&m).reason()
    );
    // After 2 06, a local element is no refusal.
    assert_eq!(with(&[206008, 12250, 12101]).refusal(), None);
    // A sequence the tables lack stops the expansion.
    let m = with(&[12101, 363255]);
    assert_eq!(refusal(&m).descriptor(), Some(d(363255)));
    assert!(expand(&[12101, 363255]).is_err());
    let m = with(&[301190]);
    assert_eq!(refusal(&m).descriptor(), Some(d(301190)));
}

#[test]
fn an_operator_out_of_scope_is_named() {
    for (op, name) in [
        (204008, Some("associated field")),
        (222000, None),
        (241001, None),
        (250000, None),
    ] {
        let m = with(&[op, 12101]);
        let r = refusal(&m);
        assert_eq!(
            (r.kind(), r.descriptor()),
            (RefusalKind::Unsupported, Some(d(op)))
        );
        if let Some(name) = name {
            assert!(r.reason().to_lowercase().contains(name), "{}", r.reason());
        }
        assert!(expand(&[op, 12101]).is_ok());
    }
    assert!(
        refusal(&with(&[250000]))
            .reason()
            .contains("not in Table C")
    );
    for op in [201130, 202129, 203014, 205004, 207002, 208010] {
        assert_eq!(with(&[op, 12101]).refusal(), None, "{op}");
    }
}

#[test]
fn replications_the_list_does_not_complete_are_malformed() {
    for list in [
        &[101000, 12101][..],         // delayed, no factor
        &[101000, 12101, 31001][..],  // factor after its members
        &[101000][..],                // nothing at all
        &[102003, 12101][..],         // two to repeat, one there
        &[103000, 31001, 12101][..],  // three to repeat, one there
        &[100003, 12101][..],         // repeats no descriptors
        &[206008][..],                // 2 06 ends the list
        &[206008, 301001][..],        // 2 06 before a sequence
        &[206008, 101002, 12101][..], // 2 06 before a replication
        &[101002, 206008][..],        // 2 06 ends a replication
        &[101002, 206008, 12101][..], // and an element follows it
    ] {
        let m = with(list);
        assert_eq!(refusal(&m).kind(), RefusalKind::Malformed, "{list:?}");
        assert!(refusal(&m).descriptor().is_some(), "{list:?}");
        assert!(expand(list).is_err(), "{list:?}");
    }
    // Every delayed factor is accepted.
    for factor in [31000, 31001, 31002, 31011, 31012] {
        assert_eq!(with(&[101000, factor, 12101]).refusal(), None, "{factor}");
    }
    assert_eq!(
        refusal(&with(&[101000, 31021, 12101])).kind(),
        RefusalKind::Malformed
    );
}

/// Replications nested to the limit expand; one more is refused.
#[test]
fn nesting_is_bounded() {
    // Each replication repeats everything after it: `1 XX 001` with `XX`
    // counting the replications inside it too.
    let nest = |deep: usize| {
        let mut list = vec![12101];
        for _ in 0..deep {
            let x = list.len().min(63) as u32;
            list.insert(0, 100_001 + x * 1000);
        }
        list
    };
    let at_limit = nest(MAX_NESTING);
    assert_eq!(with(&at_limit).refusal(), None);
    let mut nodes = expand(&at_limit).unwrap();
    for _ in 0..MAX_NESTING {
        let [Node::Replication(r)] = nodes.as_slice() else {
            panic!("{nodes:?}")
        };
        nodes = r.members().to_vec();
    }
    assert_eq!(nodes, [Node::Element(d(12101))]);
    let m = with(&nest(MAX_NESTING + 1));
    assert_eq!(refusal(&m).kind(), RefusalKind::Unsupported);
    assert!(expand(&nest(MAX_NESTING + 1)).is_err());
    // Deeper still, as a fuzzer would write it, without overflowing the stack.
    assert!(expand(&[101001; 20_000]).is_err());
    assert!(expand(&nest(20_000)).is_err());
}

/// Fixed replications are counted written out, without being written out.
#[test]
fn the_expanded_size_is_bounded() {
    // 255 x 255 x 8 elements, plus the replications: under the limit.
    let under = [103255, 102255, 101008, 12101];
    assert_eq!(with(&under).refusal(), None);
    // Twice as many: over it.
    let over = [103255, 102255, 101016, 12101];
    let m = with(&over);
    assert_eq!(refusal(&m).kind(), RefusalKind::Unsupported);
    assert!(
        refusal(&m)
            .reason()
            .contains(&MAX_EXPANDED_DESCRIPTORS.to_string())
    );
    // 255 to the fourth, which would not fit in memory written out, is
    // refused by the count alone. The refusal names the limit it counted
    // against; an expansion that wrote the list out would not return.
    let error = expand(&[104255, 103255, 102255, 101255, 12101]).unwrap_err();
    assert!(
        error
            .to_string()
            .contains(&MAX_EXPANDED_DESCRIPTORS.to_string()),
        "{error}"
    );
}

/// Messages whose descriptors each expand to the limit, every list
/// different so none is expanded once for all, open within the scan's
/// budget: the cost of an open is linear in the file, at most the limit per
/// message.
///
/// The cost is counted. The scan spends one unit of MAX_SCAN_DESCRIPTORS
/// (16.8 million) per descriptor it visits, across the whole file, and each
/// of these 48 messages spends about 210,000, so the file spends about 10
/// million. A scan that visits every message a second time spends 20 million,
/// which is over the budget: the later messages are then refused for the
/// budget and not for the limit, and the test fails. A cost per message
/// beyond the limit does the same. A fixed cost on each visit is invisible
/// to a count, so the open is also held to 60 seconds, which is a hang
/// detector and nothing finer.
#[test]
fn a_huge_descriptor_list_opens_within_the_scan_budget() {
    const MESSAGES: u32 = 48;
    let bytes: Vec<u8> = (0..MESSAGES)
        .flat_map(|i| {
            // Each list is a different length, so none is another's.
            let mut descriptors = vec![12001];
            descriptors.extend(std::iter::repeat_n(340019, 30_000 + i as usize));
            message(&Spec {
                descriptors,
                ..Spec::default()
            })
        })
        .collect();
    let start = Instant::now();
    let reader = open(bytes);
    let opened = start.elapsed();
    assert_eq!(reader.message_count(), MESSAGES as usize);
    for m in reader.messages() {
        assert_eq!(refusal(m).kind(), RefusalKind::Unsupported);
        // The limit is reached inside 3 40 019, and is still the message's.
        assert!(
            refusal(m)
                .reason()
                .starts_with("the descriptors expand to more than"),
            "{}",
            refusal(m).reason()
        );
    }
    assert!(opened < Duration::from_secs(60), "{opened:?}");
}

/// About `size` bytes with a `BUFR` every 40 bytes. Each one has a section 1
/// whose fields read and states a section, 1 or 3, that runs to the end of
/// the file. When `ends_in_7777`, every candidate's stated length ends on the
/// file's last four bytes, `7777`; otherwise it runs past the end.
fn every_40_bytes_a_section_to_the_end(
    size: usize,
    long_section: u8,
    ends_in_7777: bool,
) -> Vec<u8> {
    let n = size / 40;
    let total = n * 40 + 4;
    let mut bytes = vec![0u8; total];
    if ends_in_7777 {
        bytes[total - 4..].copy_from_slice(b"7777");
    }
    let sections_end = if ends_in_7777 { total - 4 } else { total };
    let u24 = |bytes: &mut [u8], at: usize, value: usize| {
        bytes[at..at + 3].copy_from_slice(&(value as u32).to_be_bytes()[1..]);
    };
    for k in 0..n {
        let o = k * 40;
        bytes[o..o + 4].copy_from_slice(b"BUFR");
        u24(
            &mut bytes,
            o + 4,
            total - o + if ends_in_7777 { 0 } else { 1000 },
        );
        bytes[o + 7] = 4;
        let s1 = o + 8;
        let s1_len = if long_section == 1 {
            sections_end - s1
        } else {
            22
        };
        u24(&mut bytes, s1, s1_len);
        bytes[s1 + 13] = 38;
        if long_section == 3 {
            let s3 = s1 + 22;
            u24(&mut bytes, s3, sections_end - s3);
        }
    }
    bytes
}

/// The scan's work per candidate doesn't grow with the section lengths it
/// states, so a file of overlapping candidates opens in time linear in its
/// size, whether their lengths run past the end or end on its `7777`.
///
/// Timed as a scaling: a file eight times the size opens in under 24 times
/// the time. Reading each stated section was quadratic, which is 64.
#[test]
fn overlapping_candidates_with_long_sections_open_in_linear_time() {
    const SMALL: usize = 1 << 19;
    const K: usize = 8;
    for long_section in [1, 3] {
        for ends_in_7777 in [false, true] {
            let case = format!("section {long_section}, ends in 7777: {ends_in_7777}");
            let small = every_40_bytes_a_section_to_the_end(SMALL, long_section, ends_in_7777);
            let big = every_40_bytes_a_section_to_the_end(K * SMALL, long_section, ends_in_7777);
            for (bytes, size) in [(&small, SMALL), (&big, K * SMALL)] {
                let reader = open(bytes.clone());
                assert_eq!(reader.message_count(), size / 40, "{case}");
                for m in reader.messages() {
                    assert_eq!(refusal(m).kind(), RefusalKind::Malformed, "{case}");
                    if let Some(description) = m.description() {
                        assert!(description.descriptors().is_none(), "{case}");
                    }
                }
            }
            let (small, big) = alternating(
                9,
                9 * K as u32 / 2,
                || open(small.clone()),
                || open(big.clone()),
            );
            assert_scales_linearly(&case, K as u32, small, big);
        }
    }
}

/// Edition 3 pads section 3 to an even length; the pad is no descriptor.
#[test]
fn a_pad_octet_is_not_read_as_a_descriptor() {
    let spec = Spec {
        edition: 3,
        descriptors: vec![12101, 12103],
        ..Spec::default()
    };
    let mut s3 = section_3(&spec);
    s3.push(0);
    s3[2] += 1;
    let m = only(assemble(3, &[section_1(&spec), s3, section(&[0; 9])]));
    assert_eq!(m.refusal(), None);
    assert_eq!(
        m.description().unwrap().descriptors(),
        Some(&[d(12101), d(12103)][..])
    );
}

/// Two messages with one descriptor list and different versions expand
/// each with its own tables: 0 04 008 is in Table B up to version 18 only.
#[test]
fn one_list_under_two_versions_reads_each_with_its_own() {
    let at = |version| {
        message(&Spec {
            version,
            descriptors: vec![4008, 12101],
            ..Spec::default()
        })
    };
    let reader = open([at(18), at(47), at(18)].concat());
    assert_eq!(reader.messages()[0].refusal(), None);
    assert_eq!(refusal(&reader.messages()[1]).descriptor(), Some(d(4008)));
    assert_eq!(reader.messages()[2].refusal(), None);
}

/// A fault inside a bundled Table D entry is the table's, not the message's:
/// it is refused as unsupported, naming the entry and version. Both cases are
/// in the tables as eccodes ships them (see `tests/fixtures/NOTICE.md`).
#[test]
fn a_fault_in_a_bundled_table_entry_is_not_the_messages() {
    let bytes = |version, descriptor| {
        message(&Spec {
            version,
            descriptors: vec![descriptor],
            ..Spec::default()
        })
    };
    // Version 6's 3 13 043 has a 1 12 000 with only 11 descriptors after it.
    let m = only(bytes(6, 313043));
    let r = refusal(&m);
    assert_eq!(r.kind(), RefusalKind::Unsupported);
    assert_eq!(r.descriptor(), Some(d(313043)));
    assert!(
        r.reason()
            .contains("Table D entry 3 13 043 of master table version 6"),
        "{}",
        r.reason()
    );
    assert!(r.reason().contains("1 12 000"), "{}", r.reason());
    let error = open(bytes(6, 313043)).expanded_descriptors(0).unwrap_err();
    assert!(
        matches!(error.kind(), FieldglassError::UnsupportedSection(_)),
        "{error:?}"
    );
    // Version 13's 3 08 015 and 3 08 016 name the local element 0 01 205,
    // which ECMWF's local table version 0 defines; from center 7, which
    // has no local table bundled, it is undefined.
    for sequence in [308015, 308016] {
        let mut bytes = bytes(13, sequence);
        // Edition 4: section 1's octets 5 and 6 are the center.
        assert_eq!(bytes[8 + 5], 98);
        bytes[8 + 5] = 7;
        let m = only(bytes);
        let r = refusal(&m);
        assert_eq!(r.kind(), RefusalKind::Unsupported);
        assert_eq!(r.descriptor(), Some(d(1205)));
        let entry = format!("Table D entry {} of master table version 13", d(sequence));
        assert!(r.reason().contains(&entry), "{}", r.reason());
    }
    // The same fault in the message's own list stays malformed.
    assert_eq!(
        refusal(&with(&[112000, 31001, 12101])).kind(),
        RefusalKind::Malformed
    );
}

/// Bits written most significant first, for a made-up section 4.
#[derive(Default)]
struct Bits(Vec<bool>);

impl Bits {
    fn put(mut self, value: u64, width: u32) -> Self {
        for i in (0..width).rev() {
            self.0.push((value >> i) & 1 == 1);
        }
        self
    }

    fn octets(&self) -> Vec<u8> {
        self.0
            .chunks(8)
            .map(|c| {
                c.iter()
                    .enumerate()
                    .fold(0u8, |o, (i, &b)| o | (u8::from(b) << (7 - i)))
            })
            .collect()
    }
}

fn with_data(descriptors: &[u32], subsets: u16, data: Vec<u8>) -> BufrReader {
    open(message(&Spec {
        descriptors: descriptors.to_vec(),
        subsets,
        data,
        ..Spec::default()
    }))
}

/// Table C note 4: 2 07 may not be nested with 2 01, 2 02 or 2 03, either
/// way round. The listing refuses it as malformed, naming the operator that
/// comes second. One that is cancelled first is fine.
#[test]
fn operator_207_nested_with_201_202_or_203_is_malformed() {
    for (list, second) in [
        (&[201130, 207002, 12101][..], 207002),
        (&[202130, 207002, 12101], 207002),
        (&[203010, 7004, 203255, 207001, 12101], 207001),
        (&[207002, 201130, 12101], 201130),
        (&[207002, 202129, 12101], 202129),
        (&[207002, 203010, 7004, 203255], 203010),
    ] {
        let m = with(list);
        let r = refusal(&m);
        assert_eq!(r.kind(), RefusalKind::Malformed, "{list:?}: {}", r.reason());
        assert_eq!(r.descriptor(), Some(d(second)), "{list:?}");
        assert!(r.reason().contains("note 4"), "{}", r.reason());
    }
    for list in [
        &[201130, 12101, 201000, 207002, 12101, 207000][..],
        &[207002, 12101, 207000, 202130, 12101, 202000],
        &[203010, 7004, 203255, 7004, 203000, 207001, 12101],
        // 2 03 255 only ends the definitions.
        &[207001, 12101, 203255],
    ] {
        assert_eq!(with(list).refusal(), None, "{list:?}");
    }
}

/// A numeric width that 2 01 or 2 06 makes 0 or less is malformed, and one
/// past 64 bits is beyond the reader. Code tables, flag tables, characters
/// and class 31 keep their Table B widths.
#[test]
fn a_width_operators_make_impossible_is_refused() {
    // 0 12 101 is 16 bits.
    for (list, kind) in [
        (&[201112, 12101][..], RefusalKind::Malformed),
        (&[201100, 12101], RefusalKind::Malformed),
        (&[201177, 12101], RefusalKind::Unsupported),
        (&[207020, 12101], RefusalKind::Unsupported),
        // 2 06 before an element Table B defines.
        (&[206000, 12101], RefusalKind::Malformed),
        (&[206065, 12101], RefusalKind::Unsupported),
    ] {
        let m = with(list);
        let r = refusal(&m);
        assert_eq!(r.kind(), kind, "{list:?}: {}", r.reason());
        assert_eq!(r.descriptor(), Some(d(12101)), "{list:?}");
    }
    for list in [
        &[201113, 12101, 201000][..],
        &[201176, 12101, 201000],
        &[206064, 12101],
        &[206000, 63255],
        &[201100, 2001, 2002, 1015, 101000, 31001, 2001, 201000],
    ] {
        assert_eq!(with(list).refusal(), None, "{list:?}");
    }
}

/// 2 03 YYY with YYY past 64 asks for reference values wider than the
/// reader holds; 255 ends the definitions and 64 is the widest read.
#[test]
fn operator_203_wider_than_64_bits_is_refused() {
    let m = with(&[203065, 7004, 203255]);
    let r = refusal(&m);
    assert_eq!(r.kind(), RefusalKind::Unsupported);
    assert_eq!(r.descriptor(), Some(d(203065)));
    assert_eq!(with(&[203064, 7004, 203255, 203000]).refusal(), None);
}

/// 2 07 multiplies a reference value by ten to the YYY; one that leaves 64
/// bits is refused. 0 07 040's reference is 62000000, and 2 07 012 keeps
/// its width at 62 bits.
#[test]
fn a_reference_207_multiplies_past_64_bits_is_refused() {
    let m = with(&[207012, 7040, 207000]);
    let r = refusal(&m);
    assert_eq!(r.kind(), RefusalKind::Unsupported, "{}", r.reason());
    assert_eq!(r.descriptor(), Some(d(7040)));
    assert_eq!(with(&[207011, 7040, 207000]).refusal(), None);
}

/// The listing walks a replication's members once, so a width that goes
/// wrong only on a later repetition is found while section 4 is read, and
/// refused then.
#[test]
fn a_width_that_goes_wrong_on_a_later_repetition_fails_the_decode() {
    let reader = with_data(
        &[102002, 12101, 201177],
        1,
        Bits::default().put(28712, 16).octets(),
    );
    assert_eq!(reader.messages()[0].refusal(), None);
    let error = reader.subset(0, 0).unwrap_err();
    assert!(
        matches!(error.kind(), FieldglassError::UnsupportedSection(_)),
        "{error}"
    );
    assert!(error.to_string().contains("65 bits"), "{error}");
}

/// Section 4 ending inside an element is malformed, naming the element,
/// and the subsets after it can't be found.
#[test]
fn section_4_ending_inside_a_subset_is_malformed() {
    // Three subsets of 0 12 101, 16 bits each, and 24 bits of data.
    let reader = with_data(&[12101], 3, vec![0x70, 0x28, 0x70]);
    assert!(reader.subset(0, 0).is_ok());
    let error = reader.subset(0, 1).unwrap_err();
    assert!(matches!(error.kind(), FieldglassError::Parse(_)), "{error}");
    let text = error.to_string();
    assert!(
        text.contains("subset 1") && text.contains("0 12 101"),
        "{text}"
    );
    let error = reader.subset(0, 2).unwrap_err();
    assert!(error.to_string().contains("after subset 1"), "{error}");
    assert_eq!(error.location().unwrap().message_index, Some(0), "{error}");
}

/// Nested delayed replications multiply: 65535 x 65535 repetitions of an
/// operator, which reads no bits, from four octets of factors. The decode
/// stops at MAX_SUBSET_DESCRIPTORS: the refusal names it, and a decode that
/// kept going would not return.
#[test]
fn nested_replications_are_bounded_per_subset() {
    // The data holds 17 factors. Sixteen replications visit 16 x 65,537 =
    // 1,048,592 descriptors (65,535 repetitions, the replication and its
    // factor each), which is just past MAX_SUBSET_DESCRIPTORS (2^20), so the
    // walk stops while it reads the seventeenth factor's turn. A limit
    // raised by an eighth or more lets the walk go on to a factor the data
    // does not hold, and the error is then a parse error, not the limit.
    // With 64 factors, as this once supplied, a limit raised up to 32 times
    // went unnoticed.
    let mut bits = Bits::default();
    for _ in 0..17 {
        bits = bits.put(65535, 16);
    }
    let reader = with_data(&[103000, 31002, 101000, 31002, 201000], 1, bits.octets());
    assert_eq!(reader.messages()[0].refusal(), None);
    let error = reader.subset(0, 0).unwrap_err();
    assert!(
        matches!(error.kind(), FieldglassError::UnsupportedSection(_)),
        "{error}"
    );
    assert!(
        error
            .to_string()
            .contains(&MAX_SUBSET_DESCRIPTORS.to_string()),
        "{error}"
    );
}

/// A delayed repetition repeats data it read once, so its count buys work
/// without bits; it is counted as if read again, before anything is
/// copied.
#[test]
fn delayed_repetition_is_bounded_before_it_copies() {
    let data = Bits::default()
        .put(65535, 16)
        .put(65535, 16)
        .put(28712, 16)
        .octets();
    let reader = with_data(&[103000, 31012, 101000, 31012, 12101], 1, data);
    let error = reader.subset(0, 0).unwrap_err();
    assert!(
        matches!(error.kind(), FieldglassError::UnsupportedSection(_)),
        "{error}"
    );
    assert!(
        error
            .to_string()
            .contains(&MAX_SUBSET_DESCRIPTORS.to_string()),
        "{error}"
    );
}

/// Every subset of a message is walked to find where the next starts, so
/// the subsets together are bounded too: 1025 subsets of 65537 descriptors
/// each pass MAX_MESSAGE_DESCRIPTORS, and the ones before that read.
#[test]
fn the_subsets_of_a_message_are_bounded_together() {
    let subsets = 1025u16;
    let per = 1 + 65535;
    assert!(u64::from(subsets) * per > MAX_MESSAGE_DESCRIPTORS);
    let mut bits = Bits::default();
    for _ in 0..subsets {
        bits = bits.put(65535, 16);
    }
    let reader = with_data(&[101000, 31002, 201000], subsets, bits.octets());
    assert!(reader.subset(0, 0).is_ok());
    let last_whole = usize::try_from(MAX_MESSAGE_DESCRIPTORS / per).unwrap() - 1;
    assert!(reader.subset(0, last_whole).is_ok());
    let error = reader.subset(0, usize::from(subsets) - 1).unwrap_err();
    assert!(
        error
            .to_string()
            .contains(&MAX_MESSAGE_DESCRIPTORS.to_string()),
        "{error}"
    );
}

/// Table C note 10: operators aren't applied to class 31, so 0 31 001
/// written as an element, not as a factor, keeps its 8 bits under 2 01 130.
#[test]
fn class_31_elements_keep_their_table_b_width() {
    let data = Bits::default().put(5, 8).put(28712, 18).octets();
    let reader = with_data(&[201130, 31001, 12101, 201000], 1, data);
    let subset = reader.subset(0, 0).unwrap();
    let values: Vec<_> = subset
        .entries()
        .iter()
        .map(|e| match e {
            Entry::Element(e) => (e.descriptor().fxxyyy(), e.width(), e.value().clone()),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        values,
        [
            (31001, 8, Value::Number(5.0)),
            (12101, 18, Value::Number(287.12)),
        ]
    );
}

/// Table C, 2 01: the width it adds is to elements "other than CCITT IA5,
/// code or flag tables", so a code table (0 20 003) and a flag table
/// (0 02 002) keep their Table B width under 2 01 140. The 0 12 101 after
/// them is widened by 12 bits.
#[test]
fn code_and_flag_tables_keep_their_table_b_width_under_201() {
    let data = Bits::default()
        .put(5, 9)
        .put(0b1010, 4)
        .put(28712, 16 + 12)
        .octets();
    let reader = with_data(&[201140, 20003, 2002, 12101, 201000], 1, data);
    assert_eq!(reader.messages()[0].refusal(), None);
    let subset = reader.subset(0, 0).unwrap();
    let values: Vec<_> = subset
        .entries()
        .iter()
        .map(|e| match e {
            Entry::Element(e) => (e.descriptor().fxxyyy(), e.width(), e.value().clone()),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        values,
        [
            (20003, 9, Value::Number(5.0)),
            (2002, 4, Value::Number(10.0)),
            (12101, 28, Value::Number(287.12)),
        ]
    );
}

/// A flag table element 2 06 describes at fewer bits than its table counts:
/// its meanings name the bits set, counted from the most significant of the
/// width read, and asking for them doesn't panic. 0 08 042 is 18 bits and
/// its table goes on past bit 5; 2 06 005 reads it at 5 bits, and 0b10110
/// sets bits 1, 3 and 4.
///
/// The `bit <= width` bound only keeps the shift from underflowing: a bit
/// past the width shifts a 32-bit figure by a wrapped amount, which in a
/// release build reads 0 and names nothing. So a mutant of the bound fails
/// this test in a debug build (overflow) and not in release.
#[cfg(feature = "code-tables")]
#[test]
fn a_flag_element_narrowed_by_206_names_only_bits_it_has() {
    use fieldglass_bufr::tables::Figure;
    let data = Bits::default().put(0b10110, 5).octets();
    let reader = with_data(&[206005, 8042], 1, data);
    let subset = reader.subset(0, 0).unwrap();
    let Entry::Element(flags) = &subset.entries()[0] else {
        panic!("{:?}", subset.entries())
    };
    assert_eq!((flags.width(), flags.value()), (5, &Value::Number(22.0)));
    let named: Vec<_> = flags
        .meanings()
        .iter()
        .map(|meaning| match meaning.figure() {
            Figure::Bits { first, last, .. } => (first, last, meaning.name()),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        named,
        [
            (1, 1, "Surface"),
            (3, 3, "Tropopause level"),
            (4, 4, "Maximum wind level"),
        ]
    );
}

/// A flag whose entry says what it means when clear is listed when clear
/// only if the element has its bit (#2754). 0 40 011 is 8 bits; 2 06 002
/// reads it at 2, so bits 3 and 4, whose entries say "0 = 4 points over
/// ocean", aren't in it and aren't listed, while bit 2's is, set or clear.
#[cfg(feature = "code-tables")]
#[test]
fn a_narrowed_flag_element_lists_no_clear_flag_past_its_width() {
    let data = Bits::default().put(0b10, 2).put(0b00, 2).octets();
    let reader = with_data(&[206002, 40011, 206002, 40011], 1, data);
    let subset = reader.subset(0, 0).unwrap();
    let named: Vec<(u32, Vec<&str>)> = subset
        .entries()
        .iter()
        .map(|entry| {
            let Entry::Element(flags) = entry else {
                panic!("{entry:?}")
            };
            assert_eq!(flags.width(), 2);
            (
                flags.descriptor().fxxyyy(),
                flags.meanings().iter().map(|m| m.name()).collect(),
            )
        })
        .collect();
    let tide = "Ocean tide solution 1 interpolation flag (0 = 4 points over ocean, 1 = less than 4 points)";
    assert_eq!(
        named,
        [
            (
                40011,
                vec!["Mean sea-surface (MSS) interpolation flag", tide]
            ),
            (40011, vec![tide]),
        ]
    );
}

/// A second 2 03 definition replaces the first, as eccodes reads it: an
/// element the first defined and the second doesn't reads with its Table B
/// reference again.
#[test]
fn a_new_203_definition_replaces_the_last() {
    let data = Bits::default().put(10, 8).put(5, 8).put(28712, 16).octets();
    let reader = with_data(
        &[203008, 12101, 203255, 203008, 7004, 203255, 12101, 203000],
        1,
        data,
    );
    let subset = reader.subset(0, 0).unwrap();
    let last = subset
        .entries()
        .iter()
        .rev()
        .find_map(|e| match e {
            Entry::Element(e) => Some(e),
            _ => None,
        })
        .unwrap();
    assert_eq!(last.descriptor().fxxyyy(), 12101);
    assert_eq!(last.reference(), 0);
    assert_eq!(last.value(), &Value::Number(287.12));
}

/// A compressed message (#1996) of `subsets` subsets with this section 4.
fn compressed(descriptors: &[u32], subsets: u16, data: Vec<u8>) -> BufrReader {
    open(message(&Spec {
        descriptors: descriptors.to_vec(),
        subsets,
        data,
        compressed: true,
        ..Spec::default()
    }))
}

/// Section 4 ending inside a compressed element's increments: the walk
/// that checks the message finds it, and every subset fails with it, naming
/// the element.
#[test]
fn compressed_data_ending_inside_the_increments_is_malformed() {
    // 0 12 101 over three subsets: R0, NBINC 8, and two of the three
    // increments, padded to 40 bits.
    let data = Bits::default()
        .put(28712, 16)
        .put(8, 6)
        .put(1, 8)
        .put(2, 8)
        .octets();
    let reader = compressed(&[12101], 3, data);
    for subset in 0..3 {
        let error = reader.subset(0, subset).unwrap_err();
        assert!(matches!(error.kind(), FieldglassError::Parse(_)), "{error}");
        let text = error.to_string();
        assert!(
            text.contains(&format!("subset {subset}")) && text.contains("0 12 101"),
            "{text}"
        );
    }
}

/// A compressed message with no subsets has none to read.
#[test]
fn a_compressed_message_with_no_subsets_reads_none() {
    let reader = compressed(&[12101], 0, Vec::new());
    assert!(matches!(
        reader.subset(0, 0),
        Err(FieldglassError::OutOfRange { index: 0, bound: 0 })
    ));
}

/// A 2 03 new reference value in a compressed message is R0 plus the
/// subset's increment. A sum past the YYY bits is that subset's fault: the
/// other subsets read.
#[test]
fn a_compressed_new_reference_past_its_width_fails_its_subset_only() {
    // 2 03 004: R0 15, NBINC 1, increments 1 and 0, so subset 0's sum is
    // 16, five bits, and subset 1's is 15, -7 in sign and magnitude. Then
    // 0 12 101 with every subset 10.
    let data = Bits::default()
        .put(15, 4)
        .put(1, 6)
        .put(1, 1)
        .put(0, 1)
        .put(10, 16)
        .put(0, 6)
        .octets();
    let reader = compressed(&[203004, 12101, 203255, 12101, 203000], 2, data);
    let error = reader.subset(0, 0).unwrap_err();
    assert!(matches!(error.kind(), FieldglassError::Parse(_)), "{error}");
    assert!(error.to_string().contains("4 bits"), "{error}");
    let subset = reader.subset(0, 1).unwrap();
    let last = subset
        .entries()
        .iter()
        .find_map(|e| match e {
            Entry::Element(e) => Some(e),
            _ => None,
        })
        .unwrap();
    assert_eq!(last.reference(), -7);
    assert_eq!(last.value(), &Value::Number(0.03));
}

/// Each read of a compressed subset walks every descriptor, so the subsets
/// together are bounded as an uncompressed message's are: with 65537
/// descriptors a subset, the ones past MAX_MESSAGE_DESCRIPTORS are refused,
/// and the ones before read.
#[test]
fn the_subsets_of_a_compressed_message_are_bounded_together() {
    let subsets = 1025u16;
    let per = 1 + 65535 + 1;
    assert!(u64::from(subsets) * per > MAX_MESSAGE_DESCRIPTORS);
    // The factor 0 31 002: 65535 in R0, every subset the same.
    let data = Bits::default().put(65535, 16).put(0, 6).octets();
    let reader = compressed(&[101000, 31002, 201000], subsets, data);
    assert!(reader.subset(0, 0).is_ok());
    let last_whole = usize::try_from(MAX_MESSAGE_DESCRIPTORS / per).unwrap() - 1;
    assert!(reader.subset(0, last_whole).is_ok());
    let error = reader.subset(0, usize::from(subsets) - 1).unwrap_err();
    assert!(
        error
            .to_string()
            .contains(&MAX_MESSAGE_DESCRIPTORS.to_string()),
        "{error}"
    );
}

/// The check that every subset shares a replication count reads each
/// factor's increments once, in one walk; a subset's read after that steps
/// over the others' increments without reading them. So reading all the
/// subsets of a message whose factors have increments is linear in its
/// size.
///
/// Timed as a scaling: eight times the subsets, each with its own increments
/// to step over, read in under 24 times the time. Reading the others'
/// increments for every subset was quadratic, which is 64.
#[test]
fn reading_every_compressed_subset_is_linear() {
    let reader_of = |subsets: u16| {
        // 64 replications of 0 31 001, each R0 1, NBINC 1 and `subsets`
        // increments of 0, then 0 12 101 the same in every subset.
        let mut bits = Bits::default();
        let mut descriptors = Vec::new();
        for _ in 0..64 {
            bits = bits.put(1, 8).put(1, 6);
            for _ in 0..subsets {
                bits = bits.put(0, 1);
            }
            bits = bits.put(28712, 16).put(0, 6);
            descriptors.extend([101000, 31001, 12101]);
        }
        compressed(&descriptors, subsets, bits.octets())
    };
    let read_all = |reader: &BufrReader, subsets: u16| {
        for subset in 0..usize::from(subsets) {
            let read = reader.subset(0, subset).unwrap();
            assert_eq!(read.entries().len(), 64);
        }
    };
    let (small, big) = (reader_of(4_095), reader_of(32_767));
    let (small, big) = alternating(9, 36, || read_all(&small, 4_095), || read_all(&big, 32_767));
    assert_scales_linearly("all the subsets of a compressed message", 8, small, big);
}

/// 2 06 before a character element whose width isn't whole octets: its bits
/// are skipped, and in a compressed message its increments count in octets,
/// as a character element's do.
#[test]
fn a_compressed_character_element_skipped_by_206_counts_octets() {
    // 0 01 015 described as 12 bits: R0, NBINC 1 (octet), two increments of
    // one octet. Then 0 12 101, 287.12 in both subsets.
    let data = Bits::default()
        .put(0, 12)
        .put(1, 6)
        .put(0x41, 8)
        .put(0x42, 8)
        .put(28712, 16)
        .put(0, 6)
        .octets();
    let reader = compressed(&[206012, 1015, 12101], 2, data);
    for subset in 0..2 {
        let read = reader.subset(0, subset).unwrap();
        let values: Vec<_> = read
            .entries()
            .iter()
            .map(|e| match e {
                Entry::Element(e) => e.value().clone(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(values, [Value::Skipped, Value::Number(287.12)]);
    }
}

/// 2 05 000 inserts no characters, so a compressed message has no R0 bits
/// for it, which is not a reference of all ones: it reads as the same
/// descriptors do uncompressed, and with increments, as its increments.
#[test]
fn a_compressed_205_000_reads_as_it_does_uncompressed() {
    let values = |reader: &BufrReader, subset: usize| -> Vec<Value> {
        reader
            .subset(0, subset)
            .unwrap()
            .entries()
            .iter()
            .map(|e| match e {
                Entry::Element(e) => e.value().clone(),
                other => panic!("{other:?}"),
            })
            .collect()
    };
    let uncompressed = open(message(&Spec {
        descriptors: vec![205000, 12101],
        subsets: 2,
        data: Bits::default().put(28712, 16).put(28712, 16).octets(),
        ..Spec::default()
    }));
    // R0 of no bits, NBINC 0, then 0 12 101 the same in both subsets.
    let reader = compressed(
        &[205000, 12101],
        2,
        Bits::default().put(0, 6).put(28712, 16).put(0, 6).octets(),
    );
    for subset in 0..2 {
        assert_eq!(values(&reader, subset), values(&uncompressed, subset));
        assert_eq!(
            values(&reader, subset),
            [Value::Text(String::new()), Value::Number(287.12)]
        );
    }
    // NBINC 1: one octet per subset, "A" and "B".
    let reader = compressed(
        &[205000, 12101],
        2,
        Bits::default()
            .put(1, 6)
            .put(u64::from(b'A'), 8)
            .put(u64::from(b'B'), 8)
            .put(28712, 16)
            .put(0, 6)
            .octets(),
    );
    for (subset, text) in [(0, "A"), (1, "B")] {
        assert_eq!(
            values(&reader, subset),
            [Value::Text(text.into()), Value::Number(287.12)]
        );
    }
}
