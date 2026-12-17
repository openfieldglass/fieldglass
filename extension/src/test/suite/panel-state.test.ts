// A render panel keeps every control across a rebuild (#1027).
//
// VS Code tears a hidden panel's page down (`retainContextWhenHidden: false`)
// and an imported color table writes every open panel again, so the page is
// rebuilt from its saved state far more often than it is opened. Arrows, the
// zonal average, the animation and the line plot's axis were left out of that
// state and came back at their defaults.
//
// The test does not list the controls. It moves every enabled control on a real
// page off its value, rebuilds the page, and requires every control to read the
// same as before. A control added later and not saved fails it with no edit
// here. What it cannot move is named per panel below, with the reason, so a
// control that silently stops being exercised fails too.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import { loadNative } from "../../native";
import {
  extensionPath,
  fourDimensionStore,
  isType,
  type Msg,
  openEditor,
  openReal,
  openStore,
  provider,
  type RealPanel,
  waitUntil,
} from "./real-panel";

const drawnOrRefused = (m: Msg) => m && (m.type === "gridReady" || m.type === "gridError");

/** Not moved, though still compared after the rebuild. Each reshapes the panel
 *  rather than setting a value, and is saved through `sliceState` and held by
 *  its own tests (#822, #839). */
const STRUCTURAL = ["slice-variable", "slice-y", "slice-x"];

function fixture(name: string): string {
  return path.join(extensionPath(), "src", "test", "fixtures", name);
}

/** Wait until the page and the provider have stopped talking: every render,
 *  overlay and line the moved controls asked for has been answered. */
async function settle(panel: RealPanel): Promise<void> {
  let count = -1;
  let since = Date.now();
  await waitUntil(
    () => {
      const now = panel.sent.length + panel.received.length;
      if (now !== count) {
        count = now;
        since = Date.now();
        return undefined;
      }
      return Date.now() - since > 1500 ? true : undefined;
    },
    "the panel to settle",
    45_000,
  );
}

async function rebuilt(panel: RealPanel): Promise<void> {
  const from = panel.received.length;
  panel.rebuild();
  await waitUntil(() => panel.received.slice(from).find(isType("ready")), "the rebuilt page");
  await settle(panel);
}

/** Move every control, rebuild, and require every control back as it was.
 *  `stuck` is what the page cannot move, which must be exactly the set the
 *  caller names. Returns the ids moved. `replaced` names controls the page
 *  puts back itself because moving another replaces them: Zonal average, once
 *  Line plot is ticked after it (#1389). */
async function roundTrip(
  panel: RealPanel,
  values: Record<string, string | number>,
  stuck: string[],
  replaced: string[] = [],
): Promise<string[]> {
  await panel.waitSent(drawnOrRefused, 0, "the first render");
  await settle(panel);
  const original = await panel.controls();
  const done = await panel.perturb(STRUCTURAL, values);
  assert.deepStrictEqual(done.unknown, [], "the driver knows how to move every kind of control");
  assert.deepStrictEqual(done.stuck.sort(), stuck.slice().sort(), "only the named controls cannot move");
  await settle(panel);
  const before = await panel.controls();
  // A control the page put back while it settled was never really moved, and
  // would pass the comparison below having tested nothing.
  const reverted = done.moved.filter((id) => before[id] === original[id] && !replaced.includes(id));
  assert.deepStrictEqual(reverted, [], "every moved control stays moved");

  const saved = await panel.saved();
  await rebuilt(panel);
  const after = await panel.controls();
  const lost = Object.keys(before)
    .filter((id) => after[id] !== before[id])
    .map((id) => `${id}: ${JSON.stringify(before[id])} came back as ${JSON.stringify(after[id])}`);
  assert.deepStrictEqual(lost, [], "every control survives the rebuild");
  // The record the restored page saves is the one it was restored from
  // (#1065): snapshot, restore, snapshot. A change to the colormap it
  // already shows makes the page save again.
  await panel.drive([{ id: "picker-colormap", value: String(after["picker-colormap"]) }]);
  await settle(panel);
  const resaved = await panel.saved();
  const comparable = (s: unknown) => {
    const r = JSON.parse(JSON.stringify(s));
    // A picture kept while a render is on its way (#1427) is the page's
    // moment, not its view, and the drawer's last-used section is the
    // colormap's after the change that made the page save.
    if (r && r.page) {
      delete r.page.kept;
      if (r.page.drawer) delete r.page.drawer.last;
    }
    return r;
  };
  assert.deepStrictEqual(comparable(resaved), comparable(saved), "the restored page saves the record it was restored from");
  return done.moved;
}

