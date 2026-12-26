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
import * as os from "os";
import * as path from "path";

import { loadNative } from "../../native";
import { COORDINATE_GAP } from "../../render-panel";
import { classicNetcdf, extensionPath, isType, type Msg, openEditor, openReal, provider } from "./real-panel";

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
      units: "hours since 2000-01-01 00:00:00",
      calendar: null,
      vertical: null,
      notDated: null,
      calendarNotDated: null,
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

  test("a time with a gap that is not dated reads as numbers and says why", async () => {
    // A classic file: `time` of [0, fill, 60] days on `calendar = 360`, a
    // number, which names no calendar for certain (#1645).
    const bytes = classicNetcdf(
      [["time", 3], ["lat", 2], ["lon", 2]],
      [
        { name: "time", dims: ["time"], attrs: { units: "days since 2000-01-01", calendar: 360, _FillValue: -999 }, values: [0, -999, 60] },
        { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: [0, 10] },
        { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: [0, 10] },
        { name: "v", dims: ["time", "lat", "lon"], attrs: {}, values: Array.from({ length: 12 }, (_, k) => k) },
      ],
    );
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2535-"));
    const file = path.join(dir, "gapped.nc");
    fs.writeFileSync(file, bytes);
    const native = loadNative();
    assert.ok(native, "native binding required");
    const handle = native.open(bytes);
    const v = handle.variables().find((x) => x.name === "v");
    assert.ok(v, "the file has v");
    const axis = handle.axisValues(v.index, 0);
    assert.strictEqual(axis.coordinates, null);
    assert.strictEqual(axis.coordinatesWithGaps?.calendarNotDated, "not shown as a date: its calendar is not text");

    const p = await provider();
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: v.index }));
    try {
      await panel.waitSent(isType("gridReady"), 0, "v drawn");
      await panel.waitSent((m: Msg) => m && m.type === "axisResult" && m.dim === 0, 0, "the time axis's values");
      const texts: string[] = [];
      for (let index = 0; index < 3; index++) {
        const from = panel.sent.length;
        if (index > 0) {
          await panel.drive([{ selector: '#slice-dims .slice-number[data-dim="0"]', value: index + 1 }]);
          await panel.waitSent(isType("gridReady"), from, `the render at record ${index}`);
        }
        const state = await panel.drive([]);
        const time = state.steppers?.main.find((s) => s.dim === 0);
        assert.ok(time, "time has a stepper");
        assert.ok(time.text.includes("(not shown as a date: its calendar is not text)"), time.text);
        texts.push(time.coordinate ?? "");
      }
      assert.deepStrictEqual(texts, ["0 days since 2000-01-01", COORDINATE_GAP, "60 days since 2000-01-01"]);
    } finally {
      panel.dispose();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
