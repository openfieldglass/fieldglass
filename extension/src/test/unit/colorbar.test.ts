// The color bar's ticks and layout (#1064), in plain mocha: the rules the
// bar on screen and the bar in an exported PNG share. The Electron suite
// (colorbar.test.ts there) holds the panel to them through the real page.

import * as assert from "assert";

import {
  CAPTION_SEPARATOR,
  colorbarCaption,
  COLORBAR_EXPORT_END_GAP,
  COLORBAR_EXPORT_MOST_HEIGHT,
  COLORBAR_EXPORT_TICK_GAP,
  colorbarExportHeight,
  colorbarExportTicks,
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
  const at = (sp: ColorbarSpec, h: number, only?: number[], font = 11) => {
    const l = layoutColorbar(sp, h, font, measure, only);
    return { ticks: l.ticks.map((t) => t.value), caption: l.caption && { units: l.caption.units, name: l.caption.name } };
  };
  const bare = (scale: ColorbarSpec["scale"], over: Partial<ColorbarSpec> = {}) => spec({ scale, units: "", name: "", ...over });

  test("sized for the round values clear of the ends and of each other", () => {
    // The issue's field, 270.5 to 311.1 K: 310 is 0.027 of the ramp from the
    // max, so it is left out; 280, 290 and 300 are kept.
    assert.deepStrictEqual(colorbarExportTicks({ min: 270.5, max: 311.1, log10: false, center: null }), [311.1, 300, 290, 280, 270.5]);
    // 0.15 from an end is kept, closer is not: on −15 … 85, 0 sits 0.15 from
    // the min and stays, 80 sits 0.05 from the max and goes.
    assert.deepStrictEqual(colorbarExportTicks({ min: -15, max: 85, log10: false, center: null }), [85, 60, 40, 20, 0, -15]);
    // A diverging center 0.01 from 100 is left out.
    const near = { min: 0, max: 100, log10: false, center: 99.99 };
    assert.ok(colorbarTicks(near).some((t) => t.center), "the center is a candidate");
    assert.ok(!colorbarExportTicks(near).includes(99.99));
    // A center comes before the round values, and one within 0.1 of it goes.
    const centered = colorbarExportTicks({ min: -9, max: 11, log10: false, center: 1 });
    assert.ok(centered.includes(1) && !centered.includes(0), `${centered}`);
    // Also one above it, which top down would come first: 5 beside 4.5.
    const above = colorbarExportTicks({ min: -9, max: 11, log10: false, center: 4.5 });
    assert.ok(above.includes(4.5) && !above.includes(5), `${above}`);
    assert.strictEqual(COLORBAR_EXPORT_END_GAP, 0.15);
    assert.strictEqual(COLORBAR_EXPORT_TICK_GAP, 0.1);
  });

  test("the height is the field's alone: values do not move it", () => {
    const heights = new Set(
      [[270.5, 311.1], [210.4, 309.7], [-1.8, 31.4], [-1.8, 33.2], [0, 1], [1700000000, 1700000001]].map(([min, max]) =>
        colorbarExportHeight(spec({ scale: { min, max, log10: false, center: null } }), 11, measure)),
    );
    assert.deepStrictEqual([...heights], [172], "150 px of ramp and an 11 px triangle's room at each end, at 11 px");
    // A step whose cells run past a fixed range, with a triangle at either
    // end or both, is as tall as one inside it; the swatch's row adds to it.
    const s = { min: 0, max: 1, log10: false, center: null };
    for (const over of [{ above: true }, { below: true }, { above: true, below: true }]) {
      assert.strictEqual(colorbarExportHeight(bare(s, over), 11, measure), colorbarExportHeight(bare(s), 11, measure), JSON.stringify(over));
    }
    assert.strictEqual(colorbarExportHeight(bare(s, { noData: true }), 11, measure), 172 + 13 + 6);
  });

  test("a bar that tall keeps every value it is sized for, on any range", () => {
    // Ranges whose round values land anywhere on the ramp, linear and log10,
    // with and without triangles, a swatch and a center: each keeps all of
    // colorbarExportTicks, and at a pixel less of ramp some range does not.
    let tight = false;
    const scales: Array<ColorbarSpec["scale"]> = [];
    for (let lo = -50; lo <= 0; lo += 0.37) for (const span of [1, 3.3, 7, 10, 41, 99.9, 250]) scales.push({ min: lo, max: lo + span, log10: false, center: null });
    for (let k = 1; k < 60; k++) scales.push({ min: 0.01 * k, max: 300 * k, log10: true, center: null });
    for (let c = -9; c <= 11; c += 0.25) scales.push({ min: -9, max: 11, log10: false, center: c });
    for (const scale of scales) {
      for (const over of [{}, { above: true, below: true }, { noData: true }]) {
        const sp = bare(scale, over);
        const want = colorbarExportTicks(scale);
        const h = colorbarExportHeight(sp, 11, measure);
        assert.deepStrictEqual(at(sp, h, want).ticks, want, `${JSON.stringify(scale)} ${JSON.stringify(over)} at ${h}`);
        if (at(sp, h - 1, want).ticks.length < want.length) tight = true;
      }
    }
    assert.ok(tight, "some range needs every pixel of it");
  });

  test("a center a hair under the tick gap from a round value is not sized for", () => {
    // A center at 0.6 + 0.1 (0.7000000000000001) puts 0.6 and 0.8 a rounding
    // error either side of 0.1 from it. The layout can't fit a pair closer
    // than 0.1 at the ramp's 15 px, so the one under 0.1 is left out; with a
    // tolerance on the gap both were sized for and the layout dropped 0.8.
    const scale = { min: 0, max: 1, log10: false, center: 0.6 + 0.1 };
    const want = colorbarExportTicks(scale);
    assert.ok(!(want.includes(0.6) && want.includes(0.8)), `${want}`);
    const ats = colorbarTicks(scale).filter((t) => !t.end && want.includes(t.value)).map((t) => t.at);
    for (const a of ats) for (const b of ats) assert.ok(a === b || Math.abs(a - b) >= COLORBAR_EXPORT_TICK_GAP, `${a} and ${b}`);
    for (const over of [{}, { above: true, below: true }]) {
      const sp = bare(scale, over);
      assert.deepStrictEqual(at(sp, colorbarExportHeight(sp, 11, measure), want).ticks, want, JSON.stringify(over));
    }
    // Every center a tick gap, give or take a rounding error, from a round
    // value, on ranges of several sizes: all that is sized for is kept.
    let cases = 0;
    for (const [min, max] of [[0, 1], [0, 10], [-5, 5], [0, 100], [270.5, 311.1], [-38.6, 57.7], [0.001, 0.009]]) {
      const span = max - min;
      for (const t of colorbarTicks({ min, max, log10: false, center: null }).filter((x) => !x.end)) {
        for (const c of [t.value + 0.1 * span, t.value - 0.1 * span, t.value + span / 10, t.value - span / 10]) {
          if (!(c > min && c < max)) continue;
          const sc = { min, max, log10: false, center: c };
          const ticks = colorbarExportTicks(sc);
          for (const over of [{}, { above: true, below: true }, { noData: true }]) {
            const sp = bare(sc, over);
            assert.deepStrictEqual(at(sp, colorbarExportHeight(sp, 11, measure), ticks).ticks, ticks, `${JSON.stringify(sc)} ${JSON.stringify(over)}`);
            cases++;
          }
        }
      }
    }
    assert.ok(cases > 100, `${cases} cases`);
  });

  test("the ramp's room for the tick gap also clears a label from the end's, at any font", () => {
    for (const font of [8, 11, 13, 16, 24, 40]) {
      const lineH = Math.round(font * 1.2);
      const ramp = Math.ceil((lineH + 2) / COLORBAR_EXPORT_TICK_GAP);
      assert.ok(COLORBAR_EXPORT_END_GAP * ramp >= 1.5 * lineH + 2, `${font}px: ${ramp}`);
      const tri = Math.round(Math.round(font * 1.3) * 0.8);
      assert.strictEqual(colorbarExportHeight(bare({ min: 0, max: 1, log10: false, center: null }), font, measure), Math.max(ramp + 2 * tri, colorbarLeastHeight(font, false)));
    }
  });

  test("the PNG ticks what the screen kept that fits", () => {
    // A tall screen bar kept 310 beside 311.1 as well: at the export's height
    // the five sized for stay, and 310 goes if it does not fit.
    const sp = spec({ scale: { min: 270.5, max: 311.1, log10: false, center: null } });
    const h = colorbarExportHeight(sp, 11, measure);
    const kept = at(sp, h, [310, 300, 290, 280]).ticks;
    for (const v of colorbarExportTicks(sp.scale)) assert.ok(kept.includes(v), `${v} in ${kept}`);
  });

  test("tall enough for the whole caption, units and name", () => {
    const s = { min: 0, max: 1, log10: false, center: null };
    const sp = spec({ scale: s, units: "kg m-2 s-1 of some long kind", name: "Viridis (reversed, log₁₀)" });
    const h = colorbarExportHeight(sp, 11, measure);
    assert.strictEqual(h, measure("kg m-2 s-1 of some long kind" + CAPTION_SEPARATOR) + measure("Viridis (reversed, log₁₀)"));
    assert.ok(h > 172, "longer than the bar's room");
    assert.deepStrictEqual(at(sp, h).caption, { units: "kg m-2 s-1 of some long kind", name: "Viridis (reversed, log₁₀)" }, "drawn whole");
    assert.notDeepStrictEqual(at(sp, h - 1).caption, { units: "kg m-2 s-1 of some long kind", name: "Viridis (reversed, log₁₀)" }, "a pixel less cuts it");
    // Units alone, or a name alone, need only their own length.
    assert.strictEqual(colorbarExportHeight(bare(s, { units: "x".repeat(30) }), 11, measure), 180);
    assert.strictEqual(colorbarExportHeight(bare(s, { name: "y".repeat(30) }), 11, measure), 180);
  });

  test("never under the three-label least, and held to the most", () => {
    const s = { min: 0, max: 1, log10: false, center: null };
    assert.ok(colorbarExportHeight(bare(s), 11, measure) >= colorbarLeastHeight(11, false));
    assert.ok(colorbarExportHeight(bare(s, { noData: true }), 11, measure) >= colorbarLeastHeight(11, true));
    assert.strictEqual(colorbarExportHeight(spec({ units: "u".repeat(5000) }), 11, measure), COLORBAR_EXPORT_MOST_HEIGHT);
    assert.strictEqual(colorbarExportHeight(bare(s), 700, measure), COLORBAR_EXPORT_MOST_HEIGHT, "a huge font");
  });
});
