# Test fixture provenance

Ten real GRIB messages, each the bytes a record of a sidecar in
`crates/fieldglass-fetchplan/tests/fixtures/` points at, so a plan can be
checked against what it fetches. They live here because the umbrella crate
reads them and `fieldglass-fetchplan` does not, which keeps them out of the
fetchplan package (#1132). The sidecars they were taken from stay with
fetchplan, whose `NOTICE.md` carries their provenance. Each section below says
how the message was taken.

## NOAA / NCEP messages (public domain)

Works of the U.S. Government, not subject to copyright protection in the United
States (17 U.S.C. § 105), and redistributed by the NOAA Open Data Dissemination
(NODD) program on AWS Open Data with no restrictions.

### `gfs_0p25_rh_2mb.grib2`

Record 107 of `gfs_0p25.idx` (`RH:2 mb:anl`), fetched on 2026-10-16 from the
object that sidecar describes,
`https://noaa-gfs-bdp-pds.s3.amazonaws.com/gfs.20260904/00/atmos/gfs.t00z.pgrb2.0p25.f000`,
with `Range: bytes=76032983-76033192`: from the record's offset to one byte
before record 108's. Unmodified, 210 bytes, SHA-256
`55e074b163aec826a51805cd1a8414c79c331585f16707c0c4c10882f1e700cd`. The live
sidecar was fetched again the same day and is byte-identical to the committed
one, so the offsets are the ones this message sits at.

It was picked for its size. Relative humidity at 2 hPa is zero everywhere, so
the message is a constant field of 1,038,240 points in complex packing with
spatial differencing (5.3), one of the smallest records in the product; most
are hundreds of kilobytes. eccodes 2.34.1 (`grib_ls`) reads it as `r` on `isobaricInhPa` level 2,
2026-09-04 00Z, minimum and maximum 0. The browser host's planner test
(`crates/fieldglass-wasm/tests/node/fetchplan.mjs`) and the umbrella's
(`crates/fieldglass/tests/fetch_plan_wire.rs`) select this record, build its
`Range` header, verify its envelope on these bytes and decode it (#1081).

### `gefs_chem_0p25_pmtc_sfc.grib2`

Record 22 of `gefs_chem_a2d_0p25.idx` (`PMTC:surface:anl:aerosol=Dust dry:aerosol_size <1e-05:`),
fetched on 2026-10-17 from the object that sidecar describes,
`https://noaa-gefs-pds.s3.amazonaws.com/gefs.20260904/00/chem/pgrb2ap25/gefs.chem.t00z.a2d_0p25.f000.grib2`,
with `Range: bytes=13921007-14137554`: from the record's offset to one byte
before record 23's. Unmodified, 216,548 bytes, SHA-256
`411c4d3228ebe1df466fe4782cd097eda7731e8a82ef2a7799747e15d89ce9b4`. It is the
smallest record in the product; the whole object was read once to find it and
was not kept.

eccodes 2.34.1 (`grib_dump -O`, `grib_get`) reads it as product template 4.48,
discipline 0, category 13 (aerosols), NCEP-local number 192 (`pmtc`,
particulate matter coarse), constituent type 62001, size below 10 × 10⁻⁶ m,
no wavelength interval, first fixed surface 1 (ground or water surface), second
surface missing, 2026-09-04 00Z, step 0, 1,038,240 values, minimum 0.000127789,
maximum 1359.05. Packing is complex with spatial differencing (5.3).

It is the aerosol half of `crates/fieldglass/tests/verify_message_real_pairs.rs`
(#1126): a correct line whose level was refused as a stale sidecar before that
issue, on a template the reader did not parse then. Since #1130 the reader
parses 4.48, and the same file pins what it reads (`message_fingerprint.rs`)
against this `grib_dump -O` output from eccodes 2.34.1:

```text
10        parameterCategory = 13 [Aerosols (grib2/tables/2/4.1.0.table) ]
11        parameterNumber = 192 [Unknown code table entry (grib2/tables/2/4.2.0.13.table) ]
12-13     constituentType = 62001 [Unknown code table entry () ]
14        typeOfSizeInterval = 0 [Below lower limit (grib2/tables/2/4.91.table) ]
15        scaleFactorOfFirstSize = 6
16-19     scaledValueOfFirstSize = 10
20        scaleFactorOfSecondSize = 0
21-24     scaledValueOfSecondSize = 0
25        typeOfWavelengthInterval = 255 [Missing (grib2/tables/2/4.91.table) ]
36        typeOfGeneratingProcess = 2 [Forecast (grib2/tables/2/4.3.table) ]
42        indicatorOfUnitOfTimeRange = 1 [Hour (grib2/tables/2/4.4.table) ]
43-46     forecastTime = 0
47        typeOfFirstFixedSurface = 1 [Ground or water surface (grib2/tables/2/4.5.table , grib2/tables/local/kwbc/1/4.5.table) ]
48        scaleFactorOfFirstFixedSurface = 0
49-52     scaledValueOfFirstFixedSurface = 0
53        typeOfSecondFixedSurface = 255 [Missing (grib2/tables/2/4.5.table , grib2/tables/local/kwbc/1/4.5.table) ]
```

The real-pair tests accept it against record 22 and refuse it against records
21, 23, 24 and 25 of the same cycle (another name, or for 24 the same name and
size of another aerosol type) and against record 26's level.

### `nbm_core_co_apcp_prob.grib2`, `nbm_core_co_apcp.grib2`

Lines 51 and 68 of `nbm_core_co.idx`, fetched on 2026-10-20 from the object
that sidecar describes,
`https://noaa-nbm-grib2-pds.s3.amazonaws.com/blend.20260904/00/core/blend.t00z.core.f001.co.grib2`.
The live sidecar was fetched again the same day and is byte-identical to the
committed one. Each runs from the record's offset to one byte before the next
record's, unmodified:

| File | Line | `Range` | Bytes | SHA-256 |
|---|---|---|---|---|
| `nbm_core_co_apcp_prob.grib2` | 51, `APCP:surface:0-1 hour acc fcst:prob >0.254:prob fcst 255/255` | `bytes=65070481-66012448` | 941,968 | `c9bb065e43611d6204354f18f7e37328f3af94d112848998606539e8b45656d8` |
| `nbm_core_co_apcp.grib2` | 68, `APCP:surface:0-1 hour acc fcst:` | `bytes=80562882-82139117` | 1,576,236 | `2e72ef84e17a1f95e22580b467b6becd6c5e10b5a804ffa41576e389eda9e4ed` |

eccodes 2.34.1 (`grib_ls`, `grib_get`) reads both as `tp` (discipline 0,
category 1, number 8) on the ground (surface type 1), 2026-09-04 00Z, step
range 0-1 accumulated (statistical process 1, one hour), 3,744,965 values. The
first is product template 4.9, probability type 1 (above the upper limit),
upper limit scale factor 3 and scaled value 254, so above 0.254 kg m-2, values
0 to 100; the second is template 4.8, values 0 to 39.116.

They are the probability half of
`crates/fieldglass/tests/verify_message_real_pairs.rs` (#1117): two lines with
the same name, level, window and cycle that only the probability block tells
apart. They are the pair the issue names.

### `gefs_p01_0p50_icetk.grib2`

Record 63 of `gefs_p01_0p50.idx` (`ICETK:surface:anl:ENS=+1`), fetched on
2026-10-21 from the object that sidecar describes,
`https://noaa-gefs-pds.s3.amazonaws.com/gefs.20260904/00/atmos/pgrb2ap5/gep01.t00z.pgrb2a.0p50.f000`,
with `Range: bytes=12095249-12119362`: from the record's offset to one byte
before record 64's. Unmodified, 24,114 bytes, SHA-256
`2067184a3c45a4bcd2cc73a0533451dde68accdd91beed6081833069b2b54d5a`. The live
sidecar was fetched again the same day and is byte-identical to the committed
one. It is the smallest record in the sidecar.

eccodes 2.34.1 (`grib_get`) reads it as product template 4.1, type of
ensemble forecast 3 (positive perturbation), perturbation number 1 of 30,
discipline 10, category 2, number 1 (ice thickness), on the ground (surface
type 1), 2026-09-04 00Z, step 0, 259,920 values, minimum 0, maximum 5, packed
complex with spatial differencing (5.3).

It is the ensemble half of `crates/fieldglass/tests/verify_message_real_pairs.rs`
(#1117): `ENS=+1` against the member block, and the line without it.

## ECMWF messages (CC-BY-4.0)

ECMWF open data is published under the Creative Commons Attribution 4.0
International license (CC BY 4.0); see
<https://www.ecmwf.int/en/forecasts/datasets/open-data>. Attribution: ECMWF.

### `ecmwf_ifs_0p25_r_50hpa.grib2`, `ecmwf_ifs_0p25_mx2t3.grib2`

Two records of `ecmwf_ifs_0p25_oper.index`, fetched on 2026-10-17 from the
object that index describes. `data.ecmwf.int` keeps only the last few days, so
both came from ECMWF's open-data mirror on AWS, which keeps the archive:
`https://ecmwf-forecasts.s3.amazonaws.com/20260904/00z/ifs/0p25/oper/20260904000000-0h-oper-fc.grib2`.
The mirror's copy of the index
(`…/20260904000000-0h-oper-fc.index`) was fetched the same day and is
byte-identical to the committed one, so the offsets are the ones these
messages sit at. Each is the record's `_offset` for its `_length`, unmodified:

| File | Record | `Range` | Bytes | SHA-256 |
|---|---|---|---|---|
| `ecmwf_ifs_0p25_r_50hpa.grib2` | line 97, `r`, `pl` `50` | `bytes=68405631-68487398` | 81,768 | `db174329abf6972c8240f6518c28888967778943b37dd4a46c94ac491659eeb6` |
| `ecmwf_ifs_0p25_mx2t3.grib2` | line 11, `mx2t3`, `sfc` | `bytes=5038129-5038352` | 224 | `c3d28075fff9505186bae947e95366c461a8308dcd23098f445669935db46597` |

eccodes 2.34.1 (`grib_ls`) reads the first as `r` on `isobaricInhPa` level 50
(first fixed surface 100, scaled value 5000 Pa), minimum 0.462906, maximum
131.463, and the second as `mx2t3` on `heightAboveGround` level 2 (surface 103),
step range 0-3, a constant field of 0. Both are CCSDS-packed (5.42), 2026-09-04
00Z.

They are the ECMWF half of `crates/fieldglass/tests/verify_message_real_pairs.rs`
(#1093). The isobaric one is the smallest `pl` record in the index; the other
is a single-level field that is not on the ground, which is what an ECMWF `sfc`
means and what a reading of `sfc` as WMO surface type 1 refuses.

### `ecmwf_ifs_0p25_mn2t3.grib2`, `ecmwf_ifs_0p25_sot_sol3.grib2`

Two more records of the same index, fetched on 2026-10-20 from the same AWS
mirror object. The mirror's index was fetched again that day and is still
byte-identical to the committed one. Each is the record's `_offset` for its
`_length`, unmodified:

| File | Record | `Range` | Bytes | SHA-256 |
|---|---|---|---|---|
| `ecmwf_ifs_0p25_mn2t3.grib2` | line 13, `mn2t3`, `sfc` | `bytes=5746311-5746534` | 224 | `83a028fc9fd13ba1c68130c321fe67390e45cd411f59b06bd7e65e8f2e228633` |
| `ecmwf_ifs_0p25_sot_sol3.grib2` | line 4, `sot`, `sol` `3` | `bytes=1418371-2043658` | 625,288 | `ab4a6e4b48f4722e767d574baf74b55d61cead50c6729bdd9a3c298c49ce803d` |

eccodes 2.34.1 (`grib_ls`, `grib_get`) reads the first as `mn2t3`: discipline
0, category 0, number 0 like `mx2t3`, product template 4.8 with statistical
process 3 (minimum) over 3 hours where `mx2t3` has 2 (maximum), surface 103 at
2 m, step range 0-3, a constant field of 0. It reads the second as `sot`
(discipline 2, category 3, number 18) on the layer between soil levels 2 and 3
(first and second fixed surface type 151, scaled values 2 and 3), which eccodes
reports as `level` 3 and MARS as `levelist` 3: eccodes aliases a soil layer's
level to its bottom (ECC-854). Minimum 216.183, maximum 325.871. Both are
CCSDS-packed (5.42), 2026-09-04 00Z, tables version 32.

They are the parameter and soil-level half of
`crates/fieldglass/tests/verify_message_real_pairs.rs` (#1116): `mx2t3` against
`mn2t3` bytes, and `sol 1` against `sol 3` bytes.

### `ecmwf_ifs_0p25_vsw_sol1.grib2`

Line 69 of the same index, `vsw` on `sol` `1`, fetched on 2026-10-21 from the
same AWS mirror object, whose index was fetched again that day and is still
byte-identical to the committed one. The record's `_offset` for its `_length`,
`Range: bytes=45216327-45693667`, unmodified, 477,341 bytes, SHA-256
`db4171044a6a6503e9277af41e31600d7c52109ae2e481909e269950d487b2f1`.

eccodes 2.34.1 (`grib_get`) reads it as `vsw` (discipline 2, category 0,
number 25), product template 4.0, on the
layer between soil levels 0 and 1 (first and second fixed surface type 151,
scaled values 0 and 1), `level` 1, 2026-09-04 00Z, step 0, minimum 0, maximum
0.764893, CCSDS-packed (5.42), tables version 32. The top soil layer is coded
as a layer too, so it is numbered by its bottom like `sol 3`.

It is the second soil fixture of
`crates/fieldglass/tests/verify_message_real_pairs.rs` (#1116).

### `ecmwf_ifs_0p25_10u.grib2`, `ecmwf_ifs_0p25_msl.grib2`, `ecmwf_ifs_0p25_str.grib2`

Three more records of `ecmwf_ifs_0p25_oper.index`, fetched on 2026-10-21 from
the same AWS mirror object, whose index was fetched again that day and is
still byte-identical to the committed one. Each is the record's `_offset` for
its `_length`, unmodified:

| File | Record | `Range` | Bytes | SHA-256 |
|---|---|---|---|---|
| `ecmwf_ifs_0p25_10u.grib2` | line 33, `10u`, `sfc` | `bytes=19248396-19990385` | 741,990 | `02101bd301878789754a1d151714503341878c28ef24c4a3838fe82e2cd9a0c7` |
| `ecmwf_ifs_0p25_msl.grib2` | line 3, `msl`, `sfc` | `bytes=897075-1418370` | 521,296 | `38784131f5bebfe95768cea9c38679c17b42e056ef3d82bcc0fa1358bf08840b` |
| `ecmwf_ifs_0p25_str.grib2` | line 99, `str`, `sfc` | `bytes=68948951-68949174` | 224 | `3fb2a60f07f4e1b7f23944feb6bd3f1c15fc67c1c3951c6302a9f32ae7346ef7` |

eccodes 2.34.1 (`grib_ls`) reads them as `10u` (discipline 0, category 2,
number 2, surface 103 at scaled value 10, scale factor 0, minimum -32.696,
maximum 36.7415), `msl` (0.3.0, surface 101 with its value coded missing,
minimum 95438.1, maximum 103810) and `str` (0.5.5, product template 4.8,
statistical process 1, surface 1, a constant field of 0). The first two are
template 4.0. All three are CCSDS-packed (5.42), 2026-09-04 00Z, step 0,
tables version 32. eccodes 2.48.0 (the PyPI wheel) gives the same three names.

They are the shared-codes half of
`crates/fieldglass/tests/verify_message_real_pairs.rs` (#1298): `100u` on the
`10u` bytes, `sp` on `msl`'s and `ttr` on `str`'s, each a neighboring record
whose codes are the same and whose surface is not.

### `ecmwf_ifs_0p25_tpg100.grib2`

The `tpg100` record of the same run's ensemble probability index, committed as
`crates/fieldglass-fetchplan/tests/fixtures/ecmwf_ifs_0p25_enfo_ep_tpg100.index`,
fetched on 2026-10-21 from
`https://ecmwf-forecasts.s3.amazonaws.com/20260904/00z/ifs/0p25/enfo/20260904000000-240h-enfo-ep.grib2`.
The record's `_offset` for its `_length`, `Range: bytes=385882941-385893887`,
unmodified, 10,947 bytes, SHA-256
`820264e678665d7728723f67fdd7961448f63f41fc1ca05ee5a3adc2a8234625`.

eccodes 2.34.1 (`grib_ls`) reads it as `tpg100`: discipline 0, category 1,
number 52 (as `tp`), product template 4.9, statistical process 1, surface 1,
probability type 3 above a lower limit of scaled value 100 at scale factor 0,
step range 12-36, minimum 0, maximum 99, CCSDS-packed (5.42), 2026-09-04 00Z,
tables version 32. eccodes 2.48.0 gives the same name.

It is the probability half of
`crates/fieldglass/tests/verify_message_real_pairs.rs` (#1298): `tp`, `tpg50`
and `tpg25` against its probability block.

### `ecmwf_ifs_0p25_waef_swhg8.grib2`

The `swhg8` record of the same run's wave ensemble probability index,
committed as
`crates/fieldglass-fetchplan/tests/fixtures/ecmwf_ifs_0p25_waef_ep_swhg8.index`,
fetched on 2026-10-21 from
`https://ecmwf-forecasts.s3.amazonaws.com/20260904/00z/ifs/0p25/waef/20260904000000-240h-waef-ep.grib2`.
The record's `_offset` for its `_length`, `Range: bytes=13947266-14085239`,
unmodified, 137,974 bytes, SHA-256
`49a68dda49772baad3b4efc3071e7e32773a3b05f43493ee0e5923a66b6ec5e0`.

eccodes 2.34.1 (`grib_ls`) reads it as `swhg8`: discipline 10, category 0,
number 3 (significant wave height), product template 4.5, surface 101 (mean
sea level), probability type 3 above a lower limit of scaled value 8 at scale
factor 0, step 12, minimum 0, maximum 100, CCSDS-packed (5.42), 2026-09-04
00Z, tables version 32. eccodes 2.48.0 gives the same name.

It pins the surface ECMWF writes for these probabilities, which eccodes 2.48
no longer requires, in `verify_message_real_pairs.rs` (#1298).

### `ecmwf_aifs_single_0p25_mcc.grib2` and `ecmwf_aifs_ens_0p25_cf_hcc.grib2`

ECMWF AIFS medium and high cloud cover, from the same 2026-09-04 00Z run,
step 6, each the record of one committed index line (#1323):

| File | Index line | Object | Range | Bytes | SHA-256 |
|---|---|---|---|---|---|
| `ecmwf_aifs_single_0p25_mcc.grib2` | `ecmwf_aifs_single_0p25_oper_mcc.index` | `aifs-single/0p25/oper/20260904000000-6h-oper-fc.grib2` | `bytes=42691398-43990511` | 1,299,114 | `34e1eab734c0a2fb36cc03e40a7d419603df484600608f6d8c168e72fca781c1` |
| `ecmwf_aifs_ens_0p25_cf_hcc.grib2` | `ecmwf_aifs_ens_0p25_cf_hcc.index` | `aifs-ens/0p25/enfo/20260904000000-6h-enfo-cf.grib2` | `bytes=84789446-85995752` | 1,206,307 | `24ff48a00cadabb85340ef65c81381c04be878a076d4c79f2c52b29998b4db86` |

Both objects are under `https://ecmwf-forecasts.s3.amazonaws.com/20260904/00z/`,
fetched on 2026-10-21 by the line's `_offset` for its `_length`, unmodified.

eccodes 2.34.1 (`grib_ls`) reads the first as `mcc` (paramId 3074, 0.6.4) on
the layer from isobaric 80000 Pa to isobaric 45000 Pa (`typeOfLevel`
`mediumCloudLayer`), and the second as `hcc` (3075, 0.6.5) from isobaric
45000 Pa to the nominal top of the atmosphere (surface 8, value missing,
`highCloudLayer`). Both give `levtype` `sfc`, product template 4.0 for `mcc`
and 4.1 (control, member 0) for `hcc`, minimum 0, maximum 100, CCSDS-packed
(5.42), tables version 36. eccodes 2.48.0 (the PyPI wheel) gives the same
names, layers and `levtype`.

CC BY 4.0, as above. Attribution: ECMWF. They are the AIFS pairs in
`verify_message_real_pairs.rs`: each line holds on its own bytes although
the first surface is isobaric, and the other cloud layer's name is refused.

### `ecmwf_ifs_0p25_pf_asn_40.grib2`, `ecmwf_ifs_0p25_pf_ro_48.grib2`, `ecmwf_ifs_0p25_em_ws250.grib2`, `ecmwf_ifs_0p25_es_ws250.grib2`

IFS ensemble members, mean and standard deviation from the same 2026-09-04
00Z run, each the record of one line of a committed index (#1304):

| File | Index line | Object | Range | Bytes | SHA-256 |
|---|---|---|---|---|---|
| `ecmwf_ifs_0p25_pf_asn_40.grib2` | `ecmwf_ifs_0p25_enfo_ef_pf.index`, line 1 | `ifs/0p25/enfo/20260904000000-6h-enfo-ef.grib2` | `bytes=1615684129-1615750673` | 66,545 | `706f27bb42193bab6717ccfd47cc0ab40368b06de36043726aeb2410124082c6` |
| `ecmwf_ifs_0p25_pf_ro_48.grib2` | `ecmwf_ifs_0p25_enfo_ef_pf.index`, line 2 | `ifs/0p25/enfo/20260904000000-6h-enfo-ef.grib2` | `bytes=2328062415-2328145791` | 83,377 | `ac71e4f3e8d9b9e24766198e499e99a6def0b3778f8380e7a9261ee0776aa4c9` |
| `ecmwf_ifs_0p25_em_ws250.grib2` | `ecmwf_ifs_0p25_enfo_ep_ws250.index`, line 1 | `ifs/0p25/enfo/20260904000000-240h-enfo-ep.grib2` | `bytes=448977074-449124440` | 147,367 | `06492b84dab238f5235dd76edbd9b3741f6c23ddde47fee11f72ae8cf26b68a1` |
| `ecmwf_ifs_0p25_es_ws250.grib2` | `ecmwf_ifs_0p25_enfo_ep_ws250.index`, line 2 | `ifs/0p25/enfo/20260904000000-240h-enfo-ep.grib2` | `bytes=453780910-454035786` | 254,877 | `fb1cdbc323ae4b1e77fa7f4e585b0e461300b102ec610911aaf20acf16e11a41` |

All four objects are under `https://ecmwf-forecasts.s3.amazonaws.com/20260904/00z/`,
fetched on 2026-11-01 by the line's `_offset` for its `_length`, unmodified.

eccodes 2.34.1 (`grib_ls`) reads them as follows, each CCSDS-packed (5.42),
tables version 32, 51 forecasts in the ensemble, with `marsType` from the
local section (2) matching the index line's `type`:

* `asn` (paramId 32, local 0.19.192), surface, step 6: product template
  4.1, Code Table 4.6 type 255 (missing), perturbation number 40.
* `ro` (205, local 2.0.201), surface, step range 0-6: template 4.11, type
  255, perturbation number 48.
* `ws` (10, 0.2.1) at 250 hPa, step 228, `em`: template 4.2, Code Table 4.7
  derived forecast 0 (unweighted mean of all members).
* `ws` at 250 hPa, step 228, `es`: template 4.2, derived forecast 2
  (standard deviation with respect to the cluster mean). eccodes' own encoder
  writes 4 (spread of all members) for `es` (`G2Eps::pack_long`,
  `G2MarsLabeling::extra_set` in 2.45.0), so the check takes both.

CC BY 4.0, as above. Attribution: ECMWF. They are the `type` pairs in
`verify_message_real_pairs.rs`: each line holds on its own bytes, and the
same line under another `type` is refused. One test edits one octet of a copy
in memory, never the committed file: `gefs_p01_0p50_icetk.grib2` with §4
octet 35 (the Code Table 4.6 type) set to 255 is a non-ECMWF member with the
type missing. The IFS control is the published one below.

### `ecmwf_ifs_0p25_cf_ro.grib2`

The IFS ensemble's control forecast of `ro` over hours 0 to 6, from the
2025-01-01 00Z run, the record of the one line of
`crates/fieldglass-fetchplan/tests/fixtures/ecmwf_ifs_0p25_enfo_ef_cf.index`
(#1552). Fetched on 2026-11-01 from
`https://ecmwf-forecasts.s3.amazonaws.com/20250101/00z/ifs/0p25/enfo/20250101000000-6h-enfo-ef.grib2`
with `bytes=736654784-736744039`, the line's `_offset` for its `_length`,
unmodified: 89,256 bytes, SHA-256
`95009ccf19fa69485ee79d93a0492aa62a65fda2a3a2c176aa5c0653f907d773`.

eccodes 2.34.1 (`grib_ls`) reads it as center `ecmf`, `marsType` `cf`,
`marsStream` `enfo`, `ro` (paramId 205, local 2.0.201), surface, step range
0-6 (accumulation over 6 hours): product template 4.11, Code Table 4.6 type
255 (missing), perturbation number 0, 51 forecasts in the ensemble,
CCSDS-packed (5.42), tables version 33. So IFS writes its control as it
writes its members, with the type missing and member 0, which is what the
`cf` check and wgrib2's `ENS=low-res ctl` rewrite are tested against.

CC BY 4.0, as above. Attribution: ECMWF.

### `ecmwf_ifs_0p25_fc_asn.grib2`

The IFS operational forecast of `asn` at step 6, from the 2026-09-04 00Z run
the ensemble `asn` member 40 above is from, the record of the one line of
`crates/fieldglass-fetchplan/tests/fixtures/ecmwf_ifs_0p25_oper_fc_asn.index`
(#1553). Fetched on 2026-11-01 from
`https://ecmwf-forecasts.s3.amazonaws.com/20260904/00z/ifs/0p25/oper/20260904000000-6h-oper-fc.grib2`
with `bytes=30989993-31053038`, the line's `_offset` for its `_length`,
unmodified: 63,046 bytes, SHA-256
`6731b2d194bc7fcd8e309be56adebe3c983b120566cb3971ffae7073ce4c40cb`.

eccodes 2.34.1 (`grib_ls`) reads it as `marsType` `fc`, `marsStream` `oper`,
`asn` (paramId 32, local 0.19.192), surface, step 6: product template 4.0,
CCSDS-packed (5.42), tables version 32. It agrees with member 40 on name,
level and step and differs in the ensemble block, so its `fc` line holds on
it and is refused on the member's bytes.

CC BY 4.0, as above. Attribution: ECMWF.

## Built wind fixtures

### `uv_pairs.grib2`, `uv_pairs.grib1`

Not real products. Each is a committed message repeated four times with its
parameter octets rewritten, concatenated into one file, by
`tools/build_conformance_uv_fixtures.py` (rerun it to regenerate; it needs only
the standard library). The grid and packed values are the source message's
and are never read by what they test, which is `vector_pairing` and the
conformance suite's `vectorPairing` cases (#1205): no committed GRIB file holds
a wind component, and the suite names a fixture file rather than building bytes
in memory as `tests/vector_pairing.rs` does.

| File | Source | Messages |
|---|---|---|
| `uv_pairs.grib2` | `gfs_c255_latlon.grib2` (NOAA/NCEP, public domain) | 0 UGRD (0-2-2), 1 VGRD (0-2-3), 2 wind speed (0-2-1), 3 as committed |
| `uv_pairs.grib1` | `j_consecutive_latlon.grib1` (built, see the GRIB1 `NOTICE.md`) | 0 `10u` (165), 1 `10v` (166), 2 `10si` (207), 3 as committed (`2t`, 167) |

### `uv_mismatch.grib2`, `uv_mismatch.grib1`, `uv_members.grib2`, `uv_members.grib1`

Not real products. Built the same way and by the same script as `uv_pairs`,
with the level, time and member octets rewritten as well, for
`vector_mismatch` and the `vectorMismatch` cases in
`conformance/suite.json` (#1140). In GRIB2 the level is §4 octets
23-28 (first surface type, scale and value) and 29-34 (a layer's second
surface), the forecast time octets 19-22, the reference hour §1 octet 17, and
the ensemble member §4 octet 36 of template 4.1. In GRIB1 the level is PDS
octets 10-12 and P1 octet 19, and the ensemble member is in the center's PDS
extension (#1793): octet 50 of ECMWF's local definition 1, and octets 42-43
(type and identification number) of NCEP's ensemble extension. A value written
as all ones is coded missing.

| File | Source | Messages |
|---|---|---|
| `uv_mismatch.grib2` | `gfs_c255_latlon.grib2` (NOAA/NCEP, public domain) | 0 UGRD at 10 m, +204h; 1 VGRD at 10 m, +204h; 2 VGRD at 850 hPa (85000 Pa), +204h; 3 VGRD at 10 m, +210h; 4 VGRD at 850 hPa, +210h; 5 VGRD at 10 m stated as 100 with scale 1; 6 VGRD at 10 m, +198h from 12Z; 7 UGRD at 0.3 m stated as 3 with scale 1; 8 VGRD at 0.3 m stated as 30 with scale 2; 9 VGRD on the ground (type 1); 10 VGRD with its first surface missing (255); 11 VGRD at a height above ground with its scale and value missing; 12 UGRD in the layer from 10 m to the ground, ground value 5; 13 VGRD in the same layer, ground value 9. All but 6 are +204h from 06Z |
| `uv_mismatch.grib1` | `j_consecutive_latlon.grib1` (built, see the GRIB1 `NOTICE.md`) | 0 `10u` at 10 m (105), P1 0; 1 `10v` the same; 2 `10v` at 850 hPa (100); 3 `10v` at 10 m, P1 6; 4 `10v` at 850 hPa, P1 6; 5 `10v` on the ground (level type 1), value octets 0; 6 the same with value octets 5; 7 `10v` with its level type coded missing (255) |
| `uv_members.grib2` | `ensemble_member_4_1.grib2` (built, see the GRIB2 `NOTICE.md`) | 0 UGRD (0-2-2) member 1; 1 VGRD (0-2-3) member 1; 2 VGRD member 7 |
| `uv_members.grib1` | `ensemble_member_ecmwf.grib1` message 0 and `ensemble_member_ncep.grib1` messages 3 and 4 (built, see the GRIB1 `NOTICE.md`) | 0 `10u` (165) ECMWF member 1; 1 `10v` (166) ECMWF member 1; 2 `10v` ECMWF member 7; 3 NCEP UGRD (table 2, 33) p1 (type 3, identification 1); 4 NCEP VGRD (34) p5 (type 3, identification 5). eccodes 2.34.1 reads `number` 1, 1 and 7 for the ECMWF messages, and `type` 3 with `identificationNumber` 1 and 5 for the NCEP ones |

### `uv_derived.grib2`

Not a real product. Built by the same script, for `vector_mismatch`'s
`derived_forecast` and the `uv_derived_grib2` cases in
`conformance/suite.json` (#1794): a derived forecast (Code Table
4.7, §4 octet 35 of templates 4.2 and 4.12) against a member and against
another derived forecast. No committed GRIB2 file holds a 4.2 message small
enough to repeat, so the 4.2 messages are `ensemble_member_4_1.grib2` (built,
see the GRIB2 `NOTICE.md`) rewritten as 4.2 by hand: the template number
(octets 8-9) set to 2, the ensemble type and perturbation number (octets 35-36)
replaced by the one derived-forecast octet, the count of members (20, 4.1's
octet 37) kept as octet 36, and the §4 and §0 lengths one octet shorter. The
4.12 message is `derived_max_4_12.grib2` (built, see the GRIB2 `NOTICE.md`)
with its parameter rewritten. Every message is on the sources' 16 × 31 grid at
their reference time, 2008-02-06 12:00, with the sources' packed values.

| Message | Template | Parameter | Derived forecast or member |
|---|---|---|---|
| 0 | 4.2 | UGRD (0-2-2) | 0, unweighted mean of all members |
| 1 | 4.2 | VGRD (0-2-3) | 0, unweighted mean of all members |
| 2 | 4.1 | VGRD | member 7 |
| 3 | 4.2 | VGRD | 4, spread of all members |
| 4 | 4.2 | VGRD | 255, missing |
| 5 | 4.12 | VGRD | 0, unweighted mean of all members, a 0-6 h maximum |
| 6 | 4.1 | UGRD | member 1 |

eccodes 2.34.1 (`grib_ls -p productDefinitionTemplateNumber,derivedForecast,perturbationNumber,numberOfForecastsInEnsemble`)
decodes every message and agrees with the column above: `derivedForecast` 0, 0,
4, 255 and 0 on messages 0, 1, 3, 4 and 5, `perturbationNumber` 7 and 1 on
messages 2 and 6, and 20 members on all seven. Its `min`, `max` and `average`
of every message are the sources' (270.467, 311.099, 291.585), so the
shortened §4 leaves the data sections where they were. 8,356 bytes, SHA-256
`d205cb1b383692f4a569ef741d44b98e61c2f0e98a88ac800c7d67836098e3f5`.

### `uv_frames.grib2`, `uv_lambert.nc`

Not real products. Built by the same script, for `Session::vectors_lonlat`,
`tests/vectors_lonlat.rs` and the `vectors` cases in `conformance/suite.json`
(#2201): a pair whose two halves state different component frames, a pair
over a map on another grid, and CF's `x_wind` and `y_wind` on a Lambert grid.

`uv_frames.grib2` is four messages. 0, 1 and 2 are `eta_lambert_msg0.grib2`
(NOAA Eta, public domain; see the GRIB2 `NOTICE.md`), a GDS template 3.30
Lambert conformal grid of 93 × 65, with the parameter rewritten and the
resolution and component flags (§3 octet 47 of template 3.30) set or cleared
at bit 0x08, which says whether u and v run along the grid's axes. 3 is
`regular_latlon_surface.grib2` as committed, on a 16 × 31 grid.

| Message | Parameter | Components |
|---|---|---|
| 0 | UGRD (0-2-2) | grid-relative (flag 0x08 set) |
| 1 | VGRD (0-2-3) | grid-relative (flag 0x08 set) |
| 2 | VGRD (0-2-3) | earth-relative (flag 0x08 clear) |
| 3 | as committed (0-0-0) | earth-relative |

eccodes 2.34.1 (`grib_get -p parameterCategory,parameterNumber,gridType,Ni,Nj,uvRelativeToGrid`)
agrees: `uvRelativeToGrid` 1, 1, 0 and 0, on `lambert` 93 × 65 for the first
three and `regular_ll` 16 × 31 for the last. 31,224 bytes, SHA-256
`d3b28fdbf7af123a2ee1d2040167bb8c860a23d533251bbafa4d1061bcb662e1`.

`uv_lambert.nc` is a NetCDF classic (CDF-1) file the script writes from
nothing: a CF `lambert_conformal_conic` grid mapping (standard parallels 33
and 45, central meridian -97, origin latitude 40, sphere of radius 6,371,229 m)
over projected `x` (4 points) and `y` (3 points) 1,000 km apart, and nine
variables. `gx` (`x_wind`) and `ue` (`eastward_wind`) are 10 everywhere, `gy`
(`y_wind`) and `vn` (`northward_wind`) 0, all on (`y`, `x`); `far` has no
`standard_name` and is 2 × 2 on axes of its own. `ut` (`eastward_wind`) and
`vt` (`northward_wind`) are on (`t`, `y`, `x`) with two time steps: 10 and 0
at the first, 20 and 5 at the second. `up` (`eastward_wind`) and `vp`
(`northward_wind`) are 1 everywhere on `lat` (90, 0, -90) and `lon` (0, 90,
180, 270), a latitude and longitude grid two of whose rows are poles.
netCDF4-python reads it as `NETCDF3_CLASSIC` with these dimensions,
attributes and values. 3,136 bytes, SHA-256
`babb45c7235bbaa540140f3bc86d75ec26c23efc1f4b3747555a0b3d51e559da`.

### `pressure_levels.nc`

Not a real product. Built by the same script, written from nothing as
`uv_lambert.nc` is, for the `pressure_pa` cases in `conformance/suite.json`
(#2440). A NetCDF classic (CDF-1) file: `t` (`air_temperature`, K) on `plev`
(100000, 85000, 50000 Pa, `air_pressure`, `positive = "down"`), `lat` (10, 20)
and `lon` (30, 40), with 288 to 291 on the first level, 279 to 282 on the
second and 252 to 255 on the third. netCDF4-python reads it as
`NETCDF3_CLASSIC` with these dimensions, attributes and values. 596 bytes,
SHA-256 `f949e1d218973f8b5fdba9ab49b7ad48e9a0e05d8ee733d66cbb73f973f54341`.

### `uv_steps.grib2`

Not a real product. Built by the same script, for the pair the extension's
Vectors row starts on (#2251), tested in
`extension/src/test/suite/vector-any-pair.test.ts`. It has the shape of a
GFS 1° file of two forecast steps, f000 and f024 concatenated, cut down to the
messages that decide the pair, in the order NCEP writes them: each step's
planetary-boundary-layer winds come before its 2 m temperature, its 18-24h
statistics and its 10 m winds. Every message is `gfs_c255_latlon.grib2`
(NOAA/NCEP, public domain) with its parameter (§4 octets 10-11), forecast
time (octets 19-22) and first surface (octets 23-28) rewritten, on the
source's grid, reference time (2012-03-02 06:00) and packed values. Messages 8
to 12 are rewritten from template 4.0 to 4.8: the overall interval ends at
+24h (octets 35-41), and one time range (octets 47-58) runs 6 hours from the
forecast time of 18 hours, its statistical process 2 (maximum) or 0 (average).

| Message | Parameter | Level | Time |
|---|---|---|---|
| 0, 1 | UGRD (0-2-2), VGRD (0-2-3) | planetary boundary layer (220) | +0h |
| 2 | TMP (0-0-0) | 2 m above ground (103) | +0h |
| 3, 4 | UGRD, VGRD | 10 m above ground | +0h |
| 5, 6 | UGRD, VGRD | planetary boundary layer | +24h |
| 7 | TMP | 2 m above ground | +24h |
| 8 | TMAX (0-0-4) | 2 m above ground | 18-24h maximum |
| 9, 10 | UFLX (0-2-17), VFLX (0-2-18), momentum flux | ground or water surface (1) | 18-24h average |
| 11 | TMP | low cloud top level (213) | 18-24h average |
| 12 | PRATE (0-1-7) | ground or water surface | 18-24h average |
| 13, 14 | UGRD, VGRD | 10 m above ground | +24h |

eccodes 2.34.1 (`grib_ls -p shortName,typeOfLevel,level,stepRange,stepType,productDefinitionTemplateNumber,typeOfStatisticalProcessing`)
reads all 15 messages and agrees with the table: `u`/`v` on
`planetaryBoundaryLayer`, `2t`, `10u`/`10v` on `heightAboveGround`, `tmax`
`18-24` `max`, `utaua`/`vtaua` and `prate` on `surface` and `t` on
`lowCloudTop`, each `18-24` `avg` from template 8. 124,710 bytes, SHA-256
`30b025938cbb9de008ac04f2b3f9df6f4d6e03fc306292b13ae52564922e947f`.

## Built filter fixtures

### `message_filter.grib2`, `message_filter.grib1`

Not real products. Built by `tools/build_message_filter_fixtures.py` (rerun it
to regenerate; it needs the pinned eccodes 2.34.1 tools on PATH) for
`MessageFilter`'s `level`, `typeOfLevel` and `step` (#2053): each message is
`j_consecutive_latlon.grib2` or `.grib1` (built, see the GRIB2 and GRIB1
`NOTICE.md`; ECMWF, 8 x 5) with its level, forecast time or center rewritten
by `grib_set`. The values are the base message's.

| file | messages |
|---|---|
| `message_filter.grib2` | 0-3 leads of 15, 30, 45 and 60 minutes (Code Table 4.4 unit 0); 4 isobaric 92500 Pa; 5 isobaric 50 Pa; 6 isobaric 1050 Pa; 7 sigma (104) 9950 x 10^-4; 8 potential vorticity (109) 2 x 10^-6; 9 depths below land (106) 0.1 to 0.4 m; 10 2 m above ground; 11 NCEP surface type 200; 12 ECMWF surface type 200; 13 isobaric 925 x 10^2 Pa; 14 an accumulation (4.8) from 15 to 45 minutes |
| `message_filter.grib1` | 0 P1 30 in minutes (Table 4 unit 0); 1 P1 2 in quarter hours (13); 2 P1 60 in minutes; 3 and 4 depths below land (112), 0-10 and 10-40 cm; 5 sigma (107) 9950; 6 isobaric (100) 850; 7 ground surface (1); 8 isobaric in pascals (210) 5000; 9 DWD level type 222 |

`message_filter.eccodes.ref.json` is the oracle: what `grib_ls -w` keeps for
each clause the builder lists, and each message's `typeOfLevel`, `level`,
`step` and `stepRange`, all from eccodes 2.34.1.
`level_type_of_level_and_step_keep_what_grib_ls_keeps` in
`tests/find_by_name.rs` replays every clause. Where the two differ, the test
lists the clause with the reason; these are known divergences:

- eccodes reads a GRIB2 isobaric level in whole hectopascals, truncating:
  1050 Pa is `level` 10 there. Code Table 4.5 states pascals and 1050 Pa is
  10.5 hPa, so `level=10.5` keeps message 6 here and `level=10` does not.
- eccodes applies a GRIB2 scale factor by dividing by 10 once per unit of
  scale, so sigma 9950 x 10^-4 is 0.9949999999999999 and `level=0.995` keeps
  nothing; its long `level` rounds it to 1. Here the value is the decimal
  number §4 states, the scaled value times 10 to the minus the scale factor:
  0.995.
- eccodes reads a key it cannot get as 0: a GRIB2 value coded missing, a GRIB1
  ground surface's octets (FM 92 Code Table 3 gives them no meaning), and the
  GRIB1 steps of messages 0 and 1, which it cannot express in hours ("unable
  to represent the step in h"). Here they state no level, or a step of 0.5
  hours, and `missing` keeps a key not stated.
- eccodes reads a step without a unit in the message's own unit, so
  `step=30` keeps the 30-minute message. Here a step without a unit is hours.

`type_of_level.eccodes.ref.json` is the oracle for `typeOfLevel` alone, written
by `tools/gen_type_of_level.py --oracle`: the name eccodes 2.34.1 gives
`j_consecutive_latlon.grib2` with every first-surface type 0-255, alone and as
a layer, at ECMWF and NCEP, and `j_consecutive_latlon.grib1` with every level
type at ECMWF, NCEP, DWD, JMA, SMHI, Met Eireann and UKMO.
`tests/type_of_level.rs` patches the same center and types into those bases
and checks that a filter keeps each by eccodes' name, all 2,816.

## Built lead-time fixtures

### `lead_hours.grib1`

Not a real product. It is `j_consecutive_latlon.grib1` (built, see the GRIB1
`NOTICE.md`; ECMWF, a +0h forecast in hours) twice, with PDS octet 19 (P1) and
octet 21 (time-range indicator) rewritten, by
`tools/build_conformance_lead_time_fixture.py` (rerun it to regenerate; it
needs only the standard library). Every other octet, the grid and the packed
values included, is the source message's. It gives the conformance suite two
messages whose `forecastHours` is not P1 in hours, which no other committed
GRIB1 file has (#1694, #1684): an analysis starts at the reference time
whatever P1 holds, and a code its center's Code Table 5 does not name has no
hours. Before 0.7.0 these were `offsetHours`, and `forecastHours` was P1 in
hours (6 and 12).

| Message | Time range | P1 | `forecastHours` |
|---|---|---|---|
| 0 | 1, an analysis | 6 | 0 |
| 1 | 200, which ECMWF's Code Table 5 does not name | 12 | `null` |

376 bytes, SHA-256
`9dcb4aa360caa64c409f0d023dee121ad57d8f513611a15bc7b8c4f176cc4fbc`.
`the_lead_hours_fixture_is_the_builders_output` in
`tests/forecast_hours_contract.rs` rebuilds these bytes from the source and
asserts they are the committed file's.

eccodes 2.34.1 (`grib_ls -p centre,timeRangeIndicator,P1,P2,unitOfTimeRange,stepRange`)
reads message 0 as `ecmf`, time range 1, P1 6, P2 0, hours, `stepRange` 6, and
message 1 as time range 200, P1 12, with "Unknown stepType=[200]" and no
`stepRange`, which agrees that code 200 names nothing ECMWF's table defines.
Message 0 is a known divergence from eccodes: Code Table 5 defines code 1 as
an analysis for P1 = 0 and gives a nonzero P1 no meaning, so fieldglass puts
it at the reference time, where eccodes takes P1 as the step.

## Built statistical fixtures

### `monthly_mean_of_6h_accums.grib2`

Not a real product. It is `ecmwf_ifs_0p25_mx2t3.grib2` (above, 224 bytes) with
its §4 time-range loop rewritten into the shape of a CFSR monthly mean of
6-hour accumulations, which no committed message has (#1622). No real CFSR
monthly-mean message was taken: NCEP's open CFS bucket on AWS
(`noaa-cfs-pds`) has CFSv2 forecast monthly means, whose loop is one range of
type 2 (checked on `flxf.01.2026110100.202611.avrg.grib.grb2`, 2026-11-03), and
no analysis monthly means. Only §4 and the two lengths change; the grid, the
CCSDS-packed values (a constant field of 0) and every other octet are
`mx2t3`'s:

- §4 octet 18 (unit of the forecast time) 1, hour, and octets 19-22 (forecast
  time) 0, both as `mx2t3` has them.
- §4 octets 35-41 (end of the overall time interval) 2026-10-04 00:00:00, a
  month after the 2026-09-04 00Z reference time.
- §4 octet 42 (number of time ranges) 2, and two time ranges from octet 47,
  outer first as Template 4.8 Note 4 orders them: an average (Code Table 4.10
  code 0) over 1 month (unit 3) of runs 6 hours apart (Code Table 4.11 type 1,
  increment unit 1, increment 6); then an accumulation (code 1) over 6 hours
  (unit 1) within each run (type 2), continuous (increment unit 1, increment
  0).
- The §4 length grows from 58 to 70 octets and the §0 total length from 224 to
  236.

236 bytes, SHA-256
`738750308ab1316b94ea6472ce45616e50ca513f5160648598d501bc3ab3fd69`.
`a_monthly_mean_of_6h_accums_reads_as_grib1s_ncep_137` in
`tests/statistical_windows.rs` rebuilds these bytes from `mx2t3` and asserts
they are the committed file's.

eccodes 2.34.1 (`grib_dump -O`) lists the loop as above, and `grib_get` reads
`numberOfTimeRanges` 2, `stepType` `accum`, `startStep` 0, `endStep` 6 and
`validityDate` 20261004, which agrees with WMO FM 92: the inner window runs
from the forecast time to 6 hours after it. Its `stepRange` reads `0-262800`,
which disagrees with its own `endStep` and with any time range the message
states. eccodes 2.48.0 (the PyPI wheel) reads `stepRange` `0-6`, so the pinned
version is not an oracle for that key here. Fieldglass reads the message as
`average of 0–6h accums issued every 6h over 1 month`, at 0 hours.

CC BY 4.0, as the source message. Attribution: ECMWF. Modified as described.

### `monthly_mean_of_analyses.grib2`

Not a real product. It is `ecmwf_ifs_0p25_mx2t3.grib2` (above, 224 bytes) with
its §4 time-range loop rewritten into a monthly mean of analyses, a statistic
over successive runs at one forecast time (Code Table 4.11 type 1), which no
committed message has (#1624). Only §4 changes, and its length does not:

- §4 octet 18 (unit of the forecast time) 1, hour, and octets 19-22 (forecast
  time) 0, both as `mx2t3` has them.
- §4 octets 35-41 (end of the overall time interval) 2026-10-04 00:00:00, 720
  hours after the 2026-09-04 00Z reference time. `mx2t3` states 2026-09-04
  00:00:00 there, the reference time itself, for its window of hours 0 to 3.
- One time range from octet 47: an average (Code Table 4.10 code 0) over 720
  hours (unit 1) of runs 6 hours apart (type 1, increment unit 1, increment 6).

224 bytes, SHA-256
`3d5236336bbed73d50205a9bb4fcb91e969c3cf354bec2d346ae19428d5a27d8`.
`an_ecmwf_step_over_runs_is_the_forecast_time` in `tests/statistical_windows.rs`
rebuilds these bytes from `mx2t3` and asserts they are the committed file's.

eccodes 2.34.1 (`grib_dump -O`) lists the loop as above, and `grib_get` reads
`startStep` 0, `endStep` 0, `stepRange` `0`, `stepType` `avgd`, `shortName`
`mean2t` (paramId 228004) and `validityDate` 20261004. The step is the forecast
time because eccodes does not add the length of a type 1 range to it (GRIB-488,
`G2EndStep.cc`), except for ERA-20CM's class `em`, expver 1605. That agrees
with WMO FM 92: every run is processed at the same forecast time. Fieldglass
reads the message as `average of analyses every 6h over 720h`, at 0 hours.

CC BY 4.0, as the source message. Attribution: ECMWF. Modified as described.

## Built reduced sub-area fixtures

### `reduced_gg_n32_sub_area.grib1`, `reduced_gg_n32_sub_area_bitmap.grib1`, `reduced_gg_n32_sub_area.grib2`

An ECMWF MARS `area=` cut on a native reduced Gaussian grid, which this build
cannot decode yet (#1773). They are what its refusal is tested on (#1967,
`an_area_cut_whose_list_counts_full_circles_is_refused_as_not_yet_decoded` in
`tests/non_finite_geometry.rs`).

Built by `tools/build_reduced_sub_area_fixtures.py` from the N32 fixtures the
format crates carry: `crates/fieldglass-grib1/tests/fixtures/reduced_gg_n32.grib1`
(the eccodes `reduced_gg_pl_32_grib1.tmpl` sample) for the two GRIB1 files, and
`crates/fieldglass-grib2/tests/fixtures/reduced_gaussian_pressure_level.grib2`
(eccodes test data, Code Table 3.11 code 1) for the GRIB2 one. Every row is cut
to the longitudes 0..90 and keeps the **global** list of points per row, which
is how an area cut is written: GRIB1 has no Code Table 3.11 and eccodes reads a
reduced Gaussian list as counting full circles (`number_of_points_gaussian` in
`grid_definition_4.def`), and GRIB2 code 1 says so. Each file stores the 1586
points of the full-circle mesh (`360/pl[j]` apart) inside 0..90, of the 6114
the list adds up to. eccodes derives that count itself for GRIB1; for GRIB2 it
keeps §3's count as written, so the builder sets it. The values are
`100*row + point`, 16-bit simple packing. The `_bitmap` file masks the points
where `(7*row + point) % 11 == 0` (1438 present), so the GRIB1 refusal is
tested where the bit-map is checked as well as where the data section is.

Encoded with the `eccodes` PyPI wheel (2.48). Verified with the pinned 2.34.1,
which reads back `gridType = reduced_gg`, `Nj = 64`, `numberOfDataPoints = 1586`,
the corners and, for GRIB2, `interpretationOfNumberOfPoints = 1`, and whose
`grib_get_data` lists exactly the 1586 points, all at longitudes in 0..90,
with the values written. The builder asserts all of these.

| File | Bytes | SHA-256 |
|---|---|---|
| `reduced_gg_n32_sub_area.grib1` | 3408 | `f55dd29c3eb4c7fba793973d99c20ad33e22d1e944045510fbf194b7f7a41eb6` |
| `reduced_gg_n32_sub_area_bitmap.grib1` | 3318 | `a5a37db994538fe63f3dc0608c37d150ad317914a530a0ca5294316f747085f6` |
| `reduced_gg_n32_sub_area.grib2` | 3496 | `470c4e2ce50830880dbca289684644eb4206851662b8ef93f0142bd9c6495bed` |

eccodes, its samples and its test data are released under the Apache 2.0
license. Modified as described.

## Built NetCDF fixtures

### `netcdf4_same_name_in_groups.nc`

One variable name in two groups, for the variable lookup (#1071). Written by
`tools/build_same_name_in_groups_fixture.py` with the Unidata `netCDF4` Python
library (1.7.4, HDF5 1.14.6, netCDF-C 4.9.3, numpy 2.4.6), so it has no
upstream source and no license constraint. Root dimensions `lat` (3) and `lon`
(4) with their coordinate variables; a root variable `msl`; group `/analysis`
with `t2m`; group `/forecast` with `t2m` and `msl`. Every variable is 32-bit
float on `(lat, lon)` and holds a ramp. So `t2m` is the end of two variables'
paths and the whole name of none, and `msl` is the whole name of the root
variable and the end of `forecast/msl`. Read by `tests/find_by_name.rs` and
the conformance suite's `same_name` and `error/variable/ambiguous` cases.

| File | Bytes | SHA-256 |
|---|---|---|
| `netcdf4_same_name_in_groups.nc` | 10616 | `c08dceac9802089f69a1f20e0f1252c8ef6f0983169a9e144b627de1821be2fc` |

## CDO oracle for the ICON fixture (#420)

### `icon_d2_t_2m.remapnn.json`

What CDO's `remapnn` gives for DWD's ICON-D2 2 m temperature,
`crates/fieldglass-grib2/tests/fixtures/icon_d2_t_2m.grib2`, placed by the
CLAT and CLON beside it (provenance in that directory's `NOTICE.md`), on
0.1° nodes over 47 to 54° N and 6 to 15° E: 91 × 71 values, north row first.
`tools/build_icon_remapnn_oracle.py` reads the three messages with the eccodes
PyPI wheel (2.48), writes them as one NetCDF field on an unstructured grid
with `clat` and `clon` cell centers, and runs `cdo remapnn` (CDO 2.1.1,
Debian bookworm's package) in a container. `remapnn` takes each node's
nearest cell center on the sphere, the rule a Fieldglass lookup grid draws
with, so the test expects every pixel of the same window to carry the same
cell's value. None of the 6,461 nodes falls on a masked cell.

### `icon_d2_t_2m.remapnn_rim.json` and `icon_d2_clat.remapnn_rim.json`

The same remap across the domain's northern rim, on 0.1° nodes over 56 to
59.5° N and 8 to 14° E (61 × 36 values), from the same run of the same
script: the 2 m temperature, and CLAT itself as a field. The grid's last
centers are at 58.16° N, and the temperature masks the boundary cells along
it, so the test checks masked cells against CDO: a node whose nearest cell is
masked has no value in both.

Past the edge, the temperature's nearest cell is always a masked one, so it
cannot show what a tool does off the grid. CLAT masks nothing, and shows a
known divergence. CDO 2.1.1 `remapnn` searches the whole sphere and gives all
854 nodes north of the edge (59.5 to 58.2° N) the value of the nearest cell
on the last row. A Fieldglass warp leaves a node more than twice the grid's
spacing from every center empty, as it does for every grid placed by its
coordinates, rather than draw the edge out across the map. No specification
defines how far a nearest-neighbor remap reaches past a grid, so this is a
choice, not a correction of CDO. The test expects CLAT to match at all 1,342
nodes on the grid and to differ at exactly those 854, where CDO has a value
and Fieldglass has none.

| File | Bytes | SHA-256 |
|---|---|---|
| `icon_d2_t_2m.remapnn.json` | 84156 | `2534fd25f4ef14b8025c5f227618a9fa5b7423e90a4e14c44fc4736ab29080fd` |
| `icon_d2_t_2m.remapnn_rim.json` | 25315 | `a98cc435a54eef04a0097c6346f29bdcc43cd4605b2b40b72b3c6a9207bb018d` |
| `icon_d2_clat.remapnn_rim.json` | 26761 | `c5f17eb052bb0de7740d8d9a73474ffd7c03cac19ceedd5e0fc22a440af1faea` |

The values are derived from DWD's data: CC BY 4.0, "Source: Deutscher
Wetterdienst". Remapped as described.

## Built ICON coordinate files that `attach_grid` refuses (#2083)

Five small files cut from DWD's ICON-D2 CLAT and CLON,
`crates/fieldglass-grib2/tests/fixtures/icon_d2_clat.grib2` and
`icon_d2_clon.grib2` (provenance in that directory's `NOTICE.md`), by
`tools/build_icon_attach_refusal_fixtures.py`. Each message keeps §0 to §4 as
DWD wrote them, with one header field changed where noted, and replaces §5 to
§7 with simple packing (template 5.0) at zero bits a value and no bitmap: one
constant for all 542,040 points. Each is refused from its header, before any
value is decoded, so the real 586 kB of positions is not needed. The
exception is `icon_d2_clat_other_values.grib2` (#1987): it stores one bit a
value, all zero, so it is decoded as 10° N at every point, and is refused
only because the session already holds the real CLAT. A constant packing
would be refused `decode` before that comparison. The
conformance suite's `attach_grid/*` cases attach them to
`icon_d2_t_2m.grib2`. eccodes 2.34.1 `grib_ls` reads each as the CLAT
(`tlat`) or CLON (`tlon`) of grid 47, `grid_simple` at 0 bits (1 bit for
`icon_d2_clat_other_values.grib2`, whose `grib_get -p max,min` reads 10 10),
542,040 values.

| File | Messages | Refused as | Bytes | SHA-256 |
|---|---|---|---|---|
| `icon_d2_clat_other_grid.grib2` | CLAT, last byte of `uuidOfHGrid` inverted | `invalid_option`, no field on its grid | 169 | `6cebf980c05fafdcc9fa0d37264d5b750065e85ed41534e86740325c4be9b332` |
| `icon_d2_coordinates_constant.grib2` | CLAT and CLON | `decode`, one place for every point | 338 | `dde6cc3e0887310a9b453683a62ecc8f2eda6112f7d8432aeed029e2c9c44eeb` |
| `icon_d2_clat_other_values.grib2` | CLAT, 10° N at one bit a value, every bit zero | `invalid_option`, after the real CLAT: other values for it (#1987) | 67,924 | `8abbbd65efbc657331e6d58e4a6557464ecb9d599538a47975868ce1cbabac8c` |

The headers are DWD's data: CC BY 4.0, "Source: Deutscher Wetterdienst".
Modified as described.

## Built error-class fixtures (#2155)

Two files whose messages each fail to decode with one error class, built by
`tools/build_conformance_error_class_fixtures.py`, so the conformance suite's
`error_class/*` cases hold every host to the classes #1061 and #2155 set: a
section the format does not allow is `decode`, and a valid one Fieldglass
does not read is `unsupported`. Each GRIB2 message is a committed fixture of
`crates/fieldglass-grib2/tests/fixtures/` with one or two octets changed, and
the builder checks each source's SHA-256 and the old value of every octet it
changes. No encoder writes any of these values, so they are hand-built, and
`crates/fieldglass/tests/wide_packing_is_unsupported.rs` checks each message
is refused for its change.

`error_classes.grib2`, 7,771 bytes, SHA-256
`2035037ddec07d9c64c1874a3fac5986c7cc698dc62782208e21fc3a9f43a128`:

| Message | Cut from | Change | Decode |
|---|---|---|---|
| 0 | `ieee32_regular_latlon.grib2` | §1 octet 10, master tables version, 37; §5 octet 12, IEEE precision, 0, which Code Table 5.7 reserves | `decode` |
| 1 | `ieee32_regular_latlon.grib2` | the same, tables version 38, which may define it | `unsupported` |
| 2 | `complex_regular_latlon.grib2` | §5 octet 23, missing-value management, 3, which Code Table 5.5 reserves | `decode` |
| 3 | `complex_spd2_regular_latlon.grib2` | §5 octet 48, order of spatial differencing, 3, which Code Table 5.6 reserves | `decode` |
| 4 | `regular_latlon_surface.grib2` | §5 octet 20, bits per value, 33 | `unsupported` |

`error_classes.grib1`, 292 bytes, SHA-256
`3c0a791942f0f547c1a971e89a4c63a0ed411a0d8da957fdc36a51e72b60dc73`:

| Message | Built from | Decode |
|---|---|---|
| 0 | a 28-octet PDS of zeros but its length and grid number 255, no GDS or bitmap, and a 12-octet BDS at 0 bits a value | `decode`: 255 says the grid is in a GDS there is not |
| 1 | the same with grid number 7, a predefined grid Fieldglass doesn't know | `unsupported` |
| 2 | `crates/fieldglass-grib1/tests/fixtures/j_consecutive_latlon.grib1`, BDS octet 11, bits per value, 33 | `unsupported` |

The sources are ECMWF eccodes test data and an eccodes sample (Apache 2.0);
their provenance is in the `NOTICE.md` of their directories. Modified as
described.

## Built default-palette fixtures (#1972)

### `palette_defaults.grib2`, `palette_wind_from_direction.nc`

Written by `tools/build_palette_default_fixtures.py`, for the default palettes
of a difference and a direction. Every value is computed by the script, so the
data has no upstream source and no license constraint.

`palette_defaults.grib2` holds eight GRIB2 messages on one 5° global
regular lat/lon grid of 72 x 36 points, built from eccodes' own
`regular_ll_sfc_grib2` sample (Apache 2.0) with the eccodes PyPI wheel 2.48.0,
in simple packing at 16 bits with a decimal scale factor of 1, so each value
is exact to the tenth:

0. wind direction (0-2-0, WDIR) at 10 m: the bearing a wind circling a low at
   50°N 180°E blows from, with its first four points set to 0, 0.1, 359.9
   and 360;
1. temperature (0-0-0) at 2 m: 280 K plus a smooth pattern;
2. temperature at 2 m: message 1 less a bump from -3 K to +8 K, so 1 minus 2
   runs from -3 to 8;
3. the ensemble spread of the wind direction at 10 m: template 4.12, derived
   forecast 4 (`Spread of all members`), 50 members averaged over 6 hours,
   about 5 to 60 degrees;
4. the standard deviation over 6 hours of the wind direction at 10 m:
   template 4.8, statistical process 6, the same values;
5. the ensemble mean of the wind direction at 10 m: template 4.12, derived
   forecast 0, with message 0's values;
6. the change over 6 hours of the wind direction at 10 m: template 4.8,
   statistical process 8 (difference, start minus end), about -55 to 55
   degrees;
7. the probability that the wind direction at 10 m is above 180: template
   4.9, probability type 1 with an upper limit of 180, 0 to 100.

eccodes 2.34.1 `grib_ls` reads them as `10wdir` (`Degree true`, minimum 0,
maximum 360), two `2t` (`K`), and three more `10wdir`: template 12 with
`derivedForecast` 4 (5.1 to 59.9), template 8 with
`typeOfStatisticalProcessing` 6 (5.1 to 59.9), and template 12 with
`derivedForecast` 0 (0 to 360), template 8 with
`typeOfStatisticalProcessing` 8 (-54.8 to 54.8), and template 9 with
`probabilityType` 1 (0 to 100); 2,592 values each, `grid_simple`. Its
`grib_get_data` reads the direction's first four points as 0, 0.1, 359.9 and
360, and the probability's as 0, 0, 100 and 100. The first three messages are
byte for byte those of the file's first version, and the first six those of
its second.

`palette_wind_from_direction.nc` is NetCDF classic, written with the Unidata
`netCDF4` Python library (1.7.4, netCDF-C 4.9.3, numpy 2.4.6): the same
direction as `wdir(lat, lon)`, a 32-bit float with `standard_name =
"wind_from_direction"` and `units = "degree"`, on CF `lat` and `lon`
coordinates. Beside it, `cdir(lat, lon)`, a `short` with `standard_name =
"sea_water_velocity_to_direction"`, `units = "degree"`, `scale_factor = 0.01`
(a `float`) and a packed `valid_range` of -18000 to 18000: the same bearings
less 360 above 180, so -180 to 180, with its first four points -180, -179.9,
179.9 and 180. And `mwd(lat, lon)`, the direction again with no
`standard_name`, only `long_name = "Mean wave direction"` and `units =
"Degree true"`, as ERA5 writes it. And `wdir_sd(lat, lon)`, named and
measured as `wdir` is but with `cell_methods = "time: standard_deviation"`,
about 5 to 60 degrees. Read by `tests/palette_defaults.rs` and the extension's
default-palette tests.

| File | Bytes | SHA-256 |
|---|---|---|
| `palette_defaults.grib2` | 28137 | `ccd709f9672f5586155e12e864f4f1f65eefe8400880abeaaa14589a785a6cf6` |
| `palette_wind_from_direction.nc` | 37576 | `3393c487b921a3edb3e29266213223e5059851e152393e88102f1cef037f22d8` |

## kerchunk references over GRIB fixtures (#2065)

`kerchunk_grib/` holds reference documents made by kerchunk 0.2.10's own GRIB
scanner, `kerchunk.grib2.scan_grib`, over five GRIB fixtures this repository
already carries, and the values kerchunk decodes through each. Built by
`tools/build_kerchunk_grib_fixtures.py` with kerchunk 0.2.10, cfgrib 0.9.15.1,
the eccodes 2.48.0 PyPI wheel, zarr 3.3.0, numcodecs 0.16.5 and fsspec
2026.9.0. `tests/kerchunk_grib.rs` reads them.

For each source `<name>`, `<name>.kerchunk.json` is `scan_grib`'s output, a
version 1 document whose template `u` is the file name, and
`<name>.kerchunk.values.json` is every array that decodes through kerchunk's
`grib` codec, read back by zarr-python over fsspec's reference filesystem: the
count, how many values are NaN (the codec's missing), and the values, every one
up to 1,000 and a stride through a larger field. That decode is eccodes'.

| Source | Arrays through the codec | What it covers |
|---|---|---|
| `fieldglass-grib2/.../regular_latlon_surface.grib2` | `t2m` | A plain lat/lon field; the coordinates are inline |
| `fieldglass-grib2/.../spd2_bitmap_leading_masked.grib2` | `t` | A §6 bitmap: 4 points NaN |
| `fieldglass-grib2/.../alternate_row_lambert.grib2` | `t`, `latitude`, `longitude` | A Lambert grid, whose 2-D coordinates are references into the message |
| `fieldglass-grib2/.../j_consecutive_latlon.grib2` | `t` | A message that stores columns |
| `fieldglass-grib1/.../ecmwf_lfpw_msg0.grib1` | `z` | GRIB1, 29,040 points of second-order packing |

**One edit, and three divergences.**

- `scan_grib` is GRIB2 only. Its message splitter reads the length from octets
  13 to 16, which in GRIB1 are not the length, so for `ecmwf_lfpw_msg0.grib1`
  it wrote 1442774912. The builder writes the message's own length, 56,006
  bytes, and says so when it runs. Nothing else in that document is changed.
  A GRIB1 reference straight from kerchunk 0.2.10 has the wrong length, and
  Fieldglass refuses its chunk, so GRIB1 reads only with a corrected
  reference such as this one.
- eccodes' `values` keep a message's stored order, which kerchunk reshapes to
  `(Ny, Nx)`. For `alternate_row_lambert.grib2` (§3 Flag Table 3.4 bit 4) that
  leaves every second row reversed, while the `latitude` and `longitude` arrays
  kerchunk decodes from the same message are not. Fieldglass reads every row in
  one direction, so its values line up with those coordinates; the
  `fieldglass-grib2` fixture's own `NOTICE.md` records the eccodes behavior.
- For `j_consecutive_latlon.grib2` (bit 3) the stored order is column by column,
  and kerchunk's array holds those columns in its rows. Fieldglass reads the
  message's rows into the array's rows, as its declared `(Ny, Nx)` shape and
  dimensions say. The test pins both orders point for point. kerchunk's
  coordinates for this message are wrong too: the inline 1-D `latitude` is
  `[60, 45, 55, 40, 50]` and `longitude` `[0, 0, 0, 0, 0, 5, 5, 5]`, read
  from eccodes' column-major lists as though they were rows. Fieldglass places
  a reference's values by the reference's own coordinates, so through
  `Session::open_store` this field's values are right and their placement is
  as wrong as kerchunk's coordinates; `Session::open` on the GRIB places it
  correctly.
- A GRIB2 message of several fields (FM 92 code form, Note 4) is refused,
  where kerchunk's codec decodes the first field and drops the rest. The
  codec's contract is one field per chunk, and its options name no field, so
  a message of several is ambiguous: reading the first would be a guess.

The documents carry only metadata and the coordinates cfgrib computes; the
data stays in the source fixtures, under their own provenance.

| File | Bytes | SHA-256 |
|---|---|---|
| `kerchunk_grib/regular_latlon_surface.grib2.kerchunk.json` | 6122 | `15a1f874d1033fd3c10e721c1aa017bde9cbb09cda5b06829e58aa12a0a57b27` |
| `kerchunk_grib/regular_latlon_surface.grib2.kerchunk.values.json` | 9592 | `81a96cfcf11f8dec77b2920fe18406a6e3a4f0e25993299c744bab4e9c3ae748` |
| `kerchunk_grib/spd2_bitmap_leading_masked.grib2.kerchunk.json` | 5009 | `695a4baf5af902bc55fe4121135497cd849f8839dc89f570df45439c4dcb9c6b` |
| `kerchunk_grib/spd2_bitmap_leading_masked.grib2.kerchunk.values.json` | 4689 | `10499c16494945cf036611c2af65eedc251fe6cea861abf1919e99fb8525c7c1` |
| `kerchunk_grib/alternate_row_lambert.grib2.kerchunk.json` | 4342 | `ec4d8cf7a86468ddc5026fc23c9319506a7c146d0bf5bb983669ec5a394d6f54` |
| `kerchunk_grib/alternate_row_lambert.grib2.kerchunk.values.json` | 1997 | `d47281cc26fbafa16c1a7cd75b9dcb3764f65540239f88be0d8986923c6ac579` |
| `kerchunk_grib/j_consecutive_latlon.grib2.kerchunk.json` | 4525 | `94562399f39cc1d035893e3052c711059ad099d8c7126ec22ef545c35b014f85` |
| `kerchunk_grib/j_consecutive_latlon.grib2.kerchunk.values.json` | 532 | `663669e0a8372c0c6b236ec31c81aaa760d84ebfa15256fc3b92c2f7f71748fd` |
| `kerchunk_grib/ecmwf_lfpw_msg0.grib1.kerchunk.json` | 8110 | `4b31a6fb00f2d5610631d348b1c52a58802acd8bf31e352acbef99e0f1ff36b5` |
| `kerchunk_grib/ecmwf_lfpw_msg0.grib1.kerchunk.values.json` | 22842 | `052244cbb6d4e8409d991e2a7816130cb894f084b669fdd5e8ec71d08d91b769` |

## kerchunk references to netCDF cells nobody wrote (#2649)

`kerchunk_netcdf/` holds two small netCDF files and reference documents made
by kerchunk 0.2.10's own translators, `kerchunk.netCDF3.NetCDF3ToZarr` for a
classic file and `kerchunk.hdf.SingleHdf5ToZarr` for a NetCDF-4 one. Built
by `tools/build_kerchunk_netcdf_default_fill_fixtures.py` with kerchunk
0.2.10, zarr 3.3.0, h5py 3.16.0 and netCDF4-python 1.7.6 (netCDF-C 4.10.1,
libhdf5 2.2.0), in a venv of its own, reproducible byte for byte.
`tests/kerchunk_netcdf_default_fill.rs` reads them.

- `default_fill_classic.nc` (NETCDF3_CLASSIC) and `default_fill_netcdf4.nc`
  (NETCDF4) each hold a float `t` on `x` (4 cells) with no `_FillValue`,
  written as 1, 2 and 3 in cells 0 to 2. Cell 3 was never written and holds
  `NC_FILL_FLOAT`, 9.969209968386869e36.
- `netcdf_unsigned_unwritten_classic.nc.kerchunk.json` and
  `netcdf4_unsigned_unwritten.nc.kerchunk.json` are references to the #2612
  fixtures of the same names in `fieldglass-netcdf/tests/fixtures` (their
  `NOTICE.md`), which are not copied here.

Each `<file>.kerchunk.json` is the translator's output with inline thresholds
of 0, so every chunk is a byte range of the file (kerchunk's defaults inline
chunks this small, which reads the same values). The one edit: the builder
moves the URL kerchunk wrote into each range to a template `u` holding the
bare file name.

kerchunk writes `fill_value: null` and no `_FillValue` for every variable
here, so the default fill in an unwritten cell reads as data through the
reference. Read by netCDF4-python from the file, by zarr-python through the
reference (kerchunk's own read, which applies no `_Unsigned`), and by
Fieldglass both ways (`_` is missing):

```
file                                  var  netCDF4-python    zarr-python                  Fieldglass, file    Fieldglass, reference
default_fill_classic.nc               t    [1, 2, 3, _]      [1, 2, 3, 9.969209968e36]    [1, 2, 3, _]        [1, 2, 3, 9.969209968e36]
default_fill_netcdf4.nc               t    [1, 2, 3, _]      [1, 2, 3, 9.969209968e36]    [1, 2, 3, _]        [1, 2, 3, 9.969209968e36]
netcdf_unsigned_unwritten_classic.nc  us   [65535, 1, 2, _]  [-1, 1, 2, -32767]           [65535, 1, 2, _]    [65535, 1, 2, 32769]
netcdf4_unsigned_unwritten.nc         us   [65535, 1, 2, _]  [-1, 1, 2, -32767]           [65535, 1, 2, _]    [65535, 1, 2, 32769]
```

Neither Fieldglass read reports a finding. The other variables of the #2612
files read the same way: `ui`, `ul` and the classic `ur` give their default
fills as data through the reference, and the byte `ub` reads 129 both ways.
In the NetCDF-4 file `ur`'s dataset is two records long while its dimension
`t` is four, and kerchunk gives `ur` the shape of the dataset, `[2]`, beside
`w` of shape `[4]` on the same dimension.

### The short `ur` on the unlimited `t` (#2694)

`tests/kerchunk_netcdf_unlimited.rs` reads the NetCDF-4 reference for this.
Measured 2026-12-31 under a 4 GiB memory cap with kerchunk 0.2.10, zarr 3.3.0,
h5py 3.16.0, xarray 2026.7.0 and netCDF4-python 1.7.4 (netCDF-C 4.9.3), the
pre-commit venv's (`_` is missing):

```
reader                                      t   ur                       w
netCDF4-python 1.7.4, the file              4   [65535, 1, 32769, 32769]  [1, 2, 3, 4]
netCDF4-python 1.7.6, the file (#2612)      4   [65535, 1, _, _]         [1, 2, 3, 4]
xarray 2026.7.0, the file                   4   [65535, 1, 32769, 32769]  [1, 2, 3, 4]
kerchunk SingleHdf5ToZarr                   -   .zarray shape [2]        .zarray shape [4]
zarr-python through the reference           -   [-1, 1] (ur[0:4] too)    [1, 2, 3, 4]
xarray 2026.7.0 through the reference       refuses: conflicting sizes for dimension 't':
                                            length 4 on 'w' and length 2 on {'x': 'ub', 't': 'ur'}
Fieldglass, the file                        4   [65535, 1, _, _]         [1, 2, 3, 4]
Fieldglass, the reference                   4   [65535, 1, _, _]         [1, 2, 3, 4]
```

h5py gives `ur` shape `(2,)` and `w` `(4,)`, both with maxshape `(None,)`,
chunks `(2048,)` and fill value -32767. The HDF5 dimension scale `t` is an
empty dataset (shape `(0,)`), and
kerchunk writes no node for it, so the reference states no length for `t`.
netCDF-C gives the dimension the length of its longest variable, and reads
a record past a variable's dataset as its fill value, which 1.7.6 masks
(the NetCDF Users Guide: "the length of the unlimited dimension is the
number of records"). Fieldglass follows netCDF-C: `t` is as long as the
longest array on it, and `ur` reads records 2 and 3 as missing, whatever
fill value the reference states, which agrees with the file read. Only a
store opened over a kerchunk reference is read so; a Zarr store of its own
keeps the lengths #2459 gives. The chunk the reference points at is 2048 records long and
holds -32767 past the two written; those bytes are not read. zarr-python
and xarray are not followed: one reads `ur` two records long, and the other
reads nothing. The reference read lists one `zarr.dimension.length` finding
for `ur`, which the file read does not.

| File | Bytes | SHA-256 |
|---|---|---|
| `kerchunk_netcdf/default_fill_classic.nc` | 96 | `da4e55a4ac2898d56da302abc5fb769c82e096124bcaefa772bff9ced3dd0fab` |
| `kerchunk_netcdf/default_fill_classic.nc.kerchunk.json` | 419 | `2600e0e62715defeec08ef034451f221b145b7de718fa8cd42e42203fe61f49d` |
| `kerchunk_netcdf/default_fill_netcdf4.nc` | 6160 | `e624b71629702d37ad3bde693557bd65993d4942afc56bc6bb0e9f5f7dcd7f2c` |
| `kerchunk_netcdf/default_fill_netcdf4.nc.kerchunk.json` | 421 | `02728ba863b28565707012034abb88727b6d7a75df2cb619ef0d54a501e9ebfd` |
| `kerchunk_netcdf/netcdf_unsigned_unwritten_classic.nc.kerchunk.json` | 1902 | `2365428c166c414d2d059a356620a63cf21d5ddab549d4ecb1d27fd60f34dc1d` |
| `kerchunk_netcdf/netcdf4_unsigned_unwritten.nc.kerchunk.json` | 1972 | `8287321be27db7dd3c41d2f7adbbc7b41bd78f4e82cc7dc50b05f47b7a5a90a1` |

## kerchunk's `phony_dim_N` and a short coordinate (#2746)

`kerchunk_netcdf/no_dimension_scales.h5`, `fixed_scale_shorter.h5`,
`short_time_coordinate.nc`, `phony_named_dims.nc`, `scale_named_phony.h5`,
`phony_named_unlimited.nc`, `phony_unlimited_whole_chunk.nc` and
`phony_unlimited_long_proof.nc`, and kerchunk 0.2.10's `SingleHdf5ToZarr` references to them, are built by
`tools/build_kerchunk_phony_dims_fixtures.py` in the venv above (kerchunk
0.2.10, zarr 3.3.0, h5py 3.16.0, netCDF4-python 1.7.6 with netCDF-C 4.10.1
and libhdf5 2.2.0, plus xarray 2026.12.0), reproducible byte for byte, with
the same two settings: inline threshold 0, and the URL moved to a template
`u` holding the bare file name. `tests/kerchunk_netcdf_dimensions.rs` reads
them.

- `no_dimension_scales.h5` is plain HDF5 from h5py with no dimension
  scales: `a` (3 x 4, float64, 1 to 12), `b` (6, int32, 10 to 60) and `c`
  (2 x 5, float32, 100 to 109). No value is 0, h5py's default fill, which
  kerchunk writes as each array's `fill_value`.
- `fixed_scale_shorter.h5` is plain HDF5 from h5py: a dimension scale `x`
  (3, float64, 1 to 3) attached to `d` (5, float32, 1 to 5). It is not valid
  netCDF, as a fixed dimension has one length. It pins a known difference.
- `short_time_coordinate.nc` is NetCDF-4: `time` unlimited, the `time`
  coordinate written for 2 records (10, 20), and `v` on `time` for 4
  (1, 2, 3, 4).
- `phony_named_dims.nc` is NetCDF-4 whose real dimensions are named
  `phony_dim_0` (3), `phony_dim_1` (4) and `phony_dim_2` (6), as netCDF-C,
  nccopy and xarray name them when they convert an HDF5 file with no
  dimension scales: `a` (phony_dim_0, phony_dim_1, 1 to 12), `s`
  (phony_dim_1, 5 to 8) and `b` (phony_dim_2, 10 to 60).
- `scale_named_phony.h5` is plain HDF5 from h5py: a dimension scale named
  `phony_dim_0` (4, float64, 10 to 40) attached to `v` (4, float32, 101 to
  104), and `a` (6, float32, 1 to 6) with no scale, which sorts first.
- `phony_named_unlimited.nc` is NetCDF-4 whose real dimensions are
  `phony_dim_0` (3) and `phony_dim_1`, unlimited: `a` (phony_dim_0,
  phony_dim_1) written for 4 records (1 to 12) and `s` (phony_dim_1) for 2
  (1, 2). `s` is chunked by netCDF-C's default, 1024 records.
- `phony_unlimited_whole_chunk.nc` is the same, but for `s`'s chunks of 2
  records, so no chunk of `s` is longer than its records.
- `phony_unlimited_long_proof.nc` is the same, with `a` written for 2
  records (1 to 6) and `s` for 4 (1 to 4) in chunks of 4.

kerchunk names an axis with no dimension scale `phony_dim_{axis index}`
(`kerchunk/hdf.py`, `_get_array_dims`) and drops `DIMENSION_LIST`,
`REFERENCE_LIST`, `CLASS`, `NAME`, `_Netcdf4Dimid` and
`_Netcdf4Coordinates` (its `_HIDDEN_ATTRS`), so nothing else in the
reference says which axes have a scale. It writes each array at the extent
of its own dataset. Read under a 4 GiB memory cap (`_` is missing):

```
no_dimension_scales.h5
  netCDF4-python, the file         a (phony_dim_0=3, phony_dim_1=4), b (phony_dim_2=6),
                                   c (phony_dim_3=2, phony_dim_4=5)
  kerchunk _ARRAY_DIMENSIONS       a and c [phony_dim_0, phony_dim_1], b [phony_dim_0]
  zarr-python, the reference       each array at its own shape
  xarray, the reference            refuses: conflicting sizes for dimension 'phony_dim_0'
  Fieldglass, file and reference   as netCDF4-python; the reference also lists an
                                   zarr.reference.fill-value finding for a, b and c (#2777)
fixed_scale_shorter.h5
  netCDF4-python, the file         x = 3; d on x, 3 values [1, 2, 3]; x [1, 2, 3]
  kerchunk                         d on [x] shape [5], x on [x] shape [3]
  zarr-python, the reference       d [1, 2, 3, 4, 5], x [1, 2, 3]
  xarray, the reference            refuses: conflicting sizes for dimension 'x'
  Fieldglass, the file             x = 3; d on phony_dim_0 (5) [1, 2, 3, 4, 5], with the
                                   #2412 note; x [1, 2, 3]
  Fieldglass, the reference        x = 5; d on x [1, 2, 3, 4, 5]; x [1, 2, 3, _, _], with a
                                   zarr.dimension.length finding for x, and an
                                   zarr.reference.fill-value finding for d and x (#2777)
short_time_coordinate.nc
  netCDF4-python, the file         time = 4 (unlimited), time [10, 20, _, _], v on time [1, 2, 3, 4]
  kerchunk                         time on [time] shape [2], v on [time] shape [4]
  zarr-python, the reference       time [10, 20], v [1, 2, 3, 4]
  xarray, the reference            refuses: conflicting sizes for dimension 'time'
  Fieldglass, file and reference   as netCDF4-python; the reference lists a
                                   zarr.dimension.length finding for time
phony_named_dims.nc
  netCDF4-python, the file         a (phony_dim_0=3, phony_dim_1=4), s (phony_dim_1),
                                   b (phony_dim_2=6)
  kerchunk _ARRAY_DIMENSIONS       as the file: a [phony_dim_0, phony_dim_1], s [phony_dim_1],
                                   b [phony_dim_2]
  xarray, the reference            as the file
  Fieldglass, file and reference   as the file, no finding
scale_named_phony.h5
  netCDF4-python, the file         phony_dim_0 = 4, phony_dim_1 = 6; a on phony_dim_1;
                                   phony_dim_0 and v on phony_dim_0
  kerchunk _ARRAY_DIMENSIONS       a, phony_dim_0 and v all [phony_dim_0]
  xarray, the reference            refuses: conflicting sizes for dimension 'phony_dim_0'
  Fieldglass, file and reference   as netCDF4-python; the reference also lists an
                                   zarr.reference.fill-value finding for each array (#2777)
phony_named_unlimited.nc
  netCDF4-python, the file         phony_dim_0 = 3, phony_dim_1 = 4 (unlimited);
                                   a on both; s on phony_dim_1 [1, 2, _, _]
  kerchunk                         a [phony_dim_0, phony_dim_1] shape [3, 4] chunks [3, 1];
                                   s [phony_dim_1] shape [2] chunks [1024]
  xarray, the reference            refuses: conflicting sizes for dimension 'phony_dim_1'
  Fieldglass, file and reference   as netCDF4-python; the reference lists a
                                   zarr.dimension.length finding for s
phony_unlimited_whole_chunk.nc
  netCDF4-python, the file         phony_dim_0 = 3, phony_dim_1 = 4 (unlimited);
                                   a on both; s on phony_dim_1 [1, 2, _, _]
  kerchunk                         a [phony_dim_0, phony_dim_1] shape [3, 4] chunks [3, 1];
                                   s [phony_dim_1] shape [2] chunks [2]
  xarray, the reference            refuses: conflicting sizes for dimension 'phony_dim_1'
  Fieldglass, file and reference   as netCDF4-python; the reference lists a
                                   zarr.dimension.length finding for s
phony_unlimited_long_proof.nc
  netCDF4-python, the file         phony_dim_0 = 3, phony_dim_1 = 4 (unlimited);
                                   a on both [1, 2, 3, 4, 5, 6 then _ x 6]; s on phony_dim_1
  kerchunk                         a [phony_dim_0, phony_dim_1] shape [3, 2] chunks [3, 1];
                                   s [phony_dim_1] shape [4] chunks [4]
  xarray, the reference            refuses: conflicting sizes for dimension 'phony_dim_1'
  Fieldglass, file and reference   as netCDF4-python; the reference lists a
                                   zarr.dimension.length finding for a
```

Over a reference, Fieldglass reads axis `N` named `phony_dim_N` as unnamed
and names it by extent, as the file read names it in the root group, unless
the group proves the name real. An array that states the name on another
axis than `N`, which kerchunk never writes, proves it at any length: `s`
states `phony_dim_1` on its axis 0 in `phony_named_dims.nc` and in the
three unlimited files, whatever the lengths of `s` and `a` or the chunks of
`s`. An array named after the dimension, as `phony_dim_0` is in
`scale_named_phony.h5`, proves it at its own length only, as kerchunk names
`a`'s axis there `phony_dim_0` too, at the length of the file's
`phony_dim_1`. Such an array whose chunk is longer than it proves the name
at any length, as libhdf5 allows that only on an unlimited dimension.
Fieldglass gives a dimension the length
of its longest axis, a coordinate's included. zarr-python and xarray are
not followed. kerchunk records no maximum extent, so the reference cannot
tell `fixed_scale_shorter.h5`'s fixed `x` from an unlimited one, and reads
it as the valid file it would then be: that is the one difference from
the file read here, listed in the `fieldglass-zarr` crate docs.

| File | Bytes | SHA-256 |
|---|---|---|
| `kerchunk_netcdf/no_dimension_scales.h5` | 2208 | `4fc6e13b1065c4ff2739f75394720031269c7318a3ada4ac97ce6887f4945884` |
| `kerchunk_netcdf/no_dimension_scales.h5.kerchunk.json` | 1051 | `cd1408ef60e1a6e46965bebfb71bfbf0918ff0c84e52e54511cbf0af46043643` |
| `kerchunk_netcdf/fixed_scale_shorter.h5` | 6188 | `62cc9cfe8a4c0044c9650a267d62df242bed532bfb99ec1a1fc3e03d5026d0da` |
| `kerchunk_netcdf/fixed_scale_shorter.h5.kerchunk.json` | 699 | `dda7b30d9854e09985031a7efc02d3c95fe24df3630d9abe961ec8894e6d4617` |
| `kerchunk_netcdf/short_time_coordinate.nc` | 18528 | `e0f40ba2a6d6206d2d0747f057668467f268d149892d929609757b9542d788ef` |
| `kerchunk_netcdf/short_time_coordinate.nc.kerchunk.json` | 729 | `c70642cfe3fb82d3557fe0a3a324c08d8c1dfbac137d5a5f96ae5b3238a885c3` |
| `kerchunk_netcdf/phony_named_dims.nc` | 9037 | `9bf17d69ae35c3416858faf9c10fbc43f36e650839ee849f0821c7e0893371fd` |
| `kerchunk_netcdf/phony_named_dims.nc.kerchunk.json` | 1031 | `a77abb40842a731416a709d2e33064250c9008a300625c16f73732926a51621b` |
| `kerchunk_netcdf/scale_named_phony.h5` | 6408 | `b7de451f431da0644de5ab28fc9604b5d5a53ecdc8b82cd821070bde7ac7299e` |
| `kerchunk_netcdf/scale_named_phony.h5.kerchunk.json` | 1037 | `109c6372290e0b6bdf9bdf551d2ef1ab68da63f0cde87bf90a2786e53aabf1ee` |
| `kerchunk_netcdf/phony_named_unlimited.nc` | 17096 | `1777de87818f89ba5798b7ac46373d8ac4193750fb569953e0a2fb00a96a0d8d` |
| `kerchunk_netcdf/phony_named_unlimited.nc.kerchunk.json` | 890 | `e651c17bbd17101ae242a86530ea34c9943347de1e42e6031484e6b2fa5ba89c` |
| `kerchunk_netcdf/phony_unlimited_whole_chunk.nc` | 13008 | `f1734da26b8bd22ab639e6649b58665c91c63d8f47f34494c0b2f035b6b1822c` |
| `kerchunk_netcdf/phony_unlimited_whole_chunk.nc.kerchunk.json` | 890 | `576d21ad89191384cc573510e5e0f9d994a27b2742bf5392a75fb38c8a675483` |
| `kerchunk_netcdf/phony_unlimited_long_proof.nc` | 12968 | `6b668e996d9a84e0ec06b733ec3f597819ee651b5fc606691abe4ce1879e6d73` |
| `kerchunk_netcdf/phony_unlimited_long_proof.nc.kerchunk.json` | 798 | `88377ac965687535175a1c2ead2e83189a0387467c1871aa2ed5479465c7bb67` |

## A kerchunk reference to a plain HDF5 file whose fill is 0 (#2777)

`kerchunk_netcdf/plain_hdf5_fill.h5`, `kerchunk_netcdf/classic_missing_zero.nc`
and kerchunk 0.2.10's references to them (`SingleHdf5ToZarr` and
`NetCDF3ToZarr`) are built by
`tools/build_kerchunk_hdf5_default_fill_fixture.py` in the pre-commit venv
(kerchunk 0.2.10, zarr 3.3.0, h5py 3.16.0, netCDF4-python 1.7.4 with
netCDF-C 4.9.3 and libhdf5 1.14.6, xarray 2026.7.0), under a 4 GiB memory
cap, reproducible byte for byte, with inline threshold 0 and the URL moved
to a template `u` holding the bare file name, as the references above.
`tests/kerchunk_hdf5_default_fill.rs` reads them.

| File | Bytes | SHA-256 |
| --- | --- | --- |
| `kerchunk_netcdf/plain_hdf5_fill.h5` | 10624 | `1a7a398b56b245e292ce34b197d4f4d8eabbef4bd5fd506e467f8ea479abdb10` |
| `kerchunk_netcdf/plain_hdf5_fill.h5.kerchunk.json` | 1399 | `5777c2e7fce0c008dc5ea3371b15f260d203b3e9d9f017af15ed4051807167c3` |
| `kerchunk_netcdf/classic_missing_zero.nc` | 120 | `77d743381e12dfcc04e785f4b19e59ae2f1676fd91492578fb851dd358e24f19` |
| `kerchunk_netcdf/classic_missing_zero.nc.kerchunk.json` | 416 | `c1d7f4bd194774209257c82128e92ecf8605a8a5d8247827507caf3bf9ec1fee` |

The file is plain HDF5 from h5py with no dimension scales:

- `g/b` (3 x 4, int32, 0 to 11), no fill value set, so HDF5's default, 0.
- `n` (4, int16, -1, 0, 1, 2), with h5py's `fillvalue=-1`.
- `t` (4, float32, 0 to 3), with the text attribute `_FillValue` `"0"`.
- `z` (4, float32, 0 to 3), with a `float32` `_FillValue` of 0.

kerchunk writes a dataset with no `_Netcdf4` attribute with its HDF5 fill
value as the `fill_value` (`kerchunk/hdf.py`, `_translator`), and moves a
numeric `_FillValue` into it and drops the attribute (`_transfer_attrs`).
A text `_FillValue` is kept as text. So the reference's `fill_value`s are
0 (`g/b`), -1 (`n`), 0.0 (`t`, from its text) and 0.0 (`z`), and only `t`
states a `_FillValue`. Read under the memory cap (`_` is missing):

```
  netCDF4-python, the file    g/b [0 .. 11]; n [-1, 0, 1, 2]; t [0, 1, 2, 3]
                              (it does not use a text _FillValue); z [_, 1, 2, 3]
  zarr-python, the reference  every stored value as written
  xarray, the reference       g/b [nan, 1 .. 11]; n [nan, 0, 1, 2]; t [nan, 1, 2, 3];
                              z [nan, 1, 2, 3]
  Fieldglass, the file        g/b [0 .. 11]; n [-1, 0, 1, 2]; t [_, 1, 2, 3], the text
                              read as 0 (#2719); z [_, 1, 2, 3]
  Fieldglass, the reference   as xarray, with a zarr.reference.fill-value finding for
                              g/b and z
```

`g/b` is the difference the `fieldglass-zarr` crate docs list: its stored 0
is a value in the file and missing through the reference. `z` is the
NetCDF-4 case, a `_FillValue` of 0 the reference cannot tell from HDF5's
default, so it is listed too, though the file masks its 0 as well. `n`'s
fill of -1 is masked through the reference with no finding, as a
reference cannot tell it from a `_FillValue`. `t` states a `_FillValue`,
so it has no finding.

`classic_missing_zero.nc` is NetCDF-3 classic from netCDF4-python, with
one variable, `m` (4, short, 0 to 3), whose `missing_value` is 0.
`NetCDF3ToZarr` moves it into the `fill_value` and drops the attribute, so
the reference cannot tell it from HDF5's default fill:

```
  netCDF4-python, the file    m [_, 1, 2, 3]
  zarr-python, the reference  m fill_value 0, no attribute but _ARRAY_DIMENSIONS,
                              [0, 1, 2, 3]
  xarray, the reference       m [nan, 1, 2, 3]
  Fieldglass, both            m [_, 1, 2, 3], with a zarr.reference.fill-value finding
                              through the reference, whose message says a netCDF
                              variable's fill reaches it so too
```

### The chunks a reference holds (#2785)

The same script builds `kerchunk_netcdf/plain_hdf5_unwritten_chunk.h5` and
`SingleHdf5ToZarr`'s reference to it, with an inline threshold of 20 bytes,
and `kerchunk_netcdf/mzz_single_zarr_inline.kerchunk.json`, a reference
with no file behind it. `tests/kerchunk_hdf5_default_fill.rs` reads them.

| File | Bytes | SHA-256 |
| --- | --- | --- |
| `kerchunk_netcdf/plain_hdf5_unwritten_chunk.h5` | 6088 | `cb49f9ea8adb2672a4cadcd35b8a10a5f552f69d1e840d3c99188be0d8e8af20` |
| `kerchunk_netcdf/plain_hdf5_unwritten_chunk.h5.kerchunk.json` | 1035 | `d2512c95cd3cb121b82600cc50aacbd00beca98ac7e45d318039cae63bf36588` |
| `kerchunk_netcdf/mzz_single_zarr_inline.kerchunk.json` | 1089 | `7ba68c6153dd7c918d625e10a5cea9f0b20339458e68d227eba9d0a302fdcac8` |

The HDF5 file is plain, from h5py, with no dimension scales:

- `s` (8, int64, chunks of 4), only its second chunk written, 0 to 3. An
  HDF5 chunk no one wrote has no key in kerchunk's reference, so it holds
  `s/1`, a range of 32 bytes, and no `s/0`.
- `c` (8, int16, 0 to 7, contiguous), 16 bytes, under the threshold, so
  kerchunk writes its one chunk, `c/0`, inline.
- `e` (8, float64, one chunk of 8), never written (#2803), so the
  reference holds its `.zarray` and `.zattrs` and no chunk key at all.

```
  netCDF4-python, the file    s [0, 0, 0, 0, 0, 1, 2, 3]; c [0 .. 7]; e [0.0 x 8]
  zarr-python, the reference  e fill_value 0.0, [0.0 x 8]
  xarray, the reference       s [nan, nan, nan, nan, nan, 1, 2, 3]; c [nan, 1 .. 7];
                              e [nan x 8]
  Fieldglass, the file        as netCDF4-python
  Fieldglass, the reference   as xarray, with a zarr.reference.fill-value finding for
                              c, e and s
```

The `MultiZarrToZarr` reference combines, along `time`, two zarr-python v2
stores built in a temporary folder and not kept, each read with
`kerchunk.zarr.single_zarr`. Each holds an `int16` `t` (1 x 3 on `time`,
`x`, blosc) with a `fill_value` of 0, `[0, 1, 2]` and `[3, 0, 5]`, and an
`int32` coordinate `time`. `MultiZarrToZarr`'s default inline threshold is
500 bytes, so it writes every chunk inline, and the reference names no URL:

```
  xarray, each store          t [nan, 1, 2] and [3, nan, 5]
  zarr-python, the reference  t fill_value 0, [0, 1, 2, 3, 0, 5]
  xarray, the reference       t [nan, 1, 2, 3, nan, 5]
  Fieldglass, the reference   t [_, 1, 2, 3, _, 5], with no zarr.reference.fill-value
                              finding, as the stores read the same
```

## A kerchunk reference to chunks past the decode ceiling (#2804)

`kerchunk_netcdf/hdf5_chunk_past_ceiling.h5.kerchunk.json` is kerchunk
0.2.10's `SingleHdf5ToZarr` reference to `fieldglass-netcdf`'s committed
`hdf5_chunk_past_ceiling.h5` (#970; its provenance is in that crate's
`tests/fixtures/NOTICE.md`). It is built by
`tools/build_kerchunk_chunk_ceiling_fixture.py` in the pre-commit venv
(kerchunk 0.2.10, h5py 3.16.0, hdf5plugin 7.0.0), under a 4 GiB memory cap,
reproducible byte for byte, at kerchunk's default inline threshold of 100
bytes and with the URL moved to a template `u` holding the bare file name.
kerchunk reads only the file's metadata and chunk index, so no chunk is
decoded. `deflate_f8_bomb`'s 17-byte chunk is inline; the two zstd chunks
are byte ranges (4056 + 32782 and 39774 + 10254, where the file's oracle
places them), and `deflate_f8_unwritten` has no chunk key. kerchunk writes
each HDF5 filter as a v2 filter with no compressor. Nothing reads the
chunks back through zarr-python: each decodes to 320 MiB or 1 GiB.
`tests/kerchunk_chunk_ceiling.rs` reads it.

| File | Bytes | SHA-256 |
| --- | --- | --- |
| `kerchunk_netcdf/hdf5_chunk_past_ceiling.h5.kerchunk.json` | 1726 | `4fcb30ff12f368398a93cb62b8be0e1fc2a1fde4ad32da11067ab0c736775378` |

## Chunks no filter decompresses, and kerchunk's reference to them (#2829)

`kerchunk_netcdf/chunk_no_decompressor.h5` and kerchunk 0.2.10's
`SingleHdf5ToZarr` reference to it are built by
`tools/build_kerchunk_no_decompressor_fixture.py` in the pre-commit venv
(kerchunk 0.2.10, h5py 3.16.0 with libhdf5 2.0.0), under a 4 GiB memory cap,
reproducible byte for byte, at kerchunk's default inline threshold of 100
bytes and with the URL moved to a template `u` holding the bare file name.

The file holds four `(1, 4, 4)` datasets with `maxshape=(None, None, None)`,
each in one chunk: `shuffle_f8` (`float64`, `(32, 1024, 1025)`, 256.2 MiB)
and `shuffle_i2` (`int16`, `(1200, 512, 512)`, 600 MiB) under the shuffle
filter alone, `gzip_f8`, the first's chunk under gzip, and `plain_f8`, the
same chunk under no filter. Each chunk is written short with
`write_direct_chunk`: 64 zero bytes for the shuffle and plain ones,
and a zlib stream of 1 KiB of zeros for the gzip one. A real shuffle-only
chunk that size is as large on disk, and fieldglass refuses each of these for
the size its dimensions state before it reads the chunk, so the stored bytes
are never read. libhdf5 would read the short shuffle and plain chunks as
damaged, and is not asked to. kerchunk writes `filters: [shuffle]` with no
compressor for the shuffle chunks, neither for the plain one, and
`filters: [zlib]` for the gzip one, all four inline.
`tests/kerchunk_no_decompressor_ceiling.rs` reads them.

| File | Bytes | SHA-256 |
| --- | --- | --- |
| `kerchunk_netcdf/chunk_no_decompressor.h5` | 16808 | `8f6ee3c23658790cd7e7f9ca8e9caa66a780990c89f7deae83253fde58f0f599` |
| `kerchunk_netcdf/chunk_no_decompressor.h5.kerchunk.json` | 2758 | `2a12ac84d0dc9cca2b52021fe6cc0133f6bc879e3392ffa328112013e31653bd` |

## A contiguous dataset past the chunk ceiling, and kerchunk's reference to it (#2813)

`kerchunk_netcdf/contiguous_past_ceiling.h5.head` is the head of an h5py
3.16.0 file (libhdf5 2.0.0) holding one contiguous `float64` dataset `v` of
33,554,433 zeros, 256 MiB and 8 bytes: the 2048 bytes before the dataset's
data, which ends the file. `contiguous_past_ceiling.h5.kerchunk.json` is
kerchunk 0.2.10's `SingleHdf5ToZarr` reference to the whole file, `v` as one
chunk with no codec at bytes 2048 + 268435464. Both are built by
`tools/build_kerchunk_contiguous_past_ceiling_fixture.py` in the pre-commit
venv under a 4 GiB memory cap, reproducible byte for byte, with the URL
moved to a template `u` holding the bare file name; the script checks that
the data ends the file. `tests/kerchunk_contiguous_past_ceiling.rs` serves
the head and then zeros, which is the whole file, and pins that it reads
while its reference is refused.

| File | Bytes | SHA-256 |
| --- | --- | --- |
| `kerchunk_netcdf/contiguous_past_ceiling.h5.head` | 2048 | `e95fad52b6add10ef39c97f52e993d75edeb6f4196765ceb71d87f14d006ddcb` |
| `kerchunk_netcdf/contiguous_past_ceiling.h5.kerchunk.json` | 454 | `03c5ac189ceb4441ce7bfba4cf3516d07c2694a34354b104cce3f809fac0925b` |

## A kerchunk reference to a NetCDF-4 file with groups (#2751)

`kerchunk_netcdf/nested_group_dimensions.nc` and kerchunk 0.2.10's
`SingleHdf5ToZarr` reference to it are built by
`tools/build_kerchunk_nested_groups_fixture.py` in the pre-commit venv
(kerchunk 0.2.10, zarr 3.3.0, h5py 3.16.0, netCDF4-python 1.7.4 with
netCDF-C 4.9.3 and libhdf5 1.14.6), reproducible byte for byte, with the
settings of the section above. `tests/kerchunk_netcdf_dimensions.rs` reads
them.

The file is NetCDF-4 with the groups `g` and `g/h`:

- the root: `t`, unlimited, and `x` (3); the coordinates `t` (10, 20),
  written for 2 records, and `x` (1, 2, 3); `v` (t, x) written for 2
  records (1 to 6);
- `g`: `y` (2), with the coordinate `g/y` (100, 200), and `z` (4), which
  has no coordinate variable; `q` (t) written for 3 records (7, 8, 9); `w`
  (y, x) (11 to 16); `u` (z, x) (21 to 32);
- `g/h`: `r` (y, t), on `g`'s `y` and the root's `t`, written for 3
  records (41 to 46).

kerchunk names an axis with a dimension scale attached after the scale's
HDF5 path less its leading `/`, and a scale after its own path
(`kerchunk/hdf.py`, `_get_array_dims`: `dset.dims[n][0].name[1:]`). It
leaves out the scale netCDF-C writes for `z`, which holds no data (`if
h5py.h5ds.is_scale(h5obj.id) and not cinfo: return`). Read under a 4 GiB
memory cap (`_` is missing):

```
nested_group_dimensions.nc
  netCDF4-python, the file         / t = 3 (unlimited), x = 3; /g y = 2, z = 4
                                   t [10, 20, _], v on (/t, /x) [1 to 6, _ x 3]
                                   g/q on /t [7, 8, 9]; g/w on (/g/y, /x); g/u on (/g/z, /x)
                                   g/h/r on (/g/y, /t) [41 to 46]
  kerchunk _ARRAY_DIMENSIONS       t [t] shape [2], v [t, x] shape [2, 3], x [x]
                                   g/y [g/y], g/q [t] shape [3], g/w [g/y, x], g/u [g/z, x]
                                   g/h/r [g/y, t] shape [2, 3]
  xarray 2026.7.0, open_datatree   / t = 2, x = 3; /g lists none of its arrays, and no /g/h
  Fieldglass, the file             dimensions t = 3, x = 3, g/y = 2, g/z = 4
  Fieldglass, the reference        as the file, with a zarr.dimension.length finding
                                   for t and for v; before #2751 eight dimensions:
                                   t = 2, x = 3, g/t = 3, g/x = 3, g/g/y = 2, g/g/z = 4,
                                   g/h/t = 3, g/h/g/y = 2
```

netCDF-C matches an attached scale to a dimension in the variable's own
group or the nearest enclosing one (`libhdf5/hdf5open.c`,
`rec_match_dimscales`), and finds a dimension by name in a group and then
in each parent, a name starting with `/` being a full path
(`libsrc4/nc4dim.c`, `NC4_inq_dimid`). Over a reference Fieldglass reads a
name with a `/` as the path kerchunk wrote, and a name alone as the
dimension of the nearest group that declares it. zarr-python and xarray are
not followed.

| File | Bytes | SHA-256 |
|---|---|---|
| `kerchunk_netcdf/nested_group_dimensions.nc` | 24746 | `635a4264e065085fd9ba69a34f95292266d9ad20910e14c54971e5992fb516c9` |
| `kerchunk_netcdf/nested_group_dimensions.nc.kerchunk.json` | 2801 | `5f9c1b45df3c1c8bd12436e5ecb3db5bb9bb72b7fcf22abe44de23f7b1deb2f6` |

### An unlimited dimension only one variable's chunk shows (#2776)

The same builder writes `kerchunk_netcdf/unlimited_nested_chunked.nc` and
`kerchunk_netcdf/unlimited_sibling_chunked.nc` and their references, with
the same versions and settings, reproducible byte for byte. Each has the
root's unlimited `t` with no coordinate variable and `x` (3), and `v (t,
x)` written for 2 records (1 to 6) in chunks of (1, 3). `q (t)` is written
for 3 records (7, 8, 9) at netCDF-C's default chunk, and `r (t, x)` for 3
(41 to 49) in chunks of (1, 3): `q` in `g` and `r` in `g/h` in the first
file, `q` in `g1` and `r` in `g2` in the second. Read under a 4 GiB memory
cap:

```
unlimited_nested_chunked.nc, unlimited_sibling_chunked.nc
  netCDF4-python, the file         / t = 3 (unlimited), x = 3; every variable on /t
                                   v [1 to 6, _ x 3]; q [7, 8, 9]; r [41 to 49]
  kerchunk _ARRAY_DIMENSIONS       v [t, x] shape [2, 3] chunks [1, 3]
                                   q [t] shape [3] chunks [1024]
                                   r [t, x] shape [3, 3] chunks [1, 3]
  Fieldglass, the reference        as the file, with a zarr.dimension.length finding
                                   for v; at 235966e01 r was on a t of its own group's
```

Only `q`'s chunk is longer than its axis, the one trace of an unlimited
dimension kerchunk leaves, and it is in another group than `r`.

| File | Bytes | SHA-256 |
|---|---|---|
| `kerchunk_netcdf/unlimited_nested_chunked.nc` | 19676 | `fa11c9d0768b501d81ff714371db787342745f019ceb2a47356411d18c37902d` |
| `kerchunk_netcdf/unlimited_nested_chunked.nc.kerchunk.json` | 1305 | `6061c7d840fbf1683e2e4f51b6923be4e616bbe8f6e3a90c7833aac786a82dee` |
| `kerchunk_netcdf/unlimited_sibling_chunked.nc` | 19676 | `31b7debdadb7ab31712839d6a61b265b48abea5c3d8672d259bbec484ba42ef3` |
| `kerchunk_netcdf/unlimited_sibling_chunked.nc.kerchunk.json` | 1304 | `4c39b9caccfb10bd0c16cba97e343b230d472b341d8459a676249d2aff5828a8` |

## A coordinate variable of two dimensions through a kerchunk reference (#2802)

`kerchunk_netcdf/scale_2d_coordinates.nc`, `scale_2d_square.nc`,
`scale_2d_in_group.nc` and `station_coordinate.nc`, with kerchunk 0.2.10's
`SingleHdf5ToZarr` reference to each, are built by
`tools/build_kerchunk_scale_axes_fixtures.py` in the pre-commit venv
(kerchunk 0.2.10, zarr 3.3.0, h5py 3.16.0, netCDF4-python 1.7.4 with
netCDF-C 4.9.3 and libhdf5 1.14.6, xarray 2026.7.0), reproducible byte for
byte, with the settings of the sections above: inline threshold 0, and the
URL moved to a template `u` holding the bare file name.
`tests/kerchunk_netcdf_dimensions.rs` reads them.

Each is NetCDF-4 from netCDF4-python:

- `scale_2d_coordinates.nc`, the layout of #2802: `lat` (3) and `lon` (4);
  `lat (lat, lon)` (degrees_north, 40 to 51), `lon (lat, lon)`
  (degrees_east, 100 to 111) and `v (lat, lon)` (1 to 12) with
  `coordinates = "lat lon"`;
- `scale_2d_square.nc`: the same at 3 x 3, the longitude named `longitude`;
- `scale_2d_in_group.nc`: the root's coordinate `lon (lon)` (4, 100 to
  103), and in `g` its own `lat` (3), `lat (lat, lon)` (40 to 51) and
  `v (lat, lon)` (1 to 12);
- `station_coordinate.nc`: `station` (3) and `nv` (2); `station (station,
  nv)` (1 to 6), `station_bnds (station, nv)` (11 to 16), `t (station)`
  (21 to 23); and in `p`, on `p`'s own `station` (3) and `nv` (2),
  `station (station, nv)` (31 to 36) and `t (station)` (41 to 43), so no
  variable but the scale is on `p`'s `nv`.

netCDF-C writes a coordinate variable of two dimensions as an HDF5
dimension scale of rank 2, and names its axes in `_Netcdf4Coordinates` by
dimension id. It stores `lon (lat, lon)`, which is not `lon`'s coordinate
variable, as `_nc4_non_coord_lon`, and writes `lon` and `nv` as scales that
hold no data. libhdf5 attaches no scale to a scale, so kerchunk names every
axis of one after the scale itself (`kerchunk/hdf.py`, `_get_array_dims`:
`elif h5py.h5ds.is_scale(dset.id): dims.append(dset.name[1:])`), drops
`_Netcdf4Coordinates` (`_HIDDEN_ATTRS`), and leaves out a scale that holds
no data. Read under a 4 GiB memory cap:

```
scale_2d_coordinates.nc
  netCDF4-python, the file         lat = 3, lon = 4; lat, lon, v on (lat, lon)
  HDF5 datasets                    _nc4_non_coord_lon, lat, lon, v
  kerchunk _ARRAY_DIMENSIONS       lat [lat, lat]; _nc4_non_coord_lon [lat, lon]; v [lat, lon]
  xarray, the reference            refuses: conflicting sizes for dimension 'lat'
  Fieldglass, the reference        lat on (lat, lon), as the file; before #2802 on
                                   phony_dim_0, phony_dim_1 with a note of a clash
scale_2d_square.nc
  netCDF4-python, the file         lat = 3, lon = 3; lat, longitude, v on (lat, lon)
  kerchunk _ARRAY_DIMENSIONS       lat [lat, lat]; longitude [lat, lon]; v [lat, lon]
  xarray, the reference            lat on (lat, lat)
  Fieldglass, the reference        lat on (lat, lon), as the file; before #2802 on
                                   (lat, lat)
scale_2d_in_group.nc
  netCDF4-python, the file         / lon = 4; /g lat = 3; g/lat, g/v on (/g/lat, /lon)
  kerchunk _ARRAY_DIMENSIONS       lon [lon]; g/lat [g/lat, g/lat]; g/v [g/lat, lon]
  xarray, the reference            / lon = 4; /g lists none of its arrays
  Fieldglass, the reference        g/lat on (g/lat, lon), as the file; before #2802
                                   on g/phony_dim_0, g/phony_dim_1 with a note
station_coordinate.nc
  netCDF4-python, the file         station = 3, nv = 2; station, station_bnds on
                                   (station, nv); /p the same, p/station on (station, nv)
  HDF5 datasets                    nv, p/nv, p/station, p/t, station, station_bnds, t
  kerchunk _ARRAY_DIMENSIONS       station [station, station]; station_bnds [station, nv]
                                   p/station [p/station, p/station]; p/t [p/station]
  xarray, the reference            refuses: conflicting sizes for dimension 'station'
  Fieldglass, the reference        station on (station, nv), as the file; p/station on
                                   (p/station, p/phony_dim_0), as nothing in the
                                   reference names p's nv; before #2802 both on
                                   anonymous axes with a note
```

Over a reference Fieldglass reads an array whose every axis states its own
path as such a scale, keeps its first axis, and puts each later axis on
the one dimension of its group of that length that the array's other axes
are not on, as netCDF-C puts an axis with no scale. xarray is not followed:
it refuses two of these references and reads the square one on
`(lat, lat)`.

| File | Bytes | SHA-256 |
|---|---|---|
| `kerchunk_netcdf/scale_2d_coordinates.nc` | 9247 | `c9b7908bbfd03729cd1f9482a992f34df23a26b3d75887a24ddc20191befe60e` |
| `kerchunk_netcdf/scale_2d_coordinates.nc.kerchunk.json` | 1171 | `c6e43286e82f052bf5b8cd4a1482f42b1a4f3e3de7a0e8fa9ec3b666d91f0c39` |
| `kerchunk_netcdf/scale_2d_square.nc` | 9247 | `2118a36c818065f12919a9da1ae8b1b9d4b55ca4a7b7d43e73d4937c6ffabf9f` |
| `kerchunk_netcdf/scale_2d_square.nc.kerchunk.json` | 1145 | `b6045b35086a01300547afdc7d9debe818fe9a8c95836973dd62fd1e2e7ce0c9` |
| `kerchunk_netcdf/scale_2d_in_group.nc` | 9502 | `82cc3f75d53f413771b58fb24174eff51108c391fb664654244b3766ca69db49` |
| `kerchunk_netcdf/scale_2d_in_group.nc.kerchunk.json` | 1189 | `87ab08487faaac56eaa7f979e4ca376100c2687c354f9f9e9627d611f67a5e03` |
| `kerchunk_netcdf/station_coordinate.nc` | 9869 | `3bad3b9708aff9e4798b11cf8d211e4289c8704a1fd17190c1a73bccc0e20938` |
| `kerchunk_netcdf/station_coordinate.nc.kerchunk.json` | 1774 | `80c4ecb6270b61b3fe397360f16b4d59285d648282076176fc40dd653f65b947` |

### Where the reference cannot tell which dimension is meant (#2802)

The same builder writes `kerchunk_netcdf/scale_guess_station.nc`,
`scale_guess_level.nc`, `scale_square_repeat.nc`, `scale_cube.nc` and
`scale_two_fit.nc` and their references, with the same versions and
settings, reproducible byte for byte:

- `scale_guess_station.nc`: `station` (3), `nv` (2), `time` (5) and `bnds`
  (2); `station (station, nv)` (1 to 6), `time (time)` (0 to 4),
  `time_bnds (time, bnds)` (1 to 10) and `v (time, station)` (1 to 15);
- `scale_guess_level.nc`: `lat` (3), `lon` (4) and `level` (4); `lat (lat,
  lon)` (degrees_north, 40 to 51) and `level (level)` (0 to 3);
- `scale_square_repeat.nc`: `t` (3) and `x` (3); `t (t, t)` (100 to 108)
  and `v (t, x)` (1 to 9);
- `scale_cube.nc`: `t`, `y` and `x` (3 each); `t (t, y, x)` (0 to 26) and
  `v (t, y, x)` (1 to 27);
- `scale_two_fit.nc`: `lat`, `lon` and `z` (3 each); `lat (lat, lon)`
  (degrees_north, 40 to 48), `v (lat, lon)` (1 to 9) with `coordinates =
  "lat"`, and `w (z)` (0 to 2).

Read under a 4 GiB memory cap:

```
scale_guess_station.nc
  netCDF4-python, the file         station (station, nv); time_bnds (time, bnds)
  kerchunk _ARRAY_DIMENSIONS       station [station, station]; time_bnds [time, bnds]; no nv
  xarray, the reference            refuses: conflicting sizes for dimension 'station'
  Fieldglass, the reference        station on (station, bnds), with a
                                   zarr.reference.scale-axis finding
scale_guess_level.nc
  netCDF4-python, the file         lat (lat, lon); level (level)
  kerchunk _ARRAY_DIMENSIONS       lat [lat, lat]; level [level]; no lon
  xarray, the reference            refuses: conflicting sizes for dimension 'lat'
  Fieldglass, the reference        lat on (lat, level), with the finding
scale_square_repeat.nc
  netCDF4-python, the file         t (t, t); v (t, x)
  kerchunk _ARRAY_DIMENSIONS       t [t, t]; v [t, x]
  xarray, the reference            t on (t, t)
  Fieldglass, the reference        t on (t, x), with the finding; before #2802 (t, t)
scale_cube.nc
  netCDF4-python, the file         t (t, y, x); v (t, y, x)
  kerchunk _ARRAY_DIMENSIONS       t [t, t, t]; v [t, y, x]
  xarray, the reference            t on (t, t, t)
  Fieldglass, the reference        t on (t, t, t), as stated, with a finding for
                                   each later axis, as y and x both fit
scale_two_fit.nc
  netCDF4-python, the file         lat (lat, lon); v (lat, lon); w (z)
  kerchunk _ARRAY_DIMENSIONS       lat [lat, lat]; v [lat, lon]; w [z]
  xarray, the reference            lat on (lat, lat)
  Fieldglass, the reference        lat on (lat, lat), as stated, with the finding,
                                   as lon and z both fit
```

kerchunk writes no array for a dimension that only the scale is on, and
writes `t (t, t)` as it writes `lat (lat, lon)`, so the reference cannot
tell these from the files above. Where two dimensions have an axis's
length, the reference does not say which the file names. Each value reads
as in the file.

| File | Bytes | SHA-256 |
|---|---|---|
| `kerchunk_netcdf/scale_guess_station.nc` | 10032 | `172787402461ea2bbe3851f20c4a20696d578204525c98b22fe6c76422b209e0` |
| `kerchunk_netcdf/scale_guess_station.nc.kerchunk.json` | 1380 | `4a90b51d8910bd3ebb8987fab4f089dea6764b1c3b8fab0954a38b02bbdfe296` |
| `kerchunk_netcdf/scale_guess_level.nc` | 3574 | `c4b0a4764d1c93d6ecb16d87ce07e04ce688fa965e53ac9cd95b2502fce3a7a7` |
| `kerchunk_netcdf/scale_guess_level.nc.kerchunk.json` | 765 | `18393352bde38718a971d7aec8df71bf53769c273fcd0f9195d8a4051c765c21` |
| `kerchunk_netcdf/scale_square_repeat.nc` | 9199 | `28b5bc68677ac043ceb630d7ae634e54e34ff443cdfaa3a3745c6a5cb6e8f9de` |
| `kerchunk_netcdf/scale_square_repeat.nc.kerchunk.json` | 725 | `263964807f731186c8b84f87d42b0782d29699964028a00bd19eb36d75010f2b` |
| `kerchunk_netcdf/scale_cube.nc` | 9569 | `61f8c5344f1d287ab957c1eaf20be71d341f3d9b5eb7edfc443a06d9e29b911c` |
| `kerchunk_netcdf/scale_cube.nc.kerchunk.json` | 742 | `cdf4de203ebb5ce436286575d538a74ce98ce9c3221aa10b2817436ab736608a` |
| `kerchunk_netcdf/scale_two_fit.nc` | 9597 | `3401b463f4ba64b53a50ac14730b79b7897755bc6d9081f8f0d88b59741bc9a7` |
| `kerchunk_netcdf/scale_two_fit.nc.kerchunk.json` | 1066 | `32f8b5807aad95ec280e6b600e4ee37aebd0d44ece570bdb1e9d04c6b36b28f1` |

## A kerchunk reference to a `double` sentinel on a `float` (#2700)

`kerchunk_netcdf/netcdf4_narrowed_sentinel.nc.kerchunk.json` is kerchunk
0.2.10's `SingleHdf5ToZarr` output for
`fieldglass-netcdf/tests/fixtures/netcdf4_narrowed_sentinel.nc` (its
`NOTICE.md`), which is not copied here. Built by
`tools/build_kerchunk_netcdf_narrowed_sentinel_fixtures.py` in the venv
above (kerchunk 0.2.10, zarr 3.3.0, h5py 3.16.0, netCDF4-python 1.7.6),
reproducible byte for byte, with the same two settings: inline threshold 0,
and the URL moved to a template `u` holding the bare file name.
`tests/narrowed_sentinel.rs` reads it.

kerchunk keeps each `missing_value` in `.zattrs` as stated, with
`fill_value: null`, and moves each `_FillValue` into the array's
`fill_value`, cast to `<f4`: `sf`'s 1e20 is written as
1.0000000200408773e20 and `sz`'s 1e-46 as 0.0, with no `_FillValue` left
in `.zattrs`. Read by netCDF4-python 1.7.6 from the file, by zarr-python
through the reference, and by Fieldglass both ways (`_` is missing):

```
var  netCDF4-python            zarr-python                  Fieldglass, file          Fieldglass, reference
fm   [1e20, 1, -999.9, 2]      [1e20, 1, -999.9, 2]         [_, 1, _, 2]              [_, 1, _, 2]
fz   [0, 3.4028235e38, 1, 2]   [0, 3.4028235e38, 1, 2]      [0, 3.4028235e38, 1, 2]   [0, 3.4028235e38, 1, 2]
fp   [0.2, 2, 4, 6]            [0.1, 1, 2, 3] (raw)         [_, 2, 4, 6]              [_, 2, 4, 6]
sf   [1e20, 1, _, 2]           [1e20, 1, 9.96921e36, 2]     [_, 1, 9.96921e36, 2]     [_, 1, 9.96921e36, 2]
sz   [0, 1, _, 2]              [0, 1, 9.96921e36, 2]        [0, 1, _, 2]              [_, 1, 9.96921e36, 2]
```

Through the reference, `sz`'s 0 is the v2 `fill_value` presented as its
`_FillValue`, so it masks the stored 0, as xarray 2026.12.0 reads the file;
the default fill is data, as for any variable read through a reference (the
`fieldglass-zarr` crate's known differences). The reference lists an
`zarr.reference.fill-value` finding for `sz`, which says so (#2777).

kerchunk 0.2.10 cannot translate the classic
`netcdf_narrowed_sentinel_classic.nc`: `NetCDF3ToZarr` takes a variable's
`missing_value` as its `fill_value` with `float()`, which raises
`TypeError` on `fm`'s two entries. The test builds that reference by hand.

| File | Bytes | SHA-256 |
|---|---|---|
| `kerchunk_netcdf/netcdf4_narrowed_sentinel.nc.kerchunk.json` | 1792 | `1052630d7d95d9760e5bbe7a7a73c8a0fd2cdd3cc84607cedd7d0cf0008dc32c` |

## A kerchunk reference to an `_Unsigned` sentinel (#2718)

`kerchunk_netcdf/netcdf4_unsigned.nc.kerchunk.json` is kerchunk 0.2.10's
`SingleHdf5ToZarr` output for
`fieldglass-netcdf/tests/fixtures/netcdf4_unsigned.nc` (its `NOTICE.md`),
which is not copied here. Built by
`tools/build_kerchunk_netcdf_unsigned_sentinel_fixture.py` with kerchunk
0.2.10, zarr 3.3.0, h5py 3.16.0, netCDF4-python 1.7.4 and xarray 2026.7.0,
reproducible byte for byte, with the same two settings as the references
above: inline threshold 0, and the URL moved to a template `u` holding the
bare file name. `tests/kerchunk_unsigned_sentinel.rs` reads it.

kerchunk keeps `mvu`'s `int` `missing_value` of 65534, the unsigned value
of its stored -2, in `.zattrs` as stated, with `fill_value: null`, and
moves `hf`'s `int` `_FillValue` of 65535 into the array's `fill_value`,
cast to `<i2`, so -1. Read from the file by netCDF4-python 1.7.4, through
the reference by zarr-python (kerchunk's own read) and xarray 2026.7.0, and
by Fieldglass both ways (`_` is missing):

```
var  netCDF4-python        zarr-python (raw)    xarray                  Fieldglass, file and reference
mvu  [65534, 1, 2, 3]      [-2, 1, 2, 3]        [nan, 1, 2, 3]          [_, 1, 2, 3]
hf   [65535, 32769, 1, 2]  [-1, -32767, 1, 2]   [nan, 32769, 1, 2]      [_, 32769, 1, 2]
```

netCDF4-python does not use either sentinel ("cannot be safely cast"), the
divergence the `fieldglass-netcdf` fixtures' NOTICE.md records. Fieldglass
reads each as the stored value it stands for, as xarray reads the
reference. From the file, both are repairs under
`netcdf.attribute.unsigned-sentinel`. Through the reference only `mvu`'s
is: kerchunk has already cast `hf`'s `_FillValue` to the `fill_value` -1,
a value of the type, so there is nothing left to repair.

kerchunk 0.2.10 cannot translate the classic `netcdf_unsigned_classic.nc`:
`NetCDF3ToZarr` takes `mvu`'s `missing_value` as the array's `fill_value`,
and zarr-python 3.3.0 refuses 65534 for an `int16` (`OverflowError`). The
test builds that reference by hand.

| File | Bytes | SHA-256 |
|---|---|---|
| `kerchunk_netcdf/netcdf4_unsigned.nc.kerchunk.json` | 9663 | `f0955ad4b5ad3a72d19cb9574d220e8bd4b6b9253b897d3ef0286d1d4acfe4ce` |

## kerchunk references whose CF attributes kerchunk rewrote (#2719)

`kerchunk_netcdf/cf_packed_data.nc.kerchunk.json` and
`kerchunk_netcdf/missing_value_classic.nc.kerchunk.json` are kerchunk
0.2.10's `NetCDF3ToZarr` output for the classic fixtures of those names in
`fieldglass-netcdf/tests/fixtures` (their `NOTICE.md`), which are not copied
here. Built by `tools/build_kerchunk_netcdf_text_attribute_fixtures.py` with
the pre-commit venv's kerchunk 0.2.10, zarr 3.3.0 and netCDF4-python 1.7.4
(netCDF-C 4.9.3), under a 4 GiB memory cap, reproducible byte for byte,
with the same two settings as the references above: inline threshold 0, and
the URL moved to a template `u` holding the bare file name.
`tests/kerchunk_netcdf_text_attribute.rs` reads them.

`NetCDF3ToZarr` writes each attribute but `scale_factor` and `add_offset`
as `str()` of the value scipy read, and drops `_FillValue` and
`missing_value`, putting the `missing_value`, or with none the
`_FillValue`, in the array's `fill_value`:

- `cf_packed_data.nc`'s `short` `temp` has `_FillValue` -9999,
  `scale_factor` 0.0625, `add_offset` 250 and `valid_range` 0 to 10000. The
  reference has `fill_value` -9999 and `valid_range` as the text
  `"[    0 10000]"`.
- `missing_value_classic.nc`'s `short` `temp` has `_FillValue` -9999 and
  `missing_value` -8888. The reference has `fill_value` -8888 and neither
  attribute.

Measured 2026-12-31, read from the file by netCDF4-python 1.7.4 and xarray
2026.7.0, through the reference by zarr-python 3.3.0 (kerchunk's own read,
raw, as it applies no CF attribute) and xarray 2026.7.0, and by Fieldglass
both ways (`_` is missing, raw values in brackets):

```
cf_packed_data.nc temp, stored [-50, 0, 2500, 10000, 15000, -9999, 5000, 9999, 1, 7500, 250, 10000]
netCDF4-python, file        [_, 250, 406.25, 875, _, _, 562.5, 874.9375, 250.0625, 718.75, 265.625, 875]
xarray, file and reference  [246.875, 250, 406.25, 875, 1187.5, _, 562.5, ...]
Fieldglass, file            [_, 250, 406.25, 875, _, _, 562.5, ...]
Fieldglass, reference       [_, 250, 406.25, 875, _, _, 562.5, ...]  (246.875 and 1187.5 before #2719)

missing_value_classic.nc temp, stored [10, -9999, 20, -8888, 30, -8888]
netCDF4-python and xarray, file            [10, _, 20, _, 30, _]
zarr-python, reference                     [10, -9999, 20, -8888, 30, -8888] (fill_value -8888)
xarray and Fieldglass, reference           [10, -9999, 20, _, 30, _]
Fieldglass, file                           [10, _, 20, _, 30, _]
```

xarray applies no valid range, to the file or the reference. netCDF4-python
1.7.4 does not use a `valid_range`, `valid_min`, `valid_max` or
`missing_value` stated as text ("cannot be safely cast to variable data
type"), and xarray 2026.7.0 keeps a text `missing_value` in the encoding and
masks nothing by it; both measured on small classic and NetCDF-4 files with
`valid_range` `"[    0 10000]"` and `"0 10000"`, `valid_min` `"0"` and
`missing_value` `"5000"` on a `short`. Fieldglass reads a text that holds
numbers alone as those numbers, a `cf.attribute.value-of-type` repair, so
through the reference it masks what the file masks, and reports the one
finding, which the file read does not list. The `_FillValue` dropped from
`missing_value_classic.nc` cannot be recovered from the reference, and
reading that cell as data is a known difference, listed in the
`fieldglass-zarr` crate docs.

| File | Bytes | SHA-256 |
|---|---|---|
| `kerchunk_netcdf/cf_packed_data.nc.kerchunk.json` | 1327 | `1e0e93953e8dbff455b739fae6e603a56a85482993246389a4b8e3cc222c0536` |
| `kerchunk_netcdf/missing_value_classic.nc.kerchunk.json` | 520 | `77eadc8cfddd966e8f53a7df995142616fb91e012b0e0a27806b8a4161771f21` |

## kerchunk references to variables stored under `_nc4_non_coord_` (#2768)

`kerchunk_netcdf/netcdf4_non_coord_named_dims.nc.kerchunk.json` and
`kerchunk_netcdf/hdf5_non_coord_prefix.h5.kerchunk.json` are kerchunk
0.2.10's `SingleHdf5ToZarr` references to the two fixtures of that name in
`crates/fieldglass-netcdf/tests/fixtures/` (their provenance is in that
directory's `NOTICE.md`), written by
`tools/build_netcdf4_non_coord_fixtures.py` in the pre-commit venv under a
4 GiB memory cap, reproducible byte for byte, with inline threshold 0 and
the URL moved to a template `u` holding the bare file name, as the sections
above write theirs. `tests/kerchunk_netcdf_dimensions.rs` reads them
beside the files.

kerchunk keeps each HDF5 name as its array's key, so the references name
netCDF-C's stored names, and leave out the pure dimensions, as above:

```
netcdf4_non_coord_named_dims.nc   _nc4_non_coord_x [y, x], g/_nc4_non_coord_z [time, g/z], lat, v
hdf5_non_coord_prefix.h5          _NC4_NON_COORD_u, _nc4_non_coord_, _nc4_non_coord_q,
                                  _nc4_non_coord_r, _nc4_non_coord_s, _nc4_non_coord_w,
                                  _nc4_non_coord_x, _nc4_non_coord_y, t, x
```

Over a reference Fieldglass lists each array as the direct read lists the
file: without the prefix, as netCDF-C does, unless the store has another
array at the shorter name. So the first lists `g/z`, `lat`, `v` and `x`,
on the file's axes and with its values, its chunks read from under the
stored name, and the second the names the direct read gives, among them
`_nc4_non_coord_x` beside the array `x`, and leaves out `r` as the
direct read does. kerchunk writes `_nc4_non_coord_q`, stored with HDF5's
scale-offset filter, with no filter, so its values through the reference
are the packed bytes and are not compared.

| File | Bytes | SHA-256 |
|---|---|---|
| `kerchunk_netcdf/netcdf4_non_coord_named_dims.nc.kerchunk.json` | 1611 | `30c808a8cdc17deab20789c9c6b4edd1653cd8655571fea59bd887216cc611a6` |
| `kerchunk_netcdf/hdf5_non_coord_prefix.h5.kerchunk.json` | 3512 | `4dd217ad4cd897bd33f00a4e8be383c857f6b886a1258580e494fc8fc806955a` |

## A kerchunk reference to CF attributes stated as strings (#2783)

`kerchunk_netcdf/string_array_cf_attributes.nc.kerchunk.json` is kerchunk
0.2.10's `SingleHdf5ToZarr` output for
`fieldglass-netcdf/tests/fixtures/string_array_cf_attributes.nc` (its
`NOTICE.md`), which is not copied here. Built with that file by
`tools/build_netcdf4_string_array_cf_attribute_fixtures.py` with the
pre-commit venv's kerchunk 0.2.10, zarr 3.3.0, h5py 3.16.0 and
netCDF4-python 1.7.4 (netCDF-C 4.9.3), under a 4 GiB memory cap,
reproducible byte for byte, with inline threshold 0 and the URL moved to a
template `u` holding the bare file name.
`tests/kerchunk_netcdf_string_array_attributes.rs` reads it.

The reference states each list of `NC_STRING`s as a JSON list of strings,
such as `"missing_value": ["1", "2"]`, and each one string, `NC_STRING` or
`NC_CHAR`, as a JSON string, such as `"scale_factor": "0.5"`. It leaves out
`f`, whose `_FillValue` of two strings h5py wrote: kerchunk quashes a
`TypeError` from its fill encoding and drops the variable. zarr-python
3.3.0 reads every other array through it as stored, -50, 0, 1 and 2.
Fieldglass reads them so too, the pairs `po`, `ps`, `pl` and `pt` unpacked by
neither of the two, and lists each attribute as one ignored
`cf.attribute.value-of-type` or `cf.attribute.packing-type` finding, as the
file read does.

| File | Bytes | SHA-256 |
|---|---|---|
| `kerchunk_netcdf/string_array_cf_attributes.nc.kerchunk.json` | 3629 | `614c485b28f5faf473378190bab8b06c61e38e470b806204f51d171d732a5ca3` |

## A NetCDF-4 file of 64-bit sentinels and its kerchunk reference (#2772)

`kerchunk_netcdf/wide_sentinel.nc` is written by netCDF4-python 1.7.4
(netCDF-C 4.9.3) from `tools/build_wide_sentinel_fixtures.py`, and
`kerchunk_netcdf/wide_sentinel.nc.kerchunk.json` is kerchunk 0.2.10's
`SingleHdf5ToZarr` output for it, with the settings of the references
above: inline threshold 0, and the URL moved to a template `u` holding the
bare file name. The same script writes the Zarr stores
`fieldglass-zarr/tests/fixtures/zips/wide_sentinel_*` (that crate's
`NOTICE.md`). It runs under a 4 GiB memory cap and rebuilds every file byte
for byte. `tests/kerchunk_wide_sentinel.rs` reads the file and the
reference.

Four variables of 4 on `x`, contiguous: `i64_number`, `int64` storing
`i64::MIN`, `i64::MAX`, `i64::MAX - 1`, 0, with `missing_value`
9223372036854775807; `i64_text`, the same with `missing_value` the string
`"9223372036854775807 9223372036854775808"`; `u64_number`, `uint64`
storing 0, `u64::MAX`, `u64::MAX - 1`, 1, with `missing_value`
18446744073709551615; each with a `_FillValue` of 7, which no cell holds;
and `i64_fill`, the `int64` data with `_FillValue` 9223372036854775806. The
first three state a `_FillValue` because kerchunk writes `fill_value` null
for a variable without one, where netCDF-C reads the type's default fill
(`u64::MAX - 1` on a `uint64`), a known difference the `fieldglass-zarr`
crate docs list.

Read on 2027-01-01 (`_` is missing):

```
variable     netCDF4-python 1.7.4        xarray 2026.7.0          Fieldglass, file and reference
i64_number   [MIN, _, MAX-1, 0]          [MIN, _, _, 0]           [MIN, _, MAX-1, 0]
i64_text     not used ("cannot be        [MIN, MAX, MAX, 0]       [MIN, _, MAX-1, 0], repaired
             safely cast")
u64_number   [0, _, MAX-1, 1]            [0, _, _, 1]             [0, _, MAX-1, 1]
i64_fill     [MIN, MAX, _, 0]            [MIN, _, _, 0]           [MIN, MAX, _, 0]
```

netCDF4-python compares the stored integer and is the oracle where it reads
the attribute. xarray compares in `float64` and masks the neighbor too, a
known divergence. A text `missing_value` is read as the numbers it holds,
as #2719 reads one, and its second number, 2^63, is reported as no value of
the type.

| File | Bytes | SHA-256 |
|---|---|---|
| `kerchunk_netcdf/wide_sentinel.nc` | 9371 | `f7b2abe393d7fe106a51f41f43a0a8f9be89745d365c9c0c222df237f7f19afe` |
| `kerchunk_netcdf/wide_sentinel.nc.kerchunk.json` | 1498 | `d8957946de0dfe3ea56f796639a8bbd8426c1c69830b33a54cdca9a32b84f1ad` |

## A kerchunk reference whose `.zattrs` writes a bare `NaN` (#2800)

`kerchunk_netcdf/non_finite_missing.nc` is a NETCDF4 file written by
netCDF4-python 1.7.4, and `kerchunk_netcdf/non_finite_missing.nc.kerchunk.json`
kerchunk 0.2.10's `SingleHdf5ToZarr` output for it, both by
`tools/build_zarr_non_finite_json_fixtures.py` (kerchunk 0.2.10, zarr 3.3.0,
h5py 3.16.0, xarray 2026.7.0), reproducible byte for byte, with the same two
settings as the references above: inline threshold 0, and the URL moved to a
template `u` holding the bare file name. The file holds two `float` 2 x 2
variables on `y` and `x`, no `_FillValue`: `v`, storing 1, -999, NaN, 2,
with `missing_value = [-999, NaN]`, and `w`, storing 1, Infinity,
-Infinity, 2, with `missing_value = [Infinity, -Infinity]`; and the global
attributes `title = "NaN"` (text) and `g = NaN` (a `float`).
`tests/kerchunk_non_finite_attributes.rs` reads it.

kerchunk writes each `.zattrs` with Python's `json`, so a non-finite
attribute is the bare word, which JSON (RFC 8259, section 6) has no way to
write:

```
.zattrs     {"title":"NaN","g":NaN}
v/.zattrs   {"_ARRAY_DIMENSIONS":["y","x"],"missing_value":[-999.0,NaN]}
w/.zattrs   {"_ARRAY_DIMENSIONS":["y","x"],"missing_value":[Infinity,-Infinity]}
```

Read by netCDF4-python from the file, by zarr-python 3.3.0 through the
reference (raw, as kerchunk's own read gives it), and by Fieldglass both
ways (`_` is missing):

```
var  netCDF4-python    zarr-python             Fieldglass, file   Fieldglass, reference
v    [1, _, _, 2]      [1, -999, nan, 2]       [1, _, _, 2]       [1, _, _, 2]
w    [1, _, _, 2]      [1, inf, -inf, 2]       [1, _, _, 2]       [1, _, _, 2]
```

Before #2800 Fieldglass refused each of these `.zattrs` as not JSON, so
through the reference `v` read -999 as data and the array had no
attributes.

| File | Bytes | SHA-256 |
|---|---|---|
| `kerchunk_netcdf/non_finite_missing.nc` | 8224 | `f9f5b95d0499a4d9db04ec6d2ea1744e84e84724a402e4a3bab469d3f5a0e36d` |
| `kerchunk_netcdf/non_finite_missing.nc.kerchunk.json` | 821 | `8fb756792c094ea6e46f470ee6cc1e59dd6b2a6977c8588fd48d713988606327` |

## A synthetic ICON grid and its grid NetCDF files (#1988)

ADR-0019 D10 commits no MPI-M grid NetCDF until its license is confirmed, so
these stand in for one: a grid of 400 cells over central Europe, built by
`tools/build_icon_grid_netcdf_fixtures.py` with netCDF4-python 1.7.4. The
grid files have the layout of the real ICON grid files (CDF-2, `clat` and
`clon` in radians on the `cell` dimension, the `uuidOfHGrid`,
`number_of_grid_used` and `centre` global attributes), and the first has
vertex variables beside them, which a reader of the centers must not touch.
The grid is number 900, which no DWD model uses, with UUID
`5e1f0a2b-3c4d-4e5f-8a9b-0c1d2e3f4a5b`, reference 1.

The GRIB2 messages keep §0, §1, §2 and §4 of DWD's ICON-D2 T_2M, CLAT and
CLON (`crates/fieldglass-grib2/tests/fixtures/icon_d2_*.grib2`, provenance in
that directory's `NOTICE.md`), with §3 changed to this grid's point count,
grid number and UUID, and §5 to §7 new: simple packing (template 5.0) at 16
bits, no bitmap, as DWD packs CLAT and CLON. eccodes 2.34.1 `grib_ls` reads
`icon_synthetic_t.grib2` as `2t`, `grid_simple`, 400 values from 274.405 to
291.055, and `icon_synthetic_clat_clon.grib2` as `tlat` from 43.0187 to
57.9812 and `tlon` from -4 to 19.9717. The tests check the centers a grid
file places against those CLAT and CLON, to within one 16-bit step.

The three files after the CLAT and CLON are those two messages with one or
two octets changed, by `tools/build_icon_attach_refusal_fixtures.py`, for the
conformance suite's `attach_grid/*` cases: §4 turned into product template
4.1 with perturbation numbers 1 and 39, as DWD's ICON-EPS members' CLATs
differ; the §5 reference value raised by 1.0; and §3's
`numberOfGridInReference` set to 3. eccodes 2.34.1 `grib_ls` reads the
members as `tlat` and `tlon`, template 1, perturbation numbers 1 and 39, with
the ranges above; the raised CLAT as `tlat` from 44.0187 to 58.9812; and the
reference-3 pair as `vlat` and `vlon`, the names its ocean-grid concepts give
reference 3, with the ranges above.

| File | What it is | Bytes | SHA-256 |
|---|---|---|---|
| `icon_synthetic_t.grib2` | A field on the grid | 969 | `5af99a2a65429cb58ae57b25d2db2c90fa244f696d2c3c9a6f4c58230801b505` |
| `icon_synthetic_clat_clon.grib2` | Its CLAT and CLON | 1938 | `85d3a42b42ab224dba52b6fb5591a896cdc4718ad3a69f83df5bc2deacd6a879` |
| `icon_synthetic_two_members.grib2` | Its CLAT and CLON as ensemble members 1 and 39 (#2257) | 3888 | `3f010f9466b5ec4f15506ab043ef51f56551203a1f05f860d62880252b0bc2c9` |
| `icon_synthetic_clat_twice_other_values.grib2` | Its CLAT, then its CLAT 1° further north (#2257) | 1938 | `79b56472152ed8f416114707b3ff74d442bfed8c8baaf6e8518b93ef4c09c642` |
| `icon_synthetic_two_point_sets.grib2` | Its CLAT and CLON, then both on reference 3 (#2282) | 3876 | `c21c1d4d5e972e89162279b6571c9f73ee80128820c8c79c80ab474129591b36` |
| `icon_synthetic_grid.nc` | The grid NetCDF, with vertices | 32996 | `268a5d985603f9616bf82accd43fdf7bed01b94a2ede2ef96a9b1a03fad366c1` |
| `icon_synthetic_grid_other_uuid.nc` | Last byte of `uuidOfHGrid` inverted | 10344 | `9e8b7ce01a39733477d8c7361c8a9a5cf35fde3714697d4f12fbc45606ba835e` |
| `icon_synthetic_grid_other_count.nc` | One more cell | 10368 | `b545c0695351bd6201757930c237c0d705c74ced5abd03d55b41d8ce645568ab` |
| `icon_synthetic_grid_no_clon.nc` | No `clon` | 6996 | `1ff51fed4c00a67aceadb99b17f69b0ba8689da135915ac71c2de55cfa3e14c1` |
| `icon_synthetic_grid_ecmwf.nc` | `centre` 98 (ECMWF) | 10344 | `e134d1ba1604e873a42847c24212810ffcf66b34b4eeac9f65aa616225a4bc61` |
| `icon_grid_declares_64mi_cells.nc` | Crafted: 64 Mi cells, one chunk of each center written | 28678 | `385d635722379cbdaa94bf56e4450c9df1bbbe1b91a4ef01a8895da37563e739` |
| `icon_grid_4_by_4_places.nc` | Crafted: 4096 cells in 16 places | 15305 | `a3b40038649594280b93f7f08b83d1a762ac5f2e851d4e5f554069afbfd64ba3` |
| `icon_grid_regular_512_by_512.nc` | A regular 512 by 512 grid, 262,144 cells | 34187 | `35d39e62aba622c335b38a0310407cd9216a444feea72ec5053401cf399649f2` |
| `icon_grid_regular_2049_by_2048.nc` | A regular 2049 by 2048 grid, 4,196,352 cells | 317674 | `bb610acc7b4cef4ed4b8498150130fb0d8f4f9262d872198b5243ed16461a484` |

The four files for #2206 are NetCDF-4, written by the same script, with
ICON-D2's grid key (UUID `c6b12daa-91ad-6404-5b26-c1b6452a2a20`, grid 47) so
DWD's T_2M matches them once its §3 point count is changed. Their `clat` and
`clon` are chunked and deflated. The first declares 64 Mi cells in chunks of
1 Mi and writes only the first chunk of each, one constant, so it stores far
less than one bit a cell. The second gives 4096 cells one of four latitudes
and one of four longitudes each, drawn with a fixed seed, about 1.5 kB a
center. The last two hold the cell centers of a regular latitude-longitude
grid, row by row from the south, none on a pole, so every cell has a place
of its own; each center repeats, and deflates to under half a bit a cell.
The larger is 2048 cells past the 4 Mi cells the extension's look beside a
field reads coordinates for (64 MiB at 16 bytes a cell).

The positions and values are synthetic. The GRIB2 headers kept are DWD's
data: CC BY 4.0, "Source: Deutscher Wetterdienst". Modified as described.

## MeteoSwiss ICON-CH2 horizontal constants (#2256)

`icon_ch2_constants.grib2` is four of the 17 messages of MeteoSwiss's
`horizontal_constants_icon-ch2-eps.grib2`, unchanged and in the file's
order, cut by `tools/build_icon_ch2_fixture.py`. The source is an asset of
the STAC collection `ch.meteoschweiz.ogd-forecasting-icon-ch2`
(<https://data.geo.admin.ch/api/stac/v1/collections/ch.meteoschweiz.ogd-forecasting-icon-ch2>),
fetched on 2026-12-17: 9,087,007 bytes, SHA-256
`dbca672db13c8253755281dc775fa48f2ada2ee228462de4acfd5356e7461d02`. Its
download link is signed and expires, so the builder reads a copy rather than
a URL, and checks that digest.

Every message is from center 215 (MeteoSwiss) on GRIB2 grid template 3.101,
grid 2, reference 1, 283,876 points, `uuidOfHGrid`
`bbbd5a09855499243c7a4aa4c8762920`, simple packing (template 5.0). eccodes
2.34.1 `grib_ls -p shortName,min,max,average` reads them as:

| Message | Parameter | eccodes reads | Bits | min | max |
|---|---|---|---|---|---|
| 0 | 0/3/6, terrain height | `h` | 16 | -5.13558 | 4205.36 |
| 1 | 2/0/30 | `unknown` | 0 | 0 | 0 |
| 2 | 0/191/2, CLON | `tlon` | 16 | -0.769138 | 17.6776 |
| 3 | 0/191/1, CLAT | `tlat` | 16 | 42.0786 | 50.4792 |

| File | Bytes | SHA-256 |
|---|---|---|
| `icon_ch2_constants.grib2` | 1,703,956 | `63293a691c0c9b98263ccf9642c613e0cd132493b72a3d706abbf268fa3d065d` |

The test's probe oracle is the eccodes PyPI wheel 2.48.0 decoding the three
messages (its minima and maxima agree with 2.34.1's above): for each place,
the cell whose center is nearest by great-circle distance, and the height
there. Zurich (47.3769° N, 8.5417° E) is cell 196,564 at 418.989 m, Lugano
(46.0037° N, 8.9511° E) cell 189,725 at 333.989 m, and Jungfraujoch
(46.5475° N, 7.9853° E) cell 192,836 at 3413.989 m.

License: MeteoSwiss Open Government Data, CC BY 4.0, "Source: MeteoSwiss".
The terms of use (<https://opendatadocs.meteoswiss.ch/general/terms-of-use>)
allow copying, redistributing and changing the data for any purpose when the
source is acknowledged, without implying that MeteoSwiss endorses the use.
Cut as described; the messages kept are unchanged.

## Saved views and PNGs that carry one (#1528)

`views/` holds view documents and PNGs, written by
`tools/build_view_fixtures.py` from nothing but the script. They are the
collection of saved views the ViewSpec is held to (ADR-0023): a later view
version adds files here and never edits one. `tests/view_spec.rs` pins each
by the SHA-256 below, and the script writes only files that are missing. The message identities are the
fingerprints the library gives `gfs_0p25_rh_2mb.grib2`'s message (GRIB2) and
`fieldglass-grib1`'s `cmc_wind_300_2010052400_p012.grib` (GRIB1), so a view
names a real message. The PNGs are a 2×2 RGB image; `with_view.png` carries
`message.fgview.json` in an uncompressed `iTXt` chunk keyed
`fieldglass:view`, which Pillow reads back when the script runs.

| File | What it is | Bytes | SHA-256 |
|---|---|---|---|
| `message.fgview.json` | Every group, a GRIB2 message, a GRIB1 Field B | 2583 | `ecc0afbc4c3508fec4dc117fbcf99a40c01b028550baae1b6214a2db761d47cf` |
| `variable.fgview.json` | A store, a variable and its steps, a manual window | 1150 | `8f403e56f36f462ef56a73c3704d823c81f622907683b3395e5461ff923543ce` |
| `minimal.fgview.json` | A version, a source and a selection | 221 | `6d3540bc7d86dd55e93ec1caacc93b90118bf57e1a67e36f93f2ecb56c3670a4` |
| `extra_keys.fgview.json` | `message` with keys a reader ignores | 2640 | `d38d178f31ecf9cd8afa9c8313400d9acc454e19258747549e6e634ac4263096` |
| `newer.fgview.json` | Version 3 | 67 | `3e31bdd61524a01eff3689ceb60eb1d1af9caf1cb3eea615bcc858b625fb66ed` |
| `record_v1.fgview.json` | The extension's own version 1 record | 1039 | `e8498b1b04756254ad6b6ab7ac77e64f8740d3881d959bd5583471c0cfcc69b0` |
| `unknown_target.fgview.json` | A projection no list holds | 1001 | `22ae8adf6b190f2f8b8827cd0ee5d8fb2df7dfda373692acb1bc6a3c329019e0` |
| `short_identity.fgview.json` | An identity with no level or time | 203 | `de33b7964f1a3647e26dbb7484fcf06165f77babf4df369e6196aae4ccbc12ba` |
| `no_view.png` | A PNG with no view | 75 | `3d27b4ed2fdfdb12b533f2ddf6e113f5f6ad516b1acd9ebb3ed1de5476ec51c6` |
| `with_view.png` | The same PNG carrying `message.fgview.json` | 1777 | `6fd0f79033adaea6dbcc612bccfc379fe9404c6597d5fce5449b502e21ec36bc` |
| `newer_writer.fgview.json` | Version 2 with a scale mode no list holds, written by Fieldglass 99.0.0 | 998 | `5ddbf23c93f9ffd92e7d9df7b247010e1009687722bfa4f1b414f76db2f8ad6b` |
| `view_bad_crc.png` | `with_view.png` with its view chunk's CRC wrong | 1777 | `e3db7f9a5daeb42c5d608f6191516fcc17bff24aaf6f347e13adc326241abb9c` |
| `two_views.png` | `with_view.png` with a second view chunk | 3479 | `93bcd5b1435c26730e982c0feec23a0fce5ad8d47bc1a646d62e2e0c84656a3f` |
| `compressed_view.png` | `no_view.png` with a zlib-compressed view chunk | 890 | `069370fc97d3a64a057ae7208a33d9676ca79f6284cda37dc1d44d8f8155ffdd` |
| `view_not_utf8.png` | `no_view.png` with a view chunk whose text is not UTF-8 | 109 | `d580405d8ebd92c136078866c4cff797283bd9e290b5f40d9d27f22d6282509e` |

Written for this project; no third-party data beyond the identities above,
which are numbers read from the two GRIB files.

## BUFR files with bytes before their message (#2245)

Two files of the ECMWF eccodes test data, kept byte for byte, for detection's
repair of the bytes in front of a message. Fetched on 2026-12-17 from
<https://sites.ecmwf.int/repository/eccodes/test-data/data/bufr/>, where
eccodes' own tests read them. eccodes 2.48.0 lists each as one edition 4
message.

| File | Bytes | SHA-256 | What is before `BUFR` |
|---|---|---|---|
| `goes16_nm.bufr` | 17339 | `c059beb463a8cb5bd27da06a5e9167b777fec5c51a829b5cb829ce58915e3490` | A starting line, the heading `INRX17 KNES 090846`, then the octets `00 00 43 90`. The message, at byte 35, is 17,295 bytes: NESDIS (center 160) satellite winds of 2018-05-09, 461 subsets. |
| `srals3_eumetsat.bufr` | 5312 | `04174f0b3c5036a92cce09a67aede19511162833a926cf5e61b3057963a1dc7c` | An FTP length field, a starting line and the heading `ISZX02 EUMS 552121`, whose day 55 is out of range. The message, at byte 41, is 5,257 bytes: EUMETSAT (center 254) Sentinel-3 SRAL altimetry of 2017-04-14, 5 subsets, under local table version 1. |

`goes16_nm.bufr` is NOAA NESDIS data, a work of the U.S. Government and in
the public domain (17 U.S.C. § 105). `srals3_eumetsat.bufr` contains
Copernicus Sentinel data 2017, processed by EUMETSAT; Copernicus Sentinel
data are free and open under the Copernicus data policy (Commission Delegated
Regulation (EU) No 1159/2013), which allows redistribution with that
attribution. Both are redistributed in the eccodes test data, as the other
eccodes test files in this repository are.

## Files with a decoy section 0 before their message (#2265)

Built by `tools/build_decoy_section_0_fixtures.py`, for the conformance
suite's `decoy_section_0/*` cases. Each is the five bytes `\0junk`, then a
section 0 of the message's own edition whose stated length, 12, does not end
on `7777`, then a committed one-message fixture byte for byte, whose SHA-256
the builder checks. Detection skips the junk and the decoy as a repair
(#2245), and the reader starts at the message.

| File | Bytes | SHA-256 | Decoy | Message, at the byte given |
|---|---|---|---|---|
| `decoy_then_grib1.grib1` | 201 | `76bebeafa3905418762ad33a7e69f12ecca9b26445640821a3524cd976568ee5` | `GRIB`, length 12, edition 1 | `crates/fieldglass-grib1/tests/fixtures/j_consecutive_latlon.grib1`, at 13 |
| `decoy_then_grib2.grib2` | 1120 | `f1034afd89c544355c3a4815d001d707046074843bf913a3c08d2e2868789f47` | `GRIB`, edition 2, length 12 | `crates/fieldglass-grib2/tests/fixtures/complex_regular_latlon.grib2`, at 21 |
| `decoy_then_bufr.bufr` | 167 | `97c1fc7abe6e0bab06d84486046e5fe3e87639dfd2a7fab9a1e429bb78662d26` | `BUFR`, length 12, edition 3 | `crates/fieldglass-bufr/tests/fixtures/edition3_structure.bufr`, at 13 |

The GRIB messages are ECMWF eccodes test data and samples (Apache 2.0), and
the BUFR message is hand-built by `tools/build_bufr_fixtures.py`; their
provenance is in the `NOTICE.md` of their directories. Modified as described.

## GFS messages for grouping into hypercubes (#2292)

Real NCEP GFS 1-degree output, cut out of the `pgrb2` files of the
2026-12-16 run on the NOAA Open Data Dissemination bucket
(<https://noaa-gfs-bdp-pds.s3.amazonaws.com/>) by HTTP range, with the
`.idx` NCEP publishes beside each file giving where each message starts.
Each message is kept byte for byte. `tools/build_message_groups_fixtures.py`
fetches and writes both files and lists the messages in order. NOAA's GFS
output is a work of the U.S. Government and in the public domain
(17 U.S.C. § 105).

| File | Bytes | SHA-256 | What it holds |
|---|---|---|---|
| `gfs_1p00_groups.grib2` | 936733 | `7339dce6e1248e1abf5536ee6e7648fbfdb5841a643f16b113f76750da1c717a` | 37 messages of the 00Z run at +24, +27 and +30 hours and the 06Z run at +18 hours: TMP at four pressure levels, at 2, 80 and 100 m and at the surface; UGRD and VGRD at 10 m; APCP over 18-24, 0-24, 24-27 and 24-30 hours; RH from 1 hPa up to 0.04 hPa (written in pascals below 1 hPa); CICEP at the surface, instant and averaged; then APCP 0-27 and 0-30 hours, two running totals. |
| `two_grids_groups.grib2` | 840 | `b6c9f8491442faee0c71ce1d7d156d71bfe1c2110c4a28c0861d899bfc74ce9f` | The +24 hour RH at 0.2 and 0.1 hPa from the file above, then the same two with their §3 grid moved one degree east (`Lo1` and `Lo2`, octets 51-54 and 60-63, each plus 1,000,000 micro-degrees). Only those octets differ. |

cfgrib 0.9.15.1 over eccodes 2.50.2 (the PyPI wheels) is the oracle for how
the first file splits. `Session::message_groups` agrees with it except in
three places, where it follows the WMO codes rather than eccodes' names:
cfgrib splits the RH levels written in pascals (`isobaricInPa`) from those in
hectopascals (`isobaricInhPa`), which are one surface type (100) in Code
Table 4.5; it splits `t2m`, `u10` and `v10` from `t`, `u` and `v` at other
heights above ground, which eccodes names by its `paramId` concepts while the
codes are the same; and it keeps one of the two APCP accumulations that end
at +24 hours (18-24 and 0-24) and drops the other, which the codes keep as
two groups of different lengths.
