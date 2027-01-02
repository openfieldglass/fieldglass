//! A Zarr store inside a ZIP archive (#2066): what zarr-python's `ZipStore`
//! writes, usually named `.zarr.zip`.
//!
//! [`ZipObjects`] is an [`ObjectSource`] over the archive's bytes, so
//! [`ZarrStore`](crate::ZarrStore) walks and reads it as it does a directory.
//! Each entry is an object and its name is the key. Opening reads the central
//! directory and nothing else. Reading a key reads that one entry, inflating it
//! if it was deflated.
//!
//! The format is PKWARE's APPNOTE.TXT (6.3.10). This reads its single-disk
//! form: the end of central directory record, its Zip64 twin, the central
//! directory, and each entry's local header. Entries are stored (method 0) or
//! deflated (method 8), the two zarr-python's `ZipStore` writes. Another
//! method, or an encrypted entry, is refused by name when it is read.
//!
//! # Rules a reader of this format has to choose
//!
//! * **Two entries with one name: the later wins.** The format does not say.
//!   zarr-python's `ZipStore` cannot overwrite an entry, so a store it
//!   consolidates holds its root document twice, the first written before
//!   the arrays and the second after. Python's `zipfile`, which zarr-python
//!   reads through, takes the later central directory record, and so does
//!   this.
//! * **A store in one folder.** An archive made by zipping a `.zarr` folder
//!   holds every entry under that folder's name. When the archive's root holds
//!   none of `zarr.json`, `.zmetadata`, `.zgroup` or `.zarray`, every file in it
//!   sits under one folder, and that folder's root holds one, the folder is the
//!   store's root. [`ZipObjects::root_folder`] says which.
//! * **What macOS adds is not the store's.** Finder's Compress writes a
//!   `__MACOSX/` folder of resource forks beside what it zips, and a folder
//!   it zips may hold a `.DS_Store`. Neither is a Zarr object, and a
//!   `__MACOSX/` folder would leave a zipped `.zarr` folder not alone in
//!   the archive, so both are left out of the listing and the folder rule.
//! * **A backslash is read as a slash when no name has a slash.** APPNOTE
//!   4.4.17.1 requires `/`, but older .NET `ZipFile` writes `\`, and
//!   read as written every chunk key would miss and its chunk read as the fill
//!   value. So in an archive whose names use only `\`, it is taken as the
//!   separator. An archive that uses both is refused, since its folders can't
//!   be told apart.
//! * **Entries may not share bytes.** An entry's local header and data have to
//!   end before the next entry's header begins, or before the central
//!   directory, and two records may not name one header. Overlapping entries
//!   are how a small archive claims a huge one (a "zip bomb"); none is written
//!   by a real archiver. Such an entry is refused when it is read.
//! * **Each read is checked against the central directory.** The local header
//!   has to name the same entry, the bytes have to inflate to exactly the
//!   stated size, and their CRC-32 has to match. A ranged read of a stored
//!   entry is the exception: it reads only the bytes asked for, so the CRC,
//!   which covers the whole entry, is not checked.
//! * **A deflated entry inflates to at most 512 MiB.** That is a whole field
//!   of [`MAX_FIELD_POINTS`](fieldglass_core::MAX_FIELD_POINTS) eight-byte
//!   values, and twice the most a compressed chunk may decode to. A larger
//!   one is refused before anything is allocated, and a smaller one is never
//!   given more room than its compressed bytes can fill.
//!
//! The archive must end with its end of central directory record and comment.
//! Bytes before the first entry, which a self-extracting archive has, are not
//! looked for.

use fieldglass_core::error::counted;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ops::Bound;

use fieldglass_core::FieldglassError;
use fieldglass_core::bytes::{
    ByteRange, ByteSource, ObjectSource, checked_usize, read_at, read_exact,
};
use fieldglass_core::output_limits;
use fieldglass_core::quoted;

use crate::{crc32, deflate};

/// The most a deflated entry may inflate to; see the module documentation.
const MAX_INFLATED_ENTRY: u64 = 512 << 20;

/// End of central directory record (APPNOTE 4.3.16): its signature, and its
/// length before the comment.
const EOCD_SIG: &[u8; 4] = b"PK\x05\x06";
const EOCD_LEN: usize = 22;
/// The longest comment the record's 16-bit length can state.
const MAX_COMMENT: usize = 0xFFFF;
/// Zip64 end of central directory locator (4.3.15), which sits right before
/// the record above.
const LOCATOR_SIG: &[u8; 4] = b"PK\x06\x07";
const LOCATOR_LEN: usize = 20;
/// Zip64 end of central directory record (4.3.14), up to its extensible data.
const ZIP64_EOCD_SIG: &[u8; 4] = b"PK\x06\x06";
const ZIP64_EOCD_LEN: usize = 56;
/// Central directory file header (4.3.12), before its name, extra field and
/// comment.
const CENTRAL_SIG: &[u8; 4] = b"PK\x01\x02";
const CENTRAL_LEN: usize = 46;
/// Local file header (4.3.7), before its name and extra field.
const LOCAL_SIG: &[u8; 4] = b"PK\x03\x04";
const LOCAL_LEN: u64 = 30;
/// The Zip64 extended information extra field (4.5.3).
const ZIP64_EXTRA: u16 = 0x0001;
/// Compression methods (4.4.5).
const STORED: u16 = 0;
const DEFLATED: u16 = 8;
/// General purpose bit flags (4.4.4): bit 0 is encryption, bit 11 says the
/// name is UTF-8.
const FLAG_ENCRYPTED: u16 = 1;
const FLAG_UTF8: u16 = 1 << 11;
/// What a 32-bit field holds when the Zip64 extra field holds the value
/// instead (4.4.1.4).
const ZIP64_U32: u32 = 0xFFFF_FFFF;

/// An entry's name separates its folders with `/` (APPNOTE 4.4.17.1). An
/// archive whose names use only `\` is read with it as `/`, and
/// [`ObjectSource::findings`] says so (#2338).
pub(crate) static NAME_SEPARATOR: fieldglass_core::Rule = fieldglass_core::Rule::new(
    "zip.name.separator",
    "A ZIP entry's name separates its folders with /, never \\",
    &[fieldglass_core::Reference::new(
        "APPNOTE.TXT 4.4.17.1, file name: all slashes must be forward slashes",
        "PKWARE .ZIP File Format Specification 6.3.10",
        "https://pkware.cachefly.net/webdocs/APPNOTE/APPNOTE-6.3.10.TXT",
    )],
);

/// The documents one of which marks a store's root, as the directory host
/// checks for them.
const ROOT_MARKERS: [&str; 4] = ["zarr.json", ".zmetadata", ".zgroup", ".zarray"];

