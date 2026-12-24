# Test fixture provenance

## `cmc_wind_300_2010052400_p012.grib`

Single-message GRIB1 file from the Canadian Meteorological Centre regional
model (wind speed at 300 hPa, polar-stereographic 60 km grid, 2010-05-24
00Z + 12 h). Originally distributed with the [pygrib sample data
set](https://github.com/jswhit/pygrib/tree/master/sampledata) (MIT-licensed,
J. Whitaker).

## `ecmwf_lfpw_msg0.grib1`

First message extracted from a 64-message ECMWF GRIB1 file
(`ecmwf_lfpw.grib1`) — geopotential at 50 hPa, 240 × 121 lat-long grid,
2006-12-10 18Z + 24 h, encoded with `grid_second_order` (SPD order 2,
boustrophedonic, general-extended). Used to pin the complex-packing
variant detection and (in a follow-up) as the decode oracle for the
second-order packing implementation.

The file was sourced from another open-source application's test corpus
and is believed to be redistributable. If you are the rights-holder and
this is in error, please [open an issue](https://github.com/openfieldglass/fieldglass/issues)
and we will replace it with a synthesized equivalent.

## `ecmwf_lfpw_msg0_expected.json`

Decoder oracle: counts, min/max/mean, and 12 anchored sample values dumped
from the fixture above by `grib_get_data` (eccodes 2.34.1) on
2026-05-09. Tolerance for value comparison is recorded in the file
itself.

## `ecmwf_spd3_msg0.grib1` + `ecmwf_spd3_msg0_expected.json`

`ecmwf_lfpw_msg0.grib1` re-encoded by eccodes 2.34.1 into the third-order
spatial-differencing variant (`grid_second_order_SPD3`):

```
grib_set -r -s boustrophedonicOrdering=0,packingType=grid_second_order in.grib1 tmp
# orderOfSPD is read-only; the SPD3 packingType encodes order 3 directly:
grib_set -r -s boustrophedonicOrdering=0,packingType=grid_second_order_SPD3 in.grib1 ecmwf_spd3_msg0.grib1
```

The decoded field is identical to the SPD-2 fixture (same values, re-packed
at a different SPD order); the `.json` is its `grib_get_data` oracle. This
exercises the `orderOfSPD = 3` read path (three SPD seeds + bias). Boustrophedonic
ordering is turned off because eccodes' encoder mis-counts points when
re-packing this boustrophedonic source. eccodes 2.34.1 refuses to *encode* the
`no_SPD` / `SPD1` orders ("array too small") and the `row_by_row` /
`constant_width` / `general_grib1` layouts ("not implemented") — these are
**encoder** limitations; eccodes still *decodes* all of them, which is what the
hand-built fixtures below rely on.

## `ecmwf_spd3_boust_msg0.grib1` + `ecmwf_spd3_boust_msg0_expected.json`

`ecmwf_spd3_msg0.grib1` with the boustrophedonic flag bit set on in place —
BDS extended-flag octet (byte 13 of section 4), bit 6 (`0x04`), toggled `0x1b →
0x1f`; no other byte changed:

```python
b[offsetSection4 + 13] |= 0x04
```

eccodes can't *encode* a boustrophedonic SPD-3 file (ECC-1402: the encoder
miscounts `numericValues` by `orderOfSPD − 2` when re-packing — observed as
`numberOfPoints=29040 != sizeOf(numericValues)=29041`), but it *decodes* the
byte-edited file without complaint and applies the odd-row reversal. The `.json`
is its `grib_get_data` oracle. This is the only fixture exercising the
boustrophedonic row-reversal **combined with** the order-3 inverse: 14 400
values (the 60 odd rows × 240 columns) differ from the non-boustrophedonic
fixture, and each odd row is the exact reverse of its non-boustrophedonic
counterpart (e.g. `boust[240]` == `nonboust[479]`). The decoded field is no
longer the meteorological original; the bytes are what matter.

## `hand_second_order_no_SPD.grib1` / `hand_second_order_SPD1.grib1` (+ `_expected.json`)

Hand-assembled general-extended second-order BDS streams for the two SPD orders
eccodes won't encode, spliced onto the real IS/PDS/GDS of
`ecmwf_spd3_msg0.grib1` (240×121 lat-long, no bitmap) with the IS total-length
and BDS section-length octets recomputed. Built to the wire layout in eccodes'
`grib1/data.grid_second_order_no_SPD.def` / `data.grid_second_order_SPD1.def`
(identical to `grid_second_order.def` except the SPD block, read only
`if (orderOfSPD)`), cross-checked against `crates/fieldglass-grib1/src/packing/second_order.rs`.

- **no_SPD** (`orderOfSPD = 0`): two zero-width groups, `firstOrderValues`
  100 and 200, `groupLengths` 14520 + 14520. Order 0 applies no inverse
  differencing → first 14 520 points are 100, the rest 200.
- **SPD1** (`orderOfSPD = 1`): `widthOfSPD = 8`, seed = 0, bias = 0; one group,
  `groupWidth = 1`, `firstOrderValues = 1`, `groupLength = 29039`, all
  second-order raw values 0 → reconstructed `X[i] = 1`. The order-1 inverse is
  the cumulative sum starting at the seed, so 0 followed by 29 039 ones yields
  the ramp 0, 1, 2, …, 29039.

