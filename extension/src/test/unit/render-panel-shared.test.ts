// The render panel's page logic that touches neither the page nor VS Code
// (#1809), tested in plain mocha: `npm run test:unit` runs it without
// Electron. The Electron suite runs these files too.
//
// The expectations are the ones the Electron suite holds these functions to
// through the panel; here they are checked on the module itself.

import * as assert from "assert";

import {
  BUTTON_ACTIONS,
  axisCoordinateLabel,
  COORDINATE_GAP,
  gappedAxis,
  gappedCoordinate,
  exportBackdrop,
  EXPORT_BACKGROUNDS,
  isExportBackground,
  PANEL_ACTIONS,
  applyReprojectable,
  composeRangeText,
  composeVectorMapNote,
  composeSubtitle,
  displayAspect,
  followSliceGrid,
  holdChoice,
  isWorldProjection,
  MAP_PROJECTIONS,
  nextFrame,
  niceTicks,
  projectionOptionsHtml,
  releasedChoice,
  typesetMinus,
  unavailableItemsHtml,
  unavailableSummary,
  warpsLatLon,
} from "../../webview/render-panel/shared";

const MINUS = "−";

/** The values of a picker's `<option>`s, in order. */
function optionValues(html: string): string[] {
  return Array.from(html.matchAll(/<option value="([^"]+)">/g), (m) => m[1]);
}

/** A projection `<select>` stand-in: its options follow its `innerHTML`. */
function select(html: string, value: string) {
  return {
    value,
    options: optionValues(html).map((v) => ({ value: v })),
    set innerHTML(next: string) {
      this.options = optionValues(next).map((v) => ({ value: v }));
    },
    get innerHTML(): string {
      return "";
    },
  };
}

