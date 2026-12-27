// The level of a GRIB message as the Vectors row's default pair ranks it
// (#2251). Apart from the provider so a unit test can read it without VS Code.

import type { MessageListing } from "./api.generated";

/** A level as `defaultVectorPair` ranks it (#2251), read from a GRIB
 *  message's `levelCoordinate`, which Rust places from Code Table 3 at the
 *  message's center or from Code Table 4.5 (#2565). `kind` is `ground` for
 *  the ground or water surface and for mean sea level, `height` for a height
 *  above ground in meters, and `other` for every other level. `type` names
 *  the level's type so two levels of one type compare by `value`:
 *  `pressure` (an isobaric level of either edition, in pascals), `height`
 *  (meters), or `level:`, the edition, the originating center and the level
 *  type's code, since a code means another level in the other edition, and
 *  a center's local codes another level at another center.
 *  `value` is `null` for the ground. A level Rust places nowhere, such as a
 *  layer or a value coded missing, is no `VectorLevel`. */
export interface VectorLevel {
  kind: "ground" | "height" | "other";
  type: string;
  value: number | null;
}

/** Message `m`'s level as {@link VectorLevel} reads it. */
export function messageLevel(m: Pick<MessageListing, "levelCoordinate" | "originatingCentreCode" | "fingerprint">): VectorLevel | null {
  const c = m.levelCoordinate;
  switch (c?.kind) {
    // Mean sea level ranks as the ground does.
    case "ground":
    case "mean_sea_level":
      return { kind: "ground", type: "ground", value: null };
    case "pressure":
      return { kind: "other", type: "pressure", value: c.pascals };
    case "height_above_ground":
      return { kind: "height", type: "height", value: c.meters };
    case "other":
      // A level type's code means another level in the other edition, and
      // a center's local codes another level at another center.
      return {
        kind: "other",
        type: `level:${m.fingerprint.edition}:${m.originatingCentreCode}:${c.levelType}`,
        value: c.value,
      };
    default:
      // None, or a kind this build does not know: ranked as no level.
      return null;
  }
}
