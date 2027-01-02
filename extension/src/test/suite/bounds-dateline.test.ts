// A Bounds box across the date line, typed the natural way (#2695).
//
// `179` to `-179.5` names the box east from 179°E, the same box as `179` to
// `180.5`. The page dropped it, as Rust did, and drew the grid's own window
// with no word. It now draws the box, and edges that enclose no area are
// refused with a message instead of being dropped. Run in a real webview
// through the driver in `real-panel.ts`, as `bounds-refill.test.ts` is.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import { loadNative } from "../../native";
import type { ViewSpec } from "../../api.generated";
import { answerToRender, classicNetcdf, marked, isType, type Msg, openEditor, openReal, provider, type RealPanel } from "./real-panel";

const MANUAL = { selector: 'input[name="bounds-mode"][value="manual"]', checked: true };
const EQUIRECT = { id: "picker-projection", value: "equirectangular" };

/** A classic NetCDF file of one global field on a 10° grid, 40°S to 40°N. */
function globalFile(): Buffer {
  const lat = Array.from({ length: 9 }, (_, k) => -40 + 10 * k);
  const lon = Array.from({ length: 36 }, (_, k) => 10 * k);
  return classicNetcdf(
    [["lat", lat.length], ["lon", lon.length]],
    [
      { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: lat },
      { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: lon },
      { name: "t", dims: ["lat", "lon"], attrs: {}, values: Array.from({ length: lat.length * lon.length }, (_, k) => 250 + (k % 97)) },
    ],
  );
}

/** Drive `steps` and return the answer to the render that asked for the
 *  box `sent`, or to the last one asked when `sent` is not given. A field
 *  set to the value it holds asks for no render, so the renders are not
 *  counted. */
async function draw(panel: RealPanel, steps: Parameters<RealPanel["drive"]>[0], what: string, sent?: number[]): Promise<Msg> {
  const from = marked(panel);
  await panel.drive(steps);
  const asking = (m: Msg) => [m.boundsLatMin, m.boundsLatMax, m.boundsLonMin, m.boundsLonMax];
  return answerToRender(panel, from, what, 1, sent ? (last) => JSON.stringify(asking(last)) === JSON.stringify(sent) : undefined);
}

const box = (m: Msg) => [m.usedLatMin, m.usedLatMax, m.usedLonMin, m.usedLonMax];
const asked = (m: Msg) => [m.options.boundsLatMin, m.options.boundsLatMax, m.options.boundsLonMin, m.options.boundsLonMax];
const edges = (latMin: number, latMax: number, lonMin: number, lonMax: number) => [
  { id: "bounds-lat-min", value: latMin },
  { id: "bounds-lat-max", value: latMax },
  { id: "bounds-lon-min", value: lonMin },
  { id: "bounds-lon-max", value: lonMax },
];

suite("A Bounds box across the date line (#2695)", function () {
  this.timeout(120_000);

  async function globalPanel() {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2695-"));
    const file = path.join(dir, "global.nc");
    fs.writeFileSync(file, globalFile());
    const p = await provider();
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: 2 }));
    await panel.waitSent(isType("gridReady"), 0, "the field");
    const own = await draw(panel, [EQUIRECT], "Equirectangular");
    assert.strictEqual(own.type, "gridReady", `${own.error ?? ""}`);
    return { panel, own, close: () => { panel.dispose(); editor.close(); fs.rmSync(dir, { recursive: true, force: true }); } };
  }

  test("179 to -179.5 draws the same picture as 179 to 180.5", async () => {
    const { panel, own, close } = await globalPanel();
    try {
      const wrapped = await draw(panel, [MANUAL, ...edges(-30, 30, 179, -179.5)], "the box typed across the date line", [-30, 30, 179, 180.5]);
      assert.strictEqual(wrapped.type, "gridReady", `${wrapped.error ?? ""}`);
      assert.deepStrictEqual(asked(wrapped), [-30, 30, 179, 180.5], "sent as the window it names");
      assert.deepStrictEqual(box(wrapped), [-30, 30, 179, 180.5], "and drawn there");
      assert.notDeepStrictEqual(box(wrapped), box(own), "not the grid's own window");

      const twin = await draw(panel, [{ id: "bounds-lon-max", value: 180.5 }], "the box past 180", [-30, 30, 179, 180.5]);
      assert.strictEqual(twin.type, "gridReady", `${twin.error ?? ""}`);
      assert.deepStrictEqual(box(twin), box(wrapped));
      assert.deepStrictEqual([wrapped.width, wrapped.height], [twin.width, twin.height]);
      assert.ok(Buffer.from(wrapped.rgba).equals(Buffer.from(twin.rgba)), "the same pixels");
    } finally {
      close();
    }
  });

  test("an emptied field is a box not yet typed, not a 0 edge", async () => {
    const { panel, own, close } = await globalPanel();
    try {
      const typed = await draw(panel, [MANUAL, ...edges(-30, 30, 10, 60)], "a box", [-30, 30, 10, 60]);
      assert.strictEqual(typed.type, "gridReady", `${typed.error ?? ""}`);
      const emptied = await draw(panel, [{ id: "bounds-lat-min", value: "" }], "the south edge emptied");
      assert.strictEqual(emptied.type, "gridReady", `${emptied.error ?? ""}`);
      assert.deepStrictEqual(asked(emptied), [undefined, undefined, undefined, undefined], "no edge sent");
      assert.deepStrictEqual(box(emptied), box(own), "the grid's own window");
    } finally {
      close();
    }
  });

  const noArea: Array<[string, [number, number, number, number]]> = [
    ["zero wide", [0, 30, 10, 10]],
    ["zero high", [10, 10, 0, 60]],
  ];
  for (const [what, b] of noArea) {
    test(`a box ${what} is refused with a message, not drawn as the grid's window`, async () => {
      const { panel, close } = await globalPanel();
      try {
        const m = await draw(panel, [MANUAL, ...edges(...b)], what, [...b]);
        assert.strictEqual(m.type, "gridError", `drawn over ${JSON.stringify(box(m))}`);
        assert.match(String(m.error), /encloses no area/);
        const state = await panel.drive([]);
        assert.match(state.status, /encloses no area/, "the page says so");
      } finally {
        close();
      }
    });
  }
});

