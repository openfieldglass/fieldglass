//! Reading the header and walking the IFD chain through a [`ByteSource`].
//!
//! Every read is announced to the source with [`ByteSource::prefetch`] first
//! (ADR-0005): the header, then for each IFD its entry count, its entries,
//! and in one batch the values of the tags this crate reads. A remote source
//! therefore makes three requests per IFD and never one per tag.

use fieldglass_core::error::counted;
use std::borrow::Cow;
use std::cell::Cell;
use std::collections::BTreeSet;

use fieldglass_core::bytes::read_exact;
use fieldglass_core::{ByteRange, ByteSource, FieldglassError, FieldglassErrorLocation, Rule};

use crate::decode::{SampleValue, cpl_atof_m, groups_thousands, nodata_misread, nodata_space};
use crate::gdal_metadata;
use crate::ifd::{
    BlockLayout, Blocks, ByteOrder, Entry, FieldType, GeoTags, Ifd, SampleType, TiffVariant,
    ValueLocation,
};
use crate::problem::{self, Action, FoundUsed, Kept, Problem};
use crate::tag;

/// The most IFDs [`Tiff::read`](crate::Tiff::read) follows in one chain.
///
/// GDAL writes a few dozen at most (an image, its mask and their overviews);
/// libtiff stops at 1,048,576. The bound is on work and memory: past it a
/// chain is a fuzzer's, not a writer's. An IFD past it ends the chain
/// ([`Action::ChainEnded`]).
pub(crate) const MAX_IFDS: usize = 65_536;

/// The most entries this reader reads of one IFD. Classic TIFF stores the count
/// in 16 bits, so this is its own limit; BigTIFF sets none, and libtiff refuses
/// a larger count too.
pub(crate) const MAX_ENTRIES: u64 = 65_535;

/// Bytes the whole walk may read beyond twice the file's size.
const READ_SLACK: u64 = 64 << 10;

/// How many bytes the IFD walk may still read.
///
/// A writer puts each IFD and each of its values in its own place in the file,
/// so the walk reads each byte of the file at most once. A hostile file can
/// instead point many IFDs at one large value, or start IFDs a few bytes apart
/// so their entries overlap, and have a small file decode into far more memory
/// than it holds (every offset becomes a `u64`, every entry an [`Entry`]). The
/// walk is therefore held to twice the file's size, plus [`READ_SLACK`], which
/// no file whose parts are where TIFF puts them comes near.
struct Budget {
    left: Cell<u64>,
    limit: u64,
}

impl Budget {
    fn for_size(size: u64) -> Self {
        let limit = size.saturating_mul(2).saturating_add(READ_SLACK);
        Self {
            left: Cell::new(limit),
            limit,
        }
    }

    fn spend(&self, bytes: u64, size: u64) -> Result<(), FieldglassError> {
        match self.left.get().checked_sub(bytes) {
            Some(left) => {
                self.left.set(left);
                Ok(())
            }
            None => Err(parse_error(format!(
                "the IFDs would read more than {} bytes of a {size}-byte file; they overlap \
                 or share their values",
                self.limit
            ))),
        }
    }
}

/// What the header says.
pub(crate) struct Header {
    pub(crate) order: ByteOrder,
    pub(crate) variant: TiffVariant,
    pub(crate) first_ifd: u64,
}

/// The magic a TIFF file starts with, in the error a non-TIFF gets.
const EXPECTED_MAGIC: &str = "a TIFF header (II*\\0, MM\\0*, II+\\0 or MM\\0+)";

fn parse_error(message: String) -> FieldglassError {
    FieldglassError::Parse(format!("TIFF: {message}"))
}

/// Where in a TIFF an error or a [`Problem`] is (#1072).
///
/// A TIFF has no messages or sections in GRIB's sense, so the mapping is
/// this crate's: each IFD counts as a message, by its index in the chain
/// (an IFD is one raster, as a GRIB message is), and the byte offset is
/// where that IFD starts. The section and template stay empty; a section
/// number is a `u8` and a chain may hold 65,536 IFDs. The header is in no
/// message: byte 0, or its first-IFD offset field when that is at fault.
pub(crate) fn ifd_location(index: usize, offset: u64) -> FieldglassErrorLocation {
    FieldglassErrorLocation::message(index).at_offset(offset)
}

/// The header, for an error in it.
fn header_location() -> FieldglassErrorLocation {
    FieldglassErrorLocation::default().at_offset(0)
}

/// The header's first-IFD offset field, for a fault in the offset it holds
/// (ADR-0022: the first byte the check is about).
fn first_ifd_field_location(variant: TiffVariant) -> FieldglassErrorLocation {
    let at = match variant {
        TiffVariant::Classic => 4,
        TiffVariant::BigTiff => 8,
    };
    FieldglassErrorLocation::default().at_offset(at)
}

/// Reads numbers in the file's byte order.
#[derive(Clone, Copy)]
pub(crate) struct Endian(pub(crate) ByteOrder);

impl Endian {
    fn u16(self, b: &[u8]) -> u16 {
        let a = [b[0], b[1]];
        match self.0 {
            ByteOrder::LittleEndian => u16::from_le_bytes(a),
            ByteOrder::BigEndian => u16::from_be_bytes(a),
        }
    }

    fn u32(self, b: &[u8]) -> u32 {
        let a = [b[0], b[1], b[2], b[3]];
        match self.0 {
            ByteOrder::LittleEndian => u32::from_le_bytes(a),
            ByteOrder::BigEndian => u32::from_be_bytes(a),
        }
    }

    fn u64(self, b: &[u8]) -> u64 {
        let a = [b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]];
        match self.0 {
            ByteOrder::LittleEndian => u64::from_le_bytes(a),
            ByteOrder::BigEndian => u64::from_be_bytes(a),
        }
    }
}

/// The range, if it lies wholly inside a source of `size` bytes.
fn inside(start: u64, len: u64, size: u64) -> Option<ByteRange> {
    let range = ByteRange::new(start, len);
    (range.end()? <= size).then_some(range)
}

fn fetch<'s, S: ByteSource + ?Sized>(
    source: &'s S,
    range: ByteRange,
) -> Result<Cow<'s, [u8]>, FieldglassError> {
    source.prefetch(&[range])?;
    read_exact(source, range)
}

pub(crate) fn read_header<S: ByteSource + ?Sized>(source: &S) -> Result<Header, FieldglassError> {
    let size = source.size();
    let head = fetch(source, ByteRange::new(0, size.min(16)))?;
    if head.len() < 8 {
        // Four bytes say it is a TIFF; it is then a short one, not some
        // other kind of file.
        let magic = head
            .get(..4)
            .filter(|m| matches!(m, [b'I', b'I', 42 | 43, 0] | [b'M', b'M', 0, 42 | 43]));
        return Err(match magic {
            Some(m) => {
                let (what, len) = if m.contains(&43) {
                    ("BigTIFF", 16)
                } else {
                    ("TIFF", 8)
                };
                parse_error(format!(
                    "a {what} header is {len} bytes and the file has {}",
                    head.len()
                ))
                .at(header_location())
            }
            None => FieldglassError::invalid_magic(EXPECTED_MAGIC, &head),
        });
    }
    let order = match &head[..2] {
        b"II" => ByteOrder::LittleEndian,
        b"MM" => ByteOrder::BigEndian,
        _ => return Err(FieldglassError::invalid_magic(EXPECTED_MAGIC, &head)),
    };
    let e = Endian(order);
    match e.u16(&head[2..4]) {
        42 => Ok(Header {
            order,
            variant: TiffVariant::Classic,
            first_ifd: u64::from(e.u32(&head[4..8])),
        }),
        43 => {
            if head.len() < 16 {
                return Err(parse_error(format!(
                    "a BigTIFF header is 16 bytes and the file has {}",
                    head.len()
                ))
                .at(header_location()));
            }
            let (offset_size, reserved) = (e.u16(&head[4..6]), e.u16(&head[6..8]));
            if offset_size != 8 || reserved != 0 {
                return Err(parse_error(format!(
                    "a BigTIFF header gives an offset size of 8 and then 0; this one gives \
                     {offset_size} and {reserved}"
                ))
                .at(header_location()));
            }
            Ok(Header {
                order,
                variant: TiffVariant::BigTiff,
                first_ifd: e.u64(&head[8..16]),
            })
        }
        _ => Err(FieldglassError::invalid_magic(EXPECTED_MAGIC, &head)),
    }
}

