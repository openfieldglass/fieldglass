// A time axis missing some of its records labels the rest with their dates
// (#2535).
//
// `netcdf4_unlimited_longer_variable.nc` (#2433) has an unlimited `time` of 5
// records whose coordinate was written for 2, `hours since 2000-01-01
// 00:00:00`; netCDF4-python reads it as `[0, 6, --, --, --]`. Its coordinates
// are not all there, so the axis had none and the stepper named the steps by
// number alone. The engine now hands over the values it has, with the gaps
// marked (`AxisValues.coordinatesWithGaps`), and the stepper writes each
// written step's date and a dash at each gap.
//
// Driven through the real panel, whose own script runs in a real webview.

import * as assert from "assert";
import * as fs from "fs";
import * as path from "path";

import { loadNative } from "../../native";
import { COORDINATE_GAP } from "../../render-panel";
import { extensionPath, isType, type Msg, openEditor, openReal, provider } from "./real-panel";

const FIXTURE = path.join(
  extensionPath(),
  "..",
  "crates",
  "fieldglass-netcdf",
  "tests",
  "fixtures",
  "netcdf4_unlimited_longer_variable.nc",
);

suite("A time axis with gaps labels its written steps with their dates (#2535)", function () {
  this.timeout(120_000);

  test("the stepper reads 2000-01-01, 2000-01-01 06:00, then a dash at each missing record", async () => {
    assert.ok(fs.existsSync(FIXTURE), `fixture missing: ${FIXTURE}`);
    const native = loadNative();
    assert.ok(native, "native binding required");
    const handle = native.open(fs.readFileSync(FIXTURE));
    const b = handle.variables().find((v) => v.name === "b");
    assert.ok(b, "the file has b");
    // What the addon hands over: no coordinates, and the two written ones
    // beside three gaps.
    const axis = handle.axisValues(b.index, 0);
    assert.strictEqual(axis.coordinates, null);
    assert.deepStrictEqual(axis.coordinatesWithGaps, {
      values: [0, 6, 0, 0, 0],
      mask: [1, 1, 0, 0, 0],
      dates: ["2000-01-01T00:00:00", "2000-01-01T06:00:00", "", "", ""],
    });

    const p = await provider();
    const editor = await openEditor(p, FIXTURE);
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: b.index }));
    try {
      await panel.waitSent(isType("gridReady"), 0, "b drawn");
      await panel.waitSent((m: Msg) => m && m.type === "axisResult" && m.dim === 0, 0, "the time axis's values");
      const want = ["2000-01-01", "2000-01-01 06:00", COORDINATE_GAP, COORDINATE_GAP, COORDINATE_GAP];
      const seen: (string | null | undefined)[] = [];
      for (let index = 0; index < want.length; index++) {
        const from = panel.sent.length;
        if (index > 0) {
          await panel.drive([{ selector: '#slice-dims .slice-number[data-dim="0"]', value: index + 1 }]);
          await panel.waitSent(isType("gridReady"), from, `the render at record ${index}`);
        }
        const state = await panel.drive([]);
        seen.push(state.steppers?.main.find((s) => s.dim === 0)?.coordinate);
      }
      assert.deepStrictEqual(seen, want);
    } finally {
      panel.dispose();
      editor.close();
    }
  });
});
