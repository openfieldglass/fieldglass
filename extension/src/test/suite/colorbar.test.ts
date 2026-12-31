// The color bar is an axis (#1064): round-number ticks that keep apart on a
// short bar, the field's units, triangles past an end only when cells were
// painted past it, a no-data swatch only for a field with cells that have no
// value, a log10 and a diverging bar ticked as they are painted, words a
// screen reader reads, and the same bar on screen and in an exported PNG.
//
// Driven through the real panel: the bar on screen is the page's own canvas
// and the words it lays over it, the PNG is the one Export PNG sends.
//
// FIELDGLASS_1064_DUMP=<dir> writes what the owner judges: each panel's
// window, the bar on screen and the exported PNG, side by side.

import * as assert from "assert";
import { execFileSync } from "child_process";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import { loadNative } from "../../native";
import { COLORBAR_ABOVE_TEXT, COLORBAR_BELOW_TEXT, colorbarTicks, EXPORT_FOOTER_H, NO_DATA_LABEL, NO_DATA_OR_NON_POSITIVE_LABEL } from "../../render-panel";
import {
  answerToRender,
  classicNetcdf,
  type Box,
  type ColorbarState,
  decodePng,
  extensionPath,
  isType,
  marked,
  type Msg,
  openEditor,
  openReal,
  type PageState,
  provider,
  type RealPanel,
  waitUntil,
} from "./real-panel";

const testFixture = (name: string) => path.join(extensionPath(), "src", "test", "fixtures", name);
const crateFixture = (crate: string, name: string) => path.join(extensionPath(), "..", "crates", crate, "tests", "fixtures", name);

/** A temperature, 270.5 to 311.1 K, every cell present. */
const TEMPERATURE = testFixture("regular_latlon_surface.grib2");
/** A wind speed, 0.21 to 75.2, every cell above 0: a log10 field. */
const WIND = testFixture("cmc_wind_300_2010052400_p012.grib");
/** Sea surface temperature with its land masked. */
const ERSST = crateFixture("fieldglass-netcdf", "ersst_v5_187001_cdf1.nc");
/** The walkthrough's sample: four months of sea surface temperature. */
const SAMPLE = path.join(extensionPath(), "samples", "ersst_v5_2023_sst.nc");
/** Two 2 m temperatures (messages 1 and 2) whose difference is drawn diverging (#1972). */
const PALETTES = crateFixture("fieldglass", "palette_defaults.grib2");

const MANUAL = { selector: 'input[name="range-mode"][value="manual"]', checked: true };
const AUTO = { selector: 'input[name="range-mode"][value="auto"]', checked: true };

/** A body `width` that makes the page `px` wide: the body's padding is
 *  1.5rem a side. */
const pageWidth = (px: number) => ({ id: "body", width: `calc(${px}px - 3rem)` });

type Opened = { panel: RealPanel; first: Msg; close: () => void };

/** A panel on a copy of `file`, opened with `open` (or, for a NetCDF file,
 *  on `variable`). */
async function panelOn(file: string, open: Msg | { variable: string }): Promise<Opened> {
  const p = await provider();
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1064-"));
  const copy = path.join(dir, path.basename(file));
  fs.copyFileSync(file, copy);
  let ask: Msg = open;
  if ("variable" in open) {
    const native = loadNative();
    assert.ok(native, "native binding required");
    const v = native.open(fs.readFileSync(copy)).variables().find((x) => x.name === open.variable);
    assert.ok(v, `${open.variable} is renderable`);
    ask = { type: "renderVariable", variableIndex: v.index };
  }
  const editor = await openEditor(p, copy);
  const panel = await openReal(p, () => editor.send(ask));
  const first = await panel.waitSent(isType("gridReady"), 0, "the first render");
  return {
    panel,
    first,
    close: () => {
      panel.dispose();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    },
  };
}

/** Set `actions`, wait for the map they ask for, and read the page once the
 *  bar is drawn as tall as the image. */
async function rendered(panel: RealPanel, actions: Parameters<RealPanel["drive"]>[0], pred: (m: Msg) => boolean = () => true): Promise<{ state: PageState; ready: Msg }> {
  const from = marked(panel);
  await panel.drive(actions);
  // The answer to the last render the page asked for: an earlier one can
  // be superseded and never answered (#1060).
  const ready = await answerToRender(panel, from, `the map after ${JSON.stringify(actions)}`);
  assert.strictEqual(ready.type, "gridReady", ready.error);
  assert.ok(pred(ready), `the map after ${JSON.stringify(actions)}: ${JSON.stringify({ range: ready.range, options: ready.options })}`);
  return { state: await settled(panel), ready };
}

/** The page once the bar has been fitted to the image: the page fits it a
 *  frame after the layout, so the read repeats until it has settled. */
async function settled(panel: RealPanel): Promise<PageState> {
  let state = await panel.drive([]);
  for (let i = 0; i < 40; i++) {
    await panel.pageTimer(30);
    state = await panel.drive([]);
    const bar = state.colorbar;
    if (!bar || Math.abs(bar.box.bottom - bar.box.top - (state.image.bottom - state.image.top)) <= 1) {
      const again = await panel.drive([]);
      if (JSON.stringify(again.colorbar?.box) === JSON.stringify(bar?.box) && JSON.stringify(again.image) === JSON.stringify(state.image)) return again;
    }
  }
  return state;
}

