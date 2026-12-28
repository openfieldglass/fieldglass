# Test fixture provenance

## `rotated_latlon_surface.grib2`

Copied verbatim from the eccodes distribution's encoding samples
(`samples/rotated_ll_sfc_grib2.tmpl`). Single message, GDS template **3.1**
(rotated latitude/longitude) on a 16×31 grid with a rotated southern pole,
center 98 (ECMWF). A constant 2-m temperature field (DRS 5.0, bitsPerValue 0).
eccodes and its samples are released under the Apache 2.0 license.

## `polar_stereographic_surface.grib2`

Copied verbatim from the eccodes distribution's encoding samples
(`samples/polar_stereographic_sfc_grib2.tmpl`). Single message, GDS template
**3.20** (polar stereographic) on a 16×31 grid, center 98 (ECMWF). A constant
field (DRS 5.0, bitsPerValue 0). eccodes and its samples are released under
the Apache 2.0 license.

## `reduced_gaussian_pressure_level.grib2`

Sourced from the public ECMWF eccodes test data corpus
(<https://get.ecmwf.int/test-data/eccodes/data/>). Single message, GDS
template **3.40** (Gaussian latitude/longitude — reduced variant), center 98
(ECMWF), reference time 2008-02-06T12:00:00Z. eccodes is released under the
Apache 2.0 license; the test data is bundled with the eccodes distribution.

## `gfs_c255_latlon.grib2`

Sourced from the public ECMWF eccodes test data corpus as `gfs.c255.grib2`
(<https://get.ecmwf.int/test-data/eccodes/data/gfs.c255.grib2>). Single
message of NCEP GFS output, GDS template **3.0** (regular latitude/longitude),
0.5° global grid (10512 points). NOAA NCEP-produced GRIB2 data is U.S.
government work and in the public domain; the eccodes corpus redistribution
is under Apache 2.0.

## `regular_latlon_surface.grib2`

Sourced verbatim from the public ECMWF eccodes test data corpus
(<https://sites.ecmwf.int/repository/eccodes/test-data/data/regular_latlon_surface.grib2>).
Single message of 2-metre temperature on a coarse 16×31 regular lat/lon
grid, GDS template **3.0**, PDS template **4.0**, **DRS template 5.0
(simple packing)**, R ≈ 270 K. Used by the §5–§7 decode tests as a
small, fully simple-packed end-to-end fixture (gfs_c255 uses complex
packing 5.3, eta_lambert / reduced_gaussian use 5.0 but at larger
grids). eccodes is released under the Apache 2.0 license.

## `eta_lambert_msg0.grib2`

First GRIB2 message extracted from `eta.grb` in the
[`pygrib` sample-data corpus](https://github.com/jswhit/pygrib/tree/master/sampledata)
(`https://raw.githubusercontent.com/jswhit/pygrib/master/sampledata/eta.grb`).
NOAA Eta-model output (NAM predecessor), GDS template **3.30** (Lambert
Conformal), 12-km CONUS grid. NOAA Eta is U.S. government work in the public
domain; pygrib redistributes the file under its 3-Clause BSD license. Only
the first message is retained to keep the fixture small (10 KB vs. 920 KB
for the original multi-message file).

## `hrrr_complex_spd_lambert.grib2`

Real NOAA/NCEP HRRR surface-temperature message, fetched from the public
`noaa-hrrr-bdp-pds` AWS Open Data bucket
(`hrrr.<date>/conus/hrrr.t00z.wrfsfcf00.grib2`, the `TMP:surface` field
extracted by byte range). GDS template **3.30** (Lambert Conformal), a 1799×1059
3-km CONUS grid (1,905,141 points), DRS template **5.3**
(`grid_complex_spatial_differencing`) with `orderOfSpatialDifferencing = 2`.
This is the packing/grid combination NCEP ships for HRRR and NAM today — both
moved off JPEG 2000 to complex packing — so it is the real counterpart to the
re-encoded 5.3 fixtures and the first real order-2 case on a Lambert grid. NOAA
NCEP output is U.S. government work in the public domain.
`hrrr_complex_spd_lambert_expected.json` is its eccodes 2.34.1 value+§5 oracle.

## `../validator_fixtures/hrrr_ltng_f01_f48.grib2`

Real NOAA/NCEP HRRR output (#2267), built by
`tools/build_grib2_budget_subset_fixtures.py` from the public
`noaa-hrrr-bdp-pds` AWS Open Data bucket: the `LTNG:entire atmosphere`
(lightning threat) record of each of
`hrrr.20261209/conus/hrrr.t00z.wrfsfcf01.grib2` to `...f48.grib2`, cut by
byte range from the `.idx` sidecar and joined unmodified, in forecast order.
48 messages on the 1799×1059 3-km CONUS Lambert grid (1,905,141 points),
204,792 bytes. 36 are constant fields, simple packing (5.0) at 0 bits a
value in 188 bytes; the other 12 (entries 12, 24, 32, 34, 35, 36 and 42 to
47) hold data in complex packing with spatial differencing (5.3). The
constant fields state 68,585,076 points, more than the file's validation
budget of 67,108,864, so before constant fields were counted at nothing the
validator stopped at entry 35 and never decoded the last eight fields of
data. eccodes 2.34.1 reads all 48 (`grib_ls`, exit 0). NOAA NCEP output is
U.S. government work in the public domain.

## `../validator_fixtures/gfs_cicep_f000_f099.grib2`

Real NOAA/NCEP GFS output (#2314), built by
`tools/build_grib2_budget_subset_fixtures.py` from the public
`noaa-gfs-bdp-pds` AWS Open Data bucket: the `CICEP:surface` (categorical
ice pellets) record of each of
`gfs.20261209/00/atmos/gfs.t00z.pgrb2.0p25.f000` to `...f099` (the analysis,
then hours 1 to 99), cut by byte range from the `.idx` sidecar and joined
unmodified, in forecast order. 100 messages on the 0.25 degree global grid
(1440 x 721, 1,038,240 points), 23,267 bytes. 12 are constant fields, simple
packing (5.0) at 0 bits a value; the other 88 are complex packing with
spatial differencing (5.3) of 1 to 30 groups, 20 of them one group 0 bits
wide (a field of no ice pellets). The 88 state 91,365,120 points, more than
the file's validation budget of 67,108,864, so before complex fields were
checked by their groups the validator stopped at entry 75 and left the last
25 fields unchecked. eccodes 2.34.1 reads all 100 (`grib_ls`, exit 0). NOAA
NCEP output is U.S. government work in the public domain.

## `rap_jpeg2000_lambert.grib2`

Real NOAA/NCEP RAP surface-temperature message, promoted from the operational
corpus fetched by `tools/fetch_samples.sh` (the `noaa-rap-pds` AWS Open Data
bucket, `rap.<date>/rap.t<cycle>z.awp130pgrbf00.grib2`, the `TMP:surface` field
extracted by byte range; this copy is the 2026-07-01T00Z cycle). GDS template
**3.30** (Lambert Conformal) on a 451×337 13-km CONUS grid (151,987 points),
DRS template **5.40** (`grid_jpeg`, `typeOfCompressionUsed = 0` — lossless) at
10 bits per value.

The synthetic fixtures cover JPEG 2000 on a regular lat/lon grid and other
packings on Lambert; this is the first real producer shipping the *combination*,
which is what RAP emits operationally. NOAA NCEP output is U.S. government work
in the public domain.
`rap_jpeg2000_lambert_expected.json` is its eccodes 2.34.1 value+§5 oracle,
generated by `tools/build_real_fixture_oracle.py`.

## `ecmwf_ccsds_latlon.grib2`

Real ECMWF open-data IFS 2-metre-temperature message, fetched from the public
ECMWF open-data endpoint (<https://data.ecmwf.int/forecasts/>, the `2t` step-0
field extracted by byte range from the `.index` sidecar). GDS template **3.0**
(regular latitude/longitude), a 1440×721 0.25° global grid (1,038,240 points),
DRS template **5.42** (`grid_ccsds` / libaec). This is the packing ECMWF ships
for all gridded open data (IFS cycle 48r1 onward), so it confirms the pure-Rust
AEC decoder handles a real ECMWF codestream rather than only re-encoded
fixtures. ECMWF real-time open data is published under CC-BY-4.0 (attribution:
"Generated using Copernicus/ECMWF open data").
`ecmwf_ccsds_latlon_expected.json` is its eccodes 2.34.1 value+§5 oracle.

## `ieee32_regular_latlon.grib2` / `ieee64_regular_latlon.grib2` (+ `ieee64_regular_latlon_expected.json`)

`regular_latlon_surface.grib2` re-encoded by eccodes 2.34.1 into the IEEE
floating-point packing (DRS template **5.4**, `grid_ieee`), at both precisions:

```
grib_set -s packingType=grid_ieee,precision=1 regular_latlon_surface.grib2 ieee32_regular_latlon.grib2
grib_set -s packingType=grid_ieee,precision=2 regular_latlon_surface.grib2 ieee64_regular_latlon.grib2
```

Template 5.4 stores each value verbatim as a big-endian IEEE float (precision
1 → 32-bit, 2 → 64-bit) with no reference/binary/decimal-scale transform.
Because the source field was already quantized by simple packing to values
that are f32-exact, the 32-bit and 64-bit fixtures decode to byte-identical
fields — both are kept so the test exercises the f32 and f64 read paths.
`ieee64_regular_latlon_expected.json` is the `grib_get_data` oracle (count,
min/max/mean, anchored samples); decode tolerance is recorded in the file.
eccodes returns `GRIB_NOT_IMPLEMENTED` for precision 3 (128-bit), and so do
we. See eccodes `grib2/template.5.4.def` + `grib_accessor_class_data_raw_packing`.

## §5 packing fixtures and eccodes oracles

These cover the §5 Data Representation templates exercised by the GRIB2 decode
work. 5.2 (`grid_complex`) decodes today and `complex_regular_latlon.grib2` is
its decode regression fixture (`tests/decode_complex.rs`); the rest are staged
for their decode implementations and are listed as ❌ in the
[GRIB2 packing modes](../../../../README.md#grib2-packing-modes) table. Each
was produced by re-encoding an already-bundled fixture with eccodes 2.34.1
`grib_set`, so reproduction is deterministic and no new upstream file is added
(the source files' provenance/licenses are documented above). Each fixture
ships two oracles, both generated with eccodes 2.34.1:

- `<name>.grib2.eccodes.ref.json` — curated §0–§6 metadata snapshot from
  `tools/regenerate-eccodes-snapshots.py` (the shared `eccodes_reference.rs`
  harness; metadata + §5 template number cross-check green).
- `<name>_expected.json` — the **decode target**: `grib_get_data` value stats
  (count, missing, min/max/mean, anchored samples, absolute tolerance) plus a
  `section5` block capturing every §5 packing parameter eccodes reports
  (group counts/widths/lengths, spatial-differencing order, codec flags, …).
  This is the ground truth the decoders validate against without needing
  eccodes in the sandbox.

| Fixture | DRS template | `packingType` | Issue |
|---|---|---|---|
| `complex_regular_latlon.grib2` | 5.2 | `grid_complex` | decodes today (#107); decode regression fixture |
| `complex_spd2_regular_latlon.grib2` | 5.3 (2nd-order) | `grid_complex_spatial_differencing` | #109 |
| `gfs_c255_latlon.grib2` (existing) | 5.3 (1st-order) | `grid_complex_spatial_differencing` | #109 |
| `jpeg2000_regular_latlon.grib2` | 5.40 | `grid_jpeg` | #116 |
| `png_eta_lambert.grib2` | 5.41 | `grid_png` | #118 |
| `ccsds_regular_latlon.grib2` | 5.42 (16-bit) | `grid_ccsds` | #117 |
| `ccsds_regular_latlon_8bit.grib2` | 5.42 (8-bit) | `grid_ccsds` | #117 |
| `ccsds_regular_latlon_24bit.grib2` | 5.42 (24-bit) | `grid_ccsds` | #117 |

```
# 5.2 complex (group-split, no differencing)
grib_set -s packingType=grid_complex regular_latlon_surface.grib2 complex_regular_latlon.grib2
# 5.3 complex + 2nd-order spatial differencing (order-1 is the real gfs_c255 below)
grib_set -s packingType=grid_complex_spatial_differencing,orderOfSpatialDifferencing=2 \
  regular_latlon_surface.grib2 complex_spd2_regular_latlon.grib2
# 5.40 JPEG 2000 (lossless, typeOfCompressionUsed=0)
grib_set -s packingType=grid_jpeg regular_latlon_surface.grib2 jpeg2000_regular_latlon.grib2
# 5.42 CCSDS / AEC (libaec)
grib_set -s packingType=grid_ccsds regular_latlon_surface.grib2 ccsds_regular_latlon.grib2
# 5.42 CCSDS at 8- and 24-bit sample widths — derived from the 16-bit fixture.
# `-r` forces a real repack (without it, grib_set only relabels §5 and leaves
# the 16-bit §7 stream in place, producing an inconsistent message).
grib_set -r -s bitsPerValue=8  ccsds_regular_latlon.grib2 ccsds_regular_latlon_8bit.grib2
grib_set -r -s bitsPerValue=24 ccsds_regular_latlon.grib2 ccsds_regular_latlon_24bit.grib2
# 5.41 PNG — see note below on the source choice
grib_set -s packingType=grid_png eta_lambert_msg0.grib2 png_eta_lambert.grib2
```

Notes on the choices:

- **1st- vs 2nd-order differencing (#109).** The already-committed
  `gfs_c255_latlon.grib2` is real NCEP GFS data packed as 5.3 with
  `orderOfSpatialDifferencing = 1`; `gfs_c255_latlon_expected.json` is its new
  value+§5 oracle. `complex_spd2_regular_latlon.grib2` supplies the 2nd-order
  case, so the decoder is exercised against both orders.
- **CCSDS bit widths (#117).** The same field is packed at 8, 16, and 24 bits
  so the three fixtures exercise all three AEC option-ID-length code paths
  (`id_len` 3 / 4 / 5). 24-bit is the wide-sample / multi-byte path ECMWF uses
  for many operational fields (ECMWF moved all gridded GRIB2 output to CCSDS in
  IFS cycle 48r1), so it is the most important to pin. All three decode
  byte-for-byte against the eccodes oracle.
- **PNG source (#118).** eccodes' libpng *writer* rejects the small
  `regular_latlon_surface` field at its native bit depth, and forcing a low
  `bitsPerValue` there clips the value range. `eta_lambert_msg0.grib2` PNG-packs
  at its native 13-bit depth with a full-fidelity round-trip (decoded range
  matches the simple-packed source exactly), so it's the PNG fixture. Grid type
  is irrelevant to the §5/§7 PNG decode path (decode is decoupled from grid
  geometry), so a Lambert grid is fine here.
- **Operational corpus.** The real HRRR (5.3 / Lambert) and ECMWF open-data
  (5.42 / lat-lon) messages documented above are the named-model counterparts to
  these re-encoded fixtures, added under #123 so the "renders real-world files"
  claim is pinned per model, not just per packing. Remaining real-model coverage
  (MRMS, and models still on JPEG 2000) is tracked there and exercised via the
  manual sample corpus (`samples/`, `tools/fetch_samples.sh`) rather than
  committed fixtures.

See eccodes `grib2/template.5.{2,3,40,41,42}.def` and the matching
`grib_accessor_class_data_*` packing classes.

## Complex-packing missing-value / row-by-row fixtures (#217)

Four derived fixtures pin the 5.2 / 5.3 inline missing-value management and
row-by-row group-splitting decode paths. All are deterministic re-encodes or
single-byte patches of already-bundled fixtures (source provenance above), and
each ships the same two eccodes 2.34.1 oracles as the §5 fixtures above.

| Fixture | DRS template | Envelope | Issue |
|---|---|---|---|
| `complex_mvm1_regular_latlon.grib2` | 5.2 | missing-value management 1 (primary) | #217 |
| `complex_spd2_mvm1_regular_latlon.grib2` | 5.3 (2nd-order) | missing-value management 1 | #217 |
| `complex_mvm2_regular_latlon.grib2` | 5.2 | missing-value management 2 (primary + secondary) | #217 |
| `complex_rowbyrow_regular_latlon.grib2` | 5.2 | group-splitting method 0 (row by row) | #217 |

The two management-1 fixtures re-encode `regular_latlon_surface.grib2` with
`grib_filter`, setting 46 of the 496 values to the default `missingValue`
(9999): index 5, the run 40–79, and 130, 131, 260, 388, 495 — a long run (so
the encoder emits whole-missing groups) plus scattered singles (so missing
points are embedded inside normal-width groups):

```
# rules (values elided; the 9999 entries are at the indexes listed above)
set packingType="grid_complex";                       # or grid_complex_spatial_differencing
# set orderOfSpatialDifferencing=2;                   # 5.3 fixture only
set values={ ... };
write "complex_mvm1_regular_latlon.grib2";
```

eccodes' `grid_complex` encoder detects the missing entries and sets
`missingValueManagementUsed = 1` itself (`DataG22OrderPacking::pack`); it never
emits management 2 or row-by-row splitting, so those two fixtures are
single-byte §5 patches — the sanctioned hand-built-fixture / decode-as-oracle
strategy for envelopes eccodes can decode but not encode:

- `complex_mvm2_regular_latlon.grib2`: `complex_mvm1_regular_latlon.grib2`
  with §5 octet 23 (`missingValueManagementUsed`) patched 1 → 2. eccodes'
  *decode* of the patched message is the oracle: two extra points whose packed
  increment equals the secondary sentinel (`2^width − 2`) become missing
  (48 total), confirming the fixture really exercises the secondary path.
- `complex_rowbyrow_regular_latlon.grib2`: `complex_regular_latlon.grib2`
  with §5 octet 22 (`groupSplittingMethodUsed`) patched 1 → 0. The §7 group
  structure is self-describing, so eccodes decodes the patched message
  identically to the original (verified byte-for-byte via `grib_get_data`);
  the fixture pins that our decoder accepts method 0 rather than erroring.

## Complex-packing NG == 0 constant-field fixtures (#222)

Two derived fixtures pin the `numberOfGroupsOfDataValues == 0` constant-field
decode (eccodes ECC-2095): every point equals the §5 reference value verbatim,
with no `2^E · 10^-D` transform and nothing read from §7.

| Fixture | DRS template | Envelope | Issue |
|---|---|---|---|
| `complex_ng0_regular_latlon.grib2` | 5.2 | NG = 0 (constant field) | #222 |
| `complex_spd2_ng0_regular_latlon.grib2` | 5.3 (2nd-order) | NG = 0 (constant field) | #222 |

Each is a byte patch of the matching committed fixture
(`complex_regular_latlon.grib2` / `complex_spd2_regular_latlon.grib2`; source
provenance above): §5 octets 32–35 (`numberOfGroupsOfDataValues`) zeroed, §7
truncated to its bare 5-octet header (no group blocks — for 5.3 not even the
spatial-differencing extra descriptors), and the §7 length and §0
`totalLength` recomputed to match. The patch is scripted:
`tools/build_grib2_ng0_fixtures.py` rebuilds both fixtures deterministically
from the committed sources.

**Oracle version caveat:** ECC-2095 shipped in eccodes **2.42.0**, so the
otherwise-pinned 2.34.1 cannot be the value oracle here — it predates the fix
and mis-decodes NG == 0 (for the 5.3 fixture it reads past the truncated §7
and returns garbage without erroring). The `<fixture>_expected.json` value
oracles were therefore decoded with eccodes **2.47.3**
(`codes_get_values`, via the `eccodes` PyPI wheel): all 496 points equal the
reference value 270.466796875 exactly, for both fixtures. The
`.eccodes.ref.json` metadata snapshots remain 2.34.1
(`tools/regenerate-eccodes-snapshots.py`), which reads §0–§6 only and is
unaffected.

## Run-length packing fixtures (#301)

Two hand-built fixtures pin the run-length packing decode (DRS template
**5.200**, `grid_run_length`): runs of quantized level indices resolved through
a level → value table, level 0 marking missing.

| Fixture | DRS template | Exercises | Issue |
|---|---|---|---|
| `runlength_regular_latlon.grib2` | 5.200 (8-bit) | multi-digit base-`range` run, level-0 missing | #301 |
| `runlength_4bit_regular_latlon.grib2` | 5.200 (4-bit) | sub-byte codes, base-10 multi-digit runs, single-point runs, negative decimal scale (raw byte 129 → −1) | #301 |

eccodes 2.34.1 (the pin) **decodes** `grid_run_length` but cannot be coaxed
into **encoding** it from the CLI — its run-length encoder only accepts values
that already fall exactly on a preset level table, which `grib_set` has no way
to establish. So these are hand-built by `tools/build_grib2_runlength_fixtures.py`
(the sanctioned hand-built-fixture / decode-as-oracle path): §0–§4 are reused
verbatim from `regular_latlon_surface.grib2`, and §5/§6/§7/§8 are synthesized —
a template-5.200 §5, a no-bitmap §6 (run-length encodes missing as level 0, so
no §6 bitmap is needed), and a run-length §7. §7 streams are kept a whole number
of bytes, because a real encoder writes `floor(bits/8)` bytes and a partial
trailing code would otherwise be invented on decode.

The `<fixture>_expected.json` value oracles are eccodes **2.34.1**
`grib_get_data` / `grib_get` (count, missing count, min/max/mean over present
points, anchored samples, and the §5 run-length parameters); the builder
asserts eccodes decodes exactly the field it encoded before writing them. The
`.eccodes.ref.json` metadata snapshots are 2.34.1 as usual.

## Log-preprocessing fixtures (#305)

Two fixtures pin the log-preprocessing decode (DRS template **5.61**,
`grid_simple_log_preprocessing`): simple packing of the log-transformed field,
decoded as simple unpacking then `Y = exp(X) − B` with `B` the §5
`preProcessingParameter`.

| Fixture | DRS template | Exercises | Issue |
|---|---|---|---|
| `log_regular_latlon.grib2` | 5.61 | `B = 0` branch (`Y = exp(X)`) | #305 |
| `log_negative_regular_latlon.grib2` | 5.61 | `B ≠ 0` branch (`Y = exp(X) − B`) | #305 |

eccodes 2.34.1 (the pin) both **encodes and decodes** this template, so — like
the CCSDS fixtures — both are eccodes re-encodings of
`regular_latlon_surface.grib2`, built by
`tools/build_grib2_log_preprocessing_fixtures.py`, with eccodes' decode as the
value oracle. `log_regular_latlon.grib2` re-packs the field directly
(`grib_set -r -s packingType=grid_simple_log_preprocessing`); the field is
all-positive, so the encoder chooses `preProcessingParameter = 0`.
`log_negative_regular_latlon.grib2` first shifts the field by −300 K
(`grib_set -s offsetValuesBy=-300`) so it holds non-positive values, which
drives the encoder to a non-zero `preProcessingParameter` and exercises the
subtraction branch.

The `<fixture>_expected.json` value oracles are eccodes 2.34.1 `grib_get_data` /
`grib_get`; because the decode reconstructs values through `exp()`, their
tolerance is `0.01` rather than the linear packings' `0.001`. The
`.eccodes.ref.json` metadata snapshots are 2.34.1 as usual.

The WMO note flags 5.61 as experimental ("not validated … bilateral tests
only"), and there is no known operational producer; a second independent oracle
(e.g. wgrib2) would strengthen the cross-check but was not available in this
environment. The decode is a small, deterministic transform over the
already-validated simple-packing path, and both the eccodes decode and the
closed-form `exp`/`exp − B` arithmetic (see the `ds.rs` unit tests) agree.

## Pre-standard local-template fixtures (#307)

Two local-use (49152+) data-representation templates whose §5/§7 are identical
to a registered image packing, so they decode through the same codec:

| Fixture | DRS template | Decodes via | Oracle | Issue |
|---|---|---|---|---|
| `jpeg2000_local_40000.grib2` | 5.40000 | JPEG 2000 (5.40) | eccodes `grid_jpeg` | #307 |
| `png_local_40010.grib2` | 5.40010 | PNG (5.41) | 5.41 decode of the same §7 | #307 |

Each is the matching committed image fixture with only its §5
data-representation-template number relabeled (octets 10–11), by
`tools/build_grib2_local_template_fixtures.py`; the §7 codestream is untouched.
`jpeg2000_local_40000.grib2` comes from `jpeg2000_regular_latlon.grib2`
(40 → 40000) and `png_local_40010.grib2` from `png_eta_lambert.grib2`
(41 → 40010).

`template.5.40000.def` is literally `include template.5.40.def`, so eccodes
decodes 5.40000 as `grid_jpeg` and is the value oracle (and the
`.eccodes.ref.json` metadata snapshot). **eccodes has no `template.5.40010.def`
and cannot decode that file at all** (it errors with "No final 7777"), which is
the whole point — it is a genuinely exceed-eccodes decode. Its value oracle is
therefore eccodes' decode of the *original* `png_eta_lambert.grib2` (5.41),
whose §7 is byte-identical, and it is excluded from
`tools/regenerate-eccodes-snapshots.py` (see `ECCODES_UNDECODABLE`) since no
eccodes snapshot can be produced.

The ECMWF second-order local templates 5.50001 / 5.50002 (`grid_second_order`)
in the same issue are a separate, larger codec; see the section below.

## Second-order packing fixtures (#307)

Three fixtures pin the second-order (general-extended) packing decode — the
GRIB1 `grid_second_order` codec carried into GRIB2 across templates **5.50002**
(`grid_second_order`) and **5.50001** (`grid_second_order_no_boustrophedonic`).
Unlike run-length or log-preprocessing, eccodes 2.34.1 **can** CLI-encode this
packing, so the fixtures are repacked from `regular_latlon_surface.grib2` by
`tools/build_grib2_second_order_fixtures.py` rather than hand-built:

| Fixture | DRS template | `packingType` | Exercises | Issue |
|---|---|---|---|---|
| `second_order_regular_latlon.grib2` | 5.50002 | `grid_second_order` | common case, `boustrophedonicOrdering = 0`, orderOfSPD = 2 | #307 |
| `second_order_no_boust_regular_latlon.grib2` | 5.50001 | `grid_second_order_SPD2` | no `secondOrderFlags` octet | #307 |
| `second_order_boust_regular_latlon.grib2` | 5.50002 | `grid_second_order` | `boustrophedonicOrdering = 1` (alternating-row) | #307 |

```sh
# 5.50002 grid_second_order (the common case, boustrophedonicOrdering=0)
grib_set -r -s packingType=grid_second_order \
  regular_latlon_surface.grib2 second_order_regular_latlon.grib2
# 5.50001 grid_second_order_no_boustrophedonic (no secondOrderFlags octet)
grib_set -r -s packingType=grid_second_order_no_boustrophedonic \
  regular_latlon_surface.grib2 second_order_no_boust_regular_latlon.grib2
# 5.50002 with boustrophedonicOrdering=1 — flip the flag WITHOUT -r so eccodes
# reverses the odd rows on decode (a pure metadata flip, not a repack).
grib_set -s secondOrderFlags=128 \
  second_order_regular_latlon.grib2 second_order_boust_regular_latlon.grib2
```

Each `<name>_expected.json` carries the **full** eccodes `grib_get_data` decode
(all 496 values, in scan order) plus the §5 parameters and summary stats, so
`tests/decode_second_order.rs` asserts value-for-value agreement. The
boustrophedonic fixture's oracle is eccodes' own decode of the flag-flipped
message: `grib_set` without `-r` only sets the `secondOrderFlags` byte and
leaves the §7 stream in place, so eccodes applies `data_apply_boustrophedonic`
(reverse odd rows) on decode — the exact path Fieldglass must match.

## Second-order packing on a reduced grid (#605)

Second-order packing is ECMWF's, and ECMWF's operational grids are reduced
Gaussian, so the two go together in the wild — but the three fixtures above are
all regular lat/lon, which is why both readers could skip the boustrophedonic
undo whenever the grid had no single column count and nothing noticed. This pair
is the same packing on a reduced N32 Gaussian grid (64 rows running 20 to 128
points wide, 6114 points), repacked from `reduced_gaussian_pressure_level.grib2`
by `tools/build_grib2_second_order_fixtures.py`:

| Fixture | DRS template | `packingType` | Exercises | Issue |
|---|---|---|---|---|
| `second_order_reduced_gaussian.grib2` | 5.50002 | `grid_second_order` | reduced grid, `boustrophedonicOrdering = 0` | #605 |
| `second_order_boust_reduced_gaussian.grib2` | 5.50002 | `grid_second_order` | reduced grid, `boustrophedonicOrdering = 1` (ragged row reversal) | #605 |

```sh
grib_set -r -s packingType=grid_second_order \
  reduced_gaussian_pressure_level.grib2 second_order_reduced_gaussian.grib2
# Setting boustrophedonicOrdering re-encodes the values, so eccodes' own
# (correct) packer writes every odd row backwards. Both files hold one field.
grib_set -r -s boustrophedonicOrdering=1 \
  second_order_reduced_gaussian.grib2 second_order_boust_reduced_gaussian.grib2
```

### eccodes' *decode* is not the oracle here

`DataApplyBoustrophedonic::unpack` takes a separate branch when the message has
a `pl` key. That branch walks down from `start + pl[j]` with a post-decrement,
where the uniform branch uses `start + numberOfColumns - 1` and `+ 1` on the way
out — the `- 1` is simply missing. Every odd row therefore lands one slot to the
right, its first slot keeps the `calloc`'d zero, and the last odd row writes one
element past the end of the value buffer. Measured on this fixture: **3028 of
6114 points** are misplaced, and eccodes reports a field minimum of `0` where the
field is `235.01` at its coldest. The same in 2.34.1 and in the 2.48.0 PyPI
wheel, so this is not the pin — it is upstream, still present at the time of
writing, and the GRIB1 equivalent (a 64-row grid, whose last row is odd)
segfaults outright.

`pack_double` has the pre-decrement and is correct, which is what makes the
fixture buildable: eccodes is asked to **write** the boustrophedonic form, and
the expected values are taken from the forward-stored sibling, which it decodes
correctly. Verified independently by encoding a `0..n-1` ramp through
`codes_set_values` on such a message and reading `codedValues` back: odd rows
come out reversed within their own row, and undoing that reproduces the ramp
exactly (max error 0.0).

Consequently `second_order_boust_reduced_gaussian.grib2` is on `NO_VALUE_CHECK`
in `tests/eccodes_reference.rs` — its metadata snapshot is still compared, only
the value block is not — and its `_expected.json` holds the sibling's decode.
`tests/decode_second_order.rs` also asserts the two fixtures decode to one
field, which is the property #605 broke.

## Spectral (spherical-harmonic) fixture (#302)

`spectral_simple_t63.grib2` pins the spherical-harmonic decode (§3 template
3.50 + §5 template 5.50, `spectral_simple`). It is eccodes 2.34.1's own
`sh_sfc_grib2.tmpl` sample (a T63 surface field, `J = K = M = 63`, 4160 stored
values = `(63+1)·(63+2)`) re-encoded to `spectral_simple` with
`grib_set -r -s packingType=spectral_simple`; ECMWF ships the sample under the
Apache License 2.0. `bitsPerValue = 16`; the real `(0,0)` coefficient is stored
out of band in §5 (`realPartOf00`) and the rest are simple-packed in §7.

`spectral_simple_t63.eccodes.ref.txt` is the 4160 coefficients as eccodes
decodes them, one per line. A spectral message has no grid, so `grib_get_data`
prints a bare `Value` column (no latitude/longitude) — this is a coefficient
oracle, not a gridded one. Regenerate with:

```sh
grib_get_data spectral_simple_t63.grib2 | tail -n +2 \
  > spectral_simple_t63.eccodes.ref.txt
```

The `.eccodes.ref.json` metadata snapshot is 2.34.1 as usual; it exercises
§0–§4 parsing for a message that carries no `Ni`/`Nj` and no earth shape.

`spectral_complex_t63.grib2` pins the complex spectral decode (§5 template
5.51). It is eccodes 2.34.1's own `sh_pl_grib2.tmpl` sample (a T63
pressure-level field, `J = K = M = 63`, sub-truncation `KS = 20`,
`bitsPerValue = 16`, Laplacian `P = 0.722`, 4160 stored values), copied
verbatim; ECMWF ships it under the Apache License 2.0. Its coefficient oracle
`spectral_complex_t63.eccodes.ref.txt` is `grib_get_data | tail -n +2` as above,
and the `.eccodes.ref.json` snapshot is 2.34.1. The §7 has two parts — an
unpacked IEEE-float sub-truncation and a Laplacian-rescaled simple-packed
remainder — so this fixture exercises the whole `decode_spectral_complex` path.

### `spectral_simple_t383.grib2` and its truncation oracle (#637)

A spectral field past what the 0.5° synthesis grid can carry (T359), for the
band-limited map and the full-detail probe. Built by
`tools/build_spectral_truncation_oracle.py`:

- **Encoded** with the eccodes **Python wheel** (libeccodes **2.48.0**) from
  `spectral_simple_t63.grib2` above: `J = K = M = 383`, `bitsPerValue = 8`,
  and 147,840 synthetic coefficients (seeded normal draws, `σ = 0.1`, a flat
  spectrum so the band truncation removes carries about an eighth of the
  variance; `(0,0)` = 280; the `m = 0` imaginary parts zero). Only the wheel's
  `codes_set_values` can install a coefficient array. The sample it starts from
  is ECMWF's, under the Apache License 2.0.
- **Oracle input** is the coefficients as the **pinned CLI eccodes 2.34.1**
  decodes them (`grib_get_data`), not the values written, so the oracle starts
  from the same quantized numbers the Rust decoder reads. The coefficient text
  itself is not committed; the script regenerates it.
- **Oracle** `spectral_simple_t383.truncation.oracle.json` is an independent
  **pyshtools 4.14.1** synthesis (`MakeGridPoint`, orthonormal, no
  Condon-Shortley phase) after mapping ECMWF's complex coefficients to real
  ones: `C_{n,0} = √(4π)·X_{n,0}`, and for `m > 0`
  `C_{n,m} = √2·√(4π)·Re X_{n,m}`, `S_{n,m} = −√2·√(4π)·Im X_{n,m}`. The script
  checks that mapping against `spectral_render_t63.oracle.txt` (the ECMWF
  formula evaluated directly) and refuses to write if they disagree by more
  than 1e-6; they agree to 5e-8, the print precision of that file. It holds
  the field band-limited to `n ≤ 359` on the 5° grid (every point a node of the
  0.5° map) and, at twelve points on and off that grid, both the full `n ≤ 383`
  sum and the `n ≤ 359` one.

Its `.eccodes.ref.json` metadata snapshot is the pinned 2.34.1, written by
`tools/regenerate-eccodes-snapshots.py` like every other fixture's.

`tests/spectral_truncation.rs` reads the map against the first and
`evaluate_spectral_point` against the second; both agree to under 2e-8 on
values of ~110 to ~500, while the removed band moves the field by 5 to 18.
The T63 render oracle above stays valid: T63 is below the limit, so its map is
the full sum, unchanged.

## Bi-Fourier packing fixtures (#304)

`bifourier_ellipse_keepaxes.grib2`, `bifourier_diamond_no_axes.grib2`,
`bifourier_rectangle_keepaxes.grib2`, and `bifourier_ellipse_ieee32.grib2` pin
the bi-Fourier spectral decode (§3 template 3.63 `lambert_bf` + §5 template
5.53 `bifourier_complex`) — the ACCORD/ALADIN/AROME limited-area form. They are
**round-trips**: bi-Fourier has no public data and the eccodes CLI cannot set a
coefficient array, so each is built by
`tools/build_grib2_bifourier_fixtures.py` from eccodes' own
`lambert_bf_grib2.tmpl` sample (Apache License 2.0) with a chosen truncation
geometry and a synthetic coefficient array.

Encoder/oracle version split (as for the second-order fixtures, see #307):

- **Encoded** with the eccodes **Python wheel** (libeccodes **2.48.0**), because
  only the array-set API (`codes_set_values`) can install the coefficient
  array; the CLI has no equivalent.
- **Value oracle** `<name>.eccodes.ref.txt` is `grib_get_data <f> | tail -n +2`
  from the **pinned CLI eccodes 2.34.1**, which decodes the wheel-encoded bytes.
  Bi-Fourier's only known decode fix (ECC-1207, empty non-packed truncation) was
  fixed in 2.21.0, before the 2.34.1 pin, so the pin is a valid value oracle.

The four cover the three truncation shapes (ellipse, diamond, rectangle),
`biFourierPackingModeForAxes` both set and clear, and both unpacked-subset float
precisions (`unpackedSubsetPrecision` 2 = IEEE 64-bit, the sample default, and
1 = IEEE 32-bit). Regenerate all four with
`python3 tools/build_grib2_bifourier_fixtures.py`.

## Matrix-of-values fixture (#306)

`matrix_simple_regular_latlon.grib2` pins the flat form of the matrix-of-values
decode (§5 template 5.1, `grid_simple_matrix`, `matrixBitmapsPresent = 0`). It is
eccodes' `GRIB2.tmpl` sample re-encoded with `packingType = grid_simple_matrix`,
`NR = 2`, `NC = 3`, `bitsPerValue = 12`, and a synthetic value array. Template
5.1 is experimental and the CLI cannot set a values array, so it is encoded with
the eccodes **Python wheel** (2.48.0); the value oracle
`matrix_simple_regular_latlon.eccodes.ref.txt` is the value column of
`grib_get_data` from the pinned **CLI 2.34.1**. In this flat form eccodes stores
one simple-packed value per grid point (`numberOfCodedValues = numberOfDataPoints`,
the `NR`/`NC` metadata not expanding the data), so the pinned CLI is a full value
oracle. Regenerate with `python3 tools/build_grib2_matrix_fixtures.py`.

**The 5.1 fixtures follow WMO, where eccodes does not (#2611, ADR-0025).** WMO's
template 5.1 (`wmo-im/GRIB2`, `GRIB2_Template_5_1_DataRepresentationTemplate_en.csv`)
has octets 12-21 "same as data representation template 5.0", so octet 21 is the
type of original field values and the matrix bit map indicator is octet 22,
followed by the coded-value count (23-26), NR (27-28), NC (29-30), the
coordinate definitions and NC1 / NC2 (31-34) and the physical significances
(35-36). NCEP's GRIB2 documentation, NCEPLIBS-g2c's (commented-out) 5.1 entry
and ECMWF's own template page agree. eccodes' `template.5.1.def` (2.34.1, 2.45.0
and `develop`) leaves out octet 21, so the wheel writes every later field one
octet early and a §5 one octet short (35 octets here). The builder keeps that
output as `matrix_simple_eccodes_layout.grib2`, the known divergence, and
inserts octet 21 (0, floating point) to make `matrix_simple_regular_latlon.grib2`.
The two differ only in that octet and the §5 and §0 lengths, and share §7, so
the one value oracle serves both. Fieldglass reads the eccodes-layout file in
eccodes' layout, with a `repaired` finding, because only there does its count
of coded values (496) agree with its 496 points; read as WMO's it would be
126,976.

The wheel's 5.1 encoder is faulty in other ways too, so not every
eccodes-written 5.1 opens. Asked for `NC1 = 2`, `NC2 = 1` coefficients it
writes a 43-octet §5 with only the first array, where its own layout needs
47 (and 47 octets for `NC1 = 1`, `NC2 = 3`, where it needs 51); neither
layout fits such a section, and Fieldglass refuses it, as it did before
#2611. On a flat field with a bit map it writes `numberOfCodedValues` as
§3's 496 points where §5 counts 396 values; Fieldglass accepts either count
in the flat form. The 43-octet section is the one in
`the_wheels_section_without_its_second_array_is_refused` (`decode_matrix.rs`).

eccodes 2.34.1 reads the WMO-layout file one octet off: `grib_dump -O` reports
`matrixBitmapsPresent = 0` (octet 21, the type), `numberOfCodedValues = 1`,
`firstDimension = 61440`, `secondDimension = 512`,
`firstDimensionCoordinateValueDefinition = 3` and `padding=1`. Its decoded values
still match the oracle, since the flat form's §7 does not depend on those
fields. The snapshot's keys are octets 12-20 and other sections, which both
layouts share.

`matrix_reshape_16x31.grib2` pins the **true** matrix form (`matrixBitmapsPresent
= 1`): an `NR×NC` matrix at each grid point delimited by secondary bitmaps. Stock
eccodes cannot represent this, so there is no eccodes oracle. The fixture is
hand-assembled by `tools/build_grib2_matrix_reshape_fixture.py` (an eccodes
`matrixBitmapsPresent = 0` skeleton with §3 edited and §5 and §7 written whole,
§5 in WMO's 36-octet layout, independently of the Rust decoder) to encode
the **same logical field** as the GRIB1 `hand_matrix_of_values.grib1` fixture: a
16×31 grid, NR=1/NC=2, all cells present, 8-bit, coded byte k = k % 256, so the
decoded value at flat index k is k % 256. That is both a hand-computable oracle
and a cross-edition check — the independently validated GRIB1 matrix decoder
produces the identical field. Its bytes are the earlier eccodes-layout build's
with octet 21 inserted. eccodes 2.34.1 reads that octet, 0, as the matrix bit
map indicator, so it decodes the file as a flat field of 496 numbers (the
secondary bit maps' 0xFF bytes and the first values); the snapshot records
that, and `eccodes_reference.rs` exempts the fixture's values. Regenerate with
`python3 tools/build_grib2_matrix_reshape_fixture.py`.

## Spectral-render oracle (#303)

`spectral_render_t63.oracle.txt` is the inverse-spherical-harmonic-transform
oracle for the T63 field: the grid values of `spectral_simple_t63.grib2`
synthesized onto a fixed 5° regular lat/lon grid (37 lats × 72 lons). eccodes
**cannot** synthesize a grid from spectral coefficients (its geoiterator returns
"not yet implemented" and re-packing to `grid_simple` fails), so — unlike every
other fixture here — there is no eccodes oracle. Instead the field is computed
directly from ECMWF's definitive spectral definition (the fully-normalized
associated-Legendre recurrence and the real-field reconstruction) by
`tools/build_grib2_spectral_render_oracle.py`, taking the committed coefficient
oracle `spectral_simple_t63.eccodes.ref.txt` as input. The formula was
cross-validated three ways during development: exact analytic single-coefficient
cases (`P̄_0^0 = 1`, `P̄_1^0 = √3·μ`, `P̄_2^0 = √5·(3μ²−1)/2`), the fields those
produce, and an independent pyshtools synthesis that reproduces this field to
~5·10⁻⁸ once the ECMWF complex coefficients are mapped to pyshtools real
coefficients (`m > 0` carries a `√2` complex→real factor, imaginary part negated)
and scaled by `√(4π)`. Regenerate with
`python3 tools/build_grib2_spectral_render_oracle.py` (needs numpy).

## Multi-component JPEG 2000 codestream (rust-j2k 0.3.0)

`jpeg2000_three_component.j2k` is a bare JPEG 2000 codestream (Annex A, no JP2
boxes), not a GRIB2 message: a 4×2 three-component (RGB) image built with
OpenJPEG's `opj_compress` from random bytes, since the samples are irrelevant —
only the component count is under test. Generated with:

```
printf 'P6\n4 2\n255\n' > rgb.ppm && head -c 24 /dev/urandom >> rgb.ppm
opj_compress -i rgb.ppm -o jpeg2000_three_component.j2k -r 1 -n 1
```

`grid_jpeg` (5.40) carries one scalar grid, so its codestream is
single-component. rust-j2k 0.2.0 rejected a multi-component codestream in the
decoder itself; 0.3.0 decodes all components, so the single-component
expectation became fieldglass's to enforce, and this fixture is what exercises
that rejection. There is no eccodes oracle: the fixture is a negative case, and
eccodes cannot encode a multi-component `grid_jpeg` to compare against.

## HTJ2K codestream (rust-j2k 0.5.0)

`htj2k_4x8_cleanup.j2k` is a bare HTJ2K codestream (ISO/IEC 15444-15), not a
GRIB2 message: a 4×8 single-component 8-bit unsigned image of one HT
code-block, cleanup pass only, with no wavelet level. Its main header carries
a `CAP` marker that sets the Part 15 bit, and its COD sets code-block style bit
6 (0x40). It is rust-j2k 0.5.0's
`tests/fixtures/ht_vlc_stuffing/nibble_4x8_r8.clear.j2k`, copied byte for byte
(103 bytes, SHA-256
`dd1db6eeb07efb2831c020f0353ee54ec51af05da0a6c231f040d7d53bbb6c59`), which
rust-j2k's `scripts/gen-ht-vlc-stuffing-fixtures.py` writes byte by byte. rust-j2k
is MIT OR Apache-2.0. OpenJPEG 2.5.0 and rust-j2k 0.5.0 both decode it, to the
same samples (rust-j2k's `manifest.tsv`).

Template 5.40 carries a JPEG 2000 Part 1 codestream. rust-j2k 0.4.0 and
earlier refused HTJ2K as unsupported; 0.5.0 decodes it, so fieldglass refuses
it itself before the codec runs (#1879), and this fixture is a real codestream
the codec would decode that exercises that refusal. There is no eccodes
oracle: it is a negative case, and eccodes' `grid_jpeg` encoder has no HTJ2K mode.

## eccodes parameter-table snapshot (`eccodes_parameters.ref.json`)

WMO GRIB2 Code Table 4.2 as **eccodes** transcribes it — every
`definitions/grib2/tables/<version>/4.2.<discipline>.<category>.table` entry
(name and units) from the highest table version the eccodes checkout ships,
version 35 at the time of writing. Not a message fixture: it is an oracle for
`crates/fieldglass-grib2/src/tables_wmo.rs`, which is generated independently
from the WMO CSVs published by `wmo-im/GRIB2`.

The point is that the two sources are independent transcriptions of the same
standard, so agreement between them is real evidence. It earned its keep
immediately: comparing the two found three long-standing curated entries whose
triples were GRIB1 ON388 parameter codes copied onto GRIB2
discipline/category/number, each naming the wrong quantity (#415).

eccodes is Apache-2.0 and the table contents are factual data from the WMO
Manual on Codes. Built by `tools/gen_eccodes_parameter_snapshot.py`
(`ECCODES_DEFINITIONS=<path> python3 tools/gen_eccodes_parameter_snapshot.py`);
committed so `tests/wmo_parameter_tables.rs` needs no eccodes at runtime.

## WMO code-table snapshot (`wmo_code_tables.ref.json`)

WMO GRIB2 Code Tables 0.0, 1.2, 1.3, 1.4, 3.1, 3.2, 4.3, 4.4, 4.5, 4.6 and 4.10
from the same pinned `wmo-im/GRIB2` release (v37, MIT) the parameter tables are
generated from. The oracle for the *hand-written* lookups in
`crates/fieldglass-grib2/src/tables.rs`.

Those tables stay hand-written because they carry deliberately short labels —
WMO spells earth shape 3.2 code 9 as a 180-character geodetic definition, which
does not belong in a metadata column. Hand-written also meant unverified, and
sweeping them against this snapshot found six entries whose codes had been
assigned to something else entirely: Table 1.3 codes 10-13 (Copernicus regional
reanalysis and Destination Earth, carried as climate-record labels) and Table
4.10 codes 12-13 (return period and median, carried as confidence index and
quality indicator).

Its `refused` block holds ten more tables from the same release: Code Tables
3.8, 3.11, 3.12, 3.25, 5.4, 5.5, 5.6, 5.7 and 5.25, and Flag Table 3.13. Those
are the tables whose reserved values the decoder refuses (#1061). It reads them
in a message that follows version 37 or an earlier one as damage, and
`crates/fieldglass/tests/damaged_is_decode.rs` reads every value of each through
the decoder against this block (#2156). The ten are the same in the `wmo-im/GRIB2`
releases v35 to v38, and eccodes 2.45.0's copies of them for table versions 1 to 35 only
ever add entries, so no value they reserve at v37 was defined in an earlier
edition.

Built by `tools/gen_wmo_code_table_snapshot.py`, which reuses the parameter
generator's pinned tag and download so the two cannot drift apart; committed so
`tests/wmo_code_tables.rs` needs no network. Divergences in that test record
WMO's exact wording, so a reassigned code fails rather than passing on a stale
review.

## `localconcepts_ecmf.ref.json`, `localconcepts_edzw.ref.json`

Not GRIB files: cross-check snapshots of what eccodes' own concept engine
answers for every triple the generated ECMWF (`tables_ecmf.rs`) and DWD
(`tables_edzw.rs`) local parameter tables ship. Built by
`tools/gen_localconcepts_tables.py <centre> --oracle`, which rewrites §1
`centre`, `localTablesVersion` and the parameter triple of
`reduced_gaussian_pressure_level.grib2` with `grib_set` and reads
`shortName`, `name` and `units` back with `grib_get`, one key per pass.

Derived from eccodes **2.34.1** (`definitions/grib2/localConcepts/{ecmf,edzw}/`),
Apache 2.0; the parameter definitions themselves are factual data from each
center's parameter database. Committing the snapshot is what lets the test
suite run with no eccodes installed.

The choice of base message does not affect the answers — every emitted triple
is claimed by exactly one concept block, so eccodes has nothing else to match.
That was confirmed rather than assumed: regenerating both snapshots against
`regular_latlon_surface.grib2`, whose `typeOfFirstFixedSurface` differs from
the base above, reproduces all 3,039 entries unchanged.

## `transverse_mercator_ukv.grib2`

Synthetic, built by `tools/build_grib2_transverse_mercator_fixture.py`. GDS
template **3.12** (transverse Mercator) on a 24 x 30 grid at 48 km, carrying the
British National Grid parameters a real Met Office UKV message carries — 49degN
2degW, scale factor 0.9996012717, 400 km / -100 km false origin, Airy 1830
declared as `shapeOfTheEarth = 3` — over the same extent as the UKV domain. The
values are a temperature ramp, so a transposed or flipped raster cannot pass.

Hand-built because eccodes ships no §3.12 sample and real UKV GRIB is not
redistributable. Encoded with the eccodes **2.48** Python wheel, which is the
only interface that can set the template's IEEE-float scale factor and its four
signed corner coordinates; the pinned 2.34.1 CLI reads every key back, and that
is what `transverse_mercator_ukv.grib2.eccodes.ref.json` pins.

**eccodes is not the geolocation oracle for this fixture, at any version.** It
ships no transverse-Mercator geoiterator: `codes_grib_iterator_new` on a §3.12
message answers "Function not yet implemented" at 2.34.1 and still at 2.48, so
`grib_get_data` cannot report latitudes and longitudes for it the way it does
for Lambert or space view. The projection is checked against **PROJ 9.4.0**
instead, in `fieldglass-core/src/projection/transverse_mercator.rs` — `cs2cs`
from the equivalent
`+proj=tmerc` definition to `+proj=longlat` on the *same* spheroid, so no datum
shift enters the comparison. eccodes remains the oracle for the message's
metadata and for its decoded values.

## `lambert_azimuthal_efas.grib2`

Synthetic, built by `tools/build_grib2_lambert_azimuthal_fixture.py`. GDS
template **3.140** (Lambert azimuthal equal-area) on a 20 x 16 grid at 200 km,
carrying ETRS89-LAEA's parameters (EPSG:3035, the European statistical grid the
CEMS/EFAS flood archive is published on): tangent at 52degN 10degE on GRS80, the
same extent as the EFAS domain at two orders of magnitude coarser resolution.
The values are a ramp, so a transposed or flipped raster cannot pass. Scanning
mode 64 (+i, +j), chosen to differ from `transverse_mercator_ukv.grib2`'s mode 0
so the two fixtures cover both j directions.

Hand-built because eccodes ships no §3.140 sample and neither EFAS nor the OSI
SAF products are redistributable here. Encoded with the eccodes **2.48** Python
wheel; the pinned 2.34.1 CLI reads every key back, which is what
`lambert_azimuthal_efas.grib2.eccodes.ref.json` pins.

Unlike §3.12, **eccodes is the geolocation oracle here**: it ships a real
`lambert_azimuthal_equal_area` geoiterator, and it branches on
`grib_is_earth_oblate` to run the authalic-latitude algorithm for an oblate
shape. Its latitudes and longitudes agree with PROJ 9.4.0 to 0.0006 mm over all
320 grid points, and `fieldglass-core`'s tests pin eccodes' answers.

One exception, worth recording because it bounds where that oracle can be
trusted: eccodes cannot geolocate a **south-polar** §3.140 at all. Its
polar-aspect guard tests `cosb1 == 0.0`, which holds at +90deg but not at
-90deg — `authalic_q(-1)` is not the exact negation of the `qp` it is divided by
— so the projected plane inflates by eight orders of magnitude and
`codes_get_array(h, "latitudes")` answers
`Invalid value: arcsin argument=7.60531e+06` and refuses to build the iterator.
That case is pinned against PROJ instead.

## `ncep_eccodes_crosscheck.json`

Not a GRIB file: what eccodes answers for each of the 479 triples the generated
NCEP table (`tables_ncep.rs`) ships. Built by
`tools/gen_ncep_tables.py --crosscheck`, the same way as the localConcepts
oracles — rewrite §1 `centre` and the parameter triple on
`reduced_gaussian_pressure_level.grib2` with `grib_set`, read `shortName`,
`name` and `units` back with `grib_get`, one key per pass.

Its role is different from the other two snapshots. The table itself comes from
**wgrib2** v3.8.0 (`wgrib2/gribtables/ncep/gribtable.dat`, a work of the U.S.
federal government and in the public domain), not from eccodes — so eccodes
here is an independent transcription of the same NCO documentation through a
different pipeline, and `tests/ncep_local_parameters.rs` asserts the two agree
about what each triple *means*. They do, for 310 of the 313 they share, once
case is folded; the three that differ are eccodes preferring an alternative
name, and are pinned individually.

166 of the 479 entries record `unknown` — eccodes does not define them at all.
That is the coverage wgrib2 buys, and it is asserted rather than described.

## `healpix_n{2,4}_{ring,nested}.grib2`

Hand-built by `tools/build_grib2_healpix_fixtures.py`: eccodes ships no HEALPix
sample, so each starts from the stock `GRIB2` sample with `gridType` switched to
`healpix`, `Nside` and `ordering` set, and values set to a ramp (pixel `k` holds
`k`) so a reindexing bug shows as a value in the wrong place rather than as
plausible noise. Two resolutions so a test cannot pass by hard-coding one
`Nside`, and both orderings.

`longitudeOfFirstGridPoint` is set explicitly to 45°, the standard grid's
value. The GRIB2 sample carries 0, and the two eccodes versions disagree about
that: 2.34.1 accepts it silently and places the grid as if it were 45, while
2.48 rejects the message with `key longitudeOfFirstGridPointInDegrees should be
45` (ECC-2162). Neither places a turned grid, so these four fixtures state 45 and
the turned case has its own fixtures and oracle, below.

### Two oracles, and why

`{fixture}.coords.json` holds the pixel centers. These files live in
`crates/fieldglass-core/tests/fixtures/healpix/`, beside their only reader, so
the published `fieldglass-core` carries them (#926). **RING comes from the pinned
eccodes 2.34.1 `grib_get_data`**, the usual convention. **NESTED comes from the
newer `eccodes` PyPI wheel (2.48)**, because 2.34.1 decodes NESTED *metadata*
but its geoiterator refuses to place the pixels:

    ECCODES ERROR : HEALPix Geoiterator: Only ring ordering is supported

So the pin is not a valid position oracle for NESTED, the same situation as
ECC-2095 elsewhere in this file, and each `.coords.json` records which version
produced it. The metadata `.eccodes.ref.json` snapshots stay on the pin, as
everywhere else.

`crates/fieldglass-core/tests/healpix.rs` checks every pixel of all four against
these, and separately asserts `nest2ring` is a bijection and that `ang2pix`
inverts `pix2ang` for every pixel at six resolutions — properties that need no
oracle and would catch a scheme that agreed with eccodes only where it was
sampled.

## `healpix_n4_ring_lo0.grib2`, `healpix_n2_nested_lo100p5.grib2`

A HEALPix grid whose `Lo` is not 45° (#2061). Written by
`tools/build_grib2_healpix_rotated_fixtures.py`, which copies
`healpix_n4_ring.grib2` and `healpix_n2_nested.grib2` and changes octets 36-39
of section 3 (`Lo`, microdegrees) to 0 and 100 500 000. No other byte differs,
so the values are still the ramp and a point's value names the pixel it read.

**The spec.** WMO FM 92 GRIB2, template 3.150, octets 36-39: "Lo - Longitude of
the centre line of the first rhomboid", note 2 (note 167 of
`notes/Template_notes.csv` in WMO's `wmo-im/GRIB2` repository): "Longitude of
the first grid point of the first rhomboid. The 12 rhomboids are numbered as in
figure 5 of the original paper describing the HEALPix and the longitude of the
first point of the first rhomboid corresponds to the diagonal dividing rhomboid
0 and 8 vertically (https://iopscience.iop.org/article/10.1086/427976). The
longitude is given in microdegrees. For instance, 45.0 degrees is encoded as
45,000,000." The paper is Górski et al. (2005), whose base pixels 0 and 8 are
both centered on the 45° meridian. The value is stated, with 45 as an
example, so a message stating another describes the Górski grid, where that
line is at 45°, turned in longitude by `Lo − 45`. Fieldglass places it so.

**The oracle is healpy, not eccodes.** eccodes is a known divergence here:
2.48 refuses these messages ("should be 45", ECC-2162) and 2.34.1 decodes them
and places every pixel as if `Lo` were 45. Their metadata `.eccodes.ref.json`
snapshots are on the pin as usual, which reads `Lo` back as stated.
`{fixture}.healpy.json` holds, for every point of the global grid the field is
resampled onto, the pixel healpy 1.20.1's `ang2pix` gives at
`(lat, lon − (Lo − 45))`. The builder reads `Nside`, the ordering and `Lo` from
the patched bytes itself. `tests/healpix_rotation.rs` checks every point of
both, and the umbrella's `synthesized_grids.rs` probes every point of the Lo 0
one through `Session`.

Lo 0 is the case #2061 names, 45° west. Lo 100.5 turns the grid 55.5° east, not
a multiple of any pixel width, so a wrong sign or a whole-pixel slip cannot
pass for it.

## `healpix_n4_ring_refused.grib2`

Three HEALPix messages Fieldglass refuses to place (#2119). Written by
`tools/build_grib2_healpix_refused_fixture.py`, which copies
`healpix_n4_ring.grib2` three times and changes one statement of section 3 in
each:

0. Octets 36-39 (`Lo`) set to all ones, which WMO Manual on Codes 92.1.4 reads
   as missing.
1. Octet 40 (grid point position) set to 6, which code table 3.8 reserves.
2. Octet 40 set to 0, triangle vertices, which code table 3.8 defines.

Nothing else differs, so the values are still the ramp. The first two are
damage, and their placement is `refused`; the third is a defined value this
build does not place, and its placement is `unsupported`. `Grib2Reader` still
decodes all three; `Session::decode` refuses them. The metadata
`.eccodes.ref.json` snapshot is on the pin, which reads the three statements
back as written. eccodes 2.34.1 does not check them.

## `regular_gaussian_f32.grib2`

Copied verbatim from the eccodes distribution's encoding samples
(`samples/regular_gg_sfc_grib2.tmpl`). Single message, GDS template **3.40**
(Gaussian latitude/longitude) on a *regular* 128×64 grid — `Ni` present, no
`PL` list — which eccodes names `F32`. Here to hold the `is_reduced` guard in
`size_label` honest: a regular Gaussian grid must report its dimensions and no
name at all (#500). Note that eccodes' similarly named `gg_sfc_grib2.tmpl` is
*not* regular; it is `reduced_gg` with `Ni` missing. eccodes and its samples are
released under the Apache 2.0 license.

## `octahedral_gaussian_o32.grib2`

Hand-built by `tools/build_grib2_octahedral_fixture.py` from the eccodes sample
`samples/reduced_gg_pl_32_grib2.tmpl`, replacing the `PL` list with the
octahedral row widths (`20, 24, … 144, 144, … 20`) and setting a value ramp so
`numberOfDataPoints` and the values array stay consistent with the new 5248-point
sum. The ramp is `index mod 50`, a sawtooth rather than a monotone count, so a
decode that dropped, duplicated or reordered a point cannot hide behind it — it
is the value oracle `decode_reduced_gaussian.rs` walks point for point (#503). eccodes 2.34.1 ships **no** octahedral sample — every `reduced_gg_*`
template answers `isOctahedral = 0` — so without this the `O` branch of the grid
naming had nothing to be wrong against (#500).

Encoded with the `eccodes` PyPI wheel (2.48), because setting `pl` needs
`codes_set_array` and the CLI has no equivalent; **verified with the pinned
2.34.1**, which reads back `gridName = O32`, `isOctahedral = 1`, `N = 32`,
`Nj = 64`. The pin is a valid oracle here: it has answered `isOctahedral` since
grib_api 1.14.0 and `gridName` since 1.14.4. The builder asserts those four keys
rather than printing them, so a run that quietly produced a classic grid fails
instead of leaving the branch untested. eccodes and its samples are released
under the Apache 2.0 license.

## `reduced_latlon_10deg.grib2` (+ `reduced_latlon_10deg.grib_get_data.txt`)

Hand-built by `tools/build_grib2_reduced_latlon_fixture.py` from the eccodes
2.34.1 sample `samples/reduced_ll_sfc_grib2.tmpl` (#1760). Template 3.0 with
`Ni` coded missing and §3's list of numbers of points (interpretation code 1),
which is how WMO FM 92 GRIB2 writes a reduced lat/lon grid and what eccodes
calls `reduced_ll`. The sample itself is a 501-row, 313362-point constant field,
too large to commit and no use as a value oracle, so the builder replaces the
grid: global at 10°, 19 rows from 90N to 90S, `round(36 cos(lat))` points per
row, and **no points on the two polar rows**, the way ECMWF's wave grid leaves
its polar rows empty. The values are `100*row + point`, so every point names
its own place, and a bitmap masks the 38 points where `(7*row + point) % 11 == 0`.
Simple packing, 16 bits.

Encoded with the `eccodes` PyPI wheel (2.48), because setting `pl` needs
`codes_set_array`; **verified with the pinned 2.34.1**, which reads back
`gridType = reduced_ll`, `Ni = MISSING`, `Nj = 19`, `numberOfDataPoints = 410`
and `numberOfValues = 372` (the builder asserts these). The pin is a valid
oracle here: its `LatlonReduced` geoiterator places row `j` at
`La1 + j·Dj` and spreads a global row's points `360/pl[j]` apart.
`reduced_latlon_10deg.grib_get_data.txt` is the pin's
`grib_get_data -m MISS -L "%.9f %.9f"` of the file, which
`decode_reduced_latlon.rs` reads as the value and placement oracle for every
stored point. eccodes and its samples are released under the Apache 2.0
license.

Two known differences from eccodes, each pinned by a test over this fixture
with §3 rewritten:

- eccodes names a §3.0 grid `reduced_ll` whenever it carries a list
  (`PLPresent` in `section.3.def`). Fieldglass reads it as reduced only when
  `Ni` is coded missing, which is how FM 92 writes one. A §3.0 that states an
  `Ni` and also carries a list is read as the regular grid it declares, and
  decode refuses it because `Ni × Nj` is not the number of points §3 counts
  (`a_stated_ni_with_a_list_reads_as_regular_and_is_refused_on_the_count`).
- eccodes places a reduced lat/lon grid over part of a circle (its
  `LatlonReduced` test: a gap of at least `2·360/max(pl)` between the corners)
  by spacing each row across the declared span. Fieldglass has no sub-area
  expansion yet, so it uses the same test to decline placing such a grid
  rather than draw it as full circles
  (`a_reduced_latlon_sub_area_is_declined_not_drawn_global` in
  `src/geometry.rs`). Decode still returns its values when the list matches
  the points stored. A real ECMWF area cut (Code Table 3.11 code 1, full-circle
  `pl`) stores fewer points than `sum(pl)` and is refused at decode by the
  `sum(pl)` cross-check; reading one is left for the sub-area follow-up
  (#1773). The placement refusal says this build cannot yet place a reduced
  grid over part of a circle, as `unsupported` rather than as bad parameters
  (#1967). So does the decode refusal of a reduced Gaussian area cut whose §3
  count is exactly eccodes' `numberOfDataPointsExpected` (the umbrella's
  `reduced_gg_n32_sub_area.grib2` is one eccodes built); any other count, and
  any reduced lat/lon cut, for which neither WMO nor eccodes defines a count,
  is still a malformed message. The
  span is read eastward, so a grid whose last longitude is below its first,
  such as 180° around to 170°, is global here where eccodes'
  `|lon_last - lon_first|` calls it local. It is read eastward whatever the
  `i` scan direction, as eccodes' iterators read it, so a westward-scanned
  grid with `Lo1 = 350°` and `Lo2 = 0°` spans 10° and is declined.
- A reduced Gaussian grid (`reduced_gaussian_pressure_level.grib2`,
  `octahedral_gaussian_o32.grib2` and the second-order ones here) is tested
  for a full circle by the same rule (`reduced_grid_is_global` in core). eccodes'
  `GaussianReduced` iterator uses a different one, `is_gaussian_global`
  (`geo/grib_geography.cc`): `Lo1` must be 0 after normalizing, `Lo2` must be
  within one step `δ = 360/max(pl)` (plus the angular precision) of `360 - δ`,
  and the rows must reach the outermost Gaussian latitudes. They disagree at
  the edges. An N32 with `Lo2 = 354.375°` (a gap of exactly two steps) is
  global to eccodes 2.34.1 and declined here. A grid with `Lo1` other than 0
  is a sub-area to eccodes and placed here when its span closes the circle.
  A band of rows is a sub-area to eccodes, and placed here because its rows
  are still full circles. Every reduced fixture in this directory still
  places (`every_reduced_fixture_still_places`).

## `alternate_row_lambert.grib2` (+ `alternate_row_lambert_expected.json`)

Synthetic, built by `tools/build_grib2_alternate_row_fixture.py` (#541). GDS
template **3.30** (Lambert conformal) on a 6 x 5 CONUS grid at 200 km with
`scanningMode = 80` — §3 Flag Table 3.4 bit 6 (j scans positively) plus bit 4
(adjacent rows scan in opposite directions). That is the National Blend of
Models' own scanning mode; NBM's 2345 x 1597 Lambert 2 m field is the
real-world case and far too large to commit. The stored values are `1..30` in
scan order, so the expected file reads as the permutation itself.

Hand-built because eccodes ships no boustrophedon sample. Encoded with the
eccodes **2.48** Python wheel (the CLI cannot set the §3.30 keys and the values
array in one pass); the pinned 2.34.1 CLI reads every key back, which is what
`alternate_row_lambert.grib2.eccodes.ref.json` pins.

**Two eccodes answers, and which one is the oracle for what.** eccodes' `values`
key returns the field in *storage* order — it does not undo alternate-row
scanning, which is the separate, opt-in `swapScanningAlternativeRows` key
(`ChangeAlternativeRowScanning::pack_long`). Its **geoiterator** does, in
`transform_iterator_data`, so `grib_get_data` prints the regularised order.
`alternate_row_lambert_expected.json` records both: `stored` is what
`grib_dump -j` reports and what the `.eccodes.ref.json` value block holds;
`regularised` is what `grib_get_data` prints and what `decode_message_values`
must return.

Lambert rather than the cheaper regular lat/lon **because of that oracle**: only
the projections routing through `transform_iterator_data` apply the flag. The
lat/lon iterator states the assumption `alternativeRowScanning == 0` in its own
source and ignores it, so a `regular_ll` fixture's `grib_get_data` output is an
oracle for nothing. Both were built and compared before choosing. Scanning mode
80 also reduces that transform to *exactly* the row flip: `jScansPositively` is
set and `iScansNegatively` clear, so the j- and i-flip branches of
`pointer_to_data` are identities and what remains is
`i = nx - 1 - i when the storage row is odd`.

## `j_consecutive_latlon.grib2`

The only fixture in the corpus that sets `jPointsAreConsecutive` (§3 Flag Table
3.4, bit 3) — the flag that says a message stores meridians rather than
parallels. Without one, `decode_message_raster` could hand back a transposed
field and every test still passed (#602). The GRIB2 twin of GRIB1's
`j_consecutive_latlon.grib1`, on the same grid so the two editions' tests read
alike.

Built by `tools/build_grib2_j_consecutive_fixture.py` from the eccodes 2.34.1
`regular_ll_sfc_grib2.tmpl` sample shrunk to 8 × 5 (60 → 40 °N, 0 → 35 °E, 5°
steps, north-to-south, `grid_simple` at 16 bits, 259 bytes). The field is the
ramp `10·j + i`, written in stored order (`i` outer, `j` inner), so every one of
the 40 points names its own position and a single misplaced value fails an
assertion. `Ni ≠ Nj` on purpose: on a square grid a transposed raster is still
the right length and only the values give it away.

Encoded with the `eccodes` PyPI wheel (2.48) because setting the values array
needs `codes_set_values`; **verified with the pinned 2.34.1**, whose GRIB2
`regular_ll` geoiterator does honor the flag — it walks the message column by
column, so `grib_get_data` is a valid value oracle here. The builder asserts
that rather than assuming it: it re-reads ten metadata keys and checks that the
first `Nj` stored points share one longitude and step in latitude, so a
toolchain that stopped honoring the bit fails the build instead of quietly
producing a row-major file with a flag on it. The inherited §4 does not describe
this synthetic field; only the decode path is under test. eccodes and its
samples are released under the Apache 2.0 license.

Two sibling cases are pinned by `tests/decode_j_consecutive.rs` against a
one-bit edit applied in memory rather than a second committed file, the same way
`alternate_row_lambert.grib2`'s suite does it:

- **Boustrophedonic ordering combined with j-consecutive**, where the reversed
  run is a meridian of `Nj` rather than a parallel of `Ni`. Setting `0x20` on
  `second_order_boust_regular_latlon.grib2` (16 × 31) and diffing
  `grib_get_data` under the pin leaves its odd 16-runs un-reversed and reverses
  its odd 31-runs instead. That answer is committed rather than only described:
  `j_consecutive_boust_expected.json` holds the 496 values the pin prints for
  the patched message, written by the same builder. Bit 4 is clear there, so the
  geoiterator applies no row flip and the sequence is the stored order
  `decode_message_values` must return.
- **A reduced grid**, which has no columns to store. `grib_get_data` output for
  `reduced_gaussian_pressure_level.grib2` and `octahedral_gaussian_o32.grib2` is
  byte-identical with and without the bit set, so the pin's reduced geoiterator
  ignores it and the decoder leaves such a grid alone.

## `ensemble_member_4_1.grib2` / `derived_max_4_12.grib2` / `percentile_min_4_10.grib2` (#959, #1566)

The only fixtures in product templates that share 4.0's layout through §4
octet 34 without being 4.0, 4.8 or 4.11. `fieldglass-grib2` reads those
templates (4.1, 4.2, 4.5, 4.6, 4.7, 4.9, 4.10, 4.12, 4.15) through that common
block since #959, and these pin the octets it reads against eccodes:

- `ensemble_member_4_1.grib2`: template 4.1, ensemble type 3, member 7 of 20.
- `derived_max_4_12.grib2`: template 4.12, derived forecast 0 (unweighted mean)
  of 20 members, over a 0-6 h maximum (statistical process 2). Its 4.8-style
  interval follows the template's own two octets, so it shows the reader finds
  that block in the right place.
- `percentile_min_4_10.grib2` (#1566): template 4.10, the 90th percentile of
  a 6-12 h minimum (statistical process 3, one time range of type 2, forecast
  time 6 h, length 6 h). The only 4.10 message in the corpus, and the one
  window in it that does not start at the reference time, so it pins that the
  forecast column reads `6–12h min` and the lead in hours is the start, 6.

Built by `tools/build_grib2_shared_layout_fixtures.py` from
`regular_latlon_surface.grib2` (above) with only §4 changed, so the grid,
packing and values are that fixture's (16 × 31, about 1.2 KB each). Encoded
with the `eccodes` PyPI wheel (2.48), which writes these templates from their
keys; **verified with the pinned 2.34.1**: the builder reads the template
number, parameter and ensemble or interval keys back through `grib_get` and
fails on any mismatch, and `tools/regenerate-eccodes-snapshots.py` records the
§4 keys (parameter, both surfaces, forecast time, statistical process, its
length and the interval's end) in each `.eccodes.ref.json`, which
`tests/eccodes_reference.rs` compares field by field. eccodes is released under
the Apache 2.0 license.

## `constituent_4_40.grib2` to `constituent_4_48.grib2` (#1130)

One fixture for each chemistry and aerosol product template, 4.40 to 4.48,
plus `constituent_4_44_four_octet_time.grib2`. These templates put a
constituent type (Code Table 4.230 or 4.233, both WMO Common Code Table C-14),
and for the aerosol ones a size range and for 4.48 a wavelength range, between
the parameter and the generating process, so their fixed surfaces sit at §4
octets 25-36 (4.40-4.43), 34-45 (4.44), 36-47 (4.45-4.47) or 47-58 (4.48)
rather than 4.0's 23-34. Each sets values of its own (parameter, constituent,
ranges, surfaces, forecast time, member, interval) so a field read from
another template's octets fails.

Built by `tools/build_grib2_constituent_fixtures.py` from
`regular_latlon_surface.grib2` with only §4 changed (16 × 31, about 1.2 KB
each). Encoded with the `eccodes` PyPI wheel (2.48); **verified with the pinned
2.34.1**: the builder reads every key it set back through `grib_get` and fails
on any mismatch, and `tools/regenerate-eccodes-snapshots.py` records the §4
keys, now including the constituent, both ranges and the ensemble block, in
each `.eccodes.ref.json`, which `tests/eccodes_reference.rs` compares field by
field. eccodes is released under the Apache 2.0 license.

Two of them are byte layouts eccodes does not write:

- **`constituent_4_47.grib2` follows WMO, where eccodes does not.** WMO's
  Code Table 4.0 entry for 4.47 (and the NCEP GRIB2 documentation) puts the
  type of generating process at octet 12, the aerosol type at 13-14 and the
  size range at 15-25, unlike every other aerosol template. wgrib2 reads it
  that way (`code_table_4_233_location` in `CodeTable.c` returns `sec[4] + 12`
  for 4.47 alone). eccodes 2.34.1, 2.45.0 and the 2.48 wheel lay 4.47 out as
  4.46 (`template.4.47.def` includes `template.4.aerosol.def` straight after
  the parameter). The builder encodes the wheel's 4.47 and rotates §4 octets
  12-25 into WMO's order. On that file the pin reads the parameter, both
  surfaces, the forecast time, the ensemble block and the interval correctly
  (they sit at the same octets either way), and misreads the rest:

  | Key | eccodes 2.34.1 | WMO octets hold |
  |---|---|---|
  | `typeOfGeneratingProcess` | 1 (octet 25) | 4 (octet 12) |
  | `constituentType` | 1266 (octets 12-13) | 62009, black carbon dry (13-14) |
  | `typeOfSizeInterval` | 57 | 2 |
  | `scaleFactorOfFirstSize` / `scaledValueOfFirstSize` | 2 / 134217728 | 8 / 1 |
  | `scaleFactorOfSecondSize` / `scaledValueOfSecondSize` | 1 / 100663296 | 6 / 1 |

  `fieldglass-grib2` reads the WMO layout. A known divergence from eccodes:
  `ECCODES_MISREADS` in `tests/eccodes_reference.rs` compares these keys with
  the spec's values instead, and fails if eccodes ever reads them as the spec
  does. The builder asserts the pin's misreadings too. The decision and its
  evidence (WMO, NCEPLIBS-g2c, wgrib2) are ADR-0017,
  `docs/decisions/0017-grib2-template-4-47-follows-wmo.md`.
- **`constituent_4_44_four_octet_time.grib2` has a four-octet forecast time.**
  WMO's 4.44 states it in two unsigned octets (32-33; 45 octets in all), which
  the other 4.44 fixture uses. eccodes once wrote four (GRIB-29) and reads a
  4.44 of any other length that way (`template.4.forecast_time_44.def`), as
  does `fieldglass-grib2`. Built from the wheel's 4.44 by widening the forecast
  time to 70,000 minutes, which two octets cannot hold; the pin reads
  `forecastTime = 70000` and every other key as set.

## CCSDS `ccsdsFlags` fixtures (#756)

Four 5.42 fixtures re-flag a committed CCSDS fixture with the pinned eccodes
2.34.1 CLI, rebuilt by `tools/build_grib2_ccsds_flag_fixtures.py`:

```sh
grib_set -r -s ccsdsFlags=13 ecmwf_ccsds_latlon.grib2         ccsds_flags13_12bit.grib2
grib_set -r -s ccsdsFlags=13 ccsds_regular_latlon_24bit.grib2 ccsds_flags13_24bit.grib2
grib_set -r -s ccsdsFlags=36 ecmwf_ccsds_latlon.grib2         ccsds_flags36_12bit.grib2
grib_set -r -s ccsdsFlags=46 ecmwf_ccsds_latlon.grib2         ccsds_flags46_12bit.grib2
```

| Fixture | Source | Flags | Meaning |
|---|---|---|---|
| `ccsds_flags13_12bit.grib2` | `ecmwf_ccsds_latlon.grib2` | 13 | SIGNED + PP + MSB |
| `ccsds_flags13_24bit.grib2` | `ccsds_regular_latlon_24bit.grib2` | 13 | SIGNED + PP + MSB (3BYTE cleared, 4-byte samples) |
| `ccsds_flags36_12bit.grib2` | `ecmwf_ccsds_latlon.grib2` | 36 | PAD_RSI + MSB |
| `ccsds_flags46_12bit.grib2` | `ecmwf_ccsds_latlon.grib2` | 46 | PAD_RSI + PP + 3BYTE + MSB |

**Oracle caveat:** eccodes hands libaec the unsigned reference-subtracted value
as an n-bit pattern, and libaec's default build never writes RSI padding
(`encode.c`, `#ifdef ENABLE_RSI_PADDING`). So these files hold an unsigned,
unpadded stream whatever the flags say. fieldglass decodes all four to the source
field exactly (ADR-0012 decision 5: a SIGNED sample is taken as its n-bit
pattern, and PAD_RSI is cleared before decoding, #762); the pinned eccodes 2.34.1 does not, so its decode of the
new file is not the value oracle (the same situation as ECC-2095 above):

| Fixture | eccodes 2.34.1 decode | Source field |
|---|---|---|
| `ccsds_flags13_12bit.grib2` | max 2234.68 | max 314.675 |
| `ccsds_flags13_24bit.grib2` | max 16631.1 | max 311.099 |
| `ccsds_flags36_12bit.grib2` | max 2251.58 | max 314.675 |
| `ccsds_flags46_12bit.grib2` | `AEC_DATA_ERROR` (snapshot: all zeros) | max 314.675 |

The `<fixture>_expected.json` value oracles for the four fixtures are therefore
copies of the source fixture's own eccodes oracle, with only `ccsdsFlags` and
the `source` note changed. (Flag 46 had none until #762: fieldglass returned
`UnsupportedSection` for it, as eccodes and a decoder that honors PAD_RSI
still do.) The
`.eccodes.ref.json` snapshots are 2.34.1 as usual and record eccodes' wrong
statistics, which is why the four are listed in `NO_VALUE_CHECK` in
`eccodes_reference.rs`. `decode_ccsds.rs` also checks each decode equals the
source fixture's decode value for value.

## `../other_edition/ieee32_cmc_wind.grib1`

A byte-for-byte copy of `fieldglass-grib1`'s fixture of the same name. It is
that crate's `cmc_wind_300_2010052400_p012.grib`, a Canadian Meteorological
Centre regional-model message (wind speed at 300 hPa, polar-stereographic 60 km
grid, 2010-05-24 00Z + 12 h) originally distributed with the [pygrib sample data
set](https://github.com/jswhit/pygrib/tree/master/sampledata) (MIT-licensed,
J. Whitaker), re-encoded by eccodes 2.34.1 into IEEE 32-bit packing with
`grib_set -r -s packingType=grid_ieee,precision=1`.

`tests/byte_source.rs` puts it between GRIB2 messages, where the scan has to
step over it. It is copied rather than read from the sibling crate so that the
published `fieldglass-grib2` carries every file its tests read (#926). It sits in `tests/other_edition/`, outside
this directory, so neither the fixture sweeps nor the napi display golden's
corpus walk count it as a GRIB2 fixture.

## `../fuzz_seeds/`

Byte-for-byte copies of three seeds from this crate's fuzz corpus
(`fuzz/corpus/decode/`). The first two are hand-edited from fixtures in this
directory, and the third is built by a script from the first:

- `jpeg2000_codestream_8192x8192_on_1x1.grib2` (300 bytes, #848) is
  `jpeg2000_regular_latlon.grib2` (the eccodes test-data file
  `regular_latlon_surface.grib2`, Apache 2.0, re-encoded by eccodes with
  `packingType=grid_jpeg`) cut to a 1 × 1 grid with no bitmap, and its §7
  replaced by a 102-byte single-tile codestream whose SIZ states an
  8192 × 8192 image.
- `constant_field_bifourier_ellipse_wide.grib2` (145 bytes, #849) is
  `bifourier_rectangle_keepaxes.grib2` (built by
  `tools/build_grib2_bifourier_fixtures.py` from eccodes'
  `lambert_bf_grib2.tmpl` sample, Apache 2.0) with §3 cut to its bi-Fourier
  head and an ellipse truncation N = 16,783,359, M = 0, a minimal §4
  (template 4.0), §6 = 255, an empty §7 and a §5 count of 80.
- `jpeg2000_jp2_8192x8192_on_1x1.grib2` (535 bytes, #1801) is
  `jpeg2000_codestream_8192x8192_on_1x1.grib2` with its §7 replaced by a
  337-byte JP2 file. The file wraps a 252-byte codestream written by OpenJPEG
  2.5.0 (its COM marker says so) during the #1801 test round, whose SIZ states
  an 8192 × 8192 single-component image, in a minimal JP2 wrapper: the
  signature and `ftyp` boxes, a `jp2h` holding `ihdr` (8192 × 8192, one
  component) and `colr` (enumerated, grayscale), and the `jp2c` box.
  `tools/build_grib2_jp2_fuzz_seed.py` builds it: the codestream is embedded
  in the script as hex, and the script wraps it and splices it into the first
  seed.

The fuzz directory is a
separate package, so `cargo package` leaves it out; the tests that embed these
seeds read the copies in `tests/fuzz_seeds/`, which the published crate carries
(#926). They sit outside this directory because they are hostile inputs, not
fixtures: the display golden's corpus walk must not record them.

## `multi_field_*.grib2` (+ `*_expected.json`) (#1840)

GRIB2 messages that carry several fields (WMO FM 92 GRIB edition 2,
code form, Note 4: sections 2 to 7, 3 to 7 or 4 to 7 may repeat before the end
section, and a section a repeat leaves out stays in effect). Built by
`tools/build_grib2_multi_field_fixtures.py`. eccodes cannot write a
multi-field message, so each field is encoded as a message of its own by the
eccodes 2.48 PyPI wheel (simple packing, 16 bits, on the
`regular_ll_pl_grib2` sample) and the script splices their sections into one
message, writing only the order, the §0 total length and the 254 indicators.

| Fixture | Fields | What it covers |
|---|---|---|
| `multi_field_repeat_4_7.grib2` | U, V on a 4×3 grid at 925 hPa | a repeat of sections 4 to 7, the shape RAP ships |
| `multi_field_repeat_3_7.grib2` | TMP 4×3; RH 5×2; HGT 4×3 with a §2 | a repeat of 3 to 7 that changes the grid, then one of 2 to 7 that adds a local use section (ECMWF local definition 1) and returns to the first grid |
| `multi_field_bitmap_254.grib2` | bitmap (0); reuse (254); none (255) | Code Table 6.0's 254, and a 255 after it not inheriting the bitmap |
| `multi_field_bitmap_254_after_none.grib2` | bitmap (0); none (255); reuse (254) | a 254 after a 255 applies the earlier bitmap |

The value oracle (`*_expected.json`, every field's values) is the pinned
eccodes 2.34.1 CLI's `grib_get_data`, which reads a multi-field message one
field at a time, and the metadata snapshots (`.eccodes.ref.json`) are from the
same pin. eccodes rebuilds each field as a message of its own, so its
`totalLength` is that rebuilt message's length and not §0's;
`eccodes_reference.rs` compares it with that.

**Known divergence: a 254 after a 255.** Code Table 6.0 defines 254 as "a bit
map previously defined in the same GRIB message applies to this product", and
a §6 of 255 ("a bit map does not apply to this product") defines none. So in
`multi_field_bitmap_254_after_none.grib2` the third field's bitmap is the
first field's. eccodes 2.34.1 applies the last §6 it saw, the 255, unpacks the
third field's nine packed values onto twelve points, and fails
(`grib_get_data`: "Geoiterator: numberOfPoints != size(values) (12!=9)").
Fieldglass follows the spec. This fixture's oracle is therefore eccodes'
decode of each field's standalone message, the one the script spliced it from,
whose §7 is byte-identical and whose bitmap is inline; it has no
`.eccodes.ref.json` and is listed in `NO_ECCODES_SNAPSHOT` with this reason.

A message whose repeat stops before its §7 is not committed, because every
fixture here is expected to scan. `multi_field.rs` builds it in code from
`multi_field_repeat_4_7.grib2`, and the builder writes the same bytes to a
scratch file and prints what eccodes 2.34.1 makes of them: it refuses them
("No final 7777 in message"), as the reader does.

## `rap_multi_field_uv_925mb.grib2` (#1840)

Real NOAA/NCEP RAP message: bytes 9148301-9230055 of
`https://noaa-rap-pds.s3.amazonaws.com/rap.20261106/rap.t12z.awp130pgrbf06.grib2`,
the range the published sidecar `rap.t12z.awp130pgrbf06.grib2.idx` gives for
lines `178.1` (UGRD, 925 mb, 6 hour fcst) and `178.2` (VGRD). One message,
81,755 bytes, SHA-256
`6be359a3007e3d2a5a96425ed8616107e93f263a38bf978ee036bd1145e81872`: §1, §3
(template 3.30, Lambert conformal, 451×337), then §4 to §7 twice (JPEG 2000,
§5.40, no bitmap), U then V. The issue's own reproduction, and the shape the
U and V winds at every level of a RAP `awp130pgrb` file take. NOAA NCEP output
is U.S. government work in the public domain. Its `.eccodes.ref.json` is from
the pinned eccodes 2.34.1, which lists it as two messages as the reader does.
`crates/fieldglass/tests/multi_field_messages.rs` holds `fieldInMessage` to the
sidecar's `N.k` through the fetch planner.

## `southern_lambert.grib2` (#1978)

Hand-built with eccodes 2.34.1 by `tools/build_grib2_southern_lambert_fixture.py`
from eccodes' own `GRIB2.tmpl` sample: one template 3.30 message on a Lambert
cone that opens south (Latin1 -10, Latin2 -40, LaD -25, LoV 135 E), 6 x 5
points 100 km apart from 35 S 120 E, on the WMO sphere of 6 371 229 m, the
South Pole on the projection plane and rows scanned northwards. Every value
is 0; the message is for placement. No data from anywhere else is in it, so
there is no upstream provenance or licensing constraint.

`southern_lambert.grib2.latlon.json` is the latitude and longitude of every
point from `grib_get_data -L '%.9f %.9f'` on the same eccodes, whose
`lambert_conformal` iterator agrees with PROJ 9.5.1 to 5e-10 degrees on this
grid. It is the oracle for the negative-cone-constant inverse fixed in #1978.
Its `.eccodes.ref.json` is from `tools/regenerate-eccodes-snapshots.py`.

## `band_cut_gaussian_n8.grib2`, `single_row_gaussian_n8.grib2` (#1986)

Hand-built with eccodes 2.34.1 by `tools/build_band_cut_gaussian_fixtures.py`
from eccodes' own `gg_sfc_grib2.tmpl` sample: template 3.40 regular Gaussian
grids with N = 8 and 16 columns, cut to rows 3 to 7 of the 16 Gauss-Legendre
nodes (49.060719 N to 5.45204 N) and to the single row at node 5 (27.259208 N).
The first latitudes are the roots to the microdegree, because eccodes refuses
a first latitude that is no node. Every value is 0; the messages are for
placement. No data from anywhere else is in them, so there is no upstream
provenance or licensing constraint.

`off_node_band_gaussian_n8.grib2` is the same sample cut to three rows from
30 N to 10 N, which are no Gaussian latitudes of an N = 8 grid. eccodes
refuses to iterate it, so it has no `.latlon.json`; it is what the reader's
decline is tested on. Its `.eccodes.ref.json` is from
`tools/regenerate-eccodes-snapshots.py`.

Each `.latlon.json` is the latitude and longitude of every point from
`grib_get_data -L '%.9f %.9f'` on the same eccodes: its `gaussian` iterator
places rows from the node `latitudeOfFirstGridPoint` names, which is the oracle
for the band-cut placement fixed in #1986. Each `.eccodes.ref.json` is from
`tools/regenerate-eccodes-snapshots.py`.

## `icon_d2_t_2m.grib2`, `icon_d2_clat.grib2`, `icon_d2_clon.grib2` (#1985)

Three unmodified messages from DWD's ICON-D2 model, the 00 UTC run of
2026-12-12 at step 0, fetched from DWD's open-data server on 2026-12-12 by
`tools/build_grib2_icon_d2_fixtures.py`:

| File | URL | Bytes | SHA-256 |
| --- | --- | --- | --- |
| `icon_d2_t_2m.grib2` | <https://opendata.dwd.de/weather/nwp/v1/m/icon-d2/p/T_2M/r/2026-12-12T00%3A00/s/PT000H00M.grib2> | 741,724 | `ac07838cd389d19e0cbc518ea614cffa8444c719491ff818ed8fcbcb886362bf` |
| `icon_d2_clat.grib2` | <https://opendata.dwd.de/weather/nwp/v1/m/icon-d2/p/CLAT/r/2026-12-12T00%3A00/s/PT000H00M.grib2> | 585,941 | `a7e17bc1f8ca17b4900711ee1113e6a18acc36cf6e4e912d305731c3c7b5207c` |
| `icon_d2_clon.grib2` | <https://opendata.dwd.de/weather/nwp/v1/m/icon-d2/p/CLON/r/2026-12-12T00%3A00/s/PT000H00M.grib2> | 586,465 | `2768ea5003690f5105497a392ee4366b808ed8c5d7a0cb74c980cc995c79a86c` |

License: CC BY 4.0, "Source: Deutscher Wetterdienst". DWD's terms of use
(<https://www.dwd.de/EN/service/legal_notice/legal_notice_node.html>, linked
from <https://opendata.dwd.de/README.txt>) permit re-use under that license.
DWD keeps about a day of runs on the server, so the URLs stop answering soon
after the fetch date; the SHA-256 is the durable record, and the builder
checks it.

All three are on GRIB2 grid template **3.101** (general unstructured grid):
grid 47, reference number 1 (the cell centers), 542,040 points, shape of the
Earth 6, and `uuidOfHGrid` `c6b12daa91ad64045b26c1b6452a2a20`. The template
carries no coordinates; CLAT (parameter 0/191/1, geographical latitude) and
CLON (0/191/2, geographical longitude) are the cell centers in degrees. All
three are CCSDS-packed (template 5.42) at 16 bits. The 2 m temperature
(0/0/0) carries a §6 bitmap masking 16,968 cells; CLAT and CLON carry none.
Owner decision 4 on #419 chose these real files over a synthetic grid
(ADR-0019 D10).

Each `.eccodes.ref.json` is from `tools/regenerate-eccodes-snapshots.py` on
eccodes 2.34.1, which decodes a 3.101 message's values and reports no
latitude or longitude for it. `grib_dump -j` writes the temperature's masked
cells as eccodes' `missingValue` (9999) rather than `null`, so the script
reads 9999 as masked when its count is exactly `numberOfMissing`.

## `spd1_mvm1_seed_missing.grib2`, `spd2_mvm1_seeds_missing.grib2`, `spd2_bitmap_leading_masked.grib2` (#2067)

Template 5.3 (complex packing with spatial differencing) where the points that
would hold the differencing seeds are missing. The seeds go on the first
`order` points that carry a value, so a missing leading point must not take one.
Each is 20 × 10 = 200 points on a regular lat/lon grid, a synthetic smooth
field. eccodes recomputes the bits per value when it packs: 1, 10 and 9 in
the three files, in the order below.

| Fixture | Order | Missing |
|---|---|---|
| `spd1_mvm1_seed_missing.grib2` | 1 | management 1; indexes 0 and 57 |
| `spd2_mvm1_seeds_missing.grib2` | 2 | management 1; indexes 0, 1 and 133 |
| `spd2_bitmap_leading_masked.grib2` | 2 | §6 bitmap; indexes 0, 1, 2 and 90 |

Built by `tools/build_grib2_spd_missing_seed_fixtures.py` with the `eccodes`
PyPI wheel (**2.48.0**), whose encoder writes management 1 itself when the
values hold the `missingValue`. The value oracle is `<name>_expected.json`:
every decoded value from the wheel (`null` for a missing point), compared point
by point in `tests/decode_complex_missing.rs`. The wheel, not the pinned 2.34.1,
because the pin predates later decode fixes in eccodes' complex packing, so a
clean decode from it is not proof. The pinned 2.34.1 CLI decodes all three to the same values
at every point (the builder checks and records it in each file's `source`), so
there is no known divergence. The `.eccodes.ref.json` metadata snapshots stay on
the pin. eccodes and its samples are released under the Apache 2.0 license.

## `spectral_{complex,simple}_t63_*.grib2`: counts that disagree with the truncation (#2062)

Byte edits of `spectral_complex_t63.grib2` (template 5.51) and
`spectral_simple_t63.grib2` (5.50) above, made by
`tools/build_spectral_count_fixtures.py`, so they carry the same ECMWF sample
data under the same Apache License 2.0. Each changes one thing:

| Fixture | Edit |
|---|---|
| `spectral_complex_t63_values_100.grib2` | §5 numberOfValues (octets 6-9) 4160 to 100 |
| `spectral_complex_t63_values_9999.grib2` | §5 numberOfValues 4160 to 9999 |
| `spectral_complex_t63_points_100.grib2` | §3 numberOfDataPoints (octets 7-10) 4160 to 100 |
| `spectral_complex_t63_ts_100.grib2` | §5 `TS` (octets 31-34) 462 to 100 |
| `spectral_complex_t63_data_long.grib2` | §7 grown by eight zero octets |
| `spectral_complex_t63_data_short.grib2` | §7 cut by its last eight octets |
| `spectral_simple_t63_values_100.grib2` | §5 numberOfValues 4160 to 100 |
| `spectral_simple_t63_data_long.grib2` | §7 grown by eight zero octets |
| `spectral_simple_t63_data_short.grib2` | §7 cut by its last eight octets |

A §7 edit moves §7's length and §0's total length with it.

A triangular truncation `J` holds `(J+1)(J+2)` coefficient parts, which §3 and
§5 state again as their counts, and template 5.51's `TS` is the count its
sub-truncation `KS` fixes, `(KS+1)(KS+2)` (FM 92 GRIB2, templates 3.50, 5.50
and 5.51). The truncation lays the coefficients out and §7 is held to it, so a
count that disagrees is read by `J` and the reader says which count and what
it should be (`SpectralCoefficients::counts_disagree`,
`Grib2Reader::spectral_counts_disagree`, and `MessageInfo::counts_disagree`
through `Session`). §7 octets past the truncation's last value are named the
same way. A §7 too short for the truncation is refused.

**eccodes as oracle, not definition.** eccodes 2.34.1 aborts on both
`_values_` fixtures of template 5.51 (`grib_dump`: "assertion failed: `*len >=
i'" for 100, "`size2 == size'" for 9999), so neither has a snapshot; their
value oracle is the source fixture's decode, which `tests/spectral_counts.rs`
holds them to. The eccodes 2.48.0 wheel crashes on the 100 ("free(): invalid
pointer") and returns 9999 values for the 9999. Its `isMessageValid` is 0 for
the 9999, `_points_100` and `simple_t63_values_100` (ECC-2126: the values', §3's
and §5's counts must agree), and 1 for `_ts_100`, whose `TS` it does not check. On
`spectral_complex_t63_data_short.grib2` eccodes 2.34.1 reads past the end of
§7 and reports the source's values, where fieldglass refuses; on
`spectral_simple_t63_data_short.grib2` it errors "Data section size mismatch".
Both short fixtures are in `NO_VALUE_CHECK` in `tests/eccodes_reference.rs`;
every other fixture here has a `.eccodes.ref.json` from
`tools/regenerate-eccodes-snapshots.py`.

The same check finds a real case in this directory: `spectral_simple_t383.grib2`
above states 4160 in §5, the T63 sample's count, which the 2.48 wheel left in
place when `codes_set_values` installed 147,840 coefficients; §3 and §7 hold
T383's. Its decode is T383's, held to pyshtools, and it now says that §5
disagrees.

## `i_negative_latlon.grib2`, `i_negative_rotated_latlon.grib2` (+ `.eccodes.coords.json`)

Two grids whose rows scan east to west (§3 Flag Table 3.4 bit 1, scanning
mode 128). Each is a committed fixture, `regular_latlon_surface.grib2`
(template 3.0) and `rotated_latlon_surface.grib2` (template 3.1), with
`iScansNegatively` set and its first and last longitudes swapped: Lo1 = 30,
Lo2 = 0, the same 16 × 31 points as before, in the opposite order along each
row. The values are left as they were.

Built by `tools/build_grib2_i_negative_fixtures.py` with the `eccodes` PyPI
wheel (**2.48.0**). The wheel was used because it sets the keys from Python;
the pinned 2.34.1 CLI places both grids the same way (`grib_get_data`: the
regular grid's first row runs 30, 28, 26, … 0 and the rotated grid's starts
at 25.658906, 163.897888), so there is no known divergence. The
`.eccodes.ref.json` metadata snapshots are from the pin.

`<name>.eccodes.coords.json` holds the wheel's `latitudes` and `longitudes`
at the whole first and last rows and three points between, keyed by `(i, j)`
in stored order. It is the oracle for placing such a grid. Fieldglass does
not place these two families east to west yet: the kerchunk `grib` codec
refuses their coordinates (`crates/fieldglass/tests/kerchunk_grib.rs`), and
the general fix is tracked separately. eccodes and its samples are released
under the Apache 2.0 license.

## `../validator_fixtures/`: one fixture per GRIB2 rule (#2004)

Each file breaks one rule the reader checks (ADR-0022), for
`tests/validator.rs`. Every one is a committed, eccodes-written fixture from
this directory with a few octets changed by hand, because no encoder writes
these faults. `tools/build_grib2_validator_fixtures.py` builds them and lists
each edit beside the rule it breaks. The bases are
`rotated_latlon_surface.grib2`, `reduced_latlon_10deg.grib2`,
`ieee32_regular_latlon.grib2`, `healpix_n4_ring.grib2`,
`png_eta_lambert.grib2`, `multi_field_bitmap_254.grib2` and
`multi_field_repeat_4_7.grib2`; `first_field_base.grib2` is the first field
of `multi_field_bitmap_254.grib2` as a message of its own, unedited.

`validation_budget.grib2` (#2267) breaks no GRIB2 rule: it is eight copies
of `rotated_latlon_surface.grib2` with Ni and Nj (§3 octets 31-38) 8192 and
both point counts (§3 octets 7-10, §5 octets 6-9) 67,108,864, so each is a
constant field of the most points a field may hold, in 191 bytes. The file is
1,528 bytes and states 536,870,912 points. eccodes dumps all eight messages
(exit 0) without decoding them. It is the reproduction in #2267, byte for
byte. The validator checks a constant field without filling in its values and
counts it at nothing, so it checks all eight and never reaches its budget.
`validation_budget_decoded.grib2` breaks no GRIB2 rule either, and holds the
validator to its budget of decoded points: it is eight copies of
`complex_regular_latlon.grib2` (complex packing, template 5.2) with Ni and Nj
8192, both point counts 67,108,864, and its values in 67,108,864 groups of
one point, each 0 bits wide (§5 octets 32-47: 67,108,864 groups, group width
reference and width bits 0, length reference 1, increment 1, last group 1
long, length bits 0), whose references take 0 bits (§5 octet 20). No group
table takes a byte; §7 is one octet, 0, that nothing reads, so each message
is 223 bytes and the file 1,784. eccodes 2.34.1 decodes each to 67,108,864
values of 270.467 (`grib_ls -p numberOfValues,max,min,average`). The
validator checks a complex field by its groups without its values (#2314),
so each field's check steps through 67,108,864 groups and counts at that:
it checks the first field and stops at the second. (Until #2314 its fields
were one group 67,108,864 points long, with an 8-bit reference.)
`validation_budget_refused.grib2` reaches the same budget without decoding
anything: it is the first message of `validation_budget_decoded.grib2` with
§3 stating a 10000 x 10000 grid of 100,000,000 points, twice. eccodes dumps
both (exit 0). The first message is refused before its values are read and
counts at the cap, as its groups do too, so the 446-byte file's budget stops
at the second. It is what the conformance suite runs, so that no host
decodes 1 GiB there.

Three of them test the validating scan rather than one rule (#2266, #2268):

- `unread_between.grib2`: `healpix_n4_ring.grib2` with its ordering (§3
  octet 41) 200, which Code Table 3.12 reserves for local use, between a
  `rotated_latlon_surface.grib2` with §5 stating 495 values and one with §3
  stating 495 points. eccodes reads all three messages (exit 0, the
  ordering "Unknown code table entry"). The reader reads all three too, and
  refuses only to place the HEALPix grid (#2279); before that it stepped over
  the HEALPix message with no finding.
- `section_1_length_short.grib2`: `rotated_latlon_surface.grib2` with §1's
  length 3. eccodes dumps `section1Length = 3` at §1 octets 1-4 and then
  aborts.
- `repeat_cut_short.grib2`: `multi_field_repeat_4_7.grib2` cut after field
  2's §5 at byte 254, then `7777`, with §0's length set to 258, followed by
  `rotated_latlon_surface.grib2`. eccodes dumps field 1, then aborts on
  field 2 ("No final 7777"), so it does not place the cut message's §8; the
  test takes it from §0's length, and the four octets of every §8 eccodes
  dumps.

Beside each file the script writes `<name>.grib_dump_O.txt`, what the pinned
`grib_dump -O` (eccodes 2.34.1) prints for it with its exit status, and
`base_<name>.grib_dump_O.txt` for the unedited bases. The tests read each
finding's byte range off those dumps: from the fixture's own dump where
eccodes reads it, and from its base's where eccodes refuses it, since an edit
moves no section.

Where eccodes and FM 92 disagree, the reader follows FM 92. Known divergences,
each a committed case here:

- `repeat_begins_at_5.grib2`: a repeat of §5 to §7 under the previous §4.
  eccodes reads it as three fields; FM 92 (code form, Note 4) lets a repeat
  begin only at §2, §3 or §4, so the reader refuses it.
- `values_count_no_bitmap.grib2` and `point_count.grib2`: eccodes 2.34.1
  decodes both (`grib_get -p max` gives 273.15). The reader repairs the
  first, a §5 count of values one short of §3's, recording a `repaired`
  finding, and refuses the second, a §3 point count that is not Ni × Nj,
  because the grid cannot be laid out from it.
- `data_section_over_end.grib2`: a §7 whose length runs into the `7777`.
  eccodes' `grib_get_data` decodes it while `grib_get` refuses it ("No final
  7777"); the reader reads it as written and records a `suspicious` finding.

eccodes opens `edition_3`, `point_limit`, `template_value` (HEALPix
`Nside` 0) and `data_packing` (a §7 that is not a PNG stream) and dumps
them; it does not check them on open.

eccodes refuses or cannot open `end_marker_missing`, `total_length_*`,
`section_length_past_message`, `section_order`, `bitmap_previous_missing` and
both `resume_*` files, as the reader does on a normal open; `data_short` and
`values_count_bitmap` it decodes with an error ("Data section size
mismatch"); `code_table_reserved` (IEEE precision 4, which Code Table 5.7
reserves) it opens and does not decode. eccodes and its samples are released
under the Apache 2.0 license.
