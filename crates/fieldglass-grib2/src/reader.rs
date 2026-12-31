use crate::bms::{
    BMS_INDICATOR_NONE, BMS_INDICATOR_OFFSET, BMS_INDICATOR_PRESENT, BMS_INDICATOR_PREVIOUS,
    BMS_SECTION_NUMBER, bitmap_short, parse_bit_map_with_header,
};
use crate::code_table::Tables;
use crate::drs::{
    DRS_SECTION_NUMBER, DataRepresentationSection, parse_data_representation_with_header,
};
use crate::ds::{
    DS_SECTION_NUMBER, decode_jpeg2000_level, decode_jpeg2000_reduced, decode_values,
    fixed_width_values_held, jpeg2000_prefix_level, parse_data_section_body,
    undo_second_order_boustrophedonic, values_short,
};
use crate::gds::{
    GDS_SECTION_NUMBER, GridDefinitionSection, GridTemplate, HealpixTemplate, ListChecks,
    SCAN_ALTERNATE_ROWS, SCAN_J_CONSECUTIVE, UnstructuredTemplate,
    parse_grid_definition_with_header, undo_alternate_reduced_rows, undo_alternate_rows,
};
use crate::ids::{IDS_SECTION_NUMBER, IdentificationSection, parse_identification_with_header};
use crate::is::{
    END_SECTION_LEN, GRIB2_EDITION, INDICATOR_SECTION_LEN, IndicatorSection, parse_indicator,
};
use crate::lus::{LUS_SECTION_NUMBER, parse_local_use_with_header};
use crate::pds::{
    PDS_SECTION_NUMBER, ProductDefinitionSection, parse_product_definition_with_header,
};
use crate::reduced_resolution::{RasterOptions, ReducedRaster};
use crate::rules::{self, FindingStore};
use crate::section::{SECTION_HEADER_LEN, SectionHeader, parse_section_header};
use crate::spectral::{
    BiFourierCoefficients, SpectralCoefficients, decode_bifourier, decode_spectral_complex,
    decode_spectral_simple, spectral_counts_disagree,
};
use fieldglass_core::bytes::{
    ByteRange, ByteSource, FileCursor, find_forward, read_at, read_exact, read_head,
};
use fieldglass_core::error::counted;
use fieldglass_core::sht::SpectralTruncation;
use fieldglass_core::{
    FieldglassError, FieldglassErrorLocation, Finding, GlobalGrid, GridGeometry, ReaderAction,
    StoredRuns, SynthesizedField,
};
use std::borrow::Cow;
use std::cell::RefCell;
use std::sync::{Arc, Mutex};

/// Hard cap on `ni · nj` for `decode_message_values`.
///
/// [`fieldglass_core::MAX_FIELD_POINTS`], which every reader that materializes
/// one field refers to. This used to be `200_000_000` under a doc comment
/// saying it matched the GRIB1 reader's cap, which it did not: a field between
/// 67 M and 200 M points was accepted by this edition and refused by the other
/// (#707). Now it cannot disagree.
const MAX_GRID_POINTS: usize = fieldglass_core::MAX_FIELD_POINTS;

/// Parsed metadata for one field of a GRIB2 message: one entry of a
/// [`Grib2Reader`]. Surfaces §0–§5 inline (the fixed-size fields); §6 (BMS)
/// and §7 (DS) live behind byte ranges so the reader doesn't eagerly decode
/// payloads.
///
/// **One entry per field, not per message** (#1840). WMO FM 92 GRIB code
/// form, Note 4, lets a message repeat sections 2 to 7, 3 to 7 or 4 to 7 before its
/// end section, each repeat a further field, and a section a repeat leaves out
/// stays in effect from the last one seen. So every entry carries the §2, §3,
/// §4 and §5 that apply to its field, and the §6 whose bitmap applies (see
/// [`bms_range`](Self::bms_range)). The fields of one message share
/// [`byte_offset`](Self::byte_offset), [`is`](Self::is) and
/// [`ids`](Self::ids), and [`field_in_message`](Self::field_in_message) tells
/// them apart. NCEP writes this shape: RAP's U and V winds at a level are two
/// fields of one message, which wgrib2 lists as `N.1` and `N.2`.
///
/// The offsets are `u64` because they address a file, not a buffer: a
/// [`Grib2Reader`] over a [`ByteSource`] may be reading one far larger than a
/// 32-bit `usize` can index (#697).
#[derive(Debug, Clone)]
pub struct Grib2Message {
    /// Zero-based index of this entry within the reader, which is what every
    /// decode method takes. Its position among the file's fields for a scanned
    /// reader, and among the one message's fields, from `0`, for one built by
    /// [`Grib2Reader::from_message_at`].
    pub(crate) message_index: usize,
    /// Which field of its message this entry is, counting from 1: the `k` of
    /// wgrib2's `N.k` (#1840). `1` for a message that carries one field.
    pub(crate) field_in_message: u32,
    /// Byte offset of the start of this message ("GRIB" magic) within the file.
    /// Every field of one message has the same.
    pub(crate) byte_offset: u64,
    /// Parsed Indicator Section (Section 0).
    pub(crate) is: IndicatorSection,
    /// Parsed Identification Section (Section 1) — required in every message.
    pub(crate) ids: IdentificationSection,
    /// Byte range of the Local Use Section (Section 2) within the file that
    /// applies to this field, if any: the last one seen in the message up to
    /// this field. The section is optional per WMO spec.
    pub(crate) lus_range: Option<ByteRange>,
    /// Parsed Grid Definition Section (Section 3) — required by spec. The
    /// last one seen in the message up to this field.
    ///
    /// Shared, not copied: every field a §3 applies to holds the same `Arc`, so
    /// a message that repeats sections 4 to 7 many times after a large §3 (a
    /// reduced grid's `PL` list can be megabytes) costs a pointer per field,
    /// not a copy of the grid (#1840).
    pub(crate) gds: Arc<GridDefinitionSection>,
    /// Parsed Product Definition Section (Section 4) — required by spec.
    pub(crate) pds: ProductDefinitionSection,
    /// Parsed Data Representation Section (Section 5) — required by spec.
    pub(crate) drs: DataRepresentationSection,
    /// Where that §5 starts in the file, for a finding about it.
    pub(crate) drs_offset: u64,
    /// Byte range of the Bit-Map Section (Section 6) whose bitmap applies to
    /// this field; see [`Self::bms_range`] for indicator 254.
    pub(crate) bms_range: ByteRange,
    /// Byte range of the Data Section (Section 7) within the file.
    pub(crate) ds_range: ByteRange,
    /// Whether the message carries more than one field, which an error
    /// location names the field for.
    multi_field: bool,
}

/// Which geographic coordinate a message's values are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum UnstructuredAxis {
    /// Geographical latitude, degrees north (Code Table 4.2, 0/191/1).
    Latitude,
    /// Geographical longitude, degrees east (Code Table 4.2, 0/191/2).
    Longitude,
}

/// A message whose values are one coordinate of the points of an unstructured
/// grid: what [`Grib2Message::unstructured_coordinate`] reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct UnstructuredCoordinate {
    /// Which coordinate the values are.
    pub axis: UnstructuredAxis,
    /// The grid, and the point set within it, whose points they place.
    pub grid: UnstructuredTemplate,
}

impl Grib2Message {
    /// Zero-based index of this entry within the reader, which is what every
    /// decode method takes. Its position among the file's fields for a scanned
    /// reader, and among the one message's fields, from `0`, for one built by
    /// [`Grib2Reader::from_message_at`].
    #[must_use]
    pub fn message_index(&self) -> usize {
        self.message_index
    }

    /// Which field of its message this entry is, counting from 1: the `k` of
    /// wgrib2's `N.k` (#1840). `1` for a message that carries one field.
    #[must_use]
    pub fn field_in_message(&self) -> u32 {
        self.field_in_message
    }

    /// Byte offset of the start of this message ("GRIB" magic) within the
    /// file. Every field of one message has the same.
    #[must_use]
    pub fn byte_offset(&self) -> u64 {
        self.byte_offset
    }

    /// The Indicator Section (Section 0).
    #[must_use]
    pub fn is(&self) -> &IndicatorSection {
        &self.is
    }

    /// The Identification Section (Section 1), which every message has.
    #[must_use]
    pub fn ids(&self) -> &IdentificationSection {
        &self.ids
    }

    /// Byte range of the Local Use Section (Section 2) that applies to this
    /// field, if any: the last one seen in the message up to this field. The
    /// section is optional per WMO spec.
    #[must_use]
    pub fn lus_range(&self) -> Option<ByteRange> {
        self.lus_range
    }

    /// The Grid Definition Section (Section 3) that applies to this field: the
    /// last one seen in the message up to it.
    ///
    /// Shared, not copied: the fields one §3 applies to return the same
    /// section, so a message that repeats sections 4 to 7 many times after a
    /// large §3 (a reduced grid's `PL` list can be megabytes) holds the grid
    /// once (#1840).
    #[must_use]
    pub fn gds(&self) -> &GridDefinitionSection {
        &self.gds
    }

    /// Why this field's grid cannot be placed, or `None` when it can or the
    /// grid is not one that refuses placement. Today that is a HEALPix grid
    /// ([`HealpixTemplate::placement_refusal`](crate::HealpixTemplate::placement_refusal)),
    /// answered for the tables edition this message's §1 states: a value that
    /// edition may define, reserved in the one this build knows, is
    /// [`FieldglassError::UnsupportedSection`] rather than damage (#1061).
    ///
    /// The refusal is located at this field's §3, so an error built from it
    /// says where the statement is, as one from the open does.
    #[must_use]
    pub fn placement_refusal(&self) -> Option<FieldglassError> {
        match &self.gds.template {
            GridTemplate::Healpix(t) => t
                .placement_refusal_in(self.tables())
                .map(|e| rules::located(e, self.grid_location())),
            _ => None,
        }
    }

    /// The Product Definition Section (Section 4).
    #[must_use]
    pub fn pds(&self) -> &ProductDefinitionSection {
        &self.pds
    }

    /// The Data Representation Section (Section 5).
    #[must_use]
    pub fn drs(&self) -> &DataRepresentationSection {
        &self.drs
    }

    /// Byte range of the Bit-Map Section (Section 6) whose bitmap applies to
    /// this field. Required by spec; presence of an inline bitmap is signaled
    /// by §6's own indicator byte (0=inline, 255=none).
    ///
    /// Usually the field's own §6. When that says indicator 254, "a bit map
    /// previously defined in the same GRIB message applies" (Code Table 6.0),
    /// it is the §6 that defined it: the last one earlier in the message that
    /// carried a bitmap, on a grid of the same point count. A §6 of 255
    /// defines none, so a 254 after it reaches past it. A 254 with no such
    /// section before it keeps its own range, and decoding refuses it as a
    /// damaged message, [`FieldglassError::Parse`] by its [`kind`](FieldglassError::kind) (`decode` through the
    /// `fieldglass` crate), since Code Table 6.0 gives it nothing to point at.
    #[must_use]
    pub fn bms_range(&self) -> ByteRange {
        self.bms_range
    }

    /// Whether the bit map that applies to this field is not in its own §6:
    /// a §6 of indicator 254 pointing at an earlier one
    /// ([`bms_range`](Self::bms_range)). Such a field holds a few bytes of
    /// its own for a bit map of every point, so work over that bit map is
    /// not paid for by the field's own bytes. `false` for a 254 with no
    /// earlier bit map to point at, which keeps its own §6.
    #[must_use]
    pub fn reuses_a_bitmap(&self) -> bool {
        self.bms_range.start.saturating_add(self.bms_range.len) != self.ds_range.start
    }

    /// Byte range of the Data Section (Section 7) within the file.
    #[must_use]
    pub fn ds_range(&self) -> ByteRange {
        self.ds_range
    }

    /// The coordinate this message's values are, when it is one of an
    /// unstructured grid's coordinate fields: `Some` for a §3.101 message of
    /// parameter 0/191/1 (geographical latitude) or 0/191/2 (geographical
    /// longitude) in WMO Code Table 4.2, `None` for anything else.
    ///
    /// DWD publishes ICON's cell centers this way, as the CLAT and CLON
    /// messages beside every field (ADR-0019). Value `k` of such a message is
    /// the latitude or longitude of point `k` of the point set
    /// [`UnstructuredCoordinate::grid`] names, so a field on the same grid,
    /// reference number and point count is placed by it. Matching a field to
    /// its coordinates is the caller's work; this says only what the message
    /// is.
    pub fn unstructured_coordinate(&self) -> Option<UnstructuredCoordinate> {
        let GridTemplate::Unstructured(grid) = self.gds.template else {
            return None;
        };
        let common = self.pds.common()?;
        if self.is.discipline != 0 || common.parameter_category != 191 {
            return None;
        }
        let axis = match common.parameter_number {
            1 => UnstructuredAxis::Latitude,
            2 => UnstructuredAxis::Longitude,
            _ => return None,
        };
        Some(UnstructuredCoordinate { axis, grid })
    }

    /// The WMO tables edition §1 says this message follows, which decides
    /// whether a reserved code-table value is damage (#1061).
    fn tables(&self) -> Tables {
        Tables::of(self.ids.master_tables_version)
    }

    /// Which entry this is, and for a field of a message that carries several,
    /// which field (#1072, #1840). Its `Display` is how an error names the
    /// entry: `message 3`, or `entry 3 (field 2 of its message)`.
    fn entry_location(&self) -> FieldglassErrorLocation {
        let at = FieldglassErrorLocation::message(self.message_index);
        if self.multi_field {
            at.in_field(self.field_in_message)
        } else {
            at
        }
    }

    /// Where §6 is, for an error about the bitmap (#1072).
    fn bitmap_location(&self) -> FieldglassErrorLocation {
        let mut at = FieldglassErrorLocation::section(BMS_SECTION_NUMBER, self.bms_range.start);
        at.fill_from(&self.entry_location());
        at
    }

    /// Where §3 is, for an error about the grid's points.
    fn grid_location(&self) -> FieldglassErrorLocation {
        let mut at = FieldglassErrorLocation::section(GDS_SECTION_NUMBER, self.gds.section_offset);
        at.fill_from(&self.entry_location());
        at
    }

    /// `e`, a refusal of §7's data, at §7 and naming §7's general rule,
    /// `grib2.data.other`, when its check named none.
    ///
    /// A code-table value the decode refuses is in §5's template (Code
    /// Tables 5.4 to 5.7) or §3's (3.25), and the refusal names which: it is
    /// placed there, where the value is. A matrix past the cell cap is placed
    /// at §5 too, whose `NR` and `NC` size it (#2572), and a spectral field
    /// past its truncation or bi-Fourier cap at §3, whose truncation sizes it
    /// (#2607).
    fn data_refusal(&self, e: FieldglassError) -> FieldglassError {
        let is =
            |rule: &'static fieldglass_core::Rule| e.rule().is_some_and(|r| std::ptr::eq(r, rule));
        let at_grid = is(&rules::TRUNCATION_LIMIT) || is(&rules::BIFOURIER_LIMIT);
        if at_grid || is(&rules::CODE_TABLE) || is(&rules::MATRIX_CELL_LIMIT) {
            let mut place =
                if at_grid || e.location().and_then(|l| l.section) == Some(GDS_SECTION_NUMBER) {
                    FieldglassErrorLocation::section(GDS_SECTION_NUMBER, self.gds.section_offset)
                        .with_template(GDS_SECTION_NUMBER, self.gds.template_number)
                } else {
                    FieldglassErrorLocation::section(DRS_SECTION_NUMBER, self.drs_offset)
                        .with_template(DRS_SECTION_NUMBER, self.drs.template_number)
                };
            place.fill_from(&self.entry_location());
            return rules::located(e, place);
        }
        rules::in_section(e, DS_SECTION_NUMBER, self.ds_range.start).at(self.data_location())
    }

    /// `e`, a refusal of the bit map, at the §6 that applies and naming the
    /// general section rule, `grib2.section.other`, when its check named
    /// none.
    fn bitmap_refusal(&self, e: FieldglassError) -> FieldglassError {
        rules::in_section(e, BMS_SECTION_NUMBER, self.bms_range.start).at(self.bitmap_location())
    }

    /// Where §7 is, and the §5 template its data is packed by, for an error
    /// about the data (#1072).
    fn data_location(&self) -> FieldglassErrorLocation {
        let mut at = FieldglassErrorLocation::section(DS_SECTION_NUMBER, self.ds_range.start)
            .with_template(DRS_SECTION_NUMBER, self.drs.template_number);
        at.fill_from(&self.entry_location());
        at
    }
}

/// Whether this grid stores meridians rather than parallels — §3 Flag Table
/// 3.4 bit 3, `jPointsAreConsecutive`.
///
/// A grid template that states no scanning mode at all — spherical harmonics
/// and bi-Fourier, whose coefficients are not a grid — is row-major by default,
/// which is also the answer that leaves every other layout alone. (HEALPix does
/// state one; it is the absent `dimensions()` that keeps its pixel list out of
/// both callers.) Mirrors `fieldglass_grib1::reader`'s namesake.
fn j_consecutive(gds: &GridDefinitionSection) -> bool {
    gds.scanning_mode()
        .is_some_and(|sm| sm & SCAN_J_CONSECUTIVE != 0)
}

/// Whether a decode fills in the values of a field that
/// [`Grib2Reader::validate`] checks without them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fill {
    /// Every field's values.
    Always,
    /// Only the values a check needs: none for a constant field, and none
    /// for a complex-packed one (5.2, 5.3) whose groups hold, both of which
    /// are [`Checked::WithoutValues`]. A complex field whose groups do not
    /// hold is [`Checked::NeedsValues`], so that its refusal comes from its
    /// decode, once the budget has room for that.
    ForChecks,
}

/// [`GridDefinitionSection::list_checks`] for the §3 last asked about, so
/// that the fields sharing one §3, which hold the same `Arc` and follow one
/// another, walk its list once between them (#2312).
#[derive(Default)]
struct SharedLists {
    last: RefCell<Option<(Arc<GridDefinitionSection>, Option<ListChecks>)>>,
}

impl SharedLists {
    /// The list checks of `gds`, walked only when it is not the §3 asked
    /// about last.
    fn of(&self, gds: &Arc<GridDefinitionSection>) -> Option<ListChecks> {
        let mut last = self.last.borrow_mut();
        if let Some((seen, checks)) = last.as_ref()
            && Arc::ptr_eq(seen, gds)
        {
            return *checks;
        }
        let checks = gds.list_checks();
        *last = Some((Arc::clone(gds), checks));
        checks
    }
}

/// What [`Grib2Reader::values_or_constant`] made of a field.
#[derive(Debug)]
enum Checked {
    /// Its values.
    Values(Vec<Option<f64>>),
    /// Every check its decode makes passed, and its values were not filled
    /// in.
    WithoutValues,
    /// A complex field whose groups do not hold: its decode refuses it, and
    /// has not run.
    NeedsValues,
}

/// What [`Grib2Reader::decode_any`] did with an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Decoded {
    /// Decoded it, to this many values.
    Values(u64),
    /// Checked it without filling in its values.
    WithoutValues,
    /// Left it for its decode, as [`Checked::NeedsValues`].
    NeedsValues,
}

/// Refuse a grid that alternates its rows *and* stores columns.
///
/// §3 Flag Table 3.4 bit 3 makes the stored run a column, so the reversal bit 4
/// asks for is not a contiguous slice of the decoded field and the row flips
/// below — uniform or ragged, both of which assume the run is a row — would
/// silently scramble it. Called only where one of them is about to be applied,
/// so a grid with no rows to reorder is not caught by it.
///
/// **Refused rather than unrepresentable.** Since #602 the pieces to decode it
/// exist: eccodes' `pointer_to_data` computes
/// `out[j][i] = data[(j odd ? nx-1-i : i)·ny + j]`, which is
/// [`fieldglass_core::transpose_j_consecutive`] followed by
/// [`undo_alternate_rows`] — the two calls this file already makes, in that
/// order. Composing them would mean moving the alternate-row undo out of
/// [`Grib2Reader::decode_message_values`] and into
/// [`Grib2Reader::decode_message_raster`], which changes what the stored-order
/// method returns for every alternate-row message in the corpus. No message
/// setting both bits is known in the wild, and no oracle for one exists here,
/// so the combination stays refused until one turns up to check against. The
/// alternative (returning the field with every other row backwards, which is
/// what the napi layer used to do) is the one outcome a caller cannot detect.
fn reject_j_consecutive(scanning_mode: u8) -> Result<(), FieldglassError> {
    if scanning_mode & SCAN_J_CONSECUTIVE == 0 {
        return Ok(());
    }
    Err(FieldglassError::UnsupportedSection(format!(
        "scanning mode {scanning_mode} sets both alternate-row scanning (§3 Flag Table 3.4 \
         bit 4) and j-consecutive point order (bit 3); this decoder regularizes each on its \
         own but not the two together"
    )))
}

/// Which rasterless family a message is, and what its arm of the resolve seam
/// needs — see [`Grib2Reader::synthesis_family`].
///
/// Private: the *grid* is the public answer ([`Grib2Reader::synthesis_grid`]),
/// and a host that could match on the family would be holding the rule this
/// exists to keep in one place.
#[derive(Debug, Clone, Copy)]
enum Synthesis {
    /// §3.50 spherical-harmonic, carrying the truncation its grid comes from.
    Spectral(u32),
    /// §3.150 HEALPix, carrying the template the resample reads `Nside` and the
    /// ordering off.
    Healpix(HealpixTemplate),
}

/// A decoded `grid_simple_matrix` field (template 5.1, `matrixBitmapsPresent =
/// 1`): an `NR × NC` matrix at every grid point. `values` is `ni·nj·nr·nc` long,
/// grid-point major (scan order) with each point's `nr·nc` matrix cells stored
/// consecutively; `None` marks a bitmap-masked cell or absent grid point.
/// Mirrors GRIB1's `MatrixField`.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct MatrixField {
    /// Grid width `Ni`.
    pub ni: usize,
    /// Grid height `Nj`.
    pub nj: usize,
    /// First matrix dimension.
    pub nr: usize,
    /// Second matrix dimension.
    pub nc: usize,
    /// Flattened matrix values — see the type docs for the layout.
    pub values: Vec<Option<f64>>,
}

/// Top-level reader for a GRIB2 file: where its bytes come from, and a
/// per-message metadata vector populated by scanning them.
///
/// The bytes are read through a [`ByteSource`] ([ADR-0005], #697), so the same
/// reader runs over a buffer, over ranges a host has already fetched, or over
/// a transport. `S` defaults to `Vec<u8>`, which is what
/// [`from_bytes`](Self::from_bytes) builds and what every caller that holds the
/// whole file already has. Mirrors `fieldglass_grib1::Grib1Reader`.
///
/// Every decode entry point resolves the sections it reads — §7, and §6 where
/// the bitmap matters — prefetches them in one batch, and reads exactly those.
/// The scan that finds the messages reads in growing windows rather than a byte
/// at a time; see [`from_source`](Self::from_source).
///
/// [ADR-0005]: https://github.com/openfieldglass/fieldglass/blob/master/docs/decisions/0005-byte-access-and-the-remote-seam.md
// No `Clone` and no `PartialEq`, deliberately (#556). By default this owns
// the whole file buffer, so a derived `Clone` would duplicate it silently at a
// call site that reads like a cheap copy, and two readers over identical bytes
// are not a comparison anyone needs to make. It is a handle, not a value.
#[derive(Debug)]
pub struct Grib2Reader<S = Vec<u8>> {
    source: S,
    /// Every message in the file, in the order they appear in it.
    pub(crate) messages: Vec<Grib2Message>,
    /// What the reader repaired or read past, on open and in the decodes made
    /// since (ADR-0022): [`findings`](Self::findings).
    pub(crate) findings: Mutex<FindingStore>,
}