/// A ZIP archive's entries as a Zarr store's objects (#2066).
///
/// Built over the archive's bytes, any [`ByteSource`]: a buffer, or a file or
/// transport read by range. Opening reads the end of the archive and its
/// central directory. [`get`](ObjectSource::get) reads one entry, and
/// [`get_range`](ObjectSource::get_range) of a stored entry reads only the
/// bytes asked for.
///
/// The module documentation has the rules for duplicate names, a store
/// zipped inside its folder, overlapping entries and the inflate limit.
///
/// ```
/// use fieldglass_zarr::{ArraySource, ZarrStore, ZipObjects};
///
/// # fn main() -> Result<(), fieldglass_zarr::FieldglassError> {
/// # let bytes = std::fs::read("tests/fixtures/zips/v2_nested.zarr.zip")?;
/// // `bytes` is a `.zarr.zip` file, read whole.
/// let zarr = ZarrStore::open(ZipObjects::new(bytes)?)?;
/// assert!(!zarr.group().arrays_qualified().is_empty());
/// # Ok(())
/// # }
/// ```
#[non_exhaustive]
pub struct ZipObjects<S> {
    source: S,
    /// Every file entry, by its key: its name, less [`Self::root_folder`].
    entries: BTreeMap<String, Entry>,
    /// The folder the store sits in, with its trailing `/`, or empty.
    folder: String,
}

/// Where one entry sits, and what the central directory says about it.
#[derive(Debug)]
struct Entry {
    /// The offset of its local header.
    header: u64,
    /// Where the next entry's local header, or the central directory, begins:
    /// nothing of this entry may reach past it.
    end: u64,
    /// Whether another central directory record names the same local header.
    shared: bool,
    compressed: u64,
    size: u64,
    crc: u32,
    method: u16,
    flags: u16,
    /// The name as the central directory spells it, which the local header
    /// has to repeat.
    raw_name: Box<[u8]>,
}

impl<S> std::fmt::Debug for ZipObjects<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ZipObjects")
            .field("entries", &self.entries.len())
            .field("folder", &self.folder)
            .finish_non_exhaustive()
    }
}

/// One central directory record, before the map is built.
struct Record {
    name: String,
    entry: Entry,
}

impl<S: ByteSource> ZipObjects<S> {
    /// Read the central directory of the archive in `source`.
    ///
    /// # Errors
    ///
    /// Bytes that do not end with an end of central directory record, which
    /// is what a truncated archive or a file that is not a ZIP archive gives;
    /// an archive split across disks; a central directory that lies outside
    /// the archive or ends inside a record; a Zip64 value the extra field does
    /// not hold; a name flagged UTF-8 that is not; and any failure of the
    /// source. An entry that cannot be read is not an error here: reading it
    /// is.
    pub fn new(source: S) -> Result<Self, FieldglassError> {
        let (cd_offset, records) = {
            let directory = Directory::find(&source)?;
            let cd = read_exact(&source, ByteRange::new(directory.offset, directory.size))?;
            (directory.offset, parse_central_directory(&cd)?)
        };
        // Every record bounds the one before it, macOS's included.
        let mut headers: Vec<u64> = records.iter().map(|r| r.entry.header).collect();
        headers.sort_unstable();
        let backslashed = backslash_separated(&records)?;
        let mut entries = BTreeMap::new();
        for Record { name, mut entry } in records {
            let after = headers.partition_point(|&h| h <= entry.header);
            entry.end = headers.get(after).copied().unwrap_or(cd_offset);
            entry.shared = after >= 2 && headers[after - 2] == entry.header;
            let name = if backslashed {
                name.replace('\\', "/")
            } else {
                name
            };
            // A directory is a name, not an object. Inserted in record order,
            // so the later of two records with one name is the one kept.
            if !name.ends_with('/') && !added_by_macos(&name) {
                entries.insert(name, entry);
            }
        }
        let folder = store_folder(&entries);
        if !folder.is_empty() {
            entries = entries
                .into_iter()
                .map(|(name, entry)| (name[folder.len()..].to_string(), entry))
                .collect();
        }
        Ok(Self {
            source,
            entries,
            folder,
        })
    }

    /// The folder inside the archive the store was found in, when the archive
    /// is a zipped `.zarr` folder rather than a store written at its root.
    /// Without its trailing `/`.
    pub fn root_folder(&self) -> Option<&str> {
        self.folder.strip_suffix('/')
    }

    /// How many objects the archive holds: its file entries, each name once.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the archive holds no object.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The source, for a test that counts what was read from it.
    #[cfg(test)]
    fn inner_source(&self) -> &S {
        &self.source
    }

    /// Where the data of `entry` begins, once its local header is checked
    /// against the central directory.
    fn data_start(&self, key: &str, entry: &Entry) -> Result<u64, FieldglassError> {
        if entry.shared {
            return Err(FieldglassError::Parse(format!(
                "ZIP entry {} shares its local header at byte {} with another entry",
                quoted(key),
                entry.header
            )));
        }
        let outside = || {
            FieldglassError::Parse(format!(
                "ZIP entry {} at byte {} runs past byte {}, where the next entry or the \
                 central directory begins",
                quoted(key),
                entry.header,
                entry.end
            ))
        };
        if entry
            .header
            .checked_add(LOCAL_LEN)
            .is_none_or(|e| e > entry.end)
        {
            return Err(outside());
        }
        let local = read_at(&self.source, entry.header, LOCAL_LEN as usize)?;
        if &local[..4] != LOCAL_SIG {
            return Err(FieldglassError::Parse(format!(
                "ZIP entry {} has no local header at byte {}",
                quoted(key),
                entry.header
            )));
        }
        let name_len = u64::from(le16(&local, 26));
        let extra_len = u64::from(le16(&local, 28));
        drop(local);
        let name_at = entry.header + LOCAL_LEN;
        let data = name_at + name_len + extra_len;
        if data
            .checked_add(entry.compressed)
            .is_none_or(|e| e > entry.end)
        {
            return Err(outside());
        }
        let name = read_at(&self.source, name_at, name_len as usize)?;
        if *name != *entry.raw_name {
            return Err(FieldglassError::Parse(format!(
                "ZIP entry {}: its local header names {}",
                quoted(key),
                quoted(&String::from_utf8_lossy(&name))
            )));
        }
        Ok(data)
    }

    /// The whole of one entry, inflated and checked.
    fn read_entry(&self, key: &str, entry: &Entry) -> Result<Cow<'_, [u8]>, FieldglassError> {
        readable(key, entry)?;
        let size = checked_usize(entry.size, "ZIP entry size")?;
        if entry.method == DEFLATED && entry.size > MAX_INFLATED_ENTRY {
            return Err(FieldglassError::UnsupportedSection(format!(
                "ZIP entry {} inflates to {} bytes, past the {MAX_INFLATED_ENTRY} this reader \
                 inflates",
                quoted(key),
                entry.size
            )));
        }
        let start = self.data_start(key, entry)?;
        let data = read_exact(&self.source, ByteRange::new(start, entry.compressed))?;
        let bytes = if entry.method == DEFLATED {
            let hint = size.min(output_limits::inflate_bound(data.len()));
            let what = format!("ZIP entry {}", quoted(key));
            let out = deflate::inflate(&data, deflate::Framing::Raw, hint, size, &what)?;
            if out.len() != size {
                return Err(FieldglassError::Parse(format!(
                    "{what} inflates to {counted_a}, and the central directory says {size}",
                    counted_a = counted(out.len(), "byte")
                )));
            }
            Cow::Owned(out)
        } else {
            data
        };
        let crc = crc32::checksum(&bytes);
        if crc != entry.crc {
            return Err(FieldglassError::Parse(format!(
                "ZIP entry {} fails its CRC-32: stored {:#010x}, computed {crc:#010x}",
                quoted(key),
                entry.crc
            )));
        }
        Ok(bytes)
    }
}