/// Walk the chain from the header's first IFD to the one whose next offset is
/// zero, or to the last one that can be read.
///
/// The first IFD must read, or the file is refused, citing the rule the same
/// fault would end the chain under at a later IFD: [`problem::IFD_CHAIN`] for
/// an offset that leads to no IFD, else the rule of the field at fault
/// ([`problem::REQUIRED_FIELDS`], [`problem::ENTRY_VALUE`] or
/// [`problem::BYTE_COUNTS`]), or [`problem::ENTRY_LIMIT`] past
/// [`MAX_ENTRIES`]. After it, the chain ends at the last IFD read, with a
/// [`Problem`] saying why, as GDAL's scan stops there: at a next offset that
/// leads to no IFD, to one already read (a loop) or to one past [`MAX_IFDS`],
/// or to an IFD that can't be read. The read budget, too many blocks and a
/// failing source are refused wherever they happen.
///
/// Where each is placed: a fault of the offset ([`Stop::Pointer`]) at the field
/// that holds it, in the header or in the IFD before; a fault of the IFD
/// itself ([`Stop::Malformed`]) at that IFD.
///
/// The problems are kept as [`Kept`] keeps them: at most
/// [`FINDINGS_PER_RULE`](fieldglass_core::FINDINGS_PER_RULE) of a rule, the
/// rest counted. Beside them, the [`ChainEnd`] when the chain ended at an IFD
/// it did not read, which a loop does not: the IFD it leads back to is read.
pub(crate) fn read_ifds<S: ByteSource + ?Sized>(
    source: &S,
    header: &Header,
) -> Result<(Vec<Ifd>, Kept, Option<ChainEnd>), FieldglassError> {
    if header.first_ifd == 0 {
        return Err(parse_error(
            "the header's first IFD offset is 0, so the file holds no image".to_owned(),
        )
        .at(first_ifd_field_location(header.variant))
        .citing(&problem::IFD_CHAIN));
    }
    let mut ifds: Vec<Ifd> = Vec::new();
    let mut problems = Kept::default();
    let mut seen = BTreeSet::new();
    let budget = Budget::for_size(source.size());
    let mut next = header.first_ifd;
    // Where the last IFD read keeps `next`, and how long that field is.
    let shape = Shape::of(header.variant);
    let mut next_field = (0, 0);
    let mut chain_end = None;
    while next != 0 {
        // Neither can stop the first IFD: `seen` is empty and `MAX_IFDS` is
        // not 0, so there is always a last IFD to end the chain at.
        let mut limit = false;
        let mut looped = false;
        let why = if ifds.len() == MAX_IFDS {
            limit = true;
            Some(format!(
                "the IFD at byte {next} would be IFD {MAX_IFDS}, past the {MAX_IFDS} one \
                 chain may hold"
            ))
        } else if !seen.insert(next) {
            looped = true;
            Some(format!(
                "the IFD at byte {next} was already read, so the chain would loop forever"
            ))
        } else {
            None
        };
        let outcome = match why {
            Some(why) => {
                let rule = if limit {
                    &problem::IFD_LIMIT
                } else {
                    &problem::IFD_CHAIN
                };
                Err(Stop::Pointer(rule, why))
            }
            None => read_ifd(source, header, &budget, ifds.len(), next, &mut problems),
        };
        let here = ifd_location(ifds.len(), next);
        // `None` for a fault of the offset; for a fault of the IFD, whether
        // its words open by naming it.
        let (rule, message, opens_with_ifd) = match outcome {
            Ok(ifd) => {
                let entries = ifd.entries().len() as u64;
                next_field = (next + shape.count + entries * shape.entry, shape.next as u8);
                next = ifd.next_offset;
                ifds.push(ifd);
                continue;
            }
            Err(Stop::Fatal(err)) => return Err(err.at(here)),
            Err(Stop::Pointer(rule, message)) => (rule, message, None),
            Err(Stop::Malformed(rule, message, opens)) => (rule, message, Some(opens)),
        };
        let pointer = opens_with_ifd.is_none();
        // A fault that would end the chain at a later IFD refuses the first,
        // under the same rule (#2376, #2391).
        let Some(last) = ifds.last() else {
            let location = if pointer {
                first_ifd_field_location(header.variant)
            } else {
                here
            };
            return Err(parse_error(message).at(location).citing(rule));
        };
        let index = ifds.len();
        let ended = if pointer {
            let message = format!(
                "IFD {}'s next IFD offset, {next}, leads to no IFD this reader can read, so \
                 the chain ends here: {message}",
                last.index
            );
            Problem {
                ifd: last.index,
                offset: last.offset,
                tag: None,
                action: Action::ChainEnded,
                rule,
                field: Some(next_field),
                values: None,
                unreadable: false,
                names_ifd: true,
                message,
            }
        } else {
            // Name the IFD once, whether or not its fault's words do.
            let message = if opens_with_ifd == Some(true) {
                format!("{message}, so the chain ends before it")
            } else {
                format!("IFD {index} can't be read, so the chain ends before it: {message}")
            };
            Problem {
                ifd: index,
                offset: next,
                tag: None,
                action: Action::ChainEnded,
                rule,
                field: None,
                values: None,
                unreadable: true,
                names_ifd: true,
                message,
            }
        };
        if !looped {
            chain_end = Some(ChainEnd {
                ifd: index,
                reason: format!(
                    "{ended}. IFD {index} and any IFDs after it are not read, so how many \
                     there are is not known."
                ),
                limit: std::ptr::eq(rule, &problem::IFD_LIMIT)
                    || std::ptr::eq(rule, &problem::ENTRY_LIMIT),
            });
        }
        problems.offer(rule, Action::ChainEnded, || ended);
        break;
    }
    Ok((ifds, problems, chain_end))
}

/// Where a chain ended at an IFD the reader did not read, and so what the end
/// cost: that IFD and every one after it, how many the file never says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChainEnd {
    /// The IFD not read, by the index it would have had.
    pub(crate) ifd: usize,
    /// Why, in words: the problem that ended the chain, then what is not
    /// listed.
    pub(crate) reason: String,
    /// Whether it ended at a limit of this reader's ([`MAX_IFDS`],
    /// [`MAX_ENTRIES`]) rather than at a fault of the file's.
    pub(crate) limit: bool,
}