impl Grib2Reader<Vec<u8>> {
    /// Parse a GRIB2 file from raw bytes, scanning for all messages by
    /// walking IS total-length offsets. See [`from_source`](Self::from_source).
    pub fn from_bytes(data: Vec<u8>) -> Result<Self, FieldglassError> {
        Self::from_source(data)
    }
}

impl<S: ByteSource> Grib2Reader<S> {
    /// Scan `source` for every GRIB2 message in it, walking IS total-length
    /// offsets. Mirrors the GRIB1 reader's boundary-walking shape.
    ///
    /// Anything that is not the start of an edition-2 message — leading
    /// garbage, a GRIB1 message, the letters `GRIB` inside a payload — is
    /// stepped over one byte at a time, exactly as a buffer scan would. The
    /// bytes behind that search come in growing windows (see
    /// [`fieldglass_core::bytes::find_forward`]), so skipping costs a handful
    /// of reads rather than one per byte. Each message found then costs a few
    /// more: its indicator, its trailing `7777`, and a window over §1–§5 and
    /// the §6 and §7 headers. §6's bitmap and §7's data are not read.
    ///
    /// Discovery is still a chain — message `N + 1` starts where message `N`'s
    /// length says — which is ADR-0005's reason GRIB answers "which bytes?"
    /// with a sidecar index rather than a scan. For that case see
    /// [`from_message_at`](Self::from_message_at).
    pub fn from_source(source: S) -> Result<Self, FieldglassError> {
        Self::from_source_starting_at(source, 0)
    }

    /// [`from_source`](Self::from_source), with the scan starting at byte
    /// `start`: the bytes before it are not looked at, so a `GRIB` among
    /// them is not read and names no edition. They are still bytes outside
    /// any message, and [`findings`](Self::findings) lists them with the
    /// bytes up to the first message, as it lists the bytes before a
    /// message from byte 0. Message offsets are still the file's.
    ///
    /// For a host that knows where the first message starts from something
    /// other than the scan, such as
    /// [`Detection::message_start`](fieldglass_core::Detection::message_start)
    /// after the bytes before it were read past as a repair (#2265). A
    /// `start` at or past the end of the source finds no message.
    pub fn from_source_starting_at(source: S, start: u64) -> Result<Self, FieldglassError> {
        let mut store = FindingStore::default();
        let messages = scan_messages(&source, start, &mut store, false)?;
        Ok(Self::with_findings(source, messages, store))
    }

    /// A reader of `messages` in `source`, holding what the scan found.
    pub(crate) fn with_findings(
        source: S,
        messages: Vec<Grib2Message>,
        store: FindingStore,
    ) -> Self {
        Self {
            source,
            messages,
            findings: Mutex::new(store),
        }
    }

    /// What the reader found wrong in the file and read anyway, each a
    /// [`Finding`] naming the rule it broke ([`RULES`](crate::RULES)), in
    /// the order it met them (ADR-0022, #2004).
    ///
    /// First the scan's, from open: bytes outside any message, a template
    /// number its code table reserves, §5's count of values where no bit map
    /// applies, and a §7 that runs over the `7777`. Then those of the decodes
    /// made since, once per entry however often it was decoded: §5's count of
    /// values against the points a bit map sets. A refusal is not here: the
    /// open or the decode returned it as an error.
    /// [`validate`](Self::validate) reports every message's refusals as well,
    /// and decodes each field, up to its budget.
    ///
    /// At most [`FINDINGS_PER_RULE`](fieldglass_core::FINDINGS_PER_RULE) of a
    /// rule; the last of those counts the rest in [`Finding::unlisted`].
    pub fn findings(&self) -> Vec<Finding> {
        self.store().findings()
    }

    /// The findings store, through a poisoned lock as well: a panic in
    /// another thread's decode leaves the findings it recorded valid.
    pub(crate) fn store(&self) -> std::sync::MutexGuard<'_, FindingStore> {
        self.findings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Validate every message in `source`: what
    /// [`from_source`](Self::from_source) checks, continued past a message it
    /// refuses, and a decode of each field, up to a budget (ADR-0022
    /// decisions 4 and 6, #2004, #2267).
    ///
    /// The checks are the reader's own, so the rules this reports are the
    /// rules the reader enforces. A message the scan refuses is one `fatal`
    /// finding, and the scan goes on at the message's end when its `7777` is
    /// where its length says, or else searches on from its second byte for
    /// the next `GRIB`, and the finding says where that led: the letters
    /// `GRIB` inside packed data can be found that way. A field whose decode
    /// the reader refuses is one `fatal` finding. A template this build does
    /// not decode is not a finding, since the file breaks no rule, and nor
    /// is a HEALPix grid stated some way this build does not place, such as
    /// an ordering Code Table 3.12 leaves to local use: its message is read
    /// and its sections checked, and only placing the grid is refused
    /// (#2279). Should a section ever state something the scan cannot read
    /// past, that message is stepped over to its end with no finding, as a
    /// refused message is, and gives no entry (#2266). With them
    /// come the repairs and oddities [`findings`](Self::findings) lists, from
    /// the scan and from the decode of each field.
    ///
    /// The decodes have a budget, so that a small file cannot make a
    /// validation decode without end (#2267). The budget is this reader's,
    /// and a release may change it: today 64 points for each byte of
    /// `source`, or 67,108,864 when that is more, which is one field of the
    /// most a session decodes. The fields are checked in turn while the
    /// points they count add up to no more than the budget. A field counts
    /// at the larger of §3's number of data points and §5's number of
    /// values, capped at the points of the largest field a session decodes,
    /// whether it decodes or is refused, or at the values it decoded to when
    /// those are more. So the field that takes the count past the budget can
    /// be one whose sections understate it, decoded whole. The first field
    /// that would take the count past the budget gets a
    /// `fieldglass.grib2.validation-budget` finding at its §7, and from it
    /// on no field's values are decoded or checked. Those fields
    /// still get the placement check a session makes before their values,
    /// and the scan has read every message's sections.
    ///
    /// Two kinds of field are checked without filling in their values, and
    /// count at the work that check does instead. A constant field counts at
    /// nothing: one whose §5 gives its one value, at 0 bits a value in
    /// simple, matrix, logarithmic, JPEG 2000, PNG or CCSDS packing, or in no
    /// groups in complex or second-order packing. A field in complex packing
    /// (5.2) or complex packing with spatial differencing (5.3) counts at its
    /// number of groups, at most its points (#2314): its check reads each
    /// group's width and length and nothing for each point, since a group 0
    /// bits wide has nothing to unpack and every other group's offsets need
    /// only fit §7. Nothing a complex field's decode refuses depends on its
    /// values: the inverse spatial differencing refuses only an order Code
    /// Table 5.6 does not define, which §5's check has refused already, so
    /// it does not run. Either kind of field gets every check its decode
    /// makes. A complex field whose groups do not hold is decoded, so that
    /// it is refused as its decode refuses it, and counts at its points: it
    /// is checked only while those fit the budget.
    ///
    /// Those checks still unpack a field's bit map, one bit a point. A bit map
    /// in the field's own §6 is paid for by its own bytes, at most 8 points a
    /// byte, well inside the 64 a byte the budget allows today. One that §6
    /// indicator 254 reuses from an earlier field is not, so a field with a
    /// reused bit map counts at its points like any other. So does any field
    /// count at least at the rows of its grid's list of points per row, which
    /// a §3 shared by repeated fields does not pay for. The checks walk that
    /// list once for each §3, however many fields share it (#2312), so for
    /// every field but the first the count is a guard rather than work done.
    /// A reused bit map and that list are all a check reads that is not the
    /// field's own: §2 and §4's coordinate values are not read, and no other
    /// grid template's checks depend on its size. So a file of mostly
    /// constant or complex-packed fields, as NCEP writes a forecast of one
    /// parameter, is validated whole, while a file of many fields that do
    /// decode, or of complex fields that state as many groups as points, can
    /// reach the budget.
    ///
    /// The budget finding is not `fatal`, and a validation that gives it is
    /// incomplete: the list is clean only when it holds no `fatal` finding
    /// and no `fieldglass.grib2.validation-budget` finding.
    ///
    /// A call canceled through [`fieldglass_core::cancel`] stops between one
    /// field and the next, as well as inside a decode.
    ///
    /// In the order of the reader's passes, not of file position: the scan's
    /// findings first, then each field's decode in turn, its repairs and then
    /// its refusal. At most
    /// [`FINDINGS_PER_RULE`](fieldglass_core::FINDINGS_PER_RULE) of a rule's
    /// refusals, and as many of its other findings, so a refusal is never
    /// lost behind repairs of its rule. An empty list means no check the
    /// reader makes on open, in placing a HEALPix grid, or in decoding a
    /// field failed. The grid geometry a host
    /// builds afterward is not built here, so what it declines is not
    /// reported: a Gaussian band whose rows sit on no Gaussian latitude, and
    /// Earth axes that describe no body.
    ///
    /// A finding's `message_index` counts the entries read. A refused
    /// message's finding names the entry its failing field would have been,
    /// as the error a normal open returns does: the index the next entry
    /// read takes, plus one for each field of the message before the one
    /// that failed, with
    /// [`field_in_message`](fieldglass_core::FieldglassErrorLocation::field_in_message)
    /// naming which. Its `byte_offset` tells it from the entry read there.
    ///
    /// The scan starts at byte 0, as [`from_source`](Self::from_source)'s
    /// does, so a `GRIB` before the first whole message is read as one. A
    /// host that opens a file past bytes it reads as a repair, as
    /// `fieldglass::Session::open` does, starts its reader at the message it
    /// found; [`validate_starting_at`](Self::validate_starting_at) validates
    /// what that reader reads (#2326).
    ///
    /// # Errors
    ///
    /// A failure of the source rather than of the file:
    /// [`FieldglassError::ShortRead`], [`FieldglassError::Io`],
    /// [`FieldglassError::NotFetched`] or [`FieldglassError::Canceled`]. A
    /// broken file is reported as findings, never as an error, and a message
    /// or field this build does not read is never an error either.
    pub fn validate(source: S) -> Result<Vec<Finding>, FieldglassError> {
        Self::validate_starting_at(source, 0)
    }

    /// [`validate`](Self::validate), with the scan starting at byte `start`,
    /// as [`from_source_starting_at`](Self::from_source_starting_at)'s does:
    /// the bytes before it are not searched, so a `GRIB` among them is
    /// neither read nor refused. They are still bytes outside any message,
    /// and the finding for them covers them with the bytes up to the first
    /// message. Message offsets are still the file's, and the budget is
    /// still sized by the whole of `source`. A `start` at or past the end of
    /// the source finds no message.
    ///
    /// # Errors
    ///
    /// As [`validate`](Self::validate).
    pub fn validate_starting_at(source: S, start: u64) -> Result<Vec<Finding>, FieldglassError> {
        let budget = validation_budget(source.size());
        Self::validate_filling(source, start, budget, Fill::ForChecks)
    }

    /// [`validate`](Self::validate), decoding values within `budget`
    /// points: a test's budget can be smaller than any file's.
    #[cfg(test)]
    fn validate_within(source: S, budget: u64) -> Result<Vec<Finding>, FieldglassError> {
        Self::validate_filling(source, 0, budget, Fill::ForChecks)
    }

    /// [`validate_starting_at`](Self::validate_starting_at), decoding
    /// values within `budget` points and filling in the values `fill` says
    /// to: [`Fill::Always`] is a test's, which decodes every
    /// field whole, to show that checking some without their values finds
    /// the same. The scan starts at `start`.
    fn validate_filling(
        source: S,
        start: u64,
        budget: u64,
        fill: Fill,
    ) -> Result<Vec<Finding>, FieldglassError> {
        let mut store = FindingStore::default();
        let messages = scan_messages(&source, start, &mut store, true)?;
        let reader = Self::with_findings(source, messages, store);
        // The points the fields tried so far are counted at, and whether the
        // budget stopped the decodes.
        let mut spent: u64 = 0;
        let mut stopped = false;
        let count = reader.messages.len();
        let lists = SharedLists::default();
        // Stop the decodes at entry `index`, which would count `more`.
        let stop = |index: usize, spent: u64, more: u64| {
            let msg = &reader.messages[index];
            reader
                .store()
                .keep(budget_finding(msg, spent, more, budget, count - index));
        };
        // Keep a refusal, after the repairs its decode pushed, so in the
        // order met; give back the error that stops the validation.
        let refused = |e: FieldglassError| -> Result<(), FieldglassError> {
            if rules::is_finding(&e) {
                reader.store().keep(rules::refused(&e, &reader.source)?);
            } else if e.is_source_failure() {
                return Err(e);
            }
            Ok(())
        };
        for index in 0..count {
            // Between fields, so a canceled validation stops even where no
            // decode runs, or where one is refused before its own first
            // check (#2267).
            fieldglass_core::cancel::check()?;
            let msg = &reader.messages[index];
            let rows = listed_rows(msg);
            // A field counts at the work its checks and decode do over bytes
            // that are not its own. A constant field is checked without
            // filling in its values, so it counts at nothing for them, and a
            // complex one whose groups hold at its groups, which its check
            // steps through (#2314), unless its bit map is another field's.
            // A field counts at its grid's list's rows at least, which a §3
            // shared by repeated fields does not pay for. Their checks walk
            // the list once, the first field's (`SharedLists`, #2312), so for
            // the others this is a guard.
            let points = if reader.is_constant_grid_field(index) && !msg.reuses_a_bitmap() {
                0
            } else {
                stated_points(msg)
            };
            // Decoded or refused, a field counts at what its sections state,
            // since a refusal can come after the values are unpacked.
            let stated = points.max(rows);
            let checked = match complex_groups(msg) {
                Some(groups) if !msg.reuses_a_bitmap() => u64::from(groups).min(points).max(rows),
                _ => stated,
            };
            if !stopped && spent.saturating_add(checked) > budget {
                stopped = true;
                stop(index, spent, checked);
            }
            if stopped {
                if let Err(e) = reader.placement_check(index) {
                    refused(e)?;
                }
                continue;
            }
            let spend = match reader.decode_any(index, fill, &lists) {
                Ok(Decoded::Values(decoded)) => stated.max(decoded),
                Ok(Decoded::WithoutValues) => checked,
                // A complex field whose groups do not hold, decoded for its
                // refusal when the budget has room for its points.
                Ok(Decoded::NeedsValues) if spent.saturating_add(stated) > budget => {
                    stopped = true;
                    stop(index, spent, stated);
                    continue;
                }
                Ok(Decoded::NeedsValues) => {
                    match reader.values_or_constant(index, Fill::Always, &lists) {
                        Ok(Checked::Values(values)) => stated.max(values.len() as u64),
                        Ok(_) => stated,
                        Err(e) => {
                            refused(e)?;
                            stated
                        }
                    }
                }
                Err(e) => {
                    refused(e)?;
                    stated
                }
            };
            spent = spent.saturating_add(spend);
        }
        let store = reader
            .findings
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(store.findings())
    }

    /// Whether entry `index` is a field of values on a grid, decoded by
    /// [`decode_message_values`](Self::decode_message_values), whose values
    /// are constant ([`crate::ds::is_constant_field`]).
    fn is_constant_grid_field(&self, index: usize) -> bool {
        let msg = &self.messages[index];
        msg.gds.spherical_harmonic().is_none()
            && msg.gds.bifourier().is_none()
            && crate::ds::is_constant_field(&msg.drs.template)
    }

    /// Decode entry `index` by the route its kind of field takes, for
    /// [`validate`](Self::validate): coefficients for spherical harmonics and
    /// bi-Fourier, the matrix for template 5.1 with matrix bit maps, values
    /// for every other grid, of which a constant field gets the checks of its
    /// decode and not its values. How many values it decoded to:
    /// coefficients, or cells of the matrix, or points, none for a constant
    /// field.
    fn decode_any(
        &self,
        index: usize,
        fill: Fill,
        lists: &SharedLists,
    ) -> Result<Decoded, FieldglassError> {
        self.placement_check(index)?;
        let len = if self.messages[index].gds.spherical_harmonic().is_some() {
            self.decode_spectral_message(index)?.coefficients.len()
        } else if self.messages[index].gds.bifourier().is_some() {
            self.decode_bifourier_message(index)?.len()
        } else if self.messages[index]
            .drs
            .matrix_simple()
            .is_some_and(|t| t.matrix_bitmaps_present != 0)
        {
            self.decode_matrix_message(index)?.values.len()
        } else {
            match self.values_or_constant(index, fill, lists)? {
                Checked::Values(values) => values.len(),
                Checked::WithoutValues => return Ok(Decoded::WithoutValues),
                Checked::NeedsValues => return Ok(Decoded::NeedsValues),
            }
        };
        Ok(Decoded::Values(len as u64))
    }

    /// The check of entry `index` that [`validate`](Self::validate) makes
    /// before its values, and still makes once the budget has stopped the
    /// decodes: a HEALPix grid whose template places the pixels some way it
    /// must not is refused where a session places it.
    fn placement_check(&self, index: usize) -> Result<(), FieldglassError> {
        let msg = &self.messages[index];
        match msg.placement_refusal() {
            Some(e) if rules::is_finding(&e) => {
                Err(
                    rules::in_section(e, GDS_SECTION_NUMBER, msg.gds.section_offset)
                        .at(msg.grid_location()),
                )
            }
            _ => Ok(()),
        }
    }

    /// Read the one message whose `GRIB` magic sits at `offset`, without
    /// scanning anything else.
    ///
    /// What a sidecar index makes possible: an `.idx` line says where a message
    /// begins, so a host fetches that range and decodes it here, and the source
    /// need hold nothing but the message's own bytes. The result is a reader of
    /// exactly one message, whose byte offsets are still the file's — so they
    /// match the ranges the index gave.
    ///
    /// One entry per field of that message (#1840), from index `0`: a message
    /// of one field is entry `0`, and wgrib2's `N.k` is entry `k - 1`.
    ///
    /// Errors, rather than searching, when `offset` is not the start of an
    /// edition-2 message.
    pub fn from_message_at(source: S, offset: u64) -> Result<Self, FieldglassError> {
        let mut found = Vec::new();
        let messages = read_message_at(&source, offset, 0, &mut found)?;
        let mut store = FindingStore::default();
        store.extend(found);
        Ok(Self::with_findings(source, messages, store))
    }

    /// The [`fingerprint`](crate::GridDefinitionSection::fingerprint) of
    /// entry `index`'s §3 with its resolution and component flags (Flag
    /// Table 3.3) cleared, for the templates whose
    /// [`resolution_flags`](crate::GridDefinitionSection::resolution_flags)
    /// are read; for any other template, the fingerprint itself. Two
    /// sections that differ only in those flags, such as a u/v frame, have
    /// the same one: they place the same points.
    ///
    /// Read from the source when asked, so a reader that never asks keeps
    /// nothing for it.
    ///
    /// # Errors
    ///
    /// [`FieldglassError::OutOfRange`] past the last entry, or a failure of
    /// the source.
    pub fn geometry_fingerprint(
        &self,
        index: usize,
    ) -> Result<fieldglass_core::GridFingerprint, FieldglassError> {
        let msg = self
            .messages
            .get(index)
            .ok_or_else(|| FieldglassError::out_of_range(index, self.messages.len()))?;
        let gds = &msg.gds;
        let section = self.prefetch_then_read(&[ByteRange::new(
            gds.section_offset,
            u64::from(gds.section_length),
        )])?;
        Ok(crate::gds::geometry_fingerprint(
            &section,
            gds.template_number,
        ))
    }

    /// Where the reader's bytes come from.
    pub fn source(&self) -> &S {
        &self.source
    }

    /// How many entries the scan found: one per field, so a message that
    /// carries several fields (FM 92 code form, Note 4) counts once for each
    /// (#1840). Entry indices run `0..this`.
    pub fn message_count(&self) -> usize {
        self.messages.len()
    }

    /// Every entry in the file, in the order they appear in it: one per field,
    /// so a message that carries several fields is listed once for each.
    /// Entry `i` here is what decode index `i` reads.
    #[must_use]
    pub fn messages(&self) -> &[Grib2Message] {
        &self.messages
    }

    /// The entry a decode index names, or `None` past
    /// [`message_count`](Self::message_count).
    #[must_use]
    pub fn message(&self, message_index: usize) -> Option<&Grib2Message> {
        self.messages.get(message_index)
    }

