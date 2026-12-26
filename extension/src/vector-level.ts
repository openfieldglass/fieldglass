// The level of a GRIB message as the Vectors row's default pair ranks it
// (#2251). Apart from the provider so a unit test can read it without VS Code.

import type { MessageListing } from "./api.generated";

/** A level as `defaultVectorPair` ranks it (#2251), read from a GRIB
 *  message's fingerprint. `kind` is `ground` for the ground or water surface
 *  and mean sea level, `height` for a height above ground in meters, and
 *  `other` for every other level and every layer. `type` names the level's
 *  type so two levels of one type compare by `value`: `pressure` (pascals in
 *  both editions), `height` (meters), or the edition and its code. `value` is
 *  `null` when the message codes it missing, states a layer, or is a GRIB1
 *  level type whose octets 11 and 12 are not one value. A GRIB2 second
 *  surface of the first's type with its value coded missing states no layer:
 *  the message ranks at its first surface, as Rust compares it (#2500). */
export interface VectorLevel {
  kind: "ground" | "height" | "other";
  type: string;
  value: number | null;
}

/** GRIB1 level types (Code Table 3) whose octets 11 and 12 are one value. */
const GRIB1_ONE_VALUE_LEVELS = new Set([100, 103, 105, 107, 109, 111, 113, 115, 117, 119, 125, 160]);

/** The GRIB2 surface types that name a place and take no value, as
 *  `fieldglass_grib2::is_named_surface` lists them (a unit test holds the two
 *  together). */
function isNamedSurface(t: number): boolean {
  return NAMED_SURFACES.some(([from, to]) => t >= from && t <= to);
}

const NAMED_SURFACES: ReadonlyArray<readonly [number, number]> = [
  [1, 10], [14, 17], [28, 29], [31, 37], [101, 101], [162, 167], [173, 177], [179, 189], [191, 191], [200, 201],
];

/** Message `m`'s level as {@link VectorLevel} reads it. */
export function messageLevel(m: Pick<MessageListing, "fingerprint">): VectorLevel | null {
  const fp = m.fingerprint;
  if (fp.edition === "grib2") {
    const first = fp.firstSurface;
    if (!first || first.surfaceType === 255) return null;
    const t = first.surfaceType;
    const second = fp.secondSurface;
    const bottomUnknown =
      second != null &&
      second.surfaceType === t &&
      !isNamedSurface(t) &&
      (second.scaleFactor == null || second.scaledValue == null);
    const layer = second != null && second.surfaceType !== 255 && !bottomUnknown;
    const value =
      first.scaledValue != null && first.scaleFactor != null ? first.scaledValue / 10 ** first.scaleFactor : null;
    if (layer) return { kind: "other", type: `grib2:${t}-${second.surfaceType}`, value: null };
    // Code Table 4.5: 1 the ground or water surface, 101 mean sea level,
    // 103 a height above ground in meters, 100 an isobaric surface in Pa.
    if (t === 1 || t === 101) return { kind: "ground", type: `grib2:${t}`, value: null };
    if (t === 103) return { kind: "height", type: "height", value };
    if (t === 100) return { kind: "other", type: "pressure", value };
    return { kind: "other", type: `grib2:${t}`, value };
  }
  const t = fp.levelType;
  if (t === 255) return null;
  // All ones codes one value as missing, as
  // `fieldglass_grib1::level_coded_missing` reads it (ADR 0024).
  const octets = fp.levelOctets[0] * 256 + fp.levelOctets[1];
  const value = GRIB1_ONE_VALUE_LEVELS.has(t) && octets !== 0xffff ? octets : null;
  // Code Table 3: 1 the ground or water surface, 102 mean sea level, 105 a
  // height above ground in meters, 100 an isobaric surface in hPa.
  if (t === 1 || t === 102) return { kind: "ground", type: `grib1:${t}`, value: null };
  if (t === 105) return { kind: "height", type: "height", value };
  if (t === 100) return { kind: "other", type: "pressure", value: value === null ? null : value * 100 };
  return { kind: "other", type: `grib1:${t}`, value };
}
