use crate::bds::{
    BDS_HEADER_PREFIX, BdsHeader, decode_values, parse_bds_header, parse_bds_header_prefix,
};
use crate::bms::{Bitmap, bits_held, parse_bitmap};
use crate::gds::{GridDescription, parse_grid_description};
use crate::is::{IndicatorSection, parse_indicator};
use crate::packing::matrix::{decode_matrix_of_values, is_matrix_of_values};
use crate::packing::simple::simple_values_held;
use crate::packing::spherical::{SpectralCoefficients, decode_spectral, spectral_counts_disagree};
use crate::pds::{ProductDefinition, parse_product_definition};
use crate::tables::LevelValue;
use fieldglass_core::bytes::{
    ByteRange, ByteSource, FileCursor, find_forward, read_at, read_exact, read_head,
};
use fieldglass_core::error::{counted, unless_source_failed};
use fieldglass_core::sht::SpectralTruncation;
use fieldglass_core::{
    FieldglassError, FieldglassErrorLocation, GlobalGrid, StoredRuns, SynthesizedField,
};
use std::borrow::Cow;

/// One message located in the file, with its sections parsed and its data
/// section left as a byte range to decode on demand.
///
/// The offsets are `u64` because they address a file, not a buffer: a
/// [`Grib1Reader`] over a [`ByteSource`] may be reading one far larger than a
/// 32-bit `usize` can index (#697).
#[derive(Debug, Clone, PartialEq)]
pub struct Grib1Message {
    /// Position of the message in the reader — the index the decode entry
    /// points take. The position in the file for a scanned reader; `0` for one
    /// built by [`Grib1Reader::from_message_at`], which holds only that message.
    pub(crate) message_index: usize,
    /// Byte offset of the message's `GRIB` magic within the file.
    pub(crate) byte_offset: u64,
    /// Section 0, parsed.
    pub(crate) is: IndicatorSection,
    /// Section 1, parsed.
    pub(crate) pds: ProductDefinition,
    /// Section 2, parsed, or `None` when the message declares no GDS — the
    /// grid is then whatever `pds().grid_number` predefines.
    pub(crate) gds: Option<GridDescription>,
    /// Byte range of the Bit Map Section within the file, if one is present.
    pub(crate) bms_range: Option<ByteRange>,
    /// Byte range of the Binary Data Section within the file.
    pub(crate) bds_range: ByteRange,
    /// N, PDS octets 22-23, which [`ProductDefinition`] does not carry.
    /// Recorded while the scan holds the PDS, so
    /// [`Grib1Reader::number_included`] costs no second read (#1684).
    number_included: u16,
    /// The ensemble member the center's PDS extension names, read while the
    /// scan holds the PDS, as `number_included` is (#1793).
    ensemble_member: Option<u8>,
}

/// A decoded matrix-of-values field (`grid_simple_matrix` with
/// `matrixOfValues = 1`): an `nr × nc` matrix at every grid point rather than a
/// single value. `values` is `ni · nj · nr · nc` long, grid-point major in scan
/// order with each point's `nr·nc` matrix cells stored consecutively; `None`
/// marks a bitmap-masked cell or grid point. Such a field is not a single
/// renderable 2-D panel, which is why it has its own decode entry rather than
/// flowing through [`Grib1Reader::decode_message_values`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct MatrixField {
    /// Grid columns (points per row).
    pub ni: usize,
    /// Grid rows.
    pub nj: usize,
    /// First matrix dimension.
    pub nr: usize,
    /// Second matrix dimension.
    pub nc: usize,
    /// Flattened values, length `ni·nj·nr·nc`.
    pub values: Vec<Option<f64>>,
}

/// Byte index of the PDS `p1` (forecast period) octet within a GRIB1 message,
/// counted from the start of the IS. The IS is 8 bytes; `p1` sits at PDS
/// offset 18 (octet 19 in 1-indexed WMO terminology).
pub(crate) const PDS_P1_OFFSET_FROM_MESSAGE_START: usize = 8 + 18;

/// GRIB1's section numbers, as a [`FieldglassErrorLocation`] names them: the PDS is section
/// 1, the GDS 2, the BMS 3 and the BDS 4.
const SECTION_PDS: u8 = 1;
/// See [`SECTION_PDS`].
const SECTION_GDS: u8 = 2;
/// See [`SECTION_PDS`].
const SECTION_BMS: u8 = 3;
/// See [`SECTION_PDS`].
const SECTION_BDS: u8 = 4;

impl Grib1Message {
    /// Where the BDS is, for an error about the data (#1072).
    fn data_location(&self) -> FieldglassErrorLocation {
        FieldglassErrorLocation::section(SECTION_BDS, self.bds_range.start)
            .in_message(self.message_index)
    }

    /// Position of the message in the reader — the index the decode entry
    /// points take. The position in the file for a scanned reader; `0` for one
    /// built by [`Grib1Reader::from_message_at`], which holds only that message.
    #[must_use]
    pub fn message_index(&self) -> usize {
        self.message_index
    }

    /// Byte offset of the message's `GRIB` magic within the file.
    #[must_use]
    pub fn byte_offset(&self) -> u64 {
        self.byte_offset
    }

    /// Section 0, the Indicator Section.
    #[must_use]
    pub fn is(&self) -> &IndicatorSection {
        &self.is
    }

    /// Section 1, the Product Definition Section.
    #[must_use]
    pub fn pds(&self) -> &ProductDefinition {
        &self.pds
    }

    /// Section 2, the Grid Description Section, or `None` when the message
    /// declares none. The grid is then whatever `pds().grid_number`
    /// predefines (see [`predefined_grid`](crate::predefined_grid)).
    #[must_use]
    pub fn gds(&self) -> Option<&GridDescription> {
        self.gds.as_ref()
    }

    /// Why this message has no grid to decode onto, or `None` when
    /// [`Self::gds`] gives one (#1061).
    ///
    /// With no GDS the PDS grid number (octet 7) names the grid. 255 means
    /// "defined in the GDS" (ON388 Table B), so 255 with no GDS is a damaged
    /// message: [`FieldglassError::Parse`]. Any other number is a catalogued
    /// grid this build does not know, which is valid and not read here:
    /// [`FieldglassError::UnsupportedSection`].
    #[must_use]
    pub fn missing_grid_refusal(&self) -> Option<FieldglassError> {
        self.gds.is_none().then(|| self.no_grid_refusal())
    }

    /// [`Self::missing_grid_refusal`] for a message known to have no GDS.
    fn no_grid_refusal(&self) -> FieldglassError {
        match self.pds.grid_number {
            255 => FieldglassError::Parse(
                "the message has no GDS, and its grid number, 255, says the grid is \
                 defined in one"
                    .to_string(),
            ),
            n => FieldglassError::UnsupportedSection(format!(
                "the message has no GDS, and its predefined grid number, {n}, is not one \
                 this build knows"
            )),
        }
    }

    /// Byte range of the Bit Map Section within the file, if one is present.
    #[must_use]
    pub fn bms_range(&self) -> Option<ByteRange> {
        self.bms_range
    }

    /// Byte range of the Binary Data Section within the file.
    #[must_use]
    pub fn bds_range(&self) -> ByteRange {
        self.bds_range
    }

    /// Absolute file-byte offset of the PDS `p1` octet for this message.
    pub fn pds_p1_offset(&self) -> u64 {
        self.byte_offset + PDS_P1_OFFSET_FROM_MESSAGE_START as u64
    }
}

/// Hard cap on `ni * nj` for `decode_message_values`.
///
/// An alias of [`fieldglass_core::MAX_FIELD_POINTS`], which is where the number
/// and the reasoning for it live: every reader that materializes one field is
/// held to the same bar, and three crates used to state it separately with two
/// of them disagreeing (#707). The name stays because it is public API.
pub const MAX_GRID_POINTS: usize = fieldglass_core::MAX_FIELD_POINTS;

/// Which decode entry point a message routes to.
///
/// GRIB1 has three shapes of payload behind one file format, and each has its
/// own method on [`Grib1Reader`] because none of them is one `Option<f64>` per
/// grid point in the same sense as the others. Deciding between them takes both
/// the GDS grid type *and* the BDS flags — a `grid_simple_matrix` message with
/// `matrixOfValues = 0` is an ordinary scalar field despite its label — so a
/// consumer that routes on the packing label alone gets it wrong. Ask this
/// instead.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grib1MessageKind {
    /// One value per grid point: [`Grib1Reader::decode_message_values`].
    Grid,
    /// Spherical-harmonic coefficients:
    /// [`Grib1Reader::decode_spectral_message`], or
    /// [`Grib1Reader::synthesize_spectral_message`] to put them on a grid.
    Spectral,
    /// An `NR × NC` matrix at every grid point:
    /// [`Grib1Reader::decode_matrix_message`].
    Matrix,
    /// No entry point applies: the index is out of range, the message declares
    /// no grid this parser resolves (no GDS and no known predefined grid, or an
    /// unmodeled grid type), or its BDS header does not parse.
    Unsupported,
}

/// A GRIB1 file: where its bytes come from, and every message found in them.
///
/// The bytes are read through a [`ByteSource`] ([ADR-0005], #697), so the same
/// reader runs over a buffer, over ranges a host has already fetched, or over
/// a transport. `S` defaults to `Vec<u8>`, which is what
/// [`from_bytes`](Self::from_bytes) builds and what every caller that holds the
/// whole file already has.
///
/// Every decode entry point resolves the sections it reads — the BDS, and the
/// BMS when there is one — prefetches them in one batch, and reads exactly
/// those. The scan that finds the messages reads in growing windows rather than
/// a byte at a time; see [`from_source`](Self::from_source).
///
/// [ADR-0005]: https://github.com/openfieldglass/fieldglass/blob/master/docs/decisions/0005-byte-access-and-the-remote-seam.md
// No `Clone` and no `PartialEq`, deliberately (#556). By default this owns
// the whole file buffer, so a derived `Clone` would duplicate it silently at a
// call site that reads like a cheap copy, and two readers over identical bytes
// are not a comparison anyone needs to make. It is a handle, not a value.
#[derive(Debug)]
pub struct Grib1Reader<S = Vec<u8>> {
    source: S,
    /// Every message in the file, in the order they appear in it.
    pub(crate) messages: Vec<Grib1Message>,
}

impl Grib1Reader<Vec<u8>> {
    /// Parse a GRIB1 file from raw bytes, scanning for all messages.
    pub fn from_bytes(data: Vec<u8>) -> Result<Self, FieldglassError> {
        Self::from_source(data)
    }

    /// The file's raw bytes, which the reader already owns.
    ///
    /// Exposed so a caller that needs the original octets — patching a PDS
    /// field, say — can borrow them instead of keeping a second copy of the
    /// whole file alongside the reader (#411). Only a reader over an in-memory
    /// buffer has a whole file to lend; one over any other [`ByteSource`]
    /// reads [`source`](Self::source) by range instead.
    pub fn bytes(&self) -> &[u8] {
        &self.source
    }
}

impl<S: ByteSource> Grib1Reader<S> {
    /// Scan `source` for every GRIB1 message in it.
    ///
    /// Anything that is not the start of an edition-1 message — leading
    /// garbage, a GRIB2 message, the letters `GRIB` inside a payload — is
    /// stepped over one byte at a time, exactly as a buffer scan would. The
    /// bytes behind that search come in growing windows (see
    /// [`fieldglass_core::bytes::find_forward`]), so skipping costs a handful
    /// of reads rather than one per byte. Each message found then costs a few
    /// more: its indicator, its trailing `7777`, and a window over its
    /// PDS/GDS/BMS headers. Its data is not read.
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
    /// them is not read. Message offsets are still the file's.
    ///
    /// For a host that knows where the first message starts from something
    /// other than the scan, such as
    /// [`Detection::message_start`](fieldglass_core::Detection::message_start)
    /// after the bytes before it were read past as a repair (#2265). A
    /// `start` at or past the end of the source finds no message.
    pub fn from_source_starting_at(source: S, start: u64) -> Result<Self, FieldglassError> {
        let messages = scan_messages(&source, start)?;
        Ok(Self { source, messages })
    }

    /// Read the one message whose `GRIB` magic sits at `offset`, without
    /// scanning anything else.
    ///
    /// What a sidecar index makes possible: an `.idx` line says where a message
    /// begins, so a host fetches that range and decodes it here, and the source
    /// need hold nothing but the message's own bytes. The result is a reader of
    /// exactly one message, at index `0`, whose byte offsets are still the
    /// file's — so they match the ranges the index gave.
    ///
    /// Errors, rather than searching, when `offset` is not the start of an
    /// edition-1 message.
    pub fn from_message_at(source: S, offset: u64) -> Result<Self, FieldglassError> {
        let message = read_message_at(&source, offset, 0)?;
        Ok(Self {
            source,
            messages: vec![message],
        })
    }

    /// Where the reader's bytes come from.
    pub fn source(&self) -> &S {
        &self.source
    }

    /// How many messages the scan found. Message indices run `0..this`.
    pub fn message_count(&self) -> usize {
        self.messages.len()
    }

    /// Every message in the file, in the order they appear in it. Message `i`
    /// here is what decode index `i` reads.
    #[must_use]
    pub fn messages(&self) -> &[Grib1Message] {
        &self.messages
    }

    /// The message a decode index names, or `None` past
    /// [`message_count`](Self::message_count).
    #[must_use]
    pub fn message(&self, message_index: usize) -> Option<&Grib1Message> {
        self.messages.get(message_index)
    }

    /// The fixed header of a message's Binary Data Section (Section 4): how
    /// its values are packed, the reference value, the binary scale and the
    /// bits per value, and the extended header a complex or spectral packing
    /// carries. It reads the whole section, and refuses one shorter than the
    /// length its header states, as a decode would, but decodes no values;
    /// [`try_packing_label`](Self::try_packing_label) reads only the header's bytes.
    ///
    /// # Errors
    ///
    /// [`FieldglassError::OutOfRange`] past the last message, a read error
    /// from the source, or [`FieldglassError::Parse`] when the section is too
    /// short for the header it declares.
    // Hidden, with the header types, for the crate's integration tests; see
    // the comment on their re-export in `lib.rs` (#2085).
    #[doc(hidden)]
    pub fn bds_header(&self, message_index: usize) -> Result<BdsHeader, FieldglassError> {
        let msg = self
            .messages
            .get(message_index)
            .ok_or_else(|| FieldglassError::out_of_range(message_index, self.messages.len()))?;
        let bds_bytes = self.prefetch_then_read(&[msg.bds_range])?;
        parse_bds_header(&bds_bytes).map_err(|e| e.at(msg.data_location()))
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

    /// eccodes-style `packingType` label for one message's BDS, or `None` if
    /// the index is out of range or the BDS header can't be parsed.
    ///
    /// Metadata only, and **bounded**: it reads at most
    /// the first 18 bytes of the section
    /// and never the packed data. It used to prefetch and read the whole BDS to
    /// parse eleven bytes of it, which over a buffer is free and over a transport
    /// downloads the field to answer a metadata question — once per message in a
    /// listing (#709).
    ///
    /// # Errors
    ///
    /// A failure of the source reading the header
    /// ([`FieldglassError::is_source_failure`]): it says nothing about the
    /// header, so it is not answered as one that does not parse (#2512).
    pub fn try_packing_label(
        &self,
        message_index: usize,
    ) -> Result<Option<&'static str>, FieldglassError> {
        Ok(unless_source_failed(self.bds_header_prefix(message_index))?
            .map(|(_, header)| header.packing_type_label()))
    }