    /// Prefetch `ranges` as one batch, then read the first of them back.
    ///
    /// The shape every entry point below takes, so a remote source is asked once
    /// per decode rather than once per section: the rest of the batch is read by
    /// the caller with [`read_exact`] after this returns.
    fn prefetch_then_read(&self, ranges: &[ByteRange]) -> Result<Cow<'_, [u8]>, FieldglassError> {
        self.source.prefetch(ranges)?;
        read_exact(&self.source, ranges[0])
    }

    /// Decode the grid values for one message, mirroring the GRIB1 reader's
    /// API. Returns one entry per stored data point: `Some(value)` for present
    /// points, `None` for points masked out by the §6 bitmap or substituted
    /// as missing by §5 missing-value management.
    ///
    /// The values come back **in the layout the message stores them**, with one
    /// exception named below. For a regular grid that is `Ni·Nj` in row-major
    /// order, unless §3 Flag Table 3.4 bit 3 (`jPointsAreConsecutive`) is set,
    /// in which case the message stores columns and `values[i·nj + j]` is the
    /// point at `(i, j)`. For a reduced grid it is `sum(PL)` values, row by
    /// row, which is *not* the `Ni·Nj`
    /// [`GridDefinitionSection::dimensions`] reports, and for HEALPix it is
    /// `12·Nside²` pixels with no rows at all. Use
    /// [`Self::decode_message_raster`] for the rectangle; use this when the
    /// stored field itself is what you want (a statistic, a re-encode, a point
    /// count checked against eccodes).
    ///
    /// **The exception is Flag Table 3.4 bit 4** (alternate rows), which is
    /// undone here rather than in the raster method — see the comment at its
    /// call site for why, and `eccodes_reference.rs` for the storage order the
    /// value cross-check has to put back before comparing. Bit 3 is *not*
    /// undone here; it is what [`Self::decode_message_raster`] resolves.
    ///
    /// Currently supports DRS templates 5.0 (simple packing), 5.2 / 5.3
    /// (complex packing, with and without spatial differencing — both
    /// splitting methods, inline missing-value management 0/1/2), 5.4 (IEEE
    /// floating point), 5.40 (JPEG 2000 packing), 5.41 (PNG packing), 5.42
    /// (CCSDS / AEC packing), 5.61 (simple packing with logarithmic
    /// pre-processing), and 5.200 (run-length packing). Other packing templates
    /// return [`FieldglassError::UnsupportedSection`].
    pub fn decode_message_values(
        &self,
        message_index: usize,
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        match self.values_or_constant(message_index, Fill::Always, &SharedLists::default())? {
            Checked::Values(values) => Ok(values),
            Checked::WithoutValues | Checked::NeedsValues => {
                unreachable!("`Fill::Always` decodes the values of every field")
            }
        }
    }

    /// The refusal of `msg`, whose grid, named `grid`, has `points` points,
    /// past [`MAX_GRID_POINTS`] (#2556).
    ///
    /// A grid this large can be valid, so it is the reader's limit,
    /// [`FieldglassError::too_many_points`], citing
    /// [`rules::POINT_LIMIT`], unless its own sections are too short for the
    /// points §3 states, which no valid message is, whatever its size. Those
    /// are refused as damage first, as the decode under the cap refuses
    /// them: an inline bit map of fewer bytes than one bit a point
    /// (`grib2.bitmap.length`), and with no bit map, a §7 whose values each
    /// take one width ([`crate::ds::fixed_width_values_held`]) and are fewer
    /// than the points (`grib2.data.values`). Only §6's header and indicator
    /// are read; a failure of the source reading them is returned as it is.
    fn past_point_limit(&self, msg: &Grib2Message, grid: &str, points: u64) -> FieldglassError {
        match self.sections_hold_stated_points(msg) {
            Err(e) => e,
            Ok(()) => FieldglassError::too_many_points(grid, points)
                .at(msg.grid_location())
                .citing(&rules::POINT_LIMIT),
        }
    }

    /// [`past_point_limit`](Self::past_point_limit)'s checks of §6 and §7
    /// against §3's number of data points.
    fn sections_hold_stated_points(&self, msg: &Grib2Message) -> Result<(), FieldglassError> {
        let stated = u64::from(msg.gds.num_data_points);
        let prefix = ByteRange::new(
            msg.bms_range.start,
            msg.bms_range.len.min(BMS_INDICATOR_OFFSET as u64 + 1),
        );
        let bms = read_exact(&self.source, prefix)?;
        let header = parse_section_header(&bms).map_err(|e| msg.bitmap_refusal(e))?;
        match bms.get(BMS_INDICATOR_OFFSET) {
            Some(&BMS_INDICATOR_PRESENT) => {
                let held = u64::from(header.length).saturating_sub(BMS_INDICATOR_OFFSET as u64 + 1);
                if held < stated.div_ceil(8) {
                    return Err(msg.bitmap_refusal(bitmap_short(held, stated)));
                }
            }
            Some(&BMS_INDICATOR_NONE) => {
                let payload = msg.ds_range.len.saturating_sub(SECTION_HEADER_LEN as u64);
                if let Some((held, noun)) = fixed_width_values_held(&msg.drs.template, payload)
                    && held < stated
                {
                    return Err(msg.data_refusal(values_short(held, noun, stated)));
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// [`decode_message_values`](Self::decode_message_values), or under
    /// [`Fill::ForChecks`] only the checks it makes when the field is
    /// constant ([`crate::ds::is_constant_field`]) or complex-packed with
    /// groups that hold ([`crate::ds::complex_structure_holds`]):
    /// [`Checked::WithoutValues`] for such a field, whose every check passed
    /// and whose values were not filled in, and [`Checked::NeedsValues`] for
    /// a complex field whose groups do not hold, whose decode did not run.
    /// The checks of a reduced grid's list are asked of `lists`, so that
    /// fields sharing a §3 walk it once.
    fn values_or_constant(
        &self,
        message_index: usize,
        fill: Fill,
        lists: &SharedLists,
    ) -> Result<Checked, FieldglassError> {
        let msg = self
            .messages
            .get(message_index)
            .ok_or_else(|| FieldglassError::out_of_range(message_index, self.messages.len()))?;

        // Spherical-harmonic messages carry coefficients, not a grid, so they
        // have no dimensions and decode through `decode_spectral_message`.
        if msg.gds.spherical_harmonic().is_some() {
            return Err(FieldglassError::UnsupportedSection(
                "message holds spherical-harmonic coefficients (§3.50), which are not values \
                 on a grid — decode them with `Grib2Reader::decode_spectral_message`, or \
                 `Grib2Reader::synthesize_spectral_global` to run the inverse transform \
                 and get a lat/lon field"
                    .to_string(),
            ));
        }

        // Bi-Fourier messages likewise carry coefficients, not a grid.
        if msg.gds.bifourier().is_some() {
            return Err(FieldglassError::UnsupportedSection(
                "message holds bi-Fourier spectral coefficients (§3.61/62/63), which are not \
                 values on a grid — decode them with `Grib2Reader::decode_bifourier_message`"
                    .to_string(),
            ));
        }

        // A reduced grid's list, walked once for the fields that share its
        // §3 when they share `lists`, as `validate`'s do.
        let list = lists.of(&msg.gds);

        // How many values the grid layout says the message holds. Rasters get
        // it from `ni × nj`; HEALPix has no raster shape but states `Nside`,
        // and `12·Nside²` is the same fact by a different route. Either way it
        // is cross-checked against §3's own count below, so a template that
        // disagrees with its section is refused rather than decoded. Counted
        // in `u64`, where neither can overflow, so that a count past `usize`
        // on a 32-bit platform is past the cap like any other.
        //
        // `raster` is what a consumer allocates: for a reduced grid the
        // rectangle its rows expand into, which can be far larger than the
        // field it stores. One wide row among a million narrow ones is a
        // small file describing a 10^14-point rectangle, so it is held to
        // the cap here, where the shape is known, rather than at the
        // allocation.
        let (shape, stated, raster, raster_dims) = match msg.gds.template {
            GridTemplate::Healpix(t) => {
                let npix = t.npix();
                // No rows to alternate: HEALPix is one list of pixels, so the
                // boustrophedonic undo below has nothing to act on.
                (format!("HEALPix Nside {}", t.nside), npix, npix, None)
            }
            // A reduced grid stores `sum(PL)` points, not `Ni·Nj` — its rows
            // differ in width, so `dimensions()` reports the raster they expand
            // into rather than a shape the message contains. Size the decode to
            // the storage layout; widening to that raster happens in
            // `decode_message_raster` below, which is the one boundary that
            // does it, in both format crates (#543).
            _ if list.is_some() => {
                let list = list.expect("just matched");
                let rows = msg.gds.points_per_row().map_or(0, <[u32]>::len);
                (
                    format!("reduced grid of {}", counted(rows, "row")),
                    list.stored,
                    u64::from(list.width).saturating_mul(rows as u64),
                    None,
                )
            }
            _ => {
                // A count coded missing is named as what it is, never as the
                // `4294967295` its octets hold (#1760); a template this build
                // does not model is `UnsupportedSection` (#1061).
                let (ni, nj) = msg.gds.dimensions().ok_or_else(|| {
                    rules::in_section(
                        msg.gds.no_shape_refusal(msg.tables()),
                        GDS_SECTION_NUMBER,
                        msg.gds.section_offset,
                    )
                })?;
                let count = u64::from(ni) * u64::from(nj);
                (
                    format!("grid dimensions {ni}×{nj}"),
                    count,
                    count,
                    Some((ni, nj)),
                )
            }
        };
        // One disagreement is no damage: an area cut of a reduced Gaussian
        // grid whose list still counts each full circle (Code Table 3.11
        // code 1) stores exactly the points inside its corners. That file is
        // valid and this build cannot decode
        // it yet (#1773), so it says that rather than calling the message
        // malformed (#1967).
        if list.is_some_and(|l| l.full_circles_over_part_of_one) {
            return Err(FieldglassError::UnsupportedSection(format!(
                "the {:?} grid covers only part of a circle of latitude, and this build \
                 cannot yet decode a reduced grid that does when its list counts each full \
                 circle (Code Table 3.11 code 1): it stores {} of the {} the list adds \
                 up to",
                msg.gds.template_name(),
                msg.gds.num_data_points,
                counted(stated, "point")
            )));
        }
        // The grid geometry (ni×nj) must agree with the point count the GDS
        // declares for itself (§3 octets 7–10). A mismatch means the grid
        // template and the section's own count disagree — a malformed message.
        // Without this, a corrupted ni/nj can name a hundred-million-point grid
        // (still under MAX_GRID_POINTS) whose constant-field decode then
        // allocates gigabytes, even though the file carries no such data — an
        // OOM found by the decode fuzz target. A reduced grid checks the same
        // fact about its own layout: `sum(PL)` must be the count §3 declares,
        // which is what makes the `PL` list trustworthy enough to expand by.
        //
        // It comes before the cap: a count two fields of the file disagree
        // on is damage, whatever its size, and only a grid whose fields
        // agree is one that may be valid and too large (#2556).
        if stated != u64::from(msg.gds.num_data_points) {
            // A reduced grid's count is its `PL` list's sum; any other's, the
            // points its template defines.
            let rule = if msg.gds.points_per_row().is_some() {
                &rules::PL_SUM
            } else {
                &rules::POINT_COUNT
            };
            return Err(FieldglassError::Parse(format!(
                "{shape} = {} {} with the GDS-declared {}",
                counted(stated, "point"),
                if stated == 1 { "disagrees" } else { "disagree" },
                counted(msg.gds.num_data_points, "data point")
            ))
            .at(rules::at_octets(rule, msg.grid_location()))
            .citing(rule));
        }
        if raster > MAX_GRID_POINTS as u64 {
            // Named only here: a decode under the cap pays no allocation
            // for the refusal's words.
            let grid = match (msg.gds.template, raster_dims) {
                (GridTemplate::Healpix(t), _) => {
                    format!("the HEALPix grid of Nside {}", t.nside)
                }
                (_, Some((ni, nj))) => format!("the grid {ni}×{nj}"),
                (_, None) => {
                    let rows = msg.gds.points_per_row().map_or(0, <[u32]>::len);
                    format!(
                        "the raster a reduced grid of {} expands to",
                        counted(rows, "row")
                    )
                }
            };
            return Err(self.past_point_limit(msg, &grid, raster));
        }
        // At most `raster`, which is under the cap.
        let expected_count = stated as usize;

        // §6 BMS — decode the bitmap once (or skip it when indicator == 255).
        // §6 and §7 are one batch, so a remote source is asked once for the
        // message rather than once per section.
        let bms_bytes = self.prefetch_then_read(&[msg.bms_range, msg.ds_range])?;
        let bms_header = parse_section_header(&bms_bytes).map_err(|e| msg.bitmap_refusal(e))?;
        let bms = parse_bit_map_with_header(&bms_bytes, bms_header, expected_count)
            .map_err(|e| msg.bitmap_refusal(e))?;
        let bitmap = if bms.has_inline_bitmap() {
            Some(bms.bitmap.as_slice())
        } else {
            None
        };
        // §5's count of values against the points the bit map sets, counted
        // here, where the bit map is read (the scan held it to §3's points
        // where none applies). The decode reads the bit map's count.
        if let Some(b) = bitmap {
            let set = b.iter().filter(|&&p| p).count();
            let points = u32::try_from(set).unwrap_or(u32::MAX);
            if let Some(f) = stale_value_count(&msg.gds, &msg.drs, msg.drs_offset, points, true) {
                let place = msg.entry_location();
                self.store()
                    .push_once(&rules::DATA_COUNT, message_index, || relocated(f, &place));
            }
        }

        // §7 DS — strip the section header, hand the packed bytes to the
        // packing decoder selected by §5.
        let ds_bytes = read_exact(&self.source, msg.ds_range)?;
        let ds_header = parse_section_header(&ds_bytes).map_err(|e| msg.data_refusal(e))?;
        let ds_payload =
            parse_data_section_body(&ds_bytes, ds_header).map_err(|e| msg.data_refusal(e))?;
        // A constant field's values are one number at every point the bit map
        // sets, read from §5 alone, so every check its decode makes is above
        // or here: a flat template 5.1 field's count of coded values (#2611),
        // and the scanning-mode refusal below. A complex field's decode
        // refuses nothing its groups do not state (#2314), so when they hold,
        // so does every check of its decode.
        if fill == Fill::ForChecks {
            crate::ds::matrix_count_holds(&msg.drs.template, bitmap, expected_count)
                .map_err(|e| msg.data_refusal(e))?;
            let checked = crate::ds::is_constant_field(&msg.drs.template)
                || crate::ds::complex_structure_holds(
                    ds_payload,
                    &msg.drs.template,
                    bitmap,
                    expected_count,
                    msg.tables(),
                )?;
            if !checked && complex_groups(msg).is_some() {
                return Ok(Checked::NeedsValues);
            }
            if checked {
                let has_rows = msg.gds.points_per_row().is_some() || raster_dims.is_some();
                if let Some(sm) = msg.gds.scanning_mode()
                    && sm & SCAN_ALTERNATE_ROWS != 0
                    && has_rows
                {
                    reject_j_consecutive(sm)?;
                }
                return Ok(Checked::WithoutValues);
            }
        }
        // The DRS template is small for every packing except run-length, whose
        // level table is heap-allocated; `decode_message_values` runs once per
        // message render (not per point), so the clone is not on any hot path.
        let mut values = decode_values(
            ds_payload,
            msg.drs.template.clone(),
            bitmap,
            expected_count,
            msg.tables(),
        )
        .map_err(|e| msg.data_refusal(e))?;
        // The runs the message stored, which is what both boustrophedonic
        // undos below step by — decided once here rather than re-derived by
        // each. `None` is the shape with no rows at all: HEALPix is one list of
        // pixels, so there is nothing to reorder and nothing to refuse.
        let stored_runs = match (msg.gds.points_per_row(), raster_dims) {
            (Some(pl), _) => Some(StoredRuns::Ragged(pl)),
            (None, Some((ni, nj))) => Some(StoredRuns::Uniform(if j_consecutive(&msg.gds) {
                nj as usize
            } else {
                ni as usize
            })),
            (None, None) => None,
        };
        // Second-order packing (template 5.50002) may store alternate runs
        // backwards; undo it now that the grid shape is known. A no-op for
        // every other template and for 5.50001, and inapplicable to a grid with
        // no rows.
        //
        // The run is a *stored* run, not a parallel: under j-consecutive
        // scanning (§3 Flag Table 3.4 bit 3) the message stores meridians, so
        // the run is `Nj` points long. eccodes 2.34.1 agrees — setting the bit
        // on `second_order_boust_regular_latlon.grib2` (16×31) and diffing
        // `grib_get_data` leaves its odd 16-runs un-reversed and reverses its
        // odd 31-runs instead, which is what
        // `decode_j_consecutive.rs` pins (#602).
        //
        // A reduced grid's runs are its `PL` rows, and it gets the ragged undo:
        // second-order packing is ECMWF's and ECMWF's operational grids are
        // reduced Gaussian, so skipping it there — which is what `raster_dims`
        // being `None` used to do — left the commonest combination of the two
        // with every second row backwards (#605). `PL` wins over the
        // j-consecutive flag because a reduced grid's stored runs are its rows
        // either way; eccodes' `DataApplyBoustrophedonic` branches on the `pl`
        // key alone and never consults `numberOfColumns` when it is there.
        if let Some(runs) = stored_runs {
            undo_second_order_boustrophedonic(&mut values, &msg.drs.template, runs);
        }
        // §3 Flag Table 3.4 bit 4 — adjacent rows scan in opposite directions.
        // The packing stores points in scan order, so every second row lands
        // column-reversed; a caller addressing the field as `values[j·ni + i]`
        // (which is what a raster is) needs them flipped back. This is the same
        // fixup eccodes applies in `transform_iterator_data` when it builds the
        // (lat, lon, value) triples `grib_get_data` prints — note it keys the
        // parity off the *storage* row, as this does. eccodes' `values` key
        // does not do it (that is the separate, opt-in
        // `swapScanningAlternativeRows`), so a fixture's snapshot samples are
        // in storage order and the eccodes value cross-check undoes this again
        // before comparing.
        //
        // It composes with the second-order undo above rather than replacing
        // it: 5.50002's `boustrophedonicOrdering` is a property of the packing
        // and this is a property of the grid, and eccodes applies both, in this
        // order.
        if let Some(sm) = msg.gds.scanning_mode()
            && sm & SCAN_ALTERNATE_ROWS != 0
        {
            // A reduced grid is flipped by its own row widths, on the stored
            // field — reversing a row after expansion is not the same
            // operation, because expansion maps columns by longitude. Both
            // shapes are the `stored_runs` the second-order undo above already
            // resolved, so the layout is decided once.
            if let Some(runs) = stored_runs {
                reject_j_consecutive(sm)?;
                match runs {
                    StoredRuns::Uniform(ni) => undo_alternate_rows(&mut values, ni),
                    StoredRuns::Ragged(pl) => undo_alternate_reduced_rows(&mut values, pl),
                }
            }
        }
        Ok(Checked::Values(values))
    }

    /// Decode one message onto the raster
    /// [`GridDefinitionSection::dimensions`] describes: `ni · nj` values in
    /// row-major order, ready to index as `raster[j·ni + i]`.
    ///
    /// The same values [`Self::decode_message_values`] returns for every grid
    /// whose rows are all `Ni` wide and stored west-to-east *first*. Two
    /// layouts are regularized here, at the decode boundary, so a consumer
    /// never has to know which one it was handed:
    ///
    /// - **Reduced grids.** Each stored row is widened to `max(PL)`
    ///   ([`fieldglass_core::expand_reduced_to_regular`] documents how a column
    ///   is chosen — nearest by longitude, wrapping at the antimeridian). The
    ///   matching extent is [`GridDefinitionSection::raster_bounds`], whose
    ///   eastern corner is derived for the same reason.
    /// - **`j`-consecutive grids** (§3 Flag Table 3.4 bit 3). The message
    ///   stores meridians, not parallels, so the field is transposed into
    ///   `raster[j·ni + i]` by [`fieldglass_core::transpose_j_consecutive`],
    ///   which the GRIB1 reader calls for the same flag. Without this a caller
    ///   painting the stored order gets a transposed picture with no way to
    ///   tell (#602).
    ///
    /// The *directions* the scanning mode also carries are not touched, here or
    /// anywhere: row 0 is the first scanned row and column 0 the first scanned
    /// point, and the geometry says where those are. Only the storage *order*
    /// is normalized. Mirrors
    /// `fieldglass_grib1::Grib1Reader::decode_message_raster`.
    ///
    /// A layout with no raster shape comes back untouched: there is nothing to
    /// widen and nothing to widen it to. HEALPix is that case — one list of
    /// `12·Nside²` pixels, which #443 resamples onto a lat/lon grid rather than
    /// pretending it is a one-row raster.
    pub fn decode_message_raster(
        &self,
        message_index: usize,
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        let values = self.decode_message_values(message_index)?;
        // `decode_message_values` has already resolved the message and capped
        // the raster, so this can only be a grid it accepted.
        let Some(gds) = self.messages.get(message_index).map(|m| &m.gds) else {
            return Ok(values);
        };
        match (gds.points_per_row(), gds.dimensions()) {
            // The raster width is `max(PL)`, which is what `dimensions()`
            // reports for exactly these arms — so the expansion derives it from
            // `pl` rather than taking a second accessor's word for it.
            (Some(pl), _) => Ok(fieldglass_core::expand_reduced_to_regular(&values, pl)),
            // A quasi-regular grid has no columns to store, and eccodes 2.34.1
            // ignores the bit on one (its reduced geoiterator walks rows either
            // way, verified by setting `0x20` on
            // `reduced_gaussian_pressure_level.grib2` and
            // `octahedral_gaussian_o32.grib2` and diffing `grib_get_data`), so
            // only the regular arm transposes.
            (None, Some((ni, nj))) if j_consecutive(gds) => Ok(
                fieldglass_core::transpose_j_consecutive(&values, ni as usize, nj as usize),
            ),
            _ => Ok(values),
        }
    }

    /// Decode one message onto a raster to **draw**, at the resolution
    /// `options` asks for — the coarse half of the pyramid a JPEG 2000 (§5.40)
    /// message already carries (#463).
    ///
    /// At [`RasterOptions::reduction`] zero this is
    /// [`Self::decode_message_raster`] carried beside the message's own
    /// geometry, and the values are bit-identical to it — for every layout that
    /// *has* a raster. The two that do not (spherical-harmonic and bi-Fourier
    /// coefficients, and HEALPix pixels) are refused here where
    /// `decode_message_raster` hands the stored field back untouched, because a
    /// [`ReducedRaster`] promises an `ni × nj` rectangle and those have none. Above zero it is
    /// `ceil(ni / 2^r) × ceil(nj / 2^r)` points of the codestream's wavelet
    /// low-pass, decoded *without* entropy-decoding the levels it discards —
    /// 39.9 ms → 10.5 ms → 2.8 ms on the committed RAP fixture at reduction
    /// 0 / 1 / 2, natively in release (`examples/bench_reduce.rs`).
    ///
    /// Those values are averages the message does not contain, so
    /// [`ReducedRaster`] is a type of its own and
    /// [`ReducedRaster::exact_values`] declines to hand them to anything that
    /// measures rather than draws. Its
    /// [`geometry`](ReducedRaster::geometry) is derived
    /// ([`GridGeometry::subsampled`]) and is the only geometry these values
    /// belong to: paired with the message's own GDS they would draw the field
    /// at `1/2^r` of its size.
    ///
    /// # A non-zero reduction is refused rather than approximated
    ///
    /// Every refusal below is, by its [`kind`](FieldglassError::kind),
    /// [`FieldglassError::UnsupportedSection`], so a
    /// caller that asked for a level this message cannot serve falls back to
    /// reduction zero rather than being handed a differently-wrong field. So is
    /// a level past the codestream's pyramid. A codestream that is broken is
    /// [`FieldglassError::Parse`], since reduction zero would fail the same
    /// way. A valid one this build reads at no level, a feature the codec does
    /// not decode or one past its resource limits, is
    /// [`FieldglassError::UnsupportedSection`] at every level, reduction zero
    /// included (#1061). Only a reduction above the COD's decomposition
    /// levels, or a codestream whose SIZ image origin is not zero, is a
    /// refusal of the level alone (#1182).
    ///
    /// - **Any packing but §5.40.** There is no pyramid to climb: 5.0 is
    ///   random-access already, and 5.2 / 5.3 / 5.41 / 5.42 are sequential and
    ///   would have to be decoded in full first, which is the cost this exists
    ///   to avoid. Refused rather than silently decoded in full, so that a
    ///   caller measuring a zoom-out never attributes 5.3's time to this.
    /// - **A §6 bitmap.** The bitmap is one flag per full-resolution point and
    ///   has no low-pass; there is no defensible mask for the coarse raster,
    ///   and the codestream carries only the *present* points, so its image is
    ///   not the grid.
    /// - **A reduced grid.** Its rows differ in width, so the codestream is not
    ///   the raster and the widening
    ///   ([`fieldglass_core::expand_reduced_to_regular`]) maps columns by
    ///   longitude — an operation that does not commute with a low-pass.
    /// - **Alternate-row or `j`-consecutive scanning** (§3 Flag Table 3.4 bits
    ///   3 and 4). Both are storage orders this crate normalizes *after* the
    ///   packing decodes, and a wavelet transform of a scrambled raster has no
    ///   normalized form: reversing every second coarse row is not the coarse
    ///   form of reversing every second row.
    /// - **A family with no derivable coarse geometry** — Gaussian, and any
    ///   template this build does not place points on. See
    ///   [`GridGeometry::subsampled`] for why each declines.
    pub fn decode_message_raster_with(
        &self,
        message_index: usize,
        options: RasterOptions,
    ) -> Result<ReducedRaster, FieldglassError> {
        let msg = self
            .messages
            .get(message_index)
            .ok_or_else(|| FieldglassError::out_of_range(message_index, self.messages.len()))?;
        let geometry = GridGeometry::from(&*msg.gds);
        let reduction = options.reduction;

        if reduction == 0 {
            // The message's own field, so every layout `decode_message_raster`
            // regularizes is served here too — including the ones a non-zero
            // reduction refuses.
            let values = self.decode_message_raster(message_index)?;
            let (ni, nj) = msg.gds.dimensions().ok_or_else(|| {
                FieldglassError::UnsupportedSection(format!(
                    "a {} message is not laid out as a raster, so it has none to display — \
                     decode it with `Grib2Reader::decode_message_values`",
                    msg.gds.template_name()
                ))
            })?;
            return ReducedRaster::new(values, ni, nj, geometry, 0);
        }

        self.coarse_raster(message_index, Ask::Exactly(reduction))
    }

    /// The coarse half of [`Self::decode_message_raster_with`], and the whole
    /// of [`MessagePrefix::decode_display`] for a message cut short in §7:
    /// every refusal a reduced decode makes, then the decode at the level
    /// `ask` names or, for a prefix, the level its bytes serve.
    fn coarse_raster(
        &self,
        message_index: usize,
        ask: Ask,
    ) -> Result<ReducedRaster, FieldglassError> {
        let msg = self
            .messages
            .get(message_index)
            .ok_or_else(|| FieldglassError::out_of_range(message_index, self.messages.len()))?;
        let geometry = GridGeometry::from(&*msg.gds);

        // The raster question comes first, and it is the reason: a message with
        // no rectangle at all has no coarse one either, whatever its packing,
        // and reporting the packing there would name the one thing that could
        // change rather than the one that cannot.
        let (ni, nj) = msg.gds.dimensions().ok_or_else(|| {
            FieldglassError::UnsupportedSection(format!(
                "a {} message is not laid out as a raster, so it has no coarse one either — \
                 decode it with `Grib2Reader::decode_message_values`",
                msg.gds.template_name()
            ))
        })?;
        let Some(jpeg) = msg.drs.jpeg2000() else {
            return Err(FieldglassError::UnsupportedSection(format!(
                "{ask} was asked of {} packing, and only JPEG 2000 \
                 (§5.40) carries the resolution pyramid a reduced decode reads",
                msg.drs.template_name()
            )));
        };
        if msg.gds.points_per_row().is_some() {
            return Err(FieldglassError::UnsupportedSection(format!(
                "{ask} was asked of a reduced grid, whose rows differ \
                 in width — the codestream is not the raster the rows expand into"
            )));
        }
        if let Some(sm) = msg.gds.scanning_mode() {
            if sm & SCAN_ALTERNATE_ROWS != 0 {
                return Err(FieldglassError::UnsupportedSection(format!(
                    "{ask} was asked of an alternate-row grid (§3 Flag \
                     Table 3.4 bit 4), whose rows are undone after the packing decodes — a \
                     wavelet low-pass of that order has no undo"
                )));
            }
            if sm & SCAN_J_CONSECUTIVE != 0 {
                return Err(FieldglassError::UnsupportedSection(format!(
                    "{ask} was asked of a j-consecutive grid (§3 Flag \
                     Table 3.4 bit 3), which stores meridians — the codestream is the transpose \
                     of the raster"
                )));
            }
        }
        // The same two guards `decode_message_values` applies before it sizes
        // anything, restated because this path does not go through it: §3's
        // own point count must agree with the shape the template declares,
        // and the product must stay under the cap. Without the first, a
        // corrupted `ni`/`nj` names a grid the file has no data for. The
        // first is damage at any size, so it comes before the cap (#2556).
        let full_count = u64::from(ni) * u64::from(nj);
        if full_count != u64::from(msg.gds.num_data_points) {
            return Err(FieldglassError::Parse(format!(
                "grid dimensions {ni}×{nj} = {} {} with the GDS-declared {}",
                counted(full_count, "point"),
                if full_count == 1 {
                    "disagrees"
                } else {
                    "disagree"
                },
                counted(msg.gds.num_data_points, "data point")
            ))
            .at(rules::at_octets(&rules::POINT_COUNT, msg.grid_location()))
            .citing(&rules::POINT_COUNT));
        }
        if full_count > MAX_GRID_POINTS as u64 {
            return Err(self.past_point_limit(msg, &format!("the grid {ni}×{nj}"), full_count));
        }

        // §6's indicator byte, and nothing else. `parse_bit_map_with_header`
        // would answer the same question, but it materializes a `bool` per grid
        // point on the way — up to `MAX_GRID_POINTS` of them, from a §6 payload
        // an eighth that size — and this refuses the message on the next line,
        // so the whole allocation would be an eight-fold amplification on input
        // guaranteed to be declined.
        //
        // Every indicator but "none" is refused, not only the inline one:
        // 1..=254 name a bitmap held somewhere else (a predefined table, the
        // previous message), which `decode_message_values` declines outright and
        // which is no more reducible than an inline one.
        //
        // **A bounded §6, and §7 still in the batch.** The read wants the section
        // header and the indicator octet — `BMS_INDICATOR_OFFSET + 1` bytes — and
        // used to fetch the whole of §6, which for a message that *does* carry a
        // bitmap is one flag per full-resolution point: megabytes downloaded to
        // read one byte and refuse (#709).
        //
        // §7 stays in the same batch deliberately, and that is the trade the
        // issue asks to be stated rather than fixed. Asking §6 first and §7 only
        // on success would spare the data section on the refusal path and cost a
        // second round trip on the *success* path, which is the common one. One
        // batch of a six-byte prefix plus §7 is strictly better than the two
        // whole sections this used to fetch, and no worse than the split when the
        // request is granted.
        let bms_prefix = ByteRange::new(
            msg.bms_range.start,
            msg.bms_range.len.min(BMS_INDICATOR_OFFSET as u64 + 1),
        );
        let bms = self.prefetch_then_read(&[bms_prefix, msg.ds_range])?;
        let bms_header = parse_section_header(&bms)?;
        if bms_header.number != BMS_SECTION_NUMBER {
            return Err(FieldglassError::Parse(format!(
                "expected BMS (section {BMS_SECTION_NUMBER}), got section {}",
                bms_header.number
            )));
        }
        let indicator = *bms.get(BMS_INDICATOR_OFFSET).ok_or_else(|| {
            FieldglassError::Parse(format!(
                "BMS is {} bytes, too short to carry its indicator",
                bms.len()
            ))
        })?;
        if indicator != BMS_INDICATOR_NONE {
            return Err(FieldglassError::UnsupportedSection(format!(
                "{ask} was asked of a message whose §6 declares a \
                 bitmap (indicator {indicator}), which is one flag per full-resolution point and \
                 has no low-pass"
            )));
        }

        // The geometry decides the coarse shape, and the codestream is then
        // held to it: one answer, not two that could disagree. A prefix is
        // asked about the first coarse level, whatever level its bytes turn out
        // to serve, so a grid with no coarse form is refused for every prefix
        // of its message and not only for the short ones (#1785). The level
        // served is asked again below, where a grid too small to halve that
        // many times is refused as the whole message refuses it.
        let family_level = match ask {
            Ask::Exactly(reduction) => reduction,
            Ask::Prefix(_) => 1,
        };
        if geometry.subsampled(family_level).is_none() {
            return Err(FieldglassError::UnsupportedSection(format!(
                "{ask} has no derivable geometry on a {} grid",
                geometry.label()
            )));
        }

        let ds_bytes = read_exact(&self.source, msg.ds_range)?;
        // `strict` is whether the codestream is all there: always for the whole
        // message, and for a prefix whose §7 reached its declared length.
        let (level, ds_payload, strict) = match ask {
            Ask::Exactly(reduction) => {
                let ds_header = parse_section_header(&ds_bytes).map_err(|e| msg.data_refusal(e))?;
                let payload = parse_data_section_body(&ds_bytes, ds_header)
                    .map_err(|e| msg.data_refusal(e))?;
                (reduction, payload, true)
            }
            // A §7 at its declared length holds every level there is, and what
            // it lacks more bytes will not bring, so it is decoded at the level
            // asked as the whole message's is, refusals included: an empty one
            // is a damaged message, not one still arriving.
            Ask::Prefix(requested) => {
                match partial_data_section_payload(&ds_bytes).map_err(|e| msg.data_refusal(e))? {
                    (payload, true) => (requested, payload, true),
                    (payload, false) => (
                        jpeg2000_prefix_level(payload, jpeg, requested)
                            .map_err(|e| msg.data_refusal(e))?,
                        payload,
                        false,
                    ),
                }
            }
        };
        let coarse = geometry.subsampled(level).ok_or_else(|| {
            FieldglassError::UnsupportedSection(format!(
                "resolution reduction {level} has no derivable geometry on a {} grid",
                geometry.label()
            ))
        })?;
        let (coarse_ni, coarse_nj) = coarse
            .dims()
            .expect("a geometry `subsampled` answered for has dimensions");
        let values = if strict {
            decode_jpeg2000_reduced(ds_payload, jpeg, level, coarse_ni, coarse_nj)
        } else {
            // Not strict: the bytes end early, and the level was chosen so
            // that they hold all of it.
            decode_jpeg2000_level(ds_payload, jpeg, level, coarse_ni, coarse_nj, false)
        }
        .map_err(|e| msg.data_refusal(e))?;
        ReducedRaster::new(values, coarse_ni, coarse_nj, coarse, level)
    }

    /// Decode a `grid_simple_matrix` message (template 5.1) that carries an
    /// `NR × NC` matrix at every grid point (`matrixBitmapsPresent = 1`).
    ///
    /// Returns a [`MatrixField`] whose `values` is `Ni·Nj·NR·NC` long, grid-point
    /// major with each point's `NR·NC` matrix cells consecutive; `None` marks a
    /// bitmap-masked cell or absent grid point. Use
    /// [`decode_message_values`](Self::decode_message_values) for the flat
    /// `matrixBitmapsPresent = 0` form — this errors on it. eccodes cannot decode
    /// this variant (it crashes), so it follows the GRIBEX interpretation the
    /// GRIB1 matrix path uses.
    ///
    /// A field of more than [`MAX_FIELD_POINTS`](fieldglass_core::MAX_FIELD_POINTS)
    /// cells is refused as [`FieldglassError::UnsupportedSection`], a limit of
    /// this reader ([`matrix_cell_count`](fieldglass_core::matrix::matrix_cell_count))
    /// citing `fieldglass.grib2.matrix-cell-limit`, unless its sections
    /// show damage, which is [`FieldglassError::Parse`] at any size and is
    /// checked first: §7 too short for the secondary bitmaps, or for the
    /// coded values §5 states, among others (#2572).
    pub fn decode_matrix_message(
        &self,
        message_index: usize,
    ) -> Result<MatrixField, FieldglassError> {
        let msg = self
            .messages
            .get(message_index)
            .ok_or_else(|| FieldglassError::out_of_range(message_index, self.messages.len()))?;
        let t = msg.drs.matrix_simple().ok_or_else(|| {
            FieldglassError::UnsupportedSection(format!(
                "{} uses §5 packing {}, not grid_simple_matrix (5.1)",
                msg.entry_location(),
                msg.drs.template_name()
            ))
        })?;
        if t.matrix_bitmaps_present == 0 {
            return Err(FieldglassError::UnsupportedSection(
                "grid_simple_matrix message has matrixBitmapsPresent = 0 (a scalar field); \
                 decode it with `decode_message_values`, not as a matrix."
                    .to_string(),
            ));
        }

        let (ni, nj) = msg.gds.dimensions().ok_or_else(|| {
            rules::in_section(
                msg.gds.no_shape_refusal(msg.tables()),
                GDS_SECTION_NUMBER,
                msg.gds.section_offset,
            )
        })?;
        // Keep the ni×nj geometry and the GDS-declared point count in agreement,
        // like the scalar path — a corrupted ni/nj naming a huge grid unbacked by
        // data is rejected here rather than driving a large allocation. Damage
        // at any size, so before the cap (#2556).
        let stated = u64::from(ni) * u64::from(nj);
        if stated != u64::from(msg.gds.num_data_points) {
            return Err(FieldglassError::Parse(format!(
                "grid dimensions {ni}×{nj} = {} {} with the GDS-declared {}",
                counted(stated, "point"),
                if stated == 1 { "disagrees" } else { "disagree" },
                counted(msg.gds.num_data_points, "data point")
            ))
            .at(rules::at_octets(&rules::POINT_COUNT, msg.grid_location()))
            .citing(&rules::POINT_COUNT));
        }
        if stated > MAX_GRID_POINTS as u64 {
            return Err(self.past_point_limit(msg, &format!("the grid {ni}×{nj}"), stated));
        }
        // Under the cap, so it fits.
        let expected_count = stated as usize;

        let bms_bytes = self.prefetch_then_read(&[msg.bms_range, msg.ds_range])?;
        let bms_header = parse_section_header(&bms_bytes).map_err(|e| msg.bitmap_refusal(e))?;
        let bms = parse_bit_map_with_header(&bms_bytes, bms_header, expected_count)
            .map_err(|e| msg.bitmap_refusal(e))?;
        let bitmap = if bms.has_inline_bitmap() {
            Some(bms.bitmap.as_slice())
        } else {
            None
        };

        let ds_bytes = read_exact(&self.source, msg.ds_range)?;
        let ds_header = parse_section_header(&ds_bytes).map_err(|e| msg.data_refusal(e))?;
        let ds_payload =
            parse_data_section_body(&ds_bytes, ds_header).map_err(|e| msg.data_refusal(e))?;
        let values = crate::matrix::decode_matrix_of_values(ds_payload, t, bitmap, expected_count)
            .map_err(|e| msg.data_refusal(e))?;
        Ok(MatrixField {
            ni: ni as usize,
            nj: nj as usize,
            nr: t.nr as usize,
            nc: t.nc as usize,
            values,
        })
    }

    /// Decode a spherical-harmonic message (§3.50 + §5.50) into its spectral
    /// coefficients.
    ///
    /// A spectral message stores the field in wavenumber space, not on a grid,
    /// so it has no `Ni`/`Nj` and cannot go through
    /// [`Grib2Reader::decode_message_values`]. What you get here is what
    /// eccodes' `grib_get_data` prints for the same message; to turn the
    /// coefficients back into a grid, run the inverse transform with
    /// [`Grib2Reader::synthesize_spectral_global`]. Errors if the message is not
    /// spherical-harmonic, or its §5 packing is not one the spectral decoder
    /// supports (`spectral_simple` / 5.50 and `spectral_complex` / 5.51).
    ///
    /// A truncation past
    /// [`MAX_TRUNCATION`](fieldglass_core::sht::MAX_TRUNCATION) is refused as
    /// [`FieldglassError::UnsupportedSection`], a limit of this reader
    /// ([`coefficient_count`](fieldglass_core::sht::coefficient_count))
    /// citing `fieldglass.grib2.truncation-limit` at §3, unless §7 is too
    /// short for the coefficients the truncation states, which is
    /// [`FieldglassError::Parse`] at any truncation and is checked first
    /// (#2607).
    pub fn decode_spectral_message(
        &self,
        message_index: usize,
    ) -> Result<SpectralCoefficients, FieldglassError> {
        let msg = self
            .messages
            .get(message_index)
            .ok_or_else(|| FieldglassError::out_of_range(message_index, self.messages.len()))?;

        let sh = msg.gds.spherical_harmonic().ok_or_else(|| {
            FieldglassError::UnsupportedSection(format!(
                "{} is a {} grid, not spherical-harmonic coefficients — \
                 use `decode_message_values`",
                msg.entry_location(),
                msg.gds.template_name()
            ))
        })?;

        let ds_bytes = self.prefetch_then_read(&[msg.ds_range])?;
        let ds_header = parse_section_header(&ds_bytes).map_err(|e| msg.data_refusal(e))?;
        let ds_payload =
            parse_data_section_body(&ds_bytes, ds_header).map_err(|e| msg.data_refusal(e))?;

        let mut coefficients = if let Some(t) = msg.drs.spectral_simple() {
            decode_spectral_simple(ds_payload, t, sh.j, sh.k, sh.m)
        } else if let Some(t) = msg.drs.spectral_complex() {
            decode_spectral_complex(ds_payload, t, sh.j, sh.k, sh.m, msg.tables())
        } else {
            Err(FieldglassError::UnsupportedSection(format!(
                "spherical-harmonic message {message_index} uses §5 packing {} — only \
                 spectral_simple (5.50) and spectral_complex (5.51) decode today",
                msg.drs.template_name()
            )))
        }
        .map_err(|e| msg.data_refusal(e))?;
        coefficients.counts_disagree =
            spectral_counts_disagree(sh, msg.gds.num_data_points, &msg.drs, ds_payload.len());
        // The decode read by the truncation; the counts that disagree with it
        // are repaired, and said so once per entry (#2004).
        if let Some(note) = &coefficients.counts_disagree {
            let held = (u64::from(sh.j) + 1) * (u64::from(sh.j) + 2);
            // At the count that disagrees: §5's number of values (octets
            // 6-9), else §3's number of data points (octets 7-10). Where
            // only 5.51's `TS` or §7's length disagrees, at §5 as a whole.
            let section_5 = u64::from(msg.drs.num_data_points);
            let section_3 = u64::from(msg.gds.num_data_points);
            let at = if section_5 != held {
                Some((DRS_SECTION_NUMBER, msg.drs_offset + 5, section_5))
            } else if section_3 != held {
                Some((GDS_SECTION_NUMBER, msg.gds.section_offset + 6, section_3))
            } else {
                None
            };
            let mut place = match at {
                Some((section, offset, _)) => FieldglassErrorLocation::section(section, offset),
                None => FieldglassErrorLocation::section(DRS_SECTION_NUMBER, msg.drs_offset),
            };
            place.fill_from(&msg.entry_location());
            let mut finding = Finding::new(
                &rules::DATA_COUNT,
                ReaderAction::Repaired,
                place,
                note.clone(),
            )
            .with_expected(held.to_string())
            .with_used(held.to_string());
            if let Some((_, _, stated)) = at {
                finding = finding.with_byte_length(4).with_found(stated.to_string());
            }
            self.store()
                .push_once(&rules::DATA_COUNT, message_index, || finding);
        }
        Ok(coefficients)
    }

    /// What spherical-harmonic message `message_index`'s own counts say that
    /// its truncation does not, worded for showing, or `None` when they agree
    /// (#2062).
    ///
    /// A triangular truncation `T` holds `(T+1)(T+2)` coefficient parts, and
    /// the message states that count again as §3's number of data points and
    /// §5's number of values; template 5.51 also states its unpacked subset's
    /// count, `TS`, which its sub-truncation `KS` fixes at `(KS+1)(KS+2)`. Any
    /// of them that differs is named here, and so are §7 octets past the last
    /// value the truncation reads. The truncation lays the coefficients out,
    /// so [`decode_spectral_message`](Self::decode_spectral_message) reads by
    /// it whatever the counts say, and its result carries this same text in
    /// [`SpectralCoefficients::counts_disagree`].
    ///
    /// Header-only: it reads nothing past the sections the scan parsed. `None`
    /// wherever the decode refuses the message, whatever its counts say: a §7
    /// too short for the truncation, and a truncation or packing the decode
    /// does not read. `None` also for a message that is not
    /// spherical-harmonic and an index out of range. The reader's prose; it
    /// may be reworded.
    #[must_use]
    pub fn spectral_counts_disagree(&self, message_index: usize) -> Option<String> {
        let msg = self.messages.get(message_index)?;
        let sh = msg.gds.spherical_harmonic()?;
        let payload = usize::try_from(msg.ds_range.len)
            .ok()?
            .checked_sub(SECTION_HEADER_LEN)?;
        spectral_counts_disagree(sh, msg.gds.num_data_points, &msg.drs, payload)
    }

    /// Synthesize a spherical-harmonic message onto a grid of your own, via
    /// the inverse spherical-harmonic transform, **band-limited to what that
    /// grid resolves**.
    ///
    /// Decodes the coefficients (see
    /// [`decode_spectral_message`](Self::decode_spectral_message)) and evaluates
    /// the field at every `(latitude, longitude)` in `latitudes_deg` ×
    /// `longitudes_deg`, returning `latitudes_deg.len() · longitudes_deg.len()`
    /// values in latitude-major scan order. The numerics are validated against
    /// the WMO definition of the spectral basis (see [`fieldglass_core::sht`]).
    ///
    /// Only the wavenumbers the grid can carry are summed:
    /// [`points_band_limit`](fieldglass_core::sht::points_band_limit), from the
    /// grid's coarsest step (a 0.25° grid carries T719, a 1° grid T179). A gap
    /// between two regions the grid samples, such as two latitude bands or two
    /// longitude sectors, each at least three rows or columns deep, is not a
    /// step: the grid is limited by the coarsest step *within* its regions
    /// rather than by the gap between them (#812). That holds while such
    /// regions hold most of the grid's rows or columns; a thinner run is read
    /// as a stray point. Otherwise, when regions hold half or fewer, that axis
    /// falls back to its coarsest step, gaps between regions included (though
    /// never the gap outside a longitude sector).
    ///
    /// **Points that are not evenly spaced get at least T127** (#930). An axis
    /// is evenly spaced when its steps differ by at most 1% of the largest,
    /// which a Gaussian grid's latitudes do, plus 0.022° for a merged
    /// near-duplicate. Otherwise the set is a list of points rather than a
    /// grid, and it is never summed below T127, or the message's own
    /// truncation when that is lower. That is MIR's default for a point list,
    /// and it keeps two polar bands two rows deep from reading as one coarse
    /// step and collapsing to the field's mean. An evenly spaced coarse sample
    /// still resolves only what its step carries: three longitudes round the
    /// circle carry T0, the field's mean, so to read a handful of places ask
    /// for the full sum. An axis counts only when it has at least three
    /// distinct points, so a
    /// single meridian or two latitudes leave the other axis to decide, and a
    /// grid with neither (a single point, 2 × 2) is synthesized in full. This is
    /// what ECMWF's MIR does by default before every spectral-to-grid transform
    /// (#637): past that limit a grid's points alias the rest of the field onto
    /// what they can show. A message declaring no more than the grid carries is
    /// synthesized in full; for the full sum on any grid, ask
    /// [`synthesize_spectral_message_full`](Self::synthesize_spectral_message_full).
    ///
    /// Choosing the grid is a separate question from evaluating the field on
    /// it, and every host has answered it the same way: use
    /// [`synthesize_spectral_global`](Self::synthesize_spectral_global) unless
    /// you want a grid of your own.
    ///
    /// # Errors
    ///
    /// - The message is not spherical-harmonic, or its coefficients do not
    ///   decode ([`decode_spectral_message`](Self::decode_spectral_message)).
    /// - The band limit and the grid together cost more than
    ///   [`MAX_SYNTHESIS_WORK`](fieldglass_core::sht::MAX_SYNTHESIS_WORK) (the
    ///   full sum at T8192 on a 720 × 361 grid, about thirty seconds), or the
    ///   transform's tables for that grid exceed
    ///   [`MAX_SYNTHESIS_CELLS`](fieldglass_core::sht::MAX_SYNTHESIS_CELLS)
    ///   (the output raster plus the phase tables, `(2(L+1)+1)·nlon`, and the
    ///   per-latitude sums; see
    ///   [`synthesis_cells`](fieldglass_core::sht::synthesis_cells)). Both are
    ///   [`FieldglassError::InvalidRequest`], since the grid is the caller's,
    ///   refused before anything is allocated. A single point is never
    ///   refused;
    ///   [`evaluate_spectral_point`](Self::evaluate_spectral_point) reads one.
    pub fn synthesize_spectral_message(
        &self,
        message_index: usize,
        latitudes_deg: &[f64],
        longitudes_deg: &[f64],
    ) -> Result<Vec<f64>, FieldglassError> {
        let coeffs = self.decode_spectral_message(message_index)?;
        let truncation = coeffs.j;
        let band_limit = fieldglass_core::sht::points_band_limit(latitudes_deg, longitudes_deg)
            .unwrap_or(truncation);
        fieldglass_core::sht::synthesize_band_limited(
            &coeffs.coefficients,
            truncation,
            band_limit,
            latitudes_deg,
            longitudes_deg,
        )
    }

    /// [`synthesize_spectral_message`](Self::synthesize_spectral_message) with
    /// the **full** sum over every wavenumber the message holds, whatever the
    /// grid resolves — the explicit opt-in to the exact value at each point.
    ///
    /// On a grid coarser than the field, the wavenumbers it cannot carry alias
    /// onto the ones it can, so the values are exact point by point and not a
    /// faithful picture as a raster. Correct at every truncation the reader
    /// accepts (see [`fieldglass_core::sht`] for the range-safe transform).
    ///
    /// # Errors
    ///
    /// As [`synthesize_spectral_message`](Self::synthesize_spectral_message),
    /// with the budgets charged at the declared truncation: the full sum at
    /// T7999 fits a 720 × 361 grid and not a 1440 × 721 one.
    pub fn synthesize_spectral_message_full(
        &self,
        message_index: usize,
        latitudes_deg: &[f64],
        longitudes_deg: &[f64],
    ) -> Result<Vec<f64>, FieldglassError> {
        let coeffs = self.decode_spectral_message(message_index)?;
        fieldglass_core::sht::synthesize_spherical_harmonic(
            &coeffs.coefficients,
            coeffs.j,
            latitudes_deg,
            longitudes_deg,
        )
    }

    /// Synthesize a spherical-harmonic message onto the global lat/lon grid
    /// [`fieldglass_core::sht::spectral_render_grid`] chooses for its
    /// truncation, and hand that grid back with it.
    ///
    /// The convention — pole-to-pole latitudes, longitudes `0 … 360 − Δ` with no
    /// duplicated wrap column, at the 0.5° pin — lives once, in
    /// [`fieldglass_core::global_grid`]. Getting the wrap column wrong doubles
    /// the field at the antimeridian, so pairing the values with the grid they
    /// were evaluated on is what this call is for: a host that builds its render
    /// geometry from the returned [`GlobalGrid`] cannot declare one shape and
    /// evaluate at another.
    ///
    /// **This is the map, band-limited to what the grid can carry** (#637):
    /// only the wavenumbers `n ≤`
    /// [`spectral_render_band_limit`](fieldglass_core::sht::spectral_render_band_limit)
    /// (T359 on the 0.5° grid) are summed. A field declared at or below that is
    /// synthesized in full, exactly as before; above it the values are the
    /// field smoothed to the raster's resolution, which
    /// [`synthesis_truncation`](Self::synthesis_truncation) labels and
    /// [`evaluate_spectral_point`](Self::evaluate_spectral_point) reads past.
    ///
    /// # Errors
    ///
    /// The message is not spherical-harmonic, or its coefficients do not
    /// decode ([`decode_spectral_message`](Self::decode_spectral_message)). The
    /// map's own budgets admit every truncation the reader accepts, so nothing
    /// is refused for its cost.
    pub fn synthesize_spectral_global(
        &self,
        message_index: usize,
    ) -> Result<(GlobalGrid, Vec<f64>), FieldglassError> {
        let coeffs = self.decode_spectral_message(message_index)?;
        fieldglass_core::sht::synthesize_map(&coeffs.coefficients, coeffs.j)
    }

    /// The global lat/lon grid a message with no raster of its own would be
    /// synthesized onto, read from the grid definition alone.
    ///
    /// `None` for a message that already carries a raster — the ordinary case —
    /// and for an index this file does not hold. Two families answer: §3.50
    /// spherical-harmonic, whose grid comes from its truncation, and §3.150
    /// HEALPix, whose grid comes from its `Nside`. §3.61/62/63 bi-Fourier is
    /// rasterless too and is deliberately **not** here: recovering its grid
    /// needs an inverse bi-Fourier transform this build does not have, so it
    /// stays a refusal rather than becoming a wrong picture. For the same
    /// reason a HEALPix message whose template places its pixels some way this
    /// build does not (a missing `Lo`, a grid point position other than the
    /// pixel centers, or a scanning mode other than 0) answers `None` too, and
    /// [`synthesize_message_global`](Self::synthesize_message_global) refuses
    /// it (#2061).
    ///
    /// Cheap on purpose: it reads §3 and decodes nothing, so a host with a
    /// geometry-only path (an overlay projection, a message list) can ask where
    /// the field will land without paying for the transform or the resample.
    #[must_use]
    pub fn synthesis_grid(&self, message_index: usize) -> Option<GlobalGrid> {
        Some(match self.synthesis_family(message_index)? {
            Synthesis::Spectral(truncation) => {
                fieldglass_core::sht::spectral_render_grid(truncation)
            }
            // A grid that cannot be placed lands nowhere, so no grid is
            // answered for it, and `synthesize_message_global` refuses it.
            Synthesis::Healpix(_) if self.messages[message_index].placement_refusal().is_some() => {
                return None;
            }
            Synthesis::Healpix(t) => fieldglass_core::healpix::healpix_render_grid(t.nside),
        })
    }

    /// That message `message_index`'s map shows fewer wavenumbers than it holds,
    /// and how many of each — or `None` when the map carries them all, or the
    /// message is not spherical-harmonic (#637). A HEALPix field is resampled,
    /// not band-limited, so it answers `None`.
    ///
    /// The label [`synthesize_spectral_global`](Self::synthesize_spectral_global)'s
    /// values need whenever the message declares a truncation past what the
    /// synthesis grid can carry. Read from §3 alone, like
    /// [`synthesis_grid`](Self::synthesis_grid), so a message list can say so
    /// before anything is decoded.
    #[must_use]
    pub fn synthesis_truncation(&self, message_index: usize) -> Option<SpectralTruncation> {
        match self.synthesis_family(message_index)? {
            Synthesis::Spectral(truncation) => SpectralTruncation::of_render(truncation),
            Synthesis::Healpix(_) => None,
        }
    }

    /// The field's exact value at one point: the full spherical-harmonic sum
    /// over every wavenumber the message holds, at `(latitude_deg,
    /// longitude_deg)` (#637).
    ///
    /// What a probe's full-detail line reads. The map is band-limited
    /// ([`synthesize_spectral_global`](Self::synthesize_spectral_global)), so
    /// above T359 a value read off it is the smoothed field's; this is the
    /// file's. At a point of the synthesis grid it equals the map's value
    /// exactly whenever [`synthesis_truncation`](Self::synthesis_truncation) is
    /// `None`. `O(T)` memory beyond the decoded coefficients, and
    /// `(T+1)(T+2)/2` terms of work: about a fifth of a second at T7999, after
    /// the decode.
    ///
    /// # Errors
    ///
    /// Where [`decode_spectral_message`](Self::decode_spectral_message) does:
    /// the message is not spherical-harmonic, or its coefficients do not decode.
    /// Never for its cost, which [`fieldglass_core::sht::MAX_TRUNCATION`]
    /// bounds.
    pub fn evaluate_spectral_point(
        &self,
        message_index: usize,
        latitude_deg: f64,
        longitude_deg: f64,
    ) -> Result<f64, FieldglassError> {
        let coeffs = self.decode_spectral_message(message_index)?;
        fieldglass_core::sht::evaluate_spherical_harmonic(
            &coeffs.coefficients,
            coeffs.j,
            latitude_deg,
            longitude_deg,
        )
    }

    /// Which rasterless family a message is, if any, and what each arm needs to
    /// do its work.
    ///
    /// **The family list, written once.** Both public halves of the resolve
    /// seam read this, so a family added to one and not the other is
    /// unrepresentable rather than caught by an assertion: `synthesis_grid`
    /// cannot answer a grid that [`synthesize_message_global`] then declines to
    /// fill, which is the one failure a host cannot see — it would size its
    /// render meta from a grid nothing produced. The GRIB1 seam gets the same
    /// property from having a single arm.
    ///
    /// [`synthesize_message_global`]: Self::synthesize_message_global
    fn synthesis_family(&self, message_index: usize) -> Option<Synthesis> {
        let msg = self.messages.get(message_index)?;
        if let Some(sh) = msg.gds.spherical_harmonic() {
            return Some(Synthesis::Spectral(sh.j));
        }
        match msg.gds.template {
            GridTemplate::Healpix(t) => Some(Synthesis::Healpix(t)),
            _ => None,
        }
    }

    /// Synthesize a message that carries no raster of its own onto
    /// [`synthesis_grid`](Self::synthesis_grid)'s grid, or `Ok(None)` when the
    /// message has a raster and [`decode_message_raster`] is the call to make.
    ///
    /// This is the seam every host resolves a message through: asking it first
    /// and falling through on `None` puts the whole rasterless family — which
    /// ones they are, and what grid each lands on — in this crate rather than
    /// in each host (#580). The values come back in the same
    /// `Vec<Option<f64>>` shape [`decode_message_raster`] uses, so the caller
    /// substitutes one for the other and changes nothing else.
    ///
    /// The two families reach their grid by different routes and mean different
    /// things by it: a spectral field is band-limited, so the grid *evaluates*
    /// it exactly, while HEALPix is sampled, so this is a genuine resample (see
    /// [`fieldglass_core::global_grid`]).
    ///
    /// # Errors
    ///
    /// Where [`synthesize_spectral_global`](Self::synthesize_spectral_global)
    /// does for a spectral message, and where
    /// [`decode_message_values`](Self::decode_message_values) does for a
    /// HEALPix one. A message that is not a synthesis family cannot fail here
    /// at all: it answers `Ok(None)` before anything is decoded.
    ///
    /// A HEALPix message is refused before anything is decoded when its
    /// template places the pixels some way this build does not: `Lo` coded
    /// missing, or a reserved or missing grid point position or scanning-mode
    /// bit, is [`FieldglassError::Parse`]; a defined grid point position other
    /// than 4 or a defined scanning-mode bit is
    /// [`FieldglassError::UnsupportedSection`], each by the error's [`kind`](FieldglassError::kind).
    /// The error names the value.
    /// [`synthesis_grid`](Self::synthesis_grid) answers `None` for the same
    /// messages, so no grid is declared for a field that is never produced.
    ///
    /// The pixel-count mismatch
    /// [`fieldglass_core::healpix::resample_to_global_rotated`] can report is
    /// **not** reachable through this call, and is reported rather than
    /// unwrapped only so the arm is total. Its other refusal, a longitude that
    /// is not finite, cannot arise either: `lon_first` is four octets over a
    /// million. As for the count:
    /// [`decode_message_values`](Self::decode_message_values) already
    /// cross-checks `12·Nside²` against §3's own point count, §3.150 parsing
    /// refuses `Nside = 0`, and the placement refusal checked first refuses a
    /// non-power-of-two `Nside` under NESTED.
    ///
    /// [`decode_message_raster`]: Self::decode_message_raster
    pub fn synthesize_message_global(
        &self,
        message_index: usize,
    ) -> Result<Option<SynthesizedField>, FieldglassError> {
        // The same list `synthesis_grid` reads, so the two cannot name
        // different families and this has no residual arm to decline in.
        let Some(family) = self.synthesis_family(message_index) else {
            return Ok(None);
        };
        let (grid, values) = match family {
            Synthesis::Spectral(_) => {
                let (grid, values) = self.synthesize_spectral_global(message_index)?;
                (grid, values.into_iter().map(Some).collect())
            }
            Synthesis::Healpix(t) => {
                if let Some(refusal) = self.messages[message_index].placement_refusal() {
                    return Err(refusal);
                }
                let pixels = self.decode_message_values(message_index)?;
                // Turned by the stated `lon_first`: §3.150 octets 36-39 place
                // the grid, and 45 is only the usual value (#2061).
                let ordering = if t.nested {
                    fieldglass_core::healpix::PixelOrdering::Nested
                } else {
                    fieldglass_core::healpix::PixelOrdering::Ring
                };
                fieldglass_core::healpix::resample_to_global_rotated(
                    t.nside,
                    ordering,
                    t.lon_first,
                    &pixels,
                )
                .ok_or_else(|| {
                    FieldglassError::Parse(format!(
                        "HEALPix field has {}, not the 12*{}^2 its geometry declares",
                        counted(pixels.len(), "value"),
                        t.nside
                    ))
                    .at(rules::at_octets(
                        &rules::POINT_COUNT,
                        self.messages[message_index].grid_location(),
                    ))
                    .citing(&rules::POINT_COUNT)
                })?
            }
        };
        // Two derivations of the same grid: this one from the transform or the
        // resample, `synthesis_grid`'s from the GDS a host sizes its meta from
        // without decoding. Neither can disagree today — the truncation and
        // `Nside` are read off the same template both times — so this is here
        // for the day a grid rule stops being a pure function of the GDS.
        debug_assert_eq!(
            Some(grid),
            self.synthesis_grid(message_index),
            "the synthesized grid disagrees with the one read from the GDS"
        );
        Ok(Some((grid, values)))
    }

    /// Decode a bi-Fourier message (§3.61/62/63 + §5.53) into its spectral
    /// coefficients.
    ///
    /// Like [`decode_spectral_message`](Self::decode_spectral_message), a
    /// bi-Fourier message stores the field as spectral coefficients (four per
    /// `(i, j)` wavenumber pair), not on a grid, so it has no `Ni`/`Nj` and
    /// cannot go through [`decode_message_values`](Self::decode_message_values).
    /// Recovering a grid needs an inverse bi-Fourier transform, which is not
    /// implemented yet; what you get here is what eccodes' `grib_get_data`
    /// prints for the same message. Errors if the message is not bi-Fourier, or
    /// its §5 packing is not `bifourier_complex` (template 5.53).
    ///
    /// A truncation whose rectangle, `4(N+1)(M+1)` coefficients, is past
    /// [`MAX_COEFFICIENTS`](fieldglass_core::sht::MAX_COEFFICIENTS) is refused
    /// as [`FieldglassError::UnsupportedSection`], a limit of this reader
    /// citing `fieldglass.grib2.bifourier-limit` at §3, unless its sections
    /// show damage, which is [`FieldglassError::Parse`] at any size and is
    /// checked first: a truncation type its code table reserves, a §5 count
    /// the truncation can't hold (other than a rectangle's own, or outside
    /// the bounds of an ellipse or diamond of its `N` and `M`), or a §7 too
    /// short for §5's count at the narrower of its packed and unpacked
    /// widths (#2607).
    pub fn decode_bifourier_message(
        &self,
        message_index: usize,
    ) -> Result<BiFourierCoefficients, FieldglassError> {
        let msg = self
            .messages
            .get(message_index)
            .ok_or_else(|| FieldglassError::out_of_range(message_index, self.messages.len()))?;

        let bf = msg.gds.bifourier().ok_or_else(|| {
            FieldglassError::UnsupportedSection(format!(
                "{} is a {} grid, not bi-Fourier coefficients — \
                 use `decode_message_values`",
                msg.entry_location(),
                msg.gds.template_name()
            ))
        })?;
        let drs = msg.drs.bifourier().ok_or_else(|| {
            FieldglassError::UnsupportedSection(format!(
                "bi-Fourier message {message_index} uses §5 packing {} — only \
                 bifourier_complex (5.53) decodes here",
                msg.drs.template_name()
            ))
        })?;

        let ds_bytes = self.prefetch_then_read(&[msg.ds_range])?;
        let ds_header = parse_section_header(&ds_bytes).map_err(|e| msg.data_refusal(e))?;
        let ds_payload =
            parse_data_section_body(&ds_bytes, ds_header).map_err(|e| msg.data_refusal(e))?;

        decode_bifourier(
            ds_payload,
            drs,
            bf,
            msg.drs.num_data_points as usize,
            msg.tables(),
        )
        .map_err(|e| msg.data_refusal(e))
    }
}

/// What a coarse decode was asked for: one level, or the best level a prefix
/// of the message serves (#1785).
#[derive(Debug, Clone, Copy)]
enum Ask {
    /// This level, as [`Grib2Reader::decode_message_raster_with`] asks.
    Exactly(u8),
    /// This level or, when the bytes do not reach it, the finest coarser one
    /// they do, as [`MessagePrefix::decode_display`] asks.
    Prefix(u8),
}

impl std::fmt::Display for Ask {
    /// The subject of a refusal: "{ask} was asked of a reduced grid".
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Ask::Exactly(reduction) => write!(f, "resolution reduction {reduction}"),
            Ask::Prefix(_) => f.write_str("a display decode of a partial message"),
        }
    }
}

/// The codestream bytes a prefix of §7 holds: those after its five-byte
/// header, up to its declared length when they reach it, and whether they do.
///
/// Fewer bytes than the header is a prefix that serves no level yet, refused
/// as [`FieldglassError::UnsupportedSection`] like every other one.
fn partial_data_section_payload(ds_bytes: &[u8]) -> Result<(&[u8], bool), FieldglassError> {
    if ds_bytes.len() < SECTION_HEADER_LEN {
        return Err(FieldglassError::UnsupportedSection(format!(
            "the prefix ends inside §7's header, {} of its {SECTION_HEADER_LEN} bytes, so no \
             resolution can be decoded from it yet",
            ds_bytes.len()
        )));
    }
    // `read_message` checked the section number, and this the length's floor.
    let len = parse_section_header(ds_bytes)?.length as usize;
    Ok((
        &ds_bytes[SECTION_HEADER_LEN..len.min(ds_bytes.len())],
        len <= ds_bytes.len(),
    ))
}

/// A GRIB2 message of which only the start has arrived: §0 to §6 whole, and
/// some prefix of §7 (#1785).
///
/// A host that streams a message body can draw it coarse first and refine it
/// as bytes arrive, when the message is JPEG 2000 (§5.40) packed. Operational
/// messages write a resolution-first codestream, so a prefix of §7 holds every
/// resolution up to some point: on the committed RAP fixture, reduction 5 is
/// whole after 314 of the codestream's 91,649 bytes and reduction 2 after
/// 8,045.
///
/// [`decode_display`](Self::decode_display) gives the level asked for when the
/// bytes reach it, and otherwise the finest level they hold in full, which is
/// coarser. [`ReducedRaster::reduction`] says which. The values are the ones
/// [`Grib2Reader::decode_message_raster_with`] gives for the whole message at
/// that level, so they are display values in the same way.
///
/// ```
/// # use fieldglass_grib2::{RasterOptions, MessagePrefix};
/// let file = std::fs::read("tests/fixtures/rap_jpeg2000_lambert.grib2").unwrap();
/// // §0 to §6 and the first 8,000 bytes of §7.
/// let prefix = MessagePrefix::parse(file[..8_181].to_vec()).unwrap();
/// let coarse = prefix.decode_display(RasterOptions::new(1)).unwrap();
/// // Reduction 1 needs more of §7, so this is the finest level that is there.
/// assert_eq!(coarse.reduction(), 3);
/// ```
#[derive(Debug)]
#[non_exhaustive]
pub struct MessagePrefix {
    /// A reader of the one message, whose §7 range is the part present when
    /// `whole` is false.
    reader: Grib2Reader<Vec<u8>>,
    /// Whether the bytes hold the whole message, as its §0 states its length.
    whole: bool,
}

impl MessagePrefix {
    /// Read the message that starts at the first byte of `bytes`, of which
    /// `bytes` may hold only the start.
    ///
    /// Bytes that hold the whole message are read as
    /// [`Grib2Reader::from_message_at`] reads them. Bytes after the message's
    /// end are not read.
    ///
    /// Bytes that end before the length §0 states are read as a prefix, and a
    /// prefix has no trailing `7777` to check. So a whole message whose §0
    /// states a length longer than its bytes is read as a prefix of that
    /// longer message, whatever its last four bytes are, as the same bytes cut
    /// from a real one would be.
    ///
    /// # Errors
    ///
    /// [`FieldglassError::Parse`], by the error's [`kind`](FieldglassError::kind), when the bytes do
    /// not start with an edition-2 message, when they end before §7 starts,
    /// or when any of §0 to §6 does not parse.
    pub fn parse(bytes: Vec<u8>) -> Result<Self, FieldglassError> {
        let is = parse_indicator(&read_head(&bytes, 0, INDICATOR_SECTION_LEN)?)?;
        let whole = is.total_length <= bytes.len() as u64;
        let mut found = Vec::new();
        let messages = read_message(&bytes, 0, 0, !whole, &mut found)?;
        let mut store = FindingStore::default();
        store.extend(found);
        Ok(Self {
            reader: Grib2Reader::with_findings(bytes, messages, store),
            whole,
        })
    }

    /// The message's §0 to §6 as parsed, and the byte ranges of §6 and of the
    /// part of §7 present.
    ///
    /// For a message that carries several fields (#1840), the first: a prefix
    /// is drawn from the field its bytes reach first, and
    /// [`decode_display`](Self::decode_display) draws that field.
    #[must_use]
    pub fn message(&self) -> &Grib2Message {
        &self.reader.messages[0]
    }

    /// Decode the message to **draw**, at `options.reduction` or, when the
    /// bytes do not reach that level yet, at the finest coarser level they
    /// hold in full.
    ///
    /// When the bytes hold the whole message this is
    /// [`Grib2Reader::decode_message_raster_with`], for any packing. When they
    /// do not, every refusal that method makes above reduction zero is made
    /// here whatever reduction was asked, including zero, because a level of
    /// a partial §7 is a reduced decode: any packing but §5.40, a §6 bitmap,
    /// a reduced grid, alternate-row or `j`-consecutive scanning, a family
    /// with no derivable coarse geometry (Gaussian among them), a level past
    /// the codestream's pyramid, and a codestream whose image origin is not
    /// zero at the level served. Each is [`FieldglassError::UnsupportedSection`].
    ///
    /// # Errors
    ///
    /// The refusals above, and [`FieldglassError::UnsupportedSection`] when
    /// the bytes of §7 serve no level yet: they end inside its header or the
    /// codestream's main header, or before every packet of the coarsest
    /// resolution has arrived. More bytes are the answer. A codestream the
    /// codec cannot decode, as far as it goes, is [`FieldglassError::Parse`].
    /// Each is the error's [`kind`](FieldglassError::kind), which may carry a location around it.
    /// A §7 that has reached the length it declares is decoded at the level
    /// asked as the whole message's reduced decode is, with its refusals, so
    /// an empty one is a parse error and not a wait for more bytes.
    pub fn decode_display(&self, options: RasterOptions) -> Result<ReducedRaster, FieldglassError> {
        if self.whole {
            return self.reader.decode_message_raster_with(0, options);
        }
        self.reader.coarse_raster(0, Ask::Prefix(options.reduction))
    }
}

/// Whether a 16-byte window is the Indicator Section of an edition-2 message.
///
/// The edition is part of the match, not a check after it: a GRIB1 message
/// sharing the same magic shouldn't be a hard error here, just stepped past
/// one byte at a time exactly as garbage is.
fn is_edition_2_indicator(window: &[u8]) -> bool {
    &window[..4] == b"GRIB" && window[7] == GRIB2_EDITION
}

/// The budget of points one [`Grib2Reader::validate`] call decodes for a
/// source of `size` bytes (#2267): 64 for each byte, and never fewer than
/// one field of [`MAX_GRID_POINTS`], the most a session decodes.
///
/// A real file holds a few points for each byte (GFS at 0.25 degrees about
/// 1.5) and stays far under it, while a constant field of 67,108,864 points
/// is about 190 bytes, so a file of nothing but those reaches it at its
/// second field. Archive readers bound a decompression bomb by the same
/// kind of ratio.
fn validation_budget(size: u64) -> u64 {
    const POINTS_PER_BYTE: u64 = 64;
    size.saturating_mul(POINTS_PER_BYTE)
        .max(MAX_GRID_POINTS as u64)
}

/// The number of groups §5 states for a field in complex packing (5.2) or
/// complex packing with spatial differencing (5.3), or `None` for any other
/// packing.
fn complex_groups(msg: &Grib2Message) -> Option<u32> {
    match &msg.drs.template {
        crate::drs::DataRepresentationTemplate::Complex(t) => Some(t.num_groups),
        crate::drs::DataRepresentationTemplate::ComplexSpatialDiff(t) => Some(t.complex.num_groups),
        _ => None,
    }
}

/// The rows of the list of points per row a field's grid states, the least
/// [`Grib2Reader::validate`] counts the field at: none for a grid without
/// one.
fn listed_rows(msg: &Grib2Message) -> u64 {
    msg.gds.points_per_row().map_or(0, |pl| pl.len() as u64)
}

/// The points a field's sections state, as [`Grib2Reader::validate`] counts
/// it against its budget: the larger of §3's number of data points and §5's
/// number of values, but no more than [`MAX_GRID_POINTS`], so the first
/// field always fits a budget no decode has yet spent. A grid stated past the
/// cap is refused before its values are read; a field that decodes to more
/// values than this, by a sizing of its own, counts at what it decoded to.
fn stated_points(msg: &Grib2Message) -> u64 {
    u64::from(msg.gds.num_data_points.max(msg.drs.num_data_points)).min(MAX_GRID_POINTS as u64)
}

/// The finding that [`Grib2Reader::validate`] stopped decoding at `msg`, the
/// first of the `left` entries it did not decode: at that entry's §7, the
/// values not decoded.
fn budget_finding(
    msg: &Grib2Message,
    spent: u64,
    stated: u64,
    budget: u64,
    left: usize,
) -> Finding {
    let after = left - 1;
    let fields = if after == 1 { "field" } else { "fields" };
    Finding::new(
        &rules::VALIDATION_BUDGET,
        ReaderAction::Ignored,
        msg.data_location(),
        format!(
            "validation stopped decoding values at this field: the fields before it count \
             {spent} and it counts {stated} more, past the budget of {budget} one \
             validation of this file has (64 for each byte of the file, and at least \
             {MAX_GRID_POINTS}). A field counts at its points, or, when it is checked \
             without its values, at what that check reads instead: its groups in complex \
             packing, and nothing when it is constant. One that reuses an earlier field's \
             bit map (§6 indicator 254) counts at its points either way, and no field counts \
             at fewer than the rows of its grid's list. The values of this field and of the \
             {after} {fields} after it \
             are not decoded; every message's sections were read and checked before any \
             field was decoded"
        ),
    )
    .with_byte_length(msg.ds_range.len)
    .with_found(spent.saturating_add(stated).to_string())
    .with_expected(budget.to_string())
}

/// Every edition-2 message in `source` from byte `start` on, with what the
/// scan found wrong and read past recorded in `store`. The bytes before
/// `start` are not searched, and are counted with the first gap's.
///
/// Normally the first message that fails is the error. With `validate` set,
/// a message that breaks a rule is recorded as a `fatal` finding instead and
/// the scan goes on (ADR-0022 decision 6): at the message's end when its
/// `7777` is where its length says, or else from its second byte, searching
/// for the next `GRIB`. A message this build does not read is stepped over
/// the same way with no finding. Only a failure of the source stops it. The
/// checks are the same either way; only what follows a failure differs.
fn scan_messages<S: ByteSource + ?Sized>(
    source: &S,
    start: u64,
    store: &mut FindingStore,
    validate: bool,
) -> Result<Vec<Grib2Message>, FieldglassError> {
    let mut messages = Vec::new();
    let mut from = start;
    // Where the bytes outside a message that the next gap names start:
    // `from`, except that the first gap also holds those before `start`.
    let mut gap_from = 0u64;
    // A refused message the scan could not find the end of: its finding
    // waits to say where the search for the next one led.
    let mut searching: Option<Finding> = None;
    loop {
        // A `GRIB` of another edition on the way is named as the search
        // passes it, so it costs no read of its own; not inside a refused
        // message, whose bytes the search is only stepping through. The
        // search tries each position from `from` once, in order, so `at`
        // is the position of the window it is given.
        let reporting = searching.is_none();
        let mut at = from;
        let next = find_forward(source, from, INDICATOR_SECTION_LEN, |window| {
            let here = at;
            at += 1;
            if is_edition_2_indicator(window) {
                return true;
            }
            if reporting && &window[..4] == b"GRIB" {
                let edition = window[7];
                store.push(&rules::MESSAGE_EDITION, || other_edition(here, edition));
            }
            false
        })?;
        if let Some(finding) = searching.take() {
            let resumed = match next {
                Some(at) => format!(
                    "; its end could not be found, so the scan searched on from byte {from} for \
                     the next `GRIB` and resumed at byte {at}"
                ),
                None => format!(
                    "; its end could not be found, and no edition-2 `GRIB` follows byte {from}, \
                     so the scan stopped there"
                ),
            };
            let message = format!("{}{resumed}", finding.message());
            store.keep(rebuild(&finding, message));
        } else {
            let gap_end = next.unwrap_or_else(|| source.size());
            if gap_end > gap_from {
                store.push(&rules::OUTSIDE_MESSAGE, || outside(gap_from, gap_end));
            }
        }
        let Some(offset) = next else { break };
        let mut found = Vec::new();
        match read_message_at(source, offset, messages.len(), &mut found) {
            Ok(fields) => {
                // `read_message_at` has checked that the message ends inside
                // the source, so this cannot overflow, and it returns at least
                // one field.
                from = offset + fields[0].is.total_length;
                messages.extend(fields);
                store.extend(found);
            }
            Err(e) if validate && rules::is_finding(&e) => {
                let finding = rules::refused(&e, source)?;
                if let Some(end) = delimited_end(source, offset)? {
                    store.keep(finding);
                    from = end;
                } else {
                    searching = Some(finding);
                    from = offset + 1;
                }
            }
            // A message whose sections state something this build cannot
            // read past breaks no rule: it is stepped over with no finding,
            // and what follows that section is not checked (#2266). No section
            // parser returns such an error today; a HEALPix ordering the build
            // does not read, which once did, is refused where the grid is
            // placed (#2279). Every section is read after the message's length
            // and its `7777` are checked, so its end is known; were it not,
            // the search from its second byte names what it passes as not
            // read.
            Err(e) if validate && !e.is_source_failure() => {
                from = delimited_end(source, offset)?.unwrap_or(offset + 1);
            }
            Err(e) => return Err(e),
        }
        gap_from = from;
    }
    Ok(messages)
}

/// The finding for the GRIB indicator at `start`, which states `edition` and
/// not 2: its octet 8 breaks [`rules::MESSAGE_EDITION`], and its message is
/// not read.
fn other_edition(start: u64, edition: u8) -> Finding {
    Finding::new(
        &rules::MESSAGE_EDITION,
        ReaderAction::Ignored,
        FieldglassErrorLocation::default().at_offset(start + 7),
        format!(
            "the GRIB message at byte {start} states edition {edition} in Section 0 octet 8, \
             so this edition-2 reader does not read it"
        ),
    )
    .with_byte_length(1)
    .with_found(edition.to_string())
    .with_expected("2")
}

/// `finding` with `message` in place of its own.
fn rebuild(finding: &Finding, message: String) -> Finding {
    let mut out = Finding::new(
        finding.rule(),
        finding.action(),
        finding.location().clone(),
        message,
    );
    if let Some(n) = finding.byte_length() {
        out = out.with_byte_length(n);
    }
    if let Some(v) = finding.found() {
        out = out.with_found(v);
    }
    if let Some(v) = finding.expected() {
        out = out.with_expected(v);
    }
    out
}

/// The finding for bytes `from..to`, which are not part of an edition-2
/// message.
fn outside(from: u64, to: u64) -> Finding {
    Finding::new(
        &rules::OUTSIDE_MESSAGE,
        ReaderAction::Ignored,
        FieldglassErrorLocation::default().at_offset(from),
        format!(
            "{counted_a} from byte {from} {verb_a} of an edition-2 GRIB message and {verb_b}",
            counted_a = counted(to - from, "byte"),
            verb_a = if to - from == 1 {
                "is not part"
            } else {
                "are not part"
            },
            verb_b = if to - from == 1 {
                "was not read"
            } else {
                "were not read"
            }
        ),
    )
    .with_byte_length(to - from)
}

/// Where the message at `offset` ends, when its §0 states a length that ends
/// within the source on a `7777`: the next message is looked for there,
/// whatever went wrong inside this one.
///
/// A read the source fails is its error, not a message whose end could not
/// be found (#2482): [`Grib2Reader::validate`] answers a failure of the
/// source as an error.
fn delimited_end<S: ByteSource + ?Sized>(
    source: &S,
    offset: u64,
) -> Result<Option<u64>, FieldglassError> {
    let head = match read_head(source, offset, INDICATOR_SECTION_LEN) {
        Ok(head) => head,
        Err(e) if e.is_source_failure() => return Err(e),
        Err(_) => return Ok(None),
    };
    let Ok(is) = parse_indicator(&head) else {
        return Ok(None);
    };
    if is.total_length < INDICATOR_SECTION_LEN as u64 + END_SECTION_LEN as u64 {
        return Ok(None);
    }
    let Some(end) = offset
        .checked_add(is.total_length)
        .filter(|&end| end <= source.size())
    else {
        return Ok(None);
    };
    let tail = match read_at(source, end - END_SECTION_LEN as u64, END_SECTION_LEN) {
        Ok(tail) => tail,
        Err(e) if e.is_source_failure() => return Err(e),
        Err(_) => return Ok(None),
    };
    Ok((*tail == *b"7777").then_some(end))
}

/// The common 5-byte header of the section at the cursor.
///
/// Handed at most the bytes left in the message, which is what the header
/// parser counts in its error when there are fewer than five.
fn section_header<S: ByteSource + ?Sized>(
    cursor: &mut FileCursor<'_, S>,
) -> Result<SectionHeader, FieldglassError> {
    parse_section_header(cursor.peek_up_to(SECTION_HEADER_LEN)?)
}

/// The section at the cursor, as its parser is handed it: its declared length
/// of bytes, or every byte left in the message when it declares more.
///
/// Each `parse_*_with_header` checks the declared length against what it was
/// given and reports the count it got, so this reproduces exactly what slicing
/// a whole-file buffer to the end of the message did.
fn section_bytes<'c, S: ByteSource + ?Sized>(
    cursor: &'c mut FileCursor<'_, S>,
    header: SectionHeader,
) -> Result<&'c [u8], FieldglassError> {
    cursor.peek_up_to(header.length as usize)
}

