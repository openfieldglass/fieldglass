// A keyboard and a screen reader reach everything (#1059).
//
// Every action on both pages works without a mouse: each control is a stop
// for the Tab key, has a name a screen reader reads, and shows the theme's
// focus ring when it has the focus. The lines that change as the map is drawn
// or read are announced. The map, a picture, is named for its field and
// summarized in text: its smallest, mean and largest value and where the
// extremes are.
//
// A script cannot press Tab, so the walk is worked out on the page from the
// rules a browser follows (positive tabindex first, a radio group as one
// stop, nothing disabled, hidden or inert), and each stop is focused as Tab
// focuses it. Every test opens a real page through VS Code.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import type { FieldglassEditorProvider } from "../../provider";
import { combinedInUnitsOfA } from "../../compare-views";
import type { FieldSummary } from "../../native";
import { composeMapLabel, composeMapSummary } from "../../webview/render-panel/shared";
import { classicNetcdf, extensionPath, holdCalls, isType, type Msg, openReal, provider, type RealPanel, waitUntil } from "./real-panel";
import { awayAndBackByCtrl1, openAnimated, openFilePage, pageHasFocus, waitFor, waitForRead } from "./themed-panel";
import type { ThemeState } from "./theme-probe";

/** The focused element shows a ring: it matches `:focus-visible`, and its
 *  outline is drawn (#2678). */
function assertRingShown(ring: { focusVisible: boolean; outlineStyle: string; outlineWidth: string } | null, what: string): void {
  assert.ok(ring, `${what}: something has the focus`);
  assert.ok(ring.focusVisible, `${what}: the focus is keyboard-visible: ${JSON.stringify(ring)}`);
  assert.notStrictEqual(ring.outlineStyle, "none", `${what}: its ring is drawn: ${JSON.stringify(ring)}`);
  assert.notStrictEqual(ring.outlineWidth, "0px", `${what}: its ring has a width: ${JSON.stringify(ring)}`);
}

const drawnOrRefused = (m: Msg) => m && (m.type === "gridReady" || m.type === "gridError");

/** The extension's one-message GRIB2 fixture as parameter `number`, with its
 *  §5 reference value set to `reference`, so each copy has its own range. */
function field(number: number, reference: number): Buffer {
  const bytes = fs.readFileSync(path.join(extensionPath(), "src", "test", "fixtures", "regular_latlon_surface.grib2"));
  let at = 16;
  while (at + 5 <= bytes.length && bytes.toString("latin1", at, at + 4) !== "7777") {
    if (bytes[at + 4] === 4) bytes[at + 10] = number;
    if (bytes[at + 4] === 5) bytes.writeFloatBE(reference, at + 11);
    at += bytes.readUInt32BE(at);
  }
  return bytes;
}

type Opened = { panel: RealPanel; dir: string; close: () => Promise<void> };

/** `bytes` saved as `name` and opened in the editor, as a user opens a file. */
async function openFile(p: FieldglassEditorProvider, name: string, bytes: Buffer): Promise<Opened> {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1059-"));
  const file = path.join(dir, name);
  fs.writeFileSync(file, bytes);
  const panel = await openReal(
    p,
    () => vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(file), "fieldglass.viewer"),
    "editor",
  );
  return {
    panel,
    dir,
    close: async () => {
      await vscode.commands.executeCommand("workbench.action.closeAllEditors");
      fs.rmSync(dir, { recursive: true, force: true });
    },
  };
}

/** Every stop of a walk took the focus, has a name, and shows the shared
 *  focus ring in the theme's focus color; and nothing on screen answers only
 *  a pointer. Returns the stops, as `tag#id.class`. */
