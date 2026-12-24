// Every probe readout says how its value was obtained (#1973).
//
// The readout's second line names the cell the probe read and how it chose
// it, then how the field came from the file: decoded, synthesized from a
// spectral message at the truncation the map carries, resampled from HEALPix
// pixels, or masked. A Compare map names each of its two fields. Rust reports
// all of it with the probe (`ProbeResult.provenance`); the page only words it.
//
// Driven through the real panel and the real addon, on the committed fixtures
// and on files the test writes.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";

import type { ProbeProvenance } from "../../native";
import { composeProbeProvenance } from "../../render-panel";
import { classicNetcdf, extensionPath, isType, openEditor, openReal, provider, type Msg, type RealPanel, waitUntil } from "./real-panel";

const fixture = (name: string) => path.join(extensionPath(), "src", "test", "fixtures", name);

/** Click `fx` of the way across and `fy` down: the probe result, and the
 *  readout's two lines once the page has written this click's. */
async function click(panel: RealPanel, fy: number, fx: number): Promise<{ result: Msg; value: string; how: string }> {
  const from = panel.sent.length;
  await panel.probe(fy, fx);
  const result = (await panel.waitSent(isType("probeResult"), from, "the probe")).result;
  assert.ok(result, "the click lands on the map");
  // The cell this click read, or the no-cell line, is the line to wait for,
  // not the one a previous click left.
  const expected = result.gridI != null ? `(i=${result.gridI}, j=${result.gridJ})` : "outside the grid";
  let last = { probe: "", probeHow: "" };
  for (let tries = 0; tries < 50; tries++) {
    last = await panel.drive([]);
    if (last.probeHow.includes(expected)) return { result, value: last.probe, how: last.probeHow };
    await panel.pageTimer(100);
  }
  throw new Error(`the readout never settled: ${JSON.stringify(last)}`);
}

async function onGrib(file: string, body: (panel: RealPanel) => Promise<void>): Promise<void> {
  const p = await provider();
  const editor = await openEditor(p, file);
  const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
  try {
    await panel.waitSent(isType("gridReady"), 0, "the first render");
    await body(panel);
  } finally {
    panel.dispose();
    editor.close();
  }
}