/// Parse the one message whose `GRIB` magic is at `offset`, reading its
/// indicator, its trailing `7777`, §1–§5, and the §6 and §7 headers — none of
/// the bitmap and none of the data. One entry per field, numbered from
/// `first_index`, and never none.
fn read_message_at<S: ByteSource + ?Sized>(
    source: &S,
    offset: u64,
    first_index: usize,
    found: &mut Vec<Finding>,
) -> Result<Vec<Grib2Message>, FieldglassError> {
    read_message(source, offset, first_index, false, found)
}

/// [`read_message_at`], and with `prefix` set the same walk over a message the
/// source holds only the start of, which [`MessagePrefix::parse`] reads
/// (#1785).
///
/// A prefix must hold §0 to §6 whole, and is held to every check they are held
/// to here. What it may lack is the end: the trailing `7777` is not looked for
/// when the message runs past the source, and §7's range is the bytes of it
/// that are present, which may be fewer than its five-byte header. Only the
/// first field of a prefix is read, since what follows it may not have
/// arrived.
///
/// A failure carries the message's index and offset, and for a section the
/// section's number and offset, as a [`FieldglassErrorLocation`] (#1072). A failure in
/// a repeated field names that field's entry and its place in the message
/// (#1840).
///
/// What the walk repairs or reads past is pushed to `found`, each a finding
/// in the entry it is about; a caller keeps them only if the message is read.
fn read_message<S: ByteSource + ?Sized>(
    source: &S,
    offset: u64,
    first_index: usize,
    prefix: bool,
    found: &mut Vec<Finding>,
) -> Result<Vec<Grib2Message>, FieldglassError> {
    read_sections(source, offset, first_index, prefix, found)
        .map_err(|e| e.at(FieldglassErrorLocation::message(first_index).at_offset(offset)))
}