/// Refuse an entry this reader cannot decode, by what it is.
fn readable(key: &str, entry: &Entry) -> Result<(), FieldglassError> {
    if entry.flags & FLAG_ENCRYPTED != 0 {
        return Err(FieldglassError::UnsupportedSection(format!(
            "ZIP entry {} is encrypted",
            quoted(key)
        )));
    }
    match entry.method {
        STORED if entry.compressed != entry.size => Err(FieldglassError::Parse(format!(
            "ZIP entry {} is stored, but the central directory gives it {counted_a} in the \
             archive and {} uncompressed",
            quoted(key),
            entry.size,
            counted_a = counted(entry.compressed, "byte")
        ))),
        STORED | DEFLATED => Ok(()),
        other => Err(FieldglassError::UnsupportedSection(format!(
            "ZIP entry {} uses compression method {other} ({}); this reader reads stored and \
             deflated entries",
            quoted(key),
            method_name(other)
        ))),
    }
}

/// A compression method's name, from APPNOTE 4.4.5.
fn method_name(method: u16) -> &'static str {
    match method {
        1 => "shrunk",
        2..=5 => "reduced",
        6 => "imploded",
        9 => "Deflate64",
        12 => "bzip2",
        14 => "LZMA",
        93 => "Zstandard",
        95 => "XZ",
        98 => "PPMd",
        99 => "AE-x encryption",
        _ => "not one APPNOTE defines",
    }
}

impl<S: ByteSource> ObjectSource for ZipObjects<S> {
    fn get(&self, key: &str) -> Result<Option<Cow<'_, [u8]>>, FieldglassError> {
        match self.entries.get(key) {
            Some(entry) => self.read_entry(key, entry).map(Some),
            None => Ok(None),
        }
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>, FieldglassError> {
        Ok(self
            .entries
            .range::<str, _>((Bound::Included(prefix), Bound::Unbounded))
            .take_while(|(key, _)| key.starts_with(prefix))
            .map(|(key, _)| key.clone())
            .collect())
    }

    /// One lookup per child, not a pass over every entry below `prefix`, so
    /// a walk down a deep archive is not quadratic in its depth (#2479).
    fn list_children(&self, prefix: &str) -> Result<Vec<String>, FieldglassError> {
        Ok(fieldglass_core::bytes::sorted_children(
            &self.entries,
            prefix,
            |_| true,
        ))
    }

    /// Hands the source the byte ranges of the entries asked for, so a source
    /// that fetches does it in one batch.
    fn prefetch(&self, keys: &[&str]) -> Result<(), FieldglassError> {
        let ranges: Vec<ByteRange> = keys
            .iter()
            .filter_map(|key| self.entries.get(*key))
            .filter(|entry| entry.header < entry.end)
            .map(|entry| ByteRange::new(entry.header, entry.end - entry.header))
            .collect();
        if ranges.is_empty() {
            return Ok(());
        }
        self.source.prefetch(&ranges)
    }

    fn object_size(&self, key: &str) -> Result<Option<u64>, FieldglassError> {
        Ok(self.entries.get(key).map(|entry| entry.size))
    }

    /// One finding when the archive's names separate folders with `\` and
    /// were read with `/` (see the module documentation), naming the first
    /// such entry in key order. Its `object` is the store key that entry is
    /// read under, which may be a chunk's as well as a document's; `found`
    /// is the name as the archive spells it, and `used` that name with
    /// slashes. Worked out when asked, from the names as the central
    /// directory spells them, so an open archive keeps nothing for it: a
    /// name holding `\` is kept only in an archive read that way, since one
    /// that mixes the two is refused.
    fn findings(&self) -> Vec<fieldglass_core::Finding> {
        let Some((name, entry)) = self
            .entries
            .iter()
            .find(|(_, entry)| entry.raw_name.contains(&b'\\'))
        else {
            return Vec::new();
        };
        let raw = String::from_utf8_lossy(&entry.raw_name).into_owned();
        let stored = format!("{}{name}", self.folder);
        vec![
            fieldglass_core::Finding::new(
                &NAME_SEPARATOR,
                fieldglass_core::ReaderAction::Repaired,
                fieldglass_core::FieldglassErrorLocation::default(),
                format!(
                    "the archive's entry names separate folders with a backslash, as {} does; \
                     each is read with a slash, as {}",
                    quoted(&raw),
                    quoted(&stored)
                ),
            )
            .with_object(name.as_str())
            .with_found(fieldglass_core::bare_text(&raw))
            .with_expected("/")
            .with_used(fieldglass_core::bare_text(&stored)),
        ]
    }

    /// A stored entry's range is read from the archive alone, and not checked
    /// against the entry's CRC-32 (see the module documentation). A deflated
    /// entry is read whole and the range cut from it.
    fn get_range(
        &self,
        key: &str,
        range: ByteRange,
    ) -> Result<Option<Cow<'_, [u8]>>, FieldglassError> {
        let Some(entry) = self.entries.get(key) else {
            return Ok(None);
        };
        let past = || {
            FieldglassError::Parse(format!(
                "bytes {}..+{} are past the end of ZIP entry {}, which holds {}",
                range.start,
                range.len,
                quoted(key),
                entry.size
            ))
        };
        let end = range.end().ok_or_else(past)?;
        if end > entry.size {
            return Err(past());
        }
        if entry.method == STORED {
            readable(key, entry)?;
            let start = self.data_start(key, entry)?;
            return read_exact(&self.source, ByteRange::new(start + range.start, range.len))
                .map(Some);
        }
        let whole = self.read_entry(key, entry)?;
        let (from, to) = (
            checked_usize(range.start, "ZIP entry range start")?,
            checked_usize(end, "ZIP entry range end")?,
        );
        Ok(Some(Cow::Owned(whole[from..to].to_vec())))
    }
}

/// Where the central directory is, from the end of central directory record
/// and, when there is one, its Zip64 twin.
struct Directory {
    offset: u64,
    size: u64,
}

