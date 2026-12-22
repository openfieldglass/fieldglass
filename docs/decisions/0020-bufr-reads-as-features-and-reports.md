# 0020 — BUFR reads as features and reports, not as fields

**Status:** Decisions 1 to 4 accepted 2026-12-10 (the owner's four answers
on #1992). Decision 7's element key accepted by the owner 2026-12-16 (on
#1998), and decision 6's `count()` answering 0, the `snake_case` wire
spelling of the feature types, decision 8's refusal of 2 21 and 2 41 to
2 43, no century guessed for edition 3's year, how master table versions
without tables and master table 10 are read, and `bufr` staying out of the
umbrella's default features the same day (on #1991).
Decisions 5 to 9, and every rule elsewhere tagged "this record's
call", proposed and pending the owner. Written 2026-12-11. Governs the BUFR
epic #1991: #1993, #1994, #1995, #1996, #1997 and #1998, with #1999, #2000
and #2001 after them. Shares #1974
(`Format::Bufr` detection, breaking) with the GeoTIFF epic.

## Context

BUFR (WMO FM 94) is the format the WMO uses to exchange observations: surface
reports from land stations and ships (SYNOP), radiosonde soundings (TEMP),
aircraft reports, tropical-cyclone tracks, and much more. DWD and ECMWF
publish it openly. Fieldglass can't open it today. `fieldglass_core::Format`
has no variant for it, and nothing in the workspace reads it.

A BUFR message is a run of six sections. Editions 3 and 4 share the layout
except for section 1, as eccodes' definitions spell it out
(`definitions/bufr/boot_edition_{3,4}.def`, `section.1.{3,4}.def`,
`section.3.def`, `section.4.def`, `section.5.def`):

| Section | Holds | Edition 3 | Edition 4 |
| --- | --- | --- | --- |
| 0 | `BUFR`, total length (octets 5 to 7), edition (octet 8) | same | same |
| 1 | Identification | 1-octet sub-center (5) and center (6), data category (9) and subcategory (10), master table version (11), local table version (12), year of century (13) to minute (17) | 2-octet center (5 to 6) and sub-center (7 to 8), data category (11), international (12) and local (13) subcategory, master table version (14), local table version (15), 4-digit year (16 to 17) to second (22) |
| 2 | Optional local section, present when bit 1 of section 1's flag octet is set (WMO numbers bits from 1, the most significant) | same | same |
| 3 | Number of data subsets (octets 5 to 6), flags (octet 7: bit 1 observed data, bit 2 compressed), then the descriptors, two octets each | same | same |
| 4 | The data, a bit stream from octet 5 | same | same |
| 5 | `7777` | same | same |

Section 1 also names the master table number (octet 4), 0 for meteorology.

The data in section 4 can't be read without tables. Section 3 holds a list of
descriptors, each 16 bits split as F (2 bits), X (6) and Y (8). F = 0 is an
element from Table B, which gives its unit, scale, reference value and width
in bits. F = 1 replicates the descriptors that follow, either a fixed number
of times or a number read from the data. After a delayed replication factor
(0 31 000, 0 31 001 or 0 31 002) the descriptors are read that many times.
After a delayed repetition factor (0 31 011 or 0 31 012), "descriptor and
data repetition", the data is read once and repeated that many times. F = 2
is a Table C operator that changes how later elements are read. F = 3 is a
Table D sequence that expands into other descriptors. So a message is decoded
by expanding its descriptor list through Tables D and C and reading each
element at the width Table B gives it, and those widths depend on the table
version the message names.

A missing value is an element with every bit set (WMO-No. 306, Vol. I.2,
Regulation 94.1.5, which makes an exception of "data description operator
qualifiers in Class 31"). The reader draws the exception as eccodes 2.45.0
does (`grib_bufr_descriptor_can_be_missing` in
`src/eccodes/grib_bufr_descriptor.cc`): a 1-bit element and 0 31 031 (data
present indicator) are never missing, because all ones is a real value for
them.

One message carries one or more data subsets, each one report: a station's
observation, one sounding, one ensemble member's track. In a compressed
message the values are stored element by element across subsets (a reference
value at the element's width, a 6-bit increment width, then one increment per
subset at that width) rather than subset by subset (Regulation 94.6.3,
note 2). A subset whose increment is all ones is missing (Regulation
94.1.6). When the increment width is zero, no increments follow and every
subset has the reference value. A reference of all ones is missing in every
subset, whatever increment width and increments follow it (Regulation
94.1.7; eccodes adds the increments to it, a divergence recorded in the
fixtures' `NOTICE.md`). The two exceptions above
hold here too: a 1-bit element and 0 31 031 are never missing. A character
element counts its
increment width in octets rather than bits (eccodes
`src/eccodes/accessor/BufrDataArray.cc`, around lines 471 and 482, ECC-428).
Compression is a storage detail. A subset reads the same either way.

Two more facts from the Manual on Codes shape the error surface. Classes 48 to
63 of Table B, and entries 192 to 255 in every class, are reserved for local
use (Table B, notes 5 and 6, read in WMO-No. 306 Vol I.2 Table B v33.0.0; the
current edition was not checked), so a message that uses one can't be read
with the WMO tables alone. Operator 2 06 YYY exists for that case: "YYY bits
of data are described by the immediately following descriptor", which lets a
reader skip a local element it doesn't know. It applies to element descriptors
only (Table C, note 12).

So BUFR isn't gridded. A report is a tree of named values (replication
nests), and its position, if it has one, is one of its values. That fits
neither half of `Session` today. `Addressing::Messages` assumes every message
is a `Field` on a `GridGeometry`, and `MessageListing` carries a grid, a
placement and grid support for each message. `Addressing::Variables`
assumes named arrays over shared dimensions.

Others have faced the same shape. CF chapter 9, "Discrete Sampling
Geometries", names six feature types (`point`, `timeSeries`, `trajectory`,
`profile`, `timeSeriesProfile`, `trajectoryProfile`), and netCDF-Java's
Common Data Model reads observation formats, BUFR among them, as those
feature types. OGC CoverageJSON's domain types describe the same shapes in
JSON.

The scoping pass on #1991 (2026-12-10) found no Rust crate to build on:
`tinybufr` 0.1.3, `bufr` 0.1.1 and `rustbufrkit` are partial or unmaintained.

## Decision

Names below are provisional, in the sense of
[`docs/architecture/planned/README.md`](../architecture/planned/README.md):
the implementing issue may rename them, and a name the codebase already uses
wins over a new one. Decisions 1 to 4 are the owner's. The rest is this
record's design within them, written so #1993 to #1998 can be built from it.

### 1. First-release decode scope (owner decision 1, 2026-12-10)

In 0.7.0 the decoder reads:

- editions 3 and 4, sections 0 to 5;
- Table D expansion, and fixed and delayed replication;
- operators 2 01 (data width), 2 02 (scale), 2 03 (reference values),
  2 05 (characters), 2 06 (local descriptor width), 2 07 (scale, reference
  and width together) and 2 08 (character width);
- missing values;
- uncompressed and compressed messages with any number of subsets.

That covers DWD's SYNOP, TEMP and ship reports and ECMWF's cyclone tracks.

Out of scope, and so a reason rather than a decode:

- 2 04 (associated fields) and the quality-control and bitmap operators.
  In the owner's words: "The quality-control operators and bitmaps (204, 222
  to 237) stay unplanned in #1999: a message that uses one stops with a clear
  reason naming the operator."