/// The sections that stay in effect from one field of a message to the next
/// (FM 92 code form, Note 4): a repeat that leaves one out inherits the last
/// one seen.
struct Inherited {
    /// §2, when the message has had one.
    lus_range: Option<ByteRange>,
    /// §3, which the first field must carry.
    gds: Option<Arc<GridDefinitionSection>>,
    /// The last §6 that carried a bitmap (an indicator other than 254 and
    /// 255), and the point count of the grid it was defined on: what an
    /// indicator of 254 applies.
    bitmap: Option<(ByteRange, u32)>,
}

/// [`read_message`]'s walk, before its failures are given the message's
/// location.
fn read_sections<S: ByteSource + ?Sized>(
    source: &S,
    offset: u64,
    first_index: usize,
    prefix: bool,
    found: &mut Vec<Finding>,
) -> Result<Vec<Grib2Message>, FieldglassError> {
    let size = source.size();
    let section_0 = FieldglassErrorLocation::section(0, offset);
    // Checks the magic and the edition itself, so an offset handed in directly
    // rather than found by the scan is held to both.
    let is = parse_indicator(&read_head(source, offset, INDICATOR_SECTION_LEN)?)
        .map_err(|e| rules::located(e, section_0.clone()))?;

    if is.total_length < INDICATOR_SECTION_LEN as u64 + END_SECTION_LEN as u64 {
        return Err(FieldglassError::Parse(format!(
            "the message declares an impossibly small length {}",
            is.total_length
        ))
        .at(rules::at_octets(&rules::MESSAGE_LENGTH, section_0))
        .citing(&rules::MESSAGE_LENGTH));
    }
    // Fewer octets than §1's header between §0 and §8: that header would be
    // read in part from the `7777`, so nothing §1 states can be blamed. The
    // length is what is wrong, so it is refused there (#2268, #2272).
    let framing = INDICATOR_SECTION_LEN as u64 + END_SECTION_LEN as u64;
    if is.total_length < framing + SECTION_HEADER_LEN as u64 {
        let room = if is.total_length == framing {
            "Section 0 and Section 8 alone, which leaves no room for Section 1".to_string()
        } else {
            let left = is.total_length - framing;
            format!(
                "which leaves {} between Section 0 and Section 8, no room for \
                 Section 1's {SECTION_HEADER_LEN}-octet header",
                counted(left, "octet")
            )
        };
        return Err(FieldglassError::Parse(format!(
            "the message declares length {}, {room}",
            is.total_length
        ))
        .at(rules::at_octets(&rules::MESSAGE_LENGTH, section_0))
        .citing(&rules::MESSAGE_LENGTH));
    }

    // `total_length` is an attacker-controlled u64; a value near u64::MAX
    // would overflow `offset + total_length`. checked_add turns that into
    // the same "claims more than the source holds" error as a merely-too-big
    // length, instead of a panic under overflow checks.
    let msg_end = match offset.checked_add(is.total_length) {
        Some(end) if end <= size => end,
        // A prefix ends where the source does. `offset` is inside it, since its
        // indicator was just read from there.
        _ if prefix => size,
        _ => {
            return Err(FieldglassError::Parse(format!(
                "the message claims length {} but only {} {} left from its start",
                is.total_length,
                counted(size.saturating_sub(offset), "byte"),
                if size.saturating_sub(offset) == 1 {
                    "is"
                } else {
                    "are"
                }
            ))
            .at(rules::at_octets(&rules::MESSAGE_LENGTH, section_0))
            .citing(&rules::MESSAGE_LENGTH));
        }
    };

    // The "impossibly small length" guard above already implies
    // `msg_end >= offset + END_SECTION_LEN >= END_SECTION_LEN`, but assert it
    // locally so the subtraction below can't underflow even if that guard is
    // ever loosened.
    if msg_end < END_SECTION_LEN as u64 {
        return Err(FieldglassError::Parse(
            "the message ends before its trailing 7777 marker".to_string(),
        )
        .at(rules::at_octets(&rules::MESSAGE_LENGTH, section_0))
        .citing(&rules::MESSAGE_LENGTH));
    }

    // Trailing 4-byte End Section "7777", which a prefix cut short has not
    // reached.
    let whole = offset.checked_add(is.total_length) == Some(msg_end);
    if whole && &*read_at(source, msg_end - END_SECTION_LEN as u64, END_SECTION_LEN)? != b"7777" {
        return Err(FieldglassError::Parse(
            "the message is missing its trailing 7777 marker".to_string(),
        )
        .at(rules::at_octets(
            &rules::END_MARKER,
            FieldglassErrorLocation::section(8, msg_end - END_SECTION_LEN as u64),
        ))
        .citing(&rules::END_MARKER));
    }
    // Where §8 begins: the sections of every field end there.
    let end_section = msg_end - END_SECTION_LEN as u64;

    // §1 IDS — always immediately follows §0. The earlier "impossibly
    // small length" guard ensures at least END_SECTION_LEN bytes follow
    // the IS, so a malformed-but-non-empty section header here will
    // surface from parse_section_header with a coherent error.
    //
    // One cursor walks the sections from here, bounded to this message. It
    // parses §1–§5 out of its window and skips §6's and §7's bodies, which
    // are only recorded — so finding the bitmap and the data costs nothing.
    let ids_offset = offset + INDICATOR_SECTION_LEN as u64;
    let mut cursor = FileCursor::within(source, ids_offset, msg_end)?;
    // A header that fails is §1's, at its first octet (#2268).
    let ids_header = section_header(&mut cursor).map_err(|e| {
        rules::located(
            e,
            FieldglassErrorLocation::section(IDS_SECTION_NUMBER, ids_offset),
        )
    })?;
    if ids_header.number != IDS_SECTION_NUMBER {
        return Err(FieldglassError::Parse(format!(
            "expected IDS (section {IDS_SECTION_NUMBER}) \
             immediately after IS, got section {}",
            ids_header.number
        ))
        .at(rules::at_octets(
            &rules::SECTION_ORDER,
            FieldglassErrorLocation::section(IDS_SECTION_NUMBER, ids_offset),
        ))
        .citing(&rules::SECTION_ORDER));
    }
    let at = cursor.position();
    let ids = parse_identification_with_header(section_bytes(&mut cursor, ids_header)?, ids_header)
        .map_err(|e| rules::in_section(e, IDS_SECTION_NUMBER, at))?;
    // Every `parse_*_with_header` below has held its declared length to the
    // bytes left in the message, so each skip stays inside it.
    cursor.skip(ids_header.length as usize)?;

    // FM 92 code form, Note 4: sections 2 to 7, 3 to 7 or 4 to 7 may repeat
    // before §8, each repeat a further field, and a section a repeat leaves out
    // stays in effect. So the walk reads one field at a time, carrying what the
    // next one inherits, until §8 is where the next section would start.
    let mut inherited = Inherited {
        lus_range: None,
        gds: None,
        bitmap: None,
    };
    let mut fields: Vec<Grib2Message> = Vec::new();
    // Each field's repairs, with its entry and its place in the message.
    let mut field_findings: Vec<(usize, u32, Finding)> = Vec::new();
    loop {
        let field = u32::try_from(fields.len() + 1).unwrap_or(u32::MAX);
        let entry = first_index + fields.len();
        let read = read_field(
            &mut cursor,
            field,
            end_section,
            whole,
            &mut inherited,
            Tables::of(ids.master_tables_version),
        );
        // A repair a field's walk records names its entry, and its field when
        // the message turns out to carry more than one, which is known only
        // once the walk is done: see below.
        // A field after the first names its entry and its place in the
        // message, so the error points at the field that failed (#1840). The
        // first field's errors are the message's, as they always were.
        let read = if field > 1 {
            read.map_err(|e| e.at(FieldglassErrorLocation::message(entry).in_field(field)))?
        } else {
            read?
        };
        let FieldRead {
            pds,
            drs,
            drs_offset,
            bms_range,
            ds_range,
            repairs,
        } = read;
        for f in repairs {
            field_findings.push((entry, field, f));
        }
        // An `Arc` clone: the fields a §3 applies to share it.
        let gds = Arc::clone(
            inherited
                .gds
                .as_ref()
                .expect("read_field requires §3 in the first field"),
        );
        fields.push(Grib2Message {
            message_index: entry,
            field_in_message: field,
            byte_offset: offset,
            is,
            ids,
            lus_range: inherited.lus_range,
            gds,
            pds,
            drs,
            drs_offset,
            bms_range,
            ds_range,
            multi_field: false,
        });
        // A prefix is read to its first field: what follows may not have
        // arrived, and a field cut short is not one to list.
        let ds_end = ds_range.start + ds_range.len;
        if !whole || ds_end >= end_section {
            break;
        }
        cursor.skip(ds_range.len as usize)?;
    }
    let multi = fields.len() > 1;
    if multi {
        for f in &mut fields {
            f.multi_field = true;
        }
    }
    for (entry, field, f) in field_findings {
        let mut place = FieldglassErrorLocation::message(entry);
        if multi {
            place = place.in_field(field);
        }
        found.push(relocated(f, &place));
    }
    Ok(fields)
}