impl Directory {
    fn find<S: ByteSource + ?Sized>(source: &S) -> Result<Self, FieldglassError> {
        let size = source.size();
        let tail_len = size.min((EOCD_LEN + MAX_COMMENT) as u64);
        let tail_start = size - tail_len;
        let tail = read_exact(source, ByteRange::new(tail_start, tail_len))?;
        let at = find_eocd(&tail).ok_or_else(|| {
            FieldglassError::Parse(format!(
                "no ZIP end of central directory record {verb_a} {counted_a}: {verb_b} \
                 a ZIP archive, or the archive is truncated",
                counted_a = counted(size, "byte"),
                verb_a = if size == 1 { "ends this" } else { "ends these" },
                verb_b = if size == 1 {
                    "it is not"
                } else {
                    "they are not"
                }
            ))
        })?;
        let eocd_at = tail_start + at as u64;
        let record = &tail[at..at + EOCD_LEN];
        let mut disk = u32::from(le16(record, 4));
        let mut cd_disk = u32::from(le16(record, 6));
        let mut cd_size = u64::from(le32(record, 12));
        let mut cd_offset = u64::from(le32(record, 16));
        // Nothing of the central directory may reach into the records that
        // describe it.
        let mut limit = eocd_at;
        let locator_at = eocd_at.checked_sub(LOCATOR_LEN as u64);
        let locator = match locator_at {
            Some(at) => Some(read_at(source, at, LOCATOR_LEN)?),
            None => None,
        };
        if let (Some(locator_at), Some(locator)) = (locator_at, locator)
            && &locator[..4] == LOCATOR_SIG
        {
            if le32(&locator, 16) > 1 {
                return Err(spanned());
            }
            let zip64_at = le64(&locator, 8);
            if zip64_at
                .checked_add(ZIP64_EOCD_LEN as u64)
                .is_none_or(|e| e > locator_at)
            {
                return Err(FieldglassError::Parse(format!(
                    "the ZIP Zip64 locator points at byte {zip64_at}, which leaves no room for \
                     the Zip64 end of central directory record before it"
                )));
            }
            let zip64 = read_at(source, zip64_at, ZIP64_EOCD_LEN)?;
            if &zip64[..4] != ZIP64_EOCD_SIG {
                return Err(FieldglassError::Parse(format!(
                    "no ZIP Zip64 end of central directory record at byte {zip64_at}, where \
                     its locator points"
                )));
            }
            disk = le32(&zip64, 16);
            cd_disk = le32(&zip64, 20);
            cd_size = le64(&zip64, 40);
            cd_offset = le64(&zip64, 48);
            limit = zip64_at;
        }
        if disk != 0 || cd_disk != 0 {
            return Err(spanned());
        }
        if cd_offset.checked_add(cd_size).is_none_or(|e| e > limit) {
            return Err(FieldglassError::Parse(format!(
                "the ZIP central directory is {counted_a} at byte {cd_offset}, which runs \
                 past byte {limit}, where the records describing it begin: the archive is \
                 truncated or damaged",
                counted_a = counted(cd_size, "byte")
            )));
        }
        Ok(Self {
            offset: cd_offset,
            size: cd_size,
        })
    }
}

fn spanned() -> FieldglassError {
    FieldglassError::UnsupportedSection(
        "the ZIP archive spans several disks; this reader reads single-file archives".to_string(),
    )
}

/// Where the end of central directory record starts in `tail`, the last bytes
/// of the archive: the last place its signature appears with a comment that
/// ends exactly at the end.
fn find_eocd(tail: &[u8]) -> Option<usize> {
    let last = tail.len().checked_sub(EOCD_LEN)?;
    (0..=last).rev().find(|&at| {
        &tail[at..at + 4] == EOCD_SIG
            && at + EOCD_LEN + usize::from(le16(tail, at + 20)) == tail.len()
    })
}

/// Every record of a central directory, in order.
fn parse_central_directory(cd: &[u8]) -> Result<Vec<Record>, FieldglassError> {
    let short = |at: usize| {
        FieldglassError::Parse(format!(
            "the ZIP central directory ends inside the record at its byte {at}"
        ))
    };
    let mut records = Vec::new();
    let mut at = 0;
    while at < cd.len() {
        let head = cd.get(at..at + CENTRAL_LEN).ok_or_else(|| short(at))?;
        if &head[..4] != CENTRAL_SIG {
            return Err(FieldglassError::Parse(format!(
                "the ZIP central directory holds no file header at its byte {at}"
            )));
        }
        let flags = le16(head, 8);
        let method = le16(head, 10);
        let crc = le32(head, 16);
        let name_len = usize::from(le16(head, 28));
        let extra_len = usize::from(le16(head, 30));
        let comment_len = usize::from(le16(head, 32));
        let body = at + CENTRAL_LEN;
        let next = body + name_len + extra_len + comment_len;
        let rest = cd.get(body..next).ok_or_else(|| short(at))?;
        let (raw_name, extra) = (&rest[..name_len], &rest[name_len..name_len + extra_len]);
        let name = decode_name(raw_name, flags)?;
        let zip64 = Zip64Fields::read(extra, &name)?;
        let mut zip64 = zip64.iter();
        let mut wide = |narrow: u32, field: &str| -> Result<u64, FieldglassError> {
            if narrow != ZIP64_U32 {
                return Ok(u64::from(narrow));
            }
            zip64.next().ok_or_else(|| {
                FieldglassError::Parse(format!(
                    "ZIP entry {}: its {field} is in a Zip64 extra field it does not have",
                    quoted(&name)
                ))
            })
        };
        // In this order, which is the extra field's (APPNOTE 4.5.3).
        let size = wide(le32(head, 24), "uncompressed size")?;
        let compressed = wide(le32(head, 20), "compressed size")?;
        let header = wide(le32(head, 42), "local header offset")?;
        // The disk an entry starts on would be the last Zip64 value. Only a
        // multi-disk archive needs it, and the end record refused those.
        records.push(Record {
            name,
            entry: Entry {
                header,
                end: 0,
                shared: false,
                compressed,
                size,
                crc,
                method,
                flags,
                raw_name: raw_name.into(),
            },
        });
        at = next;
    }
    Ok(records)
}

/// The values of a Zip64 extended information extra field, in order: as many
/// eight-byte values as it holds. Empty when there is none.
struct Zip64Fields(Vec<u64>);

impl Zip64Fields {
    fn read(extra: &[u8], name: &str) -> Result<Self, FieldglassError> {
        let mut at = 0;
        while at + 4 <= extra.len() {
            let id = le16(extra, at);
            let len = usize::from(le16(extra, at + 2));
            let data = extra.get(at + 4..at + 4 + len).ok_or_else(|| {
                FieldglassError::Parse(format!(
                    "ZIP entry {}: an extra field runs past the end of its extra data",
                    quoted(name)
                ))
            })?;
            if id == ZIP64_EXTRA {
                return Ok(Self(
                    data.as_chunks::<8>()
                        .0
                        .iter()
                        .map(|b| u64::from_le_bytes(*b))
                        .collect(),
                ));
            }
            at += 4 + len;
        }
        Ok(Self(Vec::new()))
    }

    fn iter(&self) -> impl Iterator<Item = u64> + '_ {
        self.0.iter().copied()
    }
}

/// An entry's name: UTF-8 when its flag says so, and otherwise IBM code page
/// 437, which APPNOTE (appendix D) makes the default.
fn decode_name(raw: &[u8], flags: u16) -> Result<String, FieldglassError> {
    if flags & FLAG_UTF8 != 0 {
        return String::from_utf8(raw.to_vec()).map_err(|_| {
            FieldglassError::Parse(format!(
                "a ZIP entry name flagged UTF-8 is not: {}",
                quoted(&String::from_utf8_lossy(raw))
            ))
        });
    }
    Ok(raw
        .iter()
        .map(|&b| match b {
            0..=0x7F => char::from(b),
            _ => CP437_HIGH[usize::from(b - 0x80)],
        })
        .collect())
}