suite("Render panel page logic, without Electron (#1809)", () => {
  test("a list of cells offers the maps and no source view; a field that can't reproject keeps it (#2083)", () => {
    const maps = MAP_PROJECTIONS.map((t) => t.value);
    assert.deepStrictEqual(optionValues(projectionOptionsHtml(MAP_PROJECTIONS, true, false)), maps);
    assert.deepStrictEqual(optionValues(projectionOptionsHtml(MAP_PROJECTIONS, true, true)), ["source", ...maps]);
    // Not stated, as from an older host: offered.
    assert.deepStrictEqual(optionValues(projectionOptionsHtml(MAP_PROJECTIONS, true, null)), ["source", ...maps]);
    // Never an empty picker.
    assert.deepStrictEqual(optionValues(projectionOptionsHtml(MAP_PROJECTIONS, false, false)), ["source"]);
  });

  test("the picker moves off the source view onto a map for a list of cells, and back (#2083)", () => {
    const picker = select(projectionOptionsHtml(MAP_PROJECTIONS, true), "source");
    const list = { reprojectable: true, supports: { sourceView: false } };
    let next = applyReprojectable(picker, list, true, MAP_PROJECTIONS);
    assert.deepStrictEqual(next, { offered: true, moved: true });
    assert.strictEqual(picker.value, "equirectangular");
    assert.ok(!picker.options.some((o) => o.value === "source"));
    // A map the user chose stays chosen across it.
    picker.value = "mollweide";
    next = applyReprojectable(picker, { reprojectable: true, supports: { sourceView: true } }, true, MAP_PROJECTIONS);
    assert.deepStrictEqual(next, { offered: true, moved: false });
    assert.strictEqual(picker.value, "mollweide");
    assert.strictEqual(picker.options[0].value, "source");
    next = applyReprojectable(picker, list, true, MAP_PROJECTIONS);
    assert.deepStrictEqual(next, { offered: true, moved: false });
    assert.strictEqual(picker.value, "mollweide");
  });

  // The picker as the panel script keeps it across slice answers (#2134):
  // an ICON field has no source view, an ordinary message has one.
  const ICON = { reprojectable: true, supports: { sourceView: false } };
  const ORDINARY = { reprojectable: true, supports: { sourceView: true } };

  function walk(choice: string, answers: Array<typeof ICON>, crossSection = false) {
    const picker = select(projectionOptionsHtml(MAP_PROJECTIONS, true), choice);
    let state = { held: null as string | null, mapsOffered: true };
    const shown: string[] = [];
    for (const answer of answers) {
      const next = followSliceGrid(picker, answer, state, MAP_PROJECTIONS, crossSection);
      state = { held: next.held, mapsOffered: next.mapsOffered };
      shown.push(picker.value);
    }
    return { shown, state };
  }

  test("the source view, an ICON field, then an ordinary message: the source view again (#2134)", () => {
    const { shown, state } = walk("source", [ICON, ORDINARY]);
    assert.deepStrictEqual(shown, ["equirectangular", "source"]);
    assert.strictEqual(state.held, null, "nothing left held");
  });

  test("a map, an ICON field, then an ordinary message: that map throughout (#2134)", () => {
    const { shown } = walk("mollweide", [ICON, ORDINARY]);
    assert.deepStrictEqual(shown, ["mollweide", "mollweide"]);
  });

  test("nothing is held when the picker did not move (#2134)", () => {
    const picker = select(projectionOptionsHtml(MAP_PROJECTIONS, true), "mollweide");
    const first = followSliceGrid(picker, ICON, { held: null, mapsOffered: true }, MAP_PROJECTIONS, false);
    assert.deepStrictEqual(first, { held: null, mapsOffered: true, moved: false });
    const second = followSliceGrid(picker, ORDINARY, first, MAP_PROJECTIONS, false);
    assert.deepStrictEqual(second, { held: null, mapsOffered: true, moved: false });
    assert.strictEqual(picker.value, "mollweide");
  });

  test("the source view stays held across more than one ICON field (#2134)", () => {
    const { shown } = walk("source", [ICON, ICON, ORDINARY]);
    assert.deepStrictEqual(shown, ["equirectangular", "equirectangular", "source"]);
  });

  test("a held source view is not put back in a cross-section, and the first held stands (#2134)", () => {
    assert.deepStrictEqual(walk("source", [ICON, ORDINARY], true).shown, ["equirectangular", "equirectangular"]);
    assert.strictEqual(holdChoice(null, "source"), "source");
    assert.strictEqual(holdChoice("mollweide", "source"), "mollweide");
    assert.strictEqual(holdChoice(null, ""), null);
    assert.strictEqual(holdChoice(null, null), null);
  });

  test("a held choice goes back only where the picker offers it (#2134)", () => {
    const maps = MAP_PROJECTIONS.map((t) => t.value);
    assert.strictEqual(releasedChoice("source", ["source"], false, false), "source");
    assert.strictEqual(releasedChoice("source", maps, true, false), null, "an ICON picker has no source view");
    assert.strictEqual(releasedChoice("mollweide", ["source"], false, false), null, "no maps on offer");
    assert.strictEqual(releasedChoice("mollweide", ["source", ...maps], true, false), "mollweide");
    assert.strictEqual(releasedChoice("source", ["source"], true, true), null, "not in a cross-section");
    assert.strictEqual(releasedChoice(null, ["source"], true, false), null);
  });

  test("only the lat/lon targets take a bounds window, and only the world maps a central meridian", () => {
    assert.strictEqual(warpsLatLon("equirectangular"), true);
    assert.strictEqual(warpsLatLon("web_mercator"), true);
    assert.strictEqual(warpsLatLon("mollweide"), false);
    assert.strictEqual(warpsLatLon("source"), false);
    for (const p of ["mollweide", "robinson", "equal_earth"]) assert.strictEqual(isWorldProjection(p), true, p);
    assert.strictEqual(isWorldProjection("equirectangular"), false);
  });

  test("an animation steps, wraps when looped, and stops at the end when not", () => {
    assert.strictEqual(nextFrame(0, 5, 1, true), 1);
    assert.strictEqual(nextFrame(4, 5, 1, true), 0);
    assert.strictEqual(nextFrame(4, 5, 1, false), null);
    assert.strictEqual(nextFrame(0, 5, -1, true), 4);
    assert.strictEqual(nextFrame(0, 5, -1, false), null);
    assert.strictEqual(nextFrame(0, 1, 1, true), null, "one step is nothing to animate");
    assert.strictEqual(nextFrame(0, 0, 1, true), null);
  });

  test("a minus sign is typeset, and a negative zero loses it", () => {
    assert.strictEqual(typesetMinus("-72.8"), "−72.8");
    assert.strictEqual(typesetMinus("1.5e-7"), "1.5e−7");
    assert.strictEqual(typesetMinus("-0.0"), "0.0");
    assert.strictEqual(typesetMinus("300"), "300");
  });

  test("a value axis is ticked at round numbers inside its range (#1043)", () => {
    assert.deepStrictEqual(niceTicks(-72.8, 31.5, 5), [-50, -25, 0, 25]);
    assert.deepStrictEqual(niceTicks(238.35, 300.83, 4), [240, 260, 280, 300]);
    assert.deepStrictEqual(niceTicks(0, 1, 5), [0, 0.2, 0.4, 0.6, 0.8, 1], "no float noise");
    assert.deepStrictEqual(niceTicks(5, 5, 4), [], "no span, no ticks");
    assert.deepStrictEqual(niceTicks(Number.NaN, 1, 4), []);
    assert.deepStrictEqual(niceTicks(-87.86, 87.86, 6, true), [-60, -30, 0, 30, 60]);
  });

  test("a displayed aspect is clamped at 8 to 1 either way", () => {
    assert.strictEqual(displayAspect(2, 366), "1 / 8");
    assert.strictEqual(displayAspect(366, 2), "8 / 1");
    assert.strictEqual(displayAspect(9, 1), "8 / 1");
  });

  test("the range line and the subtitle", () => {
    assert.strictEqual(composeRangeText(-30, 30), `range ${MINUS}30.00 … 30.00`);
    assert.strictEqual(composeRangeText(0.5, 2), "range 0.5000 … 2.000");
    assert.strictEqual(composeRangeText(null, null), "no values");
    assert.strictEqual(composeSubtitle("500 (hPa) Isobaric level", null), "500 (hPa) Isobaric level");
    assert.strictEqual(
      composeSubtitle("500 (hPa) Isobaric level", "shown at T359 of T383"),
      "500 (hPa) Isobaric level · shown at T359 of T383",
    );
    assert.strictEqual(composeSubtitle("", null), "");
  });

  test("the unavailable-controls line names each control and escapes its reason (#1036)", () => {
    const groups = [
      {
        kind: "structural" as const,
        reason: "a <reduced> grid",
        controls: [
          { key: "projection" as const, label: "Projection" },
          { key: "contours" as const, label: "Contours" },
        ],
      },
    ];
    assert.strictEqual(unavailableSummary(groups), "Not available for this grid: Projection, Contours");
    assert.strictEqual(unavailableSummary([]), "");
    assert.strictEqual(unavailableSummary(null), "");
    assert.strictEqual(
      unavailableItemsHtml(groups),
      '<li data-kind="structural">Projection, Contours: a &lt;reduced&gt; grid</li>',
    );
    assert.strictEqual(unavailableItemsHtml(undefined), "");
  });
});