/** The bar on screen, which must be shown. */
function barOf(state: PageState, what: string): ColorbarState {
  assert.ok(state.colorbar, `${what}: the color bar is shown`);
  return state.colorbar;
}

const overlaps = (a: Box, b: Box) => a.top < b.bottom && b.top < a.bottom && a.left < b.right && b.left < a.right;

/** The bar's tick labels a sighted user sees, top first. */
const seenLabels = (bar: ColorbarState) =>
  bar.words.filter((w) => w.seen && (w.id === "cb-max" || w.id === "cb-min" || /\bcb-tick\b/.test(w.id))).sort((a, b) => a.box.top - b.box.top);

/** Export a PNG of the panel, decoded, and the page after it. */
async function exportPng(panel: RealPanel, dump?: string): Promise<{ png: ReturnType<typeof decodePng>; state: PageState; bytes: Buffer }> {
  const saved = vscode.window.showSaveDialog;
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  (vscode.window as any).showSaveDialog = () => Promise.resolve(undefined);
  try {
    const from = panel.received.length;
    await panel.drive([{ id: "export-png", click: true }]);
    const msg = await waitUntil(() => panel.received.slice(from).find(isType("exportPng")), "the exported PNG");
    const bytes = Buffer.from(String(msg.dataUrl).replace(/^data:image\/png;base64,/, ""), "base64");
    if (dump) fs.writeFileSync(dump, bytes);
    return { png: decodePng(bytes), state: await panel.drive([]), bytes };
  } finally {
    vscode.window.showSaveDialog = saved;
  }
}

/** Where the owner's evidence goes, when asked for. */
const DUMP = process.env.FIELDGLASS_1064_DUMP;

/** Write the window, the bar on screen and the exported PNG under `name`. */
function dumpView(name: string, state: PageState, png?: Buffer): void {
  if (!DUMP) return;
  fs.mkdirSync(DUMP, { recursive: true });
  try {
    execFileSync("import", ["-window", "root", path.join(DUMP, `${name}-window.png`)]);
  } catch {
    // A capture is evidence for a person, not part of the test.
  }
  const bar = state.colorbar;
  if (bar && bar.pixels) fs.writeFileSync(path.join(DUMP, `${name}-bar-screen.png`), Buffer.from(bar.pixels.replace(/^data:image\/png;base64,/, ""), "base64"));
  if (png) fs.writeFileSync(path.join(DUMP, `${name}-export.png`), png);
  fs.writeFileSync(path.join(DUMP, `${name}-state.json`), JSON.stringify({ image: state.image, header: state.layout.header, colorbar: bar && { ...bar, pixels: undefined } }, null, 2));
}

/** With FIELDGLASS_1064_DUMP set, export a PNG of the view and write it
 *  beside the bar on screen, with where the PNG's bar is, for a side-by-side
 *  image the owner judges. Nothing without it. */
async function dumpSideBySide(panel: RealPanel, name: string, state: PageState): Promise<void> {
  if (!DUMP) return;
  const exported = await exportPng(panel);
  dumpView(name, state, exported.bytes);
  fs.writeFileSync(path.join(DUMP, `${name}-export-bar.json`), JSON.stringify(exported.state.exportedColorbar));
}

/** One pixel of a decoded PNG, RGB. */
const pixel = (png: { width: number; rgba: Uint8Array }, x: number, y: number) => {
  const i = (Math.round(y) * png.width + Math.round(x)) * 4;
  return [png.rgba[i], png.rgba[i + 1], png.rgba[i + 2]];
};

/** The exported bar's ink agrees with its record (#2675): one band of dark
 *  label rows per tick, past the bar, its tick marks and their gap; and the
 *  caption up the column spanning more rows than "K" alone would (under 10)
 *  when it holds the colormap's name. */
function inkChecks(png: ReturnType<typeof decodePng>, out: NonNullable<PageState["exportedColorbar"]>, top: number, colH: number, what: string): void {
  const dark = (x: number, y: number, below: number) => {
    const [r, g, b] = pixel(png, x, y);
    return r < below && g < below && b < below;
  };
  const labelX = out.box[0] + out.bar.w + 6;
  const rows: boolean[] = [];
  for (let y = top; y < top + colH; y++) {
    let ink = false;
    for (let x = labelX; x < Math.min(labelX + 24, png.width); x++) if (dark(x, y, 128)) ink = true;
    rows.push(ink);
  }
  const bands = rows.filter((d, i) => d && !rows[i - 1]).length;
  assert.strictEqual(bands, out.record.ticks.length, `${what}: a band of label ink per tick, got ${bands}`);
  assert.ok(out.caption, `${what}: a caption`);
  let inkTop = -1;
  let inkBottom = -1;
  for (let y = top; y < top + colH; y++) {
    let ink = false;
    for (let x = out.caption.x; x < Math.min(out.caption.x + 13, png.width); x++) if (dark(x, y, 200)) ink = true;
    if (ink) {
      if (inkTop < 0) inkTop = y;
      inkBottom = y;
    }
  }
  assert.ok(inkTop >= 0 && inkBottom - inkTop >= 50, `${what}: the caption's ink spans rows ${inkTop} to ${inkBottom}`);
}