/// Why an IFD was not read.
enum Stop {
    /// The offset leads to no IFD this reader follows, breaking this rule.
    /// Refused for the first IFD; for a later one, the chain ends before it.
    Pointer(&'static Rule, String),
    /// The IFD the offset leads to is wrong, breaking this rule. Refused or
    /// ending the chain, as [`Stop::Pointer`]. The flag says whether the
    /// words open by naming the IFD, as `subject` names it.
    Malformed(&'static Rule, String, bool),
    /// Refused wherever it happens: the source failed, or a limit on work or
    /// memory was reached.
    Fatal(FieldglassError),
}

impl From<FieldglassError> for Stop {
    fn from(err: FieldglassError) -> Self {
        Self::Fatal(err)
    }
}

/// The sizes of the parts of an IFD for one variant.
struct Shape {
    /// Bytes in the header.
    header: u64,
    /// Bytes in the entry count.
    count: u64,
    /// Bytes in one entry.
    entry: u64,
    /// Bytes in an entry's value field, and so the most stored inline.
    inline: u64,
    /// Bytes in the next-IFD offset.
    next: u64,
}

impl Shape {
    fn of(variant: TiffVariant) -> Self {
        match variant {
            TiffVariant::Classic => Self {
                header: 8,
                count: 2,
                entry: 12,
                inline: 4,
                next: 4,
            },
            TiffVariant::BigTiff => Self {
                header: 16,
                count: 8,
                entry: 20,
                inline: 8,
                next: 8,
            },
        }
    }
}

/// The most strips or tiles one IFD may address, counting every plane.
///
/// GDAL's own limit is 2^31 - 1 blocks, which it can afford because libtiff
/// loads block addresses lazily; libtiff loads an address array of more than
/// 100 MiB (13,107,200 entries) eagerly only when the file is larger still.
/// This crate keeps every offset and byte count in memory, 16 bytes a block,
/// so 2^24 blocks hold it to 256 MiB however large a remote file says it is.
/// An IFD with more is refused, wherever it is in the chain.
pub(crate) const MAX_BLOCKS: u64 = 1 << 24;

/// The tags that hold an address array.
const ARRAY_TAGS: [u16; 4] = [
    tag::STRIP_OFFSETS,
    tag::STRIP_BYTE_COUNTS,
    tag::TILE_OFFSETS,
    tag::TILE_BYTE_COUNTS,
];

fn read_ifd<S: ByteSource + ?Sized>(
    source: &S,
    header: &Header,
    budget: &Budget,
    index: usize,
    at: u64,
    kept: &mut Kept,
) -> Result<Ifd, Stop> {
    let size = source.size();
    let e = Endian(header.order);
    let shape = Shape::of(header.variant);

    // What a refusal calls this IFD.
    let subject = || match index {
        0 => "the first IFD".to_owned(),
        _ => format!("IFD {index}"),
    };
    let nowhere = |why: String| Stop::Pointer(&problem::IFD_CHAIN, why);

    if at < shape.header {
        return Err(nowhere(format!(
            "{} starts inside the {}-byte header",
            subject(),
            shape.header
        )));
    }
    let count_range = inside(at, shape.count, size).ok_or_else(|| {
        let subject = subject();
        nowhere(if at < size {
            format!(
                "{subject}'s entry count, at byte {at}, runs past the end of the {size}-byte file"
            )
        } else {
            format!("{subject} starts past the end of the {size}-byte file")
        })
    })?;
    budget.spend(count_range.len, size)?;
    let count_bytes = fetch(source, count_range)?;
    let count = match header.variant {
        TiffVariant::Classic => u64::from(e.u16(&count_bytes)),
        TiffVariant::BigTiff => e.u64(&count_bytes),
    };
    // TIFF 6.0 Section 2: an IFD has at least one entry.
    if count == 0 {
        return Err(nowhere(format!("{} has no entries", subject())));
    }
    // Before the reader's own limit: a count whose entries the file can't hold
    // is the file's fault, whatever the limit.
    let body = count
        .checked_mul(shape.entry)
        .and_then(|n| n.checked_add(shape.next))
        .and_then(|len| inside(count_range.start + shape.count, len, size));
    let Some(body_range) = body else {
        return Err(nowhere(format!(
            "{}'s {count} {} and the next-IFD offset run past the end of the {size}-byte file",
            subject(),
            if count == 1 { "entry" } else { "entries" }
        )));
    };
    if count > MAX_ENTRIES {
        return Err(Stop::Malformed(
            &problem::ENTRY_LIMIT,
            format!(
                "{} has {count} entries, more than the {MAX_ENTRIES} this reader reads in one IFD",
                subject()
            ),
            true,
        ));
    }
    budget.spend(body_range.len, size)?;
    let body = fetch(source, body_range)?;

    let entries: Vec<Entry> = body[..(count * shape.entry) as usize]
        .chunks_exact(shape.entry as usize)
        .map(|raw| read_entry(raw, e, &shape, size))
        .collect();
    let next_at = (count * shape.entry) as usize;
    let next_offset = match header.variant {
        TiffVariant::Classic => u64::from(e.u32(&body[next_at..])),
        TiffVariant::BigTiff => e.u64(&body[next_at..]),
    };

    // Before anything is read into memory from them.
    for t in ARRAY_TAGS {
        if let Some(entry) = first(&entries, t)
            && entry.count > MAX_BLOCKS
        {
            return Err(Stop::Fatal(FieldglassError::UnsupportedSection(format!(
                "TIFF: tag {t} holds {} block addresses, more than the {MAX_BLOCKS} this \
                 reader keeps in memory",
                entry.count
            ))));
        }
    }

    // One batch for every out-of-line value this crate reads.
    let wanted: Vec<ByteRange> = READ_TAGS
        .iter()
        .filter_map(|&t| first(&entries, t))
        .filter_map(|entry| match entry.location {
            ValueLocation::At(range) => Some(range),
            _ => None,
        })
        .collect();
    if !wanted.is_empty() {
        budget.spend(
            wanted.iter().fold(0u64, |n, r| n.saturating_add(r.len)),
            size,
        )?;
        source.prefetch(&wanted)?;
    }
    let values = Values {
        source,
        entries: &entries,
        e,
        size,
    };
    let layout = Layout {
        index,
        offset: at,
        next_offset,
        size,
        shape: &shape,
    };
    let (ifd, found) = build_ifd(&values, &layout).map_err(|err| match err {
        Fault::Bad(rule, message) => Stop::Malformed(rule, message, false),
        Fault::Source(err) => Stop::Fatal(err),
    })?;
    let entries_at = count_range.start + shape.count;
    let place = |i: usize| (entries_at + i as u64 * shape.entry, shape.entry as u8);
    // Every entry whose values run past the end: the ones the image needs
    // refused the file above, so what is left is ignored, and said so once.
    // Offered one at a time, so an entry past the cap costs no message.
    for (i, entry) in entries.iter().enumerate() {
        if let ValueLocation::PastEnd(range) = entry.location {
            kept.offer(&problem::ENTRY_VALUE, Action::TagIgnored, || Problem {
                ifd: index,
                offset: at,
                tag: Some(entry.tag),
                action: Action::TagIgnored,
                rule: &problem::ENTRY_VALUE,
                field: Some(place(i)),
                values: None,
                unreadable: false,
                names_ifd: false,
                message: past_end(entry, range, size),
            });
        }
    }
    for (i, tag, n) in repeated_tags(&entries) {
        kept.offer(&problem::DUPLICATE_TAG, Action::TagIgnored, || Problem {
            ifd: index,
            offset: at,
            tag: Some(tag),
            action: Action::TagIgnored,
            rule: &problem::DUPLICATE_TAG,
            field: Some(place(i)),
            values: None,
            unreadable: false,
            names_ifd: false,
            message: format!(
                "tag {tag} has {n} entries; every one after the first is ignored, and \
                 the first read, as libtiff reads it"
            ),
        });
    }
    for f in found {
        // The entry it is about: the one the check named, or else the tag's
        // first, which is the one the typed fields read.
        let entry = f
            .entry
            .or_else(|| f.tag.and_then(|t| entries.iter().position(|e| e.tag == t)))
            .map(place);
        kept.offer(f.rule, f.action, || Problem {
            ifd: index,
            offset: at,
            tag: f.tag,
            action: f.action,
            rule: f.rule,
            field: entry,
            values: f.values,
            unreadable: false,
            names_ifd: false,
            message: f.message,
        });
    }
    Ok(ifd)
}

/// The tags whose values are read when the IFD is.
const READ_TAGS: &[u16] = &[
    tag::NEW_SUBFILE_TYPE,
    tag::IMAGE_WIDTH,
    tag::IMAGE_LENGTH,
    tag::BITS_PER_SAMPLE,
    tag::COMPRESSION,
    tag::PHOTOMETRIC_INTERPRETATION,
    tag::FILL_ORDER,
    tag::STRIP_OFFSETS,
    tag::SAMPLES_PER_PIXEL,
    tag::ROWS_PER_STRIP,
    tag::STRIP_BYTE_COUNTS,
    tag::PLANAR_CONFIGURATION,
    tag::PREDICTOR,
    tag::TILE_WIDTH,
    tag::TILE_LENGTH,
    tag::TILE_OFFSETS,
    tag::TILE_BYTE_COUNTS,
    tag::EXTRA_SAMPLES,
    tag::SAMPLE_FORMAT,
    tag::MODEL_PIXEL_SCALE,
    tag::MODEL_TIEPOINT,
    tag::MODEL_TRANSFORMATION,
    tag::GEO_KEY_DIRECTORY,
    tag::GEO_DOUBLE_PARAMS,
    tag::GEO_ASCII_PARAMS,
    tag::GDAL_METADATA,
    tag::GDAL_NODATA,
];

fn first(entries: &[Entry], tag: u16) -> Option<&Entry> {
    entries.iter().find(|e| e.tag == tag)
}

/// One entry as the file wrote it. Never fails: a value that runs past the
/// end of the file is kept as [`ValueLocation::PastEnd`] and judged by whoever
/// reads it.
fn read_entry(raw: &[u8], e: Endian, shape: &Shape, size: u64) -> Entry {
    let tag = e.u16(&raw[0..2]);
    let field_type = FieldType::from_code(e.u16(&raw[2..4]));
    let (count, value) = match shape.count {
        2 => (u64::from(e.u32(&raw[4..8])), &raw[8..12]),
        _ => (e.u64(&raw[4..12]), &raw[12..20]),
    };
    let location = match field_type.size() {
        None => ValueLocation::Unsized,
        Some(width) => {
            let len = width.saturating_mul(count);
            if len <= shape.inline {
                ValueLocation::Inline(value[..len as usize].to_vec())
            } else {
                let offset = match shape.inline {
                    4 => u64::from(e.u32(value)),
                    _ => e.u64(value),
                };
                match inside(offset, len, size) {
                    Some(range) => ValueLocation::At(range),
                    None => ValueLocation::PastEnd(ByteRange::new(offset, len)),
                }
            }
        }
    };
    Entry {
        tag,
        field_type,
        count,
        location,
    }
}

/// Why building an IFD stopped: the file is wrong, or the source failed.
enum Fault {
    /// The file breaks this rule.
    Bad(&'static Rule, String),
    Source(FieldglassError),
}

impl From<FieldglassError> for Fault {
    fn from(err: FieldglassError) -> Self {
        Self::Source(err)
    }
}

fn bad<T>(rule: &'static Rule, message: String) -> Result<T, Fault> {
    Err(Fault::Bad(rule, message))
}

/// Reads the values of one IFD's entries.
struct Values<'a, S: ?Sized> {
    source: &'a S,
    entries: &'a [Entry],
    e: Endian,
    size: u64,
}

impl<S: ByteSource + ?Sized> Values<'_, S> {
    fn entry(&self, tag: u16) -> Option<&Entry> {
        first(self.entries, tag)
    }

    fn bytes(&self, entry: &Entry) -> Result<Cow<'_, [u8]>, Fault> {
        Ok(match &entry.location {
            ValueLocation::Inline(bytes) => Cow::Owned(bytes.clone()),
            ValueLocation::At(range) => read_exact(self.source, *range)?,
            ValueLocation::PastEnd(range) => {
                return bad(&problem::ENTRY_VALUE, past_end(entry, *range, self.size));
            }
            ValueLocation::Unsized => {
                return bad(
                    &problem::ENTRY_VALUE,
                    format!(
                        "tag {} has the unknown type {}",
                        entry.tag,
                        entry.field_type.code()
                    ),
                );
            }
        })
    }