/// `finding` with each place `outer` names that its own location does not.
fn relocated(finding: Finding, outer: &FieldglassErrorLocation) -> Finding {
    let mut place = finding.location().clone();
    place.fill_from(outer);
    let mut out = Finding::new(
        finding.rule(),
        finding.action(),
        place,
        finding.message().to_string(),
    );
    if let Some(n) = finding.byte_length() {
        out = out.with_byte_length(n);
    }
    if let Some(v) = finding.found() {
        out = out.with_found(v);
    }
    if let Some(v) = finding.expected() {
        out = out.with_expected(v);
    }
    if let Some(v) = finding.used() {
        out = out.with_used(v);
    }
    out
}

/// What [`read_field`] reads of one field: its own §4 and §5, where §5
/// starts, the §6 whose bitmap applies, §7, and what it found to repair or
/// read past, not yet placed in an entry.
struct FieldRead {
    pds: ProductDefinitionSection,
    drs: DataRepresentationSection,
    drs_offset: u64,
    bms_range: ByteRange,
    ds_range: ByteRange,
    repairs: Vec<Finding>,
}

/// The header of section `wanted` of a repeated field, refusing a repeat cut
/// short by the end section.
///
/// Without this a repeat that stops after its §5, say, reads the `7777` as the
/// start of a section header and fails on whatever that makes of it, or reads
/// a half field as a whole one. A repeat carries every section up to §7
/// (code form, Note 4), so reaching §8 first is a truncated message, and said
/// to be one.
fn repeat_header<S: ByteSource + ?Sized>(
    cursor: &mut FileCursor<'_, S>,
    field: u32,
    wanted: u8,
    end_section: u64,
) -> Result<SectionHeader, FieldglassError> {
    if field > 1 && cursor.position() >= end_section {
        return Err(FieldglassError::Parse(format!(
            "field {field} reaches the end section before its \
             section {wanted}; a repeated field carries every section up to 7 (FM 92 code \
             form, Note 4), so the message is cut short"
        ))
        .at(rules::at_octets(
            &rules::SECTION_REPEAT,
            FieldglassErrorLocation::section(8, end_section),
        ))
        .citing(&rules::SECTION_REPEAT));
    }
    let at = cursor.position();
    section_header(cursor).map_err(|e| {
        rules::located(
            e.citing(&rules::SECTION_LENGTH),
            FieldglassErrorLocation::section(wanted, at),
        )
    })
}

