# 0025 — GRIB2 data representation template 5.1 is read as WMO lays it out

**Status:** Proposed (2026-12-28). #2611, found by the review of #2595 (#2572).

## Context

Template 5.1, matrix values at grid point with simple packing
(`grid_simple_matrix`), carries an `NR × NC` matrix at each grid point, such
as a two-dimensional wave spectrum. WMO marks it experimental: "not validated
at the time of publication". `fieldglass-grib2` took its octets from eccodes'
`template.5.1.def`, which includes the shared `template.5.packing.def` (R, E,
D and bits, octets 12-20) and goes straight on to the matrix bit map
indicator. WMO's template begins with octets 12-21 "same as data
representation template 5.0", so it also has octet 21, the type of original
field values. Every later field in eccodes' layout sits one octet early, and
its section is one octet short.

| Octets (WMO) | WMO 5.1 | eccodes `template.5.1.def` | Octets (eccodes) |
|---|---|---|---|
| 12-15 | reference value R | `referenceValue` | 12-15 |
| 16-17 | binary scale factor E | `binaryScaleFactor` | 16-17 |
| 18-19 | decimal scale factor D | `decimalScaleFactor` | 18-19 |
| 20 | bits per packed value | `bitsPerValue` | 20 |
| 21 | type of original field values (Code Table 5.1) | (absent) | |
| 22 | 0 no matrix bit maps, 1 matrix bit maps present | `matrixBitmapsPresent` | 21 |
| 23-26 | number of data values encoded in Section 7 | `numberOfCodedValues` | 22-25 |
| 27-28 | NR, first dimension (rows) | `firstDimension` (NR) | 26-27 |
| 29-30 | NC, second dimension (columns) | `secondDimension` (NC) | 28-29 |
| 31 | first dimension coordinate value definition (Code Table 5.2) | `firstDimensionCoordinateValueDefinition` | 30 |
| 32 | NC1, coefficients for the first dimension | `NC1` | 31 |
| 33 | second dimension coordinate value definition (Code Table 5.2) | `secondDimensionCoordinateValueDefinition` | 32 |
| 34 | NC2, coefficients for the second dimension | `NC2` | 33 |
| 35 | first dimension physical significance (Code Table 5.3) | `firstDimensionPhysicalSignificance` | 34 |
| 36 | second dimension physical significance (Code Table 5.3) | `secondDimensionPhysicalSignificance` | 35 |
| 37 on | NC1 then NC2 IEEE 32-bit values | `coefsFirst[NC1]`, `coefsSecond[NC2]` | 36 on |

The evidence, all read on 2026-12-28:

- **WMO.** `wmo-im/GRIB2` (master),
  `GRIB2_Template_5_1_DataRepresentationTemplate_en.csv`: octets 12-21 "Same
  as data representation template 5.0", 22 the matrix bit map indicator,
  23-26 the number of values in Section 7, 27-28 NR, 29-30 NC, 31-36 as in the
  table, the coefficients from 37. Every row is marked Experimental.
  Template 5.0's CSV has octet 21 "Type of original field values".