- Edition 2, local tables and NCEP PrepBUFR. They stay in #2000, unplanned.

So 2 04 is out although it falls in the range 2 01 to 2 08.

Amended by #2054: local tables are now read. The crate bundles DWD's and
ECMWF's local Table B and D, generated from eccodes' definitions, and
applies a file's own DX tables messages (data category 11) to the messages
after them, as NCEP's BUFRLIB applies its DX tables. Decisions 8 and 9 say
what that changes. Edition 2 and PrepBUFR's own structure stay in #2000.

### 2. Each message decodes with the table version it names (owner decision 2, 2026-12-10)

The crate ships the latest WMO master tables plus a generated table of older
definitions. The owner measured, on 2026-12-10, every Table B element (scale,
reference, width) and Table D sequence against the latest, over
`wmo-im/BUFR4` v31 to v47 and eccodes' copies of v2 to v44:

| Versions | Entries that decode differently with the latest tables |
| --- | --- |
| v2 to v12 | 30 |
| v13 to v18 | 64 |
| v19 to v35 | none |
| v36 and v37 | one, 0 15 083, added with reference 0 and corrected to -8192 in v38 |
| v38 to v47 | none |

Nothing has been removed since v31; older versions hold 26 Table B elements
and 4 sequences the latest lacks. So "entries are only added" holds from
about v19, apart from one corrected error, and not for older archives.

