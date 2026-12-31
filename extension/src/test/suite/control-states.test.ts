// Which panel controls show, and which are usable (#1054).
//
// Every control's hidden, disabled and reason come from one function of the
// field's answers and the user's toggles, `controlStates`, and the page hides
// a control one way only: its `hidden` attribute. Before this the page decided
// visibility in about ten places with three mechanisms (the hidden attribute,
// a class that kept the control's room, and inline visibility), and they
// tripped each other. #1058 adds disabled controls with a reason to the same
// function.
//
// The rules are checked on the function itself; the last test checks that
// the page has every control the function names and hides none of them
// another way. A setting that only matters while its switch is on is
// dimmed in place, not hidden (#2685).

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";

import { loadNative } from "../../native";
import {
  COMPARE_WITH_REASON,
  type ControlFacts,
  controlStates,
  FOCUS_FALLBACK_IDS,
  focusFallback,
  NOTHING_DRAWN_FOR_VIEW,
  NOTHING_DRAWN_TO_EXPORT,
} from "../../render-panel";
import { extensionPath, goneMessagePanel, isType, type Msg, openEditor, openReal, provider, type RealPanel } from "./real-panel";
import { withPageScript } from "./fake-webview";

/** A field drawn on a map with every answer yes and every toggle off. */
function facts(over: Partial<ControlFacts> = {}): ControlFacts {
  return {
    unavailable: [],
    crossSection: false,
    noFieldNamed: false,
    nothingDrawn: false,
    noPicture: false,
    nothingToExport: false,
    awaitingPick: false,
    messagesOffered: false,
    projection: "equirectangular",
    rangeManual: false,
    boundsManual: false,
    graticule: false,
    contours: false,
    arrows: false,
    compare: false,
    lineAxes: true,
    animateAxes: true,
    logFloor: true,
    ...over,
  };
}

/** The ids `controlStates` hides for `f`, sorted. */
function hidden(f: ControlFacts): string[] {
  const states = controlStates(f);
  return Object.keys(states).filter((id) => states[id].hidden).sort();
}

/** What changes between `a` and `b`: the ids hidden in `b` and not `a`, and
 *  the other way. */
function delta(a: ControlFacts, b: ControlFacts): { hides: string[]; shows: string[] } {
  const before = hidden(a);
  const after = hidden(b);
  return {
    hides: after.filter((id) => !before.includes(id)),
    shows: before.filter((id) => !after.includes(id)),
  };
}

/** What the baseline hides: what the file or the projection does not offer
 *  now. No switch is among them (#2685). */
const TOGGLED = [
  "compare-with-note",
  "message-pick-row",
  "preset-ortho",
  "preset-polar",
  "preset-world",
  "vector-frame-label",
];

/** The ids `controlStates` disables for `f`, sorted. */
function dimmed(f: ControlFacts): string[] {
  const states = controlStates(f);
  return Object.keys(states).filter((id) => states[id].disabled).sort();
}

/** What the baseline dims in place: each switch's own settings, while the
 *  switch is off (#2685). */
const DIMMED = [
  "bounds-manual-fields",
  "compare-dims",
  "compare-field-b-group",
  "contour-dep",
  "graticule-dep",
  "range-manual-fields",
  "vector-dep",
  "vector-note",
  "vector-search-note",
];