    /// [`try_packing_label`](Self::try_packing_label), with `None` for a
    /// failure of the source as well, so a failed read is not told apart from
    /// a header that does not parse.
    #[deprecated(
        since = "0.7.0",
        note = "answers `None` for a failed read too; use `try_packing_label`"
    )]
    #[must_use]
    pub fn packing_label(&self, message_index: usize) -> Option<&'static str> {
        self.try_packing_label(message_index).ok().flatten()
    }

    /// One message's PDS octets past the 28 that FM 92 defines (octet 29 to the
    /// section's declared end), as written; empty for a 28-octet PDS.
    ///
    /// That is where a center extends the PDS with its own definitions: ECMWF's
    /// local definitions from octet 41 (local definition 1 carries the MARS
    /// class, type, stream, experiment and ensemble member), NCEP's ensemble
    /// extension from octet 41. [`ProductDefinition`] does not parse them, and
    /// the reader reads only the ensemble member from them
    /// ([`Grib1Reader::ensemble_member`]), so a caller that must tell two such
    /// messages apart compares these octets.
    ///
    /// Metadata only: it prefetches and reads the extension and nothing else.
    ///
    /// # Errors
    ///
    /// [`FieldglassError::OutOfRange`] past the last message, or a failure of
    /// the source.
    pub fn pds_extension(&self, message_index: usize) -> Result<Cow<'_, [u8]>, FieldglassError> {
        let msg = self
            .messages
            .get(message_index)
            .ok_or_else(|| FieldglassError::out_of_range(message_index, self.messages.len()))?;
        // The scan held `section_len` to at least 28 and to the message, so
        // neither the subtraction nor the range can leave it.
        let extension = u64::from(msg.pds.section_len.saturating_sub(PDS_CORE_LEN));
        if extension == 0 {
            return Ok(Cow::Borrowed(&[]));
        }
        let start = msg.byte_offset + (INDICATOR_LEN as u64) + u64::from(PDS_CORE_LEN);
        self.prefetch_then_read(&[ByteRange::new(start, extension)])
    }

    /// One message's N, the number of products a statistic combines: the
    /// 16-bit value of PDS octets 22-23 as written (eccodes'
    /// `numberIncludedInAverage`). WMO FM 92 has it 0 where the time-range
    /// indicator is not such a statistic, and the all-ones 0xFFFF is how GRIB
    /// writes a value it leaves missing. [`ProductDefinition`] does not carry
    /// it; [`forecast_display_with_number_included`] and
    /// [`forecast_hours_with_number_included`] take it.
    ///
    /// The scan records N while it reads the PDS, so this reads nothing.
    ///
    /// # Errors
    ///
    /// [`FieldglassError::OutOfRange`] past the last message. Before 0.7.0 it
    /// read the two octets, and a failure of the source was an error too.
    pub fn number_included(&self, message_index: usize) -> Result<u16, FieldglassError> {
        let msg = self
            .messages
            .get(message_index)
            .ok_or_else(|| FieldglassError::out_of_range(message_index, self.messages.len()))?;
        Ok(msg.number_included)
    }

    /// The ensemble member one message names in its center's PDS extension, or
    /// `None` when it names none that this reads (#1793). FM 92 GRIB1 has no
    /// octet for it, so it is read from the two extensions that carry one:
    ///
    /// - ECMWF's local definitions, for center 98 or sub-center 98 (the local
    ///   definition number is octet 41). Where the definition carries a
    ///   perturbation number (eccodes `number`, from octet 50) and an ensemble
    ///   size above 0, the number is the member, as eccodes 2.39.0 and later
    ///   (ECC-1954) map the message to GRIB2 template 4.1 or 4.11. Each is read
    ///   at the octets its definition gives it. The exceptions: definitions 15,
    ///   18, 26, 30 and 218 are a member at any ensemble size, as eccodes maps
    ///   them; 13 (wave spectra), 19 (the extreme forecast index and shift of
    ///   tails, whose number is a quantile) and 192 (several definitions in
    ///   one) have `None`; the ensemble mean (`em`) or standard deviation
    ///   (`es`, MARS type at octet 43) has `None` in every definition; and a
    ///   two-octet number above 255 has `None`, since the member is a `u8`.
    ///   The control is member 0. An analysis or a deterministic forecast
    ///   written with local definition 1 has `None`, though eccodes reads its
    ///   `number` as 0.
    /// - NCEP's ensemble extension, for center 7 with octet 41 set to 1
    ///   (ensemble), as ON388 Appendix C and eccodes read it: 0 for a control
    ///   forecast (type 1, octet 42), and the identification number (octet 43)
    ///   for a negatively or positively perturbed one (types 2 and 3), the
    ///   perturbation number NCEP's GRIB1 to GRIB2 converter (cnvgrib)
    ///   writes. A cluster or the whole ensemble (types 4 and 5) has `None`.
    ///   A pair's negative and positive perturbation, `n1` and `p1`, have one
    ///   number.
    ///
    /// Every other message, from another center, with a local definition that
    /// carries no member, or with a PDS of 28 to 40 octets, has `None`. The
    /// scan records the member while it reads the PDS, so this reads nothing.
    ///
    /// # Errors
    ///
    /// [`FieldglassError::OutOfRange`] past the last message.
    pub fn ensemble_member(&self, message_index: usize) -> Result<Option<u8>, FieldglassError> {
        let msg = self
            .messages
            .get(message_index)
            .ok_or_else(|| FieldglassError::out_of_range(message_index, self.messages.len()))?;
        Ok(msg.ensemble_member)
    }

    /// The PDS octets [`ensemble_member`](Self::ensemble_member) read a
    /// member from, numbered from 1 as FM 92 numbers PDS octets: the
    /// member's number and, for an ECMWF local definition, the ensemble size
    /// it states, each as an inclusive range of octet numbers (#2292). Every
    /// one is at octet 29 or later, in [`pds_extension`](Self::pds_extension)'s
    /// octets, the first of which is PDS octet 29.
    ///
    /// Empty when it read no member: the message names none, or it is NCEP's
    /// control, whose member is 0 by its type and read from no octet.
    ///
    /// What a caller clears from the extension to tell two members of one
    /// ensemble apart from two different products: with those octets
    /// cleared, two members of one product have the same extension.
    ///
    /// Metadata only: it reads the extension, as `pds_extension` does.
    ///
    /// # Errors
    ///
    /// [`FieldglassError::OutOfRange`] past the last message, or a failure of
    /// the source.
    pub fn ensemble_member_octets(
        &self,
        message_index: usize,
    ) -> Result<Vec<std::ops::RangeInclusive<usize>>, FieldglassError> {
        let msg = self
            .messages
            .get(message_index)
            .ok_or_else(|| FieldglassError::out_of_range(message_index, self.messages.len()))?;
        if msg.ensemble_member.is_none() {
            return Ok(Vec::new());
        }
        let extension = self.pds_extension(message_index)?;
        // The section as `ensemble_member_fields` reads it, from its first
        // octet: the 28 octets every PDS has are read from `msg.pds`, so
        // zeros stand in for them here.
        let core = PDS_CORE_LEN as usize;
        let mut section = vec![0u8; core];
        section.extend_from_slice(&extension);
        Ok(crate::pds::ensemble_member_fields(&msg.pds, &section)
            .into_iter()
            .filter(|&(octet, width)| octet > core && octet + width - 1 <= section.len())
            .map(|(octet, width)| octet..=octet + width - 1)
            .collect())
    }

    /// One message's Grid Description Section, every octet from its first
    /// (the section's length) to its last, or `None` when the message has
    /// none and names a predefined grid (#2292). Metadata only: it reads the
    /// section's octets, which the scan parsed into [`Grib1Message::gds`](crate::Grib1Message::gds).
    ///
    /// # Errors
    ///
    /// [`FieldglassError::OutOfRange`] past the last message,
    /// [`FieldglassError::Parse`] for a message that leaves its grid
    /// description no octets, or a failure of the source.
    pub fn gds_octets(
        &self,
        message_index: usize,
    ) -> Result<Option<Cow<'_, [u8]>>, FieldglassError> {
        let msg = self
            .messages
            .get(message_index)
            .ok_or_else(|| FieldglassError::out_of_range(message_index, self.messages.len()))?;
        if msg.gds.is_none() {
            return Ok(None);
        }
        // The GDS follows the PDS and runs to the BMS, or to the BDS.
        let start = msg.byte_offset + (INDICATOR_LEN as u64) + u64::from(msg.pds.section_len);
        let end = msg.bms_range.map_or(msg.bds_range.start, |bms| bms.start);
        if end <= start {
            return Err(FieldglassError::Parse(format!(
                "message {message_index}: no room for its grid description"
            )));
        }
        self.prefetch_then_read(&[ByteRange::new(start, end - start)])
            .map(Some)
    }

    /// One message's BDS header, from a bounded prefix of the section.
    ///
    /// Returns the prefix alongside the header because the matrix check needs
    /// the bytes as well as the parse. The read is clamped to the section, so a
    /// BDS shorter than the prefix is read whole rather than refused.
    fn bds_header_prefix(&self, message_index: usize) -> Result<(u64, BdsHeader), FieldglassError> {
        let range = self
            .messages
            .get(message_index)
            .ok_or_else(|| FieldglassError::out_of_range(message_index, self.messages.len()))?
            .bds_range;
        let want = range.len.min(BDS_HEADER_PREFIX as u64);
        let prefix = ByteRange::new(range.start, want);
        let bytes = self.prefetch_then_read(&[prefix])?;
        let header = parse_bds_header_prefix(&bytes)?;
        Ok((range.len, header))
    }

    /// Which decode method applies to one message — see [`Grib1MessageKind`].
    ///
    /// Header-only, like [`Self::try_packing_label`]: it reads the GDS this
    /// reader already parsed plus the 11-byte BDS header (and, for a
    /// matrix-packed message, its sub-header), and never decodes values.
    ///
    /// [`Grib1MessageKind::Grid`] says which method to call, not that it will
    /// succeed — a grid whose point count exceeds
    /// [`MAX_GRID_POINTS`], or whose packing is unimplemented, still reports
    /// `Grid` and fails at decode with a reason.
    ///
    /// # Errors
    ///
    /// A failure of the source reading the data section
    /// ([`FieldglassError::is_source_failure`]): it says nothing about the
    /// message, so it is not answered as
    /// [`Unsupported`](Grib1MessageKind::Unsupported) (#2512). An index out
    /// of range and a data section whose header does not parse are
    /// `Unsupported`, as the variant says.
    pub fn try_message_kind(
        &self,
        message_index: usize,
    ) -> Result<Grib1MessageKind, FieldglassError> {
        let Some(msg) = self.messages.get(message_index) else {
            return Ok(Grib1MessageKind::Unsupported);
        };
        // GDS-driven, matching `decode_inputs` and `decode_spectral_message`:
        // the grid type is what those two branch on, so routing has to agree
        // with them or it sends a caller to a method that rejects the message.
        Ok(match msg.gds.as_ref() {
            None | Some(GridDescription::Unsupported { .. }) => Grib1MessageKind::Unsupported,
            Some(GridDescription::SphericalHarmonic(_)) => Grib1MessageKind::Spectral,
            Some(_) => {
                let Some((_, header)) =
                    unless_source_failed(self.bds_header_prefix(message_index))?
                else {
                    return Ok(Grib1MessageKind::Unsupported);
                };
                // The matrix sub-header sits past the prefix and its length
                // depends on the coefficient lists, so the only way to ask
                // `is_matrix_of_values` is with the section in hand. The flag
                // octet gates it: `matrixOfValues` cannot be set without the
                // extra-flags bit, so a message without that bit is a grid on
                // the strength of the prefix alone — which is every message in
                // an ordinary file. Only the rare extra-flags message pays for
                // the whole section (#709).
                if !header.has_extra_flags {
                    return Ok(Grib1MessageKind::Grid);
                }
                let Some(bds) = unless_source_failed(self.prefetch_then_read(&[msg.bds_range]))?
                else {
                    return Ok(Grib1MessageKind::Unsupported);
                };
                match parse_bds_header(&bds) {
                    Ok(header) if is_matrix_of_values(&bds, &header) => Grib1MessageKind::Matrix,
                    Ok(_) => Grib1MessageKind::Grid,
                    Err(_) => Grib1MessageKind::Unsupported,
                }
            }
        })
    }

    /// [`try_message_kind`](Self::try_message_kind), with
    /// [`Unsupported`](Grib1MessageKind::Unsupported) for a failure of the
    /// source as well, so a failed read is not told apart from a message no
    /// entry point decodes.
    #[deprecated(
        since = "0.7.0",
        note = "answers `Unsupported` for a failed read too; use `try_message_kind`"
    )]
    #[must_use]
    pub fn message_kind(&self, message_index: usize) -> Grib1MessageKind {
        self.try_message_kind(message_index)
            .unwrap_or(Grib1MessageKind::Unsupported)
    }

    /// The refusal of `msg`, whose grid, named `grid`, has `points` points,
    /// past [`MAX_GRID_POINTS`], and stores `stored` of them (#2556).
    ///
    /// A grid this large can be valid, so it is the reader's limit,
    /// [`FieldglassError::too_many_points`], unless its own sections are too
    /// short for the points it stores, which no valid message is, whatever
    /// its size. Those are refused as damage first, as the decode under the
    /// cap refuses them: a bit-map of fewer bits than points, and with no
    /// bit-map, a `grid_simple` section holding fewer values
    /// ([`simple_values_held`]). An ECMWF area cut whose section holds just
    /// the cut's points is still the refusal [`reworded_for_area_cut`] makes
    /// of it. Only the sections' headers are read; a failure of the source
    /// reading them is returned as it is.
    fn past_point_limit(
        &self,
        msg: &Grib1Message,
        gds: &GridDescription,
        grid: &str,
        points: u64,
        stored: u64,
    ) -> FieldglassError {
        // Past `usize` only on a 32-bit platform, where no area cut is.
        let count = usize::try_from(stored).unwrap_or(usize::MAX);
        let (refused, at) = match msg.bms_range {
            Some(bms) => {
                let at = FieldglassErrorLocation::section(SECTION_BMS, bms.start)
                    .in_message(msg.message_index);
                let header = ByteRange::new(bms.start, bms.len.min(6));
                let checked = self.prefetch_then_read(&[header]).and_then(|bytes| {
                    match crate::bms::header_bits(&bytes)? {
                        Some(held) if (held as u64) < stored => {
                            Ok(Some((crate::bms::bitmap_short(held as u64, stored), held)))
                        }
                        _ => Ok(None),
                    }
                });
                (checked, at)
            }
            None => {
                let checked = self
                    .bds_header_prefix(msg.message_index)
                    .map(|(_, header)| match simple_values_held(&header) {
                        Some(held) if (held as u64) < stored => Some((
                            crate::packing::simple::values_short(held as u64, stored),
                            held,
                        )),
                        _ => None,
                    });
                (checked, msg.data_location())
            }
        };
        match refused {
            Err(e) => e.at(at),
            Ok(Some((e, held))) => reworded_for_area_cut(e, gds, count, Some(held)).at(at),
            Ok(None) => FieldglassError::too_many_points(grid, points),
        }
    }

    /// Shared decode preamble for [`Self::decode_message_values`] and
    /// [`Self::decode_matrix_message`]: resolve the message, its grid
    /// dimensions and point count (overflow- and `MAX_GRID_POINTS`-checked),
    /// parse the BMS bitmap if present, and parse the BDS header. Returns the
    /// borrowed BDS bytes alongside the owned bitmap so the caller can hand a
    /// `&[bool]` slice to the packing decoder.
    fn decode_inputs(&self, message_index: usize) -> Result<DecodeInputs<'_>, FieldglassError> {
        let msg = self
            .messages
            .get(message_index)
            .ok_or_else(|| FieldglassError::out_of_range(message_index, self.messages.len()))?;

        let gds = msg.gds.as_ref().ok_or_else(|| msg.no_grid_refusal())?;
        // A spectral message has coefficients, not grid points, so it has no
        // dimensions to report. Say so precisely — and name the call that does
        // decode it — rather than letting it fall into the generic
        // no-dimensions error below, which reads like a malformed grid.
        if matches!(gds, GridDescription::SphericalHarmonic(_)) {
            return Err(FieldglassError::UnsupportedSection(
                "message holds spherical-harmonic coefficients, which are not values \
                 on a grid — decode them with `Grib1Reader::decode_spectral_message`, or \
                 `Grib1Reader::synthesize_spectral_global` to run the inverse transform \
                 and get a lat/lon field"
                    .to_string(),
            ));
        }
        // A data representation type this build does not model is a valid
        // grid it does not read, whether ON388 Table 6 defines the type or
        // reserves it, as for a GRIB2 template number (#1061).
        let (ni, nj) = gds.dimensions().ok_or_else(|| match gds {
            GridDescription::Unsupported { grid_type } => {
                FieldglassError::UnsupportedSection(format!(
                    "grid data representation type {grid_type} (ON388 Table 6) is not one \
                     this build reads, so it has no grid size to decode onto"
                ))
            }
            _ => FieldglassError::Parse("grid type has no declared dimensions".to_string()),
        })?;
        // Reduced grids store sum(PL) points, not Ni·Nj, as `num_data_points`
        // counts them. For a reduced grid the two counts differ, and it is
        // the raster — not the stored field — that a consumer allocates after
        // row expansion. One wide row among a million narrow ones stores few
        // points while describing a 10^14-point rectangle, so the shape
        // `dimensions()` promises is capped as well. For a regular grid the
        // two are one count. Both are counted in `u64`, where neither can
        // overflow, so a count past `usize` on a 32-bit platform is past the
        // cap like any other.
        let raster = u64::from(ni) * u64::from(nj);
        let stored = gds
            .points_per_row()
            .map_or(raster, |pl| pl.iter().map(|&n| u64::from(n)).sum::<u64>());
        if stored.max(raster) > MAX_GRID_POINTS as u64 {
            let grid = match gds.points_per_row() {
                Some(pl) => format!(
                    "the raster a reduced grid of {} expands to, {ni}×{nj},",
                    counted(pl.len(), "row")
                ),
                None => format!("the grid {ni}×{nj}"),
            };
            return Err(self.past_point_limit(msg, gds, &grid, stored.max(raster), stored));
        }
        // Under the cap, so it fits.
        let expected_count = stored as usize;
        // `runs` drives the boustrophedonic undo in second-order packing, so it
        // is the length of a *stored run*, not of a parallel. Under
        // j-consecutive scanning the stored run is a meridian of `Nj` points,
        // and eccodes 2.34.1 reverses alternate runs of that length — checked
        // by setting scan bit `0x20` on `ecmwf_spd3_boust_msg0.grib1` and
        // diffing `grib_get_data`, which is what `decode_j_consecutive.rs`
        // pins (#542).
        //
        // A reduced grid's rows differ in width, so it carries its own `PL`
        // list rather than a single count. Passing `0` for one — which is what
        // this did — skipped the undo entirely, leaving every second row of an
        // ECMWF reduced Gaussian second-order message backwards (#605);
        // eccodes reverses row `j` over `pl[j]` instead, and so does this now.
        let runs = match gds.points_per_row() {
            Some(pl) => StoredRuns::Ragged(pl),
            None if j_consecutive(gds) => StoredRuns::Uniform(nj as usize),
            None => StoredRuns::Uniform(ni as usize),
        };

        // Both sections in one batch, BMS first when there is one, so a remote
        // source is asked once for the message rather than once per section.
        let (bitmap, bds_bytes) = match msg.bms_range {
            Some(bms) => {
                let bms_bytes = self.prefetch_then_read(&[bms, msg.bds_range])?;
                let bitmap = parse_bitmap(&bms_bytes, expected_count).map_err(|e| {
                    let held = bits_held(&bms_bytes);
                    reworded_for_area_cut(e, gds, expected_count, held)
                        .at(FieldglassErrorLocation::section(SECTION_BMS, bms.start)
                            .in_message(message_index))
                })?;
                (Some(bitmap), read_exact(&self.source, msg.bds_range)?)
            }
            None => (None, self.prefetch_then_read(&[msg.bds_range])?),
        };
        let data_at = msg.data_location();
        let header = parse_bds_header(&bds_bytes).map_err(|e| e.at(data_at.clone()))?;

        Ok(DecodeInputs {
            data_at,
            ni: ni as usize,
            nj: nj as usize,
            runs,
            expected_count,
            decimal_scale: msg.pds.decimal_scale_factor,
            bitmap,
            bds_bytes,
            header,
            gds,
        })
    }

    /// Decode the grid values for one message, **in the layout the message
    /// stores them**. Returns one entry per stored data point: `Some(value)`
    /// for present points, `None` for points masked out by a Bit Map Section.
    ///
    /// For a regular grid that is `Ni·Nj` values, in the order the scanning
    /// mode ([`crate::ScanningMode`]) puts them in — row-major unless
    /// [`crate::ScanningMode::j_consecutive`] is set, in which case the message
    /// stores columns and `values[i·nj + j]` is the point at `(i, j)`. For a
    /// reduced grid it is `sum(PL)` values, row by row, which is *not* the
    /// `Ni·Nj` [`GridDescription::dimensions`] reports — a consumer indexing
    /// `values[j·ni + i]` reads the wrong point from the second row on. Use
    /// [`Self::decode_message_raster`] for the rectangle, which resolves both;
    /// use this when the stored field itself is what you want (a statistic, a
    /// re-encode, a point count checked against eccodes).
    pub fn decode_message_values(
        &self,
        message_index: usize,
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        let inputs = self.decode_inputs(message_index)?;
        decode_values(
            &inputs.bds_bytes,
            &inputs.header,
            inputs.decimal_scale,
            inputs.bitmap_bits(),
            inputs.expected_count,
            inputs.runs,
        )
        .map_err(|e| {
            // With a bit-map, a cut is refused at the bit-map, before here.
            let held = inputs
                .bitmap
                .is_none()
                .then(|| simple_values_held(&inputs.header))
                .flatten();
            reworded_for_area_cut(e, inputs.gds, inputs.expected_count, held)
                .at(inputs.data_at.clone())
        })
    }

    /// Decode one message onto the raster [`GridDescription::dimensions`]
    /// describes: `ni · nj` values in row-major order, ready to index as
    /// `raster[j·ni + i]`.
    ///
    /// The same values [`Self::decode_message_values`] returns for every grid
    /// whose rows are all `Ni` wide and stored west-to-east *first*. Two
    /// layouts are regularized here, at the decode boundary, so a consumer
    /// never has to know which one it was handed:
    ///
    /// - **Reduced grids.** Each stored row is widened to `max(PL)`
    ///   ([`fieldglass_core::expand_reduced_to_regular`] documents how a
    ///   column is chosen — nearest by longitude, wrapping at the
    ///   antimeridian). The matching extent is
    ///   [`GridDescription::raster_bounds`], whose eastern corner is derived
    ///   for the same reason.
    /// - **`j`-consecutive grids** ([`crate::ScanningMode::j_consecutive`],
    ///   GDS octet 28 bit 3). The message stores meridians, not parallels, so
    ///   the field is transposed into `raster[j·ni + i]`. Without this a caller
    ///   painting the stored order gets a transposed picture with no way to
    ///   tell (#542).
    ///
    /// The *directions* the scanning mode also carries —
    /// [`crate::ScanningMode::i_negative`] and
    /// [`crate::ScanningMode::j_positive`] — are not touched, here or anywhere:
    /// row 0 is the first scanned row and column 0 the first scanned point, and
    /// the geometry says where those are (see `signed_increments` on the
    /// projected grids). Only the storage *order* is normalized.
    ///
    /// A layout with no raster shape at all comes back untouched: there is
    /// nothing to widen and nothing to widen it to. GRIB1 has one such case
    /// and it does not reach here — spherical-harmonic coefficients are
    /// refused by [`Self::decode_message_values`], which names
    /// [`Self::decode_spectral_message`].
    pub fn decode_message_raster(
        &self,
        message_index: usize,
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        let values = self.decode_message_values(message_index)?;
        // `decode_message_values` has already resolved the message and capped
        // the raster, so this can only be a grid it accepted.
        let Some(gds) = self
            .messages
            .get(message_index)
            .and_then(|m| m.gds.as_ref())
        else {
            return Ok(values);
        };
        match (gds.points_per_row(), gds.dimensions()) {
            // The raster width is `max(PL)`, which is what `dimensions()`
            // reports for exactly these arms — so the expansion derives it from
            // `pl` rather than taking a second accessor's word for it.
            (Some(pl), _) => Ok(fieldglass_core::expand_reduced_to_regular(&values, pl)),
            // A quasi-regular grid has no columns to store, and eccodes 2.34.1
            // ignores the bit on one (its reduced geoiterator walks rows either
            // way, verified by setting `0x20` on `reduced_gg_n32_smooth.grib1`
            // and diffing `grib_get_data`), so only the regular arm transposes.
            (None, Some((ni, nj))) if j_consecutive(gds) => Ok(
                fieldglass_core::transpose_j_consecutive(&values, ni as usize, nj as usize),
            ),
            _ => Ok(values),
        }
    }

    /// Decode a spherical-harmonic message into its spectral coefficients.
    ///
    /// A spectral message stores the field in wavenumber space, not on a grid,
    /// so it has no `Ni`/`Nj` and cannot go through
    /// [`Grib1Reader::decode_message_values`] — the same reason a true
    /// matrix-of-values field has its own entry point. What you get here is what
    /// eccodes' `grib_get_data` prints for the same message; to turn the
    /// coefficients back into a grid, run the inverse transform with
    /// [`Grib1Reader::synthesize_spectral_global`].
    ///
    /// Errors if the message is not spherical-harmonic. A truncation past
    /// [`MAX_TRUNCATION`](fieldglass_core::sht::MAX_TRUNCATION) is refused as
    /// [`FieldglassError::UnsupportedSection`], a limit of this reader
    /// ([`coefficient_count`](fieldglass_core::sht::coefficient_count)),
    /// unless its BDS is too short for the coefficients the truncation
    /// states, which is [`FieldglassError::Parse`] at any truncation and is
    /// checked first (#2607).
    pub fn decode_spectral_message(
        &self,
        message_index: usize,
    ) -> Result<SpectralCoefficients, FieldglassError> {
        let msg = self
            .messages
            .get(message_index)
            .ok_or_else(|| FieldglassError::out_of_range(message_index, self.messages.len()))?;
        let gds = msg.gds.as_ref().ok_or_else(|| msg.no_grid_refusal())?;
        let GridDescription::SphericalHarmonic(sh) = gds else {
            return Err(FieldglassError::UnsupportedSection(format!(
                "message {message_index} is a {} grid, not spherical-harmonic                  coefficients — use `decode_message_values`",
                gds.grid_type_name()
            )));
        };
        let bds_bytes = self.prefetch_then_read(&[msg.bds_range])?;
        let header = parse_bds_header(&bds_bytes).map_err(|e| e.at(msg.data_location()))?;
        if !header.is_spherical_harmonic {
            return Err(FieldglassError::Parse(
                "GDS declares spherical-harmonic coefficients but the BDS does not".to_string(),
            )
            .at(msg.data_location()));
        }
        decode_spectral(
            &bds_bytes,
            &header,
            msg.pds.decimal_scale_factor,
            sh.j,
            sh.k,
            sh.m,
        )
        .map_err(|e| e.at(msg.data_location()))
    }

    /// Synthesize a spherical-harmonic message onto a grid of your own, via
    /// the inverse spherical-harmonic transform, **band-limited to what that
    /// grid resolves**.
    ///
    /// Decodes the coefficients (see
    /// [`decode_spectral_message`](Self::decode_spectral_message)) and evaluates
    /// the field at every `(latitude, longitude)` in `latitudes_deg` ×
    /// `longitudes_deg`, returning `latitudes_deg.len() · longitudes_deg.len()`
    /// values in latitude-major scan order. GRIB1 spectral coefficients share
    /// the ECMWF m-major layout the shared [`fieldglass_core::sht`] engine
    /// expects, so the same transform (validated against ECMWF's definitive
    /// spectral definition) applies.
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
        let truncation = u32::from(coeffs.j);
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
            u32::from(coeffs.j),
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
        fieldglass_core::sht::synthesize_map(&coeffs.coefficients, u32::from(coeffs.j))
    }

    /// The global lat/lon grid a message with no raster of its own would be
    /// synthesized onto, read from the grid description alone.
    ///
    /// `None` for a message that already carries a raster — the ordinary case —
    /// and for an index this file does not hold. GRIB1's one rasterless family
    /// is spherical-harmonic (GRIB2 adds HEALPix), so this answers a truncation
    /// grid or nothing.
    ///
    /// Cheap on purpose: it reads §2 and decodes nothing, so a host with a
    /// geometry-only path (an overlay projection, a message list) can ask where
    /// the field will land without paying for the inverse transform.
    #[must_use]
    pub fn synthesis_grid(&self, message_index: usize) -> Option<GlobalGrid> {
        match self.messages.get(message_index)?.gds.as_ref()? {
            GridDescription::SphericalHarmonic(sh) => {
                Some(fieldglass_core::sht::spectral_render_grid(u32::from(sh.j)))
            }
            _ => None,
        }
    }

    /// That message `message_index`'s map shows fewer wavenumbers than it holds,
    /// and how many of each — or `None` when the map carries them all, or the
    /// message is not spherical-harmonic (#637).
    ///
    /// The label [`synthesize_spectral_global`](Self::synthesize_spectral_global)'s
    /// values need whenever the message declares a truncation past what the
    /// synthesis grid can carry. Read from the grid description alone, like
    /// [`synthesis_grid`](Self::synthesis_grid), so a message list can say so
    /// before anything is decoded.
    #[must_use]
    pub fn synthesis_truncation(&self, message_index: usize) -> Option<SpectralTruncation> {
        match self.messages.get(message_index)?.gds.as_ref()? {
            GridDescription::SphericalHarmonic(sh) => {
                SpectralTruncation::of_render(u32::from(sh.j))
            }
            _ => None,
        }
    }

    /// What spherical-harmonic message `message_index`'s data section holds
    /// that its truncation does not read, worded for showing, or `None` when
    /// the two agree (#2062).
    ///
    /// GRIB1 states no value count, so the data section's length is the one
    /// the truncation is held to. A section longer than the truncation reads,
    /// past the one octet that pads a section to an even length, is named
    /// here. The truncation lays the coefficients out, so
    /// [`decode_spectral_message`](Self::decode_spectral_message) reads by it,
    /// and its result carries this same text in
    /// [`SpectralCoefficients::counts_disagree`]. A section too short for the
    /// truncation is not named here (`None`): the decode refuses it.
    ///
    /// Metadata only, like [`try_packing_label`](Self::try_packing_label): it
    /// reads the first 18 bytes of the data section and never the packed
    /// data. `None` also for a message that is not spherical-harmonic, an
    /// index out of range, a data section whose header does not parse, and a
    /// truncation or packing the decode refuses. The reader's prose; it may
    /// be reworded.
    ///
    /// # Errors
    ///
    /// A failure of the source reading the header
    /// ([`FieldglassError::is_source_failure`]): it is not answered as two
    /// counts that agree (#2512).
    pub fn try_spectral_counts_disagree(
        &self,
        message_index: usize,
    ) -> Result<Option<String>, FieldglassError> {
        let Some(GridDescription::SphericalHarmonic(sh)) = self
            .messages
            .get(message_index)
            .and_then(|msg| msg.gds.as_ref())
        else {
            return Ok(None);
        };
        Ok(unless_source_failed(self.bds_header_prefix(message_index))?
            .and_then(|(_, header)| spectral_counts_disagree(&header, sh.j, sh.k, sh.m)))
    }

    /// [`try_spectral_counts_disagree`](Self::try_spectral_counts_disagree),
    /// with `None` for a failure of the source as well, so a failed read is
    /// not told apart from counts that agree.
    #[deprecated(
        since = "0.7.0",
        note = "answers `None` for a failed read too; use `try_spectral_counts_disagree`"
    )]
    #[must_use]
    pub fn spectral_counts_disagree(&self, message_index: usize) -> Option<String> {
        self.try_spectral_counts_disagree(message_index)
            .ok()
            .flatten()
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
            u32::from(coeffs.j),
            latitude_deg,
            longitude_deg,
        )
    }

    /// Synthesize a message that carries no raster of its own onto
    /// [`synthesis_grid`](Self::synthesis_grid)'s grid, or `Ok(None)` when the
    /// message has a raster and [`decode_message_raster`] is the call to make.
    ///
    /// This is the seam every host resolves a message through: asking it first
    /// and falling through on `None` puts the whole rasterless family — which
    /// one it is, and what grid each lands on — in this crate rather than in
    /// each host (#580). The values come back in the same
    /// `Vec<Option<f64>>` shape [`decode_message_raster`] uses, so the caller
    /// substitutes one for the other and changes nothing else.
    ///
    /// # Errors
    ///
    /// Exactly where
    /// [`synthesize_spectral_global`](Self::synthesize_spectral_global) does. A
    /// message that is not a synthesis family cannot fail here at all: it
    /// answers `Ok(None)` before anything is decoded.
    ///
    /// [`decode_message_raster`]: Self::decode_message_raster
    pub fn synthesize_message_global(
        &self,
        message_index: usize,
    ) -> Result<Option<SynthesizedField>, FieldglassError> {
        if self.synthesis_grid(message_index).is_none() {
            return Ok(None);
        }
        let (grid, values) = self.synthesize_spectral_global(message_index)?;
        // Two derivations of the same grid: this one from the decoded
        // coefficients, `synthesis_grid`'s from the GDS a host sizes its meta
        // from without decoding. They cannot disagree while
        // `spectral_render_dims` ignores its truncation; the assertion is here
        // for the day one of them stops.
        debug_assert_eq!(
            Some(grid),
            self.synthesis_grid(message_index),
            "the synthesized grid disagrees with the one read from the GDS"
        );
        Ok(Some((grid, values.into_iter().map(Some).collect())))
    }

    /// Decode a `grid_simple_matrix` message that carries an `nr × nc` matrix at
    /// every grid point (`matrixOfValues = 1`). Returns a [`MatrixField`] whose
    /// `values` is `ni·nj·nr·nc` long. Use [`Grib1Reader::decode_message_values`]
    /// for scalar fields — this errors if the message is not a true
    /// matrix-of-values field.
    ///
    /// A field of more than [`MAX_GRID_POINTS`] cells is refused as
    /// [`FieldglassError::UnsupportedSection`], a limit of this reader
    /// ([`matrix_cell_count`](fieldglass_core::matrix::matrix_cell_count)),
    /// unless its sections show damage, which is [`FieldglassError::Parse`]
    /// at any size and is checked first: a bit map that is not one bit a
    /// point, an N that disagrees with it, or secondary bitmaps longer than
    /// the section, among others (#2572).
    pub fn decode_matrix_message(
        &self,
        message_index: usize,
    ) -> Result<MatrixField, FieldglassError> {
        let inputs = self.decode_inputs(message_index)?;
        let matrix = decode_matrix_of_values(
            &inputs.bds_bytes,
            &inputs.header,
            inputs.decimal_scale,
            inputs.bitmap_bits(),
            inputs.expected_count,
        )
        .map_err(|e| e.at(inputs.data_at.clone()))?;
        Ok(MatrixField {
            ni: inputs.ni,
            nj: inputs.nj,
            nr: matrix.nr,
            nc: matrix.nc,
            values: matrix.values,
        })
    }
}