/// The refusal for the section header at `at`, numbered `got`, where section
/// `wanted` belongs: in a repeat after the first field, a fault of the
/// repeat; else of the order of a message's sections.
fn out_of_order(field: u32, wanted: u8, at: u64, detail: String) -> FieldglassError {
    let rule = if field > 1 {
        &rules::SECTION_REPEAT
    } else {
        &rules::SECTION_ORDER
    };
    FieldglassError::Parse(detail)
        .at(rules::at_octets(
            rule,
            FieldglassErrorLocation::section(wanted, at),
        ))
        .citing(rule)
}

/// One field's sections, from the cursor up to and including §7's header: §2
/// and §3 when the field carries them, then §4 to §7. Updates `inherited` with
/// what this field defines, and returns what is the field's own: §4, §5, the
/// §6 whose bitmap applies and §7.
///
/// The first field may start at §2 or §3, and must carry §3. A repeat may
/// start at §2, §3 or §4, and is refused when the end section comes before
/// its §7.
fn read_field<S: ByteSource + ?Sized>(
    cursor: &mut FileCursor<'_, S>,
    field: u32,
    end_section: u64,
    whole: bool,
    inherited: &mut Inherited,
    tables: Tables,
) -> Result<FieldRead, FieldglassError> {
    let first = field == 1;
    let mut repairs = Vec::new();
    let begins_at = cursor.position();
    let mut next = repeat_header(cursor, field, LUS_SECTION_NUMBER, end_section)?;
    if !first && !(LUS_SECTION_NUMBER..=PDS_SECTION_NUMBER).contains(&next.number) {
        return Err(out_of_order(
            field,
            PDS_SECTION_NUMBER,
            begins_at,
            format!(
                "after field {}'s section 7, expected section 2, 3 \
                 or 4 to begin field {field}, or the end section, got section {}",
                field - 1,
                next.number
            ),
        ));
    }
    let begins = next.number;

    // §2 LUS is optional; peek the next header and consume it only if it
    // claims to be section 2. Anything else (typically §3 GDS) is left
    // for the GDS step below.
    if next.number == LUS_SECTION_NUMBER {
        let at = cursor.position();
        let lus = parse_local_use_with_header(section_bytes(cursor, next)?, next)
            .map_err(|e| rules::in_section(e, LUS_SECTION_NUMBER, at))?;
        inherited.lus_range = Some(ByteRange::new(
            cursor.position(),
            u64::from(lus.section_length),
        ));
        cursor.skip(lus.section_length as usize)?;
        next = repeat_header(cursor, field, GDS_SECTION_NUMBER, end_section)?;
    }

    // §3 GDS — required by the WMO spec in every message, and in a repeat
    // that begins at §2 or §3.
    if first || begins <= GDS_SECTION_NUMBER {
        let at = cursor.position();
        if next.number != GDS_SECTION_NUMBER {
            return Err(out_of_order(
                field,
                GDS_SECTION_NUMBER,
                at,
                format!(
                    "expected GDS (section {GDS_SECTION_NUMBER}), \
                     got section {}",
                    next.number
                ),
            ));
        }
        let mut gds = parse_grid_definition_with_header(section_bytes(cursor, next)?, next)
            .map_err(|e| rules::in_section(e, GDS_SECTION_NUMBER, at))?;
        gds.section_offset = at;
        if let Some(f) = reserved_template(tables, GDS_SECTION_NUMBER, at, gds.template_number) {
            repairs.push(f);
        }
        if let Some(r) = crate::gds::earth_shape_repair(
            gds.template_number,
            section_bytes(cursor, next)?.get(14..).unwrap_or_default(),
        ) {
            repairs.push(
                Finding::new(
                    &rules::CODE_TABLE,
                    ReaderAction::Repaired,
                    FieldglassErrorLocation::section(GDS_SECTION_NUMBER, at + r.offset),
                    r.message,
                )
                .with_byte_length(r.octets)
                .with_found(r.found)
                .with_used(r.used),
            );
        }
        inherited.gds = Some(Arc::new(gds));
        cursor.skip(next.length as usize)?;
        next = repeat_header(cursor, field, PDS_SECTION_NUMBER, end_section)?;
    }

    // §4 PDS — required by the WMO spec in every message.
    let at = cursor.position();
    if next.number != PDS_SECTION_NUMBER {
        return Err(out_of_order(
            field,
            PDS_SECTION_NUMBER,
            at,
            format!(
                "expected PDS (section {PDS_SECTION_NUMBER}), \
                 got section {}",
                next.number
            ),
        ));
    }
    let pds = parse_product_definition_with_header(section_bytes(cursor, next)?, next)
        .map_err(|e| rules::in_section(e, PDS_SECTION_NUMBER, at))?;
    if let Some(f) = reserved_template(tables, PDS_SECTION_NUMBER, at, pds.template_number) {
        repairs.push(f);
    }
    cursor.skip(next.length as usize)?;

    // §5 DRS — required by the WMO spec in every message.
    let drs_offset = cursor.position();
    let drs_header = repeat_header(cursor, field, DRS_SECTION_NUMBER, end_section)?;
    if drs_header.number != DRS_SECTION_NUMBER {
        return Err(out_of_order(
            field,
            DRS_SECTION_NUMBER,
            drs_offset,
            format!(
                "expected DRS (section {DRS_SECTION_NUMBER}), \
                 got section {}",
                drs_header.number
            ),
        ));
    }
    let grid_points = inherited.gds.as_ref().map(|g| g.num_data_points);
    let drs = parse_data_representation_with_header(
        section_bytes(cursor, drs_header)?,
        drs_header,
        grid_points,
    )
    .map_err(|e| rules::in_section(e, DRS_SECTION_NUMBER, drs_offset))?;
    if let Some(f) = reserved_template(tables, DRS_SECTION_NUMBER, drs_offset, drs.template_number)
    {
        repairs.push(f);
    }
    // A template 5.1 section of eccodes' length, without WMO's octet 21, is
    // read in that layout (#2611, ADR-0025), and said so.
    if let Some((message, wmo)) = crate::drs::matrix_layout_repair(
        drs.template_number,
        section_bytes(cursor, drs_header)?
            .get(11..)
            .unwrap_or_default(),
        crate::drs::MatrixCounts {
            values: drs.num_data_points,
            points: grid_points,
        },
    ) {
        repairs.push(
            Finding::new(
                &rules::SECTION_LENGTH,
                ReaderAction::Repaired,
                FieldglassErrorLocation::section(DRS_SECTION_NUMBER, drs_offset),
                message,
            )
            .with_byte_length(u64::from(drs_header.length))
            .with_found(format!("{} octets", drs_header.length))
            .with_expected(format!("{wmo} octets"))
            .with_used("eccodes' layout"),
        );
    }
    cursor.skip(drs_header.length as usize)?;

    // §6 BMS — required by spec (its "indicator" byte signals
    // bitmap-present vs no-bitmap; we just record the byte range here
    // and defer body parsing to decode time).
    let bms_offset = cursor.position();
    let bms_header = repeat_header(cursor, field, BMS_SECTION_NUMBER, end_section)?;
    if bms_header.number != BMS_SECTION_NUMBER {
        return Err(out_of_order(
            field,
            BMS_SECTION_NUMBER,
            bms_offset,
            format!(
                "expected BMS (section {BMS_SECTION_NUMBER}), \
                 got section {}",
                bms_header.number
            ),
        ));
    }
    // The other sections' parsers validate their declared length against
    // the bytes available; BMS/DS are recorded lazily, so do it here.
    // Without this an oversized BMS length pushes the cursor past the end of
    // the message, and an oversized DS length records a range that over-reads
    // the source at decode time.
    if u64::from(bms_header.length) > cursor.remaining() {
        return Err(FieldglassError::Parse(format!(
            "BMS declares length {} but only {} {}",
            bms_header.length,
            counted(cursor.remaining(), "byte"),
            if cursor.remaining() == 1 {
                "remains"
            } else {
                "remain"
            }
        ))
        .at(rules::at_octets(
            &rules::SECTION_LENGTH,
            FieldglassErrorLocation::section(BMS_SECTION_NUMBER, bms_offset),
        ))
        .citing(&rules::SECTION_LENGTH));
    }
    let own_bms = ByteRange::new(cursor.position(), u64::from(bms_header.length));
    // The indicator octet, read here so a 254 can be pointed at the bitmap it
    // means. A §6 too short to hold one is left for the decode to refuse.
    let indicator = if bms_header.length as usize > BMS_INDICATOR_OFFSET {
        cursor
            .peek_up_to(BMS_INDICATOR_OFFSET + 1)?
            .get(BMS_INDICATOR_OFFSET)
            .copied()
    } else {
        None
    };
    let points = inherited.gds.as_ref().map_or(0, |g| g.num_data_points);
    let bms_range = match indicator {
        // "A bit map previously defined in the same GRIB message applies"
        // (Code Table 6.0): the last §6 that carried one, if it was defined
        // for as many points as this field's grid has. Anything else keeps
        // the field's own §6, which the decode refuses as it always has.
        Some(BMS_INDICATOR_PREVIOUS) => match inherited.bitmap {
            Some((range, defined_for)) if defined_for == points => range,
            _ => own_bms,
        },
        // 255 says no bitmap applies to this field. It defines none, so a 254
        // after it reaches past it to the last one that did.
        Some(BMS_INDICATOR_NONE) | None => own_bms,
        Some(_) => {
            inherited.bitmap = Some((own_bms, points));
            own_bms
        }
    };
    cursor.skip(bms_header.length as usize)?;
    // §5's count of values, where no bit map applies, against §3's points:
    // the decode reads §3's, so a §5 that says otherwise is repaired. Where a
    // bit map applies the count is held to its set bits at decode, the only
    // place they are counted.
    if indicator == Some(BMS_INDICATOR_NONE)
        && let Some(gds) = inherited.gds.as_deref()
        && let Some(f) = stale_value_count(gds, &drs, drs_offset, gds.num_data_points, false)
    {
        repairs.push(f);
    }

    // A prefix that ends inside §7's own header has a §7 of those few bytes,
    // which no level can be decoded from: the decode says so, and the header
    // is checked when the rest of it arrives.
    if !whole && cursor.remaining() < SECTION_HEADER_LEN as u64 {
        let ds_range = ByteRange::new(cursor.position(), cursor.remaining());
        return Ok(FieldRead {
            pds,
            drs,
            drs_offset,
            bms_range,
            ds_range,
            repairs,
        });
    }

    // §7 DS — required by spec. Same lazy treatment as §6: record the
    // byte range, decode on demand.
    let ds_offset = cursor.position();
    let ds_header = repeat_header(cursor, field, DS_SECTION_NUMBER, end_section)?;
    if ds_header.number != DS_SECTION_NUMBER {
        return Err(out_of_order(
            field,
            DS_SECTION_NUMBER,
            ds_offset,
            format!(
                "expected DS (section {DS_SECTION_NUMBER}), \
                 got section {}",
                ds_header.number
            ),
        ));
    }
    // A prefix's §7 is the part of it that is present.
    let ds_len = if !whole && u64::from(ds_header.length) > cursor.remaining() {
        cursor.remaining()
    } else {
        u64::from(ds_header.length)
    };
    if ds_len > cursor.remaining() {
        return Err(FieldglassError::Parse(format!(
            "DS declares length {} but only {} {}",
            ds_header.length,
            counted(cursor.remaining(), "byte"),
            if cursor.remaining() == 1 {
                "remains"
            } else {
                "remain"
            }
        ))
        .at(rules::at_octets(
            &rules::SECTION_LENGTH,
            FieldglassErrorLocation::section(DS_SECTION_NUMBER, ds_offset),
        ))
        .citing(&rules::SECTION_LENGTH));
    }
    // A §7 that runs over the `7777` ends inside §8. The decode reads it as
    // it says, end marker and all, so the oddity is reported, not repaired.
    let ds_end = ds_offset + ds_len;
    if whole && ds_end > end_section {
        repairs.push(
            Finding::new(
                &rules::SECTION_LENGTH,
                ReaderAction::ReadAsWritten,
                FieldglassErrorLocation::section(DS_SECTION_NUMBER, ds_offset),
                format!(
                    "section 7 states {ds_len} octets, which run {counted_a} into section 8's \
                     7777; the data are read as section 7 states",
                    counted_a = counted(ds_end - end_section, "octet")
                ),
            )
            .with_byte_length(4)
            .with_found(ds_len.to_string())
            .with_expected(format!("at most {}", end_section - ds_offset)),
        );
    }
    let ds_range = ByteRange::new(cursor.position(), ds_len);
    Ok(FieldRead {
        pds,
        drs,
        drs_offset,
        bms_range,
        ds_range,
        repairs,
    })
}

/// The finding for a §3, §4 or §5 template number its code table reserves,
/// in a message that follows the tables this build knows (#1061), or codes
/// missing. The reader keeps the message and reads the template as written:
/// a number it does not model is decoded as no template, and the decode says
/// so; one it models as a center's pre-standard template (NCEP's 5.40000 and
/// 5.40010, #307) is decoded as that template.
fn reserved_template(tables: Tables, section: u8, at: u64, number: u16) -> Option<Finding> {
    let (table, reserved) = match section {
        GDS_SECTION_NUMBER => (
            "3.1",
            crate::template_ranges::grid_template_reserved(number),
        ),
        PDS_SECTION_NUMBER => (
            "4.0",
            crate::template_ranges::product_template_reserved(number),
        ),
        _ => (
            "5.0",
            crate::template_ranges::data_template_reserved(number),
        ),
    };
    // Missing is missing in every version; a reserved number only in a
    // message that follows the tables this build knows (#1061).
    let missing = number == u16::MAX;
    if !missing && !(reserved && tables.reserved_may_be_defined().is_none()) {
        return None;
    }
    // The template number's octets: §3 13-14, §4 8-9, §5 10-11.
    let first = match section {
        GDS_SECTION_NUMBER => 12,
        PDS_SECTION_NUMBER => 7,
        _ => 9,
    };
    let what = if missing {
        "codes the template number missing".to_string()
    } else {
        format!("states template {section}.{number}, which Code Table {table} reserves")
    };
    Some(
        Finding::new(
            &rules::TEMPLATE_NUMBER,
            ReaderAction::ReadAsWritten,
            FieldglassErrorLocation::section(section, at + first),
            format!("section {section} {what}; the reader reads the section as written"),
        )
        .with_byte_length(2)
        .with_found(number.to_string()),
    )
}

/// The finding for a §5 count of values that is not the count of points §7
/// carries: `points`, §3's count where no bit map applies or the bit map's
/// set bits. `None` where they agree, and for a field the reader does not
/// decode as values on §3's points.
fn stale_value_count(
    gds: &GridDefinitionSection,
    drs: &DataRepresentationSection,
    drs_offset: u64,
    points: u32,
    bitmap: bool,
) -> Option<Finding> {
    // A grid past the cap is refused when decoded, which says so; a count
    // it would repair to is never read.
    if drs.num_data_points == points
        || usize::try_from(points).map_or(true, |p| p > MAX_GRID_POINTS)
        || gds.spherical_harmonic().is_some()
        || gds.bifourier().is_some()
        || matches!(gds.template, GridTemplate::Unsupported(_))
        || drs.matrix_simple().is_some()
        || matches!(
            drs.template,
            crate::drs::DataRepresentationTemplate::Unsupported(_)
        )
    {
        return None;
    }
    let against = if bitmap {
        "the bit map sets"
    } else {
        "section 3 has, with no bit map,"
    };
    Some(
        Finding::new(
            &rules::DATA_COUNT,
            ReaderAction::Repaired,
            FieldglassErrorLocation::section(DRS_SECTION_NUMBER, drs_offset + 5),
            format!(
                "section 5 states {} where {against} {}; the reader decodes {points}",
                counted(drs.num_data_points, "value"),
                counted(points, "point")
            ),
        )
        .with_byte_length(4)
        .with_found(drs.num_data_points.to_string())
        .with_expected(points.to_string())
        .with_used(points.to_string()),
    )
}

#[cfg(test)]
mod budget_tests {
    use super::{Fill, Grib2Reader};
    use fieldglass_core::{FieldglassError, ReaderAction};

    /// Checking a constant field, or a complex one's groups, without
    /// filling in the values finds what decoding every field whole finds
    /// (#2314): the same findings, in the same order, for every committed
    /// GRIB2 file, with no budget to stop either. A file of one message
    /// repeated is checked by its first copy, which is what the others
    /// would give; the budget fixtures are eight copies of fields that fill
    /// a gigabyte each.
    #[test]
    fn checking_without_the_values_finds_what_decoding_them_finds() {
        let mut dirs = vec![
            "tests/fixtures",
            "tests/validator_fixtures",
            "tests/fuzz_seeds",
            "../fieldglass/tests/fixtures",
            "../fieldglass-grib1/tests/other_edition",
        ];
        if cfg!(not(target_family = "wasm")) {
            dirs.push("../../extension/src/test/fixtures");
        }
        // The floors count only this crate's own folders, which a published
        // `.crate` carries too; the sibling folders are checked when present.
        let (mut files, mut checked) = (0, 0);
        for dir in dirs {
            let own = !dir.starts_with("..");
            let Ok(entries) = std::fs::read_dir(dir) else {
                assert!(dir.starts_with(".."), "{dir} is not readable");
                continue;
            };
            let mut paths: Vec<_> = entries.map(|e| e.expect("entry").path()).collect();
            paths.sort();
            for path in paths {
                let name = path.display().to_string();
                if !(name.ends_with(".grib2") || name.ends_with(".grb2")) {
                    continue;
                }
                let mut bytes = std::fs::read(&path).expect("reads");
                if let Ok(reader) = Grib2Reader::from_bytes(bytes.clone())
                    && let Some(first) = reader.messages.first()
                {
                    let len = first.is.total_length as usize;
                    if first.byte_offset == 0
                        && len > 0
                        && len < bytes.len()
                        && bytes.len().is_multiple_of(len)
                        && bytes.chunks(len).all(|m| m == &bytes[..len])
                    {
                        bytes.truncate(len);
                    }
                }
                let without =
                    Grib2Reader::validate_filling(bytes.clone(), 0, u64::MAX, Fill::ForChecks)
                        .expect("in memory");
                let with = Grib2Reader::validate_filling(bytes, 0, u64::MAX, Fill::Always)
                    .expect("in memory");
                assert_eq!(format!("{without:#?}"), format!("{with:#?}"), "{name}");
                if own {
                    files += 1;
                    checked += without.len();
                }
            }
        }
        assert!(files > 120, "only {files} of this crate's files");
        assert!(
            checked > 40,
            "only {checked} findings compared in this crate's files"
        );
    }

    /// A field counts at the values it decoded to when those are more than
    /// its sections state (#2267): a matrix field of 496 points of 1 x 2
    /// values each states 496 and decodes to 992 cells, so a budget of 1,000
    /// holds the first of three and stops at the second. Counted at what
    /// they state, two would fit.
    #[test]
    fn a_field_counts_at_the_values_it_decoded_to_when_more() {
        // Embedded, since a wasm32 test run reads no absolute path.
        let one = include_bytes!("../tests/fixtures/matrix_reshape_16x31.grib2").to_vec();
        let reader = Grib2Reader::from_bytes(one.clone()).expect("opens");
        assert_eq!(super::stated_points(&reader.messages[0]), 496);
        let cells = reader
            .decode_matrix_message(0)
            .expect("decodes")
            .values
            .len();
        assert_eq!(cells, 992);
        let found = Grib2Reader::validate_within(one.repeat(3), 1000).expect("in memory");
        let stopped: Vec<Option<usize>> = found
            .iter()
            .filter(|f| f.rule().id() == "fieldglass.grib2.validation-budget")
            .map(|f| f.location().message_index)
            .collect();
        assert_eq!(stopped, [Some(1)], "{found:#?}");
    }

