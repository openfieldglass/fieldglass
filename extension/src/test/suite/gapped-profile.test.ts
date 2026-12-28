// A line along a vertical axis missing some of its coordinates is drawn as a
// profile (#2616).
//
// A profile places each point by its coordinate, and a gap has none. So the
// coordinates the axis has place their points and set the order up the page,
// the way its `positive` says, and a point with no coordinate is left out:
// the line is broken there, as at missing data, and the caption says how many
// points were not drawn. Before, the line along such an axis was drawn
// across the page by index, as a line along an axis with no coordinates is.
//
// Each case is a classic NetCDF file whose vertical coordinate has a
// `_FillValue` at the gaps, opened in the real editor and drawn in the real
// panel.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";

import { loadNative } from "../../native";
import { classicNetcdf, isType, type LinePlotGeometry, openEditor, openReal, type PageState, provider } from "./real-panel";

const FILL = -999;

interface Drawn {
  state: PageState;
  plot: LinePlotGeometry;
  caption: string;
  vertical: { positive: string | null; logPressure: boolean } | null | undefined;
}

/** The line along `level` at a cell of `v(level, lat, lon)`, where `level`
 *  holds `levels` (`FILL` at a gap) with `attrs`, and `v` is `values[k]` at
 *  every cell of level `k`, with `valueAttrs`. */