- **NCEP's GRIB2 documentation** for 5.1
  (<https://www.nco.ncep.noaa.gov/pmb/docs/grib2/grib2_doc/grib2_temp5-1.shtml>)
  gives octets 12-21 as 5.0's, octet 21 the type of original field values,
  and puts the bit map indicator at 22 (its note 3).
- **ECMWF's own template page**
  (<https://codes.ecmwf.int/grib/format/grib2/templates/5/1>) lists the
  keys at WMO's octets: `matrixBitmapsPresent` at 22, `numberOfCodedValues`
  at 23-26, `firstDimension` at 27-28, through
  `secondDimensionPhysicalSignificance` at 36. It disagrees with the
  definition file eccodes reads.
- **NCEPLIBS-g2c** `src/drstemplates.c`, NCEP's reference encoder and decoder,
  has 5.1 commented out, as `{1, 15, 1, {4, -2, -2, 1, 1, 1, 4, 2, 2, 1, 1,
  1, 1, 1, 1}}`: fifteen entries, the fifth the one-octet type, with the
  extension sized by `list[10] + list[12]`, NC1 and NC2 at WMO's positions.
  The comment beside it, from the library's author, says NCEP never produced
  a 5.1 message and knows of no other center that did.
- **The Rust `grib` crate** (0.15) declares 5.1 with `orig_field_type`
  between the simple-packing block and `matrix_bitmap_present`.
- **eccodes** 2.34.1 (the pin), 2.45.0 and the `develop` branch all omit the
  octet. The 2.48 PyPI wheel writes a 35-octet §5 for `NC1 = NC2 = 0`.

No 5.1 message from a producer other than eccodes was found. Searched: the
eccodes tests (`grib_secondary_bitmap.sh`, `grib_change_packing.sh` and
`grib_ls.sh` only convert other messages to 5.1 with `grib_set`), NCEPLIBS-g2c
(never produced one), wgrib2 (`src/unpk.c` has no branch for packing 1 and
fails it as "packing type 1 not supported"; `src/Sec5.c` prints only octets
12-20 for it, which both layouts share), the WMO GRIB2 repository (tables
only, no sample messages) and a web search for 5.1 samples and decoders.

## Decision

1. **5.1 is read as WMO defines it**: octets 12-21 as template 5.0, the type
   of original field values at 21, the matrix bit map indicator at 22, and the
   rest as the table above. This follows the project's rule that the
   specification defines correct and reference libraries are oracles
   (conventions, "Correctness comes first"). NCEP's documentation, g2c and
   ECMWF's own template page agree with WMO. `MatrixSimplePackingTemplate`
   gains `original_field_type`.
2. **A section of the length eccodes writes is read in eccodes' layout, and
   the reader says so.** WMO's layout fixes the section at 36 + 4 (NC1 + NC2)
   octets, NC1 and NC2 read at octets 32 and 34; eccodes' at
   35 + 4 (NC1 + NC2), read at 31 and 33. The two differ by 1 modulo 4, so no
   section fits both. A section that fits WMO's is WMO's. One that fits only
   eccodes' is read as eccodes wrote it, with `original_field_type` `None`,
   and gives a `repaired` finding of `grib2.section.length` covering §5
   (ADR-0022). Any other length is read as WMO's, whose length checks refuse
   it if it is short. This is the same kind of reading by length as 4.44's
   four-octet forecast time (ADR-0017 decision 3), and it keeps every 5.1
   message known to exist readable, since eccodes wrote all of them.
3. **The divergence is recorded where it is tested.**
   `crates/fieldglass-grib2/tests/fixtures/NOTICE.md` records what eccodes
   2.34.1 reads from the WMO-layout fixtures, and `eccodes_reference.rs`
   carries the exemption for the true-matrix fixture.

## Consequences

- eccodes reads a WMO-layout 5.1 one octet off. On
  `matrix_simple_regular_latlon.grib2` (WMO layout, flat form) 2.34.1 reports
  `numberOfCodedValues = 1`, `NR = 61440`, `NC = 512`,
  `firstDimensionCoordinateValueDefinition = 3` and a byte of padding, but
  decodes the values correctly, since the flat form's §7 does not depend on
  them. On `matrix_reshape_16x31.grib2` (true-matrix form) it reads octet 21,
  the type, as the matrix bit map indicator, takes the field as flat, and
  decodes the secondary bit maps and values as 496 numbers.
- A WMO-layout section damaged by losing exactly its last octet can fit
  eccodes' length (when its coordinate definitions sum to its NC1 + NC2, as
  they do when all four are 0). It is then read in eccodes' layout, with the
  repair finding saying so, rather than refused.
- If eccodes adopts WMO's layout, the eccodes-layout fixture
  `matrix_simple_eccodes_layout.grib2` stays as a case of what older eccodes
  wrote, and the NOTICE entry for the WMO-layout fixtures changes.
- If WMO validates 5.1 and changes its layout, this record is revisited.
