// No on/off switch in the drawer moves it (#2685, #2674).
//
// A setting that only matters while its switch is on is dimmed in place,
// keeping its value, rather than hidden: Graticule's spacing, Contours'
// interval and "only", Arrows' components and spacing, Compare's Field B,
// and the Manual fields of Color Range and Bounds. So turning a switch on or
// off changes neither the drawer's length nor where the switch and the next
// section's header sit. In the narrow layout the drawer is a sheet under the
// map, and the status lines between them hold a line each, so the page's
// length holds too. Each switch is checked in a wide panel (18rem drawer) and
// under 40rem, with the drawer (narrow: the page) scrolled to its top and to
// its end, right after the toggle and again once its answer has landed.
//
// Driven through the real panel and the real provider. The GRIB file is a u/v
// pair, so it has the Vectors and Compare rows; the NetCDF file has a
// four-dimensional variable, so its Field B has two steppers.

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
  type Msg,
  openEditor,
  openReal,
  type PageState,
  provider,
  type RealPanel,
  waitUntil,
} from "./real-panel";

type Action = Parameters<RealPanel["drive"]>[0][number];

function gribFixture(name: string): Buffer {
  const p = path.join(extensionPath(), "..", "crates", "fieldglass-grib2", "tests", "fixtures", name);
  assert.ok(fs.existsSync(p), `fixture missing: ${p}`);
  return fs.readFileSync(p);
}

/** The offset of a GRIB2 message's section `number`. */
function section(msg: Buffer, number: number): number {
  let at = 16;
  while (msg.toString("ascii", at, at + 4) !== "7777") {
    if (msg[at + 4] === number) return at;
    at += msg.readUInt32BE(at);
  }
  throw new Error(`no section ${number}`);
}

/** The GFS fixture as discipline-0 parameter `category`-`number`. */
function gfsAs(category: number, number: number): Buffer {
  const msg = Buffer.from(gribFixture("gfs_c255_latlon.grib2"));
  const s4 = section(msg, 4);
  msg[s4 + 9] = category;
  msg[s4 + 10] = number;
  return msg;
}

/** A u/v pair of GFS winds, as vector-arrows-toggle.test.ts builds it. */
function windFile(dir: string): string {
  const out = path.join(dir, "wind.grib2");
  fs.writeFileSync(out, Buffer.concat([gfsAs(2, 2), gfsAs(2, 3)]));
  return out;
}

/** air(time, level, lat, lon): two steppers for Field B. */
function fourDimFile(dir: string): string {
  const out = path.join(dir, "air4d.nc");
  const [nt, nz, ny, nx] = [3, 2, 5, 8];
  fs.writeFileSync(
    out,
    classicNetcdf(
      [["time", nt], ["level", nz], ["lat", ny], ["lon", nx]],
      [
        { name: "time", dims: ["time"], attrs: { units: "hours since 2024-01-01 00:00:00" }, values: [0, 6, 12] },
        { name: "level", dims: ["level"], attrs: { units: "hPa" }, values: [850, 500] },
        { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: [-40, -20, 0, 20, 40] },
        { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: [0, 45, 90, 135, 180, 225, 270, 315] },
        {
          name: "air",
          dims: ["time", "level", "lat", "lon"],
          attrs: { units: "K" },
          values: Array.from({ length: nt * nz * ny * nx }, (_, i) => 250 + (i % 37)),
        },
      ],
    ),
  );
  return out;
}

/** The page `px` wide, as the narrow-panel tests set it (#1429). */
const pageWidth = (px: number): Action => ({ id: "body", width: `calc(${px}px - 3rem)` });

/** The widths the invariant is checked at: an 18rem drawer beside the map,
 *  and the bottom sheet under 40rem. */
const WIDTHS = [
  { name: "wide", px: 800, narrow: false },
  { name: "narrow", px: 560, narrow: true },
] as const;