suite("controlStates: one function decides which controls show (#1054)", () => {
  test("the baseline shows every control but what the file does not offer, and dims each switch's settings (#2685)", () => {
    assert.deepStrictEqual(hidden(facts()), [...TOGGLED, "cross-section-note"].sort());
    assert.deepStrictEqual(dimmed(facts()), DIMMED, "each switch's own settings, dimmed in place");
    const states = controlStates(facts());
    assert.deepStrictEqual(DIMMED.filter((id) => states[id].reason !== null), [], "a switch just before them says why");
  });

  test("each switch makes its own settings usable and shows or hides nothing (#2685)", () => {
    const cases: Array<[Partial<ControlFacts>, string[]]> = [
      [{ rangeManual: true }, ["range-manual-fields"]],
      [{ boundsManual: true }, ["bounds-manual-fields"]],
      [{ graticule: true }, ["graticule-dep"]],
      [{ contours: true }, ["contour-dep"]],
      [{ arrows: true }, ["vector-dep", "vector-note", "vector-search-note"]],
      [{ compare: true }, ["compare-dims", "compare-field-b-group"]],
    ];
    for (const [over, usable] of cases) {
      assert.deepStrictEqual(delta(facts(), facts(over)), { hides: [], shows: [] }, `${JSON.stringify(over)}: nothing shows or hides`);
      assert.deepStrictEqual(DIMMED.filter((id) => !dimmed(facts(over)).includes(id)), usable, JSON.stringify(over));
    }
    assert.deepStrictEqual(delta(facts(), facts({ messagesOffered: true })), { hides: [], shows: ["message-pick-row"] }, "a file state, not a switch");
  });

  test("the frame picker shows while the file does not plainly state the frame, Arrows on or off (#2199, #2685)", () => {
    for (const arrows of [false, true]) {
      assert.deepStrictEqual(delta(facts({ arrows }), facts({ arrows, frameUnsettled: true })), { hides: [], shows: ["vector-frame-label"] }, `arrows ${arrows}`);
    }
  });

  test("a Compare With… difference dims the page's own Compare, saying why (#1070, #2685)", () => {
    for (const compare of [false, true]) {
      const states = controlStates(facts({ compare, crossCompare: true }));
      assert.deepStrictEqual(states["compare-op"], { hidden: false, disabled: true, reason: COMPARE_WITH_REASON }, `compare ${compare}`);
      assert.strictEqual(states["compare-field-b-group"].disabled, true, `GRIB Field B, compare ${compare}`);
      assert.strictEqual(states["compare-dims"].disabled, true, `NetCDF Field B, compare ${compare}`);
      assert.strictEqual(states["compare-with-note"].hidden, false, "the note says why");
    }
    const own = controlStates(facts({ compare: true }));
    assert.deepStrictEqual(own["compare-op"], { hidden: false, disabled: false, reason: null });
    assert.strictEqual(own["compare-with-note"].hidden, true);
  });

  test("each status line under the map goes with its feature's row (#2685)", () => {
    const lines = (f: ControlFacts) => ["contour-status", "vector-status", "overlay-status"].filter((id) => controlStates(f)[id].hidden);
    assert.deepStrictEqual(lines(facts()), [], "all three held for a field that offers them");
    assert.deepStrictEqual(lines(facts({ unavailable: ["contours"] })), ["contour-status"]);
    assert.deepStrictEqual(lines(facts({ unavailable: ["arrows"] })), ["vector-status"]);
    assert.deepStrictEqual(lines(facts({ noVComponent: true })), ["vector-status"]);
    assert.deepStrictEqual(lines(facts({ noVectorRow: true })), ["vector-status"], "a page with no Vectors row");
    assert.deepStrictEqual(lines(facts({ unavailable: ["overlay"] })), ["contour-status", "overlay-status"]);
    assert.deepStrictEqual(lines(facts({ crossSection: true })), ["contour-status", "overlay-status"]);
    assert.deepStrictEqual(lines(facts({ nothingDrawn: true })), ["contour-status", "overlay-status"]);
  });

  test("the projection picks its own preset, and Bounds and Resampling follow it", () => {
    const at = (projection: string) => delta(facts(), facts({ projection }));
    assert.deepStrictEqual(at("web_mercator"), { hides: [], shows: [] }, "Web Mercator warps a lat/lon window too");
    assert.deepStrictEqual(at("orthographic"), { hides: ["bounds-fieldset"], shows: ["preset-ortho"] });
    assert.deepStrictEqual(at("polar_stereographic"), { hides: ["bounds-fieldset"], shows: ["preset-polar"] });
    for (const world of ["mollweide", "robinson", "equal_earth"]) {
      assert.deepStrictEqual(at(world), { hides: ["bounds-fieldset"], shows: ["preset-world"] }, world);
    }
    // The source view has no window and resamples nothing (#1091).
    assert.deepStrictEqual(at("source"), { hides: ["bounds-fieldset", "resampling-control"], shows: [] });
  });

  test("a control the field's answers rule out is hidden, and only that one", () => {
    // With the status line under the map that belongs to it (#2685).
    const cases: Array<[string, string[]]> = [
      ["projection", ["projection-control"]],
      ["resampling", ["resampling-control"]],
      ["overlay", ["contour-status", "overlay-fieldset", "overlay-status"]],
      ["contours", ["contour-layer", "contour-status"]],
      ["arrows", ["vector-fieldset", "vector-status"]],
      ["zonal", ["zonal-control"]],
    ];
    for (const [key, ids] of cases) {
      assert.deepStrictEqual(delta(facts(), facts({ unavailable: [key] })), { hides: ids, shows: [] }, key);
    }
    // The long CSV layout is left out of the CSV prompt, not hidden here.
    assert.deepStrictEqual(delta(facts(), facts({ unavailable: ["longCsv"] })), { hides: [], shows: [] });
  });

  test("a cross-section puts away the projection, Resampling and the overlays, and says so", () => {
    assert.deepStrictEqual(delta(facts(), facts({ crossSection: true })), {
      hides: ["contour-status", "overlay-fieldset", "overlay-status", "projection-control", "resampling-control"],
      shows: ["cross-section-note"],
    });
  });

  test("with no field named, Compare and the arrows go too; with nothing drawn, every row that acts on a field", () => {
    const fieldRows = ["bounds-fieldset", "colormap-fieldset", "contour-status", "overlay-fieldset", "overlay-status", "range-fieldset", "view-row"];
    assert.deepStrictEqual(delta(facts(), facts({ nothingDrawn: true })), { hides: fieldRows, shows: [] }, "a field with no cells keeps Compare");
    assert.deepStrictEqual(delta(facts(), facts({ nothingDrawn: true, noFieldNamed: true })), {
      hides: [...fieldRows, "compare-fieldset", "vector-fieldset", "vector-status"].sort(),
      shows: [],
    });
  });

  test("with no picture, the map and what acts on a picture go", () => {
    assert.deepStrictEqual(delta(facts(), facts({ noPicture: true })), {
      hides: ["line-control", "render-area", "zonal-control"],
      shows: [],
    });
    assert.deepStrictEqual(delta(facts(), facts({ lineAxes: false })), { hides: ["line-control"], shows: [] }, "a variable with no axis to plot along");
  });

  test("with nothing drawn to export, the exports and views stay on screen, disabled, saying why (#2309)", () => {
    const ids = ["export-png", "export-csv", "copy-view", "save-view"];
    const off = controlStates(facts({ nothingToExport: true }));
    assert.deepStrictEqual(ids.map((id) => off[id]), [
      { hidden: false, disabled: true, reason: NOTHING_DRAWN_TO_EXPORT },
      { hidden: false, disabled: true, reason: NOTHING_DRAWN_TO_EXPORT },
      { hidden: false, disabled: true, reason: NOTHING_DRAWN_FOR_VIEW },
      { hidden: false, disabled: true, reason: NOTHING_DRAWN_FOR_VIEW },
    ]);
    const on = controlStates(facts());
    assert.deepStrictEqual(ids.map((id) => on[id].disabled), [false, false, false, false], "usable once a field is drawn");
    assert.deepStrictEqual(delta(facts(), facts({ nothingToExport: true })), { hides: [], shows: [] }, "and hide nothing");
  });

  test("focus put away while nothing is drawn passes over a disabled Export PNG (#2309)", () => {
    const page = (on: Record<string, { shown: boolean; disabled: boolean }>) => (id: string) => on[id] ?? null;
    // A GRIB panel with nothing drawn: no Variable picker, no Message
    // picker offered, Export PNG disabled, Compare put away.
    const nothing = page({
      "message-pick": { shown: false, disabled: false },
      "export-png": { shown: true, disabled: true },
      "compare-op": { shown: false, disabled: false },
      "drawer-toggle": { shown: true, disabled: false },
    });
    assert.strictEqual(focusFallback(FOCUS_FALLBACK_IDS, nothing), "drawer-toggle");
    // Export PNG enabled takes it, as before.
    const drawable = page({ "export-png": { shown: true, disabled: false }, "drawer-toggle": { shown: true, disabled: false } });
    assert.strictEqual(focusFallback(FOCUS_FALLBACK_IDS, drawable), "export-png");
    // A picker on screen comes first.
    const picking = page({ "message-pick": { shown: true, disabled: false }, "drawer-toggle": { shown: true, disabled: false } });
    assert.strictEqual(focusFallback(FOCUS_FALLBACK_IDS, picking), "message-pick");
    assert.strictEqual(focusFallback(FOCUS_FALLBACK_IDS, page({})), null);
  });

  test("a pick awaited puts away the axes, the steppers and Animate, and disables Play", () => {
    assert.deepStrictEqual(delta(facts(), facts({ awaitingPick: true })), {
      hides: ["animate-row", "slice-dims", "slice-x-control", "slice-y-control"],
      shows: [],
    });
    assert.strictEqual(controlStates(facts({ awaitingPick: true }))["anim-play"].disabled, true);
    assert.strictEqual(controlStates(facts())["anim-play"].disabled, false);
    assert.deepStrictEqual(delta(facts(), facts({ animateAxes: false })), { hides: ["animate-row"], shows: [] }, "no axis to step through");
  });

  test("Log₁₀ with no positive floor stays on screen, disabled, with its reason and the value that rules it out (#1058)", () => {
    const off = (logFloorFrom?: ControlFacts["logFloorFrom"], wholeNumbers?: boolean) =>
      controlStates(facts({ logFloor: false, logFloorFrom, wholeNumbers }))["scale-log"];
    assert.deepStrictEqual(off({ kind: "data", min: -3.2 }), {
      hidden: false,
      disabled: true,
      reason: "Log scale needs all values > 0; current min −3.200",
    }, "shown, disabled, with the field's minimum as the color bar writes it");
    assert.strictEqual(off({ kind: "data", min: -3 }, true).reason, "Log scale needs all values > 0; current min −3", "a whole-number field's");
    assert.strictEqual(off({ kind: "data", min: 0 }).reason, "Log scale needs all values > 0; current min 0.000", "as the color bar writes it");
    assert.strictEqual(off({ kind: "typed", min: -3.2 }).reason, "Log scale needs a minimum > 0; manual min −3.2", "a typed minimum as typed");
    assert.strictEqual(off({ kind: "data", min: null }).reason, "Log scale needs all values > 0; this field has no values");
    assert.strictEqual(off({ kind: "refused" }).reason, "Log scale needs all values > 0; this field has values ≤ 0", "a refusal names no minimum");
    assert.strictEqual(off().reason, "Log scale needs all values > 0; this field has values ≤ 0");
    // Usable, it has no reason: the page takes the tooltip and the
    // description away.
    assert.deepStrictEqual(controlStates(facts({ logFloorFrom: { kind: "data", min: 2 } }))["scale-log"], { hidden: false, disabled: false, reason: null });
  });

  test("a control is given a reason exactly while it is disabled and on screen (#1058)", () => {
    // Every combination of the facts that disable something.
    for (const awaitingPick of [false, true]) {
      for (const logFloor of [false, true]) {
        const states = controlStates(facts({ awaitingPick, logFloor }));
        for (const [id, s] of Object.entries(states)) {
          if (s.reason !== null) assert.ok(s.disabled && s.reason.length > 0, `${id}: a reason only while disabled`);
        }
        // Play is disabled only while its row is put away, so it needs none.
        if (states["anim-play"].disabled) assert.ok(states["animate-row"].hidden, "Play's row is hidden");
        assert.strictEqual(states["anim-play"].reason, null);
        if (states["scale-log"].disabled) assert.ok(states["scale-log"].reason, "Log₁₀ says why");
      }
    }
  });

  test("the page has every control the function names, and hides none another way", async function () {
    this.timeout(120_000);
    const fixture = (name: string) => path.join(extensionPath(), "src", "test", "fixtures", name);
    const p = await provider();
    const pages: string[] = [];
    // A slice panel, and a GRIB panel on a file of three messages, which has
    // the Compare and Vectors rows.
    const native = loadNative();
    assert.ok(native, "native binding required");
    const nc = fixture("netcdf4_dimscale.nc");
    const temperature = native.open(fs.readFileSync(nc)).variables().find((v) => v.name === "temperature");
    assert.ok(temperature, "the fixture has temperature");
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1054-"));
    const triple = path.join(dir, "triple.grib2");
    const bytes = fs.readFileSync(fixture("regular_latlon_surface.grib2"));
    fs.writeFileSync(triple, Buffer.concat([bytes, bytes, bytes]));
    try {
      for (const [file, send] of [
        [nc, { type: "renderVariable", variableIndex: temperature.index }],
        [triple, { type: "decodeGrid", messageIndex: 0 }],
      ] as const) {
        const editor = await openEditor(p, file);
        const panel = await openReal(p, () => editor.send(send));
        try {
          await panel.waitSent(isType("gridReady"), 0, "the first render");
          // The page and the script it loads (#1809).
          pages.push(withPageScript(panel.html()));
        } finally {
          panel.dispose();
          editor.close();
        }
      }
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
    const missing = Object.keys(controlStates(facts())).filter((id) => !pages.some((html) => html.includes(`id="${id}"`)));
    assert.deepStrictEqual(missing, [], "every id the function names is on a page");
    for (const html of pages) {
      assert.ok(!html.includes("spacing-hidden"), "no control keeps its room hidden");
      assert.ok(!/\bneeds-(field|picture)\b/.test(html), "no class hides a control from the body");
      // Inline visibility is left only for the picture: the raster under
      // Contours "only" keeps its box under the overlay, a color bar label
      // the bar has no room for keeps its place (#1064), and a contour key a
      // cancel emptied keeps its room beside the map (#2131).
      const inline = html.match(/[A-Za-z]+\.style\.visibility = /g) ?? [];
      assert.deepStrictEqual([...new Set(inline)].sort(), [
        "canvas.style.visibility = ",
        "key.style.visibility = ",
        "label.style.visibility = ",
      ]);
    }
  });
});

// Log₁₀ is disabled only on an answer that says the field has no positive
// floor. With no picture yet (a page loaded again, a message or variable to
// pick), there is no answer, so the box keeps the last verdict: a page that
// disabled it there asked for a linear map with the box still ticked.
suite("Log₁₀ keeps its verdict while no picture is drawn (#1054)", function () {
  this.timeout(120_000);
  const fixture = () => path.join(extensionPath(), "src", "test", "fixtures", "regular_latlon_surface.grib2");

  async function withLog(body: (panel: RealPanel, gone: () => Promise<void>) => Promise<void>): Promise<void> {
    const { panel, gone, close } = await goneMessagePanel(fixture());
    try {
      const first = panel.sent.find(isType("gridReady"));
      assert.ok(first && first.usedMin > 0, `the field has a positive floor: ${first?.usedMin}`);
      const from = panel.sent.length;
      await panel.drive([{ id: "scale-log", checked: true }]);
      await panel.waitSent((m: Msg) => m.type === "gridReady" && m.options.scaleMode === "log10", from, "the log10 map");
      await body(panel, gone);
    } finally {
      close();
    }
  }

  const firstReady = (panel: RealPanel, from: number, what: string) =>
    panel.waitSent(isType("gridReady"), from, what);

  test("a hide and show draws log10 again, with the box ticked and usable", async () => {
    await withLog(async (panel) => {
      const from = panel.sent.length;
      await panel.hideShow();
      const back = await firstReady(panel, from, "the render after the show");
      assert.strictEqual(back.options.scaleMode, "log10", "the page asks for log10 again");
      const state = await panel.drive([]);
      assert.deepStrictEqual(state.logBox && { checked: state.logBox.checked, disabled: state.logBox.disabled }, { checked: true, disabled: false });
    });
  });

  test("picking an offered message draws it log10, with the box ticked and usable", async () => {
    await withLog(async (panel, gone) => {
      await gone();
      let state = await panel.drive([]);
      assert.deepStrictEqual(state.logBox && { checked: state.logBox.checked, disabled: state.logBox.disabled }, { checked: true, disabled: false }, "while the pick is awaited");
      // Range set to Manual and back while it waits: Auto has no answer to
      // judge by, so the verdict stands.
      state = await panel.drive([
        { selector: 'input[name="range-mode"][value="manual"]', checked: true },
        { selector: 'input[name="range-mode"][value="auto"]', checked: true },
      ]);
      assert.deepStrictEqual(state.logBox && { checked: state.logBox.checked, disabled: state.logBox.disabled }, { checked: true, disabled: false }, "after a range-mode switch");
      const from = panel.sent.length;
      await panel.drive([{ id: "message-pick", value: 1 }]);
      const picked = await firstReady(panel, from, "the picked message");
      assert.strictEqual(picked.options.scaleMode, "log10", "the pick is drawn log10");
      state = await panel.drive([]);
      assert.deepStrictEqual(state.logBox && { checked: state.logBox.checked, disabled: state.logBox.disabled }, { checked: true, disabled: false });
    });
  });
});
