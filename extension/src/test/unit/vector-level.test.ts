// The level the Vectors row ranks a message by (#2251, #2564): a level coded
// missing has no value, as the Rust side reads it.

import * as assert from "assert";
import * as fs from "fs";
import * as path from "path";

import type { MessageFingerprint, MessageListing, SurfaceCodes } from "../../api.generated";
import { messageLevel, type VectorLevel } from "../../vector-level";

function level(fingerprint: object): VectorLevel | null {
  return messageLevel({ fingerprint: fingerprint as MessageFingerprint } as Pick<MessageListing, "fingerprint">);
}

const grib1 = (levelType: number, levelOctets: [number, number]) =>
  level({ edition: "grib1", levelType, levelOctets });

const surface = (surfaceType: number, scaleFactor: number | null, scaledValue: number | null): SurfaceCodes =>
  ({ surfaceType, scaleFactor, scaledValue });

const grib2 = (firstSurface: SurfaceCodes, secondSurface: SurfaceCodes | null) =>
  level({ edition: "grib2", firstSurface, secondSurface });

suite("A level coded missing has no value (#2564)", () => {
  test("GRIB1: a one-value type with both octets all ones", () => {
    for (const t of [100, 103, 105, 107, 109, 111, 113, 115, 117, 119, 125, 160]) {
      assert.strictEqual(grib1(t, [0xff, 0xff])!.value, null, `type ${t}`);
    }
    assert.deepStrictEqual(grib1(105, [0xff, 0xff]), { kind: "height", type: "height", value: null });
    assert.deepStrictEqual(grib1(100, [0xff, 0xff]), { kind: "other", type: "pressure", value: null });
  });

  test("GRIB1: one octet of all ones is part of a value", () => {
    assert.strictEqual(grib1(105, [0xff, 0xfe])!.value, 65534);
    assert.strictEqual(grib1(105, [0xfe, 0xff])!.value, 65279);
    assert.strictEqual(grib1(105, [0, 0xff])!.value, 255);
    assert.strictEqual(grib1(100, [3, 82])!.value, 85000);
  });

  test("GRIB2: a second surface of the first's type with its value missing is a single level", () => {
    const at10m = { kind: "height", type: "height", value: 10 };
    for (const [scale, value] of [[null, null], [0, null], [null, 5]] as const) {
      assert.deepStrictEqual(grib2(surface(103, 0, 10), surface(103, scale, value)), at10m, `${scale}, ${value}`);
    }
    assert.deepStrictEqual(grib2(surface(100, 0, 85000), surface(100, null, null)), {
      kind: "other", type: "pressure", value: 85000,
    });
    assert.deepStrictEqual(grib2(surface(103, null, null), surface(103, null, null)), {
      kind: "height", type: "height", value: null,
    });
  });

  test("GRIB2: any other second surface still makes a layer", () => {
    const layer = (type: string) => ({ kind: "other", type, value: null });
    // Its value stated.
    assert.deepStrictEqual(grib2(surface(103, 0, 10), surface(103, 0, 100)), layer("grib2:103-103"));
    // Another type, value missing.
    assert.deepStrictEqual(grib2(surface(103, 0, 10), surface(100, null, null)), layer("grib2:103-100"));
    // A surface that names a place takes no value to be missing.
    assert.deepStrictEqual(grib2(surface(1, null, null), surface(1, null, null)), layer("grib2:1-1"));
    assert.deepStrictEqual(grib2(surface(10, null, null), surface(10, null, null)), layer("grib2:10-10"));
  });

  test("GRIB2: a second surface coded missing leaves a single level", () => {
    assert.strictEqual(grib2(surface(103, 0, 10), surface(255, null, null))!.value, 10);
    assert.strictEqual(grib2(surface(103, 0, 10), null)!.value, 10);
  });

  test("the surfaces that name a place are the reader's", () => {
    const source = fs.readFileSync(
      path.join(__dirname, "..", "..", "..", "..", "crates", "fieldglass-grib2", "src", "tables.rs"),
      "utf8",
    );
    const arms = /pub fn is_named_surface\(code: u8\) -> bool \{\s*matches!\(\s*code,([^)]*)\)/.exec(source);
    assert.ok(arms, "is_named_surface not found");
    const named = new Set<number>();
    for (const arm of arms[1]!.split("|")) {
      const [from, to] = arm.trim().split("..=").map(Number);
      for (let code = from!; code <= (to ?? from!); code++) named.add(code);
    }
    assert.ok(named.has(1) && named.has(101) && !named.has(103), "the list was read");
    for (let code = 0; code < 255; code++) {
      const read = grib2(surface(code, null, null), surface(code, null, null))!;
      assert.strictEqual(read.type === `grib2:${code}-${code}`, named.has(code), `type ${code}`);
    }
  });
});