interface Switch {
  name: string;
  /** Its key in `geometry.tops`. */
  key: string;
  /** The section header after it, `null` for the last section. */
  next: string | null;
  on: Action[];
  off: Action[];
  /** The answer turning it on asks for, `null` for none. Turning a layer
   *  off asks for nothing; turning Compare off asks for a render. */
  answer: string | null;
  answerOff?: string;
  /** Only for the GRIB or the NetCDF panel. */
  only?: "grib" | "netcdf";
}

const SWITCHES: Switch[] = [
  {
    name: "Range Auto/Manual",
    key: "range",
    next: "section-projection",
    on: [{ selector: 'input[name="range-mode"][value="manual"]', checked: true }],
    off: [{ selector: 'input[name="range-mode"][value="auto"]', checked: true }],
    answer: null,
  },
  {
    name: "Bounds Auto/Manual",
    key: "bounds",
    next: "section-overlays",
    on: [{ selector: 'input[name="bounds-mode"][value="manual"]', checked: true }],
    off: [{ selector: 'input[name="bounds-mode"][value="auto"]', checked: true }],
    answer: null,
  },
  { name: "Graticule", key: "graticule", next: "section-compare", on: [{ id: "overlay-graticule", checked: true }], off: [{ id: "overlay-graticule", checked: false }], answer: "overlayReady" },
  { name: "Contours", key: "contours", next: "section-compare", on: [{ id: "overlay-contours", checked: true }], off: [{ id: "overlay-contours", checked: false }], answer: "contourReady" },
  { name: "Arrows", key: "arrows", next: "section-compare", on: [{ id: "overlay-vectors", checked: true }], off: [{ id: "overlay-vectors", checked: false }], answer: "vectorResult", only: "grib" },
  { name: "Compare Operation (GRIB)", key: "compare", next: null, on: [{ id: "compare-op", value: "a_minus_b" }], off: [{ id: "compare-op", value: "" }], answer: "gridReady", answerOff: "gridReady", only: "grib" },
  { name: "Compare Operation (NetCDF)", key: "compare", next: "section-animate", on: [{ id: "compare-op", value: "a_minus_b" }], off: [{ id: "compare-op", value: "" }], answer: "gridReady", answerOff: "gridReady", only: "netcdf" },
];

/** What must hold across a toggle: the scroll extent (narrow: the page's),
 *  the drawer's own length, and where the switch and the next header sit. */
function where(s: PageState, sw: Switch, narrow: boolean) {
  const g = s.geometry;
  const at = (key: string | null) => (key === null ? null : g.tops[key] === null ? null : Math.round(g.tops[key]!));
  return {
    extent: narrow ? g.pageScrollHeight : g.drawerScrollHeight,
    drawer: g.drawerScrollHeight,
    trigger: at(sw.key),
    next: at(sw.next),
  };
}

/** The page once nothing in the drawer has moved for a few reads. */
async function settled(panel: RealPanel): Promise<PageState> {
  let last = await panel.drive([]);
  for (let i = 0; i < 20; i++) {
    await new Promise((r) => setTimeout(r, 100));
    const now = await panel.drive([]);
    const same = JSON.stringify(now.geometry) === JSON.stringify(last.geometry);
    last = now;
    if (same) break;
  }
  return last;
}

/** Every drawer section open, so every switch is on screen. */
/** Make the editor holding `panel` `px` tall, as the page sees it
 *  (`innerHeight`), by splitting the editor area into two groups, one
 *  above the other, and sizing the first. Returns the height reached;
 *  `restore` puts the single group back. */
async function editorHeight(panel: RealPanel, px: number): Promise<{ height: number; restore: () => Thenable<unknown> }> {
  const layout = (a: number) => vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 1, groups: [{ size: a }, { size: 1000 - a }] });
  const restore = () => vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 0, groups: [{}] });
  const heightAt = async (a: number) => {
    await layout(a);
    let last = -1;
    for (let i = 0; i < 30; i++) {
      await new Promise((r) => setTimeout(r, 100));
      const h = (await panel.drive([])).viewportHeight;
      if (h === last) return h;
      last = h;
    }
    return last;
  };
  // The height is a straight line in the first group's share, less its
  // tab bar: two points give it, and a step or two more lands on it.
  let [a0, h0] = [400, await heightAt(400)];
  let [a1, h1] = [700, await heightAt(700)];
  for (let i = 0; i < 6 && h1 !== px; i++) {
    const a = Math.min(990, Math.max(10, a1 + (px - h1) * (a1 - a0) / Math.max(1, h1 - h0)));
    [a0, h0] = [a1, h1];
    [a1, h1] = [a, await heightAt(a)];
  }
  return { height: h1, restore };
}