suite("The Vectors row's note on the arrows against the map (#2198, #2251)", () => {
  test("says the level, time, run and member the arrows are at", () => {
    assert.strictEqual(composeVectorMapNote(null), "");
    assert.strictEqual(composeVectorMapNote({ time: null, run: null, ensemble: null, derivedForecast: null }), "");
    assert.strictEqual(composeVectorMapNote({ time: ["+0h", "+24h"] }), "The arrows are for +0h and the map for +24h.");
    assert.strictEqual(
      composeVectorMapNote({
        time: ["2012-03-02T06:00:00Z +24h", "2012-03-02T12:00:00Z +18h"],
        run: ["2012-03-02T06:00:00Z", "2012-03-02T12:00:00Z"],
        ensemble: ["1", "7"],
        derivedForecast: ["the unweighted mean of all members", "member 7"],
      }),
      "The arrows and the map are from two runs. The arrows are for 2012-03-02T06:00:00Z +24h and the map for 2012-03-02T12:00:00Z +18h." +
        " The arrows are member 1 and the map member 7." +
        " The arrows are the unweighted mean of all members and the map member 7.",
    );
    // The level first, as the note on u against v says it (#2251).
    assert.strictEqual(
      composeVectorMapNote({ level: ["10 m above ground", "2 m above ground"], time: ["+24h", "18–24h max"] }),
      "The arrows are at 10 m above ground and the map at 2 m above ground. The arrows are for +24h and the map for 18–24h max.",
    );
  });
});

suite("Export backgrounds and command actions (#1062)", () => {
  test("theme keeps the PNG as it was: a white page, the map on the editor's background", () => {
    assert.deepStrictEqual(exportBackdrop("theme", "#1e1e1e"), { page: "#ffffff", map: "#1e1e1e", halo: null, noData: "#1e1e1e" });
  });

  test("white is white throughout, with no ring round the text", () => {
    assert.deepStrictEqual(exportBackdrop("white", "#1e1e1e"), { page: "#ffffff", map: "#ffffff", halo: null, noData: "#ffffff" });
  });

  test("transparent fills nothing and rings the text so it reads on any color", () => {
    assert.deepStrictEqual(exportBackdrop("transparent", "#1e1e1e"), { page: null, map: null, halo: "#ffffff", noData: "rgba(0, 0, 0, 0)" });
  });

  test("only the three backgrounds are taken", () => {
    for (const b of EXPORT_BACKGROUNDS) assert.ok(isExportBackground(b), b);
    for (const no of ["", "Theme", "black", null, undefined, 1]) assert.ok(!isExportBackground(no), String(no));
  });

  test("every button action is an action, and names a button", () => {
    for (const [action, spec] of Object.entries(BUTTON_ACTIONS)) {
      assert.ok((PANEL_ACTIONS as readonly string[]).includes(action), action);
      assert.ok(spec && spec.button && spec.missing, action);
    }
  });
});

