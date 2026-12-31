// A GRIB group's sliders (#2293): the page logic that reads a group, tested
// in plain mocha (`npm run test:unit` runs it without Electron). The
// Electron suite holds the page to the same through the editor.

import * as assert from "assert";

import {
  cellAt,
  followStep,
  groupDimensionName,
  groupPlaces,
  groupPresence,
  groupStepForms,
  groupStepText,
  type PageGroup,
  shorterTimeForms,
  validTimeText,
} from "../../webview/render-panel/shared";
import { readViewRecord } from "../../webview/render-panel/view-record";

const level = (n: number) => ({ label: `${n} hPa`, number: n, time: null });
const forecast = (h: number) => ({ label: `+${h}h`, number: h, time: null });

/** A parameter at three levels by two forecasts, its cell at 500 hPa +6h
 *  missing. Messages start at `first`. */
function cube(id: string, first: number, fixed: PageGroup["fixed"] = []): PageGroup {
  const cells: PageGroup["cells"] = [];
  let m = first;
  for (let f = 0; f < 2; f++) {
    for (let l = 0; l < 3; l++) {
      if (f === 1 && l === 2) continue;
      cells.push({ message: m++, at: [f, l], validTime: f === 0 ? "2026-12-18T00:00:00Z" : "2026-12-18T06:00:00Z" });
    }
  }
  return {
    id,
    label: id,
    dimensions: [
      { kind: "forecast", values: [forecast(0), forecast(6)] },
      { kind: "level", values: [level(1000), level(850), level(500)] },
    ],
    fixed,
    cells,
  };
}

