# 0022 — A finding is recorded where the decoder checks

**Status:** Proposed, 2026-12-14. #2003, part of the format validator epic
#1971. Decision 4, decoder mode rather than a separate pass, is accepted
(owner, 2026-12-16, on #1971). The other decisions are this design's, built
in the same pull request, for the owner to judge on #2003.

## Context

The epic #1971 asks Fieldglass to say, for a whole file, which format rules
it breaks, where, how badly, and what Fieldglass did about each. Three owner
decisions bound the design (2026-12-10, on #1971):

1. Go, starting late in 0.7.0 with this design and the GRIB2 rules, after
   #1072's error type.
2. Decoder mode or separate pass: recommended here, confirmed by the owner.
3. Every repair produces a finding, severity `repaired`, including the
   repairs that are silent today. A repair without a finding is a bug, and a
   minor oddity is `suspicious`, never silence. This applies the project's
   rule to repair bad input visibly and never drop it silently.

What the readers do today, measured on master at `197829f0`:

- **GRIB2 refuses the whole file at the first bad message.**
  `Grib2Reader::from_source` runs `scan_messages`
  (`crates/fieldglass-grib2/src/reader.rs`), which returns the first
  message's error with `?`. A file with one damaged message among a thousand
  opens as nothing. The checks themselves are spread through the section
  parsers. A rough count, by `Parse(` outside test modules: about 190 in
  `fieldglass-grib2/src` and about 560 more across the GRIB1, NetCDF, Zarr
  and GeoTIFF readers. The counts are approximate. GeoTIFF refuses mostly
  through its own `bad()` helper, which a search for `Parse(` misses.
- **GeoTIFF already records what it reads past, inside the decoder.**
  `read_ifds` (`crates/fieldglass-geotiff/src/parse.rs`) collected a
  `Problem { ifd, offset, tag, action, message }` at each place it read past
  a fault, with `Action` one of `TagIgnored`, `ChainEnded`,
  `ByteCountsComputed` and `TagRepaired`, and `Tiff::problems()` returned
  them. Three repairs were silent: a second entry for a tag (the first is
  read), entries out of ascending tag order, and GeoKeys out of ascending
  order. The crate is not yet published (it publishes at the 0.7.0 tag).
- **Zarr records three repairs as strings, also inside the decoder**, and
  keeps them crate-private until this design exists
  (`ZarrStore::metadata_repairs`, `crates/fieldglass-zarr/src/store.rs`, from
  #1970): a v2 consolidated key with a leading `/` is stripped, since the
  spec's path normalization makes such a stored key non-normal (only from
  the name: the node's chunks stay at the stored prefix, since zarr-python
  2.18.3's `consolidate_metadata` copies store keys into `.zmetadata` as
  they are, `zarr/convenience.py` line 1290,
  `{key: json_loads(store[key]) for key in store if is_zarr_key(key)}`;
  #2402); of two
  consolidated keys that
  collide, the plain spelling wins and the slashed one is ignored (decision
  10 states the whole rule); a non-root
  group whose attributes are not a JSON object opens with its attributes
  unread. Two more losses are silent (#2028's review): a v3 node whose
  `node_type` is unknown falls to `_ => Node::Group` in `v3_node`, so an array
  spelled `"Array"` vanishes without a `left_out` entry, and unknown keys in a
  codec's `configuration` are ignored.
- **NetCDF and HDF5 report repairs as one-off notes** on the array seam:
  `ArraySource::left_out`, `undecodable` and `attributes_not_read`
  (`crates/fieldglass-core/src/array.rs`), each its own shape.
- **One check is a separate pass already:** `verify_message`
  (`crates/fieldglass/src/fetchplan.rs`) holds a decoded message to its
  `.idx` record. It checks consistency with a sidecar, not the format, and
  is out of scope here.

The project has paid for two derivations of one answer before. ADR-0011
found that two of three host and format pairs had silently gone without a
placement memo because each host derived it on its own, and
`left_out_of` (`crates/fieldglass/src/session.rs`) exists because the Node
addon's own copy of the left-out list could disagree with the browser's.

#1072 gave errors a stable `code`, a cause chain, and a location: message
index, field in the message, byte offset, section, template, variable. Its
docs said the same location would say where a validator's finding is, but
it has one byte offset and no length and no object. The owner asked this
design to keep that promise or soften it (#2003, after #2012).

## Decision

### 1. A finding

A `Finding` (in `fieldglass`, `crates/fieldglass/src/findings.rs`) is one
thing a reader found wrong, as plain data every host returns as is:

| field | wire key | what it holds |
| --- | --- | --- |
| rule | `rule` | the id of the `Rule` broken (decision 2) |
| severity | `severity` | `fatal`, `repaired` or `suspicious` (decision 3) |
| action | `action` | what the reader did: `refused`, `repaired`, `ignored`, `read_as_written` |
| location | `location` | an `ErrorLocation`, the same type an error carries |
| byte length | `byteLength` | how many bytes from the location's `byteOffset` it covers, or `null` |
| object | `object` | what within the location it is about, in the format's terms: a TIFF tag (`tag 317`), a store key, an HDF5 datatype or attribute (`datatype`, `attribute "units"`, `/g attribute "units"`); or `null` |
| found | `found` | the value the file has, as text, or `null` |
| expected | `expected` | what the rule allows there, as text, or `null` |
| used | `used` | what the reader read in place of `found` when it repaired, or `null` |
| unlisted | `unlisted` | how many more findings of this rule the reader found and did not list (decision 4's cap), else 0 |
| message | `message` | the reader's words |

`found`, `expected` and `used` hold a value bare (#2408): a string without
its JSON quotes (a control or invisible character escaped as `quoted`
escapes it, an empty one written `an empty string`), a number in digits,
with its unit when it has one. Where no one value is there to show, they
hold a short phrase for it: a kind (`a list`, `an object`), `missing`, or
what a rule allows when it allows more than one (`array or group`, `at most
1024`). A message is the reader's words, with no lead: not the
`parse error: ` or `unsupported: ` an error's text opens with, nor a
format's name (`TIFF: `), which the rule gives. A refusal's message also
leaves its place to the location (decision 5).

A reader builds `fieldglass_core::Finding`, which holds the `&'static Rule`
itself: `Finding::new(rule, action, location, message)` and `with_*`
setters. The umbrella's `Finding` is its wire form, built from it and read
through getters. Both are `#[non_exhaustive]` with private fields. The wire
form follows the npm output-type rules: every key is present, `null` for
nothing known, and later fields only add.

The location is `ErrorLocation` plus two fields beside it, not a wider
`ErrorLocation`. `Error` is 120 bytes today (measured), and clippy's
`result_large_err` fails a `Result` whose error passes 128 bytes, which is
why `ErrorLocation::field_in_message` is a `u16`. An `Option<u64>` length
would take `Error` to 136. A refusal does not need a length or an object,
and a finding does, so they live on the finding. Both `ErrorLocation` docs
now say this, which keeps #2012's sentence true rather than softening it.

### 2. A rule, and its references

A rule is a stable id, a title in one sentence, and at least one reference.
A reference has a label (the document and its section or table, so the
citation reads without the link), the edition it cites, and a URL to that
edition's section or table, as deep as the source allows: an HTML anchor, or
a PDF page (`#page=15`). Ids are lowercase and dot-separated, starting with
the format (`tiff.ifd.chain`, `grib2.section.length`). An id keeps its
meaning once published; a rule that splits gets new ids.

A rule is declared once, as a `fieldglass_core::Rule` static, in the crate
whose code checks it, beside that code. Core's `Rule` and `Reference` are
const-built from `&'static str`, live in core's `error` module beside the
error a refusal returns, and add no dependency, so a format crate taken
alone still links nothing new. Each format crate lists its rules as one
`RULES` slice. The umbrella's `Rule` and `Reference` are their wire form,
and `fieldglass::rules()` is the one rule table: every rule this build's
readers can cite, in id order. A finding on the wire carries its rule's id,
and a host looks the id up in that table for the title and references. A
crafted TIFF with 65,530 bad entries showed why: with the rule whole in every
finding, about 650 of each finding's 863 bytes of JSON were the same rule
repeated.

A limit of the reader's own, which no format sets, is a rule too, so a
finding for it is never unexplained. Its id starts with `fieldglass.` and its
title says it is a reader limit (`fieldglass.tiff.ifd-limit`, the 65,536 IFDs
this reader follows in one chain); its reference is where the format leaves
the matter open.

`crates/fieldglass/schema/rules.json` records the table, held to the code by
`tests/findings.rs` (`FIELDGLASS_UPDATE_RULES=1` rewrites it), so the links
can be checked without building Rust. `tools/rule_links.py` checks that
every reference names an edition and that every link resolves. Wiring it
into CI is the owner's, since it is a gate file; the pull request drafts it.

### 3. Severity follows what the reader did

| action | severity | example |
| --- | --- | --- |
| `refused` | `fatal` | a GRIB2 section length past the message |
| `repaired` | `repaired` | byte counts computed, a no-data value rounded |
| `ignored` | `repaired` | a tag left out, the rest of an IFD chain dropped |
| `read_as_written` | `suspicious` | legal but unusual, read as the file says |

A reader's `fieldglass_core::Finding` has no severity of its own: its
`severity()` is `ReaderAction::severity` of its action, so a finding a reader
builds can't be `fatal` and `ignored` at once. The wire form carries both,
copied from it, so every finding `Session::findings` returns agrees. The
wire form's derived `Deserialize` does not check the pair, so a finding read
back from JSON someone else wrote is only as consistent as that JSON.
Ignoring is a repair: what was read is not what the file says.

`ReaderAction` and `Severity` are core's types, re-exported by the umbrella,
so each reader maps its own actions onto them with an exhaustive match in
its own crate (GeoTIFF's `Action::reader_action`), and the umbrella never
matches another crate's enum.

### 4. Decoder mode, not a separate pass (confirmed: owner, 2026-12-16, on #1971)

The real choice is narrower than "in the decoder or beside it". Repairs
are recorded inside the decoder, always, because there is nowhere else to
see them. Refusals come from a driver that calls the same parse functions as
the normal reader and keeps going after one fails. The alternative this
rejects is the weak form of a separate pass: a second set of checks that
restates the refusals.

The test from #1971: pick the design in which a rule the decoder enforces
and the validator does not, or the reverse, can't happen. A pass that
restates the checks fails it by construction. It would restate the GRIB2
refusals and the others as a second set, and the two sets would drift
exactly as the host copies in ADR-0011 and `left_out_of` did. It would also
miss the repairs, which are not checks a pass can repeat from outside: a
repair is a branch inside a parser that picks a value and goes on (GeoTIFF's
computed byte counts, Zarr's stripped `/`), and a second pass would have to
know every one of them to report it.

In decoder mode, the code that checks a rule is the code that reports it:

- **Repairs and oddities are recorded on the normal path, always.** A
  reader that repairs or reads past something pushes a finding naming its
  `Rule` at that point, as GeoTIFF already pushes its `Problem`s, and the
  normal open keeps them. `Session::findings` returns what the open
  recorded. A clean file costs nothing. A damaged one costs a record per
  fault, kept in the reader's own form (GeoTIFF's `Problem`), up to
  `FINDINGS_PER_RULE` (100 today, a value that may change in any release)
  of one rule; the reader counts the rest by rule and builds no record for
  them. A rule's refusals are capped apart from its other findings, each at
  that many, so a `fatal` finding is never lost behind a hundred repairs of
  its rule met before it (#2004). Findings are built from those records when a host asks, not on
  open, so a session holds no second copy. The last finding listed of a
  rule counts the rest in `unlisted`, so nothing is dropped unsaid
  (`fieldglass_core::listed`), and `Session::findings` applies the same cap
  again through `fieldglass::findings_of` (`fieldglass_core::capped`), so it
  holds for any source, and a host holding an `ArraySource` gets the same
  list, as ADR-0011's shared derivations do. On the
  review's crafted 786 KB TIFF of 65,526 bad entries the open peaks at
  9 MB, where master, which kept every problem, peaked at 24 MB. A reader also keeps one record for a fault
  that repeats within a unit where one says it all: one per repeated tag in
  an IFD, one per IFD for entries out of order.
- **Refusals are the same check, continued.** With validation asked for, a
  driver calls the parse function for each unit the format lets it step
  over (a message, an object, a node), records a refusal as a `fatal`
  finding, and moves to the next unit instead of returning the error. Only
  the continuation differs between the two modes, never which checks run,
  so the two can't drift. A unit's parse stops at its first refusal, so a
  unit gives at most one fatal finding. Decision 6 names the unit for each
  format.
- **The rule travels with the error.** A refusal that a rule check raises
  names that rule's static (decision 5), so the finding built from it cites
  the rule the decoder enforced. There is no table mapping error text to
  rules, which would be a second copy.

The GeoTIFF reader is the working example. Each push site in its parser
names the rule its check enforces, so one action can cite different rules
(a `TagIgnored` is a FillOrder, a ColorMap or an unreadable entry, each its
own rule). `Action::reader_action` is an exhaustive match inside the crate,
`Problem::finding` builds core's `Finding`, and `GeoTiffArrays` implements
`ArraySource::findings` with them, so the umbrella only converts core's
finding to its wire form.

### 5. A fatal finding and a refusal are one thing seen two ways

A refusal is the first fatal finding with the reader stopping there; a
fatal finding is a refusal the validator stepped past. They carry the same
facts: the rule, the place, the reader's words. #2004 makes that exact:

- `FieldglassError::Located` gains the rule its check names, as an optional
  `&'static Rule` beside the location, set by a helper at the check site
  (`#[non_exhaustive]` variants take a new field compatibly).
- The umbrella's `Error::Decode` gains a `rule` key with the rule's id,
  `null` when none is named; a new key on a thrown type is allowed by the
  npm output rules. `Finding::refused(&Error)` builds the fatal finding from
  it: the rule from `rules()`, the location from the error's, the message
  from the error's `detail`, action `refused`. That is `Error::message`
  without the place it adds in parentheses, which the finding carries as
  its location, so a host showing a finding's message beside its location
  says the place once (#2376). It is also without the `parse error: ` the
  error's text opens with (`FieldglassError::finding_message`, which also
  drops `unsupported: `), and without the format a reader names first
  (`TIFF: `). Core knows only its own leads, so the umbrella drops the
  format's with the reader's helper (`fieldglass_geotiff::finding_words`),
  and a refusal reads like every other finding (#2408). The error's own
  text keeps both. A GRIB2 reader's words no longer give the message's
  offset, which the location's message index and byte say.
- The validator's finding for the same refusal has the same words. When it
  could not find the refused message's end, it adds after them where its
  search for the next message led (decision 6). That is a fact of the
  validating read alone: a session stops at the refusal and searches no
  further. It stays in the message rather than a key of its own, since it
  is one reader's account of what it did next, read as text, and a key on
  every finding in every host would carry it for one case.
- `unsupported`, `short_read`, `not_fetched` and the caller's own errors
  (`invalid_option`, `no_such_message`, …) are not findings. They say the
  build, the transport or the call fell short, not that the file broke a
  rule.
- Four `unsupported` refusals are still findings of the validator: a GRIB2
  grid past the 67,108,864 points this reader decodes in one field
  (#2556), a GRIB2 matrix of values past 67,108,864 cells (#2572), and a
  GRIB2 spherical-harmonic field past T8192 or a bi-Fourier field whose
  truncation spans more than 67,133,442 coefficients (#2607). Each was
  `decode` until then, though the file may be valid. They cite
  `fieldglass.grib2.point-limit`, `fieldglass.grib2.matrix-cell-limit`,
  `fieldglass.grib2.truncation-limit` and
  `fieldglass.grib2.bifourier-limit`, reader limits, and the validator
  reports each as its rule's `refused`
  finding, in the error's words, so a validation names the field it did
  not check. A session's `unsupported` error carries the same `rule` key as
  a `decode` one (#2573), so a host can tell the error and the finding are
  one refusal. `Finding::refused` still builds no finding from it: only the
  validator reports a reader limit.

### 6. Collect, don't stop

Where a format lets a reader find the next unit after a bad one, a
validating read reports the bad one and goes on:

| format | unit | where the next one starts |
| --- | --- | --- |
| GRIB1, GRIB2 | message | `offset + total_length` when the bad message's trailing `7777` is where its length says; otherwise the next `GRIB` marker after the bad message's start, searched as `scan_messages` already searches past garbage. That scan can match the bytes `GRIB` inside packed data, so a finding after a scan says where the scan resumed. |
| NetCDF classic | none past the header | the header is one unit; a bad header is the one fatal finding |
| HDF5, NetCDF-4 | object | the next object the listing reaches; the listing already reads past an object it can't read (`left_out`) |
| Zarr | node | the next metadata document; a node is read alone |
| TIFF | none past a bad IFD | the chain ends at a bad link, as `ChainEnded` does now. A next-IFD offset is the only way to the next IFD, so there is nothing to resume from. |

Each validating entry point keeps the same caps the normal reader keeps
(message counts, listing caps, the chain's 65,536 IFDs), so validation is
never the cheaper way to make a reader do unbounded work.
Where validation does work a normal open does not, it has a cap of its own.
GRIB2's decodes every field, which no open does, and a constant field of the
most points a field may hold is about 190 bytes, so a 1.5 KB file took 2.8 s.
Its decodes stop at a budget sized by the file, 64 points for each byte and at
least one field of that most, and a `fieldglass.grib2.validation-budget`
finding names the field where they stopped (owner decision on #2267,
2026-12-17). The finding is not fatal, and a validation that gives it is
incomplete. A constant field is checked without its values and counts only
at the work its checks do on bytes that are not its own: a bit map §6 reuses
from an earlier field, and the rows of a reduced grid's list, which every
field's checks walk. A field in complex packing (templates 5.2 and 5.3) is
checked by its groups without its values, and counts at its number of groups
in place of its points, since nothing its decode refuses depends on the values (owner
decision on #2267, 2026-12-22; #2314). So a file of mostly constant or
complex-packed fields, such as a forecast of lightning or of ice pellets, is
checked whole. A host that runs it off its thread can cancel it
between fields.

### 7. How a repair can't be missed

There is no static guarantee that every repair is reported, since a repair
is ordinary code that picks a value. Four things make a missing one a
visible bug rather than a silent one:

1. A repair reports through one helper that takes the `&'static Rule`, so
   the rule is named where the value is picked.
2. Each rule has a committed failing fixture that produces it (the epic's
   acceptance), and its test asserts the finding, so a repair that stops
   reporting fails.
3. Each format's step of #1971 starts with an inventory of its silent
   repairs, by reading its readers, and lists them in its issue. The ones
   known today: the three Zarr repairs and the unknown `node_type` above,
   and unknown codec `configuration` keys; a NetCDF attribute of the wrong
   type skipped (`attributes_not_read`); a stale GRIB point count. GeoTIFF's
   three silent ones (a second entry for a tag, entries out of tag order,
   GeoKeys out of key order) are `Problem`s with their own rules as of
   #2003, each with a test on a hand-built file.
4. Review asks of every new default or fallback whether it is a repair, as
   the worker rules already ask of every fallback.

### 8. GeoTIFF's `Problem` maps onto `Finding`

`Problem` stays, as the GeoTIFF crate's own typed view (an IFD index, a tag
number), and is not a second vocabulary: each carries the `&'static Rule` of
the check that raised it, and `Problem::finding` builds core's `Finding`.

| check | rule | `Action` | reader action |
| --- | --- | --- | --- |
| a value past the end of the file, or of a type that can't hold its tag | `tiff.ifd.entry-value` (TIFF 6.0 Section 2, IFD Entry) | `TagIgnored` | `ignored` |
| a wrong number of values, or a value out of range, in a tag the image can do without | `tiff.ifd.required-fields` (TIFF 6.0 Sections 7, 8 and 15) | `TagIgnored` | `ignored` |
| a `BitsPerSample` or `SampleFormat` count other than 1 or `SamplesPerPixel`, repaired (#2470) | `tiff.ifd.required-fields` (TIFF 6.0 Sections 7, 8 and 15) | `TagRepaired` | `repaired` |
| a second entry for a tag | `tiff.ifd.duplicate-tag` (TIFF 6.0 Section 2, IFD Entry) | `TagIgnored` | `ignored` |
| entries out of ascending tag order | `tiff.ifd.tag-order` (TIFF 6.0 Section 2; GeoTIFF 1.1 Requirement 1.5) | `ReadAsWritten` | `read_as_written` |
| a predictor on blocks no predictor applies to | `tiff.predictor` (TIFF 6.0 Section 14) | `TagIgnored` | `ignored` |
| a ColorMap libtiff does not read | `tiff.colormap` (TIFF 6.0 Section 5) | `TagIgnored` | `ignored` |
| a FillOrder other than 1 or 2 | `tiff.fill-order` (TIFF 6.0 Section 8) | `TagIgnored` | `ignored` |
| a next-IFD offset to no IFD, or a loop | `tiff.ifd.chain` (TIFF 6.0 Section 2, Image File Header and Image File Directory) | `ChainEnded` | `ignored` |
| past the 65,536 IFDs this reader follows | `fieldglass.tiff.ifd-limit` (reader limit) | `ChainEnded` | `ignored` |
| an IFD of more than 65,535 entries, all inside the file | `fieldglass.tiff.entry-limit` (reader limit) | `ChainEnded` | `ignored` |
| byte counts missing or judged wrong | `tiff.ifd.byte-counts` (TIFF 6.0 Sections 8 and 15) | `ByteCountsComputed` | `repaired` |
| GDAL_METADATA not well-formed, repaired or ignored | `gdal.tiff.metadata` (GDAL 3.12 GeoTIFF driver, Metadata) | `TagRepaired`, `TagIgnored` | `repaired`, `ignored` |
| GDAL_NODATA a band can't hold | `gdal.tiff.nodata` (GDAL 3.12 GeoTIFF driver, Nodata value) | `TagRepaired` | `repaired` |
| GeoKeys out of ascending key order | `geotiff.geokey.order` (GeoTIFF 1.1 Requirement 1.6) | `ReadAsWritten` | `read_as_written` |

A fault that leaves an IFD unreadable ends the chain before it (`ChainEnded`,
`ignored`), and at the first IFD leaves no image to read, so the file is
refused, with a `fatal` `Finding::refused` (#2376). Both cite the rule the
fault breaks (#2391). A tag the image can do without cites the same rule for
the same fault and is only ignored (#2407):

| fault | rule |
| --- | --- |
| a first-IFD offset of 0; an offset into the header or past the end; an IFD with no entries; entries or the next offset running past the end; at a later IFD, a loop | `tiff.ifd.chain` |
| more than 65,535 entries, all inside the file (BigTIFF) | `fieldglass.tiff.entry-limit` (reader limit) |
| a tag the image needs missing; a wrong number of values or a value out of range in a tag that is read; a strip or tile past the end of the file | `tiff.ifd.required-fields` (TIFF 6.0 Sections 7, 8 and 15) |
| the value of a tag that is read past the end of the file, or of a type that can't hold it | `tiff.ifd.entry-value` |
| byte counts missing or too few, or one judged wrong, and none can be computed | `tiff.ifd.byte-counts` |

The problem that ended a chain is kept even when its rule already holds as many
problems as the reader keeps, in place of the last one. What is not kept is
counted by rule and `Action`, and each count goes on the last listed finding of
that rule whose problem had that `Action`, or of the rule when none did, so a
dropped tag or repair is not counted on the chain's end. No other GeoTIFF
refusal cites a rule yet. A header that is not TIFF's, the read budget, too
many blocks, a block that does not decode, a GeoKey directory that does not
parse and a CRS the crate can't place break no rule this table lists: each
is the fault of a rule not yet written, a limit of the reader's own, or a
valid file the build does not read. Giving them rules is GeoTIFF's own later
step (decision 9).

The location is the IFD's index as `messageIndex`, the terms a GeoTIFF error
already gives a place. A problem about one entry is at that entry: its first
byte as `byteOffset` and its 12 bytes (20 in BigTIFF) as `byteLength`; any
other is at the IFD's first byte.

A fault that leaves an IFD unreadable is placed by what it is a fault of, the
first byte the check is about (#2407). One that cites `tiff.ifd.chain` or the
IFD limit is a fault of the offset: it is at the field holding the offset,
with that field's length on a chain's end. That field is the next-IFD offset
of the last IFD read, or, for the first IFD, the header's first-IFD offset
(byte 4, or 8 in BigTIFF) in no message. Any other is a fault of the IFD
itself and is at that IFD, under its own index, which on a chain's end is one
past the last IFD read.

The tag is the `object`, and `found` and
`used` are filled where the check knows them (a predictor of 2 read as 1, a
FillOrder of 3 read as 1, a byte count of 0 and the count computed in its place).

### 9. What ships now, and what each later step adds

Built with this record (#2003): core's `Rule`, `Reference`, `Finding`,
`ReaderAction`, `Severity`, `FINDINGS_PER_RULE`, `listed`, `capped` and
`ArraySource::findings`; GeoTIFF's capped problem store and
`Tiff::problems_not_kept`, its rules, `Problem::rule`,
`Problem::finding`, `Action::reader_action` and `RULES`, and its three
silent repairs made `Problem`s; the umbrella's `Finding`, `Rule`,
`Reference` and `rules()`; `Session::findings`, which returns a GeoTIFF's
problems and an empty list for every other format; the schema, both hosts'
generated types, and a `findings` op in the conformance suite with five
cases. Neither JavaScript
host bound `findings()` at first: a method both hosts share is first added
to `tools/check_js_api.py`'s `SHARED` list, which is the owner's file. #2004
binds it on both hosts, with `validateGrib2(bytes)` and `rules()` as module
functions, and both suite runners compare the three ops.

Each later step adds to that and changes none of it:

- #2004, GRIB2: the rule statics beside the GRIB2 checks, decision 5's rule
  on the error, a validating scan that steps to the next message, and the
  entry point that runs it on bytes a `Session` could not open.
- GRIB1, Zarr, NetCDF and HDF5: their rules and inventories, in #1971's
  order. GeoTIFF's refusals other than the chain's (decision 8) get rules
  the same way. Zarr's `metadata_repairs` became findings in #2338: the store
  walk's repairs, and a ZIP archive's through `ObjectSource::findings`.
- The extension's findings panel and section map. The hosts' bindings came
  with #2004.

### 10. Which of the Zarr keys that name one node is read

A Zarr node is named without the empty segments of its stored prefix, so
`t/`, `/t/` and `t//` all name `t` (#2402). One is read and the others are
ignored whole. The keys and which documents a directory holds decide it,
never a document's contents:

1. A directory holding a node's document (`.zarray`, `.zgroup` or
   `zarr.json`, JSON or not) beats one holding only a `.zattrs`
   (`both_readers_read_one_of_keys_that_name_one_node`, in
   `fieldglass-fetchplan`).
2. Then a plain prefix beats a renamed one (`the_plain_key_wins_a_collision`,
   in `fieldglass-zarr`).
3. Then the first wins: in a walked v3 store the first the walk meets, level
   by level; in a v2 store, walked or consolidated, the first stored
   directory name compared byte by byte
   (`the_first_of_two_renamed_directories_is_the_walks_in_v3_and_the_names_in_v2`).

In v3 `consolidated_metadata` only steps 2 and 3 arise. `v` beats `/v`
because `v` is what zarr-python writes there (3.3.0, `ConsolidatedMetadata`);
`/v` is read without a repair when it is the only spelling. Step 3 compares
the paths byte by byte, sorting them first, so `serde_json`'s
`preserve_order` feature does not change which is read
(`of_two_repaired_keys_for_one_node_the_first_is_read`).

Each ignored document is a `zarr.key.path` finding with the action `ignored`,
so severity `repaired` (decision 3), up to the cap of decision 4. In a walked
store, the walk never lists inside an array's directory (in v2, one holding a
`.zarray`, JSON or not) or one whose v3 `zarr.json` is not JSON, so a key stored there has no finding, and a renamed
directory whose name is below such a node is ignored with a finding of its own
(#2415).

## What was rejected

- **A separate validation pass.** Fails decision 4's test, and can't see
  repairs.
- **Widening `ErrorLocation` with a length and an object.** Pushes `Error`
  past clippy's 128-byte `result_large_err` limit for fields a refusal
  never sets.
- **The rule table in the umbrella**, mapped from each reader's own types.
  It puts the rule away from its check, and a non-exhaustive enum from
  another crate can only be mapped with a catch-all, which is where a new
  case would go unnamed.
- **One rule per action.** A `TagIgnored` FillOrder and a `TagIgnored`
  ColorMap break different rules, and the action can't tell them apart; the
  push site can.
- **The rule whole in each finding.** It repeats the same text and links in
  every finding of a rule, which on a crafted file was most of the JSON.
- **One problem type per format crate**, each mapped in the umbrella. That
  is the second vocabulary the owner asked this design to prevent (#2003,
  after #2016 and #2021); the shared parts are core's `Rule` and the
  umbrella's `Finding`.
- **Severity as a free field beside the action.** Lets the two disagree.

## Consequences

- A rule, its references and its check sit in one file, and a host gets the
  rule's text and links from `rules()`, once.
- Every rule a build can cite is in one recorded table, so a dead link is
  found without building the crate.
- A reader that repairs anything owes a rule static and a fixture for it.
  That is more work per repair, and it is the point.
- `Session::findings` returning an empty list does not mean a file is
  clean until its format's rules land. Its doc says so.

## Not settled here

- The entry point for a file a `Session` can't open (a free function over
  bytes, or a `Session` opened in a validating mode): #2004 picks one. It
  picked a free function, `fieldglass::validate_grib2(bytes)` over
  `Grib2Reader::validate`; a normal open is unchanged and still refuses a
  file at its first bad message. The GRIB2 rules' known divergences from
  eccodes 2.34.1 (a repeat beginning at §5, a stale §5 count of values, a
  §3 point count that is not Ni × Nj, which eccodes decodes and the reader
  refuses, and a §7 running into the `7777`) are recorded with their committed cases in
  `crates/fieldglass-grib2/tests/fixtures/NOTICE.md`.
- Whether a host shows a `suspicious` finding by default.
- Whether 100 findings of a rule is the right cap. It is one constant, and
  its doc says it may change in any release.
- Whether a reader's own limit should be a finding at all. Today the
  65,536-IFD cap is one, under `fieldglass.tiff.ifd-limit`, so the chain
  ending there is never unexplained; a host could instead learn of reader
  limits some other way.

## References

- #1971 (epic), #2003 (this record), #2004 (GRIB2 rules), #1072 (the error
  type), #1970 and #2028 (the Zarr repairs), #2016 and #2021 (GeoTIFF's
  `Problem`).
- ADR-0006 (hosts are bindings over plain data), ADR-0011 (where a memo
  lives), ADR-0018 (what a patch may change).
- TIFF Revision 6.0, Final, June 3, 1992:
  <https://download.osgeo.org/libtiff/doc/TIFF6.pdf>.
- OGC GeoTIFF Standard 1.1 (19-008r4):
  <https://docs.ogc.org/is/19-008r4/19-008r4.html>.
- GDAL 3.12 GeoTIFF driver:
  <https://gdal.org/en/release-3.12/drivers/raster/gtiff.html>.