// A box with one to three edges is refused by Rust on the lat/lon targets
// (#2766). The page sends all four edges or none, so emptying Bounds fields
// never reaches Rust as a partial box: the grid's own window is drawn.
suite("A partial Bounds entry never reaches Rust as a partial box (#2766)", function () {
  this.timeout(240_000);

  const FIELDS = ["bounds-lat-min", "bounds-lat-max", "bounds-lon-min", "bounds-lon-max"];
  const BOX: [number, number, number, number] = [-30, 30, 10, 60];
  const KEYS = ["boundsLatMin", "boundsLatMax", "boundsLonMin", "boundsLonMax"];

  /** The edges a message the page sent to the host carries, at its top
   *  level or in its `options`: the ones that are set. */
  function edgesIn(m: Msg): string[] {
    const held = [m, m && typeof m.options === "object" ? m.options : undefined];
    return KEYS.filter((k) => held.some((h) => h && h[k] !== undefined && h[k] !== null));
  }

  test("each of the 14 partial entries draws the grid's own window, with no edge sent", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2766-"));
    const file = path.join(dir, "global.nc");
    fs.writeFileSync(file, globalFile());
    const p = await provider();
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: 2 }));
    try {
      await panel.waitSent(isType("gridReady"), 0, "the field");
      const start = marked(panel);
      const own = await draw(panel, [EQUIRECT], "Equirectangular");
      assert.strictEqual(own.type, "gridReady", `${own.error ?? ""}`);
      let typedOnce = false;
      for (let kept = 1; kept < 15; kept++) {
        const full = await draw(panel, typedOnce ? edges(...BOX) : [MANUAL, ...edges(...BOX)], "the whole box", [...BOX]);
        typedOnce = true;
        assert.strictEqual(full.type, "gridReady", `${full.error ?? ""}`);
        assert.deepStrictEqual(box(full), [...BOX]);
        const emptied = FIELDS.filter((_, k) => (kept & (1 << k)) === 0);
        const what = `only ${FIELDS.filter((f) => !emptied.includes(f)).join(", ")} filled`;
        const m = await draw(panel, emptied.map((id) => ({ id, value: "" })), what);
        assert.strictEqual(m.type, "gridReady", `${what}: ${m.error ?? ""}`);
        assert.deepStrictEqual(asked(m), [undefined, undefined, undefined, undefined], `${what}: no edge sent`);
        assert.deepStrictEqual(box(m), box(own), `${what}: the grid's own window`);
      }
      const partial = panel.received.slice(start.received).filter((m: Msg) => {
        const n = edgesIn(m).length;
        return n > 0 && n < 4;
      });
      assert.deepStrictEqual(partial.map((m: Msg) => [m.type, edgesIn(m)]), [], "no message carried a partial box");
    } finally {
      panel.dispose();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});