async function drawn(
  levels: number[],
  attrs: Record<string, string | number>,
  values: number[],
  valueAttrs: Record<string, string | number> = {},
): Promise<Drawn> {
  const n = levels.length;
  const bytes = classicNetcdf(
    [["level", n], ["lat", 2], ["lon", 2]],
    [
      { name: "level", dims: ["level"], attrs: { ...attrs, _FillValue: FILL }, values: levels },
      { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: [0, 10] },
      { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: [0, 10] },
      { name: "v", dims: ["level", "lat", "lon"], attrs: { units: "K", ...valueAttrs }, values: values.flatMap((x) => [x, x, x, x]) },
    ],
  );
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2616-"));
  const file = path.join(dir, "profile.nc");
  fs.writeFileSync(file, bytes);
  const native = loadNative();
  assert.ok(native, "native binding required");
  const handle = native.open(bytes);
  const v = handle.variables().find((x) => x.name === "v");
  assert.ok(v, "the file has v");
  const axis = handle.axisValues(v.index, 0);
  const vertical = axis.coordinates ? axis.vertical : axis.coordinatesWithGaps?.vertical;
  const p = await provider();
  const editor = await openEditor(p, file);
  const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: v.index }));
  try {
    await panel.waitSent(isType("gridReady"), 0, "v drawn");
    const from = panel.sent.length;
    await panel.probe(0.5, 0.5);
    await panel.drive([{ id: "line-toggle", checked: true }, { id: "line-axis", value: 0 }]);
    await panel.waitSent(isType("lineResult"), from, "the line along level");
    const state = await panel.drive([]);
    const plot = state.linePlot?.plot;
    assert.ok(plot, "the plot is drawn");
    return { state, plot, caption: state.linePlot?.caption ?? "", vertical };
  } finally {
    panel.dispose();
    editor.close();
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

const at = (d: Drawn, index: number) => {
  const p = d.plot.points.find((q) => q.index === index);
  assert.ok(p, `point ${index} is drawn`);
  return p;
};
const indices = (d: Drawn) => d.plot.points.map((q) => q.index);
/** The line's runs: one `M` each. */
const runs = (d: Drawn) => (d.plot.path.match(/M/g) ?? []).length;

suite("A line along a vertical axis with gaps is drawn as a profile (#2616)", function () {
  this.timeout(120_000);

  test("a pressure with a missing level: the others on log pressure, the line broken at the gap", async () => {
    const d = await drawn([1000, FILL, 500, 250, 100], { units: "hPa", positive: "down" }, [290, 280, 270, 250, 220]);
    assert.strictEqual(d.vertical?.logPressure, true, "the addon says the axis is a pressure");
    assert.strictEqual(d.plot.profile, true, "drawn as a profile, not across by index");
    assert.deepStrictEqual(indices(d), [0, 2, 3, 4], "the level with no coordinate is not drawn");
    assert.strictEqual(runs(d), 2, `broken at the gap: ${d.plot.path}`);
    const surface = at(d, 0);
    const top = at(d, 4);
    assert.ok(surface.y > top.y + 50, `1000 hPa (y ${surface.y}) is below 100 hPa (y ${top.y})`);
    // Log pressure: 500 hPa is log10(2) of the way up from 1000 to 100.
    const f = (surface.y - at(d, 2).y) / (surface.y - top.y);
    assert.ok(Math.abs(f - Math.log10(2)) < 0.02, `500 hPa sits ${f} of the way up`);
    // The value across: warmer at the surface.
    assert.ok(surface.x > top.x, "warm to the right of cold");
    const ticks = d.plot.y.map((l) => l.text);
    assert.ok(ticks.length >= 2, `levels labeled: ${ticks}`);
    assert.ok(ticks.every((t) => ["1000", "500", "250", "100"].includes(t)), `every tick is a level it has: ${ticks}`);
    // Each beside its own level's point, not at the level's index.
    for (const label of d.plot.y) {
      const center = (label.box.top + label.box.bottom) / 2;
      const point = at(d, [1000, FILL, 500, 250, 100].indexOf(Number(label.text)));
      assert.ok(Math.abs(center - point.y) < 1.5, `"${label.text}" (y ${center}) is beside its point (y ${point.y})`);
    }
    assert.ok(d.plot.rule, "the slice on screen, at 1000 hPa, is marked");
    assert.ok(Math.abs(d.plot.rule.y1 - surface.y) < 1, "across the profile at 1000 hPa");
    assert.match(d.caption, /^v across level \(hPa\) · 220 to 290 K · 4 of 5 points · 1 point with no level value is not drawn$/);
  });

  test("a depth with gaps at both ends: surface at the top, round ticks, and no rule at a slice with no depth", async () => {
    const d = await drawn([FILL, 10, 50, 200, FILL], { units: "m", positive: "down" }, [20, 18, 12, 6, 4]);
    assert.strictEqual(d.vertical?.positive, "down");
    assert.strictEqual(d.vertical?.logPressure, false);
    assert.strictEqual(d.plot.profile, true);
    assert.deepStrictEqual(indices(d), [1, 2, 3]);
    assert.strictEqual(runs(d), 1, "one run between the gaps");
    assert.ok(at(d, 1).y < at(d, 3).y - 50, "10 m above 200 m");
    // Linear: 50 m is 40/190 of the way down from 10 to 200.
    const f = (at(d, 2).y - at(d, 1).y) / (at(d, 3).y - at(d, 1).y);
    assert.ok(Math.abs(f - 40 / 190) < 0.02, `50 m sits ${f} of the way down`);
    // Round depths from the depths it has, as on an axis with every one.
    const ticks = d.plot.y.map((l) => l.text);
    assert.ok(ticks.length >= 2 && ticks.every((t) => Number(t) % 10 === 0), `round depths: ${ticks}`);
    assert.ok(ticks.some((t) => ![10, 50, 200].includes(Number(t))), `a depth between the stored ones: ${ticks}`);
    // The slice on screen is the first level, which has no depth to mark.
    assert.strictEqual(d.plot.rule, null, "no rule at a slice with no place on the profile");
    assert.match(d.caption, / · 3 of 5 points · 2 points with no level value are not drawn$/);
  });

  test("data only at the level with no coordinate: nothing to draw, and the caption says why", async () => {
    const d = await drawn([1000, FILL, 500], { units: "hPa", positive: "down" }, [FILL, 280, FILL], { _FillValue: FILL });
    assert.strictEqual(d.plot.profile, true);
    assert.deepStrictEqual(indices(d), []);
    assert.strictEqual(
      d.caption,
      "v across level (hPa): no data where level has a value · 1 point with no level value is not drawn.",
    );
  });

  test("a value at a level with no coordinate sets neither the scale nor the stated range", async () => {
    const d = await drawn([1000, FILL, 500], { units: "hPa", positive: "down" }, [290, 9999, 270]);
    assert.deepStrictEqual(indices(d), [0, 2]);
    assert.ok(Math.abs(at(d, 0).x - at(d, 2).x) > 50, `290 K and 270 K are told apart: ${at(d, 0).x}, ${at(d, 2).x}`);
    const ticks = d.plot.x.map((l) => Number(l.text.replace("\u2212", "-")));
    assert.ok(ticks.every((t) => t >= 270 && t <= 290), `the value ticks span the drawn values: ${ticks}`);
    assert.match(d.caption, /^v across level \(hPa\) · 270 to 290 K · 2 of 3 points · 1 point with no level value is not drawn$/);
  });

  test("one level with a coordinate: a profile of one point", async () => {
    const d = await drawn([FILL, FILL, 500], { units: "hPa", positive: "down" }, [290, 280, 270]);
    assert.strictEqual(d.plot.profile, true);
    assert.deepStrictEqual(indices(d), [2]);
    assert.deepStrictEqual(d.plot.y.map((l) => l.text), ["500"]);
    assert.match(d.caption, / · 1 of 3 points · 2 points with no level value are not drawn$/);
  });

  test("levels out of order are each placed at their own value", async () => {
    const d = await drawn([1000, FILL, 500, 700], { units: "hPa", positive: "down" }, [290, 280, 260, 270]);
    assert.strictEqual(d.plot.profile, true);
    assert.deepStrictEqual(indices(d), [0, 2, 3]);
    const [p1000, p500, p700] = [at(d, 0), at(d, 2), at(d, 3)];
    assert.ok(p1000.y > p700.y && p700.y > p500.y, `700 hPa between 1000 and 500: ${p1000.y}, ${p700.y}, ${p500.y}`);
  });

  test("no level with a coordinate: drawn across by index, as an axis with no coordinates", async () => {
    // With no coordinate the addon has nothing to read the axis from, so
    // nothing says it is vertical.
    const d = await drawn([FILL, FILL, FILL], { units: "hPa", positive: "down" }, [290, 280, 270]);
    assert.strictEqual(d.vertical, undefined, "no axis to say it is vertical");
    assert.strictEqual(d.plot.profile, false);
    assert.deepStrictEqual(indices(d), [0, 1, 2]);
    assert.match(d.caption, / · 3 of 3 points$/);
  });
});