The generator (`tools/gen_wmo_bufr_tables.py`, #1993) therefore emits:

- the latest Table B, C and D, from `wmo-im/BUFR4` at a pinned tag (v47);
- for every entry that differs in any older version, the older definition
  keyed by the range of versions it applies to (about 95 entries today);
- the entries that older versions have and the latest lacks.

The decoder reads each element with the definition for the message's master
table version. The generator fails when a new release redefines an existing
entry, so a change is reviewed rather than absorbed. Versions 31 and later
come from `wmo-im/BUFR4` (MIT). Versions 2 to 30 exist only in eccodes'
definitions (Apache-2.0). Both are recorded in `DATA_NOTICES`, and,
as this record's call, in a `NOTICE` file in the new crate as the GRIB crates
have.

A message that names a master table version newer than the build's latest
decodes with the latest, and says so as data (this record's call, from the
epic's "warn when a message names a newer one"): its listing carries the
version it named and the version used, and a host that sees them differ
shows a note. A host never reads the wording to decide.

### 3. A general features source, plus BUFR's own report view (owner decision 3, 2026-12-10)

`Session` gains a general "features" source that follows the CF Discrete
Sampling Geometry and netCDF-Java CDM feature types, not a BUFR-only
"reports" addressing:

- A non-exhaustive set of feature types: point, timeSeries, profile and
  trajectory, with timeSeriesProfile and trajectoryProfile free to follow.
  All four are named from the start, so the set can grow in patches. The
  first release implements **point**, the station map.
- BUFR maps onto them naturally: a SYNOP as a point (or a timeSeries per
  station), a TEMP as a profile, cyclone tracks and aircraft reports as
  trajectories.
- BUFR's own report view stays beside it as a second, BUFR-specific view:
  each element's descriptor, name, value and unit, keeping nested
  replication. Not every message flattens into a feature, and a user reading
  a report wants it as the message says it.
- New types are `#[non_exhaustive]` with private fields. The DTOs are plain
  data built in the umbrella (ADR-0006). CoverageJSON's domain types are a
  reference for the JSON shape.
- CF DSG NetCDF files join the same model later, as #2001 (unplanned).

### 4. The first view is the report table plus stations on the map (owner decision 4, 2026-12-10)

Every message opens to its reports: descriptor, name, value, unit and code
meaning. Picking an element draws the reports that have a position as colored
points over the existing map and overlays, with the full report on hover.
That is the point feature type. A skew-T for soundings and track lines for
trajectories stay in #2000, unplanned.

As built in #1998, a BUFR file opens on a page of its own rather than the
render panel, since there is no grid to warp. On the left, the file's
messages, each with its category, subset count and time, and a button per
subset; a message that can't be read is listed with its reason. Picking a
subset shows its report as a table of descriptor, name, value, unit and
meaning, with a replication and each repetition as nested rows. A coded
element whose table isn't bundled (the WMO Common Code tables, a center's own
table) shows its figure and "(no table bundled)". Above the table, an element
picker lists each element's name, unit, key and how many reports have it,
and the map draws the chosen element at every report with a position, on the
render panel's projections and overlays. Rust places and colors the points
(`fieldglass::render::points_map`), over a lat/lon backdrop around them, so
the projection, the overlays and the colors are the ones a field's map uses.
Hovering a station names its message and subset and its value, and clicking
it opens that report. The map is not drawn from the full report on hover, as
first written: the hover carries the value, and the click shows the report.
Under the map, a line counts the reports with no position and any message
not read. A screen reader gets the count and the minimum and maximum with
their stations, as a field's map summary reads.

### 5. A new crate, `fieldglass-bufr`, that links only `core`

The reader is our own, as for every other format, in a new crate that depends
on `fieldglass-core` and nothing else (ADR-0010 decision 6; the conventions'
"A format crate stays lightweight"). #1994's acceptance names the check:
`cargo tree -p fieldglass-bufr` shows only `core`. The tables are compiled-in
data, so they add bytes and no dependency. Table B, C and D are in a default
`wmo-tables` feature. The code and flag tables (537 files, 246,170 bytes as
eccodes' text for v44) go behind a `code-tables` feature, and #1993 measures
what each adds to the wasm bundle against the 5% gate.

The crate reads through `ByteSource` like the GRIB readers (ADR-0005) and
finds messages by the same scan-for-marker rule (#1974). It records what it
finds as it goes (ADR-0005 decision 4): each message's offset and section
ranges, and, once a message is walked, where each subset starts in an
uncompressed message. So reading one subset again costs that subset, not the
message. A compressed message's subsets share one layout, so #1996 walks it
once to check it (every replication count included) and keeps only how far
a subset's walk goes. A subset's read then walks the descriptors again and
steps over the other subsets' increments by arithmetic, without reading
them. It does take section 4 whole from the source each time, since the
subset's increments are spread across it; recording where each element's
increments start would not change that.

Its public types follow ADR-0018: `#[non_exhaustive]`, private fields with
accessors. Table D recursion depth, the expanded descriptor count,
replication counts and the subset count times the elements per subset are
bounded through `core::output_limits`, and the crate gets fuzz targets for
the scan, the expansion and both decode paths.

### 6. The session around BUFR, and the report view

The provisional shape, all built in the umbrella with `api_type!`:

- `SourceFormat::Bufr`, spelled `bufr` on the wire.
- `Addressing::Features`, which a BUFR session answers. A message-addressed
  call (`message`, `decode`) or a variable-addressed one on a BUFR session is
  `wrong_addressing`, and a report or feature call on a GRIB or NetCDF session
  is too. `Addressing`'s doc describes "the two shapes", and #1997 rewords it
  for a third.
- `Session::count()` answers 0 for a BUFR session, as it does for an array
  dataset (accepted by the owner, 2026-12-16, on #1991). Its doc says "How many
  messages the container holds. Message indices run `0..count()`", and the
  browser module's says "How many messages the file holds. Zero for a variable
  container". A BUFR file does hold messages, so #1997 rewords both. Answering
  0 keeps every index below `count()` a valid `message(i)`, which returns a
  grid-shaped `MessageInfo` a BUFR message can't fill. The BUFR message count
  is `report_messages().len()`.
- `Session::report_messages()`: one `ReportMessage` per BUFR message, read
  from sections 0 to 3 only. Index, offset and length, edition, center and
  sub-center, data category and subcategories, the master table version named
  and the version used (decision 2), the local table version, the typical date
  and time, the subset count, the observed and compressed flags, and a refusal
  when sections 0 to 3 already show the message can't be decoded (decision 8).
- `Session::report(message, subset)`: one subset as a tree of entries. An
  entry is an element (descriptor, name, unit, value, and the code or flag
  meaning when the `code-tables` feature is on and the element is coded) or a
  replication (its descriptor, its count, and one list of entries per
  repetition). A value is a number, a text or missing. Text is the value of a
  character element (CCITT IA5: a station name, a call sign), so it is data,
  not a label. ADR-0006's "strings only for labels" keeps numbers from
  crossing as strings, and a character element is text in the message itself.
  Descriptors cross as the FXXYYY number (12101 for 0 12 101, 301001 for 3 01
  001), which is how eccodes and the WMO tables key them; the name and unit
  are labels.

A report from a compressed message reads exactly as one from an uncompressed
message. Operators are applied, not shown: an element read under 2 02 or
2 07 carries its changed scale in its value. After 2 06 YYY, a descriptor
the tables don't define has its YYY bits skipped, and it is listed with its
descriptor, its width and no value, so the reader can see it was there. A
descriptor the tables do define is read at YYY bits with reference 0 and
scale 0, as eccodes reads it (`src/eccodes/accessor/ExpandedDescriptors.cc`,
around lines 313 to 317). The specification doesn't define that case, so
this is no divergence (this record's call, pending the owner).

### 7. The point feature, and how a host asks for one element across reports

A host picks an element by descriptor and occurrence: `ElementKey {
descriptor, rank }` (accepted by the owner, 2026-12-16, on #1998). `rank` counts
from 1, within one subset, the element descriptors of that number that carry a
value in section 4. It doesn't count an element descriptor that only defines a
new reference value under 2 03, a class 31 replication factor, an element
skipped through 2 06, or a 2 05 character field, which has no descriptor of
its own. Data repeated by 0 31 011 or 0 31 012 ranks each repetition. That
separates a SYNOP's several temperatures at different heights. A report that
doesn't reach that rank has no value for it.

eccodes' `#rank#key` is the oracle's name for the same value, and it differs
in two ways, so the oracle tests convert. It ranks by key name, and a few
descriptors share a name (0 05 001 and 0 05 002 are both `latitude`). And in
an uncompressed message with several subsets its rank runs across the whole
message rather than restarting per subset
(`src/eccodes/accessor/BufrDataArray.cc`, around lines 2295 and 2324).

- `Session::report_elements()` lists the keys the file's reports carry, with
  name, unit and how many reports have a value, for the element picker.
- `Session::feature_types()` answers which feature types this session can
  present. A BUFR file whose reports carry positions answers `[point]` in
  0.7.0.
- `Session::points(request)` returns `PointFeatures` for one `ElementKey` over
  every message in the file, or one message when the request names it. It is
  columnar, as ADR-0006 decision 2 asks of bulk data: latitude, longitude and
  value columns, a `u8` mask for a missing value, the message index and subset
  index of each point (what a host's hover asks `report` for), the number of
  reports left out for having no position, and each skipped message's index
  and refusal. The values are `Values`, `f64` unless the element provably fits
  `f32` (this record's call, pending the owner). A BUFR element in general
  doesn't: 0 05 001 is 25 bits at scale 5.

A report has a position when it carries a latitude (0 05 001 or 0 05 002)
and a longitude (0 06 001 or 0 06 002). A report without one is left out of
the points and counted. Color stays decided in Rust: the point values go
through the same `ColorRange` and `Palette` path as a field's (ADR-0006
decision 3). Where each point lands on the projected map is Rust's too
(`points_map`, #1998), over the same projection the overlays use; drawing the
dots and the hover are the host's.

### 8. A message that can't be decoded stays in the list, with its reason

Nothing is dropped silently. A message the reader can't decode still lists
from sections 0 to 3, and every other message in the file decodes normally.
A refusal names its cause and, where there is one, the descriptor. Most
causes show in the expanded descriptor list, so the listing carries them.
The rest only show while section 4 is read, so they arrive as the error of
`report` or `points` instead.

Valid and out of scope, refused as `unsupported`:

- an operator out of scope, named: 2 04 and 2 22 to 2 37 (decision 1), and 2
  21 and 2 41 to 2 43 (settled by the owner on 2026-12-16, on #1991: 0.7.0
  keeps refusing them; decoding them is deferred to #2204 and #2205);
- a descriptor the build's tables don't define, with no 2 06 before it. This
  replaces "a descriptor the message's table version doesn't define", which
  decision 2's generated data can't answer: it records how a defined entry
  changed, not which version first defined it (this record's call, pending the
  owner). Since #2054 the tables are the master tables, the bundled local
  table that section 1's center, sub-center and local table version name
  (keyed as eccodes keys it), and the file's own tables. A local descriptor
  (class 48 to 63, or entry 192 to 255) that none of them defines is
  refused with a reason naming the center, sub-center and local table
  version the reader has no table for;
- a DX tables message, data category 11, that can't be read: an entry
  that isn't a descriptor, a field that isn't a number, a width of 0, a
  scale that doesn't fit in one octet, an entry defined twice differently
  within a run, or subsets that visit more than
  `MAX_TABLES_MESSAGE_DESCRIPTORS`. Every message that reads with its run
  is refused too, naming it, since the run's tables are incomplete. Until
  #2054 every tables message was refused, listed and not applied;
- a message the scan reaches after opening the file has visited
  `MAX_SCAN_DESCRIPTORS` descriptors, expanding descriptor lists and
  reading tables messages, unsupported (#2054);
- an edition other than 3 or 4, which lists as an unsupported edition (this
  record's call, pending the owner). An edition 2 message states its total
  length in octets 5 to 7 and is stepped over by it. An edition 0 or 1 message
  doesn't (octets 5 to 7 are section 1's length, eccodes
  `boot_edition_1.def`), so the reader resyncs by scanning for the next
  `BUFR`;
- a size past an `output_limits` bound: a replication count, the total of
  expanded descriptors, the Table D depth, or subsets times elements. That is
  `unsupported` rather than corrupt, as for an HDF5 listing past its cap
  (ADR-0016);
- a numeric element whose width, after 2 01 and 2 07, is more than 64 bits,
  and a 2 03 new reference value that doesn't fit in 64 bits. Both are valid
  per Table C, which allows reference widths up to 255 bits, and both are
  beyond what the reader holds. A reference that fits is read, negative ones
  as sign and magnitude.

Malformed, refused as `decode` (this record's call, pending the owner):

- section lengths that disagree, or no `7777`;
- zero subsets. This is not checked against the specification, and NCEP's
  dummy messages may carry zero, so #1994 confirms it before refusing;
- a compressed message whose subsets disagree on a delayed replication count
  (#1996);
- 2 07 nested with 2 01, 2 02 or 2 03, which Table C note 4 forbids;
- a numeric element whose width, after 2 01 and 2 07, is 0 or less.

A compressed increment width is not bounded by the element's width. eccodes
writes the width plus one for a field that spans its whole range and forces
width 2 for a 1-bit flag that varies (`src/eccodes/accessor/BufrDataArray.cc`,
around lines 756 to 766), so valid SYNOPs carry such widths. The 6-bit field
caps it at 63, and only a decoded value that overflows is refused.

2 08 allows up to 255 characters, and the reader reads them. Table C note 10
says data description operators "shall not be applied to Table B, Class 31
entries", so a replication factor read while 2 01, 2 02, 2 03 or 2 07 is in
force is read with its Table B width and reference, as the note says, not
refused. That is a known divergence from eccodes (decision 9).

`report` and `points` on a refused message fail with the code above. A
whole-file `points` skips refused messages and returns each one's index and
refusal beside the points, so the host can say "3 messages not drawn" and
why. The shape of the refusal's structured context follows #1072, as
ADR-0019 (#419) does for its refusal.

### 9. Oracles

eccodes 2.34.1 `bufr_dump -jf`, committed as `.eccodes.ref.json` snapshots,
is the oracle for header keys, the expanded descriptors and values.
pybufrkit (MIT) is a second opinion where the two disagree, and where both
disagree with the Manual on Codes the Manual wins, with the evidence
recorded as for every other format.

One divergence is known before any code: eccodes applies the 2 01, 2 02 and
2 07 changes to class 31 numeric factors
(`src/eccodes/accessor/ExpandedDescriptors.cc`, around lines 310 to 323),
and this reader follows Table C note 10 and doesn't. eccodes can't be the
value oracle for that case, so #1995 needs a hand-built fixture for it, with
the note and the case recorded as for every divergence.

The decoder (#1995) found the cases that stand, with a fixture each in
`crates/fieldglass-bufr/tests/fixtures/divergences.bufr` and the evidence
in that directory's `NOTICE.md`. The one above holds for the pinned 2.34.1
only: eccodes 2.48.0 reads a factor under 2 01 at its Table B width, as
note 10 says. Two more hold for both. Under 0 31 011 and 0 31 012 eccodes
reads the data once per repetition. Table B note 127 says the value of "the
single element defined by the following descriptor" is repeated, so for one
element this reader reads it once and repeats it, as the note says. For
several descriptors the note says nothing, and reading them once is this
reader's generalization of it. And after 2 06 YYY and a code table element it describes,
eccodes reads the next element at YYY bits too, where Table C says 2 06
describes "the immediately following descriptor" only.

Compressed messages (#1996) add two, in
`crates/fieldglass-bufr/tests/fixtures/compressed.bufr`, and one repair. A
2 03 new reference value is "represented by YYY bits in the Data section"
(Table C), and in a compressed message the data section holds each
element's values as a set whose "first value … shall represent a minimum
value", followed by an increment width (Regulation 94.6.3, note 2 (i) and
(iv)). The Manual makes no exception for 2 03, so in a compressed message a
new reference value has R0 at YYY bits and an increment width, as BUFRLIB
(NCEPLIBS-bufr `rdcmps`) and pybufrkit read it. eccodes reads and writes the
YYY bits once, with no increment width (ECC-2136 added the writing in 2.45);
that is the divergence. And a reference value of all ones with increments
after it is missing in every subset (Regulation 94.1.7), where eccodes adds
the increments.

The repair: note 2 (ix) requires the number of replications to be
identical in every subset, coded with an increment width of 0. A delayed
replication factor with a non-zero increment width whose increments are all
the same breaks that "shall", but its subsets still agree on one count, so
the reader reads that count rather than refuse the message (repair bad
input and say so). There is no warnings channel to say so yet. eccodes
refuses any factor with a non-zero increment width; increments that differ
are refused here too.

Local tables (#2054) add one divergence and two calls, in
`crates/fieldglass-bufr/tests/fixtures/ncep_dx.bufr` and the evidence in
that directory's `NOTICE.md`. eccodes applies no tables message, so the
oracle for NCEP's data messages is eccodes 2.48.0 given the file's own
tables as a local table, which is what BUFRLIB applies. The divergence:
NCEP's tables define 3 60 001 to 3 60 004 as a delayed replication and its
factor alone, so the replication repeats the descriptor after the sequence
where it is used. BUFRLIB reads that; eccodes expands each sequence on its
own and refuses it. Nothing found in the Guide to FM 94 BUFR or Table C
forbids it, so this reader follows BUFRLIB (orchestrator decision,
following BUFRLIB): only 3 60 001 to 3 60 004 (BUFRLIB `numtab`), a delayed
replication whose factor ends the sequence, repeat what follows them, one
level up. A fixed replication at the end of a sequence, one in any other
sequence, or one that would have to reach two levels up is refused, as is
a replication a sequence holds part of its descriptors for, as in version
6's 3 13 043. The calls, each an orchestrator decision following BUFRLIB:
a message is a DX tables message only when it is data category 11 and its
section 1 month, day and hour are 0 (`idxmsg`), and any other category 11
message is data; a run applies to every later message, whatever its
center (`rdbfdx`, `readerme`); a Table D entry with no members (NCEP lists
3 03 051 and 3 03 054 so) is stored as BUFRLIB stores it, a sequence that
expands to nothing; and a tables message in a run that can't be read
leaves the run incomplete, so the messages that read with it are refused,
naming it. A local entry
that reads a value exactly as the master's does gives way to the master's,
so the element keeps the WMO's name and code table; otherwise the local
entry wins, as in eccodes.

Fixtures are real DWD SYNOP and TEMP
files (license to confirm), an ECMWF tropical-cyclone track (CC BY 4.0, only
available while a storm is active), and hand-built cases encoded with
eccodes for each operator.

## What was rejected

- **Bending `Field`.** A report isn't a grid, and a field of one cell per
  station would lose the report's structure, its text values and its
  replication. `Field` and `GridGeometry` stay untouched.
- **A BUFR-only "reports" addressing.** The epic's first proposal. The owner
  took the general features source (decision 3), so CF DSG NetCDF (#2001)
  joins the same station map instead of a second one.
- **Features only, no report view.** A report without a position, a status
  report, or one made mostly of text has no feature to become. And a TEMP
  read only as a profile loses which replicated block (standard levels,
  significant levels, wind shear) each level came from.
- **Reusing `MessageListing` for BUFR messages.** It carries a grid, a
  placement and grid support for every message, and fields such as the
  level, packing and parameter that a BUFR message doesn't have. Filling them
  with nulls would make a host read every BUFR message as an unplaceable
  grid.
- **The latest tables only, with a warning** (the epic's first proposal).
  The measurement in decision 2 shows 30 entries that decode differently for
  a v2 to v12 archive and 64 for v13 to v18. A warning would tell the user
  the values may be wrong rather than reading them right.
- **Shipping every table version whole.** One copy per version, more than
  40 of them, of tables that differ in about 95 entries.
- **An existing Rust crate, or eccodes through FFI.** None of the crates is
  complete, and FFI would make a format crate link a C library, against
  ADR-0010 decision 6 and the wasm host.
- **Element by name.** Two Table B elements can share a name, and a name
  doesn't say which occurrence. The descriptor and rank do.

## Consequences

- **A fifth container reader.** `fieldglass-bufr` is a new published crate:
  `release.yml` publish order, the owner-run crates.io bootstrap on the
  release chain, `cargo deny`, codecov and the wasm bundle size (#1997).
- **API.** `SourceFormat` and `Addressing` each gain a variant. Both are
  `#[non_exhaustive]` and go through `api_type!`, so a Rust `match` keeps
  compiling, and npm allows a new enum value on a returned type (#1871). The
  new DTOs are new output types. `api.schema.json`, both generated
  declarations and the conformance suite are regenerated together, as the
  merge rule in the conventions requires. `Format::Bufr` in core is #1974's,
  and that one is breaking.
- **Conformance.** The suite gains a BUFR subject with a listing, one
  report's entries and one element's points, run in napi and wasm (#1997).
- **The umbrella holds the feature model.** It is the first model in the
  umbrella that core doesn't have. That is right while only the umbrella maps
  formats onto it; see "When to revisit".
- **No memo for values.** The report and points calls decode again each
  time, and only the offsets the reader records are kept (decision 5), as
  ADR-0011 leaves value retention to the host.
- **Code meanings may be missing in a build.** Without `code-tables`, an
  entry's meaning is `null` and the code figure is still there.

## Not settled here

These came up while writing this record, and none of the four decisions
answers them. They are left for the owner or the implementing issue:

- Every rule still tagged "this record's call" above. The owner settled the
  most consequential ones on 2026-12-16: the element key and its rank
  (decision 7), `count()` answering 0 (decision 6), and decision 8's
  refusal of 2 21 and 2 41 to 2 43 beside the 2 04 and 2 22 to 2 37 the
  owner first named, which 0.7.0 keeps (#2204 and #2205 hold the
  deferred decoding).
- What a master table version the build has no tables for does: those
  below 2, and 3, 4 and 5, which eccodes has no copy of either. Refuse, or
  decode with the nearest and say so. And whether master table number 10
  (oceanography) is refused or read. Settled by the owner on 2026-12-16 (on
  #1991), as shipped: versions 0, 1, 3, 4 and 5 are read with the nearest
  newer tables, with a note saying so, and master table 10 is refused.
- Edition 3 stores only the year of the century, and eccodes assumes the
  21st (`typicalCentury=21` in `section.1.3.def`), so a v2 to v12 archive
  from the 1990s reads as the 2090s. Settled by the owner on 2026-12-16 (on
  #1991): no century is guessed. The year stays `yearOfCentury` and is shown
  as `'26`, as shipped.
- Where a report with several positions sits on the map. A cyclone track
  carries one per forecast step. This record takes the first latitude and
  longitude in the subset until the trajectory view of #2000. #1998 built
  the map that way.
- Whether the point feature carries a time column in 0.7.0. CF's point type
  requires one, and the station map doesn't need it. #1998 ships without
  one.
- The wire spelling of the feature types: CF's `timeSeries`, or the
  `snake_case` every Fieldglass enum value uses (`time_series`). Settled by
  the owner on 2026-12-16 (on #1991): `snake_case` on the wire, with the CF
  name in the documentation, as the code already has it.
- Decision 3's "private fields" for the umbrella DTOs. Every DTO in
  `crates/fieldglass/src/api.rs` is built by `api_type!` with public fields
  and `#[non_exhaustive]`, which a caller can read and can't construct. This
  record reads "private fields" as the rule for `fieldglass-bufr`'s own types
  and keeps the DTO convention.
- Feature gating. Whether `bufr` joins the umbrella's default features,
  which can't be taken back once published (`crates/fieldglass/Cargo.toml`,
  the note on `default`). Whether BUFR, and separately `code-tables`, ship in
  the npm package's default entry or only in `@fieldglass/wasm/full`, beside
  Zarr and the fetch planner (#1158); #1993's measurement says how much is
  at stake. And, if the BUFR DTOs are gated, how
  `tools/gen_api_declarations.py` splits the declarations. The first two are
  settled by the owner, as shipped: `bufr` stays out of the umbrella's
  default features in 0.7.0 (2026-12-16, on #1991), and BUFR ships in the
  npm package's `@fieldglass/wasm/full` entry only (2026-12-15).
- How a code-table element colors the map: as a category, or on the numeric
  ramp. A text element can't be colored and isn't offered. #1998 draws a
  code or flag figure on the numeric ramp, pending the owner.
- Whether units from Table B are typeset like GRIB's (ADR-0007) or shown as
  the table spells them. #1998 shows them as the table spells them, pending
  the owner.

## When to revisit

When a second format maps onto the features model (#2001) and a format crate
would like the model without the umbrella; then the feature types move to
core, as the array model did (ADR-0010 decision 1). When #1999 or #2000 is
scheduled, decision 1 is where the scope widens. And if a new WMO release
trips the generator's redefinition check, decision 2 says to review the
change, not to relax the check.

## References

- WMO-No. 306, Manual on Codes, Volume I.2, FM 94 BUFR. Table B, notes 5 and
  6 (local use), as published in BUFR/CREX Table B v33.0.0:
  <https://www.nco.ncep.noaa.gov/pmb/docs/grib2/grib2_doc/WMO306_vI2_BUFRCREX_TableB_en_v33.0.0.pdf>
- WMO-No. 306, Manual on Codes, Volume I.2, 2025 edition, Part B, FM 94
  BUFR: Regulations 94.1.5 to 94.1.7 (missing values), 94.6.3 note 2
  (compression) and Table C (2 03).
- `wmo-im/BUFR4` v47 (MIT), the CSV working copy of the tables:
  `BUFR_TableC_en.csv` and `notes/BUFR_TableC_notes.csv` (operator
  definitions, note 12), `BUFR_TableA_en.csv` (data categories):
  <https://github.com/wmo-im/BUFR4/tree/v47>
- WMO, "Guide to WMO Table Driven Code Forms", binary part 1B (missing
  values, compression):
  <https://old.wmo.int/extranet/pages/prog/www/WDM/Guides/Guide-binary-1B.html>
- eccodes 2.45.0 source tree, `definitions/bufr/` (section layouts above,
  `tables/0/wmo/2` to `44`, `tables/operators.table`).
- CF Conventions 1.7, chapter 9, Discrete Sampling Geometries:
  <https://cfconventions.org/Data/cf-conventions/cf-conventions-1.7/build/ch09.html>
- netCDF-Java, Scientific Feature Types:
  <https://docs.unidata.ucar.edu/netcdf-java/5.0/userguide/feature_types.html>
- OGC CoverageJSON, domain types: <https://docs.ogc.org/cs/21-069r2/21-069r2.html>
- #1992 (this record and decisions 1 to 4), epic #1991, #1993, #1994, #1995,
  #1996, #1997, #1998, #1999, #2000, #2001, #1974, #1871 (npm enum growth),
  #1072 (structured errors).
- ADR-0005, ADR-0006, ADR-0007, ADR-0010, ADR-0011, ADR-0016, ADR-0018,
  and ADR-0019 (#419, the ICON grid record).
