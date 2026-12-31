// The color bar's ticks and layout (#1064), in plain mocha: the rules the
// bar on screen and the bar in an exported PNG share. The Electron suite
// (colorbar.test.ts there) holds the panel to them through the real page.

import * as assert from "assert";

import {
  CAPTION_SEPARATOR,
  colorbarCaption,
  COLORBAR_EXPORT_MOST_HEIGHT,
  colorbarExportHeight,
  colorbarLeastHeight,
  colorbarRecord,
  type ColorbarSpec,
  colorbarTicks,
  layoutColorbar,
  NO_DATA_LABEL,
  NO_DATA_OR_NON_POSITIVE_LABEL,
} from "../../webview/render-panel/colorbar";

const MINUS = "−";

/** A text measure of 6 px a character, as an 11 px font roughly is. */
const measure = (t: string) => t.length * 6;

const texts = (s: Parameters<typeof colorbarTicks>[0]) => colorbarTicks(s).map((t) => t.text);

function spec(over: Partial<ColorbarSpec> = {}): ColorbarSpec {
  return {
    kind: "continuous",
    scale: { min: 210.4, max: 309.7, log10: false, center: null },
    stops: ["#000000", "#ffffff"],
    above: false,
    below: false,
    noData: false,
    nonPositive: false,
    units: "K",
    name: "Viridis",
    ...over,
  };
}