eccodes 2.34.1 *decodes* both (the encode refusal is encoder-only), so the
`grib_get_data` oracles in the `.json` files are independent of fieldglass; the
fields are also exactly hand-computable. The PDS/GDS metadata is inherited from
the geopotential source and does not describe these synthetic fields — only the
decode path is under test.

## `hand_second_order_{row_by_row,constant_width,general_grib1}.grib1` (+ `_expected.json`)

Hand-assembled BDS streams for the three "classic" (pre-ECMWF-extended) WMO
second-order packings — which eccodes 2.34 refuses to *encode* ("not
implemented") but still *decodes* — spliced onto the same 240×121 IS/PDS/GDS.
Built to the wire layout in eccodes'
`grib1/data.grid_second_order_{row_by_row,constant_width,general_grib1}.def`
and the matching `DataG1SecondOrder*Packing::unpack` reference sources (WMO
No. 306 Vol I.2 FM 92 GRIB1; ECMWF
<https://codes.ecmwf.int/grib/format/grib1/packing/3/>). These have **no SPD**;
the grid is split into groups, each expanded to `firstOrderValues[g] + residual`
(or a run of `firstOrderValues[g]` when the group width is 0).

- **row_by_row** (`secondaryBitmapPresent = 0`, `secondOrderOfDifferentWidth = 1`):
  one group per row (implied bitmap), per-row widths in `groupWidths[121]`. Even
  rows are zero-width (every point = `r*10`), odd rows width-4 (`r*10 + c%16`).
- **constant_width** (`secondaryBitmapPresent = 1`, `secondOrderOfDifferentWidth = 0`):
  an explicit secondary bitmap (1 bit per point marks each group start) and a
  single shared `groupWidth = 4`. 121 groups of 240, `firstOrderValues` g*100,
  residual `n%16` ⇒ `value[n] = (n/240)*100 + n%16`.
- **general_grib1** (`secondaryBitmapPresent = 1`, `secondOrderOfDifferentWidth = 1`):
  variable-length groups delimited by the secondary bitmap, plus per-group
  widths. 120 groups alternating length 200/284 (sum 29040); even groups
  zero-width (`firstOrderValues` g*50), odd groups width-5 (residual = within-group
  offset %32).

All three are pinned to `grib_get_data` oracles and are exactly hand-computable;
again only the decode path is under test, not the inherited geopotential metadata.

## `ieee32_cmc_wind.grib1` / `ieee64_cmc_wind.grib1` (+ `_expected.json`)

`cmc_wind_300_2010052400_p012.grib` re-encoded by eccodes 2.34.1 into the
`grid_ieee` raw IEEE-754 float packing, at both precisions:

```
grib_set -r -s packingType=grid_ieee,precision=1 cmc_wind_300_2010052400_p012.grib ieee32_cmc_wind.grib1
grib_set -r -s packingType=grid_ieee,precision=2 cmc_wind_300_2010052400_p012.grib ieee64_cmc_wind.grib1
```

`grid_ieee` stores values verbatim as big-endian IEEE floats (precision 1 →
32-bit, 2 → 64-bit), no reference/scale transform; the BDS header gains a
`precision` octet (octet 12) and the stream begins at octet 13. The
`_expected.json` files are the `grib_get_data` oracle (counts, min/max/mean, and
anchored samples). The 32-bit oracle carries f32 rounding, so the test tolerance
is `1e-3`. eccodes returns `GRIB_NOT_IMPLEMENTED` for precision 3 (128-bit), and
so do we. See eccodes `grib1/data.grid_ieee.def` + `DataRawPacking`.

## `matrix_simple_cmc_wind.grib1` (+ `_expected.json`)

`cmc_wind_300_2010052400_p012.grib` re-encoded as `packingType=grid_simple_matrix`:

```
grib_set -r -s packingType=grid_simple_matrix cmc_wind_300_2010052400_p012.grib matrix_simple_cmc_wind.grib1
```

eccodes emits the `matrixOfValues = 0` form — a plain simple-packed body behind
the 13-octet matrix sub-header (`octetAtWichPackedDataBegins`, `extendedFlag`,
`NR`, `NC`, `NC1`, `NC2`, the coordinate flags) — so the decoded field equals the
original. `_expected.json` is its `grib_get_data` oracle. See eccodes
`grib1/data.grid_simple_matrix.def`.

## `reduced_gg_n32.grib1`

The eccodes 2.34.1 `reduced_gg_pl_32_grib1.tmpl` sample (an N32 reduced —
quasi-regular — Gaussian GRIB1 grid: 64 rows, per-row `PL` widths 20…128…20,
6114 stored points) with every value set to a non-zero constant so the decode
exercises the reference-value path on a real reduced GDS:

```
grib_set -d 285.5 /usr/share/eccodes/samples/reduced_gg_pl_32_grib1.tmpl reduced_gg_n32.grib1
```

`grib_get_data` is the decode oracle: 6114 points, every value 285.5,
`packingType = grid_simple`, widest row 128. The reduced GDS parse (dims, `PL`
list, bounds) and the row-widening expansion are pinned separately by unit
tests in `src/gds.rs` and `crates/fieldglass-napi/src/lib.rs`; this fixture pins
the reader's native-count (`sum(PL)`) decode integration end to end.

It is also the base of the sub-area tests in `src/geometry.rs` (#1760), which
rewrite its `Lo2` to 100° (and its grid type to 0 for reduced lat/lon) and
check that the grid is declined for placement rather than drawn as full
circles. "Global" is `reduced_grid_is_global` in core: the gap between the
corners, read eastward whatever the `i` scan direction, must be under two
steps of the widest row. For reduced lat/lon this is eccodes' `LatlonReduced`
test. For reduced Gaussian eccodes uses `is_gaussian_global` instead, which
needs `Lo1 = 0`, takes a gap of exactly two steps as global (an N32 with
`Lo2 = 354.375°`, which is declined here) and calls a band of rows a sub-area
(placed here, since its rows are still full circles). Every reduced fixture
here still places (`every_reduced_fixture_still_places`).

## `reduced_gg_n32_smooth.grib1`

The same N32 sample and the same `PL` list as `reduced_gg_n32.grib1`, differing
in exactly one thing: the field varies. Built by
`tools/build_grib1_reduced_gaussian_smooth_fixture.py`, which reads each point's
latitude and longitude from the grid's own geoiterator (the reduced layout puts
a different number of points on every row, so the point order is the one thing
the builder must not assume) and writes
`288 − 40·sin²(lat) + 10·cos(lat)·sin(2·lon)` kelvin at 16 bits per value:
6114 points spanning 247.40…297.97 K, about 12 kB.

Its sibling's constant field is deliberate and stays — all-values-equal-the-
reference is a real `grid_simple` edge case. But a constant field has no
isolines, and this was the only GRIB1 reduced Gaussian file in the repo, so
nothing could show that contouring works on a reduced grid: the overlay came
back empty whether the decoder was fixed or broken. The smooth field is chosen
for that job rather than a sawtooth ramp — rows form east-west bands, so a
mis-widened row breaks a continuous contour into a visible kink, and the
`sin(2·lon)` term puts two crests around the globe so a longitude error cannot
hide behind straight zonal lines.

Encoded with the `eccodes` PyPI wheel (2.48) because setting the values array
needs `codes_set_values`; **verified with the pinned 2.34.1**, which reads back
`gridType = reduced_gg`, `N = 32`, `Nj = 64`, `numberOfDataPoints = 6114`. The
pin's geoiterator handles GRIB1 reduced Gaussian, so `grib_get_data` is a valid
value oracle here. The builder asserts those four keys and that the field
actually spans more than 1 K, so a run that quietly produced a constant fails
instead of reproducing the gap it closes. eccodes and its samples are released
under the Apache 2.0 license.

## `reduced_gg_second_order.grib1` / `reduced_gg_second_order_boust.grib1` (+ `_expected.json`)

Second-order packing is ECMWF's, and ECMWF's operational grids are reduced
Gaussian, so the two go together in the wild — but every second-order fixture
above is a regular lat/lon grid, which is why the reader could skip the
boustrophedonic undo whenever the grid had no single column count and nothing
noticed (#605). This pair puts `grid_second_order` on the N32 reduced Gaussian
grid of `reduced_gg_n32_smooth.grib1` (64 rows of 20 to 128 points, 6114 total),
built by `tools/build_grib1_reduced_second_order_fixtures.py`:

```sh
grib_set -r -s packingType=grid_second_order \
  reduced_gg_n32_smooth.grib1 reduced_gg_second_order.grib1
# Setting boustrophedonicOrdering already re-encodes the values (it changes the
# packingType concept), so eccodes' own packer writes every odd row backwards.
# No -r: that would ask for a second re-pack, of the message just written, which
# goes through the broken unpack below and segfaults.
grib_set -s boustrophedonicOrdering=1 \
  reduced_gg_second_order.grib1 reduced_gg_second_order_boust.grib1
```

Both files hold **one field** in two storage orders, which is what
`tests/decode_reduced_second_order.rs` asserts.

### eccodes 2.34.1 cannot decode the boustrophedonic one

`DataApplyBoustrophedonic::unpack` takes a separate branch when the message has
a `pl` key, and that branch walks down from `start + pl[j]` with a
post-decrement where the uniform branch uses `start + numberOfColumns - 1` — the
`- 1` is simply missing. Every odd row lands one slot to the right, and on a
64-row grid the last row is odd, so it writes one element past the end of the
value buffer: `grib_dump`, `grib_get_data` and `grib_get -p numberOfValues` all
**segfault**. (The GRIB2 edition of the same bug does not crash, because that
grid's buffer has room; it silently misplaces 3028 of 6114 points. See the GRIB2
`NOTICE.md`.) So this fixture is on `NO_ECCODES_SNAPSHOT` in
`tests/eccodes_reference.rs` and on the `undecodable` list in
`tools/regenerate-eccodes-snapshots.py`.

`pack_double` has the pre-decrement and is correct, which is what makes the
fixture buildable at all: eccodes is asked to **write** the boustrophedonic
form, and both `_expected.json` files carry the pin's `grib_get_data` decode of
the forward-stored sibling — count, statistics, and four sampled points from
every one of the 64 rows. Sampling every row is deliberate: a reversal that used
one width on a ragged grid would leave the early rows right and drift from
there, which a handful of samples near the start would miss.

Note also that eccodes writes both files with GRIB1 octet 4 bit 4
(`additionalFlagPresent`) **clear**, and reads the extended-flag octet anyway —
`grib1/section.4.def` gates that block on the complex bit alone. eccodes and its
samples are released under the Apache 2.0 license.

## `reduced_gg_row_by_row.grib1` / `reduced_gg_row_by_row_boust.grib1` (+ `_expected.json`)

`grid_second_order_row_by_row` on the N32 reduced Gaussian grid of
`reduced_gg_n32_smooth.grib1` (64 rows of 20 to 128 points, 6114 total), which
the reader used to refuse (#611). `row_by_row` has one group per row, so on a
reduced grid group `j` holds `pl[j]` points; eccodes'
`DataG1SecondOrderRowByRowPacking::unpack` fills its `numbersPerRow` from `pl`
when the message has one.

eccodes 2.34.1 cannot encode this packing (its `pack_double` switches the
message to `grid_second_order`), so `tools/build_grib1_reduced_row_by_row_fixtures.py`
hand-assembles the BDS to `grib1/data.grid_second_order_row_by_row.def` and
splices it onto the source's IS, PDS and GDS:

- the source field, as decoded by eccodes, quantized to 1/16 K
  (`binaryScaleFactor = -4`, `referenceValue = 247`);
- one group per row: the row's minimum as its first-order value, and the
  smallest width that holds the row's residuals (4 to 9 bits);
- every eighth row from row 3 flattened to its minimum, so those groups are
  zero-width runs.

The second file is the same octets with `boustrophedonicOrdering` (octet 14,
0x04) set. **eccodes ignores that bit for this packing**: its
`data.grid_second_order_row_by_row.def` is the one second-order data definition
with no `data_apply_boustrophedonic` wrapper. Flipping the same bit on
`hand_second_order_row_by_row.grib1` leaves 2.34.1's `grib_get_data` output
byte-identical too, which is what the regular-grid test in
`decode_second_order_classic.rs` holds the reader to.

Both `_expected.json` files are the pinned `grib_get_data` decode of their own
file: count, statistics, and four sampled points from every row. The builder
also asserts that decode matches the field it packed at all 6114 points to
1e-6, so the section is the layout eccodes reads. `jPointsAreConsecutive` stays
0 on purpose: eccodes' unpack takes its row count from `Ni` when that flag is
set, and a reduced grid's `Ni` is missing, so eccodes is no oracle for a
flagged reduced message.

## `j_consecutive_latlon.grib1`

The only fixture in the corpus that sets `jPointsAreConsecutive` (GDS octet 28,
bit 3) — the flag that says a message stores meridians rather than parallels.
Without one, `decode_message_raster` could hand back a transposed field and
every test still passed (#542).

Built by `tools/build_grib1_j_consecutive_fixture.py` from the eccodes 2.34.1
`regular_ll_sfc_grib1.tmpl` sample shrunk to 8 × 5 (60 → 40 °N, 0 → 35 °E, 5°
steps, north-to-south, `grid_simple` at 16 bits, 188 bytes). The field is the
ramp `10·j + i`, written in stored order (`i` outer, `j` inner), so every one
of the 40 points names its own position and a single misplaced value fails an
assertion. `Ni ≠ Nj` on purpose: on a square grid a transposed raster is still
the right length and only the values give it away.

Encoded with the `eccodes` PyPI wheel (2.48) because setting the values array
needs `codes_set_values`; **verified with the pinned 2.34.1**, whose
`regular_ll` geoiterator does honor the flag — it walks the message column by
column, so `grib_get_data` is a valid value oracle here. The builder asserts
that rather than assuming it: it re-reads all eight metadata keys and checks
that the first `Nj` stored points share one longitude and step in latitude, so
a toolchain that stopped honoring the bit fails the build instead of quietly
producing a row-major file with a flag on it. The inherited PDS (ECMWF
geopotential) does not describe this synthetic field; only the decode path is
under test. eccodes and its samples are released under the Apache 2.0 license.

The sibling case — boustrophedonic ordering *combined* with j-consecutive, where
the reversed run is a meridian of `Nj` rather than a parallel of `Ni` — is
pinned by `tests/decode_j_consecutive.rs`, which sets the same bit on
`ecmwf_spd3_boust_msg0.grib1` in memory. That is a one-bit edit to a 55 kB file,
so it is applied in the test rather than committed a second time; the test's
doc comment records the `grib_get_data` run that made eccodes 2.34.1 the oracle
for it.

## `ensemble_member_ecmwf.grib1`, `ensemble_member_ncep.grib1` and `ensemble_member.eccodes.ref.json` (#1793)

FM 92 GRIB1 has no octet for the ensemble member, so a center writes it in its
own PDS extension from octet 41. These hold the two extensions the reader
reads it from, with members and the near misses beside them. Not real
products: every message is `j_consecutive_latlon.grib1` (above) with its PDS
extension rewritten by the pinned eccodes 2.34.1 `grib_set`, through
`tools/build_grib1_ensemble_member_fixtures.py`, so the grid and the packed
values are that fixture's. Two messages then have one octet patched by hand,
to put another center's number on an extension eccodes wrote.

`ensemble_member_ecmwf.grib1` (9,068 bytes, 31 messages), ECMWF local
definitions. Octet 41 is the definition and 43 the MARS type; the
perturbation number is from octet 50, one octet or two, and the ensemble size
where the definition puts it (octet 51, or 56 for definition 15, 63 for 16,
81 for 23). By message, local definition 1 unless named: 0 `pf` 7 of 50; 1
`cf` 0 of 50; 2 `em` of 50; 3 `es` of 50; 4 `an`, 0 of 0, as committed; 5
`pf` 7 with an ensemble size of 0; 6 definition 36, `pf` 3 of 25; 7 center 80
(Rome) with sub-center 98, `pf` 7 of 50; 8 message 7 with its sub-center (PDS
octet 26) patched to 0; 9 definition 14, `pf` 4 of 50; 10 definition 40, `pf`
5 of 50; 11 definition 40, `pf` 5 with a size of 0; 12 definition 50, `pf` 6 of
50; 13 definition 16, `pf` 9 of 51; 14 definition 16, `pf` 300 of 400; 15
definition 23, `pf` 11 of 25; 16 definition 15, `pf` 8 with a size of 0; 17
definition 30, `pf` 2 with a size of 0; 18 definition 30, `es` of 50; 19
definition 13 (wave spectra), 7 of 50; 20 definition 19 (extreme forecast
index), `efi` number 10 of 50; 21 the `em` of 50 of `tp` (parameter 228); 22
definition 16, `pf` 9 with a size of 0; 23 definition 23, `pf` 11 with a size
of 0; 24 definition 40, `em` of 50; 25 definition 14, `em` of 50; 26 definition
218, `pf` 3 with a size of 0; 27 definition 244, `pf` 4 of 50; 28 definition
244, `pf` 4 with a size of 0; 29 definition 245, `pf` 5 of 50; 30 definition
19, `sot` (shift of tails) number 10 of 50.

`ensemble_member_ncep.grib1` (1,448 bytes, 8 messages), center 7 with
sub-center 2, table 2 temperature, the ON388 Appendix C ensemble extension
(octet 41 application 1, 42 type, 43 identification number, 44 product, 45
smoothing 255) as eccodes writes it, a 45-octet PDS: 0 type 1 identification
1 (the high-resolution control); 1 type 1 identification 2 (the
low-resolution control); 2 type 2 identification 1 (`n1`); 3 type 3
identification 1 (`p1`); 4 type 3 identification 5 (`p5`); 5 type 5 product 2
(the whole ensemble's weighted mean); 6 type 4 (a cluster); 7 message 4 with
its center (PDS octet 5) patched to 74 (UKMO), which eccodes has no local
definition for.

`ensemble_member.eccodes.ref.json` is what eccodes reads from each message
(`null` where it defines no such key). For ECMWF: the pinned 2.34.1's
`localDefinitionNumber`, `marsType`, `number`, `numberOfForecastsInEnsemble`
and `productDefinitionTemplateNumber` (`grib_get -f`), and under `wheel` the
`number` and `productDefinitionTemplateNumber` of the `eccodes` PyPI wheel
(2.48.0). For NCEP: `type`, `identificationNumber` and `productIdentifier`.
The `.eccodes.ref.json` metadata snapshots beside the two files stay on the
pin. `tests/ensemble_member.rs` holds the reader to it:

- **ECMWF: the value oracle is the wheel, not the pin.** eccodes maps a
  member to GRIB2 template 4.1 or 4.11, and the member is then its `number`.
  The pin does that only in definitions 1, 15, 18, 26, 30, 36 and 218. ECC-1954,
  in eccodes 2.39.0 (after the pin), adds a rule at the end of
  `grib1/section.1.def`: any local definition with a perturbation number and
  an ensemble size above 0 is a member (4.1, or 4.11 for an interval). So
  for messages 9, 10, 12, 13, 14, 15, 24, 25, 27, 29 and 30 the pin says
  template 0 and the wheel says 1. The test asserts both lists, so a rebuild with another
  eccodes shows. eccodes reads a `number` from every local definition 1
  message, 0 for an analysis (message 4, and every other committed ECMWF
  fixture) and 7 for message 5. Those are of no ensemble and have no member.
- **Known divergences from the wheel**, each on purpose:
  - Message 14's number, 300, does not fit `ensemble_member`'s `u8`, so it
    has none where eccodes reads member 300. It is a member; the field cannot
    hold it.
  - Message 21 is the ensemble mean of `tp`. eccodes maps `em` to template
    4.2, then (ECC-457) turns it into 4.8 for a parameter it converts as an
    accumulation, and ECC-1954 turns that into 4.11, a member. The MARS type
    says it is the mean, and the mean of `2t` (message 2) is no member in
    eccodes either, so it has none here.
  - Messages 24 and 25 are the ensemble mean in definitions 40 and 14.
    eccodes looks at the MARS type only in definitions 1, 30, 36 and 192, so
    in the others ECC-1954 makes any type with an ensemble size a member. A
    mean or standard deviation is no perturbed member, so the reader gives
    `em` and `es` none in every definition, as for message 21. That includes
    15, 18, 26 and 218, which eccodes maps to a member whatever the type.
  - Message 30 is definition 19 with MARS type `sot`, the shift of tails.
    eccodes maps it to template 4.1, but its `number` is a quantile, as for
    `efi` (message 20, which eccodes reads no member from), so it has none.
- **Definitions read and not read**, from every `grib1/local.98.*.def` in
  eccodes, not only those `localDefinitionNumber.98.table` lists (it omits
  218, 244 and 245, which eccodes still reads). The reader reads definitions
  1, 12, 14, 15, 16, 17, 18, 23, 26, 27, 28, 30, 31, 36, 37, 40, 49, 50, 218,
  244 and 245, each at its own octets; 15, 18, 26, 30 and 218 are a member at
  any ensemble size, as eccodes maps them. It reads no member from 13 (wave
  spectra, which eccodes maps to templates 4.99 and 4.100 whatever they
  hold), 19 (the extreme forecast index and shift of tails, whose `number` is
  a quantile), or 192 (several local definitions in one, whose offsets depend
  on what comes first). 4 and 29 carry a number but no ensemble size, and 7
  and 21 a size but no number, so eccodes maps none of them to a member
  either. No other definition carries a perturbation number.
- **NCEP.** eccodes 2.34.1, and the 2.48 wheel, define no `number` for NCEP's
  extension. It is the oracle for the octets (`type`, `identificationNumber`).
  When an extension is NCEP's ensemble one follows ON388 Appendix C and
  eccodes' `grib1/local.7.def`: center 7 with octet 41 set to 1. The member
  follows NCEP's own GRIB1 to GRIB2 converter, cnvgrib (`pds2pdtens.F90` in
  NCEPLIBS-grib_util), as template 4.1's perturbation number: 0 for a control,
  the identification number for types 2 and 3, and no member template for
  types 4 and 5. cnvgrib decides by sub-center 2 instead, NCEP's ensemble
  products. An `n1`/`p1` pair has one number, as in GRIB2.

eccodes and its samples are released under the Apache 2.0 license.

## `hand_matrix_of_values.grib1`

A hand-assembled `grid_simple_matrix` message with `matrixOfValues = 1` — a true
`NR×NC` matrix at every grid point. **eccodes 2.34.1 can neither encode nor
decode this variant**: `grib_set packingType=grid_simple_matrix` only ever
produces the `matrixOfValues = 0` form, and feeding it a real matrix message
makes the `data_g1secondary_bitmap` accessor abort (`m <= secondary_len`
assertion). So there is no `grib_get_data` oracle; the decoder is validated
against eccodes' `grib1/data.grid_simple_matrix.def` + `DataG1SecondaryBitmap` /
`data_apply_bitmap` accessor sources and a hand-computed expectation.

Construction (a small Python builder; IS/PDS/GDS reused from the eccodes
`regular_ll_sfc_grib1.tmpl` sample shrunk to 16×31 = 496 points):

- Section 1 (PDS) `section1Flags` set to `0xC0` (GDS + BMS present).
- A primary BMS marking all 496 grid points present.
- BDS section 4, `grid_simple_matrix`, octet-4 flag `0x10`
  (`additionalFlagPresent`), `bitsPerValue = 8`, `referenceValue = 0`,
  `binaryScaleFactor = 0`, `decimalScaleFactor = 0`.
- `octetAtWichPackedDataBegins` (octets 12–13) = `N` = 496 (number of present
  grid points); `extendedFlag` (octet 14) = `0x0C`
  (`matrixOfValues | secondaryBitmapPresent`); `NR = 1`, `NC = 2` (datum size 2);
  `NC1 = NC2 = 0` (no coordinate coefficients).
- Secondary bitmaps: `N · NR·NC = 992` bits, all set (every matrix cell present).
- Coded values: 992 simple-packed 8-bit integers, value `k = k % 256`.

With nothing masked and `R/E/D = 0`, decoded matrix value at flat index `k`
equals `k % 256` — exactly hand-computable. The bitmap-masked code paths
(absent grid points, clear secondary bits) are covered by unit tests on
`expand_matrix` in `src/packing/matrix.rs`.

## `spectral_complex_t63.grib1`

Copied verbatim from eccodes 2.34.1's own sample set
(`/usr/share/eccodes/samples/sh_sfc_grib1.tmpl`), which ECMWF ships under the
Apache License 2.0. A real spherical-harmonic temperature field:

- GDS data representation type 50 (spherical harmonics), triangular truncation
  `J = K = M = 63`, `representationType = 1` (associated Legendre),
  `representationMode = 2`.
- BDS `packingType = spectral_complex`, `bitsPerValue = 16`, sub-truncation
  `JS = KS = MS = 20`, Laplacian `P = 2000` (operator `(n(n+1))^2.0`).
- 4160 stored values = `(63+1)·(63+2)` — 2080 complex coefficients.

### `spectral_complex_t63.eccodes.ref.txt`

The 4160 coefficients as eccodes decodes them, one per line. Note that
`grib_get_data` on a spectral message prints a bare `Value` column with **no**
latitude/longitude: eccodes decodes the packing but does not synthesize a grid,
so this is a coefficient oracle, not a gridded one. Regenerate with:

```sh
grib_get_data spectral_complex_t63.grib1 | tail -n +2 \
  > spectral_complex_t63.eccodes.ref.txt
```

## `spectral_simple_t63.grib1`

The same field, re-encoded by eccodes 2.34.1 as the *other* spectral packing:

```sh
grib_set -s packingType=spectral_simple sh_sfc_grib1.tmpl spectral_simple_t63.grib1
```

Same T63 truncation and 4160 coefficients, but no sub-truncation and no
Laplacian: the array is plain simple packing, except the real part of the
`(0, 0)` coefficient, which the header carries as a bare IBM float.

`spectral_simple_t63.eccodes.ref.txt` is its coefficient oracle, generated the
same way as the complex one. Note `values[1]` — the imaginary part of `(0, 0)` —
decodes to ~9.5e-06 rather than 0: it is genuinely stored in the packed stream
and eccodes does not force it to zero here (unlike complex packing, which does).

### `spectral_render_t63.oracle.txt`

The inverse-spherical-harmonic-transform oracle for the GRIB1 T63 field (#303),
generated by `tools/build_grib2_spectral_render_oracle.py` alongside the GRIB2
one. eccodes cannot synthesize a grid from spectral coefficients, so — like the
GRIB2 render oracle — this is computed directly from ECMWF's definitive spectral
definition, taking `spectral_simple_t63.eccodes.ref.txt` above as input, on the
fixed 5° regular lat/lon grid (37 lats × 72 lons). See the GRIB2 crate's
`tests/fixtures/NOTICE.md` for the formula and the pyshtools cross-check.
Regenerate with `python3 tools/build_grib2_spectral_render_oracle.py` (needs
numpy).

## `spectral_simple_t383.grib1` and its truncation oracle (#637)

The GRIB1 twin of the GRIB2 crate's `spectral_simple_t383.grib2`, built by the
same script (`tools/build_spectral_truncation_oracle.py`) from
`spectral_simple_t63.grib1` above with the eccodes **Python wheel** (2.48.0):
`J = K = M = 383`, `bitsPerValue = 8`, the same seeded synthetic coefficients.
Its oracle `spectral_simple_t383.truncation.oracle.json` is pyshtools 4.14.1
over the coefficients the **pinned CLI eccodes 2.34.1** decodes from this file:
the map band-limited to T359 on the 5° grid, and the full T383 and T359 sums at
twelve points. See the GRIB2 crate's `tests/fixtures/NOTICE.md` for the
coefficient mapping and how it is checked. The two editions decode to the same
coefficients, so the two oracle files differ only in the fixture name they
record.

Its `.eccodes.ref.json` metadata snapshot is the pinned 2.34.1, written by
`tools/regenerate-eccodes-snapshots.py` like every other fixture's.

## `code_tables.eccodes.ref.json` and `code_tables.on388.ref.json` (#869)

The oracles `tests/code_tables.rs` holds GRIB1 Code Tables 3 (level types),
4 (time units) and 5 (time-range indicators) to. Both are written by
`tools/gen_grib1_code_table_snapshot.py`; regenerate with
`python3 tools/gen_grib1_code_table_snapshot.py` (needs the pinned eccodes and
network access).

`code_tables.eccodes.ref.json` is what the **pinned CLI eccodes 2.34.1**
decodes, not a parse of its `.table` files: the script stamps
`/usr/share/eccodes/samples/GRIB1.tmpl` with each code 0-255 in PDS octets 10,
18 and 21, for centers 74 (no local tables, so the master tables), 7 (NCEP),
34 (JMA), 98 (ECMWF) and 78 (DWD, added in #876 for its local Table 5), and
records the title `grib_dump -O` prints for each named code. So the oracle includes which file eccodes selects as well as what
the row says: `grib1/section.1.def` reads Tables 3 and 5 from
`grib1/local/<centre>/` before the master table, and Table 4 from the master
only. Two things it shows about eccodes, both handled in the test:

- eccodes' codetable reader treats a parenthesized group as units and stops the
  title there, so level type 4 decodes as `0 deg (C)` without "isotherm level".
  The test accepts ON388's wording for a WMO code as well as eccodes', so the
  label is still held.
- eccodes 2.34.1 ships no NCEP (`kwbc`) Table 3, so it decodes a center-7
  message exactly as a center-74 one. The test asserts that, so an eccodes that
  adds the table fails it.

`code_tables.on388.ref.json` is NCEP Office Note 388, Table 3 and 3a, parsed
from <https://www.nco.ncep.noaa.gov/pmb/docs/on388/table3.html> on 2026-10-04
(a NOAA publication, public domain): each assigned code's meaning and the
octet 11-12 contents column. It is the only source for NCEP's local level types
(126 and 204-254) and the second, independent transcription of the WMO codes.

Its `"5"` entry is ON388 Table 5, the time-range indicators, parsed from
<https://www.nco.ncep.noaa.gov/pmb/docs/on388/table5.html> on 2026-11-01 by the
same script (#1554): each assigned code's meaning, with the reserved ranges
left out. eccodes 2.34.1 ships no NCEP (`kwbc`) Table 5 either, so ON388 is the
oracle for NCEP's local codes 128-140, and the test holds its WMO codes (0-7,
10, 51, 113-119 and 123-125) to the same set eccodes' master table names.
Regenerating on that date left the Table 3 entries and
`code_tables.eccodes.ref.json` byte-identical.

**Known divergence from ON388: level type 141.** ON388 gives the top of this
mixed-precision layer in hPa. WMO's Code Table 3, as eccodes transcribes it,
gives it in kPa, with the bottom as 1100 hPa minus the pressure. The crate
follows WMO and shows the top as octet 11 × 10 hPa; one octet of hPa could not
reach below 255 hPa, which defeats a mixed-precision layer.

**Known divergence from eccodes: a layer bound of 255 (#2364, ADR 0024).**
eccodes 2.34.1 marks each layer octet `can_be_missing`
(`grib1/section.1.def`, lines 80-81), so it reads any bound of 0xFF as
MISSING. Reproduced on a copy of `j_consecutive_latlon.grib1`:
`grib_set -s centre=7,indicatorOfTypeOfLevel=116,topLevel=255,bottomLevel=0`
then `grib_get -p topLevel,bottomLevel,levels` prints `MISSING 0 MISSING-0`,
and every layer type reads the same. Code Table 3 and ON388 make 255 a value
for most layer bounds: NCEP's type 116 at 255 to 0 is its most unstable
parcel layer, 255 hPa above the ground, in every NAM and GFS-era GRIB1 file.
The crate reads a layer as missing only when both bounds are 0xFF, or one is
where 255 is no value that bound can take (both bounds of 101, 108 and 120,
and 141's top). `a_level_coded_missing_reads_as_its_level_type` in
`src/reader.rs` and `a_grib1_layer_bound_of_255_that_can_be_255_is_a_value`
in `crates/fieldglass/tests/message_groups.rs` hold it. A single value of
0xFFFF is MISSING in both.

## `../other_edition/regular_latlon_surface.grib2`

A byte-for-byte copy of `fieldglass-grib2`'s fixture of the same name, sourced
verbatim from the public ECMWF eccodes test data corpus
(<https://sites.ecmwf.int/repository/eccodes/test-data/data/regular_latlon_surface.grib2>):
one message of 2-metre temperature on a 16×31 regular lat/lon grid, simple
packing. eccodes and its test data are released under the Apache 2.0 license.
`tests/byte_source.rs` puts it between GRIB1 messages, where the scan has to
step over it. It is copied rather than read from the sibling crate so that the
published `fieldglass-grib1` carries every file its tests read (#926). It sits
in `tests/other_edition/`, outside this directory, so neither the fixture sweeps
nor the napi display golden's corpus walk count it as a GRIB1 fixture.

## `spectral_{complex,simple}_t63_data_{long,short}.grib1` (#2062)

Byte edits of `spectral_complex_t63.grib1` and `spectral_simple_t63.grib1`
above, made by `tools/build_spectral_count_fixtures.py`, so they carry the
same ECMWF sample data under the same Apache License 2.0. Each grows or cuts
the data section by eight octets at its end (zero octets when it grows; eight
keeps the section's length even) and moves the section's length and the
indicator's total length with it. Nothing else changes.

GRIB1 states no value count for a spectral field: the data section's length is
the only one, and the truncation `J` is what lays the coefficients out. So a
`_long` section is read by `J`, and the reader says the eight octets past it
were not read (`SpectralCoefficients::counts_disagree`,
`Grib1Reader::spectral_counts_disagree`). A `_short` section is refused. The
one octet that pads a section to an even length (`spectral_simple_t63.grib1`
carries one) is not a surplus.

**Known divergences from eccodes 2.34.1**, which derives `numberOfCodedValues`
from the section's length:

- `spectral_simple_t63_data_long.grib1`: eccodes counts 4164 values and errors
  "wrong number of components for spherical harmonics 4160 != 4164". Its value
  oracle is the source fixture's eccodes values, which the edit did not touch,
  copied from the source's snapshot to
  `spectral_simple_t63_data_long_expected.json` by the same script.
- `spectral_simple_t63_data_short.grib1`: eccodes counts 4156 and errors the
  same way. fieldglass refuses it too.
- `spectral_complex_t63_data_short.grib1`: eccodes reads past the end of the
  section and reports the source's values. fieldglass refuses a section too
  short for its truncation rather than read past it.

`spectral_complex_t63_data_long.grib1` eccodes decodes as the source. The
eccodes 2.48.0 wheel agrees with the pin on all four except the two simple
ones, where it returns 4164 and 4156 values rather than erroring. Their
`.eccodes.ref.json` snapshots are from `tools/regenerate-eccodes-snapshots.py`;
the three divergences are in `NO_VALUE_CHECK` in `tests/eccodes_reference.rs`.