async function openSections(panel: RealPanel): Promise<void> {
  const ids = (await panel.drive([])).layout.drawer?.sections.map((s) => s.id) ?? [];
  await panel.drive(ids.map((id) => ({ id: `section-${id}`, open: true })));
}

async function openPanel(file: string, send: Msg): Promise<{ panel: RealPanel; close: () => void }> {
  const p = await provider();
  const editor = await openEditor(p, file);
  const panel = await openReal(p, () => editor.send(send));
  const close = () => {
    panel.dispose();
    editor.close();
  };
  try {
    await panel.waitSent(isType("gridReady"), 0, "the first render");
    // Bounds is a row of the lat/lon warps only.
    const from = panel.sent.length;
    await panel.drive([{ id: "picker-projection", value: "equirectangular" }]);
    await panel.waitSent(isType("gridReady"), from, "the render on equirectangular");
    await openSections(panel);
  } catch (e) {
    close();
    throw e;
  }
  return { panel, close };
}

/** One measured toggle: where things sat before, right after, and once the
 *  answer landed, turning the switch on and then off again. */
interface Row {
  panel: string;
  width: string;
  scroll: string;
  name: string;
  before: ReturnType<typeof where>;
  steps: Array<{ step: string; at: ReturnType<typeof where> }>;
}

async function measure(panel: RealPanel, kind: "grib" | "netcdf", rows: Row[]): Promise<void> {
  for (const w of WIDTHS) {
    await panel.drive([pageWidth(w.px)]);
    for (const scroll of ["top", "end"] as const) {
      for (const sw of SWITCHES.filter((s) => !s.only || s.only === kind)) {
        // The drawer scrolls in the wide layout, the page in the narrow one.
        const box = w.narrow ? "body" : "drawer";
        await panel.drive([{ id: box, scrollTo: scroll === "top" ? "start" : "end" }]);
        const before = where(await settled(panel), sw, w.narrow);
        const row: Row = { panel: kind, width: w.name, scroll, name: sw.name, before, steps: [] };
        for (const [state, actions] of [["on", sw.on], ["off", sw.off]] as const) {
          const from = panel.sent.length;
          row.steps.push({ step: `${state}, at once`, at: where(await panel.drive(actions), sw, w.narrow) });
          const answer = state === "on" ? sw.answer : sw.answerOff;
          if (answer) await panel.waitSent(isType(answer), from, `${kind} ${w.name} ${sw.name} ${state}: the answer`);
          row.steps.push({ step: `${state}, answered`, at: where(await settled(panel), sw, w.narrow) });
        }
        rows.push(row);
      }
    }
  }
}

