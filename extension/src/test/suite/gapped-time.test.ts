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
import { axisShown } from "../../provider";
import { COORDINATE_GAP, gappedAxis, railTicks, shownAxis } from "../../render-panel";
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
      const crumbs: string[] = [];
      for (let index = 0; index < want.length; index++) {
        const from = panel.sent.length;
        if (index > 0) {
          await panel.drive([{ selector: '#slice-dims .slice-number[data-dim="0"]', value: index + 1 }]);
          await panel.waitSent(isType("gridReady"), from, `the render at record ${index}`);
        }
        const state = await panel.drive([]);
        seen.push(state.steppers?.main.find((s) => s.dim === 0)?.coordinate);
        crumbs.push(state.breadcrumb.split(" › ").pop() ?? "");
      }
      assert.deepStrictEqual(seen, want);
      // The breadcrumb names a written record as the stepper does, and a
      // gap by its place, never by the dash (#2559).
      assert.deepStrictEqual(crumbs, [
        "time 2000-01-01",
        "time 2000-01-01 06:00",
        "time (3 of 5)",
        "time (4 of 5)",
        "time (5 of 5)",
      ]);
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
  test("a line plot along the time axis is labeled at its written times (#2559)", async () => {
    const native = loadNative();
    assert.ok(native, "native binding required");
    const b = native.open(fs.readFileSync(FIXTURE)).variables().find((v) => v.name === "b");
    assert.ok(b, "the file has b");
    const p = await provider();
    const editor = await openEditor(p, FIXTURE);
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: b.index }));
    try {
      await panel.waitSent(isType("gridReady"), 0, "b drawn");
      await panel.drive([{ id: "line-toggle", checked: true }]);
      let from = panel.sent.length;
      await panel.probe();
      await panel.waitSent(isType("lineResult"), from, "the line");
      from = panel.sent.length;
      await panel.drive([{ id: "line-axis", value: "0" }]);
      const line = await panel.waitSent(isType("lineResult"), from, "the line along time");
      assert.strictEqual(line.result.coordinates, null);
      assert.deepStrictEqual(line.result.coordinatesWithGaps?.mask, [1, 1, 0, 0, 0]);
      const state = await panel.drive([]);
      const plot = state.linePlot;
      assert.ok(plot?.shown, "the plot is on screen");
      // Every record of b is drawn, at its index, and the axis is labeled
      // at the two times it has. Before, it was labeled 0 to 4.
      assert.deepStrictEqual(plot.plot.points.map((pt) => pt.index), [0, 1, 2, 3, 4]);
      // The labels it offers are the two written times, at their indices;
      // the gaps have none. This does not depend on the layout.
      const gaps = line.result.coordinatesWithGaps;
      assert.ok(gaps, "the line has its gaps");
      assert.deepStrictEqual(railTicks(gappedAxis(gaps), 5, 5), [
        { index: 0, text: "2000-01-01" },
        { index: 1, text: "2000-01-01 06:00" },
      ]);
      // What is drawn of them depends on the font: the two points are one
      // fifth of the plot apart, and with DejaVu Sans (the CI runner's
      // default) the second label overlaps the first and is dropped
      // (layoutAxisLabels), as on any axis. The first is drawn whatever the
      // font, every one drawn is one of the two, and none is under a gap.
      const drawn = plot.plot.x;
      assert.strictEqual(drawn[0]?.text, "2000-01-01", JSON.stringify(drawn));
      assert.ok(drawn.every((l) => l.text === "2000-01-01" || l.text === "2000-01-01 06:00"), JSON.stringify(drawn));
      const nearest = (x: number) =>
        plot.plot.points.reduce((best, pt) => (Math.abs(pt.x - x) < Math.abs(best.x - x) ? pt : best)).index;
      assert.ok(
        drawn.every((l) => nearest((l.box.left + l.box.right) / 2) <= 1),
        `each label sits by a written point: ${JSON.stringify(drawn)} over ${JSON.stringify(plot.plot.points)}`,
      );
      assert.ok(plot.caption.startsWith("b across time (hours since 2000-01-01 00:00:00) · "), plot.caption);
    } finally {
      panel.dispose();
      editor.close();
    }
  });

  test("a rail along the time axis labels its written times and leaves the gaps unticked (#2559)", () => {
    // The fixture's variables have no latitude or longitude, so the panel
    // never draws one as a section; the rail is read off the addon's axis,
    // as the host hands it to the page.
    const native = loadNative();
    assert.ok(native, "native binding required");
    const handle = native.open(fs.readFileSync(FIXTURE));
    const b = handle.variables().find((v) => v.name === "b");
    assert.ok(b, "the file has b");
    const axis = shownAxis(axisShown(handle.axisValues(b.index, 0)));
    assert.deepStrictEqual(railTicks(axis, 5, 5), [
      { index: 0, text: "2000-01-01" },
      { index: 1, text: "2000-01-01 06:00" },
    ]);
    // Before, the axis had no coordinates and the rail read 0 to 4.
    assert.deepStrictEqual(railTicks(handle.axisValues(b.index, 0), 5, 5).map((t) => t.text), ["0", "1", "2", "3", "4"]);
  });

  test("a section's rail along an axis with gaps labels the values it has, and its caption the units (#2559)", async () => {
    // A classic file: an axis of [0, fill, 60] on latitude and longitude,
    // drawn as a latitude × that-axis section. A time reads as dates and
    // its caption has no units; a depth reads as numbers, with its units.
    const cases = [
      { name: "time", units: "days since 2000-01-01", texts: ["2000-01-01", "2000-03-01"], caption: "x: time · " },
      { name: "depth", units: "m", texts: ["0", "60"], caption: "x: depth (m) · " },
    ];
    for (const { name, units, texts, caption } of cases) {
      const bytes = classicNetcdf(
        [[name, 3], ["lat", 2], ["lon", 2]],
        [
          { name, dims: [name], attrs: { units, _FillValue: -999 }, values: [0, -999, 60] },
          { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: [0, 10] },
          { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: [0, 10] },
          { name: "v", dims: [name, "lat", "lon"], attrs: {}, values: Array.from({ length: 12 }, (_, k) => k) },
        ],
      );
      const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2559-"));
      const file = path.join(dir, "gapped.nc");
      fs.writeFileSync(file, bytes);
      const native = loadNative();
      assert.ok(native, "native binding required");
      const v = native.open(bytes).variables().find((x) => x.name === "v");
      assert.ok(v, "the file has v");
      const p = await provider();
      const editor = await openEditor(p, file);
      const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: v.index }));
      try {
        await panel.waitSent(isType("gridReady"), 0, "v drawn");
        const from = panel.sent.length;
        await panel.drive([{ id: "slice-y", value: 1 }, { id: "slice-x", value: 0 }]);
        await panel.waitSent((m: Msg) => isType("gridReady")(m) && m.width === 3, from, `the lat × ${name} section`);
        let rails = (await panel.drive([])).rails;
        for (let i = 0; i < 100 && !(rails?.shown && rails.x.length >= 2); i++) {
          await new Promise((resolve) => setTimeout(resolve, 100));
          rails = (await panel.drive([])).rails;
        }
        assert.ok(rails?.shown, `${name}: the rails are shown`);
        // Before, the rail read 0, 1 and 2, and the caption had no units.
        assert.deepStrictEqual(rails.x.map((l) => l.text), texts, name);
        assert.ok(rails.caption.startsWith(caption), `${name}: ${rails.caption}`);
      } finally {
        panel.dispose();
        editor.close();
        fs.rmSync(dir, { recursive: true, force: true });
      }
    }
  });
  test("a pressure section with a missing level is turned the way its levels run (#2559)", async () => {
    // `level` of [1000, fill, 10] hPa, stored with 1000 first: drawn as a
    // level × latitude section, the rows are turned over so 1000 hPa is at
    // the bottom, as on the same axis with every level.
    const bytes = classicNetcdf(
      [["level", 3], ["lat", 2], ["lon", 2]],
      [
        { name: "level", dims: ["level"], attrs: { units: "hPa", positive: "down", _FillValue: -999 }, values: [1000, -999, 10] },
        { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: [0, 10] },
        { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: [0, 10] },
        { name: "v", dims: ["level", "lat", "lon"], attrs: {}, values: Array.from({ length: 12 }, (_, k) => k) },
      ],
    );
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2559-"));
    const file = path.join(dir, "levels.nc");
    fs.writeFileSync(file, bytes);
    const native = loadNative();
    assert.ok(native, "native binding required");
    const handle = native.open(bytes);
    const v = handle.variables().find((x) => x.name === "v");
    assert.ok(v, "the file has v");
    assert.strictEqual(handle.axisValues(v.index, 0).coordinatesWithGaps?.vertical?.positive, "down");
    const p = await provider();
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: v.index }));
    try {
      await panel.waitSent(isType("gridReady"), 0, "v drawn");
      const from = panel.sent.length;
      await panel.drive([{ id: "slice-y", value: 0 }, { id: "slice-x", value: 1 }]);
      await panel.waitSent((m: Msg) => isType("gridReady")(m) && m.height === 3, from, "the level × lat section");
      // Once the Y axis answers, the section is drawn turned over.
      await panel.waitSent((m: Msg) => isType("gridReady")(m) && m.options.orientation === "flipped", from, "the turned-over render");
      let rails = (await panel.drive([])).rails;
      for (let i = 0; i < 100 && !(rails?.shown && rails.y.length >= 2); i++) {
        await new Promise((resolve) => setTimeout(resolve, 100));
        rails = (await panel.drive([])).rails;
      }
      assert.ok(rails?.shown, "the rails are shown");
      assert.deepStrictEqual(rails.y.map((l) => l.text), ["10", "1000"], "10 hPa at the top, and the gap unticked");
    } finally {
      panel.dispose();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