// A Bounds latitude past a pole (#2810). Rust drew it, and Copy View then
// failed, since a view refuses a latitude past a pole. Rust now refuses it
// naming the edge, and the page shows that as it shows a box with no area.
// Copy View never fails on a window that was drawn.
suite("A Bounds latitude past a pole is refused, and Copy View takes what was drawn (#2810)", function () {
  this.timeout(120_000);

  const AUTO = { selector: 'input[name="bounds-mode"][value="auto"]', checked: true };
  const NORTH_95 = /the window's north edge is 95, a latitude past a pole; it runs from -90 to 90/;

  /** Copy View as JSON, and the view it put on the clipboard. */
  async function copiedView(panel: RealPanel): Promise<ViewSpec> {
    await vscode.env.clipboard.writeText("");
    const from = panel.sent.length;
    await panel.drive([{ id: "copy-view", click: true }]);
    const done = await panel.waitSent(isType("viewDone"), from, "the view copied");
    assert.deepStrictEqual(done.outcome, { status: "copied" }, "Copy View succeeded");
    return loadNative()!.readView(await vscode.env.clipboard.readText());
  }

  test("an orthographic Center latitude of 95 shows the refusal; 90 draws the pole's view", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2810-"));
    const file = path.join(dir, "global.nc");
    fs.writeFileSync(file, globalFile());
    const p = await provider();
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: 2 }));
    try {
      await panel.waitSent(isType("gridReady"), 0, "the field");
      const globe = await draw(panel, [{ id: "picker-projection", value: "orthographic" }], "Orthographic");
      assert.strictEqual(globe.type, "gridReady", `${globe.error ?? ""}`);
      const past = await draw(panel, [{ id: "picker-center-lat", value: 95 }], "center latitude 95");
      assert.strictEqual(past.type, "gridError", "not drawn centered on the pole");
      const words = /the orthographic center latitude is 95, a latitude past a pole; it runs from -90 to 90/;
      assert.match(String(past.error), words);
      assert.match((await panel.drive([])).status, words, "the page says so");
      const pole = await draw(panel, [{ id: "picker-center-lat", value: 90 }], "center latitude 90");
      assert.strictEqual(pole.type, "gridReady", `${pole.error ?? ""}`);
      assert.strictEqual(pole.options.centerLat, 90);
    } finally {
      panel.dispose();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("typing 95 shows the refusal; Copy View copies the window drawn at 90, and Auto after 95", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2810-"));
    const file = path.join(dir, "global.nc");
    fs.writeFileSync(file, globalFile());
    const p = await provider();
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: 2 }));
    try {
      await panel.waitSent(isType("gridReady"), 0, "the field");
      const own = await draw(panel, [EQUIRECT], "Equirectangular");
      assert.strictEqual(own.type, "gridReady", `${own.error ?? ""}`);

      const refused = await draw(panel, [MANUAL, ...edges(-30, 95, 10, 60)], "north edge 95", [-30, 95, 10, 60]);
      assert.strictEqual(refused.type, "gridError", `drawn over ${JSON.stringify(box(refused))}`);
      assert.match(String(refused.error), NORTH_95);
      assert.match((await panel.drive([])).status, NORTH_95, "the page says so");
      // Nothing was drawn for 95, so Copy View says so and sends nothing.
      const from = panel.received.length;
      const pressed = await panel.drive([{ id: "copy-view", click: true }]);
      assert.match(pressed.exportStatus, /^View not copied: the last render failed/);
      assert.deepStrictEqual(panel.received.slice(from).filter(isType("copyView")), [], "no view sent");

      const atPole = await draw(panel, [{ id: "bounds-lat-max", value: 90 }], "north edge 90", [-30, 90, 10, 60]);
      assert.strictEqual(atPole.type, "gridReady", `${atPole.error ?? ""}`);
      assert.deepStrictEqual(box(atPole), [-30, 90, 10, 60]);
      const drawnView = await copiedView(panel);
      assert.deepStrictEqual(
        [drawnView.camera?.mode, drawnView.camera?.latMin, drawnView.camera?.latMax, drawnView.camera?.lonMin, drawnView.camera?.lonMax],
        ["manual", -30, 90, 10, 60],
        "the view of the window drawn",
      );

      // 95 again, then Auto: the grid's own window is drawn, and its view
      // copies. The 95 still in the field is left out of it.
      const again = await draw(panel, [{ id: "bounds-lat-max", value: 95 }], "north edge 95 again", [-30, 95, 10, 60]);
      assert.strictEqual(again.type, "gridError");
      const auto = await draw(panel, [AUTO], "Auto");
      assert.strictEqual(auto.type, "gridReady", `${auto.error ?? ""}`);
      assert.deepStrictEqual(box(auto), box(own), "the grid's own window");
      const autoView = await copiedView(panel);
      assert.strictEqual(autoView.camera?.mode, "auto");
      assert.strictEqual(autoView.camera?.latMax ?? null, null, "the latitude past a pole is left out");
    } finally {
      panel.dispose();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
