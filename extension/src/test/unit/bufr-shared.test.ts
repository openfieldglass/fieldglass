// The BUFR page's words and rows (#1998), tested in plain mocha:
// `npm run test:unit` runs it without Electron. The Electron suite runs this
// file too.

import * as assert from "assert";

import type { ReportElement, ReportEntry } from "../../api.generated";
import {
  descriptorText,
  drawable,
  elementLabel,
  firstMeasured,
  leftOutText,
  meaningText,
  pointLine,
  pointsSummary,
  reportRows,
  valueText,
} from "../../webview/bufr/shared";

const element = (descriptor: number, rank: number, kind: ReportElement["kind"], reports: number, name = "x"): ReportElement => ({
  element: { descriptor, rank },
  name,
  unit: "K",
  kind,
  reports,
});

suite("BUFR page logic, without Electron (#1998)", () => {
  test("a descriptor reads as WMO writes it", () => {
    assert.strictEqual(descriptorText(12101), "0 12 101");
    assert.strictEqual(descriptorText(301011), "3 01 011");
  });

  test("text loses its padding; a missing value says so", () => {
    assert.strictEqual(valueText({ kind: "text", text: "HOHENPEISSENBERG    " }), "HOHENPEISSENBERG");
    assert.strictEqual(valueText({ kind: "missing" }), "missing");
  });

  test("a coded figure with no bundled table says so rather than leave the cell empty", () => {
    const figure = { kind: "number" as const, number: 4 };
    assert.strictEqual(meaningText(null, "Common Code table C-1", figure), "(no table bundled)");
    assert.strictEqual(meaningText(null, "Code table", figure), "(no table bundled)");
    assert.strictEqual(meaningText(null, "K", figure), "");
    assert.strictEqual(meaningText(["Manned"], "Code table", figure), "Manned");
    assert.strictEqual(meaningText([], "Code table", figure), "(not in the table)");
  });

  test("a replication nests its repetitions and their entries", () => {
    const t = (rank: number): ReportEntry => ({
      kind: "element",
      descriptor: 12101,
      rank,
      name: "Temperature",
      unit: "K",
      value: { kind: "number", number: 270 + rank },
      meanings: null,
    }) as ReportEntry;
    const rows = reportRows([
      t(1),
      { kind: "replication", descriptor: 101000, factor: 31001, count: 2, repetitions: [[t(2)], [t(3)]] } as ReportEntry,
    ]);
    assert.deepStrictEqual(
      rows.map((r) => [r.kind, r.depth, r.rank]),
      [
        ["element", 0, 1],
        ["replication", 0, null],
        ["repetition", 1, null],
        ["element", 2, 2],
        ["repetition", 1, null],
        ["element", 2, 3],
      ],
    );
    assert.strictEqual(rows[1].name, "Replication, 2 times (delayed, factor 0 31 001)");
  });

  test("text elements aren't offered; the map starts on the first measured one", () => {
    assert.ok(!drawable({ kind: "character" }));
    assert.ok(drawable({ kind: "code_table" }));
    const list = [element(5001, 1, "numeric", 3), element(1015, 1, "character", 3), element(12101, 1, "numeric", 0), element(12101, 2, "numeric", 2)];
    assert.deepStrictEqual(firstMeasured(list), { descriptor: 12101, rank: 2 });
    assert.strictEqual(firstMeasured(list.slice(0, 2)), null);
    assert.strictEqual(elementLabel(element(12101, 1, "numeric", 1, "Temperature")), "Temperature (K) · 0 12 101 #1 · 1 report with a value");
  });

  test("the map's summary names the count and both extremes with their stations", () => {
    const points = [
      { message: 1, subset: 0, lat: 47.8, lon: 9.6, value: 279.55 },
      { message: 6, subset: 0, lat: 52.1, lon: 13.4, value: 275.75 },
      { message: 2, subset: 1, lat: 50, lon: 8, value: null },
    ];
    const text = pointsSummary(points, "K");
    assert.match(text, /^3 stations, 1 with no value\./, text);
    assert.match(text, /Minimum 275\.75 K at .*\(message 6, subset 0\)/, text);
    assert.match(text, /Maximum 279\.55 K at .*\(message 1, subset 0\)/, text);
    assert.match(pointLine(points[2], "K"), /^Message 2, subset 1: no value at /);
    // Stations outside the view are counted among the stations, not as drawn.
    assert.match(pointsSummary(points, "K", 2), /^3 stations, 2 outside this view and 1 with no value\./);
  });

  test("a station Web Mercator can't draw, a South Pole one, is counted outside the view", () => {
    // `pointsMap` gives it no pixel on Web Mercator; the page counts each
    // station with none as outside this view.
    const pole = { message: 0, subset: 0, lat: -90, lon: 0, value: 230 };
    const text = pointsSummary([pole, { message: 0, subset: 1, lat: -75, lon: 20, value: 240 }], "K", 1);
    assert.match(text, /^2 stations, 1 outside this view\. Minimum 230 K at .*\(message 0, subset 0\)/, text);
  });

  test("reports with no position are counted under the map", () => {
    assert.strictEqual(leftOutText(9, []), "9 reports with this element have no position, so they aren't drawn.");
    assert.strictEqual(leftOutText(1, []), "1 report with this element has no position, so it isn't drawn.");
    assert.strictEqual(leftOutText(0, []), "");
  });
});