    /// Every value of an unsigned-integer tag.
    fn unsigned(&self, tag: u16) -> Result<Option<Vec<u64>>, Fault> {
        let Some(entry) = self.entry(tag) else {
            return Ok(None);
        };
        let e = self.e;
        let width = match entry.field_type {
            FieldType::Byte => 1,
            FieldType::Short => 2,
            FieldType::Long | FieldType::Ifd => 4,
            FieldType::Long8 | FieldType::Ifd8 => 8,
            other => {
                return bad(
                    &problem::ENTRY_VALUE,
                    format!(
                        "tag {tag} has type {}, where an unsigned integer is required",
                        other.code()
                    ),
                );
            }
        };
        let bytes = self.bytes(entry)?;
        Ok(Some(
            bytes
                .chunks_exact(width)
                .map(|b| match width {
                    1 => u64::from(b[0]),
                    2 => u64::from(e.u16(b)),
                    4 => u64::from(e.u32(b)),
                    _ => e.u64(b),
                })
                .collect(),
        ))
    }

    /// The single value of an unsigned-integer tag; a count other than one
    /// is refused, since which value was meant is not knowable.
    fn one(&self, tag: u16) -> Result<Option<u64>, Fault> {
        match self.unsigned(tag)? {
            None => Ok(None),
            Some(values) if values.len() == 1 => Ok(Some(values[0])),
            Some(values) => bad(
                &problem::REQUIRED_FIELDS,
                format!(
                    "tag {tag} holds {} values where one is required",
                    values.len()
                ),
            ),
        }
    }

    /// A single value that must fit 16 bits.
    fn short(&self, tag: u16, default: u16) -> Result<u16, Fault> {
        match self.one(tag)? {
            None => Ok(default),
            Some(v) => u16::try_from(v).or_else(|_| {
                bad(
                    &problem::REQUIRED_FIELDS,
                    format!("tag {tag} is {v}, which does not fit 16 bits"),
                )
            }),
        }
    }

    /// Every value of a tag that must fit 16 bits each.
    fn shorts(&self, tag: u16) -> Result<Option<Vec<u16>>, Fault> {
        let Some(values) = self.unsigned(tag)? else {
            return Ok(None);
        };
        values
            .into_iter()
            .map(|v| {
                u16::try_from(v).or_else(|_| {
                    bad(
                        &problem::REQUIRED_FIELDS,
                        format!("tag {tag} holds {v}, which does not fit 16 bits"),
                    )
                })
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Some)
    }

    /// Every value of a numeric tag, as `f64`.
    fn numbers(&self, tag: u16) -> Result<Option<Vec<f64>>, Fault> {
        let Some(entry) = self.entry(tag) else {
            return Ok(None);
        };
        let e = self.e;
        let ft = entry.field_type;
        let width = match ft.size() {
            Some(w) if !matches!(ft, FieldType::Ascii | FieldType::Undefined) => w as usize,
            _ => {
                return bad(
                    &problem::ENTRY_VALUE,
                    format!(
                        "tag {tag} has type {}, where numbers are required",
                        ft.code()
                    ),
                );
            }
        };
        let bytes = self.bytes(entry)?;
        Ok(Some(
            bytes
                .chunks_exact(width)
                .map(|b| match ft {
                    FieldType::Byte => f64::from(b[0]),
                    FieldType::SByte => f64::from(b[0] as i8),
                    FieldType::Short => f64::from(e.u16(b)),
                    FieldType::SShort => f64::from(e.u16(b) as i16),
                    FieldType::Long | FieldType::Ifd => f64::from(e.u32(b)),
                    FieldType::SLong => f64::from(e.u32(b) as i32),
                    FieldType::Float => f64::from(f32::from_bits(e.u32(b))),
                    FieldType::Double => f64::from_bits(e.u64(b)),
                    FieldType::Rational => f64::from(e.u32(b)) / f64::from(e.u32(&b[4..])),
                    FieldType::SRational => {
                        f64::from(e.u32(b) as i32) / f64::from(e.u32(&b[4..]) as i32)
                    }
                    FieldType::SLong8 => e.u64(b) as i64 as f64,
                    // Long8, Ifd8.
                    _ => e.u64(b) as f64,
                })
                .collect(),
        ))
    }

    /// A text tag up to its first NUL. Bytes that are not UTF-8 become U+FFFD,
    /// so they show in the text rather than vanishing from it.
    fn text(&self, tag: u16) -> Result<Option<String>, Fault> {
        Ok(self
            .text_bytes(tag)?
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned()))
    }

    /// A text tag up to its first NUL, as its bytes: for text that others
    /// index by byte offset, as the GeoKeys index `GeoAsciiParamsTag`.
    fn text_bytes(&self, tag: u16) -> Result<Option<Vec<u8>>, Fault> {
        let Some(entry) = self.entry(tag) else {
            return Ok(None);
        };
        if !matches!(
            entry.field_type,
            FieldType::Ascii | FieldType::Byte | FieldType::Undefined
        ) {
            return bad(
                &problem::ENTRY_VALUE,
                format!(
                    "tag {tag} has type {}, where text is required",
                    entry.field_type.code()
                ),
            );
        }
        let bytes = self.bytes(entry)?;
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        Ok(Some(bytes[..end].to_vec()))
    }

    /// Read a tag the image can be read without. A value that can't be read
    /// becomes `None` and a [`Problem`] instead of a refusal, as GDAL ignores
    /// it. A value past the end of the file is already listed with every
    /// such entry, so it is not listed twice.
    fn optional<T>(
        &self,
        tag: u16,
        read: Result<Option<T>, Fault>,
        found: &mut Vec<Found>,
    ) -> Result<Option<T>, Fault> {
        match read {
            Ok(value) => Ok(value),
            Err(Fault::Bad(..))
                if matches!(
                    self.entry(tag).map(|e| &e.location),
                    Some(ValueLocation::PastEnd(_))
                ) =>
            {
                Ok(None)
            }
            Err(Fault::Bad(rule, message)) => {
                found.push(Found::new(tag, Action::TagIgnored, rule, message));
                Ok(None)
            }
            Err(source) => Err(source),
        }
    }
}

/// What a value past the end of the file is, in words.
fn past_end(entry: &Entry, range: ByteRange, size: u64) -> String {
    let tag = entry.tag;
    match entry
        .field_type
        .size()
        .and_then(|w| w.checked_mul(entry.count))
    {
        None => format!(
            "tag {tag} claims {} values, more bytes than a file can hold",
            entry.count
        ),
        Some(len) => format!(
            "tag {tag}'s {len} bytes of values at offset {} run past the end of the \
             {size}-byte file",
            range.start
        ),
    }
}

/// A problem found while building an IFD, before its index and place are
/// attached.
struct Found {
    tag: Option<u16>,
    /// The entry it is about, by index, when that is not the tag's first.
    entry: Option<usize>,
    action: Action,
    rule: &'static Rule,
    values: Option<Box<FoundUsed>>,
    message: String,
}

impl Found {
    fn new(tag: u16, action: Action, rule: &'static Rule, message: String) -> Self {
        Self {
            tag: Some(tag),
            entry: None,
            action,
            rule,
            values: None,
            message,
        }
    }

    /// About the entry at `index`, not the tag's first.
    fn at_entry(mut self, index: usize) -> Self {
        self.entry = Some(index);
        self
    }

    /// With the value the file has and the one read in its place.
    fn values(mut self, found: impl ToString, used: impl ToString) -> Self {
        self.values = Some(Box::new(FoundUsed {
            found: Some(found.to_string()),
            used: Some(used.to_string()),
        }));
        self
    }
}

/// The finding for a `GDAL_METADATA` item whose `sample` is not read as
/// the band it states, or names no band of the image's `bands`.
fn sample_placed(placed: &gdal_metadata::Placed, bands: u16, action: Action) -> Found {
    use gdal_metadata::Placement;
    let (tag, what, text) = (tag::GDAL_METADATA, placed.what, &placed.text);
    let start = format!("tag {tag} gives {what} to sample {}", quoted_start(text));
    let misread = "which GDAL does not read whole as a number";
    let has = match bands {
        1 => "the image has 1 sample".to_owned(),
        n => format!("the image has {n} samples"),
    };
    let (message, used) = match placed.placement {
        Placement::Band(band) => (
            format!("{start}, {misread}; sample {band} is given it, as GDAL reads it"),
            Some(band.to_string()),
        ),
        Placement::Dataset => (
            format!(
                "{start}, {misread}; GDAL reads it as -1, the dataset, so no sample is \
                 given it"
            ),
            None,
        ),
        Placement::NoBand { read, stated } => (
            if stated {
                format!("{start}, and {has}; no sample is given it, as GDAL gives none")
            } else {
                format!(
                    "{start}, {misread}; GDAL reads it as {read}, and {has}, so no \
                     sample is given it"
                )
            },
            None,
        ),
        Placement::PastInt { wrapped } => (
            match u16::try_from(wrapped) {
                Ok(band) if band < bands => format!(
                    "{start}, which is past a C int; no sample is given it, where GDAL wraps \
                     it to {wrapped}"
                ),
                _ => format!(
                    "{start}, which is past a C int; no sample is given it, as GDAL gives \
                     none, wrapping it to {wrapped}{}",
                    if wrapped == -1 { ", the dataset" } else { "" }
                ),
            },
            None,
        ),
    };
    let mut found = Found::new(tag, action, &problem::GDAL_METADATA, message);
    found.values = Some(Box::new(FoundUsed {
        found: Some(bare_start(text)),
        used,
    }));
    found
}

