// The map-first render panel (#1054).
//
// The map and its color bar come first, under a header of fixed height; the
// status lines, the readout and the plots come after the map; and the controls
// sit in a drawer on the right, a sheet under everything else when the panel
// is narrow. The drawer's sections are Data, Color, Projection, Overlays,
// Compare and Animate. The page saves whether the drawer is open, which
// sections were closed and which was used last, and opens the drawer on that
// one again.
//
// Before this, the canvas came after about ten toolbar rows and the line plot
// opened above it, so the map moved under the pointer when a plot opened or a
// control changed (20 to 46 px in the manual pass of 2026-11-04).
//
// Driven through the real panel: the controls are set as a user sets them, and
// the boxes are the page's own layout.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";

import { loadNative } from "../../native";
import { DRAWER_SECTIONS } from "../../render-panel";
import {
  answerToRender,
  marked,
  extensionPath,
  goneMessagePanel,
  isType,
  openEditor,
  openReal,
  type PageState,
  provider,
  type RealPanel,
} from "./real-panel";

function fixture(name: string): string {
  return path.join(extensionPath(), "src", "test", "fixtures", name);
}

type Opened = { panel: RealPanel; close: () => void };

/** A slice panel on `netcdf4_dimscale.nc`'s `temperature`, time × lat × lon. */
async function slicePanel(): Promise<Opened> {
  const p = await provider();
  const file = fixture("netcdf4_dimscale.nc");
  const native = loadNative();
  assert.ok(native, "native binding required");
  const temperature = native.open(fs.readFileSync(file)).variables().find((v) => v.name === "temperature");
  assert.ok(temperature, "the fixture has temperature");
  const editor = await openEditor(p, file);
  const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: temperature.index }));
  await panel.waitSent(isType("gridReady"), 0, "the first render");
  return {
    panel,
    close: () => {
      panel.dispose();
      editor.close();
    },
  };
}

/** A GRIB panel on the first message of `file`. */
async function gribPanel(file: string): Promise<Opened> {
  const p = await provider();
  const editor = await openEditor(p, fixture(file));
  const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
  await panel.waitSent(isType("gridReady"), 0, "the first render");
  return {
    panel,
    close: () => {
      panel.dispose();
      editor.close();
    },
  };
}

/** The page once what it was sent has been handled and laid out. */
async function settled(panel: RealPanel): Promise<PageState> {
  await panel.pageTimer(60);
  return panel.drive([]);
}

/** Set `actions`, wait for the answer they ask for (`true` for a render, or
 *  the answer's type), and read the page. */
async function change(
  panel: RealPanel,
  actions: Parameters<RealPanel["drive"]>[0],
  answer: boolean | string,
): Promise<PageState> {
  const from = panel.sent.length;
  await panel.drive(actions);
  if (answer !== false) {
    const type = answer === true ? "gridReady" : answer;
    await panel.waitSent(isType(type), from, `the ${type} after ${JSON.stringify(actions)}`);
  }
  return settled(panel);
}

const near = (a: number, b: number) => Math.abs(a - b) < 0.5;

/** The map's top and left are where they were. */
function assertMapStays(state: PageState, before: PageState, what: string): void {
  assert.ok(
    near(state.image.top, before.image.top) && near(state.image.left, before.image.left),
    `${what}: the map moved from (${before.image.left}, ${before.image.top}) to (${state.image.left}, ${state.image.top})`,
  );
  assert.strictEqual(state.layout.scrollY, before.layout.scrollY, `${what}: the page did not scroll`);
}

const sectionIds = (state: PageState, which: (s: { open: boolean; shown: boolean }) => boolean) =>
  (state.layout.drawer?.sections ?? []).filter(which).map((s) => s.id);

/** The header's pieces, the only things on screen above the map. */
const HEADER_IDS = ["panel-header", "breadcrumb", "format-badge", "crumbs", "title-line", "projection-summary", "unavailable"];