function assertWalk(state: ThemeState, what: string): string[] {
  const walk = state.walk;
  assert.ok(walk && walk.length > 0, `${what}: the walk reached something`);
  for (const stop of walk) {
    const at = `${what}: ${stop.at}`;
    assert.ok(stop.landed, `${at} takes the focus`);
    assert.notStrictEqual(stop.name, "", `${at} has a name a screen reader reads`);
    assert.strictEqual(stop.ring.style, "solid", `${at} shows a focus ring`);
    assert.strictEqual(stop.ring.width, "2px", `${at}: the ring is 2px`);
    assert.strictEqual(stop.ring.offset, "1px", `${at}: 1px clear of the control`);
    assert.strictEqual(stop.ring.color, state.focusBorder, `${at}: in --vscode-focusBorder`);
  }
  assert.deepStrictEqual(state.pointerOnly, [], `${what}: nothing on screen answers only a pointer`);
  return walk.map((s) => s.at);
}

/** Whether a stop of `stops` matches the `tag#id` or `tag.class` given. */
function reached(stops: string[], want: string): boolean {
  return stops.some((s) => s === want || s.startsWith(want + ".") || (want.includes(".") && s.includes(want.slice(want.indexOf(".")))
    && s.startsWith(want.slice(0, want.indexOf(".")))));
}

/** The lines the page announces as they change. */
const LIVE_LINES = ["status-said", "probe", "contour-status", "vector-status", "overlay-status", "export-status"];