suite("A render panel keeps its controls across a rebuild (#1027)", function () {
  this.timeout(120_000);

  test("a GRIB panel keeps every control, arrows and zonal average included", async () => {
    const p = await provider();
    // Two messages on a placed lat/lon grid, so the Vectors and Compare rows
    // are written and arrows are offered.
    const bytes = fs.readFileSync(fixture("regular_latlon_surface.grib2"));
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1027-"));
    const file = path.join(dir, "pair.grib2");
    fs.writeFileSync(file, Buffer.concat([bytes, bytes]));
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
    try {
      const moved = await roundTrip(
        panel,
        {
          "range-min": 280,
          "range-max": 300,
          "bounds-lat-min": 5,
          "bounds-lat-max": 25,
          "bounds-lon-min": 10,
          "bounds-lon-max": 50,
        },
        // A GRIB panel has no slice, so no line plot to pick an axis for, and
        // its message picker is filled only when its message is gone (#959).
        ["line-axis", "message-pick"],
        // A GRIB pair states its frame, so a frame picked for it goes again
        // once its arrows say so (#2199).
        ["vector-frame"],
      );
      for (const id of ["overlay-vectors", "vector-field-u", "vector-field-v", "vector-spacing", "color-vectors", "width-vectors", "zonal-toggle"]) {
        assert.ok(moved.includes(id), `the test moved ${id}`);
      }
    } finally {
      panel.dispose();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a NetCDF slice panel keeps every control, and Line plot, ticked last, keeps Zonal average off", async () => {
    const p = await provider();
    const file = fixture("netcdf4_dimscale.nc");
    // `temperature` is time × lat × lon: three axes to plot a line along.
    const native = loadNative();
    assert.ok(native, "native binding required");
    const temperature = native.open(fs.readFileSync(file))
      .variables()
      .find((v) => v.name === "temperature");
    assert.ok(temperature, "the fixture has temperature");
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: temperature.index }));
    try {
      const moved = await roundTrip(
        panel,
        {
          "range-min": 1,
          "range-max": 2,
          "bounds-lat-min": -5,
          "bounds-lat-max": 5,
          "bounds-lon-min": 10,
          "bounds-lon-max": 200,
        },
        // `time` is the only axis besides the map's, so there is one to animate.
        ["animate-dim"],
        // Line plot is moved after Zonal average and takes its tick (#1389).
        ["zonal-toggle"],
      );
      for (const id of ["anim-speed", "anim-loop", "line-axis", "line-toggle", "zonal-toggle"]) {
        assert.ok(moved.includes(id), `the test moved ${id}`);
      }

      // Both boxes were moved; the Line plot box, moved last, took the plot
      // from the zonal average and unticked it (#1389). The two are never
      // both ticked, and a click plots the cell's line.
      assert.strictEqual((await panel.controls())["zonal-toggle"], false, "the zonal average is off");
      assert.strictEqual((await panel.controls())["line-toggle"], true, "the line plot is on (#1037)");
      await panel.probe();
      await settle(panel);
      assert.strictEqual((await panel.controls())["zonal-toggle"], false, "a click leaves the zonal average off");
      await rebuilt(panel);
      assert.strictEqual((await panel.controls())["zonal-toggle"], false, "and the panel shown again keeps it off");
    } finally {
      panel.dispose();
      editor.close();
    }
  });

  test("a Zarr panel keeps the axis it animates along", async () => {
    const p = await provider();
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1027-"));
    const store = path.join(dir, "four.zarr");
    fourDimensionStore(store);
    const panel = await openStore(p, vscode.Uri.file(store));
    try {
      const moved = await roundTrip(
        panel,
        {
          "range-min": 250,
          "range-max": 290,
          "bounds-lat-min": -5,
          "bounds-lat-max": 5,
          "bounds-lon-min": 10,
          "bounds-lon-max": 200,
        },
        [],
        // Line plot is moved after Zonal average and takes its tick (#1389).
        ["zonal-toggle"],
      );
      for (const id of ["animate-dim", "anim-speed", "anim-loop", "line-axis", "line-toggle"]) {
        assert.ok(moved.includes(id), `the test moved ${id}`);
      }
    } finally {
      panel.dispose();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("an axis nobody picked is not kept by its position for the next variable", async () => {
    const p = await provider();
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1027-"));
    const store = path.join(dir, "four.zarr");
    fourDimensionStore(store);
    const native = loadNative();
    assert.ok(native, "native binding required");
    const variables = native.openStore(store).variables();
    const t = variables.find((v) => v.name === "t");
    const u = variables.find((v) => v.name === "u");
    assert.ok(t && u, "the store has t and u");
    assert.deepStrictEqual([t.detectedTimeDim, u.detectedTimeDim], [0, 1], "time sits first in t and second in u");
    const panel = await openStore(p, vscode.Uri.file(store));
    try {
      await panel.waitSent(drawnOrRefused, 0, "the first render");
      await settle(panel);
      const first = (await panel.controls())["slice-variable"];
      const other = first === String(t.index) ? u : t;
      // Another control changed, which saves the panel with Animate on its
      // default; shown again; then moved to the variable whose time sits
      // elsewhere.
      await panel.drive([{ id: "anim-speed", value: 5 }]);
      await rebuilt(panel);
      await panel.drive([{ id: "slice-variable", value: other.index }]);
      await settle(panel);
      assert.strictEqual(
        (await panel.controls())["animate-dim"],
        String(other.detectedTimeDim),
        `${other.name} animates along time`,
      );
    } finally {
      panel.dispose();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