suite("The color bar is an axis (#1064)", function () {
  this.timeout(180_000);

  test("at 420 and 1200 px the bar has round ticks that keep apart, the field's units, and words a screen reader reads", async () => {
    const { panel, first, close } = await panelOn(TEMPERATURE, { type: "decodeGrid", messageIndex: 0 });
    try {
      assert.strictEqual(first.maskedPixels, 0, "every cell has a value");
      for (const px of [420, 1200]) {
        await panel.drive([pageWidth(px)]);
        const state = await settled(panel);
        const bar = barOf(state, `${px} px`);
        await dumpSideBySide(panel, `temperature-${px}`, state);
        // As tall as the map (#1054).
        assert.ok(Math.abs(bar.box.bottom - bar.box.top - (state.image.bottom - state.image.top)) <= 1, `${px} px: the bar is the map's height`);
        assert.ok(Math.abs(bar.box.top - state.image.top) <= 1, `${px} px: and level with it`);
        // Round values between the range's ends, 5 to 7 labels all told.
        const ticks = bar.record.ticks;
        assert.ok(ticks.length >= 3 && ticks.length <= 8, `${px} px: ${ticks.map((t) => t.text)}`);
        assert.deepStrictEqual([ticks[0].value, ticks[ticks.length - 1].value], [first.usedMax, first.usedMin], `${px} px: the ends`);
        for (const t of ticks.slice(1, -1)) {
          assert.ok(Number.isInteger(t.value / 5), `${px} px: ${t.value} is a round value`);
          assert.ok(Math.abs(t.at - (t.value - first.usedMin) / (first.usedMax - first.usedMin)) < 1e-9, `${px} px: ${t.text} where it is painted`);
        }
        // Each label is shown, apart from the others, inside the bar's height.
        const seen = seenLabels(bar);
        assert.deepStrictEqual(seen.map((w) => w.text), ticks.map((t) => t.text), `${px} px: every tick has its label`);
        for (let i = 1; i < seen.length; i++) assert.ok(!overlaps(seen[i - 1].box, seen[i].box), `${px} px: "${seen[i - 1].text}" and "${seen[i].text}" overlap`);
        for (const w of seen) assert.ok(w.box.top >= bar.box.top - 0.5 && w.box.bottom <= bar.box.bottom + 0.5, `${px} px: "${w.text}" is inside the bar's height`);
        // The units are the field's own (#249 does not exist yet).
        assert.strictEqual(bar.record.units, "K");
        assert.strictEqual(bar.record.name, "Viridis");
        // A screen reader reads the bar's words as text, in order, the
        // triangles and the swatch only when drawn.
        assert.deepStrictEqual([bar.role, bar.label], ["group", "Color bar"]);
        const read = bar.words.filter((w) => w.read).map((w) => w.text);
        assert.deepStrictEqual(read, ["K · Viridis", ...ticks.map((t) => t.text)], `${px} px: what is read`);
      }
    } finally {
      close();
    }
  });

  test("a short bar keeps its labels apart, and the max", async () => {
    const { panel, close } = await panelOn(TEMPERATURE, { type: "decodeGrid", messageIndex: 0 });
    try {
      // A wide, short map: the equirectangular temperature is twice as
      // tall as wide, so the source view (16 × 31) with a narrow page
      // makes a short bar.
      for (const px of [420, 300, 200]) {
        await panel.drive([pageWidth(px)]);
        const state = await settled(panel);
        const bar = barOf(state, `${px} px`);
        const seen = seenLabels(bar);
        assert.ok(seen.length >= 1 && seen[0].id === "cb-max", `${px} px: the max stays`);
        for (let i = 1; i < seen.length; i++) assert.ok(!overlaps(seen[i - 1].box, seen[i].box), `${px} px: "${seen[i - 1].text}" and "${seen[i].text}" overlap`);
      }
    } finally {
      close();
    }
  });

  test("triangles mark values past an end only when cells were painted past it", async () => {
    const { panel, first, close } = await panelOn(TEMPERATURE, { type: "decodeGrid", messageIndex: 0 });
    try {
      await panel.drive([pageWidth(1200)]);
      let state = await settled(panel);
      let bar = barOf(state, "auto");
      assert.deepStrictEqual([bar.record.above, bar.record.below], [false, false], "the data's own range has nothing past it");
      assert.deepStrictEqual(bar.words.filter((w) => w.read && /range/.test(w.text)).map((w) => w.text), []);
      const before = state;

      const lo = first.usedMin as number;
      const hi = first.usedMax as number;
      const span = hi - lo;
      const range = (min: number, max: number) => [MANUAL, { id: "range-min", value: String(min) }, { id: "range-max", value: String(max) }];
      // Clipped at both ends.
      ({ state } = await rendered(panel, range(lo + span / 4, hi - span / 4), (m) => m.range.rangeSource === "manual" && m.range.above > 0));
      bar = barOf(state, "clipped");
      dumpView("temperature-clipped", state);
      assert.deepStrictEqual([bar.record.above, bar.record.below], [true, true], "both ends clipped");
      assert.ok(bar.ramp.top > 0 && bar.ramp.bottom < bar.box.bottom - bar.box.top, `the ramp makes room for both: ${JSON.stringify(bar.ramp)}`);
      const read = bar.words.filter((w) => w.read).map((w) => w.text);
      assert.ok(read.includes(COLORBAR_ABOVE_TEXT) && read.includes(COLORBAR_BELOW_TEXT), `read: ${read}`);
      // The header and the map hold still (#1255).
      assert.ok(before.layout.header && state.layout.header);
      assert.deepStrictEqual(state.layout.header, before.layout.header, "the header holds still");
      assert.ok(Math.abs(state.image.top - before.image.top) < 0.5 && Math.abs(state.image.left - before.image.left) < 0.5, "the map holds still");

      // Clipped at the top only.
      ({ state } = await rendered(panel, range(lo - 1, hi - span / 4), (m) => m.range.above > 0 && m.range.below === 0));
      bar = barOf(state, "top clipped");
      assert.deepStrictEqual([bar.record.above, bar.record.below], [true, false]);
      // A manual range wider than the data clips nothing.
      ({ state } = await rendered(panel, range(lo - 1, hi + 1), (m) => m.range.rangeSource === "manual" && m.range.above === 0 && m.range.below === 0));
      bar = barOf(state, "wider");
      assert.deepStrictEqual([bar.record.above, bar.record.below], [false, false], "a manual range past the data clips nothing");
      // And back on Auto, none.
      ({ state } = await rendered(panel, [AUTO], (m) => m.range.rangeSource === "auto"));
      assert.deepStrictEqual([barOf(state, "auto").record.above, barOf(state, "auto").record.below], [false, false]);
    } finally {
      close();
    }
  });

  test("the no-data swatch is drawn only for a field with cells that have no value", async () => {
    const sst = await panelOn(ERSST, { variable: "sst" });
    try {
      assert.ok(sst.first.maskedPixels > 0, "ERSST masks its land");
      await sst.panel.drive([pageWidth(1200)]);
      let state = await settled(sst.panel);
      let bar = barOf(state, "sst");
      dumpView("ersst", state);
      assert.strictEqual(bar.record.noData, true);
      const word = bar.words.find((w) => w.id === "cb-nodata");
      assert.ok(word && word.read && word.seen && word.text === NO_DATA_LABEL, JSON.stringify(word));
      assert.strictEqual(bar.record.noDataLabel, NO_DATA_LABEL);
      const seen = seenLabels(bar);
      assert.ok(seen.every((w) => !overlaps(w.box, word.box)), "clear of the tick labels");
      assert.strictEqual(bar.record.units, "degree_C");
      // Reprojected, the land is still no data.
      ({ state } = await rendered(sst.panel, [{ id: "picker-projection", value: "mollweide" }], (m) => m.options.projection === "mollweide"));
      assert.strictEqual(barOf(state, "sst on Mollweide").record.noData, true);
    } finally {
      sst.close();
    }
    const t = await panelOn(TEMPERATURE, { type: "decodeGrid", messageIndex: 0 });
    try {
      let state = await settled(t.panel);
      assert.strictEqual(barOf(state, "temperature").record.noData, false);
      assert.ok(!barOf(state, "temperature").words.find((w) => w.id === "cb-nodata")?.read, "nothing to read");
      // Off a projection's disc is no field cell: still no swatch.
      ({ state } = await rendered(t.panel, [{ id: "picker-projection", value: "mollweide" }], (m) => m.options.projection === "mollweide"));
      assert.strictEqual(barOf(state, "temperature on Mollweide").record.noData, false);
    } finally {
      t.close();
    }
  });

  test("a log10 bar is ticked at round values placed by their logarithm", async () => {
    const { panel, first, close } = await panelOn(WIND, { type: "decodeGrid", messageIndex: 0 });
    try {
      assert.ok(first.usedMin > 0, "a positive floor");
      await panel.drive([pageWidth(1200)]);
      const { state, ready } = await rendered(panel, [{ id: "scale-log", checked: true }], (m) => m.options.scaleMode === "log10");
      const bar = barOf(state, "log10");
      await dumpSideBySide(panel, "wind-log10", state);
      const [lo, hi] = [Math.log10(ready.usedMin), Math.log10(ready.usedMax)];
      for (const t of bar.record.ticks) {
        assert.ok(Math.abs(t.at - (Math.log10(t.value) - lo) / (hi - lo)) < 1e-9, `${t.text} at ${t.at}`);
      }
      const between = bar.record.ticks.slice(1, -1).map((t) => t.value);
      assert.ok(between.length >= 2, `ticks between: ${between}`);
      assert.ok(between.every((v) => [1, 2, 5].includes(Number((v / 10 ** Math.floor(Math.log10(v) + 1e-9)).toPrecision(6)))), `1, 2 or 5 times a power of ten: ${between}`);
      assert.ok(bar.record.name.includes("log₁₀"), bar.record.name);
      // Back to linear, linear ticks.
      const linear = barOf((await rendered(panel, [{ id: "scale-log", checked: false }], (m) => m.options.scaleMode !== "log10")).state, "linear");
      const t = linear.record.ticks[1];
      assert.ok(Math.abs(t.at - (t.value - ready.usedMin) / (ready.usedMax - ready.usedMin)) < 1e-9, "placed linearly");
    } finally {
      close();
    }
  });

  test("a diverging map's bar is ticked at its center, and says why it is diverging (#1972)", async () => {
    const { panel, close } = await panelOn(PALETTES, { type: "decodeGrid", messageIndex: 1 });
    try {
      await panel.drive([pageWidth(1200)]);
      const { state } = await rendered(panel, [
        { id: "compare-op", value: "a_minus_b" },
        { id: "compare-field-b", value: 2 },
      ], (m) => m.compare?.messageIndexB === 2);
      const bar = barOf(state, "the difference");
      await dumpSideBySide(panel, "difference", state);
      const zero = bar.record.ticks.find((t) => t.value === 0);
      assert.ok(zero && zero.at === 0.5 && zero.center, `0 in the middle, as the center: ${JSON.stringify(bar.record.ticks)}`);
      assert.strictEqual(bar.record.name, "Balance (diverging, centered on 0: difference)");
      assert.ok(bar.words.some((w) => w.read && w.text === "K · Balance (diverging, centered on 0: difference)"), "read in full");
      // The colors the user picks drop the reason.
      const picked = await rendered(panel, [{ id: "picker-colormap", value: "viridis" }], (m) => m.options.colormap === "viridis");
      assert.strictEqual(barOf(picked.state, "picked").record.name, "Viridis");
    } finally {
      close();
    }
  });

  test("a constant field's bar says its value once", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1064-flat-"));
    const file = path.join(dir, "flat.nc");
    fs.writeFileSync(file, classicNetcdf([["y", 4], ["x", 6]], [{ name: "t", dims: ["y", "x"], attrs: { units: "K" }, values: new Array(24).fill(280) }]));
    const { panel, first, close } = await panelOn(file, { variable: "t" });
    try {
      assert.deepStrictEqual([first.usedMin, first.usedMax], [280, 280]);
      await panel.drive([pageWidth(1200)]);
      const bar = barOf(await settled(panel), "flat");
      assert.deepStrictEqual(bar.record.ticks.map((t) => [t.text, t.at]), [["280.0", 0.5]]);
      assert.deepStrictEqual(seenLabels(bar).map((w) => w.text), ["280.0"]);
      const out = (await exportPng(panel)).state.exportedColorbar;
      assert.deepStrictEqual(out?.record.ticks.map((t) => t.text), ["280.0"], "and in the PNG");
    } finally {
      close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("the bar on screen and the bar in the exported PNG are the same bar", async () => {
    // Each on a map at least as tall in the PNG (a cell a pixel) as on
    // screen, so the PNG has room for every tick the screen keeps.
    const cases: Array<[string, string, Msg, Parameters<RealPanel["drive"]>[0], (m: Msg) => boolean]> = [
      ["temperature", TEMPERATURE, { type: "decodeGrid", messageIndex: 0 }, [{ id: "picker-projection", value: "equirectangular" }], (m) => m.options.projection === "equirectangular"],
      // Clipped and masked: triangles and the swatch.
      [
        "ersst-clipped",
        ERSST,
        { variable: "sst" },
        [{ id: "picker-projection", value: "equirectangular" }, MANUAL, { id: "range-min", value: "0" }, { id: "range-max", value: "25" }],
        (m) => m.options.projection === "equirectangular" && m.range.rangeSource === "manual",
      ],
    ];
    for (const [name, file, open, actions, pred] of cases) {
      const { panel, close } = await panelOn(file, open);
      try {
        await panel.drive([pageWidth(1200)]);
        const { state, ready } = await rendered(panel, actions, pred);
        assert.ok(ready.height >= state.image.bottom - state.image.top, `${name}: the PNG's map (${ready.height} px) is as tall as the screen's`);
        const bar = barOf(state, name);
        const exported = await exportPng(panel);
        const out = exported.state.exportedColorbar;
        assert.ok(out, `${name}: the PNG has a bar`);
        dumpView(`${name}-same`, state, exported.bytes);
        if (DUMP) fs.writeFileSync(path.join(DUMP, `${name}-same-export-bar.json`), JSON.stringify(out));
        // The same record: ticks, their texts and places, markers, swatch,
        // units and name.
        assert.deepStrictEqual(out.record, bar.record, `${name}: the PNG's bar says what the screen's says`);
        if (name === "ersst-clipped") assert.ok(bar.record.above && bar.record.noData, "the clipped, masked case draws both");
        // And paints the same colors along the ramp.
        const screen = decodePng(Buffer.from(bar.pixels.replace(/^data:image\/png;base64,/, ""), "base64"));
        for (const f of [0.05, 0.25, 0.5, 0.75, 0.95]) {
          const sy = (bar.ramp.top + (1 - f) * (bar.ramp.bottom - bar.ramp.top)) * bar.ratio;
          const sx = (bar.barWidth / 2) * bar.ratio;
          const py = out.box[1] + out.ramp.top + (1 - f) * (out.ramp.bottom - out.ramp.top);
          const pxx = out.box[0] + out.bar.w / 2;
          const a = pixel(screen, sx, sy);
          const b = pixel(exported.png, pxx, py);
          assert.ok(a.every((c, i) => Math.abs(c - b[i]) <= 8), `${name}: at ${f} of the ramp the screen paints ${a}, the PNG ${b}`);
        }
        // A triangle in the PNG where the screen draws one, in the end's color.
        if (bar.record.above) {
          const tip = pixel(exported.png, out.box[0] + out.bar.w / 2, out.box[1] + out.ramp.top - 2);
          const end = pixel(exported.png, out.box[0] + out.bar.w / 2, out.box[1] + out.ramp.top + 1);
          assert.ok(tip.every((c, i) => Math.abs(c - end[i]) <= 12), `${name}: the triangle is the top color: ${tip} vs ${end}`);
        }
      } finally {
        close();
      }
    }
    // A narrow page's bar on a wide map keeps fewer ticks than its PNG has
    // room for: the PNG keeps the screen's, not more.
    const narrow = await panelOn(WIND, { type: "decodeGrid", messageIndex: 0 });
    try {
      await narrow.panel.drive([pageWidth(240)]);
      const state = await settled(narrow.panel);
      const ready = narrow.first;
      const bar = barOf(state, "narrow");
      assert.ok(ready.height > bar.box.bottom - bar.box.top, `the PNG's map (${ready.height} px) is taller than the bar on screen`);
      const all = colorbarTicks({ min: ready.usedMin, max: ready.usedMax, log10: false, center: null });
      assert.ok(bar.record.ticks.length < all.length, `the screen dropped some: ${bar.record.ticks.map((t) => t.text)} of ${all.map((t) => t.text)}`);
      const out = (await exportPng(narrow.panel)).state.exportedColorbar;
      assert.deepStrictEqual(out?.record, bar.record, "the PNG ticks what the screen does");
    } finally {
      narrow.close();
    }
  });

  test("a small grid's PNG keeps its round values and its whole caption, at a height from the field alone (#2675)", async () => {
    // 16 × 31 cells in the source view: the raster is drawn at one PNG pixel
    // a cell, 31 px tall, and the bar's column grows past it, to the same
    // height in a narrow panel and a wide one, whose bars on screen differ.
    const columns: number[] = [];
    const screens: number[] = [];
    for (const width of [300, 1300]) {
      const { panel, first, close } = await panelOn(TEMPERATURE, { type: "decodeGrid", messageIndex: 0 });
      try {
        await panel.drive([pageWidth(width)]);
        const bar = barOf(await settled(panel), `${width}`);
        screens.push(bar.box.bottom - bar.box.top);
        const dump = DUMP ? path.join(DUMP, `2675-small-${width}-export.png`) : undefined;
        if (DUMP) fs.mkdirSync(DUMP, { recursive: true });
        const exported = await exportPng(panel, dump);
        const out = exported.state.exportedColorbar;
        assert.ok(out, `${width}: the PNG has a bar`);
        assert.strictEqual(first.height, 31, "the small grid is 31 cells tall");
        const texts = out.record.ticks.map((t) => t.text);
        // The issue's five: the ends and the round values a tenth of the ramp
        // from them, whatever the screen kept besides (310.0 on a tall bar).
        for (const t of ["311.1", "300.0", "290.0", "280.0", "270.5"]) assert.ok(texts.includes(t), `${width}: the PNG ticks ${t}: ${texts}`);
        const screenTicks = bar.record.ticks.map((t) => JSON.stringify(t));
        assert.ok(out.record.ticks.every((t) => screenTicks.includes(JSON.stringify(t))), `${width}: each PNG tick is one of the screen's: ${texts} of ${bar.record.ticks.map((t) => t.text)}`);
        assert.deepStrictEqual({ ...out.record, ticks: [] }, { ...bar.record, ticks: [] }, `${width}: the same units, name, markers`);
        // The caption is written whole: "K · Viridis".
        assert.deepStrictEqual(out.caption && { units: out.caption.units, name: out.caption.name }, { units: "K", name: bar.record.name });
        assert.ok(bar.record.name.startsWith("Viridis"), `caption name ${bar.record.name}`);
        const [, top, , colH] = out.box;
        columns.push(colH);
        // Grown past the map to the rule's height and no taller: 150 px of
        // ramp and an 11 px triangle's room at each end at 11 px
        // (colorbarExportHeight), which "K · Viridis" fits in; no swatch on
        // this field. Sized by the bar on screen it was some 800 px in a
        // tall panel.
        assert.strictEqual(colH, 172, `${width}: the column is ${colH} px`);
        assert.strictEqual(exported.png.height, top + colH + EXPORT_FOOTER_H + 14, `${width}: the image holds the column, the footer and the margin`);
        inkChecks(exported.png, out, top, colH, `${width}`);
      } finally {
        close();
      }
    }
    assert.ok(Math.abs(screens[1] - screens[0]) > 100, `the bars on screen differ: ${screens}`);
    assert.strictEqual(columns[1], columns[0], `one column height at both panel sizes: ${columns}`);
  });

  test("a normal map's PNG column is its own height, and steps of one field share it, triangles or not (#2675)", async () => {
    // Equirectangular at 1200 px the 16 × 31 field is drawn taller than the
    // bar needs: the column is the raster's height and the PNG ticks what
    // the screen does.
    {
      const { panel, close } = await panelOn(TEMPERATURE, { type: "decodeGrid", messageIndex: 0 });
      try {
        await panel.drive([pageWidth(1200)]);
        const { ready } = await rendered(panel, [{ id: "picker-projection", value: "equirectangular" }], (m) => m.options.projection === "equirectangular");
        const bar = barOf(await settled(panel), "normal");
        const exported = await exportPng(panel, DUMP ? path.join(DUMP, "2675-normal-export.png") : undefined);
        const out = exported.state.exportedColorbar;
        assert.ok(out, "the PNG has a bar");
        assert.ok(ready.height >= 172, `the normal map is ${ready.height} px tall`);
        assert.deepStrictEqual(out.record, bar.record, "the PNG's bar says what the screen's says");
        assert.strictEqual(out.box[3], ready.height, "the column is the map's height");
        inkChecks(exported.png, out, out.box[1], out.box[3], "normal");
      } finally {
        close();
      }
    }
    // The small grid on a fixed range its cells run past, so its bar has a
    // triangle at each end, exports as tall as on its own range.
    {
      const { panel, close } = await panelOn(TEMPERATURE, { type: "decodeGrid", messageIndex: 0 });
      try {
        await panel.drive([pageWidth(900)]);
        await settled(panel);
        const own = (await exportPng(panel)).state.exportedColorbar;
        await rendered(panel, [MANUAL, { id: "range-min", value: "280" }, { id: "range-max", value: "300" }], (m) => m.range.rangeSource === "manual");
        const fixed = (await exportPng(panel, DUMP ? path.join(DUMP, "2675-small-triangles-export.png") : undefined)).state.exportedColorbar;
        assert.ok(own && fixed, "both have a bar");
        assert.ok(!own.record.above && !own.record.below && fixed.record.above && fixed.record.below, "triangles only on the fixed range");
        assert.strictEqual(fixed.box[3], own.box[3], `one column height with and without triangles: ${own.box[3]}, ${fixed.box[3]}`);
      } finally {
        close();
      }
    }
    // The four months of the sample's sea surface temperature export at one
    // height.
    const { panel, close } = await panelOn(SAMPLE, { variable: "sst" });
    try {
      await panel.drive([pageWidth(900)]);
      const heights: number[] = [];
      for (let month = 0; month < 4; month++) {
        if (month > 0) await rendered(panel, [{ selector: '#slice-dims .slice-slider[data-dim="0"]', value: month }]);
        else await settled(panel);
        const out = (await exportPng(panel)).state.exportedColorbar;
        assert.ok(out, `month ${month}: a bar`);
        heights.push(out.box[3]);
      }
      assert.ok(heights.every((h) => h === heights[0]), `one column height for every month: ${heights}`);
    } finally {
      close();
    }
  });

  test("under Contours \"only\" the contour key stands in for the bar, on screen and in the PNG", async () => {
    const { panel, close } = await panelOn(TEMPERATURE, { type: "decodeGrid", messageIndex: 0 });
    try {
      await panel.drive([pageWidth(1200)]);
      let state = await settled(panel);
      const width = barOf(state, "before").box.right - barOf(state, "before").box.left;
      const from = panel.sent.length;
      await panel.drive([{ id: "overlay-contours", checked: true }, { id: "contours-only", checked: true }]);
      await panel.waitSent(isType("contourReady"), from, "the contours");
      state = await settled(panel);
      assert.strictEqual(state.colorbar, null, "no bar under only");
      assert.ok(state.contourKey && state.contourKey.startsWith("Contours every"), `the key: ${state.contourKey}`);
      const exported = await exportPng(panel);
      assert.strictEqual(exported.state.exportedColorbar, null, "nor in the PNG");
      assert.ok(exported.state.exportedContourKey.startsWith("Contours every"));
      // Off again, the bar comes back as it was.
      await panel.drive([{ id: "contours-only", checked: false }]);
      state = await settled(panel);
      const bar = barOf(state, "after");
      assert.strictEqual(state.contourKey, null, "and the key goes");
      assert.ok(Math.abs(bar.box.right - bar.box.left - width) < 0.5, "the same width");
      assert.ok(bar.record.ticks.length >= 3);
    } finally {
      close();
    }
  });

  test("a field of whole numbers is ticked at whole numbers only (#1950)", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1064-whole-"));
    try {
      for (const [top, want] of [
        [1, ["1", "0"]],
        [2, ["2", "1", "0"]],
        // A 2.5 step's halves go.
        [12, ["12", "10", "5", "0"]],
      ] as const) {
        const file = path.join(dir, `mask${top}.nc`);
        const values = Array.from({ length: 24 }, (_, i) => Math.min(top, i));
        fs.writeFileSync(file, classicNetcdf([["y", 4], ["x", 6]], [{ name: "m", dims: ["y", "x"], attrs: { units: "1" }, values, int: true }]));
        const { panel, close } = await panelOn(file, { variable: "m" });
        try {
          await panel.drive([pageWidth(1200)]);
          const bar = barOf(await settled(panel), `0 to ${top}`);
          assert.deepStrictEqual(bar.record.ticks.map((t) => t.text), want, `0 to ${top}`);
          assert.deepStrictEqual(seenLabels(bar).map((w) => w.text), want);
        } finally {
          close();
        }
      }
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("the swatch says what the map shows: a window with no masked cells has none, log10's missing cells count", async () => {
    const sst = await panelOn(ERSST, { variable: "sst" });
    try {
      await sst.panel.drive([pageWidth(1200)]);
      await rendered(sst.panel, [{ id: "picker-projection", value: "equirectangular" }], (m) => m.options.projection === "equirectangular");
      await rendered(sst.panel, [{ selector: 'input[name="bounds-mode"][value="manual"]', checked: true }]);
      const window = async (latMin: number, latMax: number, lonMin: number, lonMax: number, what: string) => {
        const { state, ready } = await rendered(sst.panel, [
          { id: "bounds-lat-max", value: latMax },
          { id: "bounds-lat-min", value: latMin },
          { id: "bounds-lon-min", value: lonMin },
          { id: "bounds-lon-max", value: lonMax },
        ]);
        return { bar: barOf(state, what), ready };
      };
      const ocean = await window(-30, -10, -150, -120, "the open South Pacific");
      assert.strictEqual(ocean.ready.maskedPixels, 0, "no land in the window");
      assert.strictEqual(ocean.bar.record.noData, false, "no swatch over open ocean");
      const land = await window(0, 20, 10, 30, "Africa");
      assert.ok(land.ready.maskedPixels > 0);
      assert.strictEqual(land.bar.record.noData, true, "a swatch over land");
    } finally {
      sst.close();
    }
    // Every cell present, some at or below zero: under log10 with a minimum
    // of 1 those are painted as missing, and the swatch says so.
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1064-log-"));
    const file = path.join(dir, "cold.nc");
    fs.writeFileSync(file, classicNetcdf([["y", 4], ["x", 6]], [{ name: "t", dims: ["y", "x"], attrs: { units: "K" }, values: Array.from({ length: 24 }, (_, i) => i - 4) }]));
    const cold = await panelOn(file, { variable: "t" });
    try {
      await cold.panel.drive([pageWidth(1200)]);
      assert.strictEqual(barOf(await settled(cold.panel), "linear").record.noData, false, "linear: every cell is painted");
      await rendered(cold.panel, [MANUAL, { id: "range-min", value: "1" }, { id: "range-max", value: "19" }], (m) => m.range.rangeSource === "manual");
      const { state, ready } = await rendered(cold.panel, [{ id: "scale-log", checked: true }], (m) => m.options.scaleMode === "log10");
      assert.strictEqual(ready.maskedPixels, 5, "-4 to 0 have no logarithm");
      assert.strictEqual(ready.nonPositivePixels, 5, "every one of them a value");
      const bar = barOf(state, "log10");
      assert.strictEqual(bar.record.noData, true, "and the swatch explains them");
      // Not as missing: they have values, at or below zero.
      assert.strictEqual(bar.record.noDataLabel, NO_DATA_OR_NON_POSITIVE_LABEL);
      const word = bar.words.find((w) => w.id === "cb-nodata");
      assert.ok(word && word.read && word.seen && word.text === NO_DATA_OR_NON_POSITIVE_LABEL, JSON.stringify(word));
      const out = (await exportPng(cold.panel)).state.exportedColorbar;
      assert.strictEqual(out?.record.noDataLabel, NO_DATA_OR_NON_POSITIVE_LABEL, "the PNG's swatch says the same");
    } finally {
      cold.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("the bar is painted again only when its size, what it shows or the theme changes", async () => {
    const { panel, close } = await panelOn(TEMPERATURE, { type: "decodeGrid", messageIndex: 0 });
    const config = vscode.workspace.getConfiguration("workbench");
    const original = config.inspect<string>("colorTheme")?.globalValue;
    try {
      await panel.drive([pageWidth(1200)]);
      const before = barOf(await settled(panel), "settled");
      // A refit that changes nothing leaves it: at 900 px the panel is
      // resized and refitted, but the map is as tall as at 1200.
      for (let i = 0; i < 10; i++) await panel.pageTimer(30);
      await panel.refit();
      await panel.drive([pageWidth(900)]);
      await panel.refit();
      assert.ok(Math.abs(barOf(await settled(panel), "900").box.bottom - before.box.bottom) < 0.5, "the map is as tall at 900 px");
      assert.strictEqual(barOf(await settled(panel), "again").paints, before.paints, "no repaint without a change");
      // A resize that changes the map's height paints it.
      await panel.drive([pageWidth(420)]);
      const resized = barOf(await settled(panel), "resized");
      assert.ok(resized.paints > before.paints, "a resize repaints");
      // A theme change paints it in the theme's colors.
      const kind = (await panel.drive([])).themeKind;
      const [theme, next] = kind.includes("light") ? ["Default Dark Modern", "vscode-dark"] : ["Default Light Modern", "vscode-light"];
      await config.update("colorTheme", theme, vscode.ConfigurationTarget.Global);
      let themed: ColorbarState | null = null;
      for (const until = Date.now() + 15_000; !themed && Date.now() < until; ) {
        const s = await panel.drive([]);
        if (s.themeKind.includes(next) && s.colorbar && s.colorbar.paints > resized.paints) themed = s.colorbar;
        else await panel.pageTimer(50);
      }
      assert.ok(themed, "the bar is painted again in the new theme");
      assert.notStrictEqual(themed.pixels, resized.pixels, "in other colors");
      assert.deepStrictEqual(themed.record, resized.record, "showing the same");
    } finally {
      await config.update("colorTheme", original, vscode.ConfigurationTarget.Global);
      close();
    }
  });
});