suite("Map-first render panel (#1054)", () => {
  test("the map comes first: only the header is above it, and it is on screen without scrolling", async function () {
    this.timeout(120_000);
    for (const open of [slicePanel, () => gribPanel("cmc_wind_300_2010052400_p012.grib")]) {
      const { panel, close } = await open();
      try {
        const state = await settled(panel);
        const above = state.layout.aboveMap.filter((id) => !HEADER_IDS.includes(id));
        assert.deepStrictEqual(above, [], "nothing but the header comes before the map");
        assert.ok(state.layout.renderArea && state.layout.status, "the map and the status line are shown");
        assert.ok(state.layout.status.top >= state.layout.renderArea.bottom - 0.5, "the status line is under the map");
        assert.strictEqual(state.layout.scrollY, 0, "the page is at its top");
        assert.ok(state.image.top >= 0 && state.image.bottom <= state.viewportHeight,
          `the whole map is in the window: ${JSON.stringify(state.image)} in ${state.viewportHeight}`);
        // Wide enough here for the drawer beside the map.
        const drawer = state.layout.drawer;
        assert.ok(drawer, "the page has a drawer");
        assert.ok(drawer.box.left >= state.layout.renderArea.right - 0.5, "the drawer is right of the map");
        assert.strictEqual(drawer.expanded, "true", "the drawer starts open");
        assert.ok(drawer.bodyShown, "with the controls on screen");
      } finally {
        close();
      }
    }
  });

  test("the drawer's sections are Data, Color, Projection, Overlays, Compare and Animate, and an empty one is not drawn", async function () {
    this.timeout(120_000);
    assert.deepStrictEqual(DRAWER_SECTIONS.map((s) => s.label), ["Data", "Color", "Projection", "Overlays", "Compare", "Animate"]);
    const slice = await slicePanel();
    try {
      const state = await settled(slice.panel);
      assert.deepStrictEqual(
        state.layout.drawer?.sections.map((s) => [s.id, s.label]),
        DRAWER_SECTIONS.map((s) => [s.id, s.label]),
        "a slice panel has every section, in order",
      );
      assert.deepStrictEqual(sectionIds(state, (s) => s.shown && s.open), DRAWER_SECTIONS.map((s) => s.id), "all shown, open");
    } finally {
      slice.close();
    }
    // A GRIB panel has no variable, axes or steppers, and no Animate row; the
    // Data section holds only the message picker of a changed file, hidden.
    const grib = await gribPanel("regular_latlon_surface.grib2");
    try {
      const state = await settled(grib.panel);
      const shown = sectionIds(state, (s) => s.shown);
      assert.ok(!shown.includes("data"), `no Data section: ${shown}`);
      assert.ok(!shown.includes("animate"), `no Animate section: ${shown}`);
      assert.ok(shown.includes("color") && shown.includes("projection") && shown.includes("overlays"), `${shown}`);
      assert.strictEqual(shown.includes("compare"), grib.panel.html().includes('id="compare-fieldset"'),
        "Compare shows when the file has a second message to compare");
    } finally {
      grib.close();
    }
  });

  test("no control change, readout or plot moves the map", async function () {
    this.timeout(180_000);
    const { panel, close } = await slicePanel();
    try {
      const first = await settled(panel);
      const steps: Array<[string, Parameters<RealPanel["drive"]>[0], boolean | string]> = [
        ["Color Range Manual", [{ selector: 'input[name="range-mode"][value="manual"]', checked: true }], false],
        ["Color Range Auto", [{ selector: 'input[name="range-mode"][value="auto"]', checked: true }], true],
        ["a colormap", [{ id: "picker-colormap", value: "plasma" }], true],
        ["Mollweide", [{ id: "picker-projection", value: "mollweide" }], true],
        ["Coastlines and Graticule", [{ id: "overlay-coastlines", checked: true }, { id: "overlay-graticule", checked: true }], false],
        ["Contours", [{ id: "overlay-contours", checked: true }], "contourReady"],
        ["Compare", [{ id: "compare-op", value: "a_minus_b" }], true],
        ["Compare off", [{ id: "compare-op", value: "" }], true],
        ["Bounds Manual", [{ selector: 'input[name="bounds-mode"][value="manual"]', checked: true }], false],
        ["the source view", [{ id: "picker-projection", value: "source" }], true],
      ];
      let before = first;
      for (const [what, actions, renders] of steps) {
        const state = await change(panel, actions, renders);
        assertMapStays(state, first, what);
        before = state;
      }
      // A step along time, with the stepper's own number field.
      assert.ok((before.steppers?.main.length ?? 0) > 0, "the panel has a stepper");
      const stepped = await change(panel, [{ selector: '#slice-dims input[type="number"]', value: 1 }], true);
      assertMapStays(stepped, first, "a step along time");
      // A readout, the line plot through it, and the zonal average.
      await panel.drive([{ id: "line-toggle", checked: true }]);
      const from = panel.sent.length;
      await panel.probe();
      await panel.waitSent(isType("probeResult"), from, "the readout");
      await panel.waitSent(isType("lineResult"), from, "the line");
      const plotted = await settled(panel);
      assert.ok(plotted.layout.linePanel, "the line plot is open");
      assert.ok(plotted.layout.renderArea && plotted.layout.linePanel.top >= plotted.layout.renderArea.bottom - 0.5,
        "the line plot opens under the map");
      assert.ok(plotted.probe.trim() !== "", "the readout shows");
      assertMapStays(plotted, first, "a readout and its line plot");
      const zonal = await change(panel, [{ id: "zonal-toggle", checked: true }], false);
      assertMapStays(zonal, first, "the zonal average");
      // The drawer's own controls move nothing up or down either.
      const shut = await change(panel, [{ id: "drawer-toggle", click: true }], false);
      assertMapStays(shut, first, "the drawer closed");
      const reopened = await change(panel, [{ id: "drawer-toggle", click: true }], false);
      assertMapStays(reopened, first, "the drawer opened");
      const folded = await change(panel, [{ selector: "#section-color > summary", click: true }], false);
      assertMapStays(folded, first, "a section closed");
    } finally {
      close();
    }
  });

  test("the map opens at the same place whatever the header says, and the Not available list opens over it", async function () {
    // The manual pass of 2026-11-04 saw the map jump 20 to 46 px as a render
    // opened: the lines above it filled in and wrapped. The header holds one
    // height, so every panel puts the map at the same place, with the
    // "Not available" line or without it.
    this.timeout(180_000);
    const tops: Array<{ what: string; top: number; line: boolean }> = [];
    let withLine: Opened | null = null;
    try {
      for (const [what, open] of [
        ["a slice panel", slicePanel],
        ["a GRIB2 lat/lon message", () => gribPanel("regular_latlon_surface.grib2")],
        ["a GRIB1 polar message", () => gribPanel("cmc_wind_300_2010052400_p012.grib")],
      ] as const) {
        const opened = await open();
        const state = await settled(opened.panel);
        const line = !!state.unavailable && state.unavailable.display !== "none";
        tops.push({ what, top: state.image.top, line });
        if (line && withLine === null) withLine = opened;
        else opened.close();
      }
      assert.ok(tops.some((t) => t.line) && tops.some((t) => !t.line), `one panel with the line, one without: ${JSON.stringify(tops)}`);
      for (const t of tops) {
        assert.ok(near(t.top, tops[0].top), `the map's top: ${JSON.stringify(tops)}`);
      }
      // Opened, the list of what is not available covers the map's top
      // rather than push it down.
      assert.ok(withLine, "a panel with the line");
      const before = await settled(withLine.panel);
      const opened = await change(withLine.panel, [{ selector: "#unavailable > summary", click: true }], false);
      assert.strictEqual(opened.unavailable?.open, true, "the list is open");
      assertMapStays(opened, before, "the Not available list opened");
    } finally {
      withLine?.close();
    }
  });

  test("the drawer toggles, gives the map its room, and is kept as it was left", async function () {
    this.timeout(120_000);
    const { panel, close } = await slicePanel();
    try {
      const open = await settled(panel);
      const shut = await change(panel, [{ id: "drawer-toggle", click: true }], false);
      const drawer = shut.layout.drawer;
      assert.ok(drawer, "the page has a drawer");
      assert.strictEqual(drawer.expanded, "false", "the toggle says the drawer is closed");
      assert.strictEqual(drawer.toggleTitle, "Show the controls");
      assert.ok(!drawer.bodyShown, "the controls are put away");
      assert.ok(shut.layout.renderArea && open.layout.renderArea, "the map is on screen");
      assert.ok(shut.layout.renderArea.right > open.layout.renderArea.right + 50, "the map takes the drawer's room");
      assert.deepStrictEqual(shut.layout.saved, { open: false, closed: [], last: null }, "saved closed");
      // Shown again from its HTML, the page keeps the drawer closed.
      const shown = marked(panel);
      await panel.hideShow();
      // Not the first render's answer, which is still in `sent` (#2353).
      assert.strictEqual((await answerToRender(panel, shown, "the render after the show")).type, "gridReady");
      const back = await settled(panel);
      assert.strictEqual(back.layout.drawer?.expanded, "false", "still closed after a hide and show");
      assert.ok(!back.layout.drawer?.bodyShown, "with the controls put away");
      const reopened = await change(panel, [{ id: "drawer-toggle", click: true }], false);
      assert.strictEqual(reopened.layout.drawer?.expanded, "true");
      assert.strictEqual(reopened.layout.drawer?.toggleTitle, "Hide the controls");
      assert.ok(reopened.layout.drawer?.bodyShown, "the controls are back");
      assert.strictEqual(reopened.layout.saved?.open, true, "saved open");
    } finally {
      close();
    }
  });

  test("sections are kept as closed, and the drawer reopens on the section last used", async function () {
    this.timeout(120_000);
    const { panel, close } = await slicePanel();
    try {
      // Overlays closed; a colormap picked makes Color the section last used.
      await change(panel, [{ selector: "#section-overlays > summary", click: true }], false);
      const used = await change(panel, [{ id: "picker-colormap", value: "plasma" }], true);
      assert.deepStrictEqual(used.layout.saved, { open: true, closed: ["overlays"], last: "color" });
      // The selections and the drawer are saved together.
      assert.ok(used.layout.savedKeys.includes("colormap") && used.layout.savedKeys.includes("drawer"), `${used.layout.savedKeys}`);
      await panel.hideShow();
      const back = await settled(panel);
      assert.deepStrictEqual(sectionIds(back, (s) => s.shown && !s.open), ["overlays"], "Overlays is still closed");
      assert.deepStrictEqual(back.layout.saved, { open: true, closed: ["overlays"], last: "color" });
      assert.strictEqual((await panel.controls())["picker-colormap"], "plasma", "and the colormap is kept");
      // The drawer closed and opened opens on Color, the section last used,
      // and leaves Overlays closed.
      await change(panel, [{ id: "drawer-toggle", click: true }], false);
      const reopened = await change(panel, [{ id: "drawer-toggle", click: true }], false);
      assert.deepStrictEqual(sectionIds(reopened, (s) => s.shown && !s.open), ["overlays"], "Color is open");
      assert.deepStrictEqual(reopened.layout.saved, { open: true, closed: ["overlays"], last: "color" });
      // Closing the section last used means the user is done with it: it is
      // no longer the one the drawer reopens on, and stays closed.
      const folded = await change(panel, [{ selector: "#section-color > summary", click: true }], false);
      assert.deepStrictEqual(sectionIds(folded, (s) => s.shown && !s.open).sort(), ["color", "overlays"]);
      assert.deepStrictEqual(folded.layout.saved, { open: true, closed: ["overlays", "color"], last: null });
      await change(panel, [{ id: "drawer-toggle", click: true }], false);
      const again = await change(panel, [{ id: "drawer-toggle", click: true }], false);
      assert.deepStrictEqual(sectionIds(again, (s) => s.shown && !s.open).sort(), ["color", "overlays"], "Color stays closed");
      // Opening a section makes it the one last used, and a page written
      // again (an imported colormap rewrites every panel) keeps all of it.
      await change(panel, [{ selector: "#section-overlays > summary", click: true }], false);
      const from = panel.sent.length;
      panel.rebuild();
      await panel.waitSent(isType("gridReady"), from, "the render after the rebuild");
      const rebuilt = await settled(panel);
      assert.deepStrictEqual(rebuilt.layout.saved, { open: true, closed: ["color"], last: "overlays" });
      assert.deepStrictEqual(sectionIds(rebuilt, (s) => s.shown && !s.open), ["color"], "every section open but Color");
    } finally {
      close();
    }
  });

  test("a narrow panel puts the drawer under the map, as a sheet at the bottom", async function () {
    this.timeout(120_000);
    const { panel, close } = await slicePanel();
    try {
      const wide = await settled(panel);
      const narrow = await change(panel, [{ id: "body", width: "440px" }], false);
      const drawer = narrow.layout.drawer;
      assert.ok(drawer && narrow.layout.renderArea, "the page has a drawer and a map");
      assert.ok(drawer.box.top >= narrow.layout.renderArea.bottom - 0.5, "the drawer is under the map");
      assert.ok(drawer.box.right - drawer.box.left > 400, "across the panel's width");
      assert.ok(near(narrow.image.top, wide.image.top), "the map stays at the top");
      assert.deepStrictEqual(narrow.toolbar.outside, [], "no control runs past the sheet's edge");
      // Closed, the sheet is its button.
      const shut = await change(panel, [{ id: "drawer-toggle", click: true }], false);
      assert.ok(shut.layout.drawer && !shut.layout.drawer.bodyShown, "the controls are put away");
      assertMapStays(shut, narrow, "the sheet closed");
      await change(panel, [{ id: "drawer-toggle", click: true }, { id: "body", width: "" }], false);
    } finally {
      close();
    }
  });

  test("a pick awaited opens the drawer on the picker, and leaves the user's choice saved", async function () {
    this.timeout(120_000);
    // Drawer closed, and Data closed with it: the picker is the only way out
    // of "No message drawn", so the drawer shows it for the pick, and puts
    // itself back as the user left it once something is drawn.
    for (const closeData of [false, true]) {
      const { panel, gone, close } = await goneMessagePanel(fixture("regular_latlon_surface.grib2"));
      try {
        if (closeData) await change(panel, [{ selector: "#section-data > summary", click: true }], false);
        const shut = await change(panel, [{ id: "drawer-toggle", click: true }], false);
        assert.strictEqual(shut.layout.saved?.open, false, "the user closed the drawer");
        // The change that finds the message gone (Flip Y) is the user's.
        await gone();
        const picking = await settled(panel);
        const saved = picking.layout.saved;
        assert.strictEqual(saved?.open, false, "the drawer is still saved closed");
        assert.strictEqual(saved.closed.includes("data"), closeData, "and Data as the user left it");
        const drawer = picking.layout.drawer;
        assert.ok(drawer && drawer.bodyShown, `${closeData}: the drawer is open for the pick`);
        assert.ok(drawer.sections.some((s) => s.id === "data" && s.shown && s.open), `${closeData}: on the Data section`);
        assert.ok(picking.messageOffers && picking.messageOffers.length > 0, "the messages are offered");
        assert.strictEqual(picking.focusedId, "message-pick", `${closeData}: the picker has the focus`);
        assert.deepStrictEqual(picking.layout.saved, saved, "and none of it is saved as the user's");
        const from = panel.sent.length;
        await panel.drive([{ id: "message-pick", value: 1 }]);
        await panel.waitSent(isType("gridReady"), from, "the picked message");
        const drawn = await settled(panel);
        assert.ok(drawn.layout.drawer && !drawn.layout.drawer.bodyShown, `${closeData}: drawn, the drawer is closed again`);
        assert.strictEqual(drawn.focusedId, "drawer-toggle", `${closeData}: the focus goes to the drawer's button, not the page (on "${drawn.focusedId}")`);
        assert.deepStrictEqual(drawn.layout.saved, saved);
      } finally {
        close();
      }
    }
  });

  test("the drawer fits the window and keeps its scrolling to itself", async function () {
    this.timeout(120_000);
    const { panel, close } = await slicePanel();
    try {
      const first = await settled(panel);
      const drawer = first.layout.drawer;
      assert.ok(drawer, "the page has a drawer");
      assert.strictEqual(drawer.overscroll, "contain", "a wheel at its end does not scroll the page");
      assert.ok(drawer.box.bottom <= first.viewportHeight + 0.5, `its bottom ${drawer.box.bottom} is in the window ${first.viewportHeight}`);
      // Tab to its last control: the drawer scrolls to it, the page does not.
      const focused = await change(panel, [{ id: "anim-loop", focus: true }], false);
      assert.strictEqual(focused.focusedId, "anim-loop");
      assert.ok((focused.layout.drawer?.scrollTop ?? 0) > 0, "the drawer scrolled to it");
      assertMapStays(focused, first, "focus on the drawer's last control");
    } finally {
      close();
    }
  });

  test("in a narrow panel the sheet stays put while a draw is under way", async function () {
    this.timeout(120_000);
    const { panel, close } = await slicePanel();
    try {
      const narrow = await change(panel, [{ id: "body", width: "440px" }], false);
      assert.ok(narrow.layout.drawer, "the page has a drawer");
      const gate = panel.hold(isType("gridReady"));
      try {
        await panel.drive([{ id: "picker-colormap", value: "plasma" }]);
        await panel.pageTimer(300);
        const busy = await panel.drive([]);
        assert.ok(busy.busy?.shown && busy.busy.visibility === "visible", `the busy line shows: ${JSON.stringify(busy.busy)}`);
        assert.ok(busy.layout.drawer && near(busy.layout.drawer.box.top, narrow.layout.drawer.box.top),
          `the sheet moved from ${narrow.layout.drawer.box.top} to ${busy.layout.drawer?.box.top}`);
        assertMapStays(busy, narrow, "a draw under way");
      } finally {
        await gate.release();
      }
      await panel.drive([{ id: "body", width: "" }]);
    } finally {
      close();
    }
  });

  test("a pick the provider refuses owes no later page the picker's focus", async function () {
    this.timeout(120_000);
    const { panel, gone, dropFile, close } = await goneMessagePanel(fixture("regular_latlon_surface.grib2"));
    try {
      await change(panel, [{ id: "drawer-toggle", click: true }], false);
      await gone();
      const picking = await settled(panel);
      assert.strictEqual(picking.focusedId, "message-pick", "the picker has the focus");
      // With no file to read it from, the pick is refused: the page stays.
      await dropFile();
      let from = panel.sent.length;
      await panel.drive([{ id: "message-pick", value: 1 }]);
      const refused = await panel.waitSent(isType("gridError"), from, "the refused pick");
      assert.ok(refused.error, "refused");
      const after = await settled(panel);
      assert.ok(!after.layout.savedKeys.includes("focusAfterPick"), `nothing is saved for a later page: ${after.layout.savedKeys}`);
      // A page written later for its own reason is not handed the focus as
      // though a pick had just drawn (the drawer's button). The pick it
      // still waits for gives the picker the focus, as any pick awaited does.
      from = panel.sent.length;
      panel.rebuild();
      await panel.waitSent((m) => m.type === "gridReady" || m.type === "gridError", from, "the answer to the rebuilt page");
      const rebuilt = await settled(panel);
      assert.notStrictEqual(rebuilt.focusedId, "drawer-toggle", "the rebuilt page does not move the focus to the drawer's button");
      assert.ok(!rebuilt.layout.savedKeys.includes("focusAfterPick"), "and nothing is left saved");
    } finally {
      close();
    }
  });

  test("a slice panel's variable pick opens the drawer on the picker, and gives the focus back to the button", async function () {
    this.timeout(120_000);
    const netcdf = (name: string) => path.join(extensionPath(), "..", "crates", "fieldglass-netcdf", "tests", "fixtures", name);
    const first = fs.readFileSync(netcdf("missing_value_classic.nc"));
    const second = fs.readFileSync(netcdf("goes16_abi_cmip.nc"));
    const native = loadNative();
    assert.ok(native, "native binding required");
    const indexOf = (bytes: Buffer, name: string) => {
      const v = native.open(bytes).variables().find((x) => x.name === name);
      assert.ok(v, `the file has ${name}`);
      return v.index;
    };
    const p = await provider();
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1054-"));
    const file = path.join(dir, "changing.nc");
    fs.writeFileSync(file, first);
    let editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: indexOf(first, "temp") }));
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      const shut = await change(panel, [{ id: "drawer-toggle", click: true }], false);
      assert.strictEqual(shut.layout.saved?.open, false, "the user closed the drawer");
      // The variable goes from the file; the next request finds it gone.
      editor.close();
      fs.writeFileSync(file, second);
      editor = await openEditor(p, file);
      let from = panel.sent.length;
      await panel.drive([{ id: "flip-y", checked: true }]);
      await panel.waitSent(isType("gridError"), from, "the refusal");
      const picking = await settled(panel);
      assert.ok(picking.layout.drawer?.bodyShown, "the drawer is open for the pick");
      assert.strictEqual(picking.focusedId, "slice-variable", "the picker has the focus");
      assert.strictEqual(picking.layout.saved?.open, false, "and the drawer is saved closed");
      from = panel.sent.length;
      await panel.drive([{ id: "slice-variable", value: indexOf(second, "CMI") }]);
      await panel.waitSent(isType("gridReady"), from, "the picked variable");
      const drawn = await settled(panel);
      assert.ok(drawn.layout.drawer && !drawn.layout.drawer.bodyShown, "drawn, the drawer is closed again");
      assert.strictEqual(drawn.focusedId, "drawer-toggle", "the focus goes to the drawer's button, not the page");
    } finally {
      panel.dispose();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