/// Code page 437's characters for bytes 0x80 to 0xFF, as Python's `cp437`
/// codec has them.
const CP437_HIGH: [char; 128] = [
    'Ç', 'ü', 'é', 'â', 'ä', 'à', 'å', 'ç', 'ê', 'ë', 'è', 'ï', 'î', 'ì', 'Ä', 'Å', //
    'É', 'æ', 'Æ', 'ô', 'ö', 'ò', 'û', 'ù', 'ÿ', 'Ö', 'Ü', '¢', '£', '¥', '₧', 'ƒ', //
    'á', 'í', 'ó', 'ú', 'ñ', 'Ñ', 'ª', 'º', '¿', '⌐', '¬', '½', '¼', '¡', '«', '»', //
    '░', '▒', '▓', '│', '┤', '╡', '╢', '╖', '╕', '╣', '║', '╗', '╝', '╜', '╛', '┐', //
    '└', '┴', '┬', '├', '─', '┼', '╞', '╟', '╚', '╔', '╩', '╦', '╠', '═', '╬', '╧', //
    '╨', '╤', '╥', '╙', '╘', '╒', '╓', '╫', '╪', '┘', '┌', '█', '▄', '▌', '▐', '▀', //
    'α', 'ß', 'Γ', 'π', 'Σ', 'σ', 'µ', 'τ', 'Φ', 'Θ', 'Ω', 'δ', '∞', 'φ', 'ε', '∩', //
    '≡', '±', '≥', '≤', '⌠', '⌡', '÷', '≈', '°', '∙', '·', '√', 'ⁿ', '²', '■', '\u{a0}',
];

/// Whether `name` is one of the files macOS adds to what it zips: a
/// resource fork under `__MACOSX/`, or a folder's `.DS_Store`.
fn added_by_macos(name: &str) -> bool {
    name.starts_with("__MACOSX/") || name.rsplit('/').next() == Some(".DS_Store")
}

/// Whether the archive's names separate folders with `\` rather than
/// `/`: some do and none has a `/`, leaving out what macOS adds. An archive
/// with both is refused.
fn backslash_separated(records: &[Record]) -> Result<bool, FieldglassError> {
    // What macOS adds is left out before the names are judged: a junk name
    // with a backslash says nothing about how the store's names are written.
    let named = || records.iter().filter(|r| !added_by_macos(&r.name));
    let slash = named().any(|r| r.name.contains('/'));
    let backslash = named().find(|r| r.name.contains('\\'));
    match (slash, backslash) {
        (true, Some(r)) => Err(FieldglassError::Parse(format!(
            "ZIP entry {} separates its folders with a backslash, and other entries with a \
             slash, so the archive's folders can't be told apart",
            quoted(&r.name)
        ))),
        (false, Some(_)) => Ok(true),
        _ => Ok(false),
    }
}

/// The folder the store sits in (see the module documentation), with its
/// trailing `/`, or empty when the store is at the archive's root or no one
/// folder holds it.
fn store_folder(entries: &BTreeMap<String, Entry>) -> String {
    // A marker at the root has no slash, so it is never under one folder,
    // and the archive stays rooted at its root.
    let Some(first) = entries.keys().next() else {
        return String::new();
    };
    let Some((folder, _)) = first.split_once('/') else {
        return String::new();
    };
    let folder = format!("{folder}/");
    let one_folder = entries.keys().all(|k| k.starts_with(&folder));
    let rooted = ROOT_MARKERS
        .iter()
        .any(|m| entries.contains_key(&format!("{folder}{m}")));
    if one_folder && rooted {
        folder
    } else {
        String::new()
    }
}