/// Where an IFD is and what holds it.
struct Layout<'a> {
    index: usize,
    offset: u64,
    next_offset: u64,
    size: u64,
    shape: &'a Shape,
}

/// A no-data text as a finding's `found` gives it: without the space around
/// it that GDAL skips on a band of `sample`, and named when that is all it
/// is. Other space stays, since it is why such a text is read as it is.
fn found_text(text: &str, sample: SampleType) -> String {
    match text.trim_matches(nodata_space(sample)) {
        "" => "blank text".to_owned(),
        trimmed => bare_start(trimmed),
    }
}

/// How many characters of a tag's text a finding quotes. A file may give
/// megabytes, and as many IFDs as it likes may share them.
const QUOTED_CHARS: usize = 64;

/// The start of `text`, and whether that is less than all of it.
fn text_start(text: &str) -> (&str, bool) {
    match text.char_indices().nth(QUOTED_CHARS) {
        Some((end, _)) => (&text[..end], true),
        None => (text, false),
    }
}

/// A tag's text as a message quotes it, cut short with its length when long.
fn quoted_start(text: &str) -> String {
    match text_start(text) {
        (start, false) => format!("{start:?}"),
        (start, true) => format!("{start:?}... ({} bytes)", text.len()),
    }
}

/// A tag's text as a finding's `found` gives it, cut short as
/// [`quoted_start`] cuts it.
fn bare_start(text: &str) -> String {
    match text_start(text) {
        (start, false) => fieldglass_core::bare_text(start),
        (start, true) => format!(
            "{}... ({} bytes)",
            fieldglass_core::bare_text(start),
            text.len()
        ),
    }
}

/// The clause a no-data finding about something else ends with when the
/// text's comma looks to group thousands.
fn comma_note(text: &str, sample: SampleType) -> &'static str {
    if groups_thousands(text, sample) {
        "; its comma is read as a decimal mark, not between thousands"
    } else {
        ""
    }
}