/// Inputs resolved by [`Grib1Reader::decode_inputs`] and shared by both decode
/// entry points. Holds the BDS bytes as the source served them — borrowed from
/// a buffer, owned from anything else; owns the parsed bitmap and BDS header.
struct DecodeInputs<'a> {
    /// Where the BDS is, for an error about the data (#1072).
    data_at: FieldglassErrorLocation,
    ni: usize,
    nj: usize,
    /// The runs the message stored, handed to the packing decoders for the
    /// boustrophedonic undo: `Uniform(ni)` for regular grids, `Uniform(nj)` for
    /// j-consecutive ones (whose runs are meridians), `Ragged(PL)` for reduced
    /// grids, whose rows differ in width.
    runs: StoredRuns<'a>,
    expected_count: usize,
    decimal_scale: i16,
    bitmap: Option<Bitmap>,
    bds_bytes: Cow<'a, [u8]>,
    header: BdsHeader,
    /// The grid, for a refusal of its values that depends on its shape.
    gds: &'a GridDescription,
}

impl DecodeInputs<'_> {
    /// The per-point presence bits, if a Bit Map Section was present.
    fn bitmap_bits(&self) -> Option<&[bool]> {
        self.bitmap.as_ref().map(|b| b.bits.as_slice())
    }
}

