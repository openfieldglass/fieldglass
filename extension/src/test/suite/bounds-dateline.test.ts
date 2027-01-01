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
