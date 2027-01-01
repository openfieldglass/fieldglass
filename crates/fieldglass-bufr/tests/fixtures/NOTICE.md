# fieldglass-bufr test fixtures

## `wmo_bufr.ref.json`

The oracle `tests/wmo_tables.rs` and `tests/code_flag_tables.rs` check the
generated tables against. Written
by `tools/gen_wmo_bufr_tables.py` from the same pinned downloads as the
tables, so regenerating writes both:

- `wmo-im/BUFR4` (MIT), the releases v31 to v47, each pinned by commit and by
  the SHA-256 of its GitHub archive (the pins are in the generator and in the
  oracle's `bufr4` member);
- eccodes 2.48.0 (Apache-2.0), commit
  `19e71ddcc8f45862a3909b4dae690c3cc95bbc16`, for the copies of master table
  versions 2, 6 and 13 to 30 in `definitions/bufr/tables/0/wmo`.

It holds the latest tables as parsed from the BUFR4 CSVs (Table B with name,
unit, kind, scale, reference and width; Table D; Table C; the code and flag
tables), and, for every older version, each Table B and Table D entry whose
definition differs from the latest (decode or the unit's meaning) or which
the latest lacks, read from that version's own tables, with the name and
unit the lookup reports for it. It is built version by version, not from the version
ranges the Rust tables hold, so the test checks the range lookup.

The data is the WMO's and ECMWF's, under the terms in the crate's `NOTICE`.

## The reader's fixtures (#1994)

Written by `tools/build_bufr_fixtures.py`, which pins each download by its
SHA-256, and read by `tests/reader.rs`. Each `.bufr` has a
`.eccodes.ref.json` beside it, read with the eccodes 2.34.1 command line
tools (`bufr_dump -js` for the header keys, `bufr_dump -d` for the expanded
descriptors, `bufr_ls` for the offsets and lengths).

DWD's and ECMWF's open data servers keep a file for a few days only, so the
URLs in the builder stop working soon after the pins were taken (2026-12-12).
The committed files are the record, and the pins say which bytes they are.

- `dwd_synop.bufr`: a whole DWD SYNOP bulletin file,
  `Z__C_EDZW_20261211001700_bda01,synop_bufr_GER_999999_999999__MW_052.bin`
  from <https://opendata.dwd.de/weather/weather_reports/synoptic/germany/>.
  Seven edition 4 messages from German stations (center 78, master table
  version 31, local table version 8), with the WMO abbreviated headings of
  the bulletins between them. They use DWD's local descriptors 0 20 237 to
  239 with no 2 06 before them. Until #2054 the reader listed them with a
  refusal; it now reads them with DWD's local table (see "Local tables"
  below).
- `dwd_temp.bufr`: one radiosonde message (station 10618, sequence
  3 09 056) cut at byte 357732 from DWD's TEMP bulletin file
  `Z__C_EDZW_20261211005805_bda01,temp_bufr_999999_999999__MW_333.bin`, from
  <https://opendata.dwd.de/weather/weather_reports/radiosonde/bufr/>. Only
  the message DWD itself made (center 78) is kept: the file's other
  messages come from other WMO members.
- `ecmwf_tc_tracks.bufr`: ECMWF's tropical cyclone tracks from the
  deterministic forecast of 2026-12-12 00 UTC,
  `20261212000000-360h-oper-tf.bufr` from
  <https://data.ecmwf.int/forecasts/20261212/00z/ifs/0p25/oper/>, whole:
  eleven uncompressed messages of one subset, master table version 35.
- `ecmwf_tc_ensemble.bufr`: one compressed message of three subsets, cut at
  byte 348711 from the ensemble's track file of the same run,
  `20261212000000-360h-enfo-tf.bufr`.
- `edition3_structure.bufr`: hand-built by the builder. An edition 3 message
  with a section 2, naming master table version 12 (read as 13), whose
  descriptors cover a Table D sequence, a fixed replication, a delayed
  replication nesting a fixed one, a delayed repetition, a delayed
  replication of 70 descriptors once written out, and the operators 2 01,
  2 02, 2 03, 2 05, 2 06 (before a local descriptor), 2 07 and 2 08. Its
  section 4 is zero bytes, so it is no decode fixture.

DWD's open data is under CC BY 4.0, source: Deutscher Wetterdienst
(<https://www.dwd.de/EN/service/legal_notice/legal_notice_node.html>).
ECMWF's open data is under CC BY 4.0, source: ECMWF
(<https://www.ecmwf.int/en/forecasts/datasets/open-data>).

### Where eccodes is not the reference

`bufr_dump -d` writes a delayed replication's descriptor with its `XX`
rewritten to count the descriptors that follow the factor once fixed
replications inside it are written out. At 2.34.1 it does so whatever the
count, so the last replication of `edition3_structure.bufr`, `1 02 000`
over a factor and 70 descriptors, is written `170000`, which is no
descriptor: `XX` has six bits. Later eccodes keeps the descriptor's own code
from 64 on (ECC-1958). The reader keeps every replication as the message
wrote it, with its members, and the test writes the expansion out the way
2.34.1 does to compare.

### Bundled Table D entries that can't be expanded

Two entries in eccodes' copies of the older master table versions, which
the crate bundles for versions 2 to 30, can't be expanded as written:

- `3 13 043` in versions 3 to 6 has a `1 12 000` with only 11 descriptors
  after it, one `0 06 012` short of the WMO entry.
- `3 08 015` and `3 08 016` in versions 7 to 13 name `0 01 205`, an element
  in the range Table B reserves for local use, which no version defines.

A message that names one of them is refused as unsupported, with a reason
that names the Table D entry and the version, not as malformed: the fault
is in the table, not in the message. `hostile.rs`
`a_fault_in_a_bundled_table_entry_is_not_the_messages` holds both. Since
#2054, a message from a center whose bundled local table defines
`0 01 205`, as ECMWF's local table version 0 does, reads the second; the
test names center 7, which has none bundled.

## The decoder's fixtures (#1995)

Written by `tools/build_bufr_decode_fixtures.py` and read by
`tests/decode.rs`. Each `.bufr` has a `.values.json` beside it: every
subset of every message as eccodes flattens it with `bufr_dump -jf`, one
`[code, value]` pair per entry, a delayed replication factor included and
a reference value 2 03 defines left out. `"text"` is the code `-jf` gives
the characters of 2 05, and `{"skipped": n}` marks the bits 2 06 lets a
reader skip.

`bufr_dump -jf` prints a number with `%g`, six significant digits, which
can't tell two stored values apart. So the values are read with the eccodes
2.48.0 Python API (the `eccodes` wheel from PyPI), at full precision, and
the builder checks that each `bufr_dump -jf` agrees with them as far as it
prints. A message's `values_from` says where its values come from, and an
`eccodes_<version>_jf` member records what that version printed where it
doesn't agree.

- `dwd_temp.bufr.values.json` and `ecmwf_tc_tracks.bufr.values.json`: the
  values of the #1994 fixtures, from eccodes 2.48.0, which the pinned 2.34.1
  agrees with on every value.
- `operators.bufr`: seven messages of one subset each, edition 4, master
  table version 38. eccodes 2.48.0 encoded five of them: 2 01 and 2 02
  cancelled one at a time with a missing value at the changed width
  (ECC-2189), 2 03 defining and cancelling reference values, 2 07, 2 08,
  and missing values of each kind. The builder wrote two bit by bit, since
  eccodes can't encode them: 2 05, and 2 06 before a local element that no
  table defines and before one that Table B does.
- `replications.bufr`: seven messages encoded by eccodes 2.48.0. Fixed
  replication nested in fixed replication (ECC-971), each of 0 31 000, 001
  and 002, a descriptor after a delayed replication inside Table D entry
  3 06 017 (ECC-2195), a delayed factor of 0 followed by more descriptors
  (ECC-2300), delayed replications nested two and three deep with an empty
  inner one (ECC-2153), and three subsets with their own factors.
- `divergences.bufr`: three messages written bit by bit, whose values are
  the specification's; see below.
- `flags.bufr` (#2754): one message of one subset, edition 4, master table
  version 38, encoded by eccodes 2.48.0, which the pinned 2.34.1 agrees with
  on every value. It holds flag table values with flags both set and clear,
  of tables whose entries give both states or a key to several bits, and
  set bits no entry names: eight 0 40 023 (bit 1 alone, bits 2 and 4, none,
  bits 1 to 4, bits 2 to 5, bit 2 alone, bit 5 alone, and all ones,
  missing), four 0 40 011 (bit 1 alone, bit 2 alone, none, bit 8 alone),
  two 0 33 052 (bit 21 alone, and none) and two 0 25 096 (bits 1 and 3,
  and none). `--only flags.bufr` rebuilds it alone. eccodes won't set
  0 31 031 by key, so that one is tested in `compressed.bufr`.

eccodes 2.48.0 is the value oracle for the hand-built cases it encodes,
not the pinned 2.34.1, because the ECC numbers above are fixes made after
2.34.1 (in 2.45 to 2.48). 2.34.1 agrees with 2.48.0 on all of them but one:
in the three-deep nested replication it stops reading after the empty
inner replication, and loses the rest of the subset (ECC-2153).

eccodes keeps a text's trailing spaces in the data and drops them when it
prints, so the tests compare text without trailing spaces. It writes a
missing text as zero octets rather than all ones, and reads one back as
missing; the reader reads a text whose every bit is clear as missing too
(`Value::Missing`).

### Where eccodes is not the reference for values

The three messages of `divergences.bufr`, each against the WMO Manual on
Codes (WMO-No. 306, Vol. I.2, from `wmo-im/BUFR4` v47):

- Table C note 10, "Data description operators shall not be applied to
  Table B, Class 31 entries": a 0 31 001 factor read while 2 01 130 is in
  force is 8 bits. eccodes 2.34.1 widens it and runs out of data; 2.48.0
  reads it as the note says. ADR-0020 decision 9 expected eccodes to differ here, as
  2.34.1 does.
- Table B note 127, on 0 31 011: "the value of the single element defined
  by the following descriptor is repeated N times". For a single element,
  as under the message's 0 31 011, reading it once and repeating it is the
  note's value. The note doesn't cover a delayed repetition of several
  descriptors, as under the message's 0 31 012 (0 07 004 and 0 12 103):
  reading those once and repeating them is this reader's generalization of
  it, not a value the specification gives. eccodes 2.34.1 and 2.48.0 read
  both as a replication, once per repetition, and run out of data.
- Table C, 2 06 YYY: "YYY bits of data are described by the immediately
  following descriptor", one descriptor. After 2 06 006, the code table
  element 0 02 001 is 6 bits, and the 0 12 101 after it is read as Table B
  gives it. eccodes 2.34.1 and 2.48.0 read 0 02 001 at 6 bits too, then
  read 0 12 101 at 6 bits with scale 0 as well, as if the 2 06 still held.

## Compressed messages (#1996)

Written by `tools/build_bufr_decode_fixtures.py` and read by
`tests/decode.rs`, with a `.values.json` beside each as for #1995. A
compressed message's values are read with the eccodes 2.48.0 Python API,
one array per element across the subsets, and `bufr_dump -jf`, which
prints an element that varies as a list and one that doesn't as a single
value, is spread over the subsets to compare.

The rules are the WMO Manual on Codes (WMO-No. 306), Volume I.2, 2025
edition, Part B, FM 94 BUFR:

- Regulation 94.6.3, note 2: for each element, the local reference value R0
  at the element's width (i, ii), a 6-bit increment width NBINC (iv), then
  one increment of NBINC bits per subset, NBINC octets for character data
  (iv). NBINC 0 means no increments and the same value in every subset
  (vii). An increment of all ones is missing in its subset (vi, and
  Regulation 94.1.6). R0 of a character element that varies is all zeros
  (i).
- Regulation 94.1.7: "When a local reference value for a set of element
  values for compressed data is represented as all bits set to 1, this
  shall imply that all values in the set are missing", whatever NBINC and
  increments follow it.
- Regulation 94.1.5: all ones is missing for every Table B element "with
  the exception of data description operator qualifiers in Class 31". The
  reader applies that as ADR-0020 does, to a 1-bit element, compressed or
  not: a 1-bit increment of 1 on 0 31 031 is the value 1, as eccodes reads
  it. pybufrkit reads it as missing.

The fixtures:

- `ecmwf_tc_ensemble.bufr.values.json`: the values of #1994's compressed
  ensemble track, one subset per ensemble member (members 5, 26 and 44).
  2.34.1 agrees with 2.48.0 on every value.
- `synop_compressed.bufr`: one compressed SYNOP of 13 stations (3 07 080,
  edition 4, master table version 13) from Moscow (center 4), cut at byte
  2961 from the GTS bulletin file
  `Z__C_EDZW_20261213124100_bda01,synop_bufr_999999_999999__MW_598.bin` on
  <https://opendata.dwd.de/weather/weather_reports/synoptic/international/>,
  retrieved on 2026-12-13 and pinned by its SHA-256 in the builder (fetched
  again on 2026-12-14 with the same hash). DWD relays it under CC BY 4.0
  (source: Deutscher Wetterdienst); the observations are Armenian stations'
  SYNOPs, WMO core data exchanged without restriction under the WMO Unified
  Data Policy (Resolution 1 (Cg-Ext(2021))). Once the relay drops the
  file, the builder reads a kept copy with `--from DIR`. 2.34.1 agrees with
  2.48.0 on every value.
- `compressed.bufr`: nine messages. eccodes 2.48.0 encoded three: numbers,
  codes and text that vary, a value missing in one subset, an element
  missing in all and one the same in all; 2 01, 2 02, 2 07 and 2 08 in
  force; and delayed replications whose counts the subsets share. The
  builder wrote six bit by bit: 2 05 and a 1-bit element, 2 06 before a
  local element, 2 03, a delayed factor whose increments are all the same,
  subsets that disagree on a delayed count, which the reader refuses, and
  R0 all ones with increments after it.

eccodes writes a compressed text that varies with R0 set to the first
subset's text, not all zeros as note 2 (i) says, and pads a text shorter
than the field with NUL octets rather than spaces. It stops reading a text
at the first NUL, so the tests compare text without trailing NULs or
spaces. The reader reads R0 as text only when NBINC is 0, as eccodes and
BUFRLIB do, so the R0 eccodes writes reads correctly, and keeps a text as
the message holds it.

### Where eccodes is not the reference for compressed values

Messages of `compressed.bufr` are counted from 1.

- R0 all ones with NBINC above 0 (message 9): Regulation 94.1.7 makes every
  value in the set missing, so the reader reads 0 12 101 and 0 01 015 as
  missing in both subsets and steps over their increments. eccodes 2.34.1
  and 2.48.0 add the increments to R0 and read 655.35 and 655.36, and the
  texts "ABC" and "ABD". An encoder following note 2 doesn't write this (R0
  of numbers is the least value present, and of varying text all zeros), so
  it matters only for files written otherwise.
- 2 03 YYY in a compressed message (ECC-2136, message 6): Table C says
  "Each new reference value is represented by YYY bits in the Data
  section", and in a compressed message every value in the data section is
  coded as note 2 lays out: values "for each data element are grouped into
  sets … the first value in each set shall represent a minimum value" (note
  2 (i)), followed by NBINC (iv). The Manual makes no exception for 2 03, so
  each new reference value is R0 at YYY bits, sign in the first, then NBINC
  and the increments. BUFRLIB reads it so (`rdcmps` reads every numeric node
  of the subset, the 2 03 ones included, as R0, NBINC and an increment, and
  `ups` applies the sign), and pybufrkit does too (it asks NBINC to be 0).
  eccodes reads the YYY bits once, with no NBINC, and since 2.45 (ECC-2136)
  writes them that way, so this message runs it out of data: "Number of
  bits left=68 but element size=99". A compressed message eccodes wrote
  with 2 03 would not read here, nor in BUFRLIB.

### Bad input the reader repairs

- A delayed replication factor with NBINC above 0 whose increments are all
  the same (message 7: R0 1, NBINC 2, increments 1 and 1). Note 2 (ix)
  says the number of replications "shall be identical for each data
  subset", and "sub-note vii shall apply when coding the number of
  replications", so NBINC must be 0 and this message breaks a "shall". Every
  subset's count is 2, so the reader reads it as that count rather than
  refuse it. There is no warnings channel to say so yet. eccodes 2.34.1 and
  2.48.0 refuse any factor with a non-zero NBINC ("Function not yet
  implemented"); pybufrkit reads it as 2. Increments that differ are
  refused (message 8).

## Local tables (#2054)

### `eccodes_local_tables.ref.json`

The source text of the local tables the crate bundles, and the oracle
`tests/local_tables.rs` checks them against. Written by
`tools/gen_bufr_local_tables.py` from the same pinned eccodes archive as the
tables (`src/tables/tables_local.rs`): eccodes 2.48.0 (Apache-2.0), commit
`19e71ddcc8f45862a3909b4dae690c3cc95bbc16`, archive SHA-256
`1f003ceccbad6f3e921f66a09587b0aee9191d3b0c2f4d951fc443d60e7a6f1f`. It holds
the `element.table` and `sequence.def` of every directory under
`definitions/bufr/tables/0/local` that a key of DWD (center 78) or ECMWF
(center 98) resolves to, symbolic links followed, as text, and the keys:
local table version (with master table version 19 apart, as eccodes keys
it), center and sub-center. Only those files are vendored. The test reads
them with its own parser and checks every key's lookup over the whole
descriptor space, and that no other key finds a table. Regenerating writes
both files; `--check` says whether they are up to date, and a second run
writes them byte for byte the same.

### The fixtures

Written by `tools/build_bufr_local_fixtures.py` and read by
`tests/local.rs`, with `.values.json` oracles of the shape the decoder's
fixtures have (see above).

- `dwd_synop.bufr.values.json`: the values of #1994's DWD SYNOP, whose
  seven messages use DWD's local elements 0 20 237 to 239 under local
  table version 8. From the eccodes 2.48.0 Python API; the pinned 2.34.1
  `bufr_dump -jf` agrees with them on every message.
- `dwd_local.bufr`: one message eccodes 2.48.0 encoded for center 78
  (DWD), local table version 8, by `tools/build_bufr_local_fixtures.py`:
  0 20 237 to 0 20 239 present, which the real SYNOP's are not, and
  0 07 231, 0 11 192 and 0 01 243, which carry a reference value or a
  scale. Its values are eccodes 2.48.0's decode of it.
- `ecmwf_local.bufr`: three messages eccodes 2.48.0 encoded for center 98,
  sub-center 0: local elements (0 01 192, 0 01 208) and local sequence
  3 01 193 under local table version 1; version 101's own 0 07 065, which
  is in the WMO's range and which version 101 defines as a 16-bit height in
  metres where the WMO's is a 17-bit pressure; and local table version 0,
  which eccodes 2.48.0 has a table for. The values are eccodes 2.48.0's.
- `ncep_dx.bufr`: part of NOAA NCEP's GDAS upper-air dump
  `gdas.t06z.adpupa.tm00.bufr_d` of 2026-12-13, fetched 2026-12-14 from
  <https://nomads.ncep.noaa.gov/pub/data/nccf/com/obsproc/prod/gdas.20261213/>,
  whole file SHA-256
  `86b0c9112280f2a7fc3b06c5196f66000f088b232b2504cceba8f4cc4a941f6f` (pinned
  in the builder). NOMADS keeps two days, so the URL stops working soon
  after; the committed bytes are the record. Kept byte for byte: bytes 0 to
  37168 (messages 0 to 9) and 80224 to 104416 (messages 20 to 25), cut at
  message boundaries. That is two runs of DX tables messages (data category
  11), each ended by a tables message of no subsets, with NCEP's two
  messages of no subsets that carry the dump times, and five data messages
  that use NCEP's local descriptors under local table version 0. US
  government work, public domain.

The NCEP data messages name local table version 0 of center 7, which
eccodes has no table for, and eccodes doesn't apply a file's tables
messages, so neither eccodes build reads them alone ("unable to get
descriptor 063000 from table", recorded per message as `eccodes_alone`).
NCEP's BUFRLIB reads them: `readmg` hands each run of DX messages to
`rdbfdx`, which clears the tables and loads the run's Table A, B and D for
every message after it, until the next run (NCEPLIBS-bufr v12.3.0,
`readwritemg.F90` and `dxtable.F90`). BUFRLIB is Fortran and isn't run
here. The oracle is eccodes 2.48.0 reading each data message with its
run's Table B and D, read from the run's messages by eccodes' own decode
and written as an eccodes local table (`local/0/7/3`) in a definitions
directory searched before eccodes' own, which is what BUFRLIB applies.
The pinned 2.34.1, given the same tables, agrees on every data message.
Three of the file's tables messages (2, 3 and 11) carry a name with a
double quote, which `bufr_dump -jf` prints as a single quote; the Python
API's value is kept, and what `-jf` printed is recorded beside it
(`eccodes_2_48_0_jf`).

### Where BUFRLIB and eccodes disagree, and which this reader follows

- **Applying a file's tables.** WMO Table A calls data category 11 "BUFR
  tables, complete replacement or update". BUFRLIB applies a run of tables
  messages to the messages after it; eccodes lists them and applies
  nothing. This reader follows BUFRLIB (orchestrator decision, following
  BUFRLIB): a tables message is a data category 11 message whose section
  1 month, day and hour are 0 (`idxmsg`), and a run applies to every later
  message, whatever its center (`rdbfdx`, `readerme`). A tables message
  that can't be read is refused with its reason, and so is every message
  that reads with its run, naming it, since the run's tables are
  incomplete. That covers a DX message refused for its structure or for a
  master table other than 0, too, and any message inside a run whose
  section 1 can't be read (an edition other than 3 or 4, a truncated
  section 1), since it may be one of the run's DX messages (orchestrator
  decision). A lone DX message of no subsets, with
  no run open, is ignored, as on BUFRLIB's `readerme` path (its `readmg`
  path would clear the tables with `dxinit`). Every DX message in this
  fixture has a zeroed date.
- **A replication that ends its sequence.** NCEP's tables define 3 60 001
  to 3 60 004 as a delayed replication and its factor alone (`1 01 000`,
  `0 31 001`), and use them as `3 60 002, 3 52 003`: the replication
  repeats the descriptor after the sequence. BUFRLIB reads it so; eccodes
  expands each sequence on its own and refuses it ("Delayed replication:
  101000: expected 1 but only found 0 element(s)"). The WMO's Guide to
  FM 94 BUFR (Layer 3, 3.1.3 and 3.1.4) describes a sequence descriptor as
  standing for the descriptors it expands to, and a replication as
  repeating the `X` descriptors that follow it; no text found there or in
  Table C settles whether those may lie after the sequence once it is
  written out, and the regulations of the Manual on Codes (WMO-No. 306,
  Vol. I.2) were not checked. Written out in place, NCEP's list is an
  ordinary replication. This reader follows BUFRLIB (orchestrator
  decision): only 3 60 001 to 3 60 004 (`numtab` in `fxy.F90`), a delayed
  replication whose factor ends the sequence, repeat what follows them,
  and only one level up. A fixed replication ending a sequence, or one
  that would reach two levels up, is refused. Where a
  sequence holds some but not all of the descriptors a replication
  repeats, as in the bundled 3 13 043 above, the table's fault stays
  refused. For the oracle, the builder writes each such sequence out in
  place wherever another sequence names it, so eccodes reads one list.
- **A Table D entry with no members.** NCEP's tables list 3 03 051 and
  3 03 054 with none. BUFRLIB stores them as sequences that expand to
  nothing, and so does this reader (orchestrator decision, following
  BUFRLIB). The builder leaves them out of the oracle's tables. No message
  in the fixture uses either.

### Local table precedence

As eccodes does (`BufrElementsTable.cc`, `action/HashArray.cc`), an entry
of the message's local table, or of the file's own tables, comes before
the master table's. Where the two read a value the same way (kind, scale,
reference value and width), the master's is used, so the element keeps
the WMO's name and code table. The local tables' code tables are not
bundled, so a local element has no code meanings.

## Code and flag meanings of the real fixtures (#1995)

Written by `tools/build_bufr_meanings_oracle.py` and read by
`tests/decode.rs` (`code_and_flag_meanings_match_eccodes_tables_on_the_real_reports`).
`dwd_synop`, `dwd_temp`, `ecmwf_tc_tracks`, `ecmwf_tc_ensemble` and
`synop_compressed` each have a `.meanings.json` beside them.

`bufr_dump` prints a code or flag value as its figure, with no meaning,
and the eccodes API has no key for one. So the oracle is eccodes' own code
and flag tables, `definitions/bufr/tables/0/wmo/<version>/codetables`, from
the same pinned archive as the tables: eccodes 2.48.0 (Apache-2.0), commit
`19e71ddcc8f45862a3909b4dae690c3cc95bbc16`, archive SHA-256
`1f003ceccbad6f3e921f66a09587b0aee9191d3b0c2f4d951fc443d60e7a6f1f`. The
builder also needs the eccodes 2.48.0 wheel, to read each message's master
table version, and refuses to run with another.

For every entry of a fixture's `.values.json` whose element is a code or
flag table and whose value isn't missing, the oracle gives the position,
the descriptor, the value and the meanings: the table entry for a code
figure, or the entry for each flag bit set, bit 1 being the most
significant of the element's width. The text is from eccodes' table at
master table version 46, the latest eccodes 2.48.0 has. The reader's code
tables are the latest the WMO publishes (`tables::code_table`), version 47
from BUFR4, so the two are a version apart; all 1909 entries the test
checks match, so they agree on these fixtures. The test compares the words
without case, since eccodes writes them in capitals, and checks that every
coded entry the reader decodes has a row and every row has an entry.

The reader also gives a flag's entry when the flag is clear, if the
generator marks its text as giving both states or as a key to several bits
(`tables::FlagStates`), as 0 40 023's "C band status (0 = On, 1 = Off)"
(#2754). eccodes' flag tables give a bit's meaning when set and nothing for
one clear, so the oracle can't check those, and the test skips them. None
of these five fixtures has such an entry, and the test holds that;
`flags.bufr` and `compressed.bufr` test them against the reader's tables.

The messages name master table versions 13, 31 and 35. The builder checks
that eccodes' table at the message's own version lists no figure that
version 46 leaves out. Of the 1738 meanings, 1682 read the same at both
versions, 55 are worded differently (capitals, spelling, "three hours" for
"3 hours"), and one was added after the message's version: 0 02 011 = 123,
the Vaisala RS41, is not in version 31's table.

The reader agrees with eccodes on all of them but three elements, whose
tables the WMO publishes outside the BUFR code tables and the crate does
not bundle (`tables::code_table` gives `None`): 0 01 033, the originating
center (Common Code Table C-1); 0 02 011, the radiosonde type (C-2); and
0 02 014, the tracking technique (C-7). eccodes' tables carry them. The
test holds that set, so a fourth fails it.