suite("An axis with gaps in its coordinates (#2535)", () => {
  type Gaps = Parameters<typeof gappedCoordinate>[0];
  /** An axis with gaps: `null` in `values` is a gap. */
  const gapped = (values: (number | null)[], units: string | null, more: Partial<Gaps> = {}): Gaps => ({
    values: values.map((v) => (v === null ? 0 : v)),
    mask: values.map((v) => (v === null ? 0 : 1)),
    units,
    calendar: null,
    vertical: null,
    notDated: null,
    calendarNotDated: null,
    dates: null,
    ...more,
  });
  const labels = (gaps: Gaps) => gaps.mask.map((_, i) => gappedCoordinate(gaps, i));
  /** The labels at the present indices, beside those of the same axis with
   *  only its present values, which is how a complete axis is labeled. */
  const againstComplete = (values: (number | null)[], units: string | null, calendar: string | null = null) => {
    const gaps = gapped(values, units, { calendar });
    const present = values.filter((v): v is number => v !== null);
    const complete = { coordinates: present, units, calendar };
    const shown = labels(gaps).filter((_, i) => values.slice(i, i + 1)[0] !== null);
    return { shown, complete: present.map((_, j) => axisCoordinateLabel(complete, j)) };
  };

  test("a time written for 2 of its 5 records reads its dates, then a dash at each gap", () => {
    const gaps = gapped([0, 6, null, null, null], "hours since 2000-01-01 00:00:00", {
      dates: ["2000-01-01T00:00:00", "2000-01-01T06:00:00", "", "", ""],
    });
    assert.deepStrictEqual(labels(gaps), ["2000-01-01", "2000-01-01 06:00", COORDINATE_GAP, COORDINATE_GAP, COORDINATE_GAP]);
    assert.strictEqual(COORDINATE_GAP, "\u2013");
    // Past the axis, or before it, there is no label.
    for (const index of [5, -1, -2]) assert.strictEqual(gappedCoordinate(gaps, index), null, String(index));
  });

  test("the present values read as the same axis with every value does", () => {
    const cases: [string, (number | null)[], string][] = [
      // A float32 day fraction: 0.041015625 days is 00:59:03.75, which a
      // whole axis writes 00:59:04.
      ["float32 days", [0, null, 0.041015625, 1], "days since 2000-01-01"],
      // Sub-millisecond noise just short of 06:00.
      ["sub-ms noise", [0, 5.99999983333, null, 12], "hours since 2000-01-01"],
      // Half-second steps.
      ["half seconds", [0, 0.5, null, 1.5, null], "seconds since 2000-01-01"],
      ["a whole minute off", [0, null, 90], "seconds since 2000-01-01"],
      ["hourly", [0, 1, null, 3], "hours since 2000-01-01"],
      ["numbers", [0.1, null, 0.25, 0.3], "m"],
    ];
    for (const [what, values, units] of cases) {
      const { shown, complete } = againstComplete(values, units);
      assert.deepStrictEqual(shown, complete, what);
      assert.ok(shown.every((t) => t && t !== COORDINATE_GAP), `${what}: ${shown.join(", ")}`);
    }
    assert.strictEqual(againstComplete([0, null, 0.041015625], "days since 2000-01-01").shown[1], "2000-01-01 00:59:04");
    // A calendar is read as on a whole axis.
    const { shown, complete } = againstComplete([0, null, 360], "days since 2000-01-01", "360_day");
    assert.deepStrictEqual(shown, complete);
    assert.strictEqual(shown[1], "2001-01-01");
  });

  test("a depth axis with a gap reads its values with their units", () => {
    assert.deepStrictEqual(labels(gapped([5, null], "m")), ["5 m", COORDINATE_GAP]);
    // A value of 0 that is present reads as 0, and a gap's 0 is no value.
    assert.deepStrictEqual(labels(gapped([0, null, 2], "m")), ["0 m", COORDINATE_GAP, "2 m"]);
  });

  test("a time not dated reads as numbers, and carries its reason", () => {
    const note = "not shown as a date: its calendar is one the file defines with month_lengths";
    const gaps = gapped([0, null, 30], "days since 2000-01-01", { notDated: note });
    assert.deepStrictEqual(labels(gaps), ["0 days since 2000-01-01", COORDINATE_GAP, "30 days since 2000-01-01"]);
    assert.strictEqual(gappedAxis(gaps).notDated, note);
    // A calendar that is a number gives its own note, which stands in.
    const numeric = gapped([0, null], "days since 2000-01-01", {
      calendar: "360",
      calendarNotDated: "not shown as a date: its calendar is not text",
    });
    assert.strictEqual(gappedAxis(numeric).notDated, "not shown as a date: its calendar is not text");
    assert.strictEqual(gappedCoordinate(numeric, 0), "0 days since 2000-01-01");
  });
});