/// A refusal of a grid's values, reworded when the grid is an area cut of a
/// reduced Gaussian grid (#1967).
///
/// GRIB1 has no Code Table 3.11, and eccodes reads a reduced Gaussian list
/// as counting each full circle (`number_of_points_gaussian` in its
/// `grid_definition_gaussian.def`): an ECMWF area cut keeps the global list
/// and stores only the points inside its corners,
/// [`GridDescription::area_cut_points`] of them. Its bit-map or its values
/// then fall short of the `sum(PL)` points the decode is sized to, and the
/// reader refuses them as malformed. The file is valid and this build cannot
/// decode it yet (#1773), so the refusal says that instead, as
/// [`FieldglassError::UnsupportedSection`], and keeps the reader's reason.
/// The GRIB2 reader says the same at its `sum(PL)` check.
///
/// `held` is how many points the refusing section holds: the bits of the
/// bit-map, or the values of a `grid_simple` section with no bit-map. Only a
/// section holding exactly the cut's points is reworded; any other refusal is
/// a damaged section and stays a parse error. The cut's points are always
/// fewer than the list adds up to, since its corners leave out at least one
/// point of the widest row, and that shortfall is what each section refuses
/// past its header checks, so the refusal reworded is the count's own.
fn reworded_for_area_cut(
    e: FieldglassError,
    gds: &GridDescription,
    expected_count: usize,
    held: Option<usize>,
) -> FieldglassError {
    match e {
        FieldglassError::Parse(reason)
            if held.is_some_and(|n| n < expected_count) && held == gds.area_cut_points() =>
        {
            FieldglassError::UnsupportedSection(format!(
                "the {:?} grid covers only part of a circle of latitude, and this build \
                 cannot yet decode a reduced grid that does when its list counts each full \
                 circle: its values do not fill the {} the list adds up to ({reason})",
                gds.grid_type_name(),
                counted(expected_count, "point")
            ))
        }
        other => other,
    }
}

/// Whether this grid stores meridians rather than parallels — GDS octet 28
/// bit 3, [`crate::ScanningMode::j_consecutive`].
///
/// A grid description with no scanning mode at all (spherical harmonics) is
/// row-major by default, which is also the answer that leaves every other
/// layout alone.
fn j_consecutive(gds: &GridDescription) -> bool {
    gds.scanning_mode().is_some_and(|s| s.j_consecutive)
}

/// Length of the Indicator Section, and so the least a source must still hold
/// for the scan to recognize a message starting in it.
const INDICATOR_LEN: usize = 8;

/// The PDS octets FM 92 defines for every center; a longer PDS is the center's
/// own extension.
const PDS_CORE_LEN: u32 = 28;

/// Whether an 8-byte window is the Indicator Section of an edition-1 message.
///
/// The edition is part of the match, not a check after it: a GRIB2 message
/// shares the magic, and the scan steps past it one byte at a time exactly as
/// it steps past garbage.
fn is_edition_1_indicator(window: &[u8]) -> bool {
    &window[..4] == b"GRIB" && window[7] == 1
}

/// Scan `source` from byte `start` for GRIB messages. Each message starts
/// with the `GRIB` magic bytes; the IS provides the total length so we can
/// jump to the next message.
fn scan_messages<S: ByteSource + ?Sized>(
    source: &S,
    start: u64,
) -> Result<Vec<Grib1Message>, FieldglassError> {
    let mut messages = Vec::new();
    let mut from = start;
    while let Some(offset) = find_forward(source, from, INDICATOR_LEN, is_edition_1_indicator)? {
        let message = read_message_at(source, offset, messages.len())?;
        // `read_message_at` has checked that the message ends inside the
        // source, so this cannot overflow.
        from = offset + u64::from(message.is.total_length);
        messages.push(message);
    }
    Ok(messages)
}

/// The bytes a section parser is handed: from the cursor to the end of the
/// section its 3-byte length field declares, never less than `min`, and never
/// past the message.
///
/// Each parser checks its own header length and then its declared length
/// against what it was given, and reports the count it got when the second
/// fails. Handing it this is what keeps those reports the same as when it was
/// handed the rest of a whole-file buffer: the count is the message's
/// remaining bytes whenever the declared length overruns them. `min` is the
/// header the parser reads before it knows the declared length.
fn section_prefix<'c, S: ByteSource + ?Sized>(
    cursor: &'c mut FileCursor<'_, S>,
    min: usize,
) -> Result<&'c [u8], FieldglassError> {
    let declared = match *cursor.peek_up_to(3)? {
        [a, b, c] => u32::from_be_bytes([0, a, b, c]) as usize,
        _ => 0,
    };
    cursor.peek_up_to(declared.max(min))
}

/// A GRIB1 3-byte section length at the cursor, or `None` when fewer than three
/// bytes of the message remain.
fn section_length<S: ByteSource + ?Sized>(
    cursor: &mut FileCursor<'_, S>,
) -> Result<Option<u32>, FieldglassError> {
    Ok(match *cursor.peek_up_to(3)? {
        [a, b, c] => Some(u32::from_be_bytes([0, a, b, c])),
        _ => None,
    })
}

/// Parse the one message whose `GRIB` magic is at `offset`, reading its
/// indicator, its trailing `7777` and its section headers, and none of its
/// data.
///
/// A failure carries the message's index and offset, and for the PDS or GDS
/// the section's number and offset, as a [`FieldglassErrorLocation`] (#1072).
fn read_message_at<S: ByteSource + ?Sized>(
    source: &S,
    offset: u64,
    message_index: usize,
) -> Result<Grib1Message, FieldglassError> {
    read_sections(source, offset, message_index)
        .map_err(|e| e.at(FieldglassErrorLocation::message(message_index).at_offset(offset)))
}

/// [`read_message_at`]'s walk, before its failures are given the message's
/// location.
fn read_sections<S: ByteSource + ?Sized>(
    source: &S,
    offset: u64,
    message_index: usize,
) -> Result<Grib1Message, FieldglassError> {
    let size = source.size();
    let is = parse_indicator(&read_head(source, offset, INDICATOR_LEN)?)?;

    // The scan only stops on an edition-1 indicator; a reader handed an offset
    // directly has not been through it.
    if is.edition != 1 {
        return Err(FieldglassError::Parse(format!(
            "message at offset {offset} is GRIB edition {}, not 1",
            is.edition
        )));
    }

    // The declared length must cover at least the 8-byte Indicator
    // Section. A shorter value makes the trailing-`7777` read
    // (`msg_end - 4`) and the PDS start (`offset + 8`) run past or before
    // the message, so reject it rather than reading out of bounds.
    if (is.total_length as usize) < INDICATOR_LEN {
        return Err(FieldglassError::Parse(format!(
            "message at offset {offset} declares implausible total length {}",
            is.total_length
        )));
    }

    let msg_end = match offset.checked_add(u64::from(is.total_length)) {
        Some(end) if end <= size => end,
        _ => {
            return Err(FieldglassError::Parse(format!(
                "message at offset {offset} claims length {} but only {} {}",
                is.total_length,
                counted(size.saturating_sub(offset), "byte"),
                if size.saturating_sub(offset) == 1 {
                    "remains"
                } else {
                    "remain"
                }
            )));
        }
    };

    // Trailing 4-byte End Section "7777".
    if &*read_at(source, msg_end - 4, 4)? != b"7777" {
        return Err(FieldglassError::Parse(format!(
            "message at offset {offset} is missing trailing 7777 marker"
        )));
    }

    // PDS starts immediately after the 8-byte IS. One cursor walks the
    // headers from here, bounded to this message, and skips the sections it
    // only records — so the BMS and BDS cost nothing to find.
    let mut cursor = FileCursor::within(source, offset + INDICATOR_LEN as u64, msg_end)?;
    let at = cursor.position();
    let pds_bytes = section_prefix(&mut cursor, PDS_CORE_LEN as usize)?;
    let pds = parse_product_definition(pds_bytes)
        .map_err(|e| e.at(FieldglassErrorLocation::section(SECTION_PDS, at)))?;
    // N, PDS octets 22-23: the parse held the PDS to at least 28 octets.
    let number_included = match pds_bytes.get(21..23) {
        Some(&[hi, lo]) => u16::from_be_bytes([hi, lo]),
        _ => {
            return Err(FieldglassError::Parse(
                "PDS shorter than its 28 octets".to_string(),
            ));
        }
    };
    // The prefix is the whole declared section, so the extension is in it.
    let ensemble_member = crate::pds::ensemble_member(&pds, pds_bytes);
    cursor.skip(pds.section_len as usize)?;

    // GDS immediately follows the PDS when the has_gds flag is set.
    let gds = if pds.has_gds {
        // The GDS opens with a 3-byte section-length field; require all
        // three bytes before reading them below.
        let Some(gds_len) = section_length(&mut cursor)? else {
            return Err(FieldglassError::Parse(
                "PDS claims a GDS follows but not enough bytes remain".to_string(),
            ));
        };
        let at = cursor.position();
        let gds = parse_grid_description(section_prefix(&mut cursor, 6)?)
            .map_err(|e| e.at(FieldglassErrorLocation::section(SECTION_GDS, at)))?;
        // The parse has held the declared length to the bytes remaining, so
        // this stays inside the message.
        cursor.skip(gds_len as usize)?;
        Some(gds)
    } else {
        // No GDS section: the grid may be identified by a predefined
        // catalog number (WMO ON388 Table B). Resolve it so geometry,
        // bounds, and reprojection still work; unknown numbers stay None.
        crate::predefined::predefined_grid(pds.grid_number)
    };

    // BMS, if present, immediately follows the GDS.
    let bms_range = if pds.has_bms {
        // Likewise, the BMS opens with a 3-byte section-length field.
        let Some(bms_len) = section_length(&mut cursor)? else {
            return Err(FieldglassError::Parse(
                "PDS claims a BMS follows but not enough bytes remain".to_string(),
            ));
        };
        if u64::from(bms_len) > cursor.remaining() {
            return Err(FieldglassError::Parse(
                "BMS extends past end of message".to_string(),
            ));
        }
        let range = ByteRange::new(cursor.position(), u64::from(bms_len));
        cursor.skip(bms_len as usize)?;
        Some(range)
    } else {
        None
    };

    // BDS occupies everything from the cursor up to the End Section.
    let bds_start = cursor.position();
    let bds_end = msg_end - 4;
    if bds_start >= bds_end {
        return Err(FieldglassError::Parse(format!(
            "No BDS bytes between section cursor {bds_start} and ES at {bds_end}"
        )));
    }

    let message = Grib1Message {
        message_index,
        byte_offset: offset,
        is,
        pds,
        gds,
        bms_range,
        bds_range: ByteRange::new(bds_start, bds_end - bds_start),
        number_included,
        ensemble_member,
    };
    Ok(message)
}

/// The hours from the reference time to the start of what the message
/// describes, by its time-range indicator (Code Table 5): the same contract
/// as GRIB2's `forecast_hours`, which [`fieldglass_core::lead_time`] states
/// for both editions (#1684). The time unit is WMO ON388 Table 4's. For a
/// user-facing string that handles ranges and accumulations, use
/// [`forecast_display`].
///
/// - A forecast's lead: P1, the 16-bit value of PDS octets 19-20 for
///   time-range indicator 10, which spends both octets on it, and octet 19
///   for every other code.
/// - 0 for an analysis, and for a statistic over analyses that starts at the
///   reference time, whatever P1 holds there: codes 1, 51, 118, 123 and 124,
///   DWD's 13, and 113, 114 and JMA's 132 with P1 = 0.
/// - The start of a period otherwise: P1 for a period from P1 to P2, and −P1
///   for codes 6 and 7, whose period starts P1 before the reference time. So
///   a 0–6h accumulation is 0 and a 12–36h one 12; [`forecast_display`] says
///   where a period ends.
///
/// A start that is not a whole number of hours rounds to the nearest hour, a
/// half hour away from zero ([`fieldglass_core::lead_time::lead_hours`]),
/// and one too large for `i32` saturates.
///
/// `None` where no number of hours is defined:
///
/// - A nonzero start in a time unit with no fixed length in hours (month,
///   year, decade, normal, century) or one Table 4 reserves (8, 9 and 15 to
///   253). A start of 0 is the reference time in any of them, so it is 0.
/// - A start taken from P1 in time unit 255, 0 included. Table 4 does not
///   name 255, the all-ones value GRIB writes in an octet it leaves missing,
///   so the message does not say what P1 counts (#1595). An analysis keeps
///   its 0 there, since its start does not use P1.
/// - A time-range indicator the message's Code Table 5 does not name: what
///   P1 means there is the producer's own (#876).
/// - A statistic over products whose step between them is zero or negative
///   (#1554), and a period from P1 to P2 that runs backwards, covers no time
///   at a code that needs a span, or is in the missing time unit (#1567):
///   each of these [`forecast_display`] shows in its raw form. A statistic
///   over analyses whose step is in the missing unit keeps its 0, since
///   where it starts does not use the step.
/// - ECMWF's 133 in any time unit but hours, where P2 is not after P1, or
///   where P1 is a whole number of days, so that its step (P1 mod 24) is 0:
///   [`forecast_display`] shows each in its raw form too.
/// - A statistic over one product whose step is 0, which needs N to read as
///   that product: [`forecast_hours_with_number_included`] reads it.
///
/// Before 0.7.0 this was P1 in hours whatever the time-range indicator said,
/// which put an analysis with a stray P1 of 6 at +6 and a period starting 6
/// hours before the reference time at +6 (#1684). The PDS keeps P1 as
/// written, in [`ProductDefinition::p1`].
#[must_use]
pub fn forecast_hours(pds: &ProductDefinition) -> Option<i32> {
    forecast_hours_for(pds, None)
}

/// [`forecast_hours`], given N, the number of products a statistic combines
/// (PDS octets 22-23, which [`Grib1Reader::number_included`] reads).
///
/// N changes one case, the one it changes in
/// [`forecast_display_with_number_included`]: a statistic over one product
/// (N = 1) at WMO's 113 to 125 or JMA's 132 whose step, P2, is 0 is that
/// product, so it starts at P1, or at the reference time where the code lets
/// P1 = 0 stand for an analysis and for a statistic over analyses (#1623).
/// Every other N and every other code give what [`forecast_hours`] gives.
#[must_use]
pub fn forecast_hours_with_number_included(
    pds: &ProductDefinition,
    number_included: u16,
) -> Option<i32> {
    forecast_hours_for(pds, Some(number_included))
}

/// The hours, with N when the caller has it.
fn forecast_hours_for(pds: &ProductDefinition, number_included: Option<u16>) -> Option<i32> {
    forecast_seconds_for(pds, number_included).map(fieldglass_core::lead_time::lead_hours)
}

/// [`forecast_hours`] in seconds, exactly: the same start, read by the same
/// rules, and `None` in the same cases, without rounding to the hour (#2053).
/// A 30-minute lead (Table 4 unit 0, P1 = 30) is 1800 here and 1 hour in
/// [`forecast_hours`].
#[must_use]
pub fn forecast_seconds(pds: &ProductDefinition) -> Option<i64> {
    forecast_seconds_for(pds, None)
}