fn build_ifd<S: ByteSource + ?Sized>(
    v: &Values<'_, S>,
    at: &Layout<'_>,
) -> Result<(Ifd, Vec<Found>), Fault> {
    let size = at.size;
    let mut found: Vec<Found> = Vec::new();
    let new_subfile_type = match v.one(tag::NEW_SUBFILE_TYPE)? {
        None => 0,
        Some(n) => u32::try_from(n).or_else(|_| {
            bad(
                &problem::REQUIRED_FIELDS,
                format!("NewSubfileType {n} does not fit 32 bits"),
            )
        })?,
    };
    let width = v
        .one(tag::IMAGE_WIDTH)?
        .ok_or_else(|| Fault::Bad(&problem::REQUIRED_FIELDS, "no ImageWidth (256)".to_owned()))?;
    let height = v
        .one(tag::IMAGE_LENGTH)?
        .ok_or_else(|| Fault::Bad(&problem::REQUIRED_FIELDS, "no ImageLength (257)".to_owned()))?;
    if width == 0 || height == 0 {
        return bad(
            &problem::REQUIRED_FIELDS,
            format!("the image is {width} x {height} pixels"),
        );
    }
    let samples_per_pixel = v.short(tag::SAMPLES_PER_PIXEL, 1)?;
    if samples_per_pixel == 0 {
        return bad(&problem::REQUIRED_FIELDS, "SamplesPerPixel is 0".to_owned());
    }
    let planar_configuration = v.short(tag::PLANAR_CONFIGURATION, 1)?;
    if !matches!(planar_configuration, 1 | 2) {
        return bad(
            &problem::REQUIRED_FIELDS,
            format!("PlanarConfiguration is {planar_configuration}; TIFF defines only 1 and 2"),
        );
    }
    let planes = if planar_configuration == 2 {
        u64::from(samples_per_pixel)
    } else {
        1
    };
    let bits_per_sample = v.shorts(tag::BITS_PER_SAMPLE)?.unwrap_or_else(|| vec![1]);
    let compression = v.short(tag::COMPRESSION, 1)?;
    let photometric = match v.one(tag::PHOTOMETRIC_INTERPRETATION)? {
        None => None,
        Some(p) => Some(u16::try_from(p).or_else(|_| {
            bad(
                &problem::REQUIRED_FIELDS,
                format!("PhotometricInterpretation {p} does not fit 16 bits"),
            )
        })?),
    };

    let tiled = v.entry(tag::TILE_WIDTH).is_some() || v.entry(tag::TILE_LENGTH).is_some();
    let (layout, across, down, offsets_tag, counts_tag) = if tiled {
        let tile_width = v.one(tag::TILE_WIDTH)?.ok_or_else(|| {
            Fault::Bad(
                &problem::REQUIRED_FIELDS,
                "TileLength without TileWidth".to_owned(),
            )
        })?;
        let tile_length = v.one(tag::TILE_LENGTH)?.ok_or_else(|| {
            Fault::Bad(
                &problem::REQUIRED_FIELDS,
                "TileWidth without TileLength".to_owned(),
            )
        })?;
        if tile_width == 0 || tile_length == 0 {
            return bad(
                &problem::REQUIRED_FIELDS,
                format!("tiles are {tile_width} x {tile_length} pixels"),
            );
        }
        (
            BlockLayout::Tiles {
                width: tile_width,
                length: tile_length,
            },
            width.div_ceil(tile_width),
            height.div_ceil(tile_length),
            tag::TILE_OFFSETS,
            tag::TILE_BYTE_COUNTS,
        )
    } else {
        // Absent means the whole image is one strip (TIFF 6.0 gives the
        // default as 2^32 - 1 rows).
        let rows = v.one(tag::ROWS_PER_STRIP)?.unwrap_or(height);
        if rows == 0 {
            return bad(&problem::REQUIRED_FIELDS, "RowsPerStrip is 0".to_owned());
        }
        let rows_per_strip = rows.min(height);
        (
            BlockLayout::Strips { rows_per_strip },
            1,
            height.div_ceil(rows_per_strip),
            tag::STRIP_OFFSETS,
            tag::STRIP_BYTE_COUNTS,
        )
    };
    let kind = if tiled { "tile" } else { "strip" };
    // Checked: a width of 2^32 - 1 in one-pixel tiles is a product a hostile
    // file can ask for. The comparisons below then bound it by the arrays the
    // file actually holds, so nothing is ever allocated from it.
    let blocks_needed = across
        .checked_mul(down)
        .and_then(|n| n.checked_mul(planes))
        .ok_or_else(|| {
            Fault::Bad(
                &problem::REQUIRED_FIELDS,
                format!("{across} x {down} {kind}s in {planes} planes overflow a 64-bit count"),
            )
        })?;
    let offsets = v.unsigned(offsets_tag)?.ok_or_else(|| {
        Fault::Bad(
            &problem::REQUIRED_FIELDS,
            format!("no {kind} offsets (tag {offsets_tag})"),
        )
    })?;
    if (offsets.len() as u64) < blocks_needed {
        return bad(
            &problem::REQUIRED_FIELDS,
            format!(
                "{} for the {} the image needs",
                counted(offsets.len(), &format!("{kind} offset")),
                counted(blocks_needed, kind)
            ),
        );
    }
    let shape = ImageShape {
        width,
        height,
        layout,
        planes,
        samples_per_pixel,
        // libtiff reads the first value; an empty array is 1 bit, as absent.
        bits: bits_per_sample.first().copied().unwrap_or(1),
        compression,
        photometric,
    };
    let stored_counts = v.unsigned(counts_tag)?;
    let computed = match &stored_counts {
        // libtiff second-guesses a stored count only for one strip, not
        // tiled, and never for old-style JPEG. It skips its check of more
        // than two strips ("Wrong StripByteCounts") when it loads block
        // addresses lazily, as it does in GDAL, so that one is not made here.
        Some(counts) if !tiled && blocks_needed == 1 && compression != 6 => {
            let stored = (offsets[0], counts.first().copied().unwrap_or(0));
            match bogus_byte_count(&shape, stored.0, stored.1, size) {
                None => None,
                Some(why) => {
                    let computed =
                        computed_byte_counts(v, at, &shape, &offsets, 1).map_err(|e| {
                            Fault::Bad(
                                &problem::BYTE_COUNTS,
                                format!(
                                    "the strip byte count (tag {counts_tag}) looks wrong: {why}; {e}"
                                ),
                            )
                        })?;
                    found.push(
                        Found::new(
                            counts_tag,
                            Action::ByteCountsComputed,
                            &problem::BYTE_COUNTS,
                            format!(
                                "the strip byte count looks wrong: {why}; computed as libtiff \
                                 does: {}",
                                computed[0]
                            ),
                        )
                        .values(stored.1, computed[0]),
                    );
                    Some(computed)
                }
            }
        }
        Some(_) => None,
        None => {
            let counts =
                computed_byte_counts(v, at, &shape, &offsets, blocks_needed).map_err(|why| {
                    Fault::Bad(
                        &problem::BYTE_COUNTS,
                        format!("no {kind} byte counts (tag {counts_tag}); {why}"),
                    )
                })?;
            found.push(Found::new(
                counts_tag,
                Action::ByteCountsComputed,
                &problem::BYTE_COUNTS,
                format!(
                    "no {kind} byte counts (tag {counts_tag}); computed as libtiff does: {}",
                    counts
                        .iter()
                        .map(u64::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ));
            Some(counts)
        }
    };
    let byte_counts = stored_counts.unwrap_or_default();
    let in_use = computed.as_ref().unwrap_or(&byte_counts);
    if (in_use.len() as u64) < blocks_needed {
        return bad(
            &problem::BYTE_COUNTS,
            format!(
                "{} for the {} the image needs",
                counted(in_use.len(), &format!("{kind} byte count")),
                counted(blocks_needed, kind)
            ),
        );
    }
    // `blocks_needed <= offsets.len()`, so it fits `usize`.
    for i in 0..blocks_needed as usize {
        let (start, len) = (offsets[i], in_use[i]);
        if start != 0 && len != 0 && inside(start, len, size).is_none() {
            return bad(
                &problem::REQUIRED_FIELDS,
                format!(
                    "{kind} {i} is {counted_a} at offset {start}, past the end of the {size}-byte file",
                    counted_a = counted(len, "byte")
                ),
            );
        }
    }

    let mut geo = GeoTags {
        model_pixel_scale: v.optional(
            tag::MODEL_PIXEL_SCALE,
            v.numbers(tag::MODEL_PIXEL_SCALE),
            &mut found,
        )?,
        model_tiepoint: v.optional(
            tag::MODEL_TIEPOINT,
            v.numbers(tag::MODEL_TIEPOINT),
            &mut found,
        )?,
        model_transformation: v.optional(
            tag::MODEL_TRANSFORMATION,
            v.numbers(tag::MODEL_TRANSFORMATION),
            &mut found,
        )?,
        key_directory: v.optional(
            tag::GEO_KEY_DIRECTORY,
            v.shorts(tag::GEO_KEY_DIRECTORY),
            &mut found,
        )?,
        double_params: v.optional(
            tag::GEO_DOUBLE_PARAMS,
            v.numbers(tag::GEO_DOUBLE_PARAMS),
            &mut found,
        )?,
        ascii_params: None,
        ascii_params_bytes: v.optional(
            tag::GEO_ASCII_PARAMS,
            v.text_bytes(tag::GEO_ASCII_PARAMS),
            &mut found,
        )?,
    };
    geo.ascii_params = geo
        .ascii_params_bytes
        .as_deref()
        .map(|bytes| String::from_utf8_lossy(bytes).into_owned());
    let gdal_nodata = v.optional(tag::GDAL_NODATA, v.text(tag::GDAL_NODATA), &mut found)?;
    let color_map = usable(
        v,
        tag::COLOR_MAP,
        &problem::COLOR_MAP,
        color_map_fault(shape.bits),
        &mut found,
    );
    let jpeg_tables = usable(
        v,
        tag::JPEG_TABLES,
        &problem::ENTRY_VALUE,
        jpeg_tables_fault,
        &mut found,
    );
    let gdal_metadata = v.optional(tag::GDAL_METADATA, v.text(tag::GDAL_METADATA), &mut found)?;
    let predictor = predictor(v.short(tag::PREDICTOR, 1)?, compression, &mut found);
    // libtiff sets no value but 1 or 2 and reads on with 1, as here.
    let fill_order = match v.optional(tag::FILL_ORDER, v.one(tag::FILL_ORDER), &mut found)? {
        None | Some(1) => 1,
        Some(2) => 2,
        Some(other) => {
            found.push(
                Found::new(
                    tag::FILL_ORDER,
                    Action::TagIgnored,
                    &problem::FILL_ORDER,
                    format!(
                        "fill order {other} is none TIFF defines (1 or 2); bits are read \
                         most significant first, as libtiff reads them"
                    ),
                )
                .values(other, 1),
            );
            1
        }
    };
    let band_metadata = match gdal_metadata.as_deref() {
        Some(text) => match gdal_metadata::read(text, samples_per_pixel, compression) {
            Ok(read) => {
                // The cap keeps `FINDINGS_PER_RULE` of a rule's problems in a
                // file, so one past that many in this IFD alone is sure to be
                // counted and dropped: it is pushed with no words, and the
                // message a crafted file of a million items would cost is
                // never built.
                let mut said = 0usize;
                let mut push = |found: &mut Vec<Found>, action, build: &dyn Fn() -> Found| {
                    said += 1;
                    found.push(if said <= fieldglass_core::FINDINGS_PER_RULE {
                        build()
                    } else {
                        Found::new(
                            tag::GDAL_METADATA,
                            action,
                            &problem::GDAL_METADATA,
                            String::new(),
                        )
                    });
                };
                for repair in read.repairs {
                    push(&mut found, Action::TagRepaired, &|| {
                        Found::new(
                            tag::GDAL_METADATA,
                            Action::TagRepaired,
                            &problem::GDAL_METADATA,
                            format!(
                                "tag {} is not well-formed XML: {repair}; it is read as GDAL \
                                 reads it",
                                tag::GDAL_METADATA
                            ),
                        )
                    });
                }
                for misread in read.misread {
                    let (role, used) = (misread.role, misread.used);
                    push(&mut found, Action::TagRepaired, &|| {
                        Found::new(
                            tag::GDAL_METADATA,
                            Action::TagRepaired,
                            &problem::GDAL_METADATA,
                            format!(
                                "tag {} gives sample {} the {role} {}, {}; {used} is used, \
                                 as GDAL reads it",
                                tag::GDAL_METADATA,
                                misread.band,
                                quoted_start(&misread.text),
                                misread.why,
                            ),
                        )
                        .values(bare_start(&misread.text), used)
                    });
                }
                for placed in read.placed {
                    let action = match placed.placement {
                        gdal_metadata::Placement::Band(_) => Action::TagRepaired,
                        _ => Action::TagIgnored,
                    };
                    push(&mut found, action, &|| {
                        sample_placed(&placed, samples_per_pixel, action)
                    });
                }
                read.bands
            }
            Err(why) => {
                found.push(Found::new(
                    tag::GDAL_METADATA,
                    Action::TagIgnored,
                    &problem::GDAL_METADATA,
                    format!(
                        "tag {} is not well-formed XML ({why}); no band's scale, offset, units \
                         or description is read from it, as GDAL reads none",
                        tag::GDAL_METADATA
                    ),
                ));
                std::collections::BTreeMap::new()
            }
        },
        None => std::collections::BTreeMap::new(),
    };

    let ifd = Ifd {
        index: at.index,
        offset: at.offset,
        next_offset: at.next_offset,
        byte_order: v.e.0,
        entries: v.entries.to_vec(),
        new_subfile_type,
        width,
        height,
        samples_per_pixel,
        bits_per_sample,
        sample_format: v.shorts(tag::SAMPLE_FORMAT)?.unwrap_or_else(|| vec![1]),
        compression,
        photometric,
        planar_configuration,
        predictor,
        fill_order,
        extra_samples: v.shorts(tag::EXTRA_SAMPLES)?.unwrap_or_default(),
        color_map,
        jpeg_tables,
        blocks: Blocks {
            layout,
            across,
            down,
            planes,
            offsets,
            byte_counts,
            computed,
        },
        geo,
        gdal_nodata,
        gdal_metadata,
        band_metadata,
    };

    // `BitsPerSample` and `SampleFormat` hold one value per sample, or one
    // for all. Any other count is repaired, and the repair
    // is said: values past the last sample are ignored, and a short list
    // whose values agree gives the rest its value. A short list whose values
    // differ names no value for the rest; decoding refuses it.
    let samples = usize::from(ifd.samples_per_pixel);
    for (tag, name, values) in [
        (tag::BITS_PER_SAMPLE, "BitsPerSample", &ifd.bits_per_sample),
        (tag::SAMPLE_FORMAT, "SampleFormat", &ifd.sample_format),
    ] {
        let given = values.len();
        let read = if given > samples {
            "the values past the last sample are ignored".to_owned()
        } else if given > 1 && given < samples && values.iter().all(|&v| v == values[0]) {
            // Fieldglass's own repair: TIFF 6.0 asks for one value per
            // sample, and libtiff refuses the IFD.
            format!("the rest read as {} (libtiff refuses this)", values[0])
        } else {
            continue;
        };
        found.push(Found::new(
            tag,
            Action::TagRepaired,
            &problem::REQUIRED_FIELDS,
            format!(
                "{name} has {} for {}; {read}",
                counted(given, "value"),
                counted(samples, "sample")
            ),
        ));
    }

    let nodata = ifd.nodata_both();

    // A no-data an integer band can't hold (`Ifd::nodata`, the one way it
    // is `None` with a text and a sample type) masks nothing, as in GDAL,
    // and that is said.
    if let (None, Some(text), Some(sample)) = (
        nodata,
        ifd.gdal_nodata().filter(|text| !text.is_empty()),
        ifd.sample_type(),
    ) {
        // What the comma of `1,000` was read as is why a small band refuses
        // `-9,999`, so it is said.
        let comma = comma_note(text, sample);
        let mut problem = Found::new(
            tag::GDAL_NODATA,
            Action::TagIgnored,
            &problem::GDAL_NODATA,
            format!(
                "tag {} gives the no-data value {}, which the band's type, {}, cannot \
                 hold; no cells are masked by it (a block the file never wrote reads as \
                 that value rounded and clamped to the type, NaN as 0, as GDAL reads it){comma}",
                tag::GDAL_NODATA,
                quoted_start(text),
                sample.words(),
            ),
        );
        problem.values = Some(Box::new(FoundUsed {
            found: Some(found_text(text, sample)),
            used: None,
        }));
        found.push(problem);
    }

    // An integer band's no-data with a fraction names no value the band
    // holds. GDAL fills with it rounded and masks it truncated, so both are
    // masked, and that repair is said.
    let said = found.len();
    if let Some((rounded, Some(truncated))) = nodata {
        let text = ifd.gdal_nodata().unwrap_or_default();
        let comma = ifd
            .sample_type()
            .map_or("", |sample| comma_note(text, sample));
        found.push(
            Found::new(
                tag::GDAL_NODATA,
                Action::TagRepaired,
                &problem::GDAL_NODATA,
                format!(
                    "tag {} gives the no-data value {}, which has a fraction an integer \
                     band cannot hold; both {} (rounded, what an unwritten block reads as) \
                     and {} (truncated, what GDAL's mask hides) are masked{comma}",
                    tag::GDAL_NODATA,
                    quoted_start(text),
                    rounded.to_f64(),
                    truncated.to_f64(),
                ),
            )
            .values(
                bare_start(text),
                format!("{} and {}", rounded.to_f64(), truncated.to_f64()),
            ),
        );
    }

    // A half-precision band's no-data that no half equals: the nearest half,
    // by IEEE 754 rounding, is masked, and the repair is said, since GDAL's
    // mask band hides nothing then (it compares in single precision against
    // the text). GDAL stores that half too, except between 65504 and 65520,
    // where it writes an infinity (see `Ifd::nodata`). Each IFD has its own
    // tag, and reads its own unwritten blocks with it, so the repair is said
    // for each, as every problem is, located by its IFD.
    if let Some((SampleValue::F16(half), _)) = nodata {
        let text = ifd.gdal_nodata().unwrap_or_default();
        let stated = cpl_atof_m(text);
        if !stated.is_nan() && f64::from(half) != stated {
            found.push(
                Found::new(
                    tag::GDAL_NODATA,
                    Action::TagRepaired,
                    &problem::GDAL_NODATA,
                    format!(
                        "tag {} gives the no-data value {}, which a half-precision \
                         band cannot hold; {half} (the nearest half, by IEEE 754 rounding) \
                         is masked{}",
                        tag::GDAL_NODATA,
                        quoted_start(text),
                        comma_note(text, SampleType::F16),
                    ),
                )
                .values(bare_start(text), half),
            );
        }
    }

    // Any other text GDAL reads as other than it states: the value it reads
    // is masked, as in GDAL, and that repair is said. One repair a tag, so
    // none when one of the two above names what is masked.
    if found.len() == said
        && let (Some((masked, _)), Some(text), Some(sample)) =
            (nodata, ifd.gdal_nodata(), ifd.sample_type())
        && let Some(why) = nodata_misread(text, sample, masked)
    {
        let used = match masked {
            SampleValue::U64(v) => v.to_string(),
            SampleValue::I64(v) => v.to_string(),
            other => other.to_f64().to_string(),
        };
        found.push(
            Found::new(
                tag::GDAL_NODATA,
                Action::TagRepaired,
                &problem::GDAL_NODATA,
                format!(
                    "tag {} gives the no-data value {}, {why}; {used} is masked, as \
                     GDAL reads it",
                    tag::GDAL_NODATA,
                    quoted_start(text),
                ),
            )
            .values(found_text(text, sample), used),
        );
    }

    // The entries past the end of the file come first; `read_ifd` lists
    // them, one at a time.
    let mut problems = entry_order(v.entries);
    if let Some(dir) = ifd.geo.key_directory() {
        problems.extend(geokey_order(v.entries, dir));
    }
    problems.append(&mut found);
    Ok((ifd, problems))
}

/// Each tag with more than one entry in an IFD (TIFF 6.0 p. 15), as the
/// index of its second entry, the tag and how many entries it has, in entry
/// order. The typed fields read only the first; libtiff warns and reads on,
/// as this crate does. Once per tag, not per entry, so a directory of 65,535
/// entries for one tag is one problem. Only numbers: `read_ifd` words the
/// problems it keeps, so a repeat past the cap costs no message.
fn repeated_tags(entries: &[Entry]) -> Vec<(usize, u16, usize)> {
    // Each repeated tag's second entry, and how many entries it has.
    let mut seen: std::collections::BTreeMap<u16, (Option<usize>, usize)> =
        std::collections::BTreeMap::new();
    for (i, entry) in entries.iter().enumerate() {
        let (second, n) = seen.entry(entry.tag).or_insert((None, 0));
        *n += 1;
        if *n == 2 {
            *second = Some(i);
        }
    }
    let mut repeated: Vec<(usize, u16, usize)> = seen
        .into_iter()
        .filter_map(|(tag, (second, n))| Some((second?, tag, n)))
        .collect();
    repeated.sort_unstable();
    repeated
}

/// What TIFF's sort order finds in an IFD's entries (TIFF 6.0 p. 15), once
/// for the IFD: the first entry whose tag is lower than the one before it.
/// libtiff warns and reads on, as this crate does.
fn entry_order(entries: &[Entry]) -> Vec<Found> {
    let mut out = Vec::new();
    let unsorted = entries
        .windows(2)
        .enumerate()
        .filter(|(_, pair)| pair[1].tag < pair[0].tag)
        .map(|(i, pair)| (i + 1, pair[0].tag, pair[1].tag));
    let mut unsorted = unsorted.peekable();
    if let Some(&(i, before, tag)) = unsorted.peek() {
        let more = unsorted.count() - 1;
        let also = match more {
            0 => String::new(),
            1 => " (1 more entry is out of order too)".to_owned(),
            n => format!(" ({n} more entries are out of order too)"),
        };
        out.push(
            Found::new(
                tag,
                Action::ReadAsWritten,
                &problem::TAG_ORDER,
                format!(
                    "the entries are not in ascending order by tag: entry {i}, tag {tag}, \
                     follows tag {before}{also}; they are read as written, as libtiff \
                     reads them"
                ),
            )
            .at_entry(i),
        );
    }
    out
}

/// What GeoTIFF's key order finds in a GeoKey directory (Requirement 1.6),
/// once for the IFD: the first key whose id is lower than the one before
/// it. libgeotiff reads keys in any order, as this crate does. A directory
/// too short for its header or its keys is judged where the keys are read.
fn geokey_order(entries: &[Entry], dir: &[u16]) -> Option<Found> {
    let count = usize::from(*dir.get(3)?);
    let keys = dir.get(4..)?.as_chunks::<4>().0;
    let keys = keys.get(..count).unwrap_or(keys);
    let (i, pair) = keys
        .windows(2)
        .enumerate()
        .find(|(_, pair)| pair[1][0] < pair[0][0])?;
    let (before, key) = (pair[0][0], pair[1][0]);
    let entry = entries
        .iter()
        .position(|e| e.tag == tag::GEO_KEY_DIRECTORY)?;
    Some(
        Found::new(
            tag::GEO_KEY_DIRECTORY,
            Action::ReadAsWritten,
            &problem::GEOKEY_ORDER,
            format!(
                "the GeoKeys are not in ascending order: key {} ({key}) follows key {before}; \
                 they are read as written, as libgeotiff reads them",
                i + 1
            ),
        )
        .at_entry(entry),
    )
}

/// Whether the first entry for `tag`, whose values are located but not read,
/// is one libtiff would read. A value past the end of the file is already
/// listed with every such entry; any other fault, an unknown type or what
/// `fault` finds, is listed here as [`Action::TagIgnored`]. Either way the
/// tag then reads as absent.
fn usable<S: ByteSource + ?Sized>(
    v: &Values<'_, S>,
    tag: u16,
    rule: &'static Rule,
    fault: impl Fn(&Entry) -> Option<String>,
    found: &mut Vec<Found>,
) -> bool {
    let Some(entry) = v.entry(tag) else {
        return false;
    };
    let (why, rule) = match &entry.location {
        ValueLocation::PastEnd(_) => return false,
        ValueLocation::Unsized => (
            Some(format!(
                "tag {tag} has the unknown type {}",
                entry.field_type.code()
            )),
            &problem::ENTRY_VALUE,
        ),
        ValueLocation::Inline(_) | ValueLocation::At(_) => (fault(entry), rule),
    };
    match why {
        None => true,
        Some(why) => {
            found.push(Found::new(tag, Action::TagIgnored, rule, why));
            false
        }
    }
}

/// What libtiff 4.7 finds wrong with a `ColorMap` (the `TIFFTAG_COLORMAP`
/// case of `TIFFReadDirectory`), for an image of `bits` bits per sample: a
/// type its `TIFFReadDirEntryShortArray` does not read, 24 or more bits, or a
/// count other than three times 2^bits.
fn color_map_fault(bits: u16) -> impl Fn(&Entry) -> Option<String> {
    move |entry| {
        let tag = entry.tag;
        if !matches!(
            entry.field_type,
            FieldType::Byte
                | FieldType::SByte
                | FieldType::Short
                | FieldType::SShort
                | FieldType::Long
                | FieldType::SLong
                | FieldType::Long8
                | FieldType::SLong8
        ) {
            return Some(format!(
                "tag {tag} has type {}, where integers are required",
                entry.field_type.code()
            ));
        }
        if bits >= 24 {
            return Some(format!(
                "tag {tag} is a color map for {bits}-bit samples, which libtiff ignores at \
                 24 bits or more"
            ));
        }
        let needed = 3u64 << bits;
        (entry.count != needed).then(|| {
            format!(
                "tag {tag} holds {}, where {bits}-bit samples need {needed}",
                counted(entry.count, "value")
            )
        })
    }
}

/// The predictor, or 1 where libtiff ignores the tag. libtiff wires the
/// predictor into its LZW (5), Deflate (8 and 32946), PixarLog (32909),
/// LZMA (34925) and ZSTD (50000) codecs, which call `TIFFPredictorInit`,
/// and into no other: not uncompressed or PackBits blocks, not JPEG, LERC
/// or WebP. GDAL writes `PREDICTOR` only with a codec that takes it. Under
/// any other compression the tag is ignored, and a value other than 1
/// listed.
fn predictor(stored: u16, compression: u16, found: &mut Vec<Found>) -> u16 {
    if matches!(compression, 5 | 8 | 32909 | 32946 | 34925 | 50000) {
        return stored;
    }
    if stored != 1 {
        let blocks = match compression {
            1 => "uncompressed".to_owned(),
            32773 => "PackBits".to_owned(),
            other => format!("compression {other}"),
        };
        found.push(
            Found::new(
                tag::PREDICTOR,
                Action::TagIgnored,
                &problem::PREDICTOR,
                format!(
                    "tag {} is predictor {stored} on {blocks} blocks, which no predictor \
                     applies to; ignored, as libtiff ignores it",
                    tag::PREDICTOR
                ),
            )
            .values(stored, 1),
        );
    }
    1
}

/// What is wrong with `JPEGTables`: a type other than `UNDEFINED` (TIFF
/// Technical Note 2) or `BYTE`, or no values, which libtiff's JPEG codec
/// refuses to set.
fn jpeg_tables_fault(entry: &Entry) -> Option<String> {
    let tag = entry.tag;
    if !matches!(entry.field_type, FieldType::Undefined | FieldType::Byte) {
        return Some(format!(
            "tag {tag} has type {}, where bytes are required",
            entry.field_type.code()
        ));
    }
    (entry.count == 0).then(|| format!("tag {tag} holds no values"))
}

/// Why libtiff 4.7 (in GDAL 3.12) ignores the stored byte count of an
/// image's one strip and computes it instead (`ByteCountLooksBad` in
/// `tif_dirread.c`), or `None` when it keeps it.
///
/// The strip must have an offset. A count of 0 looks wrong whatever the
/// compression. Uncompressed, so does a count that runs past the end of the
/// file, or one smaller than the image's rows. That last check is skipped
/// for uncompressed YCbCr, whose rows libtiff sizes with chroma subsampling.
fn bogus_byte_count(image: &ImageShape, offset: u64, count: u64, size: u64) -> Option<String> {
    if offset == 0 {
        return None;
    }
    if count == 0 {
        return Some("it is 0".to_owned());
    }
    if image.compression != 1 {
        return None;
    }
    if offset <= size && count > size - offset {
        return Some(format!(
            "{counted_a} at offset {offset} {verb_a} the end of the {size}-byte file",
            counted_a = counted(count, "byte"),
            verb_a = if count == 1 { "runs past" } else { "run past" }
        ));
    }
    if image.photometric == Some(6) && image.planes == 1 {
        return None;
    }
    let samples = if image.planes == 1 {
        u64::from(image.samples_per_pixel)
    } else {
        1
    };
    let need = image
        .width
        .checked_mul(u64::from(image.bits))
        .and_then(|bits| bits.checked_mul(samples))
        .map(|bits| bits.div_ceil(8))
        .and_then(|row| row.checked_mul(image.height));
    match need {
        None => Some("the image's rows overflow a 64-bit size".to_owned()),
        Some(need) if count < need => Some(format!(
            "{counted_a} {verb_a} than the {need} the image's rows take",
            counted_a = counted(count, "byte"),
            verb_a = if count == 1 { "is fewer" } else { "are fewer" }
        )),
        Some(_) => None,
    }
}

/// What computing missing byte counts needs to know about the image.
struct ImageShape {
    width: u64,
    height: u64,
    layout: BlockLayout,
    planes: u64,
    samples_per_pixel: u16,
    bits: u16,
    compression: u16,
    photometric: Option<u16>,
}

/// The byte counts libtiff 4.7 (in GDAL 3.12) computes for an IFD that has
/// none, or whose one strip's count it judges wrong (`EstimateStripByteCounts`
/// in `tif_dirread.c`), or why it doesn't.
///
/// libtiff computes them only for one strip or tile per plane, and not for
/// old-style JPEG (6). Uncompressed, a block is its pixels' size. Compressed,
/// each plane gets the space the file has after its header, this IFD and the
/// IFD's out-of-line values, and the last block is cut at the end of the
/// file. Uncompressed YCbCr is left out here: libtiff sizes it with chroma
/// subsampling, which this crate does not read.
fn computed_byte_counts<S: ByteSource + ?Sized>(
    v: &Values<'_, S>,
    at: &Layout<'_>,
    image: &ImageShape,
    offsets: &[u64],
    blocks: u64,
) -> Result<Vec<u64>, String> {
    if blocks != image.planes {
        return Err(format!(
            "libtiff computes them only for one block per plane, and there are {blocks}"
        ));
    }
    if image.compression == 6 {
        return Err("libtiff does not compute them for old-style JPEG".to_owned());
    }
    let n = blocks as usize;
    let size = at.size;
    if image.compression != 1 {
        let shape = at.shape;
        let mut used =
            shape.header + shape.count + v.entries.len() as u64 * shape.entry + shape.next;
        for entry in v.entries {
            let width = entry.field_type.size().ok_or_else(|| {
                format!(
                    "tag {} has the unknown type {}, so the space the IFD uses is unknown",
                    entry.tag,
                    entry.field_type.code()
                )
            })?;
            let len = width
                .checked_mul(entry.count)
                .ok_or_else(|| "the IFD's values overflow a 64-bit size".to_owned())?;
            if len > shape.inline {
                used = used
                    .checked_add(len)
                    .ok_or_else(|| "the IFD's values overflow a 64-bit size".to_owned())?;
            }
        }
        // libtiff: `if (filesize < space) space = filesize; else space =
        // filesize - space;`, so values that claim more than the file leave
        // the whole file to share.
        let total = if size < used { size } else { size - used };
        let mut space = total / blocks;
        let last = offsets[n - 1];
        let mut counts = vec![space; n];
        if last.checked_add(space).is_none_or(|end| end > size) {
            space = size.saturating_sub(last);
            counts[n - 1] = space;
        }
        return Ok(counts);
    }
    if image.photometric == Some(6) && image.planes == 1 {
        return Err("uncompressed YCbCr is sized with chroma subsampling".to_owned());
    }
    let samples = if image.planes == 1 {
        u64::from(image.samples_per_pixel)
    } else {
        1
    };
    let (columns, rows) = match image.layout {
        BlockLayout::Tiles { width, length } => (width, length),
        BlockLayout::Strips { .. } => (image.width, image.height),
    };
    let row_bytes = columns
        .checked_mul(u64::from(image.bits))
        .and_then(|bits| bits.checked_mul(samples))
        .map(|bits| bits.div_ceil(8));
    match row_bytes.and_then(|r| r.checked_mul(rows)) {
        Some(len) => Ok(vec![len; n]),
        None => Err("the block's size overflows a 64-bit count".to_owned()),
    }
}