    /// A field counts at §5's number of values when that is more than §3's
    /// number of points, since some decodes size by it (bi-Fourier's): an
    /// IEEE-packed field of 496 points whose §5 states 1,000 values counts
    /// at 1,000, so a budget of 1,500 holds the first of two. (A complex
    /// field would count at its groups, #2314.)
    #[test]
    fn a_field_counts_at_the_larger_of_its_two_stated_counts() {
        let mut one = include_bytes!("../tests/fixtures/ieee32_regular_latlon.grib2").to_vec();
        // §5 starts at 160; octets 6-9 are its number of values.
        one[165..169].copy_from_slice(&1000u32.to_be_bytes());
        let reader = Grib2Reader::from_bytes(one.clone()).expect("opens");
        assert_eq!(reader.messages[0].gds.num_data_points, 496);
        assert_eq!(super::stated_points(&reader.messages[0]), 1000);
        let found = Grib2Reader::validate_within(one.repeat(2), 1500).expect("in memory");
        let stopped: Vec<Option<usize>> = found
            .iter()
            .filter(|f| f.rule().id() == "fieldglass.grib2.validation-budget")
            .map(|f| f.location().message_index)
            .collect();
        assert_eq!(stopped, [Some(1)], "{found:#?}");
    }

    /// A message of `fields` constant fields of 496 points, all with a bit
    /// map setting every point: the first's in its own §6, and each later
    /// one's in its own §6 too when `own` holds, or reused from the first by
    /// a §6 of indicator 254 when it does not.
    fn bitmapped_constant_fields(fields: usize, own: bool) -> Vec<u8> {
        let r = include_bytes!("../tests/fixtures/rotated_latlon_surface.grib2");
        // §4 at 121, §5 at 155, §6 at 176 (indicator 255), §7 at 182, §8 at 187.
        bitmapped_fields(r, [121, 176, 182, 187], fields, own)
    }

    /// [`bitmapped_constant_fields`] of a one-field message of 496 points
    /// whose §4, §6 (indicator 255), §7 and §8 start at the octets `at`.
    fn bitmapped_fields(base: &[u8], at: [usize; 4], fields: usize, own: bool) -> Vec<u8> {
        let [s4, s6, s7, s8] = at;
        let mut inline = 68u32.to_be_bytes().to_vec();
        inline.extend_from_slice(&[6, 0]);
        inline.extend_from_slice(&[0xFF; 62]);
        let reused = [0, 0, 0, 6, 6, 254];
        let mut m = base[..s6].to_vec();
        m.extend_from_slice(&inline);
        m.extend_from_slice(&base[s7..s8]);
        for _ in 1..fields {
            m.extend_from_slice(&base[s4..s6]);
            m.extend_from_slice(if own { &inline } else { &reused });
            m.extend_from_slice(&base[s7..s8]);
        }
        m.extend_from_slice(b"7777");
        let total = m.len() as u64;
        m[8..16].copy_from_slice(&total.to_be_bytes());
        m
    }

    /// A constant field whose bit map is reused from an earlier field by §6
    /// indicator 254 counts at its points, since its checks unpack a bit map
    /// of every point for the six bytes of its own §6 (#2267): with a budget
    /// of 1,000, the fourth field of 496 points is where decoding stops. One
    /// whose bit map is its own counts at nothing, so the same fields with
    /// a bit map each never reach it.
    #[test]
    fn a_constant_field_with_a_reused_bitmap_counts_at_its_points() {
        let stopped = |file: Vec<u8>| -> Vec<Option<usize>> {
            let found = Grib2Reader::validate_within(file, 1000).expect("in memory");
            assert!(
                found
                    .iter()
                    .all(|f| f.rule().id() == "fieldglass.grib2.validation-budget"),
                "{found:#?}"
            );
            found.iter().map(|f| f.location().message_index).collect()
        };
        let reused = bitmapped_constant_fields(6, false);
        let reader = Grib2Reader::from_bytes(reused.clone()).expect("opens");
        assert_eq!(reader.message_count(), 6);
        assert!(!reader.messages[0].reuses_a_bitmap());
        assert!(reader.messages[1].reuses_a_bitmap());
        let found = Grib2Reader::validate_within(reused.clone(), 1000).expect("in memory");
        assert_eq!(
            found[0].message(),
            "validation stopped decoding values at this field: the fields before it count \
             992 and it counts 496 more, past the budget of 1000 one validation of this \
             file has (64 for each byte of the file, and at least 67108864). A field counts \
             at its points, or, when it is checked without its values, at what that check \
             reads instead: its groups in complex packing, and nothing when it is constant. \
             One that reuses an earlier field's bit map (§6 indicator 254) counts at its \
             points either way, and no field counts at fewer than the rows of its grid's \
             list. The values of this field and of the 2 fields after it are not decoded; \
             every message's sections were read and checked before any field was decoded"
        );
        assert_eq!(stopped(reused), [Some(3)]);
        assert_eq!(stopped(bitmapped_constant_fields(6, true)), []);
    }

    /// `complex_regular_latlon.grib2`: 496 points in complex packing (5.2)
    /// in 15 groups, its §5 at 160 and §7 at 213, `copies` times over.
    fn complex_fields(copies: usize) -> Vec<u8> {
        include_bytes!("../tests/fixtures/complex_regular_latlon.grib2").repeat(copies)
    }

    /// Where budget findings land when `file` is validated within `budget`.
    fn stops(file: Vec<u8>, budget: u64) -> Vec<Option<usize>> {
        Grib2Reader::validate_within(file, budget)
            .expect("in memory")
            .iter()
            .filter(|f| f.rule().id() == "fieldglass.grib2.validation-budget")
            .map(|f| f.location().message_index)
            .collect()
    }

    /// A complex field whose groups hold is checked without its values and
    /// counts at its groups (#2314): eight fields of 496 points in 15 groups
    /// count at 15 each, so a budget of 100 holds six and stops at the
    /// seventh. Counted at their points, not even the first would fit.
    #[test]
    fn a_complex_field_counts_at_its_groups() {
        let reader = Grib2Reader::from_bytes(complex_fields(1)).expect("opens");
        assert_eq!(super::complex_groups(&reader.messages[0]), Some(15));
        assert_eq!(super::stated_points(&reader.messages[0]), 496);
        assert_eq!(stops(complex_fields(8), 100), [Some(6)]);
        assert_eq!(stops(complex_fields(8), 120), []);
    }

    /// A complex field (5.2) of `points` points in one group 0 bits wide,
    /// whose references take no bits: its §5, from `complex_regular_latlon`'s.
    fn one_group_complex_drs(points: u32) -> Vec<u8> {
        let mut drs = complex_fields(1)[160..207].to_vec();
        drs[5..9].copy_from_slice(&points.to_be_bytes());
        drs[19] = 0;
        drs[31..35].copy_from_slice(&1u32.to_be_bytes());
        drs[35] = 0;
        drs[36] = 0;
        drs[37..41].copy_from_slice(&0u32.to_be_bytes());
        drs[41] = 1;
        drs[42..46].copy_from_slice(&points.to_be_bytes());
        drs[46] = 0;
        drs
    }

    /// A complex field counts at least at the rows of its grid's list too:
    /// six fields of one group over a shared §3 of 500 rows of 4 points
    /// count at 500 each, so a budget of 1,200 stops at the third, as for
    /// constant fields.
    #[test]
    fn a_complex_field_counts_at_least_at_the_rows_of_its_list() {
        let file = reduced_fields(6, 500, 4, &one_group_complex_drs(2000), &[0, 0, 0, 5, 7]);
        let reader = Grib2Reader::from_bytes(file.clone()).expect("opens");
        assert_eq!(super::complex_groups(&reader.messages[5]), Some(1));
        assert_eq!(
            reader.decode_message_values(5).expect("decodes").len(),
            2000
        );
        assert_eq!(stops(file.clone(), 1200), [Some(2)]);
        assert!(Grib2Reader::validate(file).expect("in memory").is_empty());
    }

    /// A complex field counts at its groups only up to its points: one that
    /// states 4,000,000,000 groups (§5 octets 32-35) is refused at its
    /// decode, as more groups than points, and not stopped by the budget.
    #[test]
    fn a_complex_field_counts_at_no_more_than_its_points() {
        let mut file = complex_fields(1);
        file[191..195].copy_from_slice(&4_000_000_000u32.to_be_bytes());
        let found = Grib2Reader::validate(file).expect("in memory");
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].severity().name(), "fatal");
        assert_eq!(found[0].location().message_index, Some(0));
    }

    /// A complex field whose groups do not hold is decoded, for the refusal
    /// its decode gives, and counts at its points, so it is decoded only
    /// when those fit the budget (#2314). Its last group's length (§5 octets
    /// 43-46) one more than the field holds: between two that hold, with a
    /// budget of 520, it is refused and counts at 496, and the third (15
    /// more) is past the budget; with a budget of 500 it is past it itself.
    #[test]
    fn a_complex_field_whose_groups_do_not_hold_counts_at_its_points() {
        let good = complex_fields(1);
        let mut bad = good.clone();
        let last = u32::from_be_bytes(bad[202..206].try_into().expect("4 octets"));
        bad[202..206].copy_from_slice(&(last + 1).to_be_bytes());
        let alone = Grib2Reader::validate(bad.clone()).expect("in memory");
        assert_eq!(alone.len(), 1, "{alone:#?}");
        let file = [good.clone(), bad, good].concat();
        let found = Grib2Reader::validate_within(file.clone(), 520).expect("in memory");
        let at: Vec<(&str, Option<usize>)> = found
            .iter()
            .map(|f| (f.rule().id(), f.location().message_index))
            .collect();
        assert_eq!(
            at,
            [
                (alone[0].rule().id(), Some(1)),
                ("fieldglass.grib2.validation-budget", Some(2))
            ],
            "{found:#?}"
        );
        assert_eq!(stops(file.clone(), 500), [Some(1)]);
        assert_eq!(stops(file, 530), []);
    }

    /// A complex field refused before its groups are read counts at its
    /// points, as any refused field does: with §3 stating 495 points (octets
    /// 7-10), not 31 x 16, it is refused at 496 (and §5's 496 values are
    /// repaired on open), and the field after it (15 more) is past a budget
    /// of 500.
    #[test]
    fn a_refused_complex_field_counts_at_its_points() {
        let good = complex_fields(1);
        let mut bad = good.clone();
        bad[60..64].copy_from_slice(&495u32.to_be_bytes());
        let found = Grib2Reader::validate_within([bad, good].concat(), 500).expect("in memory");
        let at: Vec<(&str, Option<usize>)> = found
            .iter()
            .filter(|f| f.rule().id() != "grib2.data.count")
            .map(|f| (f.rule().id(), f.location().message_index))
            .collect();
        assert_eq!(
            at,
            [
                ("grib2.grid.point-count", Some(0)),
                ("fieldglass.grib2.validation-budget", Some(1))
            ],
            "{found:#?}"
        );
    }

    /// A complex field whose bit map §6 indicator 254 reuses from an earlier
    /// field counts at its points, since its checks unpack a bit map of
    /// every point that it does not pay for: four fields of 496 points in a
    /// message, the first with its own bit map, count at 15 and then 496
    /// each, so a budget of 1,000 stops at the third. With a bit map of
    /// their own, all four count at 15.
    #[test]
    fn a_complex_field_with_a_reused_bitmap_counts_at_its_points() {
        let c = complex_fields(1);
        // §4 at 126, §6 at 207 (indicator 255), §7 at 213, §8 at 1095.
        let reused = bitmapped_fields(&c, [126, 207, 213, 1095], 4, false);
        let reader = Grib2Reader::from_bytes(reused.clone()).expect("opens");
        assert_eq!(reader.message_count(), 4);
        assert!(reader.messages[1].reuses_a_bitmap());
        assert!(
            Grib2Reader::validate(reused.clone())
                .expect("in memory")
                .is_empty()
        );
        assert_eq!(stops(reused, 1000), [Some(2)]);
        let own = bitmapped_fields(&c, [126, 207, 213, 1095], 4, true);
        assert_eq!(stops(own, 1000), []);
    }

    /// A message of `fields` constant fields that repeat §4 to §7 over one
    /// reduced lat/lon §3 of `rows` rows of `width` points each, no bit map.
    fn reduced_constant_fields(fields: usize, rows: u32, width: u16) -> Vec<u8> {
        let p = include_bytes!("../tests/fixtures/reduced_latlon_10deg.grib2");
        // §5 at 181, §6 at 202.
        let mut drs = p[181..202].to_vec();
        drs[5..9].copy_from_slice(&(rows * u32::from(width)).to_be_bytes());
        drs[19] = 0;
        reduced_fields(fields, rows, width, &drs, &[0, 0, 0, 5, 7])
    }

    /// [`reduced_constant_fields`] packed by the §5 `drs` and §7 `ds` given.
    fn reduced_fields(fields: usize, rows: u32, width: u16, drs: &[u8], ds: &[u8]) -> Vec<u8> {
        let p = include_bytes!("../tests/fixtures/reduced_latlon_10deg.grib2");
        // §3 at 37 (its list of 2-octet row widths from octet 73), §4 at 147.
        let points = rows * u32::from(width);
        let mut gds = p[37..109].to_vec();
        gds[0..4].copy_from_slice(&(72 + 2 * rows).to_be_bytes());
        gds[6..10].copy_from_slice(&points.to_be_bytes());
        gds[34..38].copy_from_slice(&rows.to_be_bytes());
        for _ in 0..rows {
            gds.extend_from_slice(&width.to_be_bytes());
        }
        let mut m = p[..37].to_vec();
        m.extend_from_slice(&gds);
        for _ in 0..fields {
            m.extend_from_slice(&p[147..181]);
            m.extend_from_slice(drs);
            m.extend_from_slice(&[0, 0, 0, 6, 6, 255]);
            m.extend_from_slice(ds);
        }
        m.extend_from_slice(b"7777");
        let total = m.len() as u64;
        m[8..16].copy_from_slice(&total.to_be_bytes());
        m
    }

    /// A reduced grid is capped at the raster its rows expand into, its widest
    /// row by its rows, not at the points it stores: 1,100 rows of 1 point and
    /// one of 65,535 store 66,635 and expand to 72,154,035, past the cap of
    /// 67,108,864, so the field is refused, constant though it is. Its list's
    /// width is one of the checks [`super::SharedLists`] keeps for a §3.
    #[test]
    fn a_reduced_grid_past_the_cap_as_a_raster_is_refused() {
        let mut file = reduced_constant_fields(1, 1101, 1);
        // §3 at 37, its number of points at octets 7-10 and its list from
        // octet 73; §5 at 2,345, its number of values at octets 6-9.
        let stored = 1100 + 65_535u32;
        file[43..47].copy_from_slice(&stored.to_be_bytes());
        file[109 + 2 * 1100..109 + 2 * 1101].copy_from_slice(&u16::MAX.to_be_bytes());
        assert_eq!(file[2345 + 4], 5);
        file[2350..2354].copy_from_slice(&stored.to_be_bytes());
        let found = Grib2Reader::validate(file.clone()).expect("in memory");
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].rule().id(), "fieldglass.grib2.point-limit");
        assert_eq!(found[0].action(), ReaderAction::Refused);
        assert_eq!(
            found[0].message(),
            "the raster a reduced grid of 1101 rows expands to has 72154035 points, more \
             than the 67108864 this reader decodes in one field. The file may be fine, or \
             it may be damaged."
        );
        // A limit of the reader, not damage (#2556).
        let err = Grib2Reader::from_bytes(file.clone())
            .expect("opens")
            .decode_message_values(0)
            .expect_err("past the cap");
        assert!(
            matches!(err.kind(), FieldglassError::UnsupportedSection(_)),
            "{err}"
        );

        // A list that does not add up to §3's count is damage, past the cap
        // as under it, and is found first.
        file[43..47].copy_from_slice(&(stored - 1).to_be_bytes());
        file[2350..2354].copy_from_slice(&(stored - 1).to_be_bytes());
        let found = Grib2Reader::validate(file).expect("in memory");
        let rules: Vec<&str> = found.iter().map(|f| f.rule().id()).collect();
        assert_eq!(rules, ["grib2.grid.pl-sum"], "{found:#?}");
    }

    /// Every field counts at least at the rows of its grid's list of points
    /// per row, whether or not it is constant, which a §3 shared by repeated
    /// fields does not pay for (#2267). The checks walk the list once for
    /// all of them (#2312), and the count stays as a guard. Six
    /// constant fields of 500 rows of 4 points count at 500 each, so a budget
    /// of 1,200 stops at the third. Counted at nothing they never would, and
    /// counted at their 2,000 points the first would not fit.
    #[test]
    fn a_field_counts_at_least_at_the_rows_of_its_list() {
        let file = reduced_constant_fields(6, 500, 4);
        let reader = Grib2Reader::from_bytes(file.clone()).expect("opens");
        assert_eq!(reader.message_count(), 6);
        assert_eq!(
            reader.decode_message_values(5).expect("decodes").len(),
            2000
        );
        let found = Grib2Reader::validate_within(file.clone(), 1200).expect("in memory");
        let stopped: Vec<Option<usize>> =
            found.iter().map(|f| f.location().message_index).collect();
        assert_eq!(stopped, [Some(2)], "{found:#?}");
        assert_eq!(found[0].rule().id(), "fieldglass.grib2.validation-budget");
        // A file's own budget holds every one of them.
        assert!(Grib2Reader::validate(file).expect("in memory").is_empty());
    }

    /// The fields that share one §3 walk its list of points per row once
    /// between them, not once each (#2312): six fields over one §3 of 500
    /// rows are one walk, the same fields in two messages are two, and they
    /// give the same findings as before. A session decoding a field asks for
    /// its own.
    #[test]
    fn fields_that_share_a_section_3_walk_its_list_once() {
        use crate::gds::LIST_WALKS;
        let walks = |run: &dyn Fn()| {
            LIST_WALKS.with(|n| n.set(0));
            run();
            LIST_WALKS.with(std::cell::Cell::get)
        };
        let one = reduced_constant_fields(6, 500, 4);
        let reader = Grib2Reader::from_bytes(one.clone()).expect("opens");
        assert!(std::sync::Arc::ptr_eq(
            &reader.messages[0].gds,
            &reader.messages[5].gds
        ));
        let validate = |file: &[u8]| Grib2Reader::validate(file.to_vec()).expect("in memory");
        assert_eq!(walks(&|| assert!(validate(&one).is_empty())), 1);
        let two = [one.clone(), one.clone()].concat();
        assert_eq!(walks(&|| assert!(validate(&two).is_empty())), 2);
        // The guard still counts each field at its rows.
        assert_eq!(stops(one.clone(), 1200), [Some(2)]);
        assert_eq!(
            walks(&|| {
                reader.decode_message_values(0).expect("decodes");
                reader.decode_message_values(1).expect("decodes");
            }),
            2
        );
        // An area cut whose list counts full circles, which this build
        // refuses as unsupported, is walked once too: its check is the
        // costliest walk of a list.
        let cut = sub_area_constant_fields(6, 500, 4);
        let reader = Grib2Reader::from_bytes(cut.clone()).expect("opens");
        let list = reader.messages[0].gds.list_checks().expect("a list");
        assert!(list.full_circles_over_part_of_one);
        assert!(matches!(
            reader.decode_message_values(5),
            Err(crate::FieldglassError::UnsupportedSection(_))
        ));
        assert_eq!(walks(&|| assert!(validate(&cut).is_empty())), 1);
    }

    /// A message of `fields` constant fields over one §3 of template 3.40,
    /// a reduced Gaussian grid of `rows` rows from 0° to 90° east, whose
    /// list counts the `per_row` points of each full circle (Code Table 3.11
    /// code 1) and whose §3 counts the points inside the corners: the area
    /// cut this build refuses as unsupported (#1773), and whose check walks
    /// the list row by row (`reduced_gaussian_sub_area_points`).
    fn sub_area_constant_fields(fields: usize, rows: u32, per_row: u16) -> Vec<u8> {
        let p = include_bytes!("../tests/fixtures/reduced_latlon_10deg.grib2");
        let pl = vec![u32::from(per_row); rows as usize];
        let stored = fieldglass_core::reduced_gaussian_sub_area_points(0.0, 90.0, &pl, 1e-6)
            .and_then(|n| u32::try_from(n).ok())
            .expect("an area cut");
        // §3 header, then template 3.40 from octet 15, then the list.
        let mut g = Vec::new();
        g.extend_from_slice(&(72 + 2 * rows).to_be_bytes());
        g.extend_from_slice(&[3, 0]);
        g.extend_from_slice(&stored.to_be_bytes());
        g.push(2); // list octet size
        g.push(1); // the list counts full circles
        g.extend_from_slice(&40u16.to_be_bytes());
        g.push(6); // a sphere of radius 6,371,229 m
        g.extend_from_slice(&[0xFF; 15]); // its radius and axes, missing
        g.extend_from_slice(&u32::MAX.to_be_bytes()); // Ni missing
        g.extend_from_slice(&rows.to_be_bytes()); // Nj
        g.extend_from_slice(&0u32.to_be_bytes()); // basic angle
        g.extend_from_slice(&u32::MAX.to_be_bytes()); // its subdivisions
        g.extend_from_slice(&89_000_000u32.to_be_bytes()); // La1
        g.extend_from_slice(&0u32.to_be_bytes()); // Lo1
        g.push(48); // resolution and component flags
        g.extend_from_slice(&(0x8000_0000u32 | 89_000_000).to_be_bytes()); // La2
        g.extend_from_slice(&90_000_000u32.to_be_bytes()); // Lo2
        g.extend_from_slice(&u32::MAX.to_be_bytes()); // Di
        g.extend_from_slice(&(rows / 2).to_be_bytes()); // N
        g.push(0); // scanning mode
        assert_eq!(g.len(), 72);
        for _ in 0..rows {
            g.extend_from_slice(&per_row.to_be_bytes());
        }
        // §0 and §1, then §4 to §7 of 0-bit simple packing with no bit map.
        let mut drs = p[181..202].to_vec();
        drs[5..9].copy_from_slice(&stored.to_be_bytes());
        drs[19] = 0;
        let mut m = p[..37].to_vec();
        m.extend_from_slice(&g);
        for _ in 0..fields {
            m.extend_from_slice(&p[147..181]);
            m.extend_from_slice(&drs);
            m.extend_from_slice(&[0, 0, 0, 6, 6, 255]);
            m.extend_from_slice(&[0, 0, 0, 5, 7]);
        }
        m.extend_from_slice(b"7777");
        let total = m.len() as u64;
        m[8..16].copy_from_slice(&total.to_be_bytes());
        m
    }

    /// A constant field gets every check its decode makes (#2267), the
    /// scanning-mode refusal after the values included: alternate rows (§3
    /// Flag Table 3.4 bit 4) with j-consecutive points (bit 3).
    #[test]
    fn a_constant_field_is_refused_where_its_decode_is() {
        use super::Fill;
        let mut one = include_bytes!("../tests/fixtures/rotated_latlon_surface.grib2").to_vec();
        let reader = Grib2Reader::from_bytes(one.clone()).expect("opens");
        assert!(matches!(
            reader.values_or_constant(0, Fill::ForChecks, &super::SharedLists::default()),
            Ok(super::Checked::WithoutValues)
        ));
        // §3 starts at 37; octet 72 is its scanning mode.
        one[37 + 71] = 0x30;
        let reader = Grib2Reader::from_bytes(one).expect("opens");
        assert!(reader.decode_message_values(0).is_err());
        assert!(
            reader
                .values_or_constant(0, Fill::ForChecks, &super::SharedLists::default())
                .is_err()
        );
    }
}