suite("A GRIB group's sliders (#2293)", () => {
  test("a cell is found by its positions, and a position no message fills finds none", () => {
    const g = cube("t", 0);
    assert.strictEqual(cellAt(g, [1, 1])?.message, 4);
    assert.strictEqual(cellAt(g, [1, 2]), undefined);
    assert.strictEqual(cellAt(g, [1]), undefined, "a position of the wrong length is not a cell");
  });

  test("a slider says its value, a forecast with its valid time, and missing where nothing is", () => {
    const g = cube("t", 0);
    assert.deepStrictEqual(groupStepText(g, 1, 1, [0, 0]), { text: "850 hPa", missing: false });
    assert.deepStrictEqual(groupStepText(g, 0, 1, [0, 0]), { text: "+6h · 2026-12-18 06:00 UTC", missing: false });
    assert.deepStrictEqual(groupStepText(g, 1, 2, [1, 0]), { text: "500 hPa · missing", missing: true });
    assert.deepStrictEqual(groupStepText(g, 0, 1, [0, 2]), { text: "+6h · missing", missing: true });
    assert.deepStrictEqual(groupPresence(g, 1, [1, 0]), [true, true, false]);
    assert.deepStrictEqual(groupPresence(g, 1, [0, 0]), [true, true, true]);
    assert.deepStrictEqual(groupPresence(g, 5, [0, 0]), [], "a dimension it does not have");
  });

  test("a slider's value shortens to fit: the year, UTC, then a forecast's valid time; never a missing cell's mark (#2702)", () => {
    const g = cube("t", 0);
    assert.deepStrictEqual(groupStepForms(g, 0, 1, [0, 0]), [
      "+6h · 2026-12-18 06:00 UTC",
      "+6h · 12-18 06:00 UTC",
      "+6h · 2026-12-18 06:00",
      "+6h · 12-18 06:00",
      "+6h",
    ]);
    assert.deepStrictEqual(groupStepForms(g, 1, 1, [0, 0]), ["850 hPa"], "a level has no shorter form");
    assert.deepStrictEqual(groupStepForms(g, 0, 1, [0, 2]), ["+6h · missing"], "a missing cell says so in every form");
    assert.deepStrictEqual(groupStepForms(g, 0, 5, [0, 0]), [""], "a position past the dimension says nothing");
    // A run's label, as Rust words it.
    const runs = (...labels: string[]): PageGroup => ({
      id: "r",
      label: "r",
      dimensions: [{ kind: "reference_time", values: labels.map((label) => ({ label, number: null, time: null })) }],
      fixed: [],
      cells: labels.map((_, i) => ({ message: i, at: [i], validTime: null })),
    });
    assert.deepStrictEqual(
      groupStepForms(runs("2026-12-16 00:00 UTC"), 0, 0, [0]),
      ["2026-12-16 00:00 UTC", "12-16 00:00 UTC", "2026-12-16 00:00", "12-16 00:00"],
      "a run, each form once",
    );
    assert.deepStrictEqual(
      groupStepForms(runs("2026-12-16 00:00 UTC", "2026-12-17 00:00 UTC"), 0, 1, [1]),
      ["2026-12-17 00:00 UTC", "12-17 00:00 UTC", "2026-12-17 00:00", "12-17 00:00"],
      "runs in one year keep apart without it",
    );
    // A year apart, the same day: without the year, either would read as
    // the other, so the year stays and only " UTC" may go.
    const yearApart = runs("2025-12-16 00:00 UTC", "2026-12-16 00:00 UTC");
    assert.deepStrictEqual(groupStepForms(yearApart, 0, 0, [0]), ["2025-12-16 00:00 UTC", "2025-12-16 00:00"]);
    assert.deepStrictEqual(groupStepForms(yearApart, 0, 1, [1]), ["2026-12-16 00:00 UTC", "2026-12-16 00:00"]);
    // Two forecasts the file words alike keep their valid times.
    const alike: PageGroup = {
      id: "a",
      label: "a",
      dimensions: [{ kind: "forecast", values: [{ label: "18–24h average", number: 24, time: null }, { label: "18–24h average", number: 30, time: null }] }],
      fixed: [],
      cells: [{ message: 0, at: [0], validTime: "2026-12-18T00:00:00Z" }, { message: 1, at: [1], validTime: "2026-12-18T06:00:00Z" }],
    };
    assert.ok(!groupStepForms(alike, 0, 0, [0]).includes("18–24h average"), "a lead that reads as another's keeps its valid time");
    // Seconds where it has them.
    assert.deepStrictEqual(shorterTimeForms("2026-12-16 00:00:30 UTC"), ["12-16 00:00:30 UTC", "2026-12-16 00:00:30", "12-16 00:00:30"]);
    assert.deepStrictEqual(shorterTimeForms("2026-12-16 00:00 UTC · missing"), ["12-16 00:00 UTC · missing", "2026-12-16 00:00 · missing", "12-16 00:00 · missing"]);
    assert.deepStrictEqual(shorterTimeForms("500 hPa"), []);
    assert.deepStrictEqual(shorterTimeForms("2026-12-16"), [], "a date with no clock or UTC is left as it is");
    assert.deepStrictEqual(shorterTimeForms("12026-12-16 00:00 UTC"), [], "nor part of a longer number");
  });

  test("dimensions are named for the slider, and a kind a later release adds as it is", () => {
    assert.deepStrictEqual(
      ["level", "forecast", "member", "reference_time", "ensemble_kind"].map(groupDimensionName),
      ["Level", "Forecast", "Member", "Run", "ensemble_kind"],
    );
    assert.strictEqual(validTimeText("2026-12-18T06:30:00Z"), "2026-12-18 06:30 UTC");
    assert.strictEqual(validTimeText("not a time"), "not a time");
  });

  test("a picked u and v follow a step within the map's group, by value, not by position", () => {
    const t = cube("t", 0);
    // U lists its levels the other way round: positions differ, values agree.
    const u: PageGroup = {
      ...cube("u", 5),
      dimensions: [
        { kind: "forecast", values: [forecast(0), forecast(6)] },
        { kind: "level", values: [level(500), level(850), level(1000)] },
      ],
    };
    const groups = [t, u];
    const places = groupPlaces(groups);
    // T 1000 hPa +0h (message 0) to 850 hPa +0h (1); U at 1000 hPa +0h is
    // its position 2, message 7, and goes to 850 hPa, message 6.
    assert.strictEqual(u.cells.find((c) => c.message === 7)?.at.join(), "0,2");
    assert.strictEqual(followStep(groups, places, 0, 1, 7), 6);
    // T 1000 hPa +0h to +6h (message 3): U has no 1000 hPa +6h, so nothing.
    assert.strictEqual(followStep(groups, places, 0, 3, 7), undefined);
    // At 850 hPa it has: message 6 goes to 9.
    assert.strictEqual(followStep(groups, places, 1, 4, 6), 9);
    // A move to another group is not a step: nothing follows.
    assert.strictEqual(followStep(groups, places, 0, 5, 7), undefined);
  });

  test("a component held at one level does not follow a step to another", () => {
    const t = cube("t", 0);
    const v: PageGroup = {
      id: "v",
      label: "v",
      dimensions: [{ kind: "forecast", values: [forecast(0), forecast(6)] }],
      fixed: [{ kind: "level", values: [level(1000)] }],
      cells: [
        { message: 10, at: [0], validTime: null },
        { message: 11, at: [1], validTime: null },
      ],
    };
    const groups = [t, v];
    const places = groupPlaces(groups);
    // T 1000 hPa +0h to +6h: V at 1000 hPa follows.
    assert.strictEqual(followStep(groups, places, 0, 3, 10), 11);
    // T 1000 to 850 hPa: V has no 850 hPa.
    assert.strictEqual(followStep(groups, places, 0, 1, 10), undefined);
  });

  test("a step between two layers that share a first surface moves the pair to the layer stepped to", () => {
    // HRRR's 0–1000 m and 0–6000 m shear layers: both read number 0.
    const layer = (top: number) => ({ label: `0-${top} m above ground`, number: 0, time: null });
    const of = (id: string, first: number, tops: number[]): PageGroup => ({
      id,
      label: id,
      dimensions: [{ kind: "level", values: tops.map(layer) }],
      fixed: [],
      cells: tops.map((_, i) => ({ message: first + i, at: [i], validTime: null })),
    });
    const t = of("t", 0, [1000, 6000]);
    const u = of("u", 2, [1000, 6000]);
    // V lists the same layers the other way round.
    const v = of("v", 4, [6000, 1000]);
    const groups = [t, u, v];
    const places = groupPlaces(groups);
    assert.strictEqual(followStep(groups, places, 0, 1, 2), 3, "U to 0-6000 m");
    assert.strictEqual(followStep(groups, places, 0, 1, 5), 4, "V to 0-6000 m");
    assert.strictEqual(followStep(groups, places, 1, 0, 4), 5, "and back");
    // U held at a third layer, also number 0, has no 0-6000 m: nothing.
    const held: PageGroup = { ...of("w", 6, [1000]), dimensions: [], fixed: [{ kind: "level", values: [layer(3000)] }], cells: [{ message: 6, at: [], validTime: null }] };
    const all = [t, held];
    assert.strictEqual(followStep(all, groupPlaces(all), 0, 1, 6), undefined);
  });

  test("a level is matched by its label as well even where no number is shared inside either group", () => {
    // The map steps to 0-1000 m; the component's group has 0-6000 m, which
    // also reads number 0, and no number repeats inside either group.
    const of = (id: string, first: number, labels: [string, number][]): PageGroup => ({
      id,
      label: id,
      dimensions: [{ kind: "level", values: labels.map(([label, number]) => ({ label, number, time: null })) }],
      fixed: [],
      cells: labels.map((_, i) => ({ message: first + i, at: [i], validTime: null })),
    });
    const t = of("t", 0, [["0-1000 m above ground", 0], ["500 m above ground", 500]]);
    const u = of("u", 2, [["0-6000 m above ground", 0], ["500 m above ground", 500]]);
    const groups = [t, u];
    const places = groupPlaces(groups);
    assert.strictEqual(followStep(groups, places, 0, 1, 2), 3, "to 500 m, which both have");
    assert.strictEqual(followStep(groups, places, 1, 0, 3), undefined, "0-1000 m is not 0-6000 m");
  });

  test("a forecast number two values share is matched by its label as well, and found once or not at all", () => {
    const t: PageGroup = {
      id: "t",
      label: "t",
      dimensions: [{ kind: "forecast", values: [forecast(0), forecast(6)] }],
      fixed: [],
      cells: [{ message: 0, at: [0], validTime: null }, { message: 1, at: [1], validTime: null }],
    };
    // Two values numbered 6 that the labels do not tell from +6h.
    const u: PageGroup = {
      id: "u",
      label: "u",
      dimensions: [{ kind: "forecast", values: [forecast(0), { label: "0-6h avg", number: 6, time: null }, { label: "3-6h avg", number: 6, time: null }] }],
      fixed: [],
      cells: [0, 1, 2].map((i) => ({ message: 10 + i, at: [i], validTime: null })),
    };
    const groups = [t, u];
    assert.strictEqual(followStep(groups, groupPlaces(groups), 0, 1, 10), undefined);
  });

  test("a saved view keeps a well-formed group, and leaves a malformed one out", () => {
    const record = (group: unknown) => ({ version: 1, selection: { kind: "message", index: 2, key: null, group } });
    const read = (group: unknown) => {
      const r = readViewRecord(record(group));
      assert.strictEqual(r.status, "read");
      const sel = (r as { record: { selection?: { group?: unknown } } }).record.selection;
      return sel?.group;
    };
    assert.deepStrictEqual(read({ id: "g1", at: { level: 2, forecast: 0 } }), { id: "g1", at: { level: 2, forecast: 0 } });
    assert.strictEqual(read({ id: "g1", at: { level: -1 } }), undefined);
    assert.strictEqual(read({ id: "", at: {} }), undefined);
    assert.strictEqual(read("g1"), undefined);
  });
});