suite("A keyboard and a screen reader reach everything (#1059)", function () {
  this.timeout(180_000);

  teardown(async () => {
    await vscode.commands.executeCommand("workbench.action.closeAllEditors");
  });

  test("Tab reaches every control of the editor's map page, each named and with the focus ring", async () => {
    const p = await provider();
    const opened = await openFile(p, "two.grib2", Buffer.concat([field(0, 270), field(2, 5)]));
    const { panel } = opened;
    try {
      // The editor opens drawing message 0, its first (#2293).
      const drawn = await panel.waitSent(drawnOrRefused, 0, "message 0 drawn");
      assert.strictEqual(drawn.type, "gridReady", `${drawn.error ?? ""}`);
      // A warped map, which has the zoom buttons and the bounds; then the
      // fields that show only while their toggle is on.
      const warped = panel.sent.length;
      await panel.drive([{ id: "picker-projection", value: "equirectangular" }]);
      await panel.waitSent(isType("gridReady"), warped, "the warped map");
      await panel.drive([
        { id: "overlay-graticule", checked: true },
        { id: "overlay-contours", checked: true },
        { selector: 'input[name="range-mode"][value="manual"]', checked: true },
        { selector: 'input[name="bounds-mode"][value="manual"]', checked: true },
      ]);
      await pageHasFocus(async () => (await panel.theme({})).docHasFocus, () => panel.takeFocus(), "the editor");
      const state = await panel.theme({ walk: true, openAll: true });
      const stops = assertWalk(state, "the editor's map page");
      for (const want of [
        "button#inventory-toggle",
        "button.inv-draw",
        "summary",
        "button#drawer-toggle",
        "button#open-new-panel",
        "button#export-png",
        "button#export-csv",
        "button#copy-view",
        "button#save-view",
        "select#picker-colormap",
        "input#range-min",
        "input#range-max",
        "select#picker-projection",
        "button#zoom-in",
        "button#zoom-out",
        "button#zoom-reset",
        "input#overlay-coastlines",
        "input#color-coastline",
        "input#width-coastline",
        "input#graticule-spacing",
        "input#contour-interval",
        "select#compare-op",
        "input#zonal-toggle",
      ]) {
        assert.ok(reached(stops, want), `Tab reaches ${want}: ${stops.join(" ")}`);
      }
      // Both rows of the list, as buttons.
      assert.strictEqual(stops.filter((s) => s.startsWith("button.inv-draw")).length, 2, stops.join(" "));
    } finally {
      await opened.close();
    }
  });

  test("Tab reaches a slice panel's steppers, slider and playback buttons, each named and with the focus ring", async () => {
    const opened = await openAnimated();
    try {
      const { panel } = opened;
      await pageHasFocus(async () => (await panel.theme({})).docHasFocus, () => panel.takeFocus(), "the slice panel");
      const state = await panel.theme({ walk: true, openAll: true });
      const stops = assertWalk(state, "the slice panel");
      for (const want of [
        "select#slice-variable",
        "select#slice-y",
        "select#slice-x",
        "input.slice-slider",
        "select#animate-dim",
        "button#anim-first",
        "button#anim-back",
        "button#anim-play",
        "button#anim-forward",
        "button#anim-last",
        "select#anim-speed",
        "input#anim-loop",
      ]) {
        assert.ok(reached(stops, want), `Tab reaches ${want}: ${stops.join(" ")}`);
      }
    } finally {
      opened.close();
    }
  });

  test("the file page: every control a stop with a name and the focus ring, and a table too wide for it scrolls by keyboard", async () => {
    const page = await openFilePage();
    try {
      await pageHasFocus(
        async () => (await page.theme({})).docHasFocus,
        () => void vscode.commands.executeCommand("workbench.action.focusActiveEditorGroup"),
        "the file page",
      );
      // Wide enough for its tables: no box takes the focus.
      let state = await page.theme({ walk: true, bodyWidth: "4000px" });
      assert.ok(!(state.walk ?? []).some((s) => s.at.startsWith("div.table-scroll")), "a table that fits is no stop");
      // Narrow: the messages table scrolls sideways, and its box is a stop
      // named for its heading.
      state = await page.theme({ walk: true, openAll: true, bodyWidth: "320px" });
      const stops = assertWalk(state, "the file page");
      const box = (state.walk ?? []).find((s) => s.at.startsWith("div.table-scroll"));
      assert.ok(box, `the table's box is a stop: ${stops.join(" ")}`);
      assert.match(box.name, /scrolls sideways$/);
      // Widened while the box has the focus: it keeps the focus and its
      // stop, rather than dropping the focus onto the page, until the
      // focus leaves.
      await page.theme({ focus: "div.table-scroll" });
      const box2 = { box: "div.table-scroll" };
      state = await page.theme({ bodyWidth: "4000px", dom: box2 });
      assert.strictEqual(state.focused, "div", "the focus stays on the box");
      assert.strictEqual(state.dom?.box?.attrs.tabindex, "0", "which stays a stop while it has the focus");
      state = await page.theme({ blur: true, dom: box2 });
      assert.strictEqual(state.dom?.box?.attrs.tabindex, undefined, "and gives the stop up once the focus leaves");
      // Wide again: it gives the stop up.
      state = await page.theme({ walk: true, bodyWidth: "" });
      state = await page.theme({ walk: true, bodyWidth: "4000px" });
      assert.ok(!(state.walk ?? []).some((s) => s.at.startsWith("div.table-scroll")), "and gives it up when it fits again");
    } finally {
      await page.close();
    }
  });

  test("a row of the list is a button Enter presses: the page leaves Enter alone, and the press draws the row", async () => {
    const p = await provider();
    const opened = await openFile(p, "enter.grib2", Buffer.concat([field(0, 270), field(2, 5)]));
    const { panel } = opened;
    try {
      await panel.waitSent(drawnOrRefused, 0, "the first answer");
      const row = '#inventory button.inv-draw[data-message-index="1"]';
      const html = panel.html();
      assert.match(html, /<button type="button" class="inv-draw" data-message-index="1"/, "the row is a native button");
      const state = await panel.drive([{ selector: row, focus: true }, { selector: row, key: "Enter" }]);
      assert.strictEqual(state.toolbar.keyPrevented, false, "the page does not cancel Enter, so the browser presses the button");
      assert.strictEqual(state.inventory?.focusedRow, "1");
      // The press Enter makes, which a script's key event does not.
      const from = panel.sent.length;
      await panel.drive([{ selector: row, click: true }]);
      const drawn = await panel.waitSent(drawnOrRefused, from, "message 1 drawn");
      assert.strictEqual(drawn.type, "gridReady", `${drawn.error ?? ""}`);
      assert.strictEqual(drawn.messageIndex, 1);
      const after = await panel.drive([]);
      assert.strictEqual(after.inventory?.focusedRow, "1", "the focus stays on the row");
      assert.strictEqual(after.inventory?.rows[1].current, true, "and the row is marked as drawn");
    } finally {
      await opened.close();
    }
  });

  test("Ctrl+1 gives the drawn row the focus back with its ring, whatever the pointer did last (#2678)", async () => {
    const p = await provider();
    const opened = await openFile(p, "ctrl1.grib2", Buffer.concat([field(0, 270), field(2, 5)]));
    const { panel } = opened;
    try {
      await panel.waitSent(drawnOrRefused, 0, "the first answer");
      const row = '#inventory button.inv-draw[data-message-index="1"]';
      const from = panel.sent.length;
      await panel.drive([{ selector: row, click: true }]);
      await panel.waitSent(drawnOrRefused, from, "message 1 drawn");
      // The row as a click leaves it: focused, and no ring, as the browser
      // keeps the ring for the keyboard.
      let s = await panel.drive([{ selector: row, pointerFocus: true }]);
      assert.strictEqual(s.inventory?.focusedRow, "1");
      assert.strictEqual(s.inventory?.rows[1].current, true, "the row is the one drawn");
      const calls = s.focusCalls.length;
      await awayAndBackByCtrl1(async () => (await panel.drive([])).docHasFocus, "the map page");
      s = await waitFor(panel, (x) => x.inventory?.focusedRow === "1", "the focus back on the drawn row");
      assertRingShown(s.focusRing, "the drawn row after Ctrl+1");
      // After a real click the browser shows no ring for a script's focus
      // unless the script asks for it. A test can't click, so it holds that
      // the page, giving the row its focus back, asked.
      const back = s.focusCalls.slice(calls).filter((c) => c.inventoryRow === "1");
      assert.ok(back.length > 0, `the page gave the row its focus back: ${JSON.stringify(s.focusCalls.slice(calls))}`);
      assert.ok(back.every((c) => c.focusVisible), `and asked for the ring: ${JSON.stringify(back)}`);
    } finally {
      await opened.close();
    }
  });

  test("Ctrl+1 gives the file page's focus back with its ring (#2678)", async () => {
    const page = await openFilePage();
    try {
      const has = async () => (await page.theme({})).docHasFocus;
      await pageHasFocus(has, () => void vscode.commands.executeCommand("workbench.action.focusActiveEditorGroup"), "the file page");
      // Narrow, so the messages table's box scrolls sideways and is a stop.
      let s = await page.theme({ bodyWidth: "320px", pointerFocus: "div.table-scroll" });
      assert.strictEqual(s.focused, "div");
      await awayAndBackByCtrl1(has, "the file page");
      s = await waitForRead(() => page.theme({}), (x) => x.focused === "div", "the focus back on the table's box");
      assertRingShown(s.focusRing, "the file page's table box after Ctrl+1");
    } finally {
      await page.close();
    }
  });

  test("the status and readout lines are announced, and the drawer is no toolbar", async () => {
    const p = await provider();
    const opened = await openFile(p, "live.grib2", field(0, 270));
    const { panel } = opened;
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      const dom = Object.fromEntries(LIVE_LINES.map((id) => [id, `#${id}`]));
      const state = await panel.theme({ dom: { ...dom, status: "#status", toolbar: '[role="toolbar"]', drawer: "#drawer-body" } });
      for (const id of LIVE_LINES) {
        assert.strictEqual(state.dom[id]?.attrs["aria-live"], "polite", `#${id} is announced as it changes`);
      }
      // The visible status line also says "Rendering…" and each frame of
      // playback; a screen reader hears #status-said, its settled line.
      assert.strictEqual(state.dom.status?.attrs["aria-live"], undefined, "#status itself is not read out on every change");
      assert.strictEqual(state.dom.toolbar, null, "no toolbar: the drawer's fields are each a Tab stop");
      assert.strictEqual(state.dom.drawer?.attrs.role, undefined);
    } finally {
      await opened.close();
    }
  });

  test("a screen reader hears the settled status line once: never Rendering…, and not each frame of playback", async function () {
    this.timeout(90_000);
    const { panel, close } = await openAnimated();
    try {
      const heard = new Set<string>();
      const look = async () => {
        const state = await panel.drive([]);
        if (state.toolbar.liveSaid) heard.add(state.toolbar.liveSaid);
        return state;
      };
      // The first map, said once it has settled.
      let state = await look();
      for (const until = Date.now() + 10_000; state.toolbar.liveSaid !== state.status && Date.now() < until;) state = await look();
      assert.strictEqual(state.toolbar.liveSaid, state.status, "the first map's line is said");
      const before = state.toolbar.liveWrites;
      // Play through three frames, each with a line of its own, slowly
      // enough (one each two seconds) that each would settle on its own.
      await panel.drive([{ id: "anim-speed", value: "0.5" }]);
      const from = panel.sent.length;
      await panel.drive([{ id: "anim-play", click: true }]);
      const lines = new Set<string>();
      for (const until = Date.now() + 20_000; panel.sent.slice(from).filter(isType("gridReady")).length < 3 && Date.now() < until;) {
        state = await look();
        lines.add(state.status);
        assert.strictEqual(state.toolbar.liveWrites, before, `nothing is said while playing; status reads ${state.status}`);
      }
      assert.ok(panel.sent.slice(from).filter(isType("gridReady")).length >= 3, "three frames drawn");
      assert.ok(lines.size > 1, `the frames' lines differ, so a line per frame would be heard: ${[...lines].join(" | ")}`);
      // Paused: the line it stopped on is said, once.
      await panel.drive([{ id: "anim-play", click: true }]);
      for (const until = Date.now() + 10_000; Date.now() < until;) {
        state = await look();
        if (state.toolbar.liveSaid === state.status && state.toolbar.liveWrites > before) break;
      }
      await new Promise((r) => setTimeout(r, 1_500));
      state = await look();
      assert.strictEqual(state.toolbar.liveSaid, state.status, "the line playback stopped on is said");
      assert.ok(state.toolbar.liveWrites <= before + 1, `said once, not ${state.toolbar.liveWrites - before} times`);
      assert.ok(![...heard].some((t) => /Rendering/.test(t)), `"Rendering…" is never said: ${[...heard].join(" | ")}`);
    } finally {
      close();
    }
  });

  test("the map is named for its field and summarized in text: minimum, mean, maximum and where the extremes are", async () => {
    const p = await provider();
    // 3 latitudes by 4 longitudes, 270 K everywhere but a 250 K minimum at
    // 10°N 90°E and a 300 K maximum at 10°S 90°W (longitude 270).
    const t = Array.from({ length: 12 }, () => 270);
    t[2 * 4 + 1] = 250;
    t[0 * 4 + 3] = 300;
    const opened = await openFile(
      p,
      "extremes.nc",
      classicNetcdf(
        [["lat", 3], ["lon", 4]],
        [
          { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: [-10, 0, 10] },
          { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: [0, 90, 180, 270] },
          { name: "t", dims: ["lat", "lon"], attrs: { units: "K" }, values: t },
        ],
      ),
    );
    const { panel } = opened;
    try {
      const drawn = await panel.waitSent(drawnOrRefused, 0, "the first answer");
      assert.strictEqual(drawn.type, "gridReady", `${drawn.error ?? ""}`);
      const state = await panel.theme({ dom: { canvas: "#canvas", summary: "#map-summary", overlay: "#overlay" } });
      const canvas = state.dom.canvas;
      assert.ok(canvas, "the map's canvas");
      assert.strictEqual(canvas.attrs.role, "img");
      assert.strictEqual(canvas.attrs["aria-label"], `Map of ${drawn.titleLine}`);
      assert.strictEqual(canvas.attrs["aria-describedby"], "map-summary");
      // The summary is a sibling, not the canvas's content, which role="img"
      // makes presentational; it is hidden from the eye.
      assert.strictEqual(canvas.text, "", "nothing inside the canvas");
      assert.match(state.dom.summary?.attrs.class ?? "", /\bvisually-hidden\b/);
      assert.strictEqual(
        state.dom.summary?.text,
        "Minimum 250.00 K at 10.00°N, 90.00°E. Mean 270.83 K, over 12 grid points weighted alike. "
          + "Maximum 300.00 K at 10.00°S, 90.00°W.",
      );
      assert.strictEqual(state.dom.overlay?.attrs["aria-hidden"], "true", "the overlay is the same picture");
      // A zoom draws a window of the field; the summary is the whole field's.
      const warped = panel.sent.length;
      await panel.drive([{ id: "picker-projection", value: "equirectangular" }]);
      await panel.waitSent(isType("gridReady"), warped, "the warped map");
      const zoomed = panel.sent.length;
      await panel.drive([{ id: "zoom-in", click: true }]);
      await panel.waitSent(isType("gridReady"), zoomed, "the zoomed map");
      const after = await panel.theme({ dom: { summary: "#map-summary" } });
      assert.strictEqual(after.dom.summary?.text, state.dom.summary?.text, "zooming changes nothing said of the field");
    } finally {
      await opened.close();
    }
  });

  test("a map with nothing drawn says so, and the summary follows the field the list draws", async () => {
    const p = await provider();
    // Temperature and potential temperature in K, and a lapse rate in K m-1.
    // The first field's draw on open (#2293) is held, so nothing is drawn yet.
    const hold = holdCalls(p, ["renderGrid"]);
    const opened = await openFile(p, "pick.grib2", Buffer.concat([field(0, 270), field(2, 5), field(8, 1)]));
    const { panel } = opened;
    try {
      await waitUntil(() => (hold.held() >= 1 ? true : undefined), "the first field's draw held");
      let state = await panel.theme({ dom: { canvas: "#canvas", summary: "#map-summary" } });
      assert.strictEqual(state.dom.canvas?.attrs["aria-label"], "Map: nothing drawn");
      assert.strictEqual(state.dom.summary?.text, "");
      const from = panel.sent.length;
      await panel.drive([{ selector: '#inventory button.inv-draw[data-message-index="1"]', click: true }]);
      await waitUntil(() => (hold.held() >= 2 ? true : undefined), "message 1's draw asked for");
      hold.release();
      const drawn = await panel.waitSent((m: Msg) => drawnOrRefused(m) && m.canceled !== true, from, "message 1 drawn");
      assert.strictEqual(drawn.type, "gridReady", `${drawn.error ?? ""}`);
      state = await panel.theme({ dom: { canvas: "#canvas", summary: "#map-summary" } });
      assert.strictEqual(state.dom.canvas?.attrs["aria-label"], `Map of ${drawn.titleLine}`);
      const s = drawn.summary;
      assert.ok(s, "the answer carries the field's summary");
      // Rust's summary agrees with the values the file decodes to.
      const native = (await import("../../native")).loadNative();
      assert.ok(native, "native binding required");
      const handle = native.open(fs.readFileSync(path.join(opened.dir, "pick.grib2")));
      const grid = handle.decode(1);
      const present: number[] = [];
      for (let k = 0; k < grid.values.length; k++) if (grid.mask[k] && Number.isFinite(grid.values[k])) present.push(grid.values[k]);
      handle.close();
      assert.strictEqual(s.count, present.length);
      assert.strictEqual(s.min, Math.min(...present));
      assert.strictEqual(s.max, Math.max(...present));
      const mean = present.reduce((a, v) => a + v, 0) / present.length;
      assert.ok(Math.abs(s.mean - mean) <= 1e-9 * Math.max(1, Math.abs(mean)), `${s.mean} against ${mean}`);
      assert.match(state.dom.summary?.text ?? "", /^Minimum .* at .*\. Mean .*, over [\d,]+ grid points weighted alike\. Maximum .* at .*\.$/);
      assert.match(state.dom.summary?.text ?? "", / K at /, "a single field's figures carry its units");
      // A difference of two fields in kelvin is in kelvin.
      const compared = panel.sent.length;
      await panel.drive([{ id: "compare-op", value: "a_minus_b" }, { id: "compare-field-b", value: 0 }]);
      await panel.waitSent((m: Msg) => m.type === "gridReady" && m.compare?.messageIndexB === 0, compared, "the difference");
      state = await panel.theme({ dom: { summary: "#map-summary" } });
      const diff = state.dom.summary?.text ?? "";
      assert.match(diff, /^All [\d,]+ grid points with a value are \u2212?[\d.]+ K\.$/, `the difference keeps the shared units: ${diff}`);
      // Less a field in another unit, it is in none: a difference converts
      // nothing.
      const other = panel.sent.length;
      await panel.drive([{ id: "compare-field-b", value: 2 }]);
      await panel.waitSent((m: Msg) => m.type === "gridReady" && m.compare?.messageIndexB === 2, other, "the difference in two units");
      const mixed = (await panel.theme({ dom: { summary: "#map-summary" } })).dom.summary?.text ?? "";
      assert.match(mixed, /^All [\d,]+ grid points with a value are \u2212?[\d.]+\.$/, `K less K m-1 is said in no unit: ${mixed}`);
    } finally {
      hold.release();
      await opened.close();
    }
  });

  test("the map's text: ties name their count, a point the grid places nowhere names its cell, one value everywhere says so", () => {
    const at = (gridI: number, gridJ: number, lat: number | null, lon: number | null) => ({ gridI, gridJ, lat, lon });
    const summary = (over: Partial<FieldSummary>): FieldSummary => ({
      count: 1500,
      min: -3.25,
      mean: 1.5,
      max: 12,
      minAt: at(3, 4, -45.5, -120.25),
      minCount: 1,
      maxAt: at(0, 0, 60, 0),
      maxCount: 1,
      ...over,
    });
    assert.strictEqual(
      composeMapSummary(summary({}), "m s-1"),
      "Minimum \u22123.2500 m s-1 at 45.50°S, 120.25°W. Mean 1.5000 m s-1, over 1,500 grid points weighted alike. "
        + "Maximum 12.000 m s-1 at 60.00°N, 0.00°E.",
    );
    // Several points share the maximum; the grid places no point.
    assert.strictEqual(
      composeMapSummary(summary({ maxCount: 3, maxAt: at(7, 2, null, null), minAt: at(1, 1, null, null) }), "1", true),
      "Minimum \u22123.25 at grid cell 1, 1. Mean 1.5, over 1,500 grid points weighted alike. "
        + "Maximum 12 at 3 grid points, the first at grid cell 7, 2.",
    );
    assert.strictEqual(composeMapSummary(summary({ min: 0, max: 0, mean: 0, count: 1 }), "mm"), "Its one grid point with a value is 0.0000 mm.");
    assert.strictEqual(composeMapSummary(summary({ min: 2, max: 2, mean: 2, count: 1500 }), "K", true), "All 1,500 grid points with a value are 2 K.");
    assert.strictEqual(composeMapSummary(null, "K"), "No grid point has a value.");
    // Whose units a combined map's figures are in.
    assert.strictEqual(combinedInUnitsOfA("a_minus_b", "K", "kelvin"), true, "one unit however spelled");
    assert.strictEqual(combinedInUnitsOfA("a_minus_b", "degC", "degree_C"), true);
    assert.strictEqual(combinedInUnitsOfA("a_minus_b", "K", "Pa"), false);
    assert.strictEqual(combinedInUnitsOfA("a_minus_b", "K", null), false, "unknown is not the same");
    assert.strictEqual(combinedInUnitsOfA("mean", "K", "K"), true);
    assert.strictEqual(combinedInUnitsOfA("ratio", "K", "K"), false, "a ratio has none");
    assert.strictEqual(composeMapLabel("2 m temperature"), "Map of 2 m temperature");
    assert.strictEqual(composeMapLabel("t", "A \u2212 B"), "Map of t, A \u2212 B");
    assert.strictEqual(composeMapLabel("t", "", true), "Cross-section of t");
    assert.strictEqual(composeMapLabel(null), "Map: nothing drawn");
  });
});
