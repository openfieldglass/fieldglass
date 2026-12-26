// The level the Vectors row ranks a message by (#2251, #2564, #2565): the
// message's `levelCoordinate`, which Rust places from its level tables, so
// the extension keeps no copy of them.

import * as assert from "assert";

import type { LevelCoordinate, MessageListing } from "../../api.generated";
import { messageLevel } from "../../vector-level";

const level = (
  levelCoordinate: LevelCoordinate | null | undefined,
  originatingCentreCode: number | null = 98,
  edition: "grib1" | "grib2" = "grib1",
) =>
  messageLevel({ levelCoordinate, originatingCentreCode, fingerprint: { edition } } as unknown as Pick<
    MessageListing,
    "levelCoordinate" | "originatingCentreCode" | "fingerprint"
  >);

suite("The level the Vectors row ranks a message by (#2565)", () => {
  test("each kind Rust places a level as", () => {
    assert.deepStrictEqual(level({ kind: "ground" }), { kind: "ground", type: "ground", value: null });
    // Mean sea level ranks as the ground does.
    assert.deepStrictEqual(level({ kind: "mean_sea_level" }), { kind: "ground", type: "ground", value: null });
    assert.deepStrictEqual(level({ kind: "pressure", pascals: 85000 }), { kind: "other", type: "pressure", value: 85000 });
    assert.deepStrictEqual(level({ kind: "height_above_ground", meters: 10 }), { kind: "height", type: "height", value: 10 });
    assert.deepStrictEqual(level({ kind: "other", levelType: 113, value: 320 }), { kind: "other", type: "level:grib1:98:113", value: 320 });
  });

  test("another level of one code at two centers or in two editions is two types", () => {
    // Code 213 is a land-surface layer number at JMA (34); no table names it
    // at ECMWF (98).
    const other: LevelCoordinate = { kind: "other", levelType: 213, value: 3 };
    assert.notStrictEqual(level(other, 34)!.type, level(other, 98)!.type);
    // Nor is one code in the two editions one type.
    assert.notStrictEqual(level(other, 98, "grib1")!.type, level(other, 98, "grib2")!.type);
    // A pressure is one coordinate wherever it comes from.
    assert.strictEqual(level({ kind: "pressure", pascals: 1 }, 7)!.type, level({ kind: "pressure", pascals: 1 }, 98)!.type);
  });

  test("a level Rust places nowhere, from this version or an older one, is no level", () => {
    assert.strictEqual(level(null), null);
    assert.strictEqual(level(undefined), null);
  });

  test("a kind a later version adds is no level", () => {
    assert.strictEqual(level({ kind: "depth_below_sea", meters: 5 } as unknown as LevelCoordinate), null);
  });
});