suite("The color bar is an axis (#1064)", () => {
  test("ticks are the range's ends and round values between, written as the ends are", () => {
    assert.deepStrictEqual(texts({ min: 210.4, max: 309.7, log10: false, center: null }), [
      "309.7", "300.0", "280.0", "260.0", "240.0", "220.0", "210.4",
    ]);
    assert.deepStrictEqual(texts({ min: 0, max: 5, log10: false, center: null }), ["5.000", "4.000", "3.000", "2.000", "1.000", "0.000"]);
    // A field of whole numbers drops the padding zeros (#1950).
    assert.deepStrictEqual(texts({ min: 0, max: 5, log10: false, center: null, whole: true }), ["5", "4", "3", "2", "1", "0"]);
    // And is ticked at whole numbers only: no 0.2 steps on a 0/1 mask, no
    // halves on 0 to 2, no 2.5 steps on 0 to 12.
    const whole = (min: number, max: number, log10 = false) => texts({ min, max, log10, center: null, whole: true });
    assert.deepStrictEqual(whole(0, 1), ["1", "0"]);
    assert.deepStrictEqual(whole(0, 2), ["2", "1", "0"]);
    assert.deepStrictEqual(whole(0, 3), ["3", "2", "1", "0"]);
    assert.ok(whole(0, 12).every((t) => /^\d+$/.test(t)), JSON.stringify(whole(0, 12)));
    assert.ok(whole(1, 20, true).every((t) => /^\d+$/.test(t)), JSON.stringify(whole(1, 20, true)));
    // Ends four figures read alike take decimals, and the values between
    // with them (#1474).
    assert.deepStrictEqual(texts({ min: 101325.12, max: 101325.18, log10: false, center: null }), [
      "101325.18", "101325.16", "101325.14", "101325.12",
    ]);
    // Negative values take a true minus sign.
    assert.ok(texts({ min: -30, max: 30, log10: false, center: null }).includes(`${MINUS}20.00`));
  });

  test("each tick sits where the ramp paints its value", () => {
    const ticks = colorbarTicks({ min: 0, max: 5, log10: false, center: null });
    for (const t of ticks) assert.ok(Math.abs(t.at - t.value / 5) < 1e-12, `${t.text} at ${t.at}`);
    assert.deepStrictEqual([ticks[0].end, ticks[ticks.length - 1].end], ["max", "min"]);
  });

  test("a log10 bar is ticked at powers of ten, placed by their logarithm", () => {
    const ticks = colorbarTicks({ min: 0.01, max: 1000, log10: true, center: null });
    assert.deepStrictEqual(ticks.map((t) => t.value), [1000, 100, 10, 1, 0.1, 0.01]);
    assert.deepStrictEqual(ticks.map((t) => Math.round(t.at * 1000) / 1000), [1, 0.8, 0.6, 0.4, 0.2, 0]);
    // Under three decades, 1, 2 and 5 times a power of ten.
    assert.deepStrictEqual(colorbarTicks({ min: 0.5, max: 20, log10: true, center: null }).map((t) => t.value), [20, 10, 5, 2, 1, 0.5]);
    // Many decades, every other one.
    const wide = colorbarTicks({ min: 1e-6, max: 1e6, log10: true, center: null }).map((t) => t.value);
    assert.ok(wide.length <= 9 && wide.includes(1), wide.join(", "));
    // A narrow log range falls back to round values, still placed by log.
    const narrow = colorbarTicks({ min: 2, max: 3, log10: true, center: null });
    const two5 = narrow.find((t) => t.value === 2.6);
    assert.ok(two5 && Math.abs(two5.at - Math.log10(1.3) / Math.log10(1.5)) < 1e-12);
  });

  test("a diverging map's center is a tick, placed first after the ends", () => {
    const ticks = colorbarTicks({ min: 263.15, max: 283.15, log10: false, center: 273.15 });
    const center = ticks.find((t) => t.center);
    assert.ok(center && center.value === 273.15 && center.at === 0.5, JSON.stringify(ticks));
    // On a short bar the center outlives its neighbors.
    const layout = layoutColorbar(spec({ scale: { min: 263.15, max: 283.15, log10: false, center: 273.15 } }), 50, 11, measure);
    assert.deepStrictEqual(layout.ticks.map((t) => t.value), [283.15, 273.15, 263.15]);
  });

  test("a constant field is one label, at the middle", () => {
    assert.deepStrictEqual(colorbarTicks({ min: 4, max: 4, log10: false, center: null }).map((t) => [t.text, t.at]), [["4.000", 0.5]]);
    // Ends that differ past every figure the bar writes are one value too (#1677).
    assert.strictEqual(colorbarTicks({ min: 1e22, max: 1e22 * (1 + 1e-15), log10: false, center: null }).length, 1);
    const layout = layoutColorbar(spec({ scale: { min: 4, max: 4, log10: false, center: null } }), 200, 11, measure);
    assert.strictEqual(layout.ticks.length, 1);
    assert.ok(Math.abs(layout.ticks[0].top + layout.lineH / 2 - 100) < 1, "centered");
  });

  test("labels never overlap, at any height, and the max label always stays", () => {
    for (let h = 1; h <= 400; h += 1) {
      const layout = layoutColorbar(spec(), h, 11, measure);
      const boxes = layout.ticks.map((t) => [t.top, t.top + layout.lineH]);
      for (let i = 1; i < boxes.length; i++) {
        assert.ok(boxes[i][0] >= boxes[i - 1][1], `${h}px: ${JSON.stringify(boxes)}`);
      }
      assert.strictEqual(layout.ticks[0].end, "max", `${h}px keeps the max`);
      if (h >= layout.lineH) assert.ok(boxes.every((b) => b[0] >= 0 && b[1] <= h + 1e-9), `${h}px: inside`);
    }
    // Tall enough, every round value has its label.
    assert.strictEqual(layoutColorbar(spec(), 300, 11, measure).ticks.length, 7);
    // Too short for two, the max alone.
    assert.deepStrictEqual(layoutColorbar(spec(), 20, 11, measure).ticks.map((t) => t.end), ["max"]);
  });

  test("the column's width does not follow its height", () => {
    const widths = new Set([20, 39, 120, 700].map((h) => layoutColorbar(spec(), h, 11, measure).width));
    assert.strictEqual(widths.size, 1);
  });

  test("values past an end get a triangle, and the ramp gives it room", () => {
    const plain = layoutColorbar(spec(), 200, 11, measure);
    assert.deepStrictEqual([plain.above, plain.below, plain.ramp], [null, null, { top: 0, bottom: 200 }]);
    const both = layoutColorbar(spec({ above: true, below: true }), 200, 11, measure);
    assert.ok(both.above && both.below);
    assert.deepStrictEqual(both.above, { top: 0, bottom: both.ramp.top });
    assert.deepStrictEqual(both.below, { top: both.ramp.bottom, bottom: 200 });
    assert.ok(both.ramp.top > 0 && both.ramp.bottom < 200);
    // The max and min labels sit on the ramp's ends, not the triangles' tips.
    const max = both.ticks.find((t) => t.end === "max");
    assert.ok(max && max.y === both.ramp.top);
    const up = layoutColorbar(spec({ above: true }), 200, 11, measure);
    assert.ok(up.above && up.below === null && up.ramp.bottom === 200);
  });

  test("the no-data swatch takes a row under the bar, with its label", () => {
    const layout = layoutColorbar(spec({ noData: true }), 200, 11, measure);
    assert.ok(layout.swatch);
    assert.strictEqual(layout.swatch.text, NO_DATA_LABEL);
    assert.strictEqual(layout.swatch.y + layout.swatch.h, 200);
    assert.ok(layout.bar.h <= layout.swatch.y - 4, "the bar ends above it");
    for (const t of layout.ticks) assert.ok(t.top + layout.lineH <= layout.swatch.top, `${t.text} clear of the swatch`);
    assert.strictEqual(layoutColorbar(spec(), 200, 11, measure).swatch, null);
    // An exported column is laid out tall enough for it.
    assert.strictEqual(colorbarLeastHeight(11, false), 39);
    assert.ok(colorbarLeastHeight(11, true) >= 39 + 13);
  });

  test("under log10 a swatch that stands for values at or below zero says so", () => {
    const log = { min: 1, max: 100, log10: true, center: null };
    const zeros = layoutColorbar(spec({ scale: log, noData: true, nonPositive: true }), 200, 11, measure);
    assert.strictEqual(zeros.swatch?.text, NO_DATA_OR_NON_POSITIVE_LABEL);
    assert.strictEqual(colorbarRecord(zeros).noDataLabel, "No data or ≤ 0");
    // The column is wide enough for the longer label.
    assert.ok(zeros.width >= zeros.labelX + measure(NO_DATA_OR_NON_POSITIVE_LABEL));
    const missing = layoutColorbar(spec({ scale: log, noData: true }), 200, 11, measure);
    assert.strictEqual(missing.swatch?.text, NO_DATA_LABEL);
    assert.strictEqual(colorbarRecord(missing).noDataLabel, "No data");
    assert.strictEqual(colorbarRecord(layoutColorbar(spec(), 200, 11, measure)).noDataLabel, "");
  });

  test("on a short bar the swatch never overlaps the ramp or a label, and goes when there is no room", () => {
    const flagged = spec({ noData: true, above: true, below: true });
    const wide = layoutColorbar(flagged, 200, 11, measure).width;
    for (let h = 1; h <= 80; h++) {
      const layout = layoutColorbar(flagged, h, 11, measure);
      assert.strictEqual(layout.width, wide, `${h} px: the width holds`);
      const s = layout.swatch;
      if (!s) continue;
      assert.ok(layout.bar.y + layout.bar.h <= s.y, `${h} px: the bar ends above the swatch`);
      for (const t of layout.ticks) assert.ok(t.top + layout.lineH <= s.top, `${h} px: ${t.text} clear of the swatch`);
      assert.ok(s.y >= 0 && s.y + s.h <= h, `${h} px: the swatch is inside the column`);
    }
    // Below a line of ramp and the swatch's row, no swatch.
    assert.strictEqual(layoutColorbar(flagged, 28, 11, measure).swatch, null);
    assert.ok(layoutColorbar(flagged, 40, 11, measure).swatch);
  });

  test("the caption is the field's units and the colormap with why", () => {
    assert.deepStrictEqual(
      colorbarCaption({ units: " K ", colormap: "Balance", note: "diverging, centered on 0: difference", reversed: false, log: false }),
      { units: "K", name: "Balance (diverging, centered on 0: difference)" },
    );
    assert.deepStrictEqual(
      colorbarCaption({ units: "", colormap: "Viridis", note: null, reversed: true, log: true }),
      { units: "", name: "Viridis (reversed, log₁₀)" },
    );
    // Cut to the bar's height, the full words kept for a reader.
    const layout = layoutColorbar(spec({ name: "Balance (diverging, centered on 0: difference)" }), 120, 11, measure);
    assert.ok(layout.caption);
    assert.strictEqual(layout.caption.units, "K");
    assert.ok(layout.caption.name.endsWith("…") && measure(layout.caption.units + "  ·  " + layout.caption.name) <= 120);
    assert.strictEqual(colorbarRecord(layout).name, "Balance (diverging, centered on 0: difference)");
    assert.strictEqual(layoutColorbar(spec({ units: "", name: "" }), 120, 11, measure).caption, null);
  });

  test("the record says what the bar shows", () => {
    const layout = layoutColorbar(spec({ above: true, noData: true }), 300, 11, measure);
    const r = colorbarRecord(layout);
    assert.deepStrictEqual([r.above, r.below, r.noData, r.units, r.name], [true, false, true, "K", "Viridis"]);
    assert.deepStrictEqual(r.ticks.map((t) => t.text), layout.ticks.map((t) => t.text));
  });
});

