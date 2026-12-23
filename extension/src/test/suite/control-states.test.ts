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
// another way.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";

import { loadNative } from "../../native";
import {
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

/** The fields that show only while their toggle is on, on the baseline. */
const TOGGLED = [
  "bounds-manual-fields",
  "compare-dims",
  "compare-field-b-label",
  "contour-interval-label",
  "contours-only-label",
  "graticule-spacing-label",
  "message-pick-row",
  "preset-ortho",
  "preset-polar",
  "preset-world",
  "range-manual-fields",
  "vector-field-u-label",
  "vector-field-v-label",
  "vector-frame-label",
  "vector-note",
  "vector-search-note",
  "vector-spacing-label",
];

suite("controlStates: one function decides which controls show (#1054)", () => {
  test("the baseline shows every control but those waiting on a toggle", () => {
    assert.deepStrictEqual(hidden(facts()), [...TOGGLED, "cross-section-note"].sort());
    const states = controlStates(facts());
    assert.deepStrictEqual(
      Object.keys(states).filter((id) => states[id].disabled),
      [],
      "nothing is disabled",
    );
  });

  test("each toggle shows its own fields and nothing else", () => {
    const cases: Array<[Partial<ControlFacts>, string[]]> = [
      [{ rangeManual: true }, ["range-manual-fields"]],
      [{ boundsManual: true }, ["bounds-manual-fields"]],
      [{ graticule: true }, ["graticule-spacing-label"]],
      [{ contours: true }, ["contour-interval-label", "contours-only-label"]],
      [{ arrows: true }, ["vector-field-u-label", "vector-field-v-label", "vector-note", "vector-search-note", "vector-spacing-label"]],
      [{ compare: true }, ["compare-dims", "compare-field-b-label"]],
      [{ messagesOffered: true }, ["message-pick-row"]],
    ];
    for (const [over, shows] of cases) {
      assert.deepStrictEqual(delta(facts(), facts(over)), { hides: [], shows }, JSON.stringify(over));
    }
  });

  test("the frame picker shows with arrows whose frame the file does not plainly state (#2199)", () => {
    const arrows = facts({ arrows: true });
    assert.deepStrictEqual(delta(arrows, facts({ arrows: true, frameUnsettled: true })), { hides: [], shows: ["vector-frame-label"] });
    // Without arrows on screen there is nothing to pick a frame for.
    assert.deepStrictEqual(delta(facts(), facts({ frameUnsettled: true })), { hides: [], shows: [] });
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
    const cases: Array<[string, string]> = [
      ["projection", "projection-control"],
      ["resampling", "resampling-control"],
      ["overlay", "overlay-fieldset"],
      ["contours", "contour-layer"],
      ["arrows", "vector-fieldset"],
      ["zonal", "zonal-control"],
    ];
    for (const [key, id] of cases) {
      assert.deepStrictEqual(delta(facts(), facts({ unavailable: [key] })), { hides: [id], shows: [] }, key);
    }
    // The long CSV layout is left out of the CSV prompt, not hidden here.
    assert.deepStrictEqual(delta(facts(), facts({ unavailable: ["longCsv"] })), { hides: [], shows: [] });
  });

  test("a cross-section puts away the projection, Resampling and the overlays, and says so", () => {
    assert.deepStrictEqual(delta(facts(), facts({ crossSection: true })), {
      hides: ["overlay-fieldset", "projection-control", "resampling-control"],
      shows: ["cross-section-note"],
    });
  });

  test("with no field named, Compare and the arrows go too; with nothing drawn, every row that acts on a field", () => {
    const fieldRows = ["bounds-fieldset", "colormap-fieldset", "overlay-fieldset", "range-fieldset", "view-row"];
    assert.deepStrictEqual(delta(facts(), facts({ nothingDrawn: true })), { hides: fieldRows, shows: [] }, "a field with no cells keeps Compare");
    assert.deepStrictEqual(delta(facts(), facts({ nothingDrawn: true, noFieldNamed: true })), {
      hides: [...fieldRows, "compare-fieldset", "vector-fieldset"].sort(),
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
