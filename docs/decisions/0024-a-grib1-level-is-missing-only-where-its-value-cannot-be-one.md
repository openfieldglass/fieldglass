# 0024 — A GRIB1 level is missing only where all ones cannot be its value

**Status:** Accepted (2026-12-24). #2364.

## Context

GRIB1 codes a value that is not there with every bit set. PDS octets 11 and
12 hold a message's level: one 16-bit value, or for a layer two one-octet
bounds, top then bottom (FM 92 Code Table 3, NCEP's ON388 Table 3). Before
#2364 the reader showed a level of all ones as a number: type 100 at 0xFFFF
read `65535`, and ECMWF's type 210 read `655.35 hPa`.

eccodes 2.34.1 declares `level` and each layer octet, `topLevel` and
`bottomLevel`, `can_be_missing` (`grib1/section.1.def`, lines 80, 81 and 90).
That is a rule about octets, not about Code Table 3. It reads every 0xFFFF
level as MISSING, which is right, and every layer bound of 0xFF as MISSING,
which is wrong wherever 255 is a value the bound can take. The case that
matters most is NCEP's most unstable parcel layer, type 116 from 255 to 0 hPa
above the ground. It is the CAPE and CIN of every NAM and GFS-era GRIB1 file
(wgrib's `kpds7` 65280), and eccodes reads it as `MISSING-0`.

## Decision

A GRIB1 level is coded missing (`fieldglass_grib1::level_coded_missing`):

- for a type that takes one value, or a code the table does not name, when it
  is 0xFFFF;
- for a layer, when both bounds are 0xFF, or when one bound is 0xFF and Code
  Table 3 gives 255 no value that bound can take;
- never, for a type whose octets mean nothing (a surface, a cloud level, type
  255).

Which layer bounds can be 255:

| Type | Bound | 255 reads | A value? |
|---|---|---|---|
| 101 isobaric layer | both, kPa | 2550 hPa | no: missing |
| 104 altitude layer | both, hm | 25.5 km | yes |
| 106 height layer | both, hm | 25.5 km | yes |
| 108 sigma layer | both, 1/100 | 2.55 | no (sigma runs 0 to 1): missing |
| 110 hybrid layer | both, index | level 255 | yes |
| 112 depth layer | both, cm | 255 cm | yes |
| 114 isentropic layer | both, 475 K minus it | 220 K | yes |
| 116 pressure difference layer | both, hPa | 255 hPa above the ground | yes |
| 120 eta layer | both, 1/100 | 2.55 | no (eta runs 0 to 1): missing |
| 121 isobaric layer, high precision | both, 1100 hPa minus it | 845 hPa | yes |
| 128 sigma layer, high precision | both, 1.1 minus it in 1/1000 | 0.845 | yes |
| 141 isobaric layer, mixed precision | top, kPa | 2550 hPa | no: missing |
| 141 | bottom, 1100 hPa minus it | 845 hPa | yes |
| NCEP 236 ocean depth layer | both, dam | 2550 m | yes |

On type 141, NCEP's ON388 Table 3 states the top bound in hPa, not kPa, and
under that reading NCEP's 255 would be a real 255 hPa and would leave the
out-of-range list. The crate shows 141's top in kPa at every center (decided
before #2364) and no real NCEP 141 file has been checked, so revisit if one
turns up.

A level coded missing reads as its level type, as a GRIB2 surface with no
value reads as its name. It has no number in a message group, and it is a
group of its own.

The message filter's `level` stays eccodes' `level`, so a filter matches what
eccodes matches. For NCEP's 116 at 255 to 0 that is no level.

## Consequences

- Known divergence from eccodes: a layer bound of 255 that can be a value is
  read as that value. A committed case is `a_grib1_layer_bound_of_255_that_can_be_255_is_a_value`
  in `crates/fieldglass/tests/message_groups.rs`. The `grib_set` commands that
  show eccodes' reading are recorded in
  `crates/fieldglass-grib1/tests/fixtures/NOTICE.md`.
- A layer whose bounds are not both missing but one of which is out of range
  (101 at 255 to 100 kPa, say) is read as missing whole. The other bound is not
  shown, because a layer missing one end is not a layer. The message panel
  and message groups still read it so, but `vector_mismatch` compares its
  level type and the bound that is stated, and its label names the missing
  end, such as `500 hPa top, bottom missing` (#2514). `verify_message`
  likewise compares the stated bound and leaves the missing one unknown, and
  reads a level coded missing whole as having no value (#2543). A GRIB2 layer
  whose first value is coded missing beside a stated second is compared the
  same way (#2534).
- Such a GRIB1 layer is never a single level, in `vector_mismatch` or in
  `verify_message`: 101 at 50 kPa to 0xFF does not match an isobaric level
  at 500 hPa. A GRIB2 layer whose bottom value is missing does match one
  (#2500, #2539). The editions differ on purpose. A GRIB2 second surface of
  the first's type with its value missing may mean the producer wrote no
  bottom. GRIB1 types 101, 108 and 120 declare a layer by the type itself.
- A single value of 0xFFFF is always missing. Code Table 3 gives no
  single-value type for which 65535 is a value it takes in practice.