suite("An exported bar's least height (#2675)", () => {
  /** The ticks a bar keeps at `h`, and its caption as drawn. */
  const at = (sp: ColorbarSpec, h: number, only?: number[]) => {
    const l = layoutColorbar(sp, h, 11, measure, only);
    return { ticks: l.ticks.map((t) => t.value), caption: l.caption && { units: l.caption.units, name: l.caption.name } };
  };

  test("tall enough for every tick the screen kept, and no taller", () => {
    // 210.4 … 309.7 K: round values at 220 … 300 every 20 between the ends.
    const sp = spec();
    const between = colorbarTicks(sp.scale).filter((t) => !t.end).map((t) => t.value);
    assert.ok(between.length >= 4, `${between}`);
    const h = colorbarExportHeight(sp, 11, measure, between);
    assert.ok(h > colorbarLeastHeight(11, false), `grows past the three-label least: ${h}`);
    assert.strictEqual(at(sp, h, between).ticks.length, between.length + 2, "every one kept");
    assert.ok(at(sp, h - 1, between).ticks.length < between.length + 2, "one pixel less drops one");
    // Fewer on screen, a shorter bar: only those must fit.
    const two = between.slice(0, 1);
    const h2 = colorbarExportHeight(sp, 11, measure, two);
    assert.ok(h2 < h && at(sp, h2, two).ticks.length === 3, `${h2}`);
  });

  test("no ticks on screen between the ends: every candidate", () => {
    const sp = spec();
    const h = colorbarExportHeight(sp, 11, measure);
    assert.strictEqual(at(sp, h).ticks.length, colorbarTicks(sp.scale).length);
  });

  test("tall enough for the whole caption, units and name", () => {
    const sp = spec({ scale: { min: 0, max: 1, log10: false, center: null }, units: "kg m-2 s-1", name: "Viridis (reversed, log₁₀)" });
    const h = colorbarExportHeight(sp, 11, measure, []);
    assert.strictEqual(h, measure("kg m-2 s-1" + CAPTION_SEPARATOR) + measure("Viridis (reversed, log₁₀)"));
    assert.deepStrictEqual(at(sp, h, []).caption, { units: "kg m-2 s-1", name: "Viridis (reversed, log₁₀)" }, "drawn whole");
    assert.notDeepStrictEqual(at(sp, h - 1, []).caption, { units: "kg m-2 s-1", name: "Viridis (reversed, log₁₀)" }, "a pixel less cuts it");
    // Units alone, or a name alone, need only their own length.
    assert.strictEqual(colorbarExportHeight(spec({ units: "x".repeat(20), name: "" }), 11, measure, []), 120);
    assert.strictEqual(colorbarExportHeight(spec({ units: "", name: "y".repeat(20) }), 11, measure, []), 120);
  });

  test("never under the three-label least, swatch included", () => {
    const flat = spec({ scale: { min: 4, max: 4, log10: false, center: null }, units: "", name: "" });
    assert.strictEqual(colorbarExportHeight(flat, 11, measure), colorbarLeastHeight(11, false));
    assert.strictEqual(colorbarExportHeight({ ...flat, noData: true }, 11, measure), colorbarLeastHeight(11, true));
  });

  test("held to the most an export draws, quickly, on a caption or ticks that cannot fit", () => {
    const long = spec({ units: "u".repeat(5000) });
    assert.strictEqual(colorbarExportHeight(long, 11, measure, []), COLORBAR_EXPORT_MOST_HEIGHT);
    // A diverging center a hair under the max (99.99 of 100) can't be kept
    // apart from it under the most: the search gives up there and the
    // column is what the ends and the caption need, not the most.
    const near = spec({ scale: { min: 0, max: 100, log10: false, center: 99.99 } });
    assert.ok(colorbarTicks(near.scale).some((t) => t.text === "99.99"), "the center is a candidate");
    const t0 = Date.now();
    const h = colorbarExportHeight(near, 11, measure, [99.99]);
    const took = Date.now() - t0;
    assert.strictEqual(h, colorbarExportHeight(near, 11, measure, []));
    assert.ok(took < 2000, `took ${took} ms`);
  });
});