/// [`forecast_seconds`], given N, as [`forecast_hours_with_number_included`]
/// takes it.
#[must_use]
pub fn forecast_seconds_with_number_included(
    pds: &ProductDefinition,
    number_included: u16,
) -> Option<i64> {
    forecast_seconds_for(pds, Some(number_included))
}

/// The seconds, with N when the caller has it.
fn forecast_seconds_for(pds: &ProductDefinition, number_included: Option<u16>) -> Option<i64> {
    describe_time_range(pds, UnnamedUnits::Read, number_included)?;
    match start_offset(pds) {
        Some(p) => p1_to_seconds(pds.time_unit, p),
        None => Some(0),
    }
}

/// Where the product starts, as an offset from the reference time in the
/// message's time unit, for a time-range indicator its Code Table 5 names:
/// `None` for a product at the reference time whatever P1 and the unit say.
///
/// - Code 1 is an analysis at the reference time, 51 a climatology whose
///   periods start at it, and 118, 123 and 124 statistics over analyses that
///   start at it; DWD's 13 is fields from analyses valid at it. None of them
///   uses P1 for a lead, so they have no offset whatever P1 holds.
/// - Codes 113 and 114 with P1 = 0 are an average and an accumulation of
///   initialized analyses, and JMA's 132 with P1 = 0 a variance of analyses,
///   which [`forecast_display`] says too, so they start at the reference time
///   like 118. With any other P1 they are forecasts and start at P1.
/// - Codes 6 and 7 run from P1 before the reference time (WMO FM 92 Code
///   Table 5: "reference time − P1 to reference time − P2" and "reference
///   time − P1 to reference time + P2"). This differs on purpose from eccodes
///   2.34.1, whose `startStep` for both is +P1 (`G1StepRange.cc`).
/// - Every other named code's product, or its first one, starts at P1.
fn start_offset(pds: &ProductDefinition) -> Option<i32> {
    use crate::tables::TimeRangeTable::{Dwd, Jma};
    match (
        pds.time_range,
        crate::tables::time_range_table(pds.originating_centre),
    ) {
        (1 | 51 | 118 | 123 | 124, _) | (13, Dwd) => None,
        (113 | 114, _) | (132, Jma) if pds.p1 == 0 => None,
        (6 | 7, _) => Some(-forecast_p1(pds)),
        _ => Some(forecast_p1(pds)),
    }
}

/// P1 as a single number.
///
/// Time-range indicator 10 spends both P1 and P2 octets on one 16-bit value,
/// so reading octet 19 alone reports a 12-hour forecast as 0 — the display
/// string handled this and the hours number did not, leaving the two
/// disagreeing about the same message.
fn forecast_p1(pds: &ProductDefinition) -> i32 {
    if pds.time_range == 10 {
        ((pds.p1 as u16) << 8 | pds.p2 as u16) as i32
    } else {
        pds.p1 as i32
    }
}

/// Convert a GRIB1 unit/value pair to seconds, exactly, or `None` for a
/// nonzero value when the unit has no fixed length (month, year, decade,
/// normal, century) or is not a code this table knows. 0 is 0 seconds in
/// those units, as [`fieldglass_core::lead_time::offset_hours`] reads it. `None` for any
/// value in unit 255, which Table 4 does not name and both editions read as
/// missing ([`fieldglass_core::lead_time::MISSING_TIME_UNIT`], #1595).
///
/// The units are WMO ON388 Table 4, which is *not* GRIB2's Table 4.4 even
/// where the numbers overlap: 13 is 15 minutes here and a second there, 14 is
/// 30 minutes and has no GRIB2 counterpart, and a second is 254. Reading the
/// GRIB2 table for a GRIB1 message reported a 2-hour nowcast step (unit 13,
/// P1 = 8) as `+0h` and a 2-hour lead expressed in seconds (unit 254,
/// P1 = 7200) as `+7200h`.
///
/// [`forecast_hours`] rounds the seconds by the rule both editions share,
/// [`fieldglass_core::lead_time::lead_hours`]: to the nearest hour, so 90
/// minutes is 2 rather than 1. [`forecast_seconds`] keeps them.
fn p1_to_seconds(time_unit: u8, p: i32) -> Option<i64> {
    if time_unit == fieldglass_core::lead_time::MISSING_TIME_UNIT {
        return None;
    }
    match p {
        0 => Some(0),
        _ => unit_seconds(time_unit, p),
    }
}

/// [`p1_to_seconds`] rounded to the hour, as [`forecast_hours`] reads it.
#[cfg(test)]
fn p1_to_hours(time_unit: u8, p: i32) -> Option<i32> {
    p1_to_seconds(time_unit, p).map(fieldglass_core::lead_time::lead_hours)
}

/// A GRIB1 unit/value pair in seconds, exactly, or `None` when the unit has
/// no fixed length (month, year, decade, normal, century) or is not a code
/// Table 4 names. `p` is an `i32`, so the product fits an `i64`.
fn unit_seconds(time_unit: u8, p: i32) -> Option<i64> {
    time_range_unit_seconds(time_unit).map(|per| i64::from(p) * per)
}

/// The length of one GRIB1 time-range unit (ON388 Table 4, PDS octet 18, the
/// unit of P1 and P2) in seconds, or `None` for a unit with no fixed length (month, year, decade,
/// normal, century) or a code the table does not name, 255 included.
///
/// The GRIB1 counterpart of `fieldglass_grib2::time_range_unit_seconds`, and
/// not the same table where the numbers overlap: 13 is 15 minutes here and a
/// second in GRIB2, and a second is 254.
///
/// ```
/// use fieldglass_grib1::time_range_unit_seconds;
/// assert_eq!(time_range_unit_seconds(1), Some(3_600));
/// assert_eq!(time_range_unit_seconds(13), Some(900));
/// assert_eq!(time_range_unit_seconds(3), None);
/// ```
#[must_use]
pub fn time_range_unit_seconds(time_unit: u8) -> Option<i64> {
    Some(match time_unit {
        0 => 60,
        1 => 3_600,
        2 => 86_400,
        10 => 3 * 3_600,
        11 => 6 * 3_600,
        12 => 12 * 3_600,
        13 => 15 * 60,
        14 => 30 * 60,
        254 => 1,
        _ => return None,
    })
}

/// Format the PDS time information for display, branching on the time-range
/// indicator (Code Table 5) so accumulations, ranges and statistics over
/// several runs show what they cover rather than collapsing to P1 only.
///
/// The table is the one the originating center's messages are read with:
/// WMO's, plus NCEP's (from ON388), ECMWF's, JMA's or DWD's own codes for
/// those centers. A code that table does not name shows as
/// `time range <code>, P1 …, P2 …`, so it never reads as a plain forecast.
/// So does a statistic over products whose step between them is zero or
/// negative, or is in a time unit Table 4 does not name, and a period from
/// P1 to P2 that runs backwards, covers no time at a code that needs a
/// span, or is in a time unit Table 4 does not name, rather than a meaning
/// invented for it. The units Table 4 does not name are the missing one
/// (255) and the reserved ones (8, 9 and 15 to 253), and a lead in one
/// keeps its number and its code, `+6 time unit 20`.
///
/// A field a named code does not read is named when it is not 0, rather
/// than dropped without a word (#1674). An analysis (code 1, and DWD's 13),
/// which Code Table 5 defines for P1 = 0, reads neither P1 nor P2: P1 6h
/// and P2 18h show as `analysis (P1 6h, P2 18h not used)`. A statistic over
/// analyses that starts at the reference time (118, 123 and 124) reads P2
/// as its step and not P1. A forecast (code 0, and DWD's 11 and 14) reads P1
/// and not P2, so `+6h (P2 18h not used)`. [`forecast_hours`] is 0 for the
/// analyses and the statistics over them whatever P1 holds. eccodes 2.34.1
/// instead takes such a P1 as the step, with `startStep` = P1
/// (`G1StepRange.cc`), and reads some of DWD's code-1 and code-13
/// parameters as a statistic from P1 to P2 (`localConcepts/edzw/
/// stepType.def`); no Code Table 5 entry for these codes says what a
/// nonzero P1 or P2 means.
///
/// For the statistics over N products (113 and up), N is in PDS octets 22-23,
/// which [`ProductDefinition`] does not carry, so the display says which
/// products and how far apart, not how many. Given N,
/// [`forecast_display_with_number_included`] also reads a statistic over one
/// product as that product.
///
/// A sub-hour unit's value that is not a whole number of hours shows in
/// minutes, or seconds, such as `every 15min`.
///
/// The text is human-readable and not a stable format: its wording, the
/// examples above included, may change in any release. Code that needs the
/// time range reads the PDS fields ([`ProductDefinition::time_unit`],
/// [`ProductDefinition::p1`], [`ProductDefinition::p2`],
/// [`ProductDefinition::time_range`]) or [`forecast_hours`].
pub fn forecast_display(pds: &ProductDefinition) -> String {
    forecast_display_for(pds, None)
}

/// [`forecast_display`], given N, the number of products a statistic
/// combines (PDS octets 22-23, which [`Grib1Reader::number_included`] reads).
///
/// N is read for one case. WMO's 113 to 125 and JMA's 132 combine N products
/// whose reference times, or leads, step by P2, and a P2 of 0 places every
/// product at the same time, which [`forecast_display`] shows raw. With
/// N = 1 there is no second product for the step to place, so the message is
/// the one product, shown with its lead: `average of one +6h forecast`, or
/// `average of one initialized analysis` where the code lets P1 = 0 stand
/// for an analysis. Any other N, the missing 0xFFFF among them, and every
/// other code show what [`forecast_display`] shows (#1623).
///
/// [`forecast_hours_with_number_included`] reads N the same way. Like
/// [`forecast_display`], the text is human-readable and not a stable format.
pub fn forecast_display_with_number_included(
    pds: &ProductDefinition,
    number_included: u16,
) -> String {
    forecast_display_for(pds, Some(number_included))
}

/// The display, with N when the caller has it.
fn forecast_display_for(pds: &ProductDefinition, number_included: Option<u16>) -> String {
    describe_time_range(pds, UnnamedUnits::Raw, number_included).unwrap_or_else(|| {
        let unit = time_unit_label(pds);
        let one = |v| lead(pds, &unit, v);
        format!(
            "time range {}, P1 {}, P2 {}",
            pds.time_range,
            one(i32::from(pds.p1)),
            one(i32::from(pds.p2))
        )
    })
}

/// The label of the message's time unit, for a value with no hours length.
/// An unnamed unit keeps its code, so a lead in it says which (#774).
///
/// Unit 255 reads `Missing`
/// ([`fieldglass_core::lead_time::MISSING_TIME_UNIT_LABEL`]), as GRIB2's
/// Code Table 4.4 names it, though ON388 Table 4 does not name it and
/// [`crate::tables::lookup_time_unit`] keeps it unnamed. Fieldglass reads it
/// as missing for the hours already (#1595), and every text that names the
/// unit says so too: a lead, a range, a statistic's interval and the raw
/// form (#1605).
fn time_unit_label(pds: &ProductDefinition) -> std::borrow::Cow<'static, str> {
    use fieldglass_core::lead_time::{MISSING_TIME_UNIT, MISSING_TIME_UNIT_LABEL};
    match crate::tables::lookup_time_unit(pds.time_unit) {
        Some(unit) => unit.into(),
        None if pds.time_unit == MISSING_TIME_UNIT => MISSING_TIME_UNIT_LABEL.into(),
        None => format!("time unit {}", pds.time_unit).into(),
    }
}

/// One P1/P2-style value, given in the message's time unit, as text: `6h`,
/// `90min` or `90s`, or the value and its unit (`6 month`) when the unit has
/// no fixed length.
///
/// Spelled by [`fieldglass_core::lead_time::lead_text`], the same as GRIB2
/// (#1565): a value that is a whole number of hours shows in hours whatever
/// its unit (a day, 8 × 15 minutes), and any other in minutes, or seconds,
/// rather than rounded to hours (#1554). A unit with no fixed length in
/// hours, or one Table 4 does not name, keeps its own number and label,
/// rather than being printed as hours, which is what turned a 6-month mean
/// into "+6h" (#545).
fn lead(pds: &ProductDefinition, unit: &str, v: i32) -> String {
    fieldglass_core::lead_time::lead_text(unit_seconds(pds.time_unit, v), i64::from(v), unit)
}

/// Whether [`describe_time_range`] reads a period or a step between
/// products stated in a time unit Table 4 does not name: the missing one
/// (255), or one it reserves (8, 9 and 15 to 253).
#[derive(Clone, Copy, PartialEq, Eq)]
enum UnnamedUnits {
    /// Show both raw, since what P1 and P2 count is not known: `0–6 time
    /// unit 20 accum` is a window of unknown length, and `every 6 Missing`
    /// says nothing about how far apart the products are (#1567, #1632).
    /// GRIB2 shows a statistic in such a unit raw too. For
    /// [`forecast_display`].
    Raw,
    /// Read a step in any of them, since where the product starts does not
    /// use the step, and a period in a reserved one, whose start of 0 is 0
    /// hours as in any unit that is not missing. A period in the missing
    /// unit has no start in hours, so it stays unread. For [`forecast_hours`],
    /// whose hours these leave as they were.
    Read,
}