suite("No on/off switch moves the drawer (#2685)", function () {
  this.timeout(600_000);
  let dir: string;
  suiteSetup(() => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2685-"));
  });
  suiteTeardown(() => fs.rmSync(dir, { recursive: true, force: true }));

  for (const kind of ["grib", "netcdf"] as const) {
    test(`${kind}: each switch leaves the drawer's length, the switch and the next header where they were`, async () => {
      let send: Msg;
      let file: string;
      if (kind === "grib") {
        file = windFile(dir);
        send = { type: "decodeGrid", messageIndex: 0 };
      } else {
        file = fourDimFile(dir);
        const native = loadNative();
        assert.ok(native, "native binding required");
        const air = native.open(fs.readFileSync(file)).variables().find((v) => v.name === "air");
        assert.ok(air, "air is renderable");
        send = { type: "renderVariable", variableIndex: air.index };
      }
      const { panel, close } = await openPanel(file, send);
      const rows: Row[] = [];
      try {
        await measure(panel, kind, rows);
      } finally {
        close();
        // The numbers the PR records, before and after (#2685).
        console.log(`#2685 drawer switches (${kind}): ${JSON.stringify(rows)}`);
      }
      const moved = rows.flatMap((r) =>
        r.steps
          .filter((s) => JSON.stringify(s.at) !== JSON.stringify(r.before))
          .map((s) => `${r.width}, scrolled to the ${r.scroll}, ${r.name} ${s.step}: ${JSON.stringify(r.before)} -> ${JSON.stringify(s.at)}`),
      );
      assert.deepStrictEqual(moved, [], "a switch moved the drawer");
    });
  }

  // In the narrow layout a feature's status line sits between the map and
  // the drawer, so it holds a line while the feature is offered, even empty,
  // and keeps a taller room it took until a new file, variable or resize:
  // turning Contours off does not give it back, a resize does (#2685). A
  // message longer than the room may grow it once, which the issue allows.
  test("narrow: a feature's status line holds its room under the map through its switch, until a resize", async () => {
    const { panel, close } = await openPanel(windFile(dir), { type: "decodeGrid", messageIndex: 0 });
    const held = panel.hold((m) => (m.type === "contourReady" || m.type === "contourError") && !m.byTest);
    try {
      await panel.drive([pageWidth(320)]);
      const length = async () => (await settled(panel)).geometry.pageScrollHeight;
      const refuse = async (error: string) => {
        const asked = await waitUntil(() => {
          const all = panel.received.filter(isType("contourRequest"));
          const last = all[all.length - 1];
          return last && held.held.some((m) => m.seq === last.seq) ? last : undefined;
        }, "the contour request");
        await panel.post({ type: "contourError", seq: asked.seq, error, byTest: true });
      };
      const start = await length();
      await panel.drive([{ id: "overlay-contours", checked: true }]);
      await refuse("not on this grid");
      assert.strictEqual((await panel.drive([])).contourStatus, "Contours: not on this grid");
      assert.strictEqual(await length(), start, "a one-line refusal takes the line held for it");
      // Two lines at 320 px: the room grows once.
      await panel.drive([{ id: "overlay-contours", checked: false }]);
      await panel.drive([{ id: "overlay-contours", checked: true }]);
      await refuse("not on this grid, which has no regular spacing along either of its axes for the lines to follow");
      const tall = await length();
      assert.ok(tall > start, `the long refusal takes two lines: ${start} -> ${tall}`);
      await panel.drive([{ id: "overlay-contours", checked: false }]);
      assert.strictEqual((await panel.drive([])).contourStatus, "", "Contours off clears the line");
      assert.strictEqual(await length(), tall, "Contours off keeps the room the line took");
      await panel.drive([{ id: "overlay-contours", checked: true }]);
      await refuse("not on this grid");
      assert.strictEqual(await length(), tall, "on again, in the same room");
      // A resize gives the room back: off, and the panel resized and back,
      // the line holds one line again.
      await panel.drive([{ id: "overlay-contours", checked: false }]);
      assert.strictEqual(await length(), tall, "off again, the room kept");
      await panel.drive([pageWidth(330)]);
      await settled(panel);
      await panel.drive([pageWidth(320)]);
      assert.strictEqual(await length(), start, "a resize gave the room back");
    } finally {
      await held.release();
      close();
    }
  });

  // The tripwire the owner set (#2685): the drawer's length with every switch
  // off and every section open, at the 18rem drawer and in the bottom sheet
  // (the page's length there), on the four-dimensional NetCDF file, in a
  // 600 px editor (the map's width, so the page's length, follows the
  // height). Recorded, not asserted: the PR compares it with master's.
  test("the drawer's length with every switch off is recorded", async () => {
    const file = fourDimFile(dir);
    const native = loadNative();
    assert.ok(native, "native binding required");
    const air = native.open(fs.readFileSync(file)).variables().find((v) => v.name === "air");
    assert.ok(air, "air is renderable");
    const { panel, close } = await openPanel(file, { type: "renderVariable", variableIndex: air.index });
    const tall = await editorHeight(panel, 600);
    try {
      assert.ok(Math.abs(tall.height - 600) <= 1, `the editor is 600 px tall: ${tall.height}`);
      const lengths: Record<string, number> = { "editor height": tall.height };
      for (const w of WIDTHS) {
        await panel.drive([pageWidth(w.px)]);
        const g = (await settled(panel)).geometry;
        lengths[w.name] = w.narrow ? g.pageScrollHeight : g.drawerScrollHeight;
        lengths[`${w.name} drawer`] = g.drawerScrollHeight;
      }
      console.log(`#2685 drawer length, every switch off: ${JSON.stringify(lengths)}`);
      assert.ok(lengths.wide > 0 && lengths.narrow > 0);
    } finally {
      await tall.restore();
      close();
    }
  });
});