async function onNetcdf(bytes: Buffer, body: (panel: RealPanel) => Promise<void>): Promise<void> {
  const p = await provider();
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1973-"));
  const file = path.join(dir, "grid.nc");
  fs.writeFileSync(file, bytes);
  const editor = await openEditor(p, file);
  // Variables 0 to 2 are time, lat and lon.
  const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: 3 }));
  try {
    await panel.waitSent(isType("gridReady"), 0, "the first render");
    await body(panel);
  } finally {
    panel.dispose();
    editor.close();
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

const LAT = [-10, 0, 10];
const LON = [0, 90, 180, 270];
const FILL = -999;

/** `v(time, lat, lon)` at two times, with column 0 missing at the second. */
function maskedFile(): Buffer {
  const values: number[] = [];
  for (let t = 0; t < 2; t++) {
    for (let j = 0; j < LAT.length; j++) {
      for (let i = 0; i < LON.length; i++) values.push(t === 1 && i === 0 ? FILL : 250 + 10 * j + i);
    }
  }
  return classicNetcdf(
    [["time", 2], ["lat", LAT.length], ["lon", LON.length]],
    [
      { name: "time", dims: ["time"], attrs: { units: "days since 2000-01-01" }, values: [0, 1] },
      { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: LAT },
      { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: LON },
      { name: "v", dims: ["time", "lat", "lon"], attrs: { units: "K", _FillValue: FILL }, values },
    ],
  );
}

/** `nearest cell (i=…, j=…)` for the cell `result` read. */
const cellOf = (result: Msg) => `nearest cell (i=${result.gridI}, j=${result.gridJ})`;

suite("Every probe readout says how its value was obtained (#1973)", function () {
  this.timeout(120_000);

  test("a decoded GRIB grid names the cell it read", async () => {
    await onGrib(fixture("regular_latlon_surface.grib2"), async (panel) => {
      const { result, value, how } = await click(panel, 0.4, 0.4);
      assert.ok(result.gridI != null && result.value != null, JSON.stringify(result));
      assert.strictEqual(how, `${cellOf(result)} · decoded`);
      assert.ok(value.includes(` · grid ${result.gridI},${result.gridJ}`), value);
    });
  });

  test("a band-limited spectral map is synthesized at its band limit, beside the full-detail value", async () => {
    await onGrib(fixture("spectral_simple_t383.grib2"), async (panel) => {
      const { result, value, how } = await click(panel, 0.3, 0.6);
      assert.strictEqual(how, `${cellOf(result)} · synthesized at T359 of T383`);
      assert.match(value, / shown · .+ at full detail \(T383\)/, value);
    });
  });

  test("a spectral map the grid carries is synthesized at full detail", async () => {
    await onGrib(fixture("spectral_simple_t63.grib2"), async (panel) => {
      const { result, value, how } = await click(panel, 0.3, 0.6);
      assert.strictEqual(how, `${cellOf(result)} · synthesized at full detail (T63)`);
      assert.ok(!value.includes("shown"), value);
    });
  });

  test("a HEALPix map is resampled from its pixels", async () => {
    await onGrib(fixture("healpix_n4_ring.grib2"), async (panel) => {
      const { result, how } = await click(panel, 0.5, 0.5);
      assert.strictEqual(how, `${cellOf(result)} · resampled from HEALPix pixels`);
    });
  });

  test("a point outside a regional grid reads no field", async () => {
    await onGrib(fixture("eta_lambert_msg0.grib2"), async (panel) => {
      const from = panel.sent.length;
      await panel.drive([{ id: "picker-projection", value: "equirectangular" }]);
      await panel.waitSent((m) => m.type === "gridReady" && m.options?.projection === "equirectangular", from, "the equirectangular map");
      // The corners of a Lambert grid's lat/lon box are off the grid.
      let outside: { result: Msg; value: string; how: string } | undefined;
      for (const [fy, fx] of [[0.01, 0.01], [0.01, 0.99], [0.99, 0.01], [0.99, 0.99]]) {
        const read = await click(panel, fy, fx);
        if (read.result.gridI == null) { outside = read; break; }
      }
      assert.ok(outside, "a corner of the box is off the grid");
      assert.strictEqual(outside.how, "outside the grid (no data)");
      assert.ok(outside.value.includes("no data"), outside.value);
    });
  });

  test("a masked cell says so, and a Compare map names each field", async () => {
    await onNetcdf(maskedFile(), async (panel) => {
      // The second time, whose column 0 is missing.
      let from = panel.sent.length;
      await panel.drive([{ selector: '#slice-dims .slice-slider[data-dim="0"]', value: 1 }]);
      await panel.waitSent((m) => m.type === "gridReady" && m.slice?.sliceIndices?.[0] === 1, from, "the second time");
      const masked = await click(panel, 0.5, 0.05);
      assert.strictEqual(masked.result.gridI, 0, JSON.stringify(masked.result));
      assert.strictEqual(masked.how, `${cellOf(masked.result)} · masked (no data)`);
      const present = await click(panel, 0.5, 0.95);
      assert.strictEqual(present.how, `${cellOf(present.result)} · decoded`);

      // A − B with A at the first time, which has every value, and B at the
      // second.
      from = panel.sent.length;
      await panel.drive([{ selector: '#slice-dims .slice-slider[data-dim="0"]', value: 0 }]);
      await panel.waitSent((m) => m.type === "gridReady" && m.slice?.sliceIndices?.[0] === 0, from, "the first time");
      await panel.drive([
        { id: "compare-op", value: "a_minus_b" },
        { selector: '#compare-dims .slice-slider[data-dim="0"]', value: 1 },
      ]);
      await waitUntil(() => {
        const drew = panel.sent.filter(isType("gridReady"));
        const last = drew[drew.length - 1];
        return last?.compare?.op === "a_minus_b" && last.compareSliceIndicesB?.[0] === 1 ? true : undefined;
      }, "the difference map drawn");
      const bMasked = await click(panel, 0.5, 0.05);
      assert.strictEqual(bMasked.how, `${cellOf(bMasked.result)} · A decoded · B masked (no data)`);
      const both = await click(panel, 0.5, 0.95);
      assert.strictEqual(both.how, `${cellOf(both.result)} · A decoded · B decoded`);
    });
  });

  test("composeProbeProvenance words every origin, and one it does not know by its tag", () => {
    const at = (sources: ProbeProvenance["sources"]): ProbeProvenance => ({ method: "nearest", cell: [212, 88], sources });
    const cell = "nearest cell (i=212, j=88)";
    assert.strictEqual(composeProbeProvenance(at([{ origin: { kind: "decoded" }, masked: false }])), `${cell} · decoded`);
    assert.strictEqual(
      composeProbeProvenance(at([{ origin: { kind: "synthesized", truncation: 63, declared: 63 }, masked: false }])),
      `${cell} · synthesized at full detail (T63)`,
    );
    assert.strictEqual(
      composeProbeProvenance(at([{ origin: { kind: "synthesized", truncation: 359, declared: 7999 }, masked: false }])),
      `${cell} · synthesized at T359 of T7999`,
    );
    assert.strictEqual(composeProbeProvenance(at([{ origin: { kind: "resampled" }, masked: false }])), `${cell} · resampled from HEALPix pixels`);
    assert.strictEqual(composeProbeProvenance(at([{ origin: { kind: "combined" }, masked: false }])), `${cell} · combined from two fields`);
    assert.strictEqual(composeProbeProvenance(at([{ origin: { kind: "decoded" }, masked: true }])), `${cell} · masked (no data)`);
    assert.strictEqual(
      composeProbeProvenance(at([
        { origin: { kind: "decoded" }, masked: false },
        { origin: { kind: "synthesized", truncation: 63, declared: 63 }, masked: true },
      ])),
      `${cell} · A decoded · B masked (no data)`,
    );
    assert.strictEqual(composeProbeProvenance({ method: "nearest", cell: null, sources: [] }), "outside the grid (no data)");
    const later = { kind: "interpolated" } as unknown as ProbeProvenance["sources"][number]["origin"];
    assert.strictEqual(composeProbeProvenance(at([{ origin: later, masked: false }])), `${cell} · interpolated`);
  });
});