/// The display for a time-range indicator the message's Code Table 5 names,
/// or `None` for one it does not, for one whose step between products is
/// zero or negative (or, with [`UnnamedUnits::Raw`], in a time unit Table 4
/// does not name), and for one whose period from P1 to P2 runs backwards,
/// covers no time at a code that needs a span, or is in the missing time
/// unit (or, with [`UnnamedUnits::Raw`], in any unit Table 4 does not
/// name).
///
/// A statistic over N products steps by an interval its code states (P2,
/// P2 − P1, or ECMWF 133's P1 mod 24). A step of zero or less places every
/// product at the same time or runs backwards, which no product describes, so
/// the message shows its raw P1 and P2 instead of a meaning invented for it
/// (#1554).
///
/// The same holds for a period. WMO FM 92 Code Table 5 states codes 2 to 5,
/// and every local code that covers P1 to P2, as a period from reference
/// time + P1 to reference time + P2, so P2 must not be before P1; code 6
/// runs from reference time − P1 to reference time − P2, so P1 must not be
/// before P2; and code 7 runs from − P1 to + P2, which never runs
/// backwards. A period that runs backwards, such as `18–6h`, shows the raw
/// form too (#1567). WMO's codes 2 to 7 describe one product and keep a
/// period that starts and ends at the same time, such as the empty
/// accumulation of a first step (`0–0h accum`), as 0.6.0 showed it and as
/// GRIB2 shows a statistic over a period of length 0. So do NCEP's
/// climatologies 132 to 136, one of instantaneous analyses being written
/// P1 = P2 = 0, and ECMWF's and JMA's 128 and JMA's 129, whose products
/// have a valid time ranging between P1 and P2 as code 2's does. The other
/// local codes need a period that covers some time, so `6–6h` there is raw:
/// NCEP's averages of accumulations or averages over P1 to P2 (an average
/// of N empty accumulations is not a product anyone writes), the codes
/// that step by P2 − P1, and ECMWF's 133.
///
/// A period in the missing time unit (255) shows the raw form at every one
/// of these codes, since what P1 and P2 count is not known (#1567). So,
/// for the display, does a step in it, as GRIB2 shows a statistic over
/// runs raw when a unit is missing, and a period or a step in a unit Table
/// 4 reserves, which says no more (#1632); `unnamed` says which caller
/// this is.
///
/// `number_included` is N (PDS octets 22-23), or `None` for a caller that
/// does not have it. N = 1 with a P2 of 0 at WMO's 113 to 125 and JMA's
/// 132 is one product, read as that product rather than as a step of 0
/// (#1623). The step is not read there, so its unit does not matter.
fn describe_time_range(
    pds: &ProductDefinition,
    unnamed: UnnamedUnits,
    number_included: Option<u16>,
) -> Option<String> {
    use crate::tables::TimeRangeTable::{Dwd, Ecmwf, Jma, Ncep};

    let unit = time_unit_label(pds);
    let one = |v| lead(pds, &unit, v);
    let p1 = forecast_p1(pds);
    let p2 = i32::from(pds.p2);
    let pair = |a: i32, b: i32| match (
        unit_seconds(pds.time_unit, a),
        unit_seconds(pds.time_unit, b),
    ) {
        (Some(x), Some(y)) => fieldglass_core::lead_time::span_text(x, y),
        _ => format!("{a}–{b} {unit}"),
    };
    // A period in a unit Table 4 does not name has no known length: the
    // message does not say what P1 and P2 count, so `0–6 Missing accum` or
    // `0–6 time unit 20 accum` would be a window of unknown length. GRIB2
    // shows a statistic in such a unit raw (#1566), and so does every GRIB1
    // period (#1567, #1632). Only the display does so for a reserved unit,
    // which leaves the hours of a start of 0 at 0.
    let named_unit = crate::tables::lookup_time_unit(pds.time_unit).is_some();
    let known_unit = pds.time_unit != fieldglass_core::lead_time::MISSING_TIME_UNIT;
    let period_unit_read = named_unit || (known_unit && unnamed == UnnamedUnits::Read);
    // A period from reference time + `a` to reference time + `b`, or `None`
    // when it runs backwards or covers no time.
    let period = |a: i32, b: i32| (period_unit_read && b > a).then(|| pair(a, b));
    // A period that may start and end at the same time, or `None` when it
    // runs backwards (6 and 7 follow the same rule in their own arms). For
    // WMO's 2 to 5, P1 = P2 is how a producer writes the empty accumulation
    // of a first step (`0–0h accum`), as eccodes encodes one and as GRIB2
    // writes a statistic over a period of length 0. The local codes that
    // take it are named where they use it.
    let period_or_instant = |a: i32, b: i32| (period_unit_read && b >= a).then(|| pair(a, b));
    // A step between products, or `None` when it is not a step forward, or
    // when it is in a unit Table 4 does not name and is to show raw.
    let step_unit_read = named_unit || unnamed == UnnamedUnits::Read;
    let step = |v: i32| (step_unit_read && v > 0).then(|| one(v));
    // The products a statistic over N covers, for the codes whose text lets
    // P1 = 0 stand for analyses.
    let forecasts_at = |analyses: &str| {
        if p1 == 0 {
            analyses.to_string()
        } else {
            format!("+{} forecasts", one(p1))
        }
    };
    // The P1 and P2 a code does not read, named when they are not 0 so the
    // display does not drop them without a word (#1674). An analysis (1,
    // and DWD's 13), whose Code Table 5 entry is for P1 = 0, reads neither.
    // A statistic over analyses that starts at the reference time (118,
    // whose analyses have "forecast period P1=0", and 123 and 124) reads P2
    // as its step and not P1. A forecast (0, and DWD's 11 and 14) reads P1
    // and not P2.
    let not_used = |text: String, fields: &[(&str, i32)]| {
        let named: Vec<String> = fields
            .iter()
            .filter(|(_, v)| *v != 0)
            .map(|(name, v)| format!("{name} {}", one(*v)))
            .collect();
        if named.is_empty() {
            text
        } else {
            format!("{text} ({} not used)", named.join(", "))
        }
    };
    // A statistic over one product whose step, P2, is 0: N is 1, so there
    // is no second product for the step to place (#1623).
    let single = number_included == Some(1) && p2 == 0;
    // That one product, for the codes whose text lets P1 = 0 stand for an
    // analysis.
    let one_at = |analysis: &str| {
        if p1 == 0 {
            analysis.to_string()
        } else {
            format!("+{} forecast", one(p1))
        }
    };
    // The leads of one run's forecasts, P1 then P2 apart.
    let one_run = || {
        step(p2)?;
        Some(format!(
            "+{}, +{}, … forecasts of one run",
            one(p1),
            one(p1 + p2)
        ))
    };

    let table = crate::tables::time_range_table(pds.originating_centre);
    Some(match (pds.time_range, table) {
        // 10 spends both octets on one 16-bit P1; `forecast_p1` already
        // assembled it, so it formats exactly like a plain forecast.
        (10, _) => format!("+{}", one(p1)),
        (0, _) => not_used(format!("+{}", one(p1)), &[("P2", p2)]),
        (1, _) => not_used("analysis".to_string(), &[("P1", p1), ("P2", p2)]),
        (2, _) => format!("{} valid", period_or_instant(p1, p2)?),
        (3, _) => format!("{} average", period_or_instant(p1, p2)?),
        (4, _) => format!("{} accum", period_or_instant(p1, p2)?),
        (5, _) => format!("{} diff", period_or_instant(p1, p2)?),
        // 6 runs from reference time − P1 to reference time − P2, so it runs
        // backwards when P1 < P2. 7 runs from − P1 to + P2, which never runs
        // backwards. Both are one product, so P1 = P2 reads, as for 2 to 5.
        // In a unit Table 4 does not name neither has a known length.
        (6, _) if period_unit_read && p1 >= p2 => {
            format!("−{} to −{} average", one(p1), one(p2))
        }
        (7, _) if period_unit_read => format!("−{} to +{} average", one(p1), one(p2)),
        (51, _) => "climatological mean".to_string(),
        // WMO 113-125, and JMA's 132 below: N products whose reference
        // times, or leads, step by P2. One product (N = 1) has no second one
        // for P2 to place, so a P2 of 0 there is the product itself, at its
        // own lead: P1 for the codes over forecasts (117's one forecast is
        // the first, valid at + P1), an analysis where P1 = 0 stands for one,
        // and none for the statistics over analyses from the reference time.
        (113, _) if single => format!("average of one {}", one_at("initialized analysis")),
        (114, _) if single => format!("accum of one {}", one_at("initialized analysis")),
        (115 | 117, _) if single => format!("average of one +{} forecast", one(p1)),
        (116, _) if single => format!("accum of one +{} forecast", one(p1)),
        (118, _) if single => not_used(
            "variance of one initialized analysis".to_string(),
            &[("P1", p1)],
        ),
        (119, _) if single => format!("std dev of one +{} forecast", one(p1)),
        (123, _) if single => not_used("average of one analysis".to_string(), &[("P1", p1)]),
        (124, _) if single => not_used("accum of one analysis".to_string(), &[("P1", p1)]),
        (125, _) if single => format!("std dev of the tendency of one +{} forecast", one(p1)),
        (132, Jma) if single => format!("variance of one {}", one_at("analysis")),
        (113, _) => format!(
            "average of {} issued every {}",
            forecasts_at("initialized analyses"),
            step(p2)?
        ),
        (114, _) => format!(
            "accum of {} issued every {}",
            forecasts_at("initialized analyses"),
            step(p2)?
        ),
        (115, _) => format!("average of {}", one_run()?),
        (116, _) => format!("accum of {}", one_run()?),
        // Leads shrink by P2 as reference times grow by P2, so every forecast
        // is valid at the first reference time + P1.
        (117, _) => format!(
            "average of forecasts valid at +{}, issued every {}",
            one(p1),
            step(p2)?
        ),
        (118, _) => not_used(
            format!(
                "variance of initialized analyses issued every {}",
                step(p2)?
            ),
            &[("P1", p1)],
        ),
        (119, _) => format!("std dev of {}", one_run()?),
        (123, _) => not_used(
            format!("average of analyses every {}", step(p2)?),
            &[("P1", p1)],
        ),
        (124, _) => not_used(
            format!("accum of analyses every {}", step(p2)?),
            &[("P1", p1)],
        ),
        (125, _) => format!("std dev of the tendency of {}", one_run()?),
        // DWD's local codes.
        (11, Dwd) => not_used(format!("+{} initialized (IDFI)", one(p1)), &[("P2", p2)]),
        (13, Dwd) => not_used("analysis".to_string(), &[("P1", p1), ("P2", p2)]),
        (14, Dwd) => not_used(format!("+{} (IFS on GME grid)", one(p1)), &[("P2", p2)]),
        // ECMWF's and JMA's shared local codes: N products, each covering
        // P1 to P2, from runs 24 hours apart (128) or P2 - P1 apart (130).
        // 128's products have "a valid time ranging between reference time
        // + P1 and reference time + P2", WMO 2's words, and its step is a
        // fixed 24 hours, so P1 = P2 is an average of instantaneous
        // forecasts a day apart. 130's step is P2 - P1, so it needs a span.
        (128, Ecmwf | Jma) => format!(
            "average of {} products issued every 24h",
            period_or_instant(p1, p2)?
        ),
        (130, Ecmwf | Jma) => format!(
            "average of {} products issued every {}",
            period(p1, p2)?,
            step(p2 - p1)?
        ),
        // ECMWF's: products valid every (P1 mod 24) hours from P1 to P2. The
        // 24 is a day in hours, so the code is read only in hours; in any
        // other unit, where P1 is a whole number of days (no step at all),
        // and where P2 is not after P1, the raw form shows instead.
        (133, Ecmwf) if pds.time_unit == 1 && p2 > p1 => format!(
            "average of products every {} from +{} to +{}",
            step(p1 % 24)?,
            one(p1),
            one(p2)
        ),
        // JMA's variances, the counterparts of 128 and 130, and of N
        // analyses (P1 = 0) or instantaneous forecasts P2 apart. 129 takes
        // P1 = P2 as 128 does.
        (129, Jma) => format!(
            "variance of {} products issued every 24h",
            period_or_instant(p1, p2)?
        ),
        (131, Jma) => format!(
            "variance of {} products issued every {}",
            period(p1, p2)?,
            step(p2 - p1)?
        ),
        (132, Jma) => format!(
            "variance of {} issued every {}",
            forecasts_at("analyses"),
            step(p2)?
        ),
        // NCEP's local codes (ON388 Table 5). 128-131 and 137-140 average N
        // forecasts, each an accumulation or an average from P1 to P2, from
        // runs 24, P2 - P1, 6 or 12 hours apart. WMO's 4 keeps an empty
        // accumulation, a first step's, but an average of N empty
        // accumulations or averages is not a product anyone writes, so
        // these need a period that covers time.
        (128, Ncep) => format!("average of {} accums issued every 24h", period(p1, p2)?),
        (129, Ncep) => format!(
            "average of {} accums issued every {}",
            period(p1, p2)?,
            step(p2 - p1)?
        ),
        (130, Ncep) => format!("average of {} averages issued every 24h", period(p1, p2)?),
        (131, Ncep) => format!(
            "average of {} averages issued every {}",
            period(p1, p2)?,
            step(p2 - p1)?
        ),
        (137, Ncep) => format!("average of {} accums issued every 6h", period(p1, p2)?),
        (138, Ncep) => format!("average of {} averages issued every 6h", period(p1, p2)?),
        (139, Ncep) => format!("average of {} accums issued every 12h", period(p1, p2)?),
        (140, Ncep) => format!("average of {} averages issued every 12h", period(p1, p2)?),
        // 132-136: climatologies of N analyses or forecasts a year apart,
        // each "for the period from R+P1 to R+P2". Nothing there asks the
        // period to cover time, and a climatology of instantaneous analyses
        // is written P1 = P2 = 0, so P1 = P2 reads.
        (132, Ncep) => format!(
            "climatological average of {} analyses a year apart",
            period_or_instant(p1, p2)?
        ),
        (133, Ncep) => format!(
            "climatological average of {} forecasts a year apart",
            period_or_instant(p1, p2)?
        ),
        (134, Ncep) => format!(
            "climatological RMS diff of {} forecasts and analyses a year apart",
            period_or_instant(p1, p2)?
        ),
        (135, Ncep) => format!(
            "climatological std dev of {} forecasts a year apart",
            period_or_instant(p1, p2)?
        ),
        (136, Ncep) => format!(
            "climatological std dev of {} analyses a year apart",
            period_or_instant(p1, p2)?
        ),
        _ => return None,
    })
}

/// Format the PDS reference time as an ISO 8601 string.
pub fn reference_time(pds: &ProductDefinition) -> String {
    let year = (pds.century as i32 - 1) * 100 + pds.reference_year as i32;
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:00Z",
        year, pds.reference_month, pds.reference_day, pds.reference_hour, pds.reference_minute,
    )
}

/// Combined 16-bit level value (level_value_1 << 8 | level_value_2).
/// Only meaningful for level types whose value is encoded as a single 16-bit
/// integer (e.g. 100 isobaric). For layer types (101, 104, 106, …) the two
/// bytes are independent bounds and this function returns nonsense — callers
/// that want a user-facing string should use [`level_value_str`].
pub fn level_value(pds: &ProductDefinition) -> f64 {
    ((pds.level_value_1 as u16) << 8 | pds.level_value_2 as u16) as f64
}

/// Unit of the level value for a Code Table 3 level type at `centre`, if the
/// type has one. `None` for a surface or whole-column type, whose value octets
/// mean nothing, and for a type whose value is a dimensionless index (model
/// level, eta level).
pub fn level_unit(level_type: u8, centre: u8) -> Option<&'static str> {
    match crate::tables::level_type(level_type, centre)?.value {
        LevelValue::None => None,
        LevelValue::Single { unit, .. } | LevelValue::Layer { unit, .. } => unit,
    }
}

/// Format the PDS level value for display.
///
/// `None` for a type whose value octets mean nothing: a surface, a whole
/// column, a cloud level, and level type 255, which Code Table 3 defines as
/// missing. A host chooses its own placeholder (#775).
///
/// Otherwise, unless the value is coded missing, it is a number without its
/// unit, or a `"<top> – <bottom>"` range for a layer type. How each type reads
/// comes from its row in Code Table 3, the same row that names it. The unit
/// belongs in the level-type column; see [`level_unit`]. A code the table does
/// not name shows the 16-bit value, since nothing says whether it means
/// anything.
///
/// A value coded missing ([`level_coded_missing`]) is the exception. It reads
/// as the level type, exactly [`level_type_str`]'s text, unit included, as a
/// GRIB2 surface with no value reads as its name (#2364). So type 100 at
/// 0xFFFF is `"(hPa) Isobaric level"`, not `"65535"`. A caller that shows this
/// beside [`level_type_str`] drops the value when the two are equal, or the
/// row reads `(hPa) Isobaric level (hPa) Isobaric level`.
///
/// ```
/// use fieldglass_grib1::{Grib1Reader, level_type_str, level_value_str};
///
/// let mut bytes = include_bytes!("../tests/fixtures/j_consecutive_latlon.grib1").to_vec();
/// // PDS octets 10 to 12, after the 8-octet Indicator Section: level type
/// // 100, with every bit of its value set.
/// bytes[17..20].copy_from_slice(&[100, 0xFF, 0xFF]);
/// let reader = Grib1Reader::from_bytes(bytes)?;
/// let pds = reader.messages()[0].pds();
///
/// let level = level_value_str(pds);
/// let level_type = level_type_str(pds);
/// assert_eq!(level.as_deref(), Some("(hPa) Isobaric level"));
/// assert_eq!(level_type, "(hPa) Isobaric level");
///
/// // The value column is left empty rather than repeating the level type.
/// let row = match level.filter(|value| *value != level_type) {
///     Some(value) => format!("{value} {level_type}"),
///     None => level_type,
/// };
/// assert_eq!(row, "(hPa) Isobaric level");
/// # Ok::<(), fieldglass_grib1::FieldglassError>(())
/// ```
pub fn level_value_str(pds: &ProductDefinition) -> Option<String> {
    let octets = [pds.level_value_1, pds.level_value_2];
    // A type that takes no value is never coded missing.
    if level_coded_missing(pds.level_type, pds.originating_centre, octets) {
        return Some(level_type_str(pds));
    }
    let combined = u16::from_be_bytes(octets);
    Some(
        match crate::tables::level_type(pds.level_type, pds.originating_centre).map(|row| row.value)
        {
            Some(LevelValue::None) => return None,
            None | Some(LevelValue::Single { divisor: 1, .. }) => combined.to_string(),
            Some(LevelValue::Single {
                divisor, decimals, ..
            }) => format!("{:.*}", decimals, f64::from(combined) / f64::from(divisor)),
            Some(LevelValue::Layer { top, bottom, .. }) => format!(
                "{} – {}",
                top.show(pds.level_value_1),
                bottom.show(pds.level_value_2)
            ),
        },
    )
}

/// The level's value as numbers, in the unit [`level_unit`] names: the
/// value [`level_value_str`] writes, with `None` beside it, or a layer's top
/// then bottom. So `(850.0, None)` for an isobaric level at 850 hPa,
/// `(0.99, None)` for eta 9900, and `(1000.0, Some(1050.0))` for a type 121
/// layer whose octets are 100 and 50 (1100 hPa minus each). For ordering
/// levels by what they read, which the octets alone do not give where the
/// table counts down from a constant.
///
/// `None` exactly when `level_value_str` writes no number: a type whose
/// octets mean nothing, and a value coded missing.
pub fn level_numbers(pds: &ProductDefinition) -> Option<(f64, Option<f64>)> {
    let octets = [pds.level_value_1, pds.level_value_2];
    if level_coded_missing(pds.level_type, pds.originating_centre, octets) {
        return None;
    }
    let combined = f64::from(u16::from_be_bytes(octets));
    match crate::tables::level_type(pds.level_type, pds.originating_centre).map(|row| row.value) {
        Some(LevelValue::None) => None,
        None => Some((combined, None)),
        Some(LevelValue::Single { divisor, .. }) => Some((combined / f64::from(divisor), None)),
        Some(LevelValue::Layer { top, bottom, .. }) => Some((
            top.value(pds.level_value_1),
            Some(bottom.value(pds.level_value_2)),
        )),
    }
}

