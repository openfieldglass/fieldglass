// A slice stepper's value on its name's line (#2702), in the editor and the
// render panel.
//
// Each stepper is two lines, its name and value on the first and the slider
// on the second (owner decision on #2293 question 2, #2309). A GRIB group's
// sliders are checked in grib-groups.test.ts; these are the NetCDF steppers
// the same rule covers, at the drawer's 18rem minimum beside the map and at
// 1600 px. A stepper's value is its number box and its coordinate.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import { loadNative } from "../../native";
import {
  classicNetcdf,
  extensionPath,
  isType,
  openEditor,
  openReal,
  type PageState,
  provider,
  type RealPanel,
} from "./real-panel";

const ERSST = path.join(extensionPath(), "..", "crates", "fieldglass-netcdf", "tests", "fixtures", "ersst_v5_187001_cdf1.nc");
const pageWidth = (px: number) => ({ id: "body", width: `calc(${px}px - 3rem)` });

/** An hourly CF time over two days and a pressure level, on a 3 × 4 grid:
 *  coordinates that read `2024-01-02 06:00` and `500 millibar`. */
function hourly(dir: string): string {
  const times = Array.from({ length: 48 }, (_, i) => i);
  const levels = [1000, 850, 500];
  const file = path.join(dir, "hourly.nc");
  fs.writeFileSync(
    file,
    classicNetcdf(
      [["time", times.length], ["level", levels.length], ["lat", 3], ["lon", 4]],
      [
        { name: "time", dims: ["time"], attrs: { units: "hours since 2024-01-01 00:00:00", calendar: "standard" }, values: times },
        { name: "level", dims: ["level"], attrs: { units: "millibar" }, values: levels },
        { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: [10, 20, 30] },
        { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: [0, 10, 20, 30] },
        {
          name: "air",
          dims: ["time", "level", "lat", "lon"],
          attrs: { units: "K" },
          values: Array.from({ length: times.length * levels.length * 12 }, (_, i) => 250 + (i % 37)),
        },
      ],
    ),
  );
  return file;
}

/** Fail unless each of Field A's steppers has its number box and its
 *  coordinate on its name's line, the coordinate on one line. */
function assertValuesOnNameLine(state: PageState, what: string): void {
  const steppers = state.steppers?.main ?? [];
  assert.ok(steppers.length > 0, `${what}: there are steppers`);
  for (const s of steppers) {
    const who = `${what}: stepper ${s.dim} (${s.text})`;
    assert.ok(s.numberBox.top < s.nameBox.bottom, `${who}: its number box is under its name`);
    if (!s.coordinate) continue;
    assert.ok(Math.abs(s.coordinateBox.top - s.nameBox.top) <= 2, `${who}: its coordinate is not on its name's line`);
    assert.strictEqual(s.coordinateLines.length, 1, `${who}: its coordinate is drawn on ${JSON.stringify(s.coordinateLines)}`);
    assert.ok(s.sliderBox.top >= s.nameBox.bottom - 1, `${who}: the slider is under its name`);
  }
}

/** Check the steppers at each width of `narrowest`, where the drawer is
 *  beside the map at its 18rem minimum, and at 1600 px. */
async function checkWidths(panel: RealPanel, narrowest: number[], what: string): Promise<void> {
  for (const px of [...narrowest, 1600]) {
    const state = await panel.drive([pageWidth(px)]);
    const drawer = state.layout.drawer!.box;
    const map = state.layout.renderArea!;
    assert.ok(map.right <= drawer.left && map.top < drawer.bottom && drawer.top < map.bottom, `${what}, ${px} px: the drawer is beside the map`);
    if (px < 1600) assert.strictEqual(Math.round(drawer.right - drawer.left), 18 * 16, `${what}, ${px} px: the drawer is at its narrowest`);
    assertValuesOnNameLine(state, `${what}, ${px} px`);
  }
}

suite("A slice stepper's value stays on its name's line (#2702)", function () {
  this.timeout(120_000);
  let dir: string;
  suiteSetup(() => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2702-"));
  });
  suiteTeardown(() => fs.rmSync(dir, { recursive: true, force: true }));

  const files = () => [
    ["ERSST sst", ERSST, "sst"],
    ["an hourly time and a level", hourly(dir), "air"],
  ] as const;

  test("in the editor", async () => {
    const p = await provider();
    for (const [what, file] of files()) {
      const panel = await openReal(
        p,
        () => vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(file), "fieldglass.viewer"),
        "editor",
      );
      try {
        await panel.waitSent(isType("gridReady"), 0, `${what} drawn`);
        // 700 px puts the list over the map and 1000 px beside it.
        await checkWidths(panel, [700, 1000], `editor, ${what}`);
      } finally {
        await vscode.commands.executeCommand("workbench.action.closeAllEditors");
      }
    }
  });

  test("in the render panel", async () => {
    const p = await provider();
    for (const [what, file, name] of files()) {
      const variable = loadNative()!.open(fs.readFileSync(file)).variables().find((v) => v.name === name);
      assert.ok(variable, `${what}: ${name} is listed`);
      const editor = await openEditor(p, file);
      const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: variable.index }));
      try {
        await panel.waitSent(isType("gridReady"), 0, `${what} drawn`);
        await checkWidths(panel, [700, 800], `render panel, ${what}`);
      } finally {
        panel.dispose();
        editor.close();
      }
    }
  });
});