// The readers take a slice already cut to hold the field, so the indexing
// cannot fail.
fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn le64(b: &[u8], at: usize) -> u64 {
    let mut word = [0; 8];
    word.copy_from_slice(&b[at..at + 8]);
    u64::from_le_bytes(word)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fieldglass_core::testing::Recording;

    /// One entry for [`build`]: its name, its bytes, and how they are kept.
    struct Item {
        name: Vec<u8>,
        data: Vec<u8>,
        method: u16,
        flags: u16,
    }

    fn stored(name: &str, data: &[u8]) -> Item {
        Item {
            name: name.as_bytes().to_vec(),
            data: data.to_vec(),
            method: STORED,
            flags: 0,
        }
    }

    fn deflated(name: &str, data: &[u8]) -> Item {
        Item {
            method: DEFLATED,
            ..stored(name, data)
        }
    }

    /// An archive as a plain writer lays it out, and where each central
    /// directory record starts, so a test can damage one field of it.
    struct Built {
        bytes: Vec<u8>,
        records: Vec<usize>,
        cd_start: usize,
    }

    impl Built {
        fn put32(&mut self, at: usize, value: u32) {
            self.bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }

        fn put16(&mut self, at: usize, value: u16) {
            self.bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
        }

        /// A field of central directory record `n`, by its offset in it.
        fn record32(&mut self, n: usize, field: usize, value: u32) {
            let at = self.records[n] + field;
            self.put32(at, value);
        }

        fn open(self) -> Result<ZipObjects<Vec<u8>>, FieldglassError> {
            ZipObjects::new(self.bytes)
        }
    }

    fn build(items: &[Item]) -> Built {
        let mut bytes = Vec::new();
        let mut central = Vec::new();
        let mut records = Vec::new();
        for item in items {
            let body = match item.method {
                DEFLATED => miniz_oxide::deflate::compress_to_vec(&item.data, 6),
                _ => item.data.clone(),
            };
            let crc = crc32::checksum(&item.data);
            let header = bytes.len() as u32;
            let fixed = |sig: &[u8; 4], central: bool| {
                let mut h = sig.to_vec();
                if central {
                    h.extend_from_slice(&20u16.to_le_bytes()); // made by
                }
                h.extend_from_slice(&20u16.to_le_bytes()); // needed
                h.extend_from_slice(&item.flags.to_le_bytes());
                h.extend_from_slice(&item.method.to_le_bytes());
                h.extend_from_slice(&[0; 4]); // time and date
                h.extend_from_slice(&crc.to_le_bytes());
                h.extend_from_slice(&(body.len() as u32).to_le_bytes());
                h.extend_from_slice(&(item.data.len() as u32).to_le_bytes());
                h.extend_from_slice(&(item.name.len() as u16).to_le_bytes());
                h.extend_from_slice(&0u16.to_le_bytes()); // extra
                h
            };
            bytes.extend(fixed(LOCAL_SIG, false));
            bytes.extend_from_slice(&item.name);
            bytes.extend_from_slice(&body);
            let mut record = fixed(CENTRAL_SIG, true);
            record.extend_from_slice(&[0; 6]); // comment, disk, internal attributes
            record.extend_from_slice(&[0; 4]); // external attributes
            record.extend_from_slice(&header.to_le_bytes());
            record.extend_from_slice(&item.name);
            records.push(central.len());
            central.extend(record);
        }
        let cd_start = bytes.len();
        bytes.extend_from_slice(&central);
        bytes.extend_from_slice(EOCD_SIG);
        bytes.extend_from_slice(&[0; 4]);
        bytes.extend_from_slice(&(items.len() as u16).to_le_bytes());
        bytes.extend_from_slice(&(items.len() as u16).to_le_bytes());
        bytes.extend_from_slice(&(central.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&(cd_start as u32).to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes());
        Built {
            bytes,
            records: records.into_iter().map(|r| r + cd_start).collect(),
            cd_start,
        }
    }

    /// The offsets of central directory record fields this file reads.
    const CRC: usize = 16;
    const COMPRESSED: usize = 20;
    const SIZE: usize = 24;
    const HEADER: usize = 42;

    fn get(zip: &ZipObjects<Vec<u8>>, key: &str) -> Result<Vec<u8>, FieldglassError> {
        Ok(zip
            .get(key)?
            .expect("the key is in the archive")
            .into_owned())
    }

    fn message(result: Result<impl std::fmt::Debug, FieldglassError>) -> String {
        result.expect_err("refused").to_string()
    }

    #[test]
    fn stored_and_deflated_entries_read_back() {
        let ramp: Vec<u8> = (0..=255).cycle().take(5000).collect();
        let zip = build(&[stored("a/0", &ramp), deflated("a/1", &ramp)])
            .open()
            .expect("opens");
        assert_eq!(get(&zip, "a/0").unwrap(), ramp);
        assert_eq!(get(&zip, "a/1").unwrap(), ramp);
        assert!(zip.get("a/2").unwrap().is_none());
        assert_eq!(zip.list("a/").unwrap(), ["a/0", "a/1"]);
        assert_eq!(zip.list("a/1").unwrap(), ["a/1"]);
        assert!(zip.list("b").unwrap().is_empty());
        assert_eq!(zip.object_size("a/1").unwrap(), Some(5000));
        assert_eq!(zip.len(), 2);
        assert_eq!(zip.root_folder(), None);
    }

    /// An archive lists a directory's children as the provided method does,
    /// filtering `list`, and in the same order (#2479).
    #[test]
    fn an_archive_lists_children_as_the_provided_method_does() {
        /// The provided `list_children`, over the archive's `list`.
        struct Provided<'a>(&'a ZipObjects<Vec<u8>>);

        impl ObjectSource for Provided<'_> {
            fn get(&self, key: &str) -> Result<Option<Cow<'_, [u8]>>, FieldglassError> {
                self.0.get(key)
            }

            fn list(&self, prefix: &str) -> Result<Vec<String>, FieldglassError> {
                self.0.list(prefix)
            }
        }

        let names = [
            ".zgroup", "a-b", "a-b/c", "a/", "a//b", "a/b", "a/b/c", "a0", "b/0/0", "b/1/0",
        ];
        let items: Vec<Item> = names.iter().map(|name| stored(name, b"x")).collect();
        let zip = build(&items).open().expect("opens");
        let provided = Provided(&zip);
        for prefix in ["", "a", "a/", "a//", "a/b/", "b/", "b/0/", "nowhere/"] {
            assert_eq!(
                zip.list_children(prefix).unwrap(),
                provided.list_children(prefix).unwrap(),
                "{prefix:?}"
            );
        }
        assert_eq!(
            zip.list_children("").unwrap(),
            [".zgroup", "a-b", "a-b/", "a/", "a0", "b/"]
        );
    }

    /// A stored entry borrows from a buffer rather than copying it.
    #[test]
    fn a_stored_entry_is_borrowed() {
        let zip = build(&[stored("k", b"bytes")]).open().unwrap();
        assert!(matches!(
            zip.get("k").unwrap(),
            Some(Cow::Borrowed(b"bytes"))
        ));
    }

    #[test]
    fn a_range_of_either_kind_of_entry_reads_those_bytes() {
        let ramp: Vec<u8> = (0..200).collect();
        let zip = build(&[stored("s", &ramp), deflated("d", &ramp)])
            .open()
            .unwrap();
        for key in ["s", "d"] {
            let part = zip.get_range(key, ByteRange::new(10, 5)).unwrap().unwrap();
            assert_eq!(&*part, &ramp[10..15], "{key}");
            let whole = zip.get_range(key, ByteRange::new(0, 200)).unwrap().unwrap();
            assert_eq!(&*whole, &ramp[..], "{key}");
            assert!(message(zip.get_range(key, ByteRange::new(198, 3))).contains("past the end"));
            assert!(zip.get_range(key, ByteRange::new(u64::MAX, 2)).is_err());
        }
        assert!(zip.get_range("x", ByteRange::new(0, 1)).unwrap().is_none());
    }

    /// A ranged read of a stored entry reads only its own bytes from the
    /// source: the local header and the range, never the whole entry.
    #[test]
    fn a_stored_range_reads_only_the_range() {
        let ramp: Vec<u8> = (0..=255).cycle().take(100_000).collect();
        let built = build(&[stored("shard", &ramp)]);
        let zip = ZipObjects::new(Recording::new(built.bytes)).unwrap();
        zip.inner_source().clear();
        zip.get_range("shard", ByteRange::new(50_000, 16)).unwrap();
        let read: u64 = zip.inner_source().reads().iter().map(|r| r.len).sum();
        assert!(read < 100, "read {read} bytes for 16");
    }

    #[test]
    fn prefetch_hands_the_source_each_entrys_bytes_in_one_batch() {
        let built = build(&[
            stored("a", b"one"),
            stored("b", b"two"),
            stored("c", b"333"),
        ]);
        let cd_start = built.cd_start as u64;
        let zip = ZipObjects::new(Recording::new(built.bytes)).unwrap();
        zip.prefetch(&["c", "a", "nope"]).unwrap();
        let batches = zip.inner_source().prefetches();
        assert_eq!(batches.len(), 1);
        let b = zip.entries["b"].header;
        let c = zip.entries["c"].header;
        assert_eq!(
            batches[0],
            [ByteRange::new(c, cd_start - c), ByteRange::new(0, b)]
        );
        zip.prefetch(&["nope"]).unwrap();
        assert_eq!(zip.inner_source().prefetches().len(), 1);
    }

    /// zarr-python's `ZipStore` writes a consolidated root document twice;
    /// the later record is the one read, as Python's `zipfile` reads it.
    #[test]
    fn of_two_entries_with_one_name_the_later_is_read() {
        let zip = build(&[
            stored("zarr.json", b"first"),
            stored("zarr.json", b"second"),
        ])
        .open()
        .unwrap();
        assert_eq!(get(&zip, "zarr.json").unwrap(), b"second");
        assert_eq!(zip.len(), 1);
    }

    #[test]
    fn every_truncation_of_an_archive_is_refused() {
        let built = build(&[stored("zarr.json", b"{}"), deflated("t/c/0", &[7; 300])]);
        for len in 0..built.bytes.len() {
            let cut = built.bytes[..len].to_vec();
            let err = ZipObjects::new(cut).expect_err("a truncated archive");
            assert!(err.to_string().contains("ZIP"), "{len}: {err}");
        }
    }

    /// Every single-byte change to an archive opens or is refused, and every
    /// entry of one that opens reads or is refused: nothing panics.
    #[test]
    fn a_damaged_archive_never_panics() {
        let built = build(&[
            stored("zarr.json", b"{\"zarr_format\": 3}"),
            deflated("t/c/0", &[7; 300]),
            stored("t/c/1", &[1, 2, 3]),
        ]);
        for at in 0..built.bytes.len() {
            for value in [0x00, 0xFF, 0x80, built.bytes[at] ^ 1] {
                let mut bytes = built.bytes.clone();
                bytes[at] = value;
                let Ok(zip) = ZipObjects::new(bytes) else {
                    continue;
                };
                for key in zip.list("").unwrap() {
                    let _ = zip.get(&key);
                    let _ = zip.get_range(&key, ByteRange::new(1, 1));
                    let _ = zip.prefetch(&[&key]);
                }
            }
        }
    }

    #[test]
    fn an_entry_reaching_into_the_next_is_refused() {
        let mut built = build(&[stored("a", &[1; 64]), stored("b", &[2; 64])]);
        // `a` claims 100 bytes, which runs over `b`'s local header.
        built.record32(0, COMPRESSED, 100);
        built.record32(0, SIZE, 100);
        let zip = built.open().unwrap();
        assert!(message(get(&zip, "a")).contains("runs past byte"));
        assert_eq!(get(&zip, "b").unwrap(), [2; 64]);
    }

    /// A local header that would run into the central directory is refused
    /// before it is read.
    #[test]
    fn a_local_header_too_close_to_the_directory_is_refused() {
        let mut built = build(&[stored("a", &[1; 64])]);
        let at = built.cd_start - 10;
        built.record32(0, HEADER, at as u32);
        let zip = built.open().unwrap();
        assert!(message(get(&zip, "a")).contains("runs past byte"));
    }

    #[test]
    fn a_damaged_central_record_signature_is_refused() {
        let mut built = build(&[stored("a", &[1; 8])]);
        built.bytes[built.records[0]] = b'Q';
        assert!(message(built.open()).contains("holds no file header"));
    }

    #[test]
    fn two_records_naming_one_local_header_are_both_refused() {
        let mut built = build(&[stored("a", &[1; 8]), stored("b", &[1; 8])]);
        built.record32(1, HEADER, 0);
        let zip = built.open().unwrap();
        for key in ["a", "b"] {
            assert!(message(get(&zip, key)).contains("shares its local header"));
        }
    }

    #[test]
    fn an_entry_outside_the_archives_data_is_refused() {
        let mut built = build(&[stored("a", &[1; 8])]);
        let past = built.cd_start as u32 + 4;
        built.record32(0, HEADER, past);
        let zip = built.open().unwrap();
        assert!(message(get(&zip, "a")).contains("runs past byte"));
    }

    #[test]
    fn a_local_header_naming_another_entry_is_refused() {
        let mut built = build(&[stored("a", &[1; 8])]);
        built.bytes[30] = b'z';
        let zip = built.open().unwrap();
        assert!(message(get(&zip, "a")).contains("local header names"));
        let mut built = build(&[stored("a", &[1; 8])]);
        built.bytes[..4].copy_from_slice(b"PK\x01\x02");
        assert!(message(get(&built.open().unwrap(), "a")).contains("no local header"));
    }

    #[test]
    fn a_wrong_crc_or_length_is_refused() {
        let mut built = build(&[stored("a", &[1; 8]), deflated("b", &[1; 800])]);
        built.record32(0, CRC, 0xDEAD_BEEF);
        let zip = built.open().unwrap();
        assert!(message(get(&zip, "a")).contains("CRC-32"));

        // Inflates to 800 bytes, and the directory says 700: the stream is
        // stopped at 700 rather than allowed to write the rest.
        let mut built = build(&[deflated("b", &[1; 800])]);
        built.record32(0, SIZE, 700);
        assert!(message(get(&built.open().unwrap(), "b")).contains("ceiling"));

        // And says 900: the stream ends short of it.
        let mut built = build(&[deflated("b", &[1; 800])]);
        built.record32(0, SIZE, 900);
        assert!(message(get(&built.open().unwrap(), "b")).contains("central directory says 900"));

        // A stored entry is the same length in and out.
        let mut built = build(&[stored("a", &[1; 8])]);
        built.record32(0, SIZE, 9);
        assert!(message(get(&built.open().unwrap(), "a")).contains("is stored"));
    }

    /// A deflated entry stating more than the inflate limit is refused before
    /// a byte is allocated for it, and one stating less than its stream holds
    /// is stopped at what it stated: a zip bomb gets neither.
    #[test]
    fn a_zip_bomb_is_refused_within_its_stated_size() {
        let mut built = build(&[deflated("bomb", &[0; 1 << 20])]);
        built.record32(0, SIZE, (MAX_INFLATED_ENTRY + 1) as u32);
        let err = get(&built.open().unwrap(), "bomb").expect_err("past the limit");
        assert!(
            matches!(err, FieldglassError::UnsupportedSection(_)),
            "{err}"
        );

        // A megabyte of zeroes is about a kilobyte deflated; stating 4 KiB
        // stops the inflate there.
        let mut built = build(&[deflated("bomb", &[0; 1 << 20])]);
        built.record32(0, SIZE, 4096);
        assert!(message(get(&built.open().unwrap(), "bomb")).contains("4096-byte ceiling"));
    }

    #[test]
    fn an_encrypted_entry_or_another_method_is_refused_by_name() {
        let mut item = stored("a", &[1; 8]);
        item.flags = FLAG_ENCRYPTED;
        let zip = build(&[item]).open().unwrap();
        let err = get(&zip, "a").expect_err("encrypted");
        assert!(matches!(err, FieldglassError::UnsupportedSection(_)));
        assert!(err.to_string().contains("encrypted"));
        // A range of a stored entry is checked too, not handed out as
        // ciphertext.
        assert!(message(zip.get_range("a", ByteRange::new(0, 1))).contains("encrypted"));

        let mut item = stored("a", &[1; 8]);
        item.method = 12;
        let zip = build(&[item]).open().unwrap();
        assert!(message(get(&zip, "a")).contains("bzip2"));
        assert!(message(zip.get_range("a", ByteRange::new(0, 1))).contains("bzip2"));
    }

    #[test]
    fn zip64_values_come_from_the_extra_field_and_must_be_there() {
        // A record whose size says "in the extra field" with no extra field.
        let mut built = build(&[stored("a", &[1; 8])]);
        built.record32(0, SIZE, ZIP64_U32);
        assert!(message(built.open()).contains("Zip64 extra field"));
    }

    #[test]
    fn a_central_directory_outside_the_archive_is_refused() {
        let mut built = build(&[stored("a", &[1; 8])]);
        let eocd = built.bytes.len() - EOCD_LEN;
        built.put32(eocd + 16, 1 << 30);
        assert!(message(built.open()).contains("truncated or damaged"));

        let mut built = build(&[stored("a", &[1; 8])]);
        let eocd = built.bytes.len() - EOCD_LEN;
        built.put32(eocd + 12, 30);
        assert!(message(built.open()).contains("ends inside the record"));

        let mut built = build(&[stored("a", &[1; 8])]);
        let eocd = built.bytes.len() - EOCD_LEN;
        built.put16(eocd + 4, 1);
        assert!(message(built.open()).contains("several disks"));
    }

    #[test]
    fn a_comment_after_the_end_record_is_read_past() {
        let mut built = build(&[stored("a", &[1; 8])]);
        let eocd = built.bytes.len() - EOCD_LEN;
        built.put16(eocd + 20, 5);
        built.bytes.extend_from_slice(b"PK\x05\x06!");
        assert_eq!(get(&built.open().unwrap(), "a").unwrap(), [1; 8]);
    }

    /// The end record ends the archive, with its comment: bytes after it
    /// that the comment length does not cover are not a ZIP archive's end.
    #[test]
    fn bytes_past_the_end_record_are_refused() {
        let mut built = build(&[stored("a", &[1; 8])]);
        built.bytes.push(0);
        assert!(message(built.open()).contains("no ZIP end of central directory"));
    }

    #[test]
    fn names_are_utf8_when_flagged_and_code_page_437_otherwise() {
        let mut item = stored("x", b"1");
        item.name = vec![b'a', 0x80, 0xE1, 0xFF];
        let zip = build(&[item]).open().unwrap();
        assert_eq!(zip.list("").unwrap(), ["aÇß\u{a0}"]);
        assert_eq!(get(&zip, "aÇß\u{a0}").unwrap(), b"1");

        let mut item = stored("x", b"1");
        item.name = "é".as_bytes().to_vec();
        item.flags = FLAG_UTF8;
        assert_eq!(build(&[item]).open().unwrap().list("").unwrap(), ["é"]);

        let mut item = stored("x", b"1");
        item.name = vec![0xFF];
        item.flags = FLAG_UTF8;
        assert!(message(build(&[item]).open()).contains("flagged UTF-8"));
    }

    #[test]
    fn a_store_zipped_in_its_folder_is_rooted_there() {
        let zip = build(&[
            stored("air.zarr/", b""),
            stored("air.zarr/.zgroup", b"{}"),
            stored("air.zarr/t/0.0", b"c"),
        ])
        .open()
        .unwrap();
        assert_eq!(zip.root_folder(), Some("air.zarr"));
        assert_eq!(zip.list("").unwrap(), [".zgroup", "t/0.0"]);
        assert_eq!(get(&zip, "t/0.0").unwrap(), b"c");

        // A store at the root is never moved into a folder.
        let zip = build(&[stored("zarr.json", b"{}"), stored("x/zarr.json", b"{}")])
            .open()
            .unwrap();
        assert_eq!(zip.root_folder(), None);
        // Two folders, or one with no store at its root: left as they are.
        for items in [
            vec![stored("a/.zgroup", b"{}"), stored("b/.zgroup", b"{}")],
            vec![stored("a/t/.zarray", b"{}")],
        ] {
            let zip = build(&items).open().unwrap();
            assert_eq!(zip.root_folder(), None);
            assert_eq!(zip.len(), items.len());
        }
    }

    /// What Finder's Compress writes for a `.zarr` folder: the folder, its
    /// `.DS_Store`, and a `__MACOSX/` folder of `._` resource forks beside it.
    #[test]
    fn what_macos_adds_is_left_out_and_the_store_is_rooted() {
        let zip = build(&[
            stored("air.zarr/", b""),
            stored("air.zarr/.zgroup", b"{}"),
            stored("air.zarr/.DS_Store", b"Bud1"),
            stored("air.zarr/t/0.0", b"c"),
            stored("__MACOSX/", b""),
            stored("__MACOSX/air.zarr/", b""),
            stored("__MACOSX/air.zarr/._.zgroup", b"\0\x05\x16\x07"),
            stored("__MACOSX/air.zarr/t/._0.0", b"\0\x05\x16\x07"),
        ])
        .open()
        .unwrap();
        assert_eq!(zip.root_folder(), Some("air.zarr"));
        assert_eq!(zip.list("").unwrap(), [".zgroup", "t/0.0"]);
        assert_eq!(get(&zip, "t/0.0").unwrap(), b"c");

        // A store at the root keeps its root; a `.DS_Store` there is left
        // out too.
        let zip = build(&[stored("zarr.json", b"{}"), stored(".DS_Store", b"Bud1")])
            .open()
            .unwrap();
        assert_eq!(zip.list("").unwrap(), ["zarr.json"]);
    }

    /// Older .NET `ZipFile` writes `\` between folders. With no `/` anywhere
    /// it is read as one, so a chunk is found under its key.
    #[test]
    fn backslash_names_are_read_with_slashes() {
        let zip = build(&[
            stored(".zgroup", b"{}"),
            stored("t\\.zarray", b"{}"),
            stored("t\\0.0", b"c"),
        ])
        .open()
        .unwrap();
        assert_eq!(zip.list("").unwrap(), [".zgroup", "t/.zarray", "t/0.0"]);
        assert_eq!(get(&zip, "t/0.0").unwrap(), b"c");
        // One finding says so, naming the first such name and how it is read
        // (#2338).
        let found = zip.findings();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].rule().id(), "zip.name.separator");
        assert_eq!(
            (found[0].found(), found[0].used()),
            (Some("t\\\\.zarray"), Some("t/.zarray"))
        );
        // Escaped as a quoted name is, so the backslash reads as itself and
        // a control character shows (#2408).
        // Its object is the store key the entry is read under, as every
        // other finding of a store names one (#2370).
        assert_eq!(found[0].object(), Some("t/.zarray"));
        // And a store zipped inside its folder that way is rooted there, the
        // finding naming the name as the archive has it.
        let zip = build(&[stored("air.zarr\\.zgroup", b"{}")]).open().unwrap();
        assert_eq!(zip.root_folder(), Some("air.zarr"));
        assert_eq!(zip.findings()[0].used(), Some("air.zarr/.zgroup"));
        assert_eq!(zip.findings()[0].found(), Some("air.zarr\\\\.zgroup"));
        let zip = build(&[stored("a\nb\\.zgroup", b"{}")]).open().unwrap();
        assert_eq!(
            (zip.findings()[0].found(), zip.findings()[0].used()),
            (Some("a\\nb\\\\.zgroup"), Some("a\\nb/.zgroup"))
        );
        assert_eq!(zip.findings()[0].object(), Some(".zgroup"));
        // A name with no backslash is no finding.
        let zip = build(&[stored("air.zarr/.zgroup", b"{}")]).open().unwrap();
        assert!(zip.findings().is_empty());
    }

    /// A resource fork whose name holds a backslash is macOS's, so it does
    /// not make the store's `/` names look mixed.
    #[test]
    fn a_backslash_under_macosx_does_not_refuse_the_store() {
        let zip = build(&[
            stored("air.zarr/.zgroup", b"{}"),
            stored("air.zarr/t/0.0", b"c"),
            stored("__MACOSX/air.zarr/._odd\\name", b"\0\x05\x16\x07"),
        ])
        .open()
        .unwrap();
        assert_eq!(zip.root_folder(), Some("air.zarr"));
        assert_eq!(zip.list("").unwrap(), [".zgroup", "t/0.0"]);
    }

    #[test]
    fn an_archive_mixing_slashes_and_backslashes_is_refused() {
        let built = build(&[stored("t/.zarray", b"{}"), stored("t\\0.0", b"c")]);
        let err = message(built.open());
        assert!(
            err.contains("backslash") && err.contains("t\\\\0.0"),
            "{err}"
        );
    }

    #[test]
    fn an_empty_archive_is_empty() {
        let zip = build(&[]).open().unwrap();
        assert!(zip.is_empty());
        assert!(zip.list("").unwrap().is_empty());
    }

    #[test]
    fn method_names_follow_appnote() {
        assert_eq!(method_name(9), "Deflate64");
        assert_eq!(method_name(93), "Zstandard");
        assert_eq!(method_name(7), "not one APPNOTE defines");
    }
}