/// Whether level type `level_type`'s value, PDS octets 11 and 12, is coded
/// missing at `centre`: every bit set, as GRIB1 codes a value that is not
/// there (#2364). For a type that takes one value, and a code the table does
/// not name, that is 0xFFFF, as eccodes 2.34.1 reads it. For a layer it is
/// both bounds 0xFF, or one bound 0xFF where Code Table 3 gives 255 no value
/// that bound can take: either bound of type 101 (kPa), 108 (sigma) and 120
/// (eta), and the top of 141 (kPa).
///
/// Where one bound of 255 is a value this follows Code Table 3, not eccodes:
/// eccodes marks each layer octet `can_be_missing` (`grib1/section.1.def`),
/// so it reads NCEP's most unstable parcel layer, type 116 at 255 to 0 hPa
/// above the ground, as `MISSING-0`, where ON388 and the message mean
/// 255 hPa (the crate's `tests/fixtures/NOTICE.md`, and ADR 0024).
///
/// `false` for a type whose octets mean nothing (a surface, a cloud level,
/// level type 255), which has no value to be missing.
pub fn level_coded_missing(level_type: u8, centre: u8, octets: [u8; 2]) -> bool {
    match crate::tables::level_type(level_type, centre).map(|row| row.value) {
        Some(LevelValue::None) => false,
        Some(LevelValue::Layer { .. }) => match octets {
            [0xFF, 0xFF] => true,
            [0xFF, _] => layer_bound_out_of_range(level_type, true),
            [_, 0xFF] => layer_bound_out_of_range(level_type, false),
            _ => false,
        },
        Some(LevelValue::Single { .. }) | None => octets == [0xFF, 0xFF],
    }
}

/// Whether a layer bound (the top, or else the bottom) of 255 is outside
/// what Code Table 3 lets that bound be, so all ones there can only be
/// missing: both bounds of type 101 (kPa, so 2550 hPa), of 108 and 120
/// (hundredths of sigma and of eta, so 2.55, where both run from 0 to 1),
/// and the top of 141 (kPa). Any other layer bound of 255 is a value: 104
/// and 106 (25.5 km), 110 (hybrid level 255), 112 (255 cm), 114 (475 K minus
/// it, 220 K), 116 (255 hPa above the ground), 121 (1100 hPa minus it, 845
/// hPa), 128 (1.1 minus 0.255), 141's bottom (845 hPa), and NCEP's 236
/// (255 dam).
fn layer_bound_out_of_range(level_type: u8, top: bool) -> bool {
    match level_type {
        101 | 108 | 120 => true,
        141 => top,
        _ => false,
    }
}

/// Format the level type as `"(<unit>) <name>"` when a unit applies, or just
/// `"<name>"` for surface / dimensionless types. The unit prefix lets the row
/// read naturally with the value column to its left, e.g. `200 (hPa) Isobaric
/// level`.
///
/// The text does not depend on the level's value. For a level coded missing
/// ([`level_coded_missing`]) [`level_value_str`] returns this same text, so
/// show it once: leave the value column empty when the two are equal, as the
/// example on [`level_value_str`] does.
pub fn level_type_str(pds: &ProductDefinition) -> String {
    // An unnamed level type keeps its code (#774).
    let name: std::borrow::Cow<'static, str> =
        match crate::tables::lookup_level_type(pds.level_type, pds.originating_centre) {
            Some(name) => name.into(),
            None => format!("Level type {}", pds.level_type).into(),
        };
    match level_unit(pds.level_type, pds.originating_centre) {
        Some(unit) => format!("({unit}) {name}"),
        None => name.into_owned(),
    }
}

#[cfg(test)]
mod level_display_tests {
    use super::*;

    fn pds(level_type: u8, lv1: u8, lv2: u8) -> ProductDefinition {
        ProductDefinition {
            section_len: 28,
            table_version: 2,
            originating_centre: 98,
            generating_process: 0,
            grid_number: 255,
            has_gds: true,
            has_bms: false,
            parameter_id: 0,
            level_type,
            level_value_1: lv1,
            level_value_2: lv2,
            reference_year: 0,
            reference_month: 1,
            reference_day: 1,
            reference_hour: 0,
            reference_minute: 0,
            time_unit: 1,
            p1: 0,
            p2: 0,
            time_range: 0,
            century: 21,
            sub_centre: 0,
            decimal_scale_factor: 0,
        }
    }

    #[test]
    fn isobaric_300_value_only() {
        // 300 = 1*256 + 44
        let p = pds(100, 1, 44);
        assert_eq!(level_value_str(&p).as_deref(), Some("300"));
        assert_eq!(level_type_str(&p), "(hPa) Isobaric level");
    }

    #[test]
    fn isobaric_50_low_byte() {
        let p = pds(100, 0, 50);
        assert_eq!(level_value_str(&p).as_deref(), Some("50"));
        assert_eq!(level_type_str(&p), "(hPa) Isobaric level");
    }

    #[test]
    fn surface_and_cloud_base_have_no_value_and_no_unit() {
        // Code Table 3 numbers its fixed surfaces from 1: 1 is the surface and
        // 2 the cloud base. Read one code off, every surface field was a cloud
        // base (#869). Nonzero octets, so ignoring them is what is shown.
        let surface = pds(1, 3, 7);
        assert_eq!(level_value_str(&surface), None);
        assert_eq!(level_type_str(&surface), "Ground or water surface");
        let cloud_base = pds(2, 3, 7);
        assert_eq!(level_value_str(&cloud_base), None);
        assert_eq!(level_type_str(&cloud_base), "Cloud base level");
    }

    #[test]
    fn values_read_in_the_unit_their_table_row_states() {
        // 125: height in centimetres, shown in centimetres. It was divided by
        // 100 and shown under a "(cm)" label.
        let p = pds(125, 0x01, 0xf4);
        assert_eq!(level_value_str(&p).as_deref(), Some("500"));
        assert_eq!(
            level_type_str(&p),
            "(cm) Specified height above ground (high precision)"
        );
        // 119: eta in 1/10000, like sigma at 107.
        assert_eq!(
            level_value_str(&pds(119, 0x26, 0xac)).as_deref(),
            Some("0.9900")
        );
        // 120: a layer of eta in 1/100 per octet, like sigma at 108.
        assert_eq!(
            level_value_str(&pds(120, 50, 99)).as_deref(),
            Some("0.50 – 0.99")
        );
        // 141: top in kPa, bottom as 1100 hPa minus it; both shown in hPa.
        let p = pds(141, 50, 100);
        assert_eq!(level_value_str(&p).as_deref(), Some("500 – 1000"));
        assert_eq!(
            level_type_str(&p),
            "(hPa) Layer between two isobaric surfaces (mixed precision)"
        );
        // 20: temperature in 1/100 K.
        let p = pds(20, 0x6a, 0xb5);
        assert_eq!(level_value_str(&p).as_deref(), Some("273.17"));
        assert_eq!(level_type_str(&p), "(K) Isothermal level");
    }

    #[test]
    fn height_above_ground_2m() {
        let p = pds(105, 0, 2);
        assert_eq!(level_value_str(&p).as_deref(), Some("2"));
        assert_eq!(level_type_str(&p), "(m) Specified height above ground");
    }

    #[test]
    fn isobaric_layer_uses_two_bounds() {
        // Layer between 100 kPa and 85 kPa (1000 hPa – 850 hPa).
        let p = pds(101, 100, 85);
        assert_eq!(level_value_str(&p).as_deref(), Some("100 – 85"));
        assert_eq!(
            level_type_str(&p),
            "(kPa) Layer between two isobaric levels"
        );
    }

    #[test]
    fn potential_vorticity_2_pvu() {
        let p = pds(117, 7, 208);
        assert_eq!(level_value_str(&p).as_deref(), Some("2.000"));
        assert_eq!(level_type_str(&p), "(PVU) Potential vorticity surface");
    }

    #[test]
    fn unknown_level_type_falls_back_to_raw_with_no_unit() {
        let p = pds(250, 1, 0);
        assert_eq!(level_value_str(&p).as_deref(), Some("256"));
        // The code survives into the column, rather than a placeholder every
        // unnamed type shares (#774).
        assert_eq!(level_type_str(&p), "Level type 250");
        // 255 is the table's own missing code, and is named so.
        assert_eq!(level_type_str(&pds(255, 0, 0)), "Missing");
        // A missing level type has no level value either (#775).
        assert_eq!(level_value_str(&pds(255, 0, 50)), None);
        // A named type, for the known half of the same rule.
        assert_eq!(level_type_str(&pds(102, 0, 0)), "Mean sea level");
    }

    /// A level coded missing, all its bits set, reads as its level type, as
    /// GRIB2's level with no value reads as its surface's name (#2364). The
    /// layer cases are ADR 0024's table written out: for each layer type, the
    /// text with the top bound 0xFF and with the bottom bound 0xFF. eccodes
    /// 2.34.1 reads any layer bound of 0xFF as MISSING; where 255 is a value
    /// this follows Code Table 3 (`tests/fixtures/NOTICE.md`).
    #[test]
    fn a_level_coded_missing_reads_as_its_level_type() {
        let at = |centre: u8, level_type: u8, lv1: u8, lv2: u8| ProductDefinition {
            originating_centre: centre,
            ..pds(level_type, lv1, lv2)
        };
        let check = |centre: u8, code: u8, octets: [u8; 2], missing: bool, text: &str| {
            let p = at(centre, code, octets[0], octets[1]);
            let case = format!("centre {centre}, type {code}, octets {octets:?}");
            assert_eq!(level_coded_missing(code, centre, octets), missing, "{case}");
            assert_eq!(level_value_str(&p).as_deref(), Some(text), "{case}");
            assert_eq!(level_numbers(&p).is_none(), missing, "{case}");
        };

        // Type, level type text, then the value text with [255, 50] and with
        // [50, 255]. `None` is a bound that cannot be 255, so the level is
        // missing and reads as its type.
        type Row = (u8, &'static str, Option<&'static str>, Option<&'static str>);
        #[rustfmt::skip]
        let wmo: [Row; 12] = [
            (101, "(kPa) Layer between two isobaric levels", None, None),
            (104, "(hm) Layer between two altitudes above MSL", Some("255 – 50"), Some("50 – 255")),
            (106, "(hm) Layer between two heights above ground", Some("255 – 50"), Some("50 – 255")),
            (108, "(σ) Layer between two sigma levels", None, None),
            (110, "Layer between two hybrid levels", Some("255 – 50"), Some("50 – 255")),
            (112, "(cm) Layer between two depths below land surface", Some("255 – 50"), Some("50 – 255")),
            (114, "(K) Layer between two isentropic levels", Some("220 – 425"), Some("425 – 220")),
            (116, "(hPa) Layer between two pressure difference levels", Some("255 – 50"), Some("50 – 255")),
            (120, "Layer between two eta levels", None, None),
            (121, "(hPa) Layer between two isobaric surfaces (high precision)", Some("845 – 1050"), Some("1050 – 845")),
            (128, "(σ) Layer between two sigma levels (high precision)", Some("0.845 – 1.050"), Some("1.050 – 0.845")),
            (141, "(hPa) Layer between two isobaric surfaces (mixed precision)", None, Some("500 – 845")),
        ];
        #[rustfmt::skip]
        let ncep: [Row; 1] = [
            (236, "(dam) Layer between two depths below ocean surface", Some("255 – 50"), Some("50 – 255")),
        ];
        let centres = [0, 7, 34, 98];
        let layer_rows = centres
            .iter()
            .flat_map(|&centre| wmo.iter().map(move |row| (centre, row)))
            .chain(ncep.iter().map(|row| (7, row)));
        for (centre, &(code, name, top, bottom)) in layer_rows {
            assert_eq!(level_type_str(&at(centre, code, 0, 0)), name);
            check(centre, code, [0xFF, 0xFF], true, name);
            check(centre, code, [0xFF, 50], top.is_none(), top.unwrap_or(name));
            check(
                centre,
                code,
                [50, 0xFF],
                bottom.is_none(),
                bottom.unwrap_or(name),
            );
        }

        // A single value, and a code the table does not name, is missing at
        // 0xFFFF and only there.
        check(98, 100, [0xFF, 0xFF], true, "(hPa) Isobaric level");
        check(98, 100, [0xFF, 0xFE], false, "65534");
        check(98, 100, [0xFE, 0xFF], false, "65279");
        check(98, 210, [0xFF, 0xFF], true, "(Pa) Isobaric surface");
        check(34, 126, [0xFF, 0xFF], true, "Level type 126");
        check(34, 126, [0xFF, 0xFE], false, "65534");
        // NCEP's most unstable parcel layer, 255 to 0 hPa above the ground,
        // which eccodes reads as `MISSING-0`.
        check(7, 116, [0xFF, 0], false, "255 – 0");
        assert_eq!(
            level_numbers(&at(7, 116, 0xFF, 0)),
            Some((255.0, Some(0.0)))
        );
        // A type that takes no value has none to be missing: a surface, NCEP's
        // 210 cloud level, and level type 255.
        for (centre, code) in [(98, 1), (7, 210), (98, 255)] {
            assert!(!level_coded_missing(code, centre, [0xFF, 0xFF]), "{code}");
            assert_eq!(level_value_str(&at(centre, code, 0xFF, 0xFF)), None);
        }

        // Every other row of Code Table 3, so that no row is left out above:
        // each takes one value or none, and one that takes a value is missing
        // at 0xFFFF.
        let (mut singles, mut layers) = (0, 0);
        for centre in centres {
            for code in 0..=255u8 {
                match crate::tables::level_type(code, centre).map(|row| row.value) {
                    Some(LevelValue::Layer { .. }) => layers += 1,
                    Some(LevelValue::Single { .. }) => {
                        singles += 1;
                        let name = level_type_str(&at(centre, code, 0, 0));
                        check(centre, code, [0xFF, 0xFF], true, &name);
                    }
                    Some(LevelValue::None) | None => {}
                }
            }
        }
        // 12 WMO layers at four centers and NCEP's 236 are the 49 above.
        assert_eq!((singles, layers), (59, 49));
    }

    /// [`level_numbers`] is the value [`level_value_str`] writes, a layer's
    /// top then bottom, in the unit [`level_unit`] names.
    #[test]
    fn level_numbers_are_the_values_the_text_shows() {
        assert_eq!(level_numbers(&pds(100, 1, 44)), Some((300.0, None)));
        assert_eq!(level_numbers(&pds(119, 0x26, 0xac)), Some((0.99, None)));
        assert_eq!(level_numbers(&pds(101, 50, 100)), Some((50.0, Some(100.0))));
        assert_eq!(
            level_numbers(&pds(121, 100, 50)),
            Some((1000.0, Some(1050.0)))
        );
        assert_eq!(
            level_numbers(&pds(141, 50, 100)),
            Some((500.0, Some(1000.0)))
        );
        assert_eq!(
            level_numbers(&pds(114, 175, 100)),
            Some((300.0, Some(375.0)))
        );
        assert_eq!(level_numbers(&pds(108, 50, 99)), Some((0.5, Some(0.99))));
        assert_eq!(level_numbers(&pds(128, 100, 50)), Some((1.0, Some(1.05))));
        // A code the table does not name: its two octets as one value.
        assert_eq!(level_numbers(&pds(250, 1, 0)), Some((256.0, None)));
        // A type that takes no value has none.
        assert_eq!(level_numbers(&pds(1, 3, 7)), None);
        // Every value the text shows, the numbers state.
        for code in 0..=255u8 {
            for (lv1, lv2) in [(0, 0), (1, 44), (50, 100), (254, 254)] {
                let p = pds(code, lv1, lv2);
                assert_eq!(
                    level_numbers(&p).is_some(),
                    level_value_str(&p).is_some(),
                    "{code}"
                );
            }
        }
    }
}

#[cfg(test)]
mod forecast_display_tests {
    use super::*;

    fn pds_time(time_unit: u8, time_range: u8, p1: u8, p2: u8) -> ProductDefinition {
        ProductDefinition {
            section_len: 28,
            table_version: 2,
            originating_centre: 98,
            generating_process: 0,
            grid_number: 255,
            has_gds: true,
            has_bms: false,
            parameter_id: 0,
            level_type: 1,
            level_value_1: 0,
            level_value_2: 0,
            reference_year: 0,
            reference_month: 1,
            reference_day: 1,
            reference_hour: 0,
            reference_minute: 0,
            time_unit,
            p1,
            p2,
            time_range,
            century: 21,
            sub_centre: 0,
            decimal_scale_factor: 0,
        }
    }

    #[test]
    fn plain_forecast_at_p1() {
        // hours unit, tr=0 (forecast at ref+P1), p1=24
        assert_eq!(forecast_display(&pds_time(1, 0, 24, 0)), "+24h");
    }

    #[test]
    fn analysis_renders_word() {
        assert_eq!(forecast_display(&pds_time(1, 1, 0, 0)), "analysis");
    }