// A dimmed group is named by its switch, Tab passes over it, and the focus
// inside one that is dimmed goes to the switch (#2685). The Vectors row has
// no empty band with Arrows off: a wordless placeholder, hidden from a screen
// reader, stands where the key goes (#2674).
suite("Dimmed groups: names, focus and the arrow key's place (#2685, #2674)", function () {
  this.timeout(300_000);
  let dir: string;
  suiteSetup(() => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2685-"));
  });
  suiteTeardown(() => fs.rmSync(dir, { recursive: true, force: true }));

  test("each group is named by its switch, and the GRIB Field B picker by the group's legend", async () => {
    const { panel, close } = await openPanel(windFile(dir), { type: "decodeGrid", messageIndex: 0 });
    try {
      const state = await panel.drive([]);
      const named = (id: keyof PageState["dependents"]) => {
        const d = state.dependents[id];
        return d && { name: d.name, role: d.role, dimmed: d.dimmed, tabbable: d.tabbable };
      };
      assert.deepStrictEqual(named("graticule-dep"), { name: "Graticule", role: null, dimmed: true, tabbable: 0 });
      assert.deepStrictEqual(named("contour-dep"), { name: "Contours", role: null, dimmed: true, tabbable: 0 });
      assert.deepStrictEqual(named("vector-dep"), { name: "Arrows", role: null, dimmed: true, tabbable: 0 });
      assert.deepStrictEqual(named("compare-field-b-group"), { name: "Field B (used by the operation)", role: null, dimmed: true, tabbable: 0 });
      assert.deepStrictEqual(named("range-manual-fields"), { name: "Manual", role: "group", dimmed: true, tabbable: 0 });
      assert.deepStrictEqual(named("bounds-manual-fields"), { name: "Manual", role: "group", dimmed: true, tabbable: 0 });
      const html = panel.html();
      assert.ok(/<select id="compare-field-b" aria-labelledby="compare-field-b-legend">/.test(html), "the picker is named by the legend");
      assert.ok(/<legend id="compare-field-b-legend">Field B \(used by the operation\)<\/legend>/.test(html));
      // No hover titles on a dimmed group; its controls' own come back
      // with the switch.
      for (const id of ["graticule-dep", "contour-dep", "vector-dep", "compare-field-b-group"] as const) {
        assert.deepStrictEqual(state.dependents[id]?.titles, [], `${id}: no hover titles while dimmed`);
      }
      const titled = await panel.drive([{ id: "overlay-contours", checked: true }, { id: "overlay-vectors", checked: true }]);
      assert.deepStrictEqual(titled.dependents["contour-dep"]?.titles, ["contour-interval"], "the interval's title is back");
      assert.ok(titled.dependents["vector-dep"]?.titles.includes("vector-spacing"), "the arrow spacing's title is back");
      await panel.drive([{ id: "overlay-contours", checked: false }, { id: "overlay-vectors", checked: false }]);
      // The Arrows box is the group's first legend, so it stays usable.
      const on = await panel.drive([{ id: "overlay-vectors", checked: true }]);
      assert.strictEqual(on.dependents["vector-dep"]?.dimmed, false, "ticked through the dimmed group's legend");
      assert.strictEqual(on.dependents["vector-dep"]?.tabbable, 3, "U, V and the spacing");
    } finally {
      close();
    }
  });

  test("the NetCDF Field B steppers are under the same legend", async () => {
    const file = fourDimFile(dir);
    const native = loadNative();
    assert.ok(native, "native binding required");
    const air = native.open(fs.readFileSync(file)).variables().find((v) => v.name === "air");
    assert.ok(air, "air is renderable");
    const { panel, close } = await openPanel(file, { type: "renderVariable", variableIndex: air.index });
    try {
      let state = await panel.drive([]);
      assert.deepStrictEqual(state.dependents["compare-dims"] && { name: state.dependents["compare-dims"].name, dimmed: state.dependents["compare-dims"].dimmed, tabbable: state.dependents["compare-dims"].tabbable },
        { name: "Field B (used by the operation)", dimmed: true, tabbable: 0 });
      // A step set while on is kept, and shown, while off.
      const from = panel.sent.length;
      await panel.drive([{ id: "compare-op", value: "a_minus_b" }]);
      await panel.waitSent(isType("gridReady"), from, "the difference");
      state = await panel.drive([{ selector: '#compare-dims input.slice-number[data-dim="0"]', value: 3 }]);
      assert.strictEqual(state.dependents["compare-dims"]?.tabbable, 4, "two steppers, a slider and a box each");
      state = await panel.drive([{ id: "compare-op", value: "" }]);
      assert.strictEqual(state.steppers?.fieldB.find((s) => s.dim === 0)?.index, "3", "the step is kept while dimmed");
      assert.strictEqual(state.dependents["compare-dims"]?.dimmed, true);
    } finally {
      close();
    }
  });

  test("the focus inside a group dimmed from outside it goes to the group's switch", async () => {
    const { panel, close } = await openPanel(windFile(dir), { type: "decodeGrid", messageIndex: 0 });
    try {
      // The driver sets a box or a radio and fires its change without moving
      // the focus, as a change made from outside the group would.
      const cases: Array<[string, Action[], Action[], Action, string]> = [
        ["Graticule", [{ id: "overlay-graticule", checked: true }], [{ id: "graticule-spacing", focus: true }], { id: "overlay-graticule", checked: false }, "input#overlay-graticule"],
        ["Contours", [{ id: "overlay-contours", checked: true }], [{ id: "contour-interval", focus: true }], { id: "overlay-contours", checked: false }, "input#overlay-contours"],
        ["Arrows", [{ id: "overlay-vectors", checked: true }], [{ id: "vector-field-v", focus: true }], { id: "overlay-vectors", checked: false }, "input#overlay-vectors"],
        ["Compare", [{ id: "compare-op", value: "a_minus_b" }], [{ id: "compare-field-b", focus: true }], { id: "compare-op", value: "" }, "select#compare-op"],
        ["Range", [{ selector: 'input[name="range-mode"][value="manual"]', checked: true }], [{ id: "range-min", focus: true }], { selector: 'input[name="range-mode"][value="auto"]', checked: true }, "input#range-mode-auto"],
        ["Bounds", [{ selector: 'input[name="bounds-mode"][value="manual"]', checked: true }], [{ id: "bounds-lat-min", focus: true }], { selector: 'input[name="bounds-mode"][value="auto"]', checked: true }, "input#bounds-mode-auto"],
      ];
      for (const [name, on, focus, off, to] of cases) {
        await panel.drive(on);
        const inside = await panel.drive(focus);
        assert.notStrictEqual(inside.focused, to, `${name}: the focus starts inside the group`);
        const after = await panel.drive([off]);
        assert.strictEqual(after.focused, to, `${name}: the focus went to the switch`);
        // Turned on again, the focus stays on the switch.
        const again = await panel.drive(on);
        assert.strictEqual(again.focused, to, `${name}: enabling moved the focus`);
        await panel.drive([off]);
      }
    } finally {
      close();
    }
  });

  test("the colormap note keeps a difference's room only where Compare can be used", async () => {
    let opened = await openPanel(windFile(dir), { type: "decodeGrid", messageIndex: 0 });
    const held = opened.panel.hold((m) => (m.type === "gridReady" || m.type === "gridError") && !m.byTest);
    try {
      const panel = opened.panel;
      assert.strictEqual((await settled(panel)).paletteRoomKept, true, "two messages: Compare, and the room");
      // Nothing drawn: Compare is put away (#1426), and its room with it.
      const asked = panel.received.length;
      await panel.drive([{ id: "reverse-colormap", checked: true }]);
      const render = await waitUntil(() => panel.received.slice(asked).find(isType("rerenderRequest")), "the render Reverse asks for");
      await panel.post({ type: "gridError", seq: render.seq, nothingToDraw: true, error: "nothing to draw: test", byTest: true });
      const state = await settled(panel);
      assert.strictEqual(state.paletteRoomKept, false, "Compare put away, no room");
    } finally {
      await held.release();
      opened.close();
    }
    // A variable to pick: Compare is put away while the pick is awaited
    // (#1237), and the room with it, the colormap row staying.
    const file = fourDimFile(dir);
    const native = loadNative();
    assert.ok(native, "native binding required");
    const air = native.open(fs.readFileSync(file)).variables().find((v) => v.name === "air");
    assert.ok(air, "air is renderable");
    opened = await openPanel(file, { type: "renderVariable", variableIndex: air.index });
    const slice = opened.panel.hold((m) => (m.type === "gridReady" || m.type === "gridError") && !m.byTest);
    try {
      const panel = opened.panel;
      assert.strictEqual((await settled(panel)).paletteRoomKept, true, "a slice panel: Compare, and the room");
      const asked = panel.received.length;
      await panel.drive([{ id: "reverse-colormap", checked: true }]);
      const render = await waitUntil(() => panel.received.slice(asked).find(isType("rerenderRequest")), "the render Reverse asks for");
      await panel.post({ type: "gridError", seq: render.seq, pickVariable: true, error: "air is no longer in the file", byTest: true });
      const state = await settled(panel);
      console.log(`#2685 palette room, pick awaited: ${JSON.stringify({ room: state.paletteRoomKept, ids: state.layout.drawer?.sections.map((x) => x.id) })}`);
      assert.strictEqual(state.paletteRoomKept, false, "a pick awaited: Compare put away, no room");
    } finally {
      await slice.release();
      opened.close();
    }
    // One message: no Field B, so no Compare row and no room for its note.
    const one = path.join(dir, "one.grib2");
    fs.writeFileSync(one, gfsAs(2, 2));
    opened = await openPanel(one, { type: "decodeGrid", messageIndex: 0 });
    try {
      const state = await settled(opened.panel);
      assert.strictEqual(state.paletteRoomKept, false, "no Compare, no room");
      assert.strictEqual(state.paletteNote, null);
    } finally {
      opened.close();
    }
  });

  test("with Arrows off the key's place holds a wordless placeholder, not an empty band (#2674)", async () => {
    const { panel, close } = await openPanel(windFile(dir), { type: "decodeGrid", messageIndex: 0 });
    try {
      for (const w of WIDTHS) {
        await panel.drive([pageWidth(w.px)]);
        let state = await settled(panel);
        assert.ok(state.vectorKeyLine, "the Vectors row is shown");
        assert.deepStrictEqual({ ...state.vectorKeyLine, band: undefined }, { live: "", placeholderShown: true, placeholder: "key —", placeholderAriaHidden: true, band: undefined }, `${w.name}: Arrows off`);
        assert.ok(state.vectorKeyLine.band < 4, `${w.name}: an empty band of ${state.vectorKeyLine.band} px under the row`);
        const from = panel.sent.length;
        await panel.drive([{ id: "overlay-vectors", checked: true }]);
        await panel.waitSent(isType("vectorResult"), from, "the arrows");
        state = await settled(panel);
        assert.ok(state.vectorKeyLine && state.vectorKeyLine.live !== "" && !state.vectorKeyLine.placeholderShown, `${w.name}: the key in words replaces it: ${JSON.stringify(state.vectorKeyLine)}`);
        state = await panel.drive([{ id: "overlay-vectors", checked: false }]);
        assert.ok(state.vectorKeyLine && state.vectorKeyLine.live === "" && state.vectorKeyLine.placeholderShown, `${w.name}: Arrows off again`);
      }
    } finally {
      close();
    }
  });
});