    #[test]
    fn accumulation_shows_both_bounds() {
        // tr=4 accumulation, p1=0 to p2=24h
        assert_eq!(forecast_display(&pds_time(1, 4, 0, 24)), "0–24h accum");
    }

    #[test]
    fn average_range_shows_both_bounds() {
        assert_eq!(forecast_display(&pds_time(1, 3, 6, 12)), "6–12h average");
    }

    #[test]
    fn grib1_time_unit_table_is_not_the_grib2_one() {
        // ON388 Table 4: 13 is 15 minutes (a second in GRIB2's 4.4), 14 is
        // 30 minutes, and a second is 254. Reading GRIB2's table here reported
        // the first as +0h and the third as +7200h.
        assert_eq!(forecast_display(&pds_time(13, 0, 8, 0)), "+2h");
        assert_eq!(forecast_display(&pds_time(14, 0, 4, 0)), "+2h");
        // 7200 s = 2 h. P1 is one octet, so a seconds lead needs time range
        // 10 (16-bit P1) to express anything but a few minutes.
        assert_eq!(forecast_display(&pds_time(254, 10, 0x1C, 0x20)), "+2h");
        assert_eq!(p1_to_hours(13, 8), Some(2));
        assert_eq!(p1_to_hours(14, 4), Some(2));
        assert_eq!(p1_to_hours(254, 7200), Some(2));
    }

    #[test]
    fn sub_hourly_leads_round_rather_than_truncate() {
        // 90 minutes is nearer two hours than one; truncation called it +1h.
        assert_eq!(p1_to_hours(14, 3), Some(2)); // 3 × 30 min
        assert_eq!(p1_to_hours(0, 90), Some(2)); // 90 min
        assert_eq!(p1_to_hours(13, 2), Some(1)); // 30 min → 1h (nearest)
    }

    #[test]
    fn calendar_units_keep_their_own_label_instead_of_becoming_hours() {
        // A 6-month mean read "+6h" — a lead time invented out of the unit
        // code. There is no hours value for a month, so say month.
        assert_eq!(p1_to_hours(3, 6), None);
        assert_eq!(forecast_display(&pds_time(3, 0, 6, 0)), "+6 month");
        assert_eq!(forecast_display(&pds_time(4, 0, 1, 0)), "+1 year");
        assert_eq!(forecast_display(&pds_time(3, 4, 0, 6)), "0–6 month accum");
        // An unknown code is not silently reported as hours either, and the
        // label keeps the code rather than a placeholder (#774). A period in
        // it has no known length, so it shows raw, as one in the missing
        // unit does (#1632).
        assert_eq!(p1_to_hours(200, 5), None);
        assert_eq!(
            forecast_display(&pds_time(200, 0, 5, 0)),
            "+5 time unit 200"
        );
        assert_eq!(
            forecast_display(&pds_time(200, 4, 0, 6)),
            "time range 4, P1 0 time unit 200, P2 6 time unit 200"
        );
    }

    /// A lead from P1 in a missing time unit (255) has no hours, even at 0,
    /// because the message does not say what P1 counts (owner decision on
    /// #1595). An analysis keeps its 0, since its start does not use P1.
    #[test]
    fn a_lead_in_a_missing_unit_has_no_hours() {
        assert_eq!(forecast_hours(&pds_time(255, 0, 0, 0)), None);
        assert_eq!(forecast_hours(&pds_time(255, 0, 6, 0)), None);
        assert_eq!(forecast_hours(&pds_time(255, 10, 0, 0)), None);
        assert_eq!(forecast_hours(&pds_time(255, 4, 0, 6)), None);
        assert_eq!(forecast_hours(&pds_time(255, 1, 0, 0)), Some(0));
        assert_eq!(forecast_hours(&pds_time(255, 123, 0, 6)), Some(0));
        // 113 and 114 at P1 = 0 are statistics over analyses, so they start
        // at the reference time too; at any other P1 they are forecasts.
        // So is JMA's 132, a variance of analyses at P1 = 0.
        let at = |centre: u8, unit: u8, code: u8, p1: u8| {
            let mut pds = pds_time(unit, code, p1, 6);
            pds.originating_centre = centre;
            forecast_hours(&pds)
        };
        for (centre, code) in [(98u8, 113u8), (98, 114), (34, 132)] {
            assert_eq!(at(centre, 255, code, 0), Some(0), "{centre}/{code}");
            assert_eq!(at(centre, 255, code, 6), None, "{centre}/{code}");
            assert_eq!(at(centre, 1, code, 6), Some(6), "{centre}/{code}");
        }
        // The text says the unit is missing, as GRIB2's does (#1605).
        assert_eq!(forecast_display(&pds_time(255, 0, 0, 0)), "+0 Missing");
        // 0 in a calendar unit is still the reference time.
        assert_eq!(forecast_hours(&pds_time(3, 0, 0, 0)), Some(0));
    }

    #[test]
    fn sixteen_bit_p1_reaches_the_hours_number_too() {
        // Time range 10 spends both octets on one P1. The display always
        // assembled it; `forecast_hours` read octet 19 alone, so a +12h
        // forecast reported 0 hours in the numeric column.
        let pds = pds_time(1, 10, 0, 12);
        assert_eq!(forecast_display(&pds), "+12h");
        assert_eq!(forecast_hours(&pds), Some(12));
        let big = pds_time(1, 10, 1, 44); // 0x012C = 300
        assert_eq!(forecast_hours(&big), Some(300));
    }

    #[test]
    fn an_unnamed_time_range_is_not_shown_as_a_forecast() {
        // Every code past 51 used to print `+P1`; 8 is reserved in WMO's
        // table and named by no center's.
        let pds = pds_time(1, 8, 6, 18);
        assert_eq!(forecast_display(&pds), "time range 8, P1 6h, P2 18h");
        assert_eq!(forecast_hours(&pds), None);
        // An unnamed unit as well keeps both codes.
        assert_eq!(
            forecast_display(&pds_time(200, 8, 6, 18)),
            "time range 8, P1 6 time unit 200, P2 18 time unit 200"
        );
    }

    #[test]
    fn statistics_over_runs_keep_a_calendar_unit() {
        // A monthly step has no hours length, so it keeps its unit.
        assert_eq!(
            forecast_display(&pds_time(3, 123, 0, 1)),
            "average of analyses every 1 month"
        );
        assert_eq!(
            forecast_display(&pds_time(3, 128, 0, 1)),
            "average of 0–1 month products issued every 24h"
        );
        assert_eq!(forecast_hours(&pds_time(1, 113, 24, 24)), Some(24));
    }

    /// `forecast_hours` is where the product starts (#1565): P1 for a
    /// forecast or a period from P1, 0 for an analysis or a statistic over
    /// analyses from the reference time whatever P1 holds, and −P1 for a
    /// period that starts before it.
    #[test]
    fn the_hours_number_is_where_the_product_starts() {
        for (code, hours) in [
            (0u8, 6),
            (1, 0),
            (2, 6),
            (3, 6),
            (4, 6),
            (5, 6),
            // WMO FM 92 Table 5 puts codes 6 and 7 from reference time − P1,
            // so they start at −P1. This differs from eccodes 2.34.1 on
            // purpose: its startStep is +P1 for both (G1StepRange.cc). Code
            // 6 is below, since it runs forward only when P1 > P2.
            (7, -6),
            (10, 6 << 8 | 18),
            (51, 0),
            (113, 6),
            (114, 6),
            (115, 6),
            (116, 6),
            (117, 6),
            (118, 0),
            (119, 6),
            (123, 0),
            (124, 0),
            (125, 6),
            (128, 6),
            (130, 6),
            (133, 6),
        ] {
            assert_eq!(
                forecast_hours(&pds_time(1, code, 6, 18)),
                Some(hours),
                "time range {code}"
            );
        }
        // Code 6's period runs from − P1 to − P2, so P1 = 6, P2 = 18 runs
        // backwards and has no start to give (#1567). The other way round it
        // starts at −P1.
        assert_eq!(forecast_hours(&pds_time(1, 6, 6, 18)), None);
        assert_eq!(forecast_hours(&pds_time(1, 6, 18, 6)), Some(-18));
        // DWD's 13 is an analysis at DWD only; elsewhere it is unnamed.
        let mut dwd = pds_time(1, 13, 6, 0);
        dwd.originating_centre = 78;
        assert_eq!(forecast_hours(&dwd), Some(0));
        dwd.time_range = 14;
        assert_eq!(forecast_hours(&dwd), Some(6));
        assert_eq!(forecast_hours(&pds_time(1, 13, 6, 0)), None);
        // In a sub-hour unit the start rounds like any lead: −3 × 30 min.
        assert_eq!(forecast_hours(&pds_time(14, 6, 3, 1)), Some(-2));
        // A start at the reference time is 0 hours in any unit, so an
        // analysis-type product in months still has its 0 (#1565 review).
        assert_eq!(forecast_hours(&pds_time(3, 123, 0, 1)), Some(0));
        assert_eq!(forecast_hours(&pds_time(3, 51, 0, 1)), Some(0));
        assert_eq!(forecast_hours(&pds_time(4, 1, 5, 0)), Some(0));
        // A nonzero start in a unit with no fixed length still has none.
        assert_eq!(forecast_hours(&pds_time(3, 0, 6, 0)), None);
        assert_eq!(forecast_hours(&pds_time(3, 3, 1, 2)), None);
    }

    #[test]
    fn time_unit_days_converts_to_hours() {
        // unit=2 (days), p1=1 → 24h
        assert_eq!(forecast_display(&pds_time(2, 0, 1, 0)), "+24h");
    }
}

#[cfg(test)]
mod matrix_bitmap_tests {
    use super::*;
    use crate::packing::matrix::MatrixValues;

    const FIXTURE: &[u8] = include_bytes!("../tests/fixtures/hand_matrix_of_values.grib1");

    /// A bitmap that is not one bit per grid point is refused before the cell
    /// cap, with the wording GRIB2's matrix decoder uses, so both editions
    /// reject it at the same step (#824). Over the committed matrix fixture as
    /// it is, and with NR and NC set to 0xFFFF, where the cell cap would
    /// otherwise speak first.
    #[test]
    fn a_wrong_length_bitmap_is_named_before_the_cell_cap() {
        for oversized in [false, true] {
            let mut bytes = FIXTURE.to_vec();
            if oversized {
                let bds = Grib1Reader::from_bytes(FIXTURE.to_vec())
                    .expect("parses")
                    .messages[0]
                    .bds_range
                    .start as usize;
                bytes[bds + 14..bds + 18].fill(0xFF); // NR, NC
            }
            let reader = Grib1Reader::from_bytes(bytes).expect("the edit keeps the framing");
            let inputs = reader.decode_inputs(0).expect("inputs");
            let n = inputs.expected_count;
            for len in [n - 1, n + 1] {
                let bitmap = vec![true; len];
                let err = decode_matrix_of_values(
                    &inputs.bds_bytes,
                    &inputs.header,
                    inputs.decimal_scale,
                    Some(&bitmap),
                    n,
                )
                .unwrap_err();
                assert!(
                    matches!(&err, FieldglassError::Parse(m)
                        if *m == format!("bitmap length {len} != grid-point count {n}")),
                    "oversized {oversized}, {len} bits: got {err:?}"
                );
            }
        }
    }

    /// The committed matrix's BDS rewritten for `points` grid points, the
    /// first `present` of them present, each with an `nr` × `nc` matrix of
    /// `bits`-bit values, the secondary bitmaps every bit set and `short`
    /// bytes short, then `extra` bytes of coded values, decoded with N
    /// stated as `n`. With `present` [`NO_BITMAP`], no BMS applies and
    /// every point is present.
    fn matrix(
        points: usize,
        (present, n): (usize, u16),
        (nr, nc): (u16, u16),
        bits: u8,
        short: usize,
        extra: usize,
    ) -> Result<MatrixValues, FieldglassError> {
        let reader = Grib1Reader::from_bytes(FIXTURE.to_vec()).expect("parses");
        let inputs = reader.decode_inputs(0).expect("inputs");
        let mut header = inputs.header;
        // The fixture's matrix sub-header ends at 24: it has no coefficients.
        let mut bds = inputs.bds_bytes[..24].to_vec();
        bds[10] = bits;
        bds[11..13].copy_from_slice(&n.to_be_bytes());
        bds[14..16].copy_from_slice(&nr.to_be_bytes());
        bds[16..18].copy_from_slice(&nc.to_be_bytes());
        let (bitmap, present) = if present == NO_BITMAP {
            (None, points)
        } else {
            let mut bitmap = vec![false; points];
            bitmap[..present].fill(true);
            (Some(bitmap), present)
        };
        let sec_bytes = (present * usize::from(nr) * usize::from(nc)).div_ceil(8);
        bds.resize(bds.len() + sec_bytes - short, 0xFF);
        bds.resize(bds.len() + extra, 0);
        header.section_len = bds.len() as u32;
        header.bits_per_value = bits;
        bds[..3].copy_from_slice(&header.section_len.to_be_bytes()[1..]);
        decode_matrix_of_values(
            &bds,
            &header,
            inputs.decimal_scale,
            bitmap.as_deref(),
            points,
        )
    }

    /// For [`matrix`]: no BMS, every point present.
    const NO_BITMAP: usize = usize::MAX;

    /// Past the cell cap, the BMS-free path counts every point present
    /// (#2572): 300 points of 512 x 512 need 9,830,400 bytes of secondary
    /// bitmaps, and a byte fewer is damage. A count of bits that is no
    /// whole number of bytes still needs its last byte: 265 points of
    /// 157 x 1,613, one of them present, take 253,241 bits, 31,656 bytes,
    /// and 31,655 is damage.
    #[test]
    fn a_matrix_past_the_cap_with_no_bit_map_is_checked_for_its_bitmaps() {
        for (case, got, limit) in [
            (
                "no BMS, held",
                matrix(300, (NO_BITMAP, 300), (512, 512), 8, 0, 0),
                true,
            ),
            (
                "no BMS, short",
                matrix(300, (NO_BITMAP, 300), (512, 512), 8, 1, 0),
                false,
            ),
            (
                "odd bits, held",
                matrix(265, (1, 1), (157, 1613), 8, 0, 0),
                true,
            ),
            (
                "odd bits, short",
                matrix(265, (1, 1), (157, 1613), 8, 1, 0),
                false,
            ),
        ] {
            let err = got.unwrap_err();
            if limit {
                assert!(
                    matches!(&err, FieldglassError::UnsupportedSection(_)),
                    "{case}: {err:?}"
                );
            } else {
                assert!(
                    matches!(&err, FieldglassError::Parse(m) if m.ends_with("overrun the section")),
                    "{case}: {err:?}"
                );
            }
        }
    }

    /// Past the cell cap, a matrix whose section holds its secondary
    /// bitmaps is the reader's limit, and one that doesn't, or whose N
    /// disagrees with its bit map, is damage, found first (#2572). 300
    /// points of 512 × 512 are past the cap; one present point's bitmaps
    /// are 32,768 bytes.
    #[test]
    fn a_matrix_past_the_cell_cap_is_a_limit_unless_its_sections_are_short() {
        let big = (512, 512);
        let err = matrix(300, (1, 1), big, 8, 0, 0).unwrap_err();
        assert!(
            matches!(&err, FieldglassError::UnsupportedSection(m)
                if m.contains("300 grid points of 262144 cells (NR·NC) each is 78643200 cells")),
            "{err:?}"
        );
        let err = matrix(300, (1, 1), big, 8, 1, 0).unwrap_err();
        assert!(
            matches!(&err, FieldglassError::Parse(m)
                if m == "grid_simple_matrix secondary bitmaps (32768 bytes) overrun the section"),
            "{err:?}"
        );
        let err = matrix(300, (1, 2), big, 8, 0, 0).unwrap_err();
        assert!(
            matches!(&err, FieldglassError::Parse(m) if m.contains("N (octetAtWichPackedDataBegins = 2) disagrees with 1 present grid point")),
            "{err:?}"
        );
    }

    /// The cell cap is inclusive. 256 points of 512 × 512 are exactly
    /// 67,108,864 cells and pass it: the coded values the set bits call for
    /// are missing, which the decode past the cap finds. 265 points of
    /// 157 × 1,613 are one cell more, refused as the limit before the
    /// bitmaps are read. Neither allocates the cells.
    #[test]
    fn the_matrix_cell_cap_is_inclusive() {
        let err = matrix(256, (1, 1), (512, 512), 8, 0, 0).unwrap_err();
        // The first coded value is read from no bytes: the cap was passed.
        assert!(
            matches!(&err, FieldglassError::Parse(m)
                if m == "bit reader exhausted at offset 0 reading 8 bits"),
            "{err:?}"
        );
        let err = matrix(265, (1, 1), (157, 1613), 8, 0, 0).unwrap_err();
        assert!(
            matches!(&err, FieldglassError::UnsupportedSection(m)
                if m.contains("is 67108865 cells")),
            "{err:?}"
        );
    }
}
