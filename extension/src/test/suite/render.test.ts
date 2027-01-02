// Integration tests for the render pipeline + webview wire format.
//
// What these tests pin down
// -------------------------
// 1. The Buffer→Uint8Array wrap in `buildGridReadyMessage` is the fix for
//    the bug where `gridReady` payloads silently corrupted in transit
//    (VS Code's `extHostWebviewMessaging.ts::getTypedArrayType` switches
//    on `value.constructor.name`; Node `Buffer` doesn't match any of the
//    standard TypedArray names, so it falls back to `JSON.stringify` and
//    emits `{type:"Buffer", data:[…]}`).
//
// 2. The wire-shape assumption underlying that fix — that a `Uint8Array`
//    *does* survive `webview.postMessage` as a real `Uint8Array` while a
//    `Buffer` does *not* — by round-tripping both through a real probe
//    webview. If VS Code ever changes that contract, this test fails and
//    we know the wrap is no longer necessary (or no longer sufficient).
//
// 3. Each user-visible file format (GRIB1, GRIB2, NetCDF) can be opened
//    and produces sensible output via the native binding the extension
//    talks to.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import {
  buildGridReadyMessage,
  defaultSliceSpec,
  describeProjection,
  listMessages,
  renderHtml,
  sliceCaption,
  sliceField,
  gribFieldLabel,
  lineIndices,
  listVariables,
  readable,
  sliceInventory,
  refreshedP1Value,
  resolveGribCompare,
  resolveInterval,
  resolveNetcdfCompare,
  resolveRerenderOptions,
  type GridReadyMessage,
  lineOf,
  selectionOf,
  sliceOf,
} from "../../provider";
import { loadNative, type MessageListing, type RenderOptions, type VariableInfo } from "../../native";
import { inventoryHtml, reasonLine } from "../../inventory";
import {
  buildGraticule,
  flattenLonLatLines,
  loadVectorLayer,
  VECTOR_LAYERS,
} from "../../overlay";
import {
  composeProbeValue,
  composeTitleLine,
  composeTruncationNote,
  renderImagePanelHtml,
  typesetMinus,
  UNPLACED_REASON,
  type PanelField,
  type SlicePanelData,
} from "../../render-panel";
import { fakeWebview, pageBundle, pageData, withPageScript } from "./fake-webview";

/** What a variable stored through HDF5's scale-offset filter says (#2389). */
const SCALEOFFSET = 'Stored with the "scaleoffset" filter, which Fieldglass doesn\'t read.';

/** The CSV the addon hands back, as text: its UTF-8 bytes (#341, #1073). */
const utf8 = (bytes: Uint8Array): string => new TextDecoder("utf-8").decode(bytes);

/** The real colormap registry from Rust. The panel is fed the same data in
 *  production, so the panel tests exercise the actual names and stops rather
 *  than a fixture that could drift from the registry. */
function registry() {
  const native = loadNative();
  assert.ok(native, "native binding required");
  return native.colormaps();
}

function combineOps() {
  const native = loadNative();
  assert.ok(native, "native binding required");
  return native.combineOps();
}

const EXT_ID = "fieldglass.fieldglass";

function fixturePath(name: string): string {
  const ext = vscode.extensions.getExtension(EXT_ID);
  if (!ext) {
    throw new Error(`extension ${EXT_ID} not found`);
  }
  return path.join(ext.extensionPath, "src", "test", "fixtures", name);
}

function defaultRenderOptions(): RenderOptions {
  return { projection: "source", resampling: "nearest", orientation: "north_up" };
}

// --------------------------------------------------------------------------
// Probe webview: a stripped-down panel that echoes back the *shape* of any
// `rgba` field it receives. The echo lets the extension-side test assert
// what VS Code's serializer actually delivered to the webview, which is the
// only place where the Buffer-vs-Uint8Array distinction visibly matters.
// --------------------------------------------------------------------------

interface ProbeEcho {
  rgbaCtor: string;
  rgbaByteLength: number | null;
  rgbaLength: number | null;
  rgbaHasDataArray: boolean;
  rgbaDataLength: number | null;
  firstBytes: number[] | null;
}

const PROBE_HTML = `<!DOCTYPE html>
<html lang="en"><head><meta charset="UTF-8"></head><body>
<script>
  (function () {
    const vscode = acquireVsCodeApi();
    function describe(v) {
      const ctor = v && v.constructor ? v.constructor.name : typeof v;
      const byteLength = (v && typeof v.byteLength === 'number') ? v.byteLength : null;
      const length = (v && typeof v.length === 'number') ? v.length : null;
      const hasDataArray = !!(v && Array.isArray(v.data));
      const dataLength = hasDataArray ? v.data.length : null;
      let firstBytes = null;
      if (v instanceof Uint8Array || v instanceof Uint8ClampedArray) {
        firstBytes = Array.from(v.slice(0, 4));
      } else if (hasDataArray) {
        firstBytes = v.data.slice(0, 4);
      }
      return { rgbaCtor: ctor, rgbaByteLength: byteLength, rgbaLength: length,
               rgbaHasDataArray: hasDataArray, rgbaDataLength: dataLength,
               firstBytes };
    }
    window.addEventListener('message', (ev) => {
      const m = ev.data;
      if (!m || typeof m.type !== 'string') return;
      if (m.type === 'probe') {
        vscode.postMessage(Object.assign({ type: 'probeEcho' }, describe(m.rgba)));
      }
    });
    vscode.postMessage({ type: 'ready' });
  })();
</script>
</body></html>`;

async function withProbePanel<T>(
  fn: (panel: vscode.WebviewPanel) => Promise<T>,
): Promise<T> {
  const panel = vscode.window.createWebviewPanel(
    "fieldglass.test.probe",
    "fieldglass probe",
    { viewColumn: vscode.ViewColumn.One, preserveFocus: true },
    { enableScripts: true, retainContextWhenHidden: false },
  );
  panel.webview.html = PROBE_HTML;
  try {
    // Wait for the script to mount and post `ready` before we drive it.
    await new Promise<void>((resolve, reject) => {
      const timer = setTimeout(
        () => reject(new Error("probe panel never posted ready")),
        10_000,
      );
      const sub = panel.webview.onDidReceiveMessage((m) => {
        if (m && m.type === "ready") {
          clearTimeout(timer);
          sub.dispose();
          resolve();
        }
      });
    });
    return await fn(panel);
  } finally {
    panel.dispose();
  }
}

async function probeRgbaShape(
  panel: vscode.WebviewPanel,
  rgba: unknown,
): Promise<ProbeEcho> {
  const echo = new Promise<ProbeEcho>((resolve, reject) => {
    const timer = setTimeout(
      () => reject(new Error("probe panel never posted echo")),
      10_000,
    );
    const sub = panel.webview.onDidReceiveMessage((m) => {
      if (m && m.type === "probeEcho") {
        clearTimeout(timer);
        sub.dispose();
        resolve(m as ProbeEcho);
      }
    });
  });
  await panel.webview.postMessage({ type: "probe", rgba });
  return echo;
}

// --------------------------------------------------------------------------
// Tests
// --------------------------------------------------------------------------

suite("Render pipeline", () => {
  test("buildGridReadyMessage wraps the napi Buffer as a Uint8Array view", () => {
    // Synthesize a `RenderedGrid` whose `rgba` is a Node `Buffer`, then run
    // it through the helper that production uses. The wrap must produce a
    // real Uint8Array (not a Buffer subclass) whose bytes match. This is
    // the regression test for the specific defect: if the wrap is ever
    // removed or weakened, `constructor.name` will revert to `"Buffer"` and
    // VS Code's serializer will corrupt the payload again.
    const rgba = Buffer.from([10, 20, 30, 40, 50, 60, 70, 80]);
    const meta = { index: 0, parameter: "", units: "" };
    const options = defaultRenderOptions();
    const message: GridReadyMessage = buildGridReadyMessage(
      {
        rgba,
        width: 2,
        height: 1,
        usedMin: 0,
        usedMax: 1,
        maskedPixels: 0,
        nonPositivePixels: 0,
        range: { usedMin: 0, usedMax: 1, rangeSource: "auto", center: null, outOfRange: "clamp", below: 0, above: 0, present: 2, total: 2 },
        usedLatMin: null,
        usedLatMax: null,
        usedLonMin: null,
        usedLonMax: null,
        projectionSummary: "",
        truncation: null,
        summary: null,
      },
      meta,
      options,
      { kind: "message", name: "test.grib" },
    );

    assert.strictEqual(message.rgba.constructor.name, "Uint8Array",
      "wrap must produce a real Uint8Array, not a Buffer (subclass)");
    assert.strictEqual(message.rgba.byteLength, 8);
    assert.deepStrictEqual(Array.from(message.rgba), [10, 20, 30, 40, 50, 60, 70, 80]);
    assert.strictEqual(message.type, "gridReady");
    assert.strictEqual(message.width, 2);
    assert.strictEqual(message.height, 1);
  });

  test("Uint8Array survives webview.postMessage; raw Buffer does NOT", async () => {
    // This is the contract that the wrap relies on. If VS Code ever stops
    // mangling Node Buffers (or stops preserving Uint8Array), the
    // assertions here will flip and we'll know the wrap can change.
    await withProbePanel(async (panel) => {
      const goodEcho = await probeRgbaShape(panel, new Uint8Array([10, 20, 30, 40]));
      assert.strictEqual(goodEcho.rgbaCtor, "Uint8Array",
        `expected Uint8Array, got ${goodEcho.rgbaCtor}`);
      assert.strictEqual(goodEcho.rgbaByteLength, 4);
      assert.deepStrictEqual(goodEcho.firstBytes, [10, 20, 30, 40]);

      const badEcho = await probeRgbaShape(panel, Buffer.from([10, 20, 30, 40]));
      // A Node Buffer ends up serialized via `Buffer.prototype.toJSON`, so
      // the webview sees `{type:"Buffer", data:[10,20,30,40]}` — a plain
      // object with no `byteLength`, no typed-array constructor, and a
      // `data: number[]` field. That's the shape that breaks
      // `new ImageData()` if anyone forgets to wrap.
      assert.notStrictEqual(badEcho.rgbaCtor, "Uint8Array",
        "raw Buffer must NOT round-trip as Uint8Array — if this passes, " +
        "VS Code's serializer learnt about Node Buffer and the wrap in " +
        "buildGridReadyMessage is no longer required");
      assert.ok(badEcho.rgbaHasDataArray,
        `expected {type:"Buffer", data:[…]} fallback, got ${badEcho.rgbaCtor}`);
      assert.strictEqual(badEcho.rgbaDataLength, 4);
    });
  });

  test("GRIB1: renderGrid output post-wrap reaches the webview intact", async () => {
    const native = loadNative();
    assert.ok(native, "native module must load");
    const bytes = fs.readFileSync(fixturePath("cmc_wind_300_2010052400_p012.grib"));
    const handle = native.open(bytes);
    const messages = listMessages(handle);
    assert.ok(messages.length > 0, "GRIB1 fixture should contain at least one message");

    const rendered = handle.renderGrid(0, defaultRenderOptions());
    const message = buildGridReadyMessage(rendered, messages[0], defaultRenderOptions(), { kind: "message", name: "test.grib" });

    await withProbePanel(async (panel) => {
      const echo = await probeRgbaShape(panel, message.rgba);
      assert.strictEqual(echo.rgbaCtor, "Uint8Array");
      assert.strictEqual(echo.rgbaByteLength, message.width * message.height * 4,
        "rgba byteLength must equal width*height*4 — anything else means " +
        "the webview would fail `new ImageData(rgba, w, h)`");
      assert.deepStrictEqual(echo.firstBytes, Array.from(message.rgba.slice(0, 4)));
    });
  });

  test("GRIB1: renderGrid of a combined target produces a difference field (#239)", () => {
    const native = loadNative();
    assert.ok(native, "native module must load");
    const bytes = fs.readFileSync(fixturePath("cmc_wind_300_2010052400_p012.grib"));
    const handle = native.open(bytes);
    const n = listMessages(handle).length;
    assert.ok(n >= 1, "fixture should contain at least one message");

    // A − A: every present cell is exactly zero, so the used range collapses —
    // a property independent of how many messages the fixture holds.
    const self = handle.renderGrid({ a: 0, b: 0, op: "a_minus_b" }, defaultRenderOptions());
    assert.strictEqual(self.usedMin, 0, "self-difference minimum is 0");
    assert.strictEqual(self.usedMax, 0, "self-difference maximum is 0");
    assert.strictEqual(
      self.rgba.length,
      self.width * self.height * 4,
      "combined render is a normal, paint-ready RGBA grid",
    );

    // Comparing distinct messages renders a valid grid of the same geometry.
    const other = handle.renderGrid({ a: 0, b: n - 1, op: "a_minus_b" }, defaultRenderOptions());
    assert.strictEqual(other.rgba.length, other.width * other.height * 4);

    // A bad op is a clear error, not a silent mis-render.
    assert.throws(
      () => handle.renderGrid({ a: 0, b: 0, op: "product" as never }, defaultRenderOptions()),
      /unknown combine op/,
    );
  });

  test("GRIB combined probe/contours read the difference field, not field A (#329)", () => {
    const native = loadNative();
    assert.ok(native, "native module must load");
    const bytes = fs.readFileSync(fixturePath("cmc_wind_300_2010052400_p012.grib"));
    const handle = native.open(bytes);
    const options = defaultRenderOptions();

    // Self-difference A−A is 0 at every present point, so a probed present pixel
    // reads 0 — the combined value, not field A's value there.
    const r = handle.probePixel({ a: 0, b: 0, op: "a_minus_b" }, options, 1, 1);
    if (r && r.value != null) {
      assert.strictEqual(r.value, 0, "A−A probe reads the combined 0, not field A");
    }
    // A bad op errors here too, not a silent single-field fallback.
    assert.throws(
      () => handle.probePixel({ a: 0, b: 0, op: "product" as never }, options, 0, 0),
      /unknown combine op/,
    );
    // Contours of the combined field return runs. This fixture is a
    // polar-stereographic grid, which the contour path refused until #470 wired
    // the planar families' forward geolocation in.
    const c = handle.projectContours({ a: 0, b: 0, op: "a_plus_b" }, options, { interval: undefined });
    assert.ok(c.xy.length > 0, "A+A over a real wind field crosses interior levels");
    assert.strictEqual(c.xy.length % 2, 0, "xy is a flat (x, y) list");
  });

  test("GRIB2 spectral: CSV, probe, and contours work on the synthesized grid (#330)", () => {
    const native = loadNative();
    assert.ok(native, "native module must load");
    const bytes = fs.readFileSync(fixturePath("spectral_simple_t63.grib2"));
    const handle = native.open(bytes);
    const options = defaultRenderOptions();

    // A spectral message has no grid; the resolve seam synthesizes one, so these
    // features (which used to fail before Render was the only one that worked)
    // now run against the synthesized lat/lon grid.
    const csv = utf8(handle.exportCsv(0, "matrix"));
    assert.ok(csv.length > 0, "spectral CSV export produces content");
    const r = handle.probePixel(0, options, 10, 10);
    assert.ok(r != null && r.value != null, "spectral probe reads a value");
    const c = handle.projectContours(0, options, { interval: undefined });
    assert.ok(c.xy.length > 0, "spectral contours project onto the synthesized grid");
  });

  test("GRIB2 spectral past T359: the map is labeled, the probe reads both values, the CSV says so (#637)", () => {
    const native = loadNative();
    assert.ok(native, "native module must load");
    const handle = native.open(fs.readFileSync(fixturePath("spectral_simple_t383.grib2")));
    const meta = handle.message(0);
    assert.deepStrictEqual(meta.truncation, { declared: 383, truncatedTo: 359 });
    assert.strictEqual(composeTruncationNote(meta), "shown at T359 of T383");

    // The subtitle carries the note, and the PNG export draws the subtitle.
    const html = renderImagePanelHtml(
      fakeWebview(),
      meta,
      "summary",
      [],
      [],
    );
    const subtitle = /<span class="crumbs" id="crumbs">([^<]*)<\/span>/.exec(html);
    assert.ok(subtitle && subtitle[1].includes("shown at T359 of T383"), subtitle?.[1] ?? "no subtitle");

    // The probe reads both: the T359 value the map shows (the color under the
    // cursor) and the file's T383 value at the same cell. At 120°E, 45.5°N
    // (source pixel 240, 89) pyshtools gives these two
    // (`spectral_simple_t383.truncation.oracle.json`).
    const probe = handle.probePixel(0, defaultRenderOptions(), 240, 89);
    assert.ok(probe?.value != null, "the probe reads a value");
    assert.ok(Math.abs(probe.value - 325.60207852938714) < 1e-7, `T359 value, got ${probe.value}`);
    assert.ok(probe.fullDetailValue != null, "the probe reads the full-detail value");
    assert.ok(
      Math.abs(probe.fullDetailValue - 318.39642433032003) < 1e-7,
      `T383 value, got ${probe.fullDetailValue}`,
    );
    assert.strictEqual(probe.fullDetailTruncation, 383);
    // And the readout shows both, labeled.
    assert.strictEqual(
      composeProbeValue(probe, "K"),
      "325.60 K shown · 318.40 K at full detail (T383)",
    );

    const csv = utf8(handle.exportCsv(0, "matrix"));
    assert.ok(csv.startsWith("# spectral field shown at T359 of T383"), csv.slice(0, 80));

    // Below the limit there is no note, and the probe has one value.
    const t63 = native.open(fs.readFileSync(fixturePath("spectral_simple_t63.grib2")));
    assert.strictEqual(composeTruncationNote(t63.message(0)), null);
    const one = t63.probePixel(0, defaultRenderOptions(), 240, 89);
    assert.ok(one?.value != null && one.fullDetailValue == null, "one value below the limit");
    // Five significant figures, as before #1432: the value is in the hundreds.
    assert.strictEqual(composeProbeValue(one, ""), typesetMinus(Number(one.value).toPrecision(5)));
    assert.ok(Math.abs(Number(one.value)) < 1e5, `an ordinary value, got ${one.value}`);
    assert.ok(!utf8(t63.exportCsv(0, "matrix")).startsWith("#"));
  });

  test("GRIB2 Lambert: contours and the source probe geolocate the grid (#470)", () => {
    const native = loadNative();
    assert.ok(native, "native module must load");
    const bytes = fs.readFileSync(fixturePath("eta_lambert_msg0.grib2"));
    const handle = native.open(bytes);
    assert.strictEqual(handle.message(0).grid?.label, "lambert");
    const options = defaultRenderOptions();

    // Both used to refuse a planar grid for want of per-point coordinates.
    const source = handle.projectContours(0, options, { interval: undefined });
    assert.ok(source.xy.length > 0, "contours project onto the Lambert source raster");
    assert.strictEqual(source.xy.length % 2, 0, "xy is a flat (x, y) list");

    const warped = handle.projectContours(0, { ...options, projection: "equirectangular" }, { interval: undefined });
    assert.ok(warped.xy.length > 0, "and onto a reprojected target");

    // The source-projection probe reads the same forward map, so a pixel over
    // the grid now reports where it is as well as what it is.
    const probe = handle.probePixel(0, options, 46, 32);
    assert.ok(probe, "a pixel inside the raster probes");
    assert.ok(
      probe.lat != null && Math.abs(probe.lat - 40.605725) < 1e-3,
      `probe latitude ${probe.lat} should be the grid point's own`
    );
    assert.ok(
      probe.lon != null && Math.abs(probe.lon - -100.554702) < 1e-3,
      `probe longitude ${probe.lon} should be the grid point's own`
    );
  });

  test("GRIB1 equirectangular: antimeridian-tight bounds echoed + manual override honored", () => {
    const native = loadNative();
    assert.ok(native, "native module must load");
    const bytes = fs.readFileSync(fixturePath("cmc_wind_300_2010052400_p012.grib"));
    const handle = native.open(bytes);

    const eqr: RenderOptions = {
      projection: "equirectangular",
      resampling: "nearest",
      orientation: "north_up",
    };
    const auto = handle.renderGrid(0, eqr);

    // The equirectangular target echoes its geographic extent back...
    assert.ok(
      auto.usedLatMin !== undefined && auto.usedLatMin !== null,
      "equirectangular render must echo geographic bounds",
    );
    // ...and the dateline-crossing CMC grid resolves to a tight longitude
    // span (<180°), not the spurious ~312° box naive min/max would produce.
    const lonSpan = (auto.usedLonMax as number) - (auto.usedLonMin as number);
    assert.ok(lonSpan > 0 && lonSpan < 180, `expected tight lon span (<180°), got ${lonSpan}`);
    // The top edge bows toward the pole to ~80.6°N — well above the highest
    // corner (60.5°N). A four-corner box would report the corner value, so
    // this guards the perimeter-sampling fix end-to-end.
    assert.ok(
      (auto.usedLatMax as number) > 75,
      `lat_max should follow the edge toward the pole, got ${auto.usedLatMax}`,
    );

    // A manual window is rendered and echoed back verbatim (including a value
    // the user could have typed for an antimeridian view).
    const windowed = handle.renderGrid(0, {
      ...eqr,
      boundsLatMin: 30,
      boundsLatMax: 60,
      boundsLonMin: -140,
      boundsLonMax: -60,
    });
    assert.strictEqual(windowed.usedLatMin, 30);
    assert.strictEqual(windowed.usedLatMax, 60);
    assert.strictEqual(windowed.usedLonMin, -140);
    assert.strictEqual(windowed.usedLonMax, -60);

    // A partial box is refused, naming the edges left out, where it used to
    // fall back to the computed extent with no word (#2766).
    assert.throws(
      () => handle.renderGrid(0, { ...eqr, boundsLatMin: 30 }),
      /the window is missing its north, west and east edges/,
    );

    // Source projection has no geographic extent.
    const src = handle.renderGrid(0, defaultRenderOptions());
    assert.ok(src.usedLatMin === undefined || src.usedLatMin === null);
  });

  test("GRIB1 web mercator: renders, echoes bounds clamped to the Mercator band", () => {
    const native = loadNative();
    assert.ok(native, "native module must load");
    const bytes = fs.readFileSync(fixturePath("cmc_wind_300_2010052400_p012.grib"));
    const handle = native.open(bytes);

    const merc = handle.renderGrid(0, {
      projection: "web_mercator",
      resampling: "nearest",
      orientation: "north_up",
    });

    // Web Mercator is a warped lat/lon target, so it echoes geographic bounds.
    assert.ok(
      merc.usedLatMin !== undefined && merc.usedLatMin !== null,
      "web mercator render must echo geographic bounds",
    );
    // The CMC top edge bows to ~80.6°N, beyond Mercator's ~85.05° limit it
    // stays — but the clamp must keep the extent inside the valid band.
    assert.ok(
      (merc.usedLatMax as number) <= 85.06 && (merc.usedLatMin as number) >= -85.06,
      `lat extent must be clamped to the Mercator band, got ${merc.usedLatMin}..${merc.usedLatMax}`,
    );
    assert.ok(
      /web mercator/.test(merc.projectionSummary),
      `summary should name the target, got: ${merc.projectionSummary}`,
    );
    // The RGBA buffer is the source-dim raster, fully populated.
    assert.strictEqual(merc.rgba.length, merc.width * merc.height * 4);
  });

  test("a latitude past a pole, or a center longitude that is not a number, is refused through the addon; one at a pole draws (#2810)", () => {
    const native = loadNative();
    assert.ok(native, "native module must load");
    const handle = native.open(fs.readFileSync(fixturePath("cmc_wind_300_2010052400_p012.grib")));
    const clause = (lat: number) => `is ${lat}, a latitude past a pole; it runs from -90 to 90`;
    const box = (latMin: number, latMax: number): Partial<RenderOptions> => ({
      boundsLatMin: latMin, boundsLatMax: latMax, boundsLonMin: -140, boundsLonMax: -60,
    });
    for (const projection of ["equirectangular", "web_mercator"] as const) {
      const base: RenderOptions = { projection, resampling: "nearest", orientation: "north_up" };
      const past: Array<[number, number, string, number]> = [
        [-90.0001, 60, "south", -90.0001],
        [30, 90.0001, "north", 90.0001],
        [30, 95, "north", 95],
        [-95, 60, "south", -95],
      ];
      for (const [latMin, latMax, edge, lat] of past) {
        assert.throws(
          () => handle.renderGrid(0, { ...base, ...box(latMin, latMax) }),
          (e: Error) => e.message.endsWith(`the window's ${edge} edge ${clause(lat)}`),
          `${projection} ${latMin}..${latMax}`,
        );
      }
      for (const [latMin, latMax] of [[-90, 60], [30, 90], [-90, 90]]) {
        const drawn = handle.renderGrid(0, { ...base, ...box(latMin, latMax) });
        assert.strictEqual(drawn.usedLonMin, -140, `${projection} ${latMin}..${latMax}`);
        if (projection === "equirectangular") {
          assert.deepStrictEqual([drawn.usedLatMin, drawn.usedLatMax], [latMin, latMax]);
        }
      }
    }
    const ortho: RenderOptions = { projection: "orthographic", resampling: "nearest", orientation: "north_up", centerLon: -100 };
    assert.throws(
      () => handle.renderGrid(0, { ...ortho, centerLat: 95 }),
      (e: Error) => e.message.endsWith(`the orthographic center latitude ${clause(95)}`),
    );
    assert.ok(handle.renderGrid(0, { ...ortho, centerLat: 90 }).width > 0, "centered on the pole");
    // A center longitude that is not a number, on each target that reads one.
    for (const projection of ["orthographic", "polar_stereographic", "mollweide", "robinson", "equal_earth"] as const) {
      const base: RenderOptions = { projection, resampling: "nearest", orientation: "north_up" };
      for (const lon of [NaN, Infinity, -Infinity]) {
        assert.throws(
          () => handle.renderGrid(0, { ...base, centerLon: lon }),
          (e: Error) => e.message.endsWith(`the "${projection}" center longitude is ${lon === Infinity ? "inf" : lon === -Infinity ? "-inf" : "NaN"}, not a number`),
          `${projection} ${lon}`,
        );
      }
      assert.ok(handle.renderGrid(0, { ...base, centerLon: 190 }).width > 0, `${projection} 190`);
    }
  });

  test("GRIB1 azimuthal targets: orthographic + polar stereographic render with free-form center", () => {
    const native = loadNative();
    assert.ok(native, "native module must load");
    const bytes = fs.readFileSync(fixturePath("cmc_wind_300_2010052400_p012.grib"));
    const handle = native.open(bytes);

    // Free-form orthographic center (lon/lat), not a named preset.
    const ortho = handle.renderGrid(0, {
      projection: "orthographic",
      centerLat: 55.0,
      centerLon: -100.0,
      resampling: "nearest",
      orientation: "north_up",
    });
    // Azimuthal targets fit a disc to the raster — no lat/lon-box extent.
    assert.ok(
      ortho.usedLatMin === undefined || ortho.usedLatMin === null,
      "orthographic target has no geographic box extent",
    );
    assert.ok(/orthographic/.test(ortho.projectionSummary), ortho.projectionSummary);
    assert.strictEqual(ortho.rgba.length, ortho.width * ortho.height * 4);

    // Polar stereographic: hemisphere preset + free-form central meridian.
    const polar = handle.renderGrid(0, {
      projection: "polar_stereographic",
      projectionPreset: "north",
      centerLon: -45.0,
      resampling: "nearest",
      orientation: "north_up",
    });
    assert.ok(polar.usedLatMin === undefined || polar.usedLatMin === null);
    assert.ok(/polar stereographic/.test(polar.projectionSummary), polar.projectionSummary);
    assert.strictEqual(polar.rgba.length, polar.width * polar.height * 4);
  });

  test("GRIB2: renderGrid output post-wrap reaches the webview intact", async () => {
    const native = loadNative();
    assert.ok(native, "native module must load");
    const bytes = fs.readFileSync(fixturePath("regular_latlon_surface.grib2"));
    const handle = native.open(bytes);
    const messages = listMessages(handle);
    assert.ok(messages.length > 0, "GRIB2 fixture should contain at least one message");

    const rendered = handle.renderGrid(0, defaultRenderOptions());
    const message = buildGridReadyMessage(rendered, messages[0], defaultRenderOptions(), { kind: "message", name: "test.grib" });

    await withProbePanel(async (panel) => {
      const echo = await probeRgbaShape(panel, message.rgba);
      assert.strictEqual(echo.rgbaCtor, "Uint8Array");
      assert.strictEqual(echo.rgbaByteLength, message.width * message.height * 4);
    });
  });

  test("GRIB2: a spherical-harmonic message renders via inverse-transform synthesis (#303)", () => {
    const native = loadNative();
    assert.ok(native, "native module must load");
    const bytes = fs.readFileSync(fixturePath("spectral_simple_t63.grib2"));
    const handle = native.open(bytes);
    const messages = listMessages(handle);
    assert.strictEqual(messages[0].grid?.label, "spherical_harmonic", "T63 spectral");
    // The message itself has no raster: its declared grid has no points...
    assert.strictEqual(messages[0].grid?.placement, "no_raster", "spectral message declares no raster");

    // ...but renderGrid synthesizes the global 0.5° lat/lon grid via the
    // inverse spherical-harmonic transform and paints it. The grid does not
    // scale with the truncation: the coefficients are a band-limited function,
    // so evaluating them densely is exact rather than interpolated.
    const rendered = handle.renderGrid(0, defaultRenderOptions());
    assert.strictEqual(rendered.width, 720);
    assert.strictEqual(rendered.height, 361);
    assert.strictEqual(
      rendered.rgba.length,
      rendered.width * rendered.height * 4,
      "RGBA buffer matches the synthesized grid",
    );
    // A realistic ~281 K temperature field, not garbage.
    assert.ok(
      (rendered.usedMin ?? NaN) > 200 && (rendered.usedMax ?? NaN) < 350,
      `spectral field range ${rendered.usedMin}..${rendered.usedMax} K`,
    );
  });

  test("GRIB1: a spherical-harmonic message renders via inverse-transform synthesis (#303)", () => {
    const native = loadNative();
    assert.ok(native, "native module must load");
    const bytes = fs.readFileSync(fixturePath("spectral_simple_t63.grib1"));
    const handle = native.open(bytes);
    const messages = listMessages(handle);
    assert.strictEqual(messages[0].grid?.label, "spherical_harmonic", "T63 spectral");
    assert.strictEqual(messages[0].grid?.placement, "no_raster", "spectral message declares no raster");

    // GRIB1 spectral renders through the same shared inverse-transform engine.
    const rendered = handle.renderGrid(0, defaultRenderOptions());
    assert.strictEqual(rendered.width, 720);
    assert.strictEqual(rendered.height, 361);
    assert.strictEqual(rendered.rgba.length, rendered.width * rendered.height * 4);
    assert.ok(
      (rendered.usedMin ?? NaN) > 200 && (rendered.usedMax ?? NaN) < 350,
      `spectral field range ${rendered.usedMin}..${rendered.usedMax} K`,
    );
  });

  test("NetCDF: Handle.metadata returns populated DatasetMeta for both backings", () => {
    // The editor's dataset table is populated from the handle it keeps for
    // rendering (#411); `openNetcdf` built a second reader and is gone (#1073).
    // Pin the contract so a regression in the napi binding for this format gets
    // caught here rather than as a blank table in the editor.
    const native = loadNative();
    assert.ok(native, "native module must load");
    const classic = native.open(fs.readFileSync(fixturePath("netcdf_classic_dummy.nc"))).metadata();
    assert.strictEqual(classic.backing, "classic");
    assert.ok(classic.fullyParsed,
      "classic CDF should be fully parsed (HDF5/NetCDF-4 deep parsing is a " +
      "separate workstream; classic should not regress)");
    assert.ok(classic.dimensions.length > 0, "expected at least one dimension");
    assert.ok(classic.variables.length > 0, "expected at least one variable");
    const hdf5 = native.open(fs.readFileSync(fixturePath("netcdf4_dimscale.nc"))).metadata();
    assert.strictEqual(hdf5.backing, "hdf5");
    assert.ok(hdf5.variables.length > 0, "expected at least one variable");
  });

  test("NetCDF: a 13 KB file whose variable reads whole as 2.9 GB is refused, not allocated (#847)", () => {
    // The fuzz seed's chunked dataset stores no chunks, so it reads whole as
    // its fill value: 146,800,704 four-byte values, 2.9 GB held at once. The
    // handle used to read and cache the whole variable before it picked a
    // slice, so drawing one slice asked the extension host for all of it. A
    // slice is now read as a region, and this one, the whole 2-D variable, is
    // past the values one field may hold, so it is refused before any is read
    // (#939, #942).
    //
    // This is the fuzz seed `oom_large_fill_dataset.h5` with its first
    // maximum extent raised to its current one, 9,175,044. The seed as the
    // fuzzer wrote it states a maximum of 4 under that current extent, which
    // the HDF5 format rules out, so its dataset is now left out as damaged
    // before any read (#2399). h5py opens this one.
    const native = loadNative();
    assert.ok(native, "native module must load");
    const ext = vscode.extensions.getExtension(EXT_ID);
    assert.ok(ext, "extension is installed");
    const seed = path.join(
      ext.extensionPath, "..", "crates", "fieldglass-netcdf", "fuzz", "corpus", "parse",
      "large_fill_dataset_valid_extent.h5",
    );
    assert.ok(fs.existsSync(seed), `fuzz seed missing: ${seed}`);
    const handle = native.open(fs.readFileSync(seed));
    const large = handle
      .variables()
      .find((v) => v.dims.reduce((n, d) => n * d.length, 1) === 146_800_704);
    assert.ok(large, "the seed offers its large dataset");
    assert.throws(
      () => handle.renderGrid(sliceOf({ variableIndex: large.index, yDim: 0, xDim: 1, sliceIndices: [0, 0] }, handle.variables()), defaultRenderOptions()),
      /asks for 146800704 values at once.*more than the 67108864 one field may hold.*The file may be fine, or it may be damaged/,
    );
  });
});

suite("rerenderRequest option clamp", () => {
  // `resolveRerenderOptions` is the provider-side glue between the picker and
  // the native render. The #71 regression lived here: the clamp predated the
  // new targets and snapped everything except "equirectangular" back to
  // "source", so Web Mercator / orthographic / polar-stereographic and their
  // presets silently did nothing. These pin the clamp so adding a picker
  // option without wiring it through here fails loudly.

  test("every picker projection survives the clamp", () => {
    const pickerProjections: ReadonlyArray<RenderOptions["projection"]> = [
      "source",
      "equirectangular",
      "web_mercator",
      "orthographic",
      "polar_stereographic",
      "mollweide",
      "robinson",
      "equal_earth",
    ];
    for (const projection of pickerProjections) {
      assert.strictEqual(
        resolveRerenderOptions({ projection }).projection,
        projection,
        `${projection} must pass through, not snap to source`,
      );
    }
  });

  test("forwards the azimuthal center/hemisphere preset untouched", () => {
    const ortho = resolveRerenderOptions({
      projection: "orthographic",
      projectionPreset: "north_pole",
    });
    assert.strictEqual(ortho.projectionPreset, "north_pole");

    const polar = resolveRerenderOptions({
      projection: "polar_stereographic",
      projectionPreset: "south",
    });
    assert.strictEqual(polar.projectionPreset, "south");
  });

  test("forwards the free-form projection center untouched", () => {
    const ortho = resolveRerenderOptions({
      projection: "orthographic",
      centerLat: 37.5,
      centerLon: -122.25,
    });
    assert.strictEqual(ortho.centerLat, 37.5);
    assert.strictEqual(ortho.centerLon, -122.25);

    // A central meridian rides through on centerLon for the polar target.
    const polar = resolveRerenderOptions({
      projection: "polar_stereographic",
      projectionPreset: "north",
      centerLon: -45.0,
    });
    assert.strictEqual(polar.centerLon, -45.0);
  });

  test("unknown projection / resampling snap to their defaults", () => {
    // "aitoff" is a real projection we don't offer — a plausible typo/stale
    // client value, not one of ours. (This used to read "mollweide", which
    // stopped being unknown the moment the picker gained it.)
    const r = resolveRerenderOptions({
      projection: "aitoff" as RenderOptions["projection"],
      resampling: "lanczos" as RenderOptions["resampling"],
    });
    assert.strictEqual(r.projection, "source");
    assert.strictEqual(r.resampling, "nearest");
  });

  test("bilinear resampling is preserved; manual bounds pass through", () => {
    const r = resolveRerenderOptions({
      projection: "web_mercator",
      resampling: "bilinear",
      boundsLatMin: 10,
      boundsLatMax: 60,
      boundsLonMin: -140,
      boundsLonMax: -60,
    });
    assert.strictEqual(r.resampling, "bilinear");
    assert.deepStrictEqual(
      [r.boundsLatMin, r.boundsLatMax, r.boundsLonMin, r.boundsLonMax],
      [10, 60, -140, -60],
    );
  });

  test("scaleMode: only log10 passes; default and typo drop to linear", () => {
    // Omitted → undefined (native default is linear), so an untouched panel
    // renders exactly as before.
    assert.strictEqual(resolveRerenderOptions({}).scaleMode, undefined);
    // Explicit linear also normalizes to undefined rather than round-tripping.
    assert.strictEqual(
      resolveRerenderOptions({ scaleMode: "linear" }).scaleMode,
      undefined,
    );
    // Log10 is the one value that turns the mode on.
    assert.strictEqual(
      resolveRerenderOptions({ scaleMode: "log10" }).scaleMode,
      "log10",
    );
    // A stale/typo'd value snaps to the default rather than reaching a Rust
    // error, mirroring the projection/colormap clamps.
    assert.strictEqual(
      resolveRerenderOptions({
        scaleMode: "symlog" as RenderOptions["scaleMode"],
      }).scaleMode,
      undefined,
    );
  });

  test("resolveGribCompare: valid rider passes, junk falls back to single render", () => {
    // A well-formed rider passes through as a difference-map request.
    assert.deepStrictEqual(
      resolveGribCompare({ compare: { op: "a_minus_b", messageIndexB: 3 } }),
      { op: "a_minus_b", messageIndexB: 3 },
    );
    // No rider → single render.
    assert.strictEqual(resolveGribCompare({}), undefined);
    assert.strictEqual(resolveGribCompare({ compare: undefined }), undefined);
    // Unknown op → single render (never round-trips a value Rust would reject).
    assert.strictEqual(
      resolveGribCompare({ compare: { op: "product", messageIndexB: 1 } }),
      undefined,
    );
    // A non-integer or negative index is rejected.
    assert.strictEqual(
      resolveGribCompare({ compare: { op: "ratio", messageIndexB: 1.5 } }),
      undefined,
    );
    assert.strictEqual(
      resolveGribCompare({ compare: { op: "ratio", messageIndexB: -1 } }),
      undefined,
    );
    // messageIndexB 0 is a valid field (the first message).
    assert.deepStrictEqual(
      resolveGribCompare({ compare: { op: "mean", messageIndexB: 0 } }),
      { op: "mean", messageIndexB: 0 },
    );
  });

  test("resolveInterval: only a positive finite number survives", () => {
    assert.strictEqual(resolveInterval(5), 5);
    assert.strictEqual(resolveInterval(0.5), 0.5);
    assert.strictEqual(resolveInterval(0), undefined, "zero → auto levels");
    assert.strictEqual(resolveInterval(-2), undefined);
    assert.strictEqual(resolveInterval(undefined), undefined);
    assert.strictEqual(resolveInterval(NaN), undefined);
    assert.strictEqual(resolveInterval("5" as unknown), undefined, "not a number");
  });

  test("resolveNetcdfCompare: valid rider passes, junk falls back to single render", () => {
    assert.deepStrictEqual(
      resolveNetcdfCompare({
        compare: { op: "a_minus_b", variableIndexB: 0, sliceIndicesB: [1, 0] },
      }),
      { op: "a_minus_b", variableIndexB: 0, sliceIndicesB: [1, 0] },
    );
    // No rider → single render.
    assert.strictEqual(resolveNetcdfCompare({}), undefined);
    // Unknown op → single render.
    assert.strictEqual(
      resolveNetcdfCompare({ compare: { op: "product", variableIndexB: 0, sliceIndicesB: [0] } }),
      undefined,
    );
    // Indices must be a non-negative integer array.
    assert.strictEqual(
      resolveNetcdfCompare({ compare: { op: "mean", variableIndexB: 0, sliceIndicesB: "0" } }),
      undefined,
    );
    assert.strictEqual(
      resolveNetcdfCompare({ compare: { op: "mean", variableIndexB: 0, sliceIndicesB: [-1] } }),
      undefined,
    );
    assert.strictEqual(
      resolveNetcdfCompare({ compare: { op: "mean", variableIndexB: 1.5, sliceIndicesB: [0] } }),
      undefined,
    );
    // An empty index array is valid (a 2-D variable with no extra dimensions).
    assert.deepStrictEqual(
      resolveNetcdfCompare({ compare: { op: "ratio", variableIndexB: 2, sliceIndicesB: [] } }),
      { op: "ratio", variableIndexB: 2, sliceIndicesB: [] },
    );
  });

  test("gribFieldLabel: concise, skips a level or forecast the message does not state", () => {
    const base = {
      index: 3,
      abbreviation: "TMP",
      parameter: "Temperature",
      level: "500",
      forecast: "+6h",
      ensembleMember: null,
    };
    assert.strictEqual(gribFieldLabel(base), "#3 · TMP · 500 · +6h");
    // An ensemble member names its number, which is all that tells two
    // members of one field apart (#1395); member 0, a control, too.
    assert.strictEqual(gribFieldLabel({ ...base, ensembleMember: 7 }), "#3 · TMP · 500 · +6h · member 7");
    assert.strictEqual(gribFieldLabel({ ...base, ensembleMember: 0 }), "#3 · TMP · 500 · +6h · member 0");
    // A derived forecast names its kind, in Rust's words (#1850); `null` and
    // an older object without the key read as before.
    assert.strictEqual(
      gribFieldLabel({ ...base, derivedForecast: "Spread of all members" }),
      "#3 · TMP · 500 · +6h · Spread of all members",
    );
    assert.strictEqual(gribFieldLabel({ ...base, derivedForecast: null }), "#3 · TMP · 500 · +6h");
    assert.strictEqual(gribFieldLabel({ ...base, derivedForecast: undefined }), "#3 · TMP · 500 · +6h");
    // A level the message does not state is `null` (#775), and is left out.
    assert.strictEqual(gribFieldLabel({ ...base, level: null }), "#3 · TMP · +6h");
    assert.strictEqual(gribFieldLabel({ ...base, forecast: null }), "#3 · TMP · 500");
    // Falls back to the full name when there is no abbreviation.
    assert.strictEqual(
      gribFieldLabel({ ...base, abbreviation: null }),
      "#3 · Temperature · 500 · +6h",
    );
  });

  // From the 0.6.2 manual pass (§6): a GRIB2 height stated as 3 with scale
  // factor 1 read `0.30000000000000004` in the Level column and the V
  // component picker (#1844). Both read the label below.
  test("gribFieldLabel: a GRIB2 level with a scale factor reads in its own decimals", () => {
    const native = loadNative();
    assert.ok(native, "native module must load");
    // The umbrella crate's fixture, as vector-pairing.test.ts reads its own.
    const extensionDir = path.join(fixturePath(""), "..", "..", "..");
    const bytes = fs.readFileSync(path.join(extensionDir, "..", "crates", "fieldglass", "tests", "fixtures", "uv_mismatch.grib2"));
    const handle = native.open(bytes);
    // 3 at scale 1 and 30 at scale 2 are one height, 0.3 m.
    assert.strictEqual(gribFieldLabel(handle.messageListing(7)), "#7 · UGRD · 0.3 · +204h");
    assert.strictEqual(gribFieldLabel(handle.messageListing(8)), "#8 · VGRD · 0.3 · +204h");
  });
});

suite("overlay geometry", () => {
  // overlay.ts produces only geographic (lat, lon) polylines — the projection
  // into pixels lives in Rust. These pin the flat-array contract shape every
  // layer hands to `projectOverlay`.

  test("flattenLonLatLines swaps to lat,lon order and counts rings", () => {
    // Input is GeoJSON-order [lon, lat, …]; output must be [lat, lon, …].
    const g = flattenLonLatLines([[10, 20, 11, 21]]);
    assert.deepStrictEqual(Array.from(g.latlon), [20, 10, 21, 11]);
    assert.deepStrictEqual(Array.from(g.ringLengths), [2]);
  });

  test("buildGraticule yields in-range lat,lon lines with a consistent shape", () => {
    const g = buildGraticule(30);
    assert.ok(g.ringLengths.length > 0, "graticule has lines");
    const total = Array.from(g.ringLengths).reduce((a, b) => a + b, 0);
    assert.strictEqual(total * 2, g.latlon.length, "ringLengths must cover every vertex");
    for (let i = 0; i < g.latlon.length; i += 2) {
      assert.ok(g.latlon[i] >= -90 - 1e-9 && g.latlon[i] <= 90 + 1e-9, "lat in range");
      assert.ok(g.latlon[i + 1] >= -180 - 1e-9 && g.latlon[i + 1] <= 180 + 1e-9, "lon in range");
    }
  });

  test("buildGraticule emits no duplicate meridian at the antimeridian", () => {
    // A meridian is a constant-longitude line; +180 and -180 are the same line.
    // The loop excludes +180 so the antimeridian (-180) is stroked once. Walk
    // each line and collect its constant longitude; no two meridians may share
    // one, and +180 must never appear.
    const g = buildGraticule(30);
    const meridianLons = new Set<number>();
    let p = 0;
    for (const len of Array.from(g.ringLengths)) {
      const firstLon = g.latlon[p * 2 + 1];
      let constantLon = true;
      for (let v = 0; v < len; v++) {
        if (g.latlon[(p + v) * 2 + 1] !== firstLon) {
          constantLon = false;
          break;
        }
      }
      if (constantLon) {
        assert.ok(firstLon < 180 - 1e-9, `meridian at +180 must be excluded, got ${firstLon}`);
        assert.ok(!meridianLons.has(firstLon), `duplicate meridian at lon ${firstLon}`);
        meridianLons.add(firstLon);
      }
      p += len;
    }
  });

  test("loadVectorLayer parses the bundled coastline into flat lat,lon", () => {
    const c = loadVectorLayer("coastline");
    assert.ok(c.ringLengths.length > 0, "coastline has polylines");
    const total = Array.from(c.ringLengths).reduce((a, b) => a + b, 0);
    assert.strictEqual(total * 2, c.latlon.length);
  });

  test("every bundled vector layer loads with in-range coordinates", () => {
    // Each Natural Earth asset must satisfy the OverlayGeometry contract the
    // Rust `projectOverlay` reads: flat [lat, lon, …] with ringLengths summing
    // to half its length. A layer whose coordinates were left in GeoJSON
    // (lon, lat) order would sail through the length check but put every
    // latitude outside ±90 — so check the ranges too, which is what catches a
    // swapped-axis asset.
    for (const layer of VECTOR_LAYERS) {
      const g = loadVectorLayer(layer);
      assert.ok(g.ringLengths.length > 0, `${layer} has polylines`);
      const total = Array.from(g.ringLengths).reduce((a, b) => a + b, 0);
      assert.strictEqual(total * 2, g.latlon.length, `${layer} length matches rings`);
      for (let i = 0; i < g.latlon.length; i += 2) {
        const lat = g.latlon[i];
        const lon = g.latlon[i + 1];
        assert.ok(lat >= -90 && lat <= 90, `${layer}: latitude ${lat} out of range`);
        assert.ok(lon >= -180 && lon <= 180, `${layer}: longitude ${lon} out of range`);
      }
      // A polyline needs two vertices to stroke; a stray single point would
      // silently draw nothing.
      for (const n of g.ringLengths) {
        assert.ok(n >= 2, `${layer}: a polyline with ${n} vertices cannot stroke`);
      }
    }
  });

  test("the vector layers are distinct and cached", () => {
    // A copy-paste slip in the asset table (two layers pointing at one file)
    // would otherwise go unnoticed — the panel would offer four toggles that
    // draw the same lines.
    const seen = new Map<string, string>();
    for (const layer of VECTOR_LAYERS) {
      const g = loadVectorLayer(layer);
      const key = `${g.ringLengths.length}:${g.latlon.length}:${g.latlon[0]}`;
      const clash = seen.get(key);
      assert.ok(!clash, `${layer} loaded the same geometry as ${clash}`);
      seen.set(key, layer);
    }
    // The cache hands back the same object rather than re-reading the file.
    assert.strictEqual(loadVectorLayer("rivers"), loadVectorLayer("rivers"));
  });
});

suite("render-panel HTML", () => {
  // The webview's azimuthal-center inputs are the contract with Rust's
  // `orthographic_from_options` / `polar_stereographic_from_options`:
  // orthographic reads a free-form center lon + lat, polar stereographic reads
  // a hemisphere plus a central meridian. Pin the input ids and defaults so the
  // picker can't drift away from what the native side reads (`currentOptions`
  // pulls these by id).

  function fakeMeta(): PanelField {
    return {
      index: 0,
      parameter: null,
      units: null,
      level: null,
      levelType: null,
      referenceTime: null,
      forecast: null,
      uvRelativeToGrid: null,
      reprojectable: true,
      placement: "placed",
      supports: { contours: true, vectors: true, longCsv: true, zonalMean: true, bilinear: true },
      truncation: null,
      ensembleMember: null,
      grid: null,
    };
  }

  test("every projection the picker actually offers survives the clamp", () => {
    // The structural version of the clamp test above: instead of a hand-kept
    // list, read the <option> values straight out of the rendered picker. A new
    // target added to the picker but not to `PROJECTIONS` would silently snap
    // back to "source" — which is exactly what shipped for Mollweide, since the
    // hand-kept list can't notice an option it was never told about.
    const html = renderImagePanelHtml(
      fakeWebview(),
      fakeMeta(),
      "summary",
      registry(),
      combineOps(),
    );
    const select = /<select id="picker-projection">([\s\S]*?)<\/select>/.exec(html);
    assert.ok(select, "the projection picker must be in the panel HTML");
    const offered = [...select[1].matchAll(/<option value="([^"]+)"/g)].map((m) => m[1]);
    assert.ok(offered.length >= 6, `expected the full picker, got ${offered.join(", ")}`);
    for (const projection of offered) {
      assert.strictEqual(
        resolveRerenderOptions({ projection } as Partial<RenderOptions>).projection,
        projection,
        `the picker offers "${projection}" but the clamp drops it back to source`,
      );
    }
    // The world targets (Mollweide, Robinson, Equal Earth) share one control,
    // the central meridian `currentOptions` reads as `picker-world-meridian`.
    assert.ok(
      /<input type="number" id="picker-world-meridian"[^>]*>/.test(html),
      "the shared world-projection central meridian input must exist",
    );
  });

  test("the render panel's script parses, for a message and for a slice panel", () => {
    // The panel's behavior is its bundled script (#1809), which tsc and
    // eslint read as TypeScript. `new Function` parses the bundle the page
    // loads without running it, so a bundling step that broke it shows up
    // here rather than as a panel that paints nothing.
    const native = loadNative();
    assert.ok(native, "native module must load");
    const handle = native.open(fs.readFileSync(fixturePath("netcdf4_dimscale.nc")));
    const slice: SlicePanelData = {
      variables: handle.variables(),
      initial: { variableIndex: handle.variables()[0].index, yDim: 1, xDim: 2, sliceIndices: [0, 0, 0] },
    };
    for (const [label, html] of [
      ["message", renderImagePanelHtml(fakeWebview(), fakeMeta(), "summary", registry(), combineOps())],
      ["slice", renderImagePanelHtml(fakeWebview(), fakeMeta(), "summary", registry(), combineOps(), slice)],
    ] as const) {
      const scripts = [pageBundle(html)];
      assert.ok(scripts.length > 0, `${label}: the panel has a script`);
      for (const body of scripts) {
        assert.doesNotThrow(() => new Function(body), `${label} panel script must parse`);
      }
    }
    const sliceHtml = renderImagePanelHtml(fakeWebview(), fakeMeta(), "summary", registry(), combineOps(), slice);
    assert.ok(/id="line-panel"/.test(sliceHtml), "the slice panel carries the line plot (#172)");
    assert.ok(/id="line-axis"/.test(sliceHtml), "and its axis picker");
    assert.ok(/id="line-toggle"/.test(sliceHtml), "and the box that turns it on (#1037)");
    assert.ok(
      !/id="line-toggle"/.test(renderImagePanelHtml(fakeWebview(), fakeMeta(), "summary", registry(), combineOps())),
      "a GRIB panel has no axis to plot along, so no box",
    );
    for (const [label, html] of [["message", renderImagePanelHtml(fakeWebview(), fakeMeta(), "summary", registry(), combineOps())], ["slice", sliceHtml]] as const) {
      assert.ok(/id="zonal-toggle"/.test(html), `the ${label} panel offers the zonal average (#240)`);
    }
  });

  test("NetCDF: a variable too large to read whole draws one plane, and scrubs (#939)", () => {
    // `t2m(120, 721, 1440)` float32 is about 2.5 GB decoded whole. The handle
    // used to decode and keep the whole variable to draw one plane of it; it
    // now reads the plane and the chunk under it. Two planes are stored, the
    // rest read as the fill value.
    const native = loadNative();
    assert.ok(native, "native module must load");
    const ext = vscode.extensions.getExtension(EXT_ID);
    assert.ok(ext, "extension is installed");
    const file = path.join(
      ext.extensionPath, "..", "crates", "fieldglass-netcdf", "tests", "fixtures",
      "netcdf4_large_sparse.nc",
    );
    assert.ok(fs.existsSync(file), `fixture missing: ${file}`);
    const handle = native.open(fs.readFileSync(file));
    const t2m = handle.variables().find((v) => v.name === "t2m");
    assert.ok(t2m, "t2m is offered");
    const stored = handle.renderGrid(sliceOf({ variableIndex: t2m.index, yDim: 1, xDim: 2, sliceIndices: [7, 0, 0] }, handle.variables()), defaultRenderOptions());
    assert.ok(stored.width > 0 && stored.height > 0);
    assert.strictEqual(stored.usedMax, 90);
    assert.strictEqual(stored.usedMin, -90);
    for (let step = 0; step < 12; step++) {
      const frame = handle.renderGrid(sliceOf({ variableIndex: t2m.index, yDim: 1, xDim: 2, sliceIndices: [step, 0, 0] }, handle.variables()), defaultRenderOptions());
      assert.strictEqual(frame.usedMax == null, step !== 7, `time step ${step}`);
    }
  });

  /** The first message's meta, as the real addon reports it. These tests are
   *  about what Rust answers for a family, so a hand-written meta would test
   *  only what the test author believed it answers. */
  function nativeMeta(file: string): MessageListing {
    const native = loadNative();
    assert.ok(native, "native module must load");
    const bytes = fs.readFileSync(file);
    const handle = file.endsWith(".grib1")
      ? native.open(bytes)
      : native.open(bytes);
    return handle.messageListing(0);
  }

  /** A committed GRIB2 fixture the extension's own corpus does not copy. */
  function crateGrib2Fixture(name: string): string {
    const ext = vscode.extensions.getExtension(EXT_ID);
    assert.ok(ext, `extension ${EXT_ID} not found`);
    return path.join(ext.extensionPath, "..", "crates", "fieldglass-grib2", "tests", "fixtures", name);
  }

  function offeredProjections(meta: PanelField): { offered: string[]; html: string } {
    const html = renderImagePanelHtml(
      fakeWebview(),
      meta,
      "summary",
      registry(),
      combineOps(),
    );
    const select = /<select id="picker-projection">([\s\S]*?)<\/select>/.exec(html);
    assert.ok(select, "the projection picker must be in the panel HTML");
    return { offered: [...select[1].matchAll(/<option value="([^"]+)"/g)].map((m) => m[1]), html };
  }

  test("a spectral message is offered the reprojection targets (#303, #776)", () => {
    // A spherical-harmonic message declares a grid with no points, but
    // `renderGrid` synthesizes a regular lat/lon grid and paints that, and it
    // reprojects like any other. The addon answers for the values, so the meta
    // it hands the panel says so; the panel used to rescue it by family name.
    for (const fixture of ["spectral_simple_t63.grib1", "spectral_simple_t63.grib2"]) {
      const meta = nativeMeta(fixturePath(fixture));
      assert.strictEqual(meta.grid?.label, "spherical_harmonic", fixture);
      assert.strictEqual(meta.placement, "placed", fixture);
      const { offered, html } = offeredProjections(meta);
      assert.ok(
        offered.includes("mollweide") && offered.includes("equirectangular"),
        `${fixture}: a spectral message must offer the reprojection targets, got ${offered.join(", ")}`,
      );
      assert.ok(
        !/Reprojection isn't available/.test(html),
        `${fixture}: the source-only note must not appear for a spectral message`,
      );
    }
  });

  test("a bi-Fourier message has no raster and keeps the source-only picker (#304, #776)", () => {
    // The other grid-less packing: bi-Fourier decodes only to coefficients and
    // does not render at all. The addon says `no_raster`, which is what keeps
    // its Render button off and its picker source-only, with no family name
    // spelled out in TypeScript.
    const meta = nativeMeta(crateGrib2Fixture("bifourier_ellipse_keepaxes.grib2"));
    assert.strictEqual(meta.placement, "no_raster");
    assert.strictEqual(meta.reprojectable, false);
    const { offered, html } = offeredProjections(meta);
    assert.deepStrictEqual(offered, ["source"], `bi-Fourier must stay source-only, got ${offered.join(", ")}`);
    assert.match(html, /<summary>Not available for this grid: Projection\b/, "bi-Fourier hides the picker (#1036)");
    assert.ok(html.includes(UNPLACED_REASON), "and says the grid is not placed");
  });

  test("the message table offers Render exactly where Rust places the values (#776)", () => {
    // One file per placement the table can meet. `unplaceable` still renders,
    // in its own grid coordinates; `no_raster` has nothing to paint.
    const cases: Array<[string, string, boolean]> = [
      [fixturePath("regular_latlon_surface.grib2"), "placed", true],
      [fixturePath("spectral_simple_t63.grib2"), "placed", true],
      [fixturePath("healpix_n4_ring.grib2"), "placed", true],
      [crateGrib2Fixture("polar_stereographic_surface.grib2"), "unplaceable", true],
      [crateGrib2Fixture("bifourier_ellipse_keepaxes.grib2"), "no_raster", false],
    ];
    for (const [file, placement, renders] of cases) {
      const meta = nativeMeta(file);
      const name = path.basename(file);
      assert.strictEqual(meta.placement, placement, name);
      const html = renderHtml(
        fakeWebview(),
        "grib2",
        file,
        [meta],
        undefined,
        undefined,
        false,
      );
      assert.strictEqual(html.includes('class="render-na"'), !renders, `${name}: unrenderable note`);
      assert.strictEqual(html.includes('<span class="not-drawn" role="note" aria-label="Not drawn">Not drawn</span>'), !renders, `${name}: marked`);
    }
  });

  // `members_7_8.grib2` from the release pass: the committed 4.1 message
  // (member 7) and the same with §4 octet 36, the perturbation number, set to
  // 8. The two differ in nothing else, so the member is what names each in the
  // pickers, the panel's heading and the message table (#1395).
  test("each ensemble member is named in the pickers, the heading and the table (#1395)", () => {
    const native = loadNative();
    assert.ok(native, "native module must load");
    const seven = Buffer.from(fs.readFileSync(crateGrib2Fixture("ensemble_member_4_1.grib2")));
    const eight = Buffer.from(seven);
    let at = 16;
    while (eight[at + 4] !== 4) {
      at += eight.readUInt32BE(at);
    }
    assert.strictEqual(eight[at + 35], 7, "the fixture is member 7");
    eight[at + 35] = 8;
    const messages = listMessages(native.open(Buffer.concat([seven, eight])));
    assert.deepStrictEqual(messages.map((m) => m.ensembleMember), [7, 8], "Rust reads each member");
    const [a, b] = messages.map(gribFieldLabel);
    assert.ok(a.endsWith(" · member 7") && b.endsWith(" · member 8"), `${a} | ${b}`);
    assert.strictEqual(a.replace("#0", "#1").replace("member 7", "member 8"), b, "nothing else differs");

    const subtitle = (m: MessageListing) => {
      const html = renderImagePanelHtml(fakeWebview(), m, "summary", [], []);
      // Read as a user reads it: the page keeps each dot with the text
      // before it by a no-break space (#1429).
      return (/<span class="crumbs" id="crumbs">([^<]*)<\/span>/.exec(html)?.[1] ?? "").replace(/&nbsp;/g, " ");
    };
    assert.ok(subtitle(messages[0]).endsWith(" › member 7"), subtitle(messages[0]));
    assert.ok(subtitle(messages[1]).endsWith(" › member 8"), subtitle(messages[1]));

    const table = (ms: MessageListing[]) =>
      renderHtml(fakeWebview(), "grib2", "/tmp/members.grib2", ms, undefined, undefined, false);
    const cells = (html: string) =>
      [...html.matchAll(/<tr class="msg-row"[^>]*>([\s\S]*?)<\/tr>/g)].map((row) =>
        [...row[1].matchAll(/<td>([\s\S]*?)<\/td>/g)].map((c) => c[1].trim()));
    const html = table(messages);
    const headers = [...html.matchAll(/<th>([^<]*)<\/th>/g)].map((h) => h[1]);
    const column = headers.indexOf("Member");
    assert.strictEqual(column, headers.indexOf("Fcst") + 1, `a Member column after Fcst: ${headers.join(", ")}`);
    assert.deepStrictEqual(cells(html).map((row) => row[column]), ["7", "8"]);
    // No row opens (#1702), so nothing spans the columns.
    const columns = (h: string) => (/<thead>([\s\S]*?)<\/thead>/.exec(h)?.[1].match(/<th\b/g) ?? []).length;
    assert.ok(!html.includes("colspan"), "no row spans the columns");
    // A file of no members has no Member column.
    const plain = table([nativeMeta(fixturePath("regular_latlon_surface.grib2"))]);
    assert.ok(!plain.includes("<th>Member</th>"));
    assert.strictEqual(columns(plain), columns(html) - 1, "one column fewer");
  });

  test("a grid template this build does not model is not offered Render (#776)", () => {
    // The committed lat/lon fixture with its §3 template renumbered to 3.4,
    // which this build does not parse: the addon says `unsupported`, decode
    // would refuse, so the table must not offer a Render button.
    const native = loadNative();
    assert.ok(native, "native module must load");
    const bytes = Buffer.from(fs.readFileSync(fixturePath("regular_latlon_surface.grib2")));
    let at = 16;
    while (bytes[at + 4] !== 3) {
      at += bytes.readUInt32BE(at);
    }
    bytes.writeUInt16BE(4, at + 12);
    const meta = native.open(bytes).messageListing(0);
    assert.strictEqual(meta.placement, "unsupported");
    const html = renderHtml(
      fakeWebview(),
      "grib2",
      "/tmp/unsupported.grib2",
      [meta],
      undefined,
      undefined,
      false,
    );
    assert.ok(html.includes('class="render-na"'), "the unrenderable note");
    assert.ok(html.includes("Uses grid template 3.4, which Fieldglass doesn&#39;t draw."), "naming the template");
  });

  test("an unplaceable grid renders but offers no map target (#776)", () => {
    const meta = nativeMeta(crateGrib2Fixture("polar_stereographic_surface.grib2"));
    assert.strictEqual(meta.placement, "unplaceable");
    const { offered } = offeredProjections(meta);
    assert.deepStrictEqual(offered, ["source"], `got ${offered.join(", ")}`);
  });

  test("a polar grid core does not place shows no corner in the caption or the table (#1011)", () => {
    const native = loadNative();
    assert.ok(native, "native module must load");
    // GRIB1: the CMC polar message with Dx = Dy (GDS octets 21-26, u24
    // metres) set to `step`. 7000 km is past the 6367 km Earth and inside the
    // 11 882 km plane, the band only the declared-Earth floor refuses.
    const grib1 = (step: number): MessageListing => {
      const bytes = Buffer.from(fs.readFileSync(path.join(
        vscode.extensions.getExtension(EXT_ID)!.extensionPath, "..", "crates", "fieldglass-grib1", "tests", "fixtures",
        "cmc_wind_300_2010052400_p012.grib",
      )));
      const gds = 8 + bytes.readUIntBE(8, 3);
      assert.strictEqual(bytes[gds + 5], 5, "a polar stereographic GDS");
      bytes.writeUIntBE(step, gds + 20, 3);
      bytes.writeUIntBE(step, gds + 23, 3);
      return native.open(bytes).messageListing(0);
    };
    // GRIB2: the §3.20 fixture on an Earth of `radius` m under 100 km cells,
    // the edit placement.rs and point-operations.test.ts make (#1002).
    const grib2 = (radius: number): MessageListing => {
      const bytes = Buffer.from(fs.readFileSync(crateGrib2Fixture("polar_stereographic_surface.grib2")));
      let at = 16;
      while (bytes[at + 4] !== 3) {
        at += bytes.readUInt32BE(at);
      }
      bytes[at + 14] = 1;
      bytes[at + 15] = 0;
      bytes.writeUInt32BE(radius, at + 16);
      bytes.writeUInt32BE(100_000_000, at + 55);
      bytes.writeUInt32BE(100_000_000, at + 59);
      return native.open(bytes).messageListing(0);
    };
    const table = (meta: MessageListing) =>
      renderHtml(fakeWebview(), "grib2", "x.grib2", [meta], undefined, undefined, false);

    for (const [name, meta] of [["GRIB1, Dx = 7000 km", grib1(7_000_000)], ["GRIB2, R = 80 km", grib2(80_000)]] as const) {
      assert.strictEqual(meta.placement, "unplaceable", name);
      assert.strictEqual(meta.grid?.corners, null, `${name}: no corner pair`);
      assert.ok(!describeProjection(meta).includes("→"), `${name}: ${describeProjection(meta)}`);
      assert.ok(!table(meta).includes("→"), `${name}: the table states no corner`);
    }
    // The controls place, and show their corners in both.
    for (const [name, meta] of [["GRIB1, Dx = 60 km", grib1(60_000)], ["GRIB2, R = 120 km", grib2(120_000)]] as const) {
      assert.strictEqual(meta.placement, "placed", name);
      assert.ok(describeProjection(meta).includes("→"), `${name}: ${describeProjection(meta)}`);
      assert.ok(table(meta).includes("→"), `${name}: the table states the corners`);
    }
  });

  test("the colormap picker offers the whole Rust registry and defaults to viridis", () => {
    const cmaps = registry();
    assert.ok(cmaps.length >= 8, `expected the full registry, got ${cmaps.length}`);

    const html = renderImagePanelHtml(
      fakeWebview(),
      fakeMeta(),
      "summary",
      cmaps,
      combineOps(),
    );
    const select = /<select id="picker-colormap">([\s\S]*?)<\/select>/.exec(html);
    assert.ok(select, "the colormap picker must be in the panel HTML");
    const offered = [...select[1].matchAll(/<option value="([^"]+)"/g)].map((m) => m[1]);
    assert.deepStrictEqual(
      offered.slice().sort(),
      cmaps.map((c) => c.name).sort(),
      "the picker must offer exactly the colormaps the renderer has",
    );
    // Every offered name must survive the provider clamp, or picking it would
    // silently paint the default instead — the #71 failure mode.
    for (const name of offered) {
      assert.strictEqual(
        resolveRerenderOptions({ colormap: name }).colormap,
        name,
        `the picker offers "${name}" but the clamp drops it`,
      );
    }
    // viridis is selected out of the box, so an untouched panel renders exactly
    // as it did before the registry existed.
    assert.ok(
      /<option value="viridis" selected>/.test(html),
      "viridis must be the pre-selected default",
    );
    assert.ok(/id="reverse-colormap"/.test(html), "the reverse toggle must exist");
    assert.ok(/id="scale-log"/.test(html), "the log10 scale toggle must exist");
    // The legend gradient is data, not CSS: the stops ride along in the script
    // payload and syncColorbar paints from them.
    assert.ok(Array.isArray(pageData(html).colormaps), "the registry must be embedded");
    assert.ok(
      !/rgb\(68, 1, 84\)/.test(html),
      "the hardcoded viridis CSS gradient must be gone",
    );
  });

  test("an unknown colormap snaps to the native default", () => {
    // Same clamp philosophy as the projection: a stale or typo'd name must not
    // round-trip into an error popup from Rust.
    assert.strictEqual(
      resolveRerenderOptions({ colormap: "jet" }).colormap,
      undefined,
      "unknown colormap must fall back to the native default",
    );
    assert.strictEqual(resolveRerenderOptions({}).reverseColormap, false);
    assert.strictEqual(
      resolveRerenderOptions({ colormap: "turbo", reverseColormap: true }).reverseColormap,
      true,
    );
  });

  test("the Compare picker appears only with two or more fields (#239)", () => {
    const html2 = renderImagePanelHtml(
      fakeWebview(),
      fakeMeta(),
      "summary",
      registry(),
      combineOps(),
      undefined,
      [
        { index: 0, label: "#0 · A" },
        { index: 1, label: "#1 · B" },
      ],
    );
    assert.ok(/id="compare-op"/.test(html2), "the operation selector must exist");
    assert.ok(/id="compare-field-b"/.test(html2), "the Field B selector must exist");
    assert.ok(
      /value="a_minus_b"/.test(html2) && /value="ratio"/.test(html2),
      "the five combine operations must be offered",
    );
    // The picker's op wire values — sourced from Rust via combineOps() — must
    // each be offered and accepted by resolveGribCompare (single source, #342).
    const opTags = combineOps().map((o) => o.value);
    assert.ok(opTags.length >= 5, "the combine-op registry must be populated");
    for (const op of opTags) {
      assert.ok(
        html2.includes(`value="${op}"`),
        `the picker must offer the "${op}" operation`,
      );
      assert.ok(
        resolveGribCompare({ compare: { op, messageIndexB: 1 } }),
        `resolveGribCompare must accept the picker's "${op}"`,
      );
    }

    // A single-field file (or none) shows no Compare row at all.
    const html1 = renderImagePanelHtml(
      fakeWebview(),
      fakeMeta(),
      "summary",
      registry(),
      combineOps(),
      undefined,
      [{ index: 0, label: "#0 · only" }],
    );
    assert.ok(!/id="compare-op"/.test(html1), "no Compare row for a lone field");
    const htmlNone = renderImagePanelHtml(
      fakeWebview(),
      fakeMeta(),
      "summary",
      registry(),
      combineOps(),
    );
    assert.ok(!/id="compare-op"/.test(htmlNone), "no Compare row when unset");
  });

  test("azimuthal center inputs expose the free-form fields currentOptions reads", () => {
    const html = renderImagePanelHtml(
      fakeWebview(),
      fakeMeta(),
      "summary",
      registry(),
      combineOps(),
    );
    // The orthographic center and the polar central meridian are free-form
    // number inputs (no preset <select> for the ortho center any more); the
    // polar hemisphere stays a two-option select.
    assert.ok(
      !/id="picker-preset-ortho"/.test(html),
      "the fixed-preset ortho select must be gone — the center is free-form now",
    );
    for (const id of [
      "picker-center-lon",
      "picker-center-lat",
      "picker-central-meridian",
    ]) {
      assert.ok(
        new RegExp(`<input type="number" id="${id}"[^>]*>`).test(html),
        `${id} number input must exist (read by currentOptions)`,
      );
    }
    // The free-form fields default to 0 so the initial view matches the prior
    // Atlantic / 0° central-meridian default.
    for (const id of ["picker-center-lon", "picker-center-lat", "picker-central-meridian"]) {
      assert.ok(
        new RegExp(`id="${id}"[^>]*value="0"`).test(html),
        `${id} must default to 0`,
      );
    }
    // The polar hemisphere is still a north/south select.
    const hemi = /<select id="picker-preset-polar">([\s\S]*?)<\/select>/.exec(html);
    assert.ok(hemi, "picker-preset-polar hemisphere select must exist");
    const values: string[] = [];
    const optionRe = /<option value="([^"]*)"/g;
    let m: RegExpExecArray | null;
    while ((m = optionRe.exec(hemi[1])) !== null) {
      values.push(m[1]);
    }
    assert.deepStrictEqual(
      values,
      ["north", "south"],
      "polar hemisphere select must match Rust's recognized set",
    );
  });
});

suite("overlay projection (native)", () => {
  // The forward projection runs in Rust via `projectOverlay`. These pin the
  // additive napi contract: a well-formed ProjectedOverlay whose segLengths
  // account for every xy pair, for both a warped target and the source
  // projection (which maps through the grid's own inverse).

  function grib1Handle() {
    const native = loadNative();
    assert.ok(native, "native module must load");
    const bytes = fs.readFileSync(fixturePath("cmc_wind_300_2010052400_p012.grib"));
    return native.open(bytes);
  }

  test("projectOverlay maps coastline into the warped raster's pixel space", () => {
    const handle = grib1Handle();
    const coast = loadVectorLayer("coastline");
    const eqr: RenderOptions = {
      projection: "equirectangular",
      resampling: "nearest",
      orientation: "north_up",
    };
    const out = handle.projectOverlay(0, eqr, { latlon: coast.latlon, ringLengths: coast.ringLengths });
    const total = Array.from(out.segLengths).reduce((a, b) => a + b, 0);
    assert.strictEqual(total * 2, out.xy.length, "segLengths must account for every xy pair");
    assert.ok(out.xy.length > 0, "coastline should project to a non-empty geometry");
  });

  test("source projection projects the overlay through the grid's inverse map", () => {
    // The source raster paints grid point (i, j) at pixel (i, j), so the
    // overlay maps through the grid's own inverse — coastlines/graticule show
    // on the source projection too, not only the warped targets.
    const handle = grib1Handle();
    const coast = loadVectorLayer("coastline");
    const out = handle.projectOverlay(0, defaultRenderOptions(), { latlon: coast.latlon, ringLengths: coast.ringLengths });
    const total = Array.from(out.segLengths).reduce((a, b) => a + b, 0);
    assert.strictEqual(total * 2, out.xy.length, "segLengths must account for every xy pair");
    assert.ok(out.xy.length > 0, "coastline should project onto the source raster");
  });

  test("projectOverlay throws on an unrenderable target so the panel can recover", () => {
    // A Web Mercator window lying entirely poleward of the ±85.05° cutoff is
    // rejected by the warp setup. projectOverlay must surface that as a thrown
    // error (the provider reports it as a seq-tagged `overlayError`, which the
    // panel handles by re-arming the overlay instead of dead-ending it).
    const handle = grib1Handle();
    const coast = loadVectorLayer("coastline");
    const opts: RenderOptions = {
      projection: "web_mercator",
      resampling: "nearest",
      orientation: "north_up",
      boundsLatMin: 86,
      boundsLatMax: 88,
      boundsLonMin: -10,
      boundsLonMax: 10,
    };
    assert.throws(
      () => handle.projectOverlay(0, opts, { latlon: coast.latlon, ringLengths: coast.ringLengths }),
      /Web Mercator/,
    );
  });
});

suite("NetCDF 2-D slice rendering (#122)", () => {
  // End-to-end across the napi boundary: the committed classic ERSST fixture
  // (time × lev × lat × lon, regular 2° grid) lists `sst` as renderable, and a
  // slice renders through both the source and equirectangular targets.

  function netcdfHandle() {
    const native = loadNative();
    assert.ok(native, "native module must load");
    const bytes = fs.readFileSync(fixturePath("ersst_v5_187001_cdf1.nc"));
    return native.open(bytes);
  }

  test("variables() detects the horizontal axes of a 4-D field", () => {
    const handle = netcdfHandle();
    const sst = handle.variables().find((v) => v.name === "sst");
    assert.ok(sst, "sst must be renderable");
    assert.strictEqual(sst.dims.length, 4, "sst is time × lev × lat × lon");
    // lat is axis 2, lon axis 3 in declared order.
    assert.strictEqual(sst.detectedYDim, 2);
    assert.strictEqual(sst.detectedXDim, 3);
  });

  test("renderGrid paints a slice in source and equirectangular projections", () => {
    const handle = netcdfHandle();
    const sst = handle.variables().find((v) => v.name === "sst");
    assert.ok(sst);
    const indices = sst.dims.map(() => 0);
    const source = handle.renderGrid(
      sliceOf({ variableIndex: sst.index, yDim: sst.detectedYDim ?? 2, xDim: sst.detectedXDim ?? 3, sliceIndices: indices }, handle.variables()),
      defaultRenderOptions(),
    );
    assert.strictEqual(source.width, 180);
    assert.strictEqual(source.height, 89);
    assert.strictEqual(source.rgba.length, 180 * 89 * 4);

    const warped = handle.renderGrid(
      sliceOf({ variableIndex: sst.index, yDim: 2, xDim: 3, sliceIndices: indices }, handle.variables()),
      { projection: "equirectangular", resampling: "nearest", orientation: "north_up" },
    );
    assert.ok(warped.width > 0 && warped.height > 0);
    assert.ok(warped.usedLatMin !== undefined, "warp echoes its extent back");
  });

  test("renderGrid of a combined slice target differences two slices of a variable (#239)", () => {
    const handle = netcdfHandle();
    const sst = handle.variables().find((v) => v.name === "sst");
    assert.ok(sst);
    const indices = sst.dims.map(() => 0);
    const [y, x] = [sst.detectedYDim ?? 2, sst.detectedXDim ?? 3];

    // A − A on identical slice indices: every present cell is exactly 0.
    const self = handle.renderGrid(
      { a: sliceOf({ variableIndex: sst.index, yDim: y, xDim: x, sliceIndices: indices }, handle.variables()), b: sliceOf({ variableIndex: sst.index, yDim: y, xDim: x, sliceIndices: indices }, handle.variables()), op: "a_minus_b" },
      defaultRenderOptions(),
    );
    assert.strictEqual(self.usedMin, 0, "self-difference minimum is 0");
    assert.strictEqual(self.usedMax, 0, "self-difference maximum is 0");
    assert.strictEqual(self.rgba.length, self.width * self.height * 4);

    // Stepping the lev dimension for field B gives a real difference of the
    // same geometry (the "two levels / two time steps" workflow).
    const bIndices = indices.slice();
    bIndices[1] = Math.min(1, Math.max(0, sst.dims[1].length - 1)); // lev axis
    const diff = handle.renderGrid(
      { a: sliceOf({ variableIndex: sst.index, yDim: y, xDim: x, sliceIndices: indices }, handle.variables()), b: sliceOf({ variableIndex: sst.index, yDim: y, xDim: x, sliceIndices: bIndices }, handle.variables()), op: "a_minus_b" },
      defaultRenderOptions(),
    );
    assert.strictEqual(diff.rgba.length, diff.width * diff.height * 4);

    // A bad op is a clear error.
    assert.throws(
      () => handle.renderGrid(
        { a: sliceOf({ variableIndex: sst.index, yDim: y, xDim: x, sliceIndices: indices }, handle.variables()), b: sliceOf({ variableIndex: sst.index, yDim: y, xDim: x, sliceIndices: indices }, handle.variables()), op: "product" as never },
        defaultRenderOptions(),
      ),
      /unknown combine op/,
    );
  });

  test("projectContours returns isoline runs for a NetCDF slice (#238)", () => {
    const handle = netcdfHandle();
    const sst = handle.variables().find((v) => v.name === "sst");
    assert.ok(sst);
    const indices = sst.dims.map(() => 0);
    const [y, x] = [sst.detectedYDim ?? 2, sst.detectedXDim ?? 3];

    // Auto levels: a real SST field has interior isolines.
    const auto = handle.projectContours(
      sliceOf({ variableIndex: sst.index, yDim: y, xDim: x, sliceIndices: indices }, handle.variables()),
      {
      projection: "equirectangular",
      resampling: "nearest",
      orientation: "north_up",
    },
    );
    assert.ok(auto.xy.length > 0, "auto-level contours produce runs");
    assert.strictEqual(auto.xy.length % 2, 0, "xy is flat (x, y) pairs");
    assert.ok(auto.segLengths.length > 0, "runs are grouped by vertex count");

    // A manual interval also produces runs (a different set of levels).
    const manual = handle.projectContours(
      sliceOf({ variableIndex: sst.index, yDim: y, xDim: x, sliceIndices: indices }, handle.variables()),
      {
      projection: "source",
      resampling: "nearest",
      orientation: "north_up",
    },
      { interval: 2 },
    );
    assert.ok(manual.xy.length > 0, "manual-interval contours produce runs");
  });

  test("probe reads the field under a NetCDF pixel (#172)", () => {
    const handle = netcdfHandle();
    const sst = handle.variables().find((v) => v.name === "sst");
    assert.ok(sst);
    const indices = sst.dims.map(() => 0);
    const [y, x] = [sst.detectedYDim ?? 2, sst.detectedXDim ?? 3];
    const opts = { projection: "source" as const, resampling: "nearest" as const, orientation: "north_up" as const };

    // A pixel well inside the 180×89 grid resolves to a cell.
    const r = handle.probePixel(sliceOf({ variableIndex: sst.index, yDim: y, xDim: x, sliceIndices: indices }, handle.variables()), opts, 90, 44);
    assert.ok(r, "an in-grid pixel returns a result");
    assert.strictEqual(r.gridI, 90);
    assert.strictEqual(r.gridJ, 44);
    // It is geolocated (regular lat/lon grid) and reports a value or a hole.
    assert.strictEqual(typeof r.lat, "number");
    assert.strictEqual(typeof r.lon, "number");
    assert.ok(r.value === undefined || typeof r.value === "number");

    // A click past the raster is nothing.
    assert.strictEqual(
      handle.probePixel(sliceOf({ variableIndex: sst.index, yDim: y, xDim: x, sliceIndices: indices }, handle.variables()), opts, 9999, 9999),
      null,
      "off-raster returns null",
    );
  });

  // --- The line through a probed cell (#172) ---------------------------------

  function dimscaleHandle() {
    const native = loadNative();
    assert.ok(native, "native module must load");
    return native.open(fs.readFileSync(fixturePath("netcdf4_dimscale.nc")));
  }

  // --- Zonal average (#240) ---------------------------------------------------

  test("zonalMean averages each GRIB row as eccodes does (#240)", () => {
    const native = loadNative();
    assert.ok(native, "native module must load");
    const handle = native.open(fs.readFileSync(fixturePath("regular_latlon_surface.grib2")));
    const zonal = handle.zonalMean(0);
    assert.strictEqual(zonal.dimension, "latitude");
    assert.strictEqual(zonal.coordinateUnits, "degrees_north");
    assert.strictEqual(zonal.values.length, 31, "one point per row");
    // eccodes 2.34.1, `grib_get_data -L "%.9f %.9f"` grouped by latitude.
    for (const [row, lat, mean] of [
      [0, 60, 275.48492431812497],
      [15, 30, 291.54675292875],
      [30, 0, 301.342529296875],
    ] as const) {
      assert.ok(zonal.coordinates, "latitudes are stated");
      assert.ok(Math.abs(zonal.coordinates[row] - lat) < 1e-6, `row ${row} at ${zonal.coordinates[row]}`);
      assert.ok(
        Math.abs(zonal.values[row] - mean) <= 1e-8 * mean,
        `row ${row}: ${zonal.values[row]} where eccodes says ${mean}`,
      );
    }
  });

  test("zonalMean refuses a projected grid, and says why (#240)", () => {
    const native = loadNative();
    assert.ok(native, "native module must load");
    const handle = native.open(fs.readFileSync(fixturePath("eta_lambert_msg0.grib2")));
    assert.throws(() => handle.zonalMean(0), /circles of latitude/);
  });

  test("zonalMean on a NetCDF slice runs along its latitude rows (#240)", () => {
    const handle = netcdfHandle();
    const sst = handle.variables().find((v) => v.name === "sst");
    assert.ok(sst);
    const [y, x] = [sst.detectedYDim ?? 2, sst.detectedXDim ?? 3];
    const zonal = handle.zonalMean(sliceOf({ variableIndex: sst.index, yDim: y, xDim: x, sliceIndices: sst.dims.map(() => 0) }, handle.variables()));
    assert.strictEqual(zonal.values.length, sst.dims[y].length, "one point per latitude row");
    assert.ok(zonal.coordinates && zonal.coordinates.length === zonal.values.length);
    // ERSST masks land, so a row can be a gap; the ocean rows are sea
    // temperatures in the ordinary range.
    const present = zonal.values.filter((_, i) => zonal.mask[i] === 1);
    assert.ok(present.length > 0, "some rows hold ocean");
    assert.ok(present.every((v) => v > -5 && v < 35), `SST row means ${Math.min(...present)}..${Math.max(...present)}`);
  });

  test("line reads a time series through a NetCDF cell (#172)", () => {
    // `temperature(time=2, lat=3, lon=4)` holds `t·12 + j·4 + i`, so every
    // value states its own position. Reference values from netCDF4-python:
    // `ds['temperature'][:, 1, 2]` and `ds['time'][:]`.
    const handle = dimscaleHandle();
    const t = handle.variables().find((v) => v.name === "temperature");
    assert.ok(t, "the fixture's 3-D variable");
    const line = handle.decodeLine(lineOf(handle.variables(), t.index, 0, [0, 1, 2]));
    assert.deepStrictEqual(line.values, [6, 18]);
    assert.deepStrictEqual(line.mask, [1, 1]);
    assert.strictEqual(line.dimension, "time");
    assert.strictEqual(line.units, "K");
    assert.deepStrictEqual(line.coordinates, [0, 6]);
    assert.strictEqual(line.coordinateUnits, "hours since 2020-01-01 00:00:00");
    assert.strictEqual(line.min, 6);
    assert.strictEqual(line.max, 18);
  });

  test("line reads along a horizontal axis too, and ignores that axis's index", () => {
    const handle = dimscaleHandle();
    const t = handle.variables().find((v) => v.name === "temperature");
    assert.ok(t);
    // `ds['temperature'][1, 2, :]` → [20, 21, 22, 23].
    const line = handle.decodeLine(lineOf(handle.variables(), t.index, 2, [1, 2, 0]));
    assert.deepStrictEqual(line.values, [20, 21, 22, 23]);
    assert.deepStrictEqual(handle.decodeLine(lineOf(handle.variables(), t.index, 2, [1, 2, 3])).values, line.values);
  });

  test("line refuses an axis the variable does not have", () => {
    const handle = dimscaleHandle();
    const t = handle.variables().find((v) => v.name === "temperature");
    assert.ok(t);
    assert.throws(() => handle.decodeLine(lineOf(handle.variables(), t.index, 9, [0, 0, 0])), /along_dim 9/);
  });

  test("lineIndices writes the probed cell into the slice on screen (#172)", () => {
    const spec = { variableIndex: 0, yDim: 1, xDim: 2, sliceIndices: [5, 0, 0] };
    assert.deepStrictEqual(lineIndices(spec, 3, 1), [5, 1, 3], "row into yDim, column into xDim");
    assert.deepStrictEqual(spec.sliceIndices, [5, 0, 0], "the slice on screen is not mutated");
    // A request that cannot name a cell reads nothing rather than some other cell.
    assert.strictEqual(lineIndices(spec, -1, 0), null);
    assert.strictEqual(lineIndices(spec, 1.5, 0), null);
    assert.strictEqual(lineIndices(spec, "3", 1), null);
    assert.strictEqual(lineIndices({ ...spec, sliceIndices: [0] }, 0, 0), null);
  });

  test("a panel's held positions reach the handle by name (#1075)", () => {
    const dims = (...names: string[]) => names.map((name) => ({ name, length: 4 }));
    const t = { index: 0, name: "t", dims: dims("time", "level", "lat", "lon") };
    const variables = [t] as unknown as VariableInfo[];
    assert.deepStrictEqual(
      sliceOf({ variableIndex: 0, yDim: 2, xDim: 3, sliceIndices: [3, 1, 0, 0] }, variables),
      { variable: 0, yDim: 2, xDim: 3, selection: { time: { index: 3 }, level: { index: 1 } } },
      "the two drawn axes are left out",
    );
    assert.deepStrictEqual(
      lineOf(variables, 0, 0, [3, 1, 2, 2]),
      { variable: 0, alongDim: 0, selection: { level: { index: 1 }, lat: { index: 2 }, lon: { index: 2 } } },
      "the axis read along is left out",
    );
    assert.deepStrictEqual(
      lineOf(variables, 0, 0, [3, 1, 2, 2], true).selection,
      { time: { index: 3 }, level: { index: 1 }, lat: { index: 2 }, lon: { index: 2 } },
      "a held line names every axis",
    );
    // An axis used twice is named as a saved view names it.
    const cov = { index: 1, name: "cov", dims: dims("x", "x", "time") };
    assert.deepStrictEqual(selectionOf(cov, [0, 1], [0, 0, 2]), { time: { index: 2 } });
    assert.deepStrictEqual(selectionOf(cov, [2], [1, 3, 0]), { x: { index: 1 }, "x#2": { index: 3 } });
    const odd = { index: 2, name: "odd", dims: dims("__proto__", "y", "x") };
    assert.strictEqual(JSON.stringify(selectionOf(odd, [1, 2], [2, 0, 0])), '{"__proto__":{"index":2}}');
    // A generated key skips a name a dimension has, as Rust's does.
    const taken = { index: 3, name: "taken", dims: dims("d", "d", "d#2", "y", "x") };
    assert.deepStrictEqual(selectionOf(taken, [3, 4], [1, 2, 3, 0, 0]), {
      d: { index: 1 },
      "d#3": { index: 2 },
      "d#2": { index: 3 },
    });
    const first = { index: 4, name: "first", dims: dims("d#2", "d", "d", "d#3", "d") };
    assert.deepStrictEqual(Object.keys(selectionOf(first, [], [0, 0, 0, 0, 0])), ["d#2", "d", "d#4", "d#3", "d#5"]);
    // A variable not listed holds nothing, for Rust to refuse.
    assert.deepStrictEqual(selectionOf(undefined, [], [0]), {});
  });

  test("projectOverlay maps a coastline onto the synthesized lat/lon grid", () => {
    const handle = netcdfHandle();
    const sst = handle.variables().find((v) => v.name === "sst");
    assert.ok(sst);
    const coast = loadVectorLayer("coastline");
    const out = handle.projectOverlay(
      { variable: sst.index, yDim: 2, xDim: 3, selection: {} },
      { projection: "equirectangular", resampling: "nearest", orientation: "north_up" },
      { latlon: coast.latlon, ringLengths: coast.ringLengths },
    );
    const total = Array.from(out.segLengths).reduce((a, b) => a + b, 0);
    assert.strictEqual(total * 2, out.xy.length, "segLengths must account for every xy pair");
    assert.ok(out.xy.length > 0, "coastline should project onto the slice raster");
  });

  // A spectral message reads level = levelType = "Ground or water surface", so
  // joining the two printed the surface name twice — in the panel header and in
  // the exported PNG, whose canvas is sized from that very line.
  // The in-viewer P1 edit is dormant (`editable` is false), so this markup is
  // never built today — which is exactly why it needs a test: whoever turns
  // general PDS editing on inherits whatever shape it was left in. It was left
  // showing `forecastHours`, a *normalized* value, while the edit writes the
  // The slice picker opens a curvilinear file on the right plane (#218).
  //
  // #445 gave these grids geolocation; this is the last mile. A curvilinear
  // variable has no 1-D coordinate variable to detect an axis from, so the
  // picker's fallback — the variable's first two dimensions — chose the plane.
  // For RTOFS that is `(MT, Y, X)`: a length-1 time axis against Y, rendering
  // as a 200x1 sliver of the wrong plane with no geolocation, which the user
  // had to notice and correct by hand.
  //
  // Asserted here rather than on the webview's own expression because the
  // picker now reads the default straight from the listing (#1397).
  test("a curvilinear variable opens on its geolocated plane, not its first two dims", () => {
    const native = loadNative();
    assert.ok(native, "native binding required");

    const cases: Array<[string, string, string, number, number]> = [
      ["tripolar", "rtofs_tripolar_arctic.nc", "ice_thickness", 1, 2],
      ["swath", "mirs_swath_n21.nc", "TPW", 0, 1],
    ];
    for (const [label, fixture, name, wantY, wantX] of cases) {
      const bytes = fs.readFileSync(
        path.join(__dirname, "..", "..", "..", "..", "crates", "fieldglass-netcdf",
          "tests", "fixtures", fixture),
      );
      const handle = native.open(bytes);
      const v = handle.variables().find((x) => x.name === name);
      assert.ok(v, `${label}: ${name} is renderable`);

      assert.strictEqual(v.detectedYDim, wantY, `${label}: detected Y`);
      assert.strictEqual(v.detectedXDim, wantX, `${label}: detected X`);

      // The picker opens on the variable's default axes (#1397), which are
      // the detected pair when the file names one.
      const [y, x] = [v.defaultYDim, v.defaultXDim];
      assert.deepStrictEqual([y, x], [wantY, wantX], `${label}: default axes`);

      // Both chosen axes must be real image axes, not a length-1 slice axis.
      assert.ok(v.dims[y].length > 1, `${label}: Y axis has extent`);
      assert.ok(v.dims[x].length > 1, `${label}: X axis has extent`);

      // And the default actually geolocates — reprojection is what #218 is for.
      const rendered = handle.renderGrid(
        sliceOf({ variableIndex: v.index, yDim: y, xDim: x, sliceIndices: v.dims.map(() => 0) }, handle.variables()),
        { projection: "equirectangular", resampling: "nearest", orientation: "north_up" },
      );
      assert.ok(
        rendered.projectionSummary.includes("curvilinear"),
        `${label}: the default plane should be the curvilinear one, got ${rendered.projectionSummary}`,
      );
      // The raster no longer mirrors the array: a curvilinear grid's shape says
      // nothing about its geography, so the box target takes its shape from the
      // window instead (#515). What must still hold is that this is a real 2-D
      // image — the sliver #218 is about would have an axis of 1 — and that
      // nothing is downsampled.
      assert.ok(
        rendered.width > 1 && rendered.height > 1,
        `${label}: expected a 2-D raster, got ${rendered.width}x${rendered.height}`,
      );
      // Since #514 a reprojection is also floored to 720 on its long edge, so a
      // coarse grid is drawn at display scale rather than at the data's. The
      // long edge is therefore the source's or that floor, whichever is larger:
      // the tripolar window is 260 across and takes the floor, the 768-line
      // swath keeps its own. Nothing is downsampled either way.
      assert.strictEqual(
        Math.max(rendered.width, rendered.height),
        Math.max(v.dims[y].length, v.dims[x].length, 720),
        `${label}: the long edge should be the source's, or the #514 floor`,
      );
    }
  });

  // A variable with no detected lat/lon opens on its last two dimensions
  // (#1397), on opening and on a switch. `PRODUCT/qa_value` is time × scanline
  // × ground_pixel; its first two would draw time against scanline.
  test("an unnamed variable opens on its last two dimensions, and a switch picks the same", () => {
    const native = loadNative();
    assert.ok(native, "native binding required");
    const bytes = fs.readFileSync(
      path.join(__dirname, "..", "..", "..", "..", "crates", "fieldglass-netcdf",
        "tests", "fixtures", "netcdf4_grouped.nc"),
    );
    const handle = native.open(bytes);
    const variables = listVariables(native, handle);
    const qa = variables.find((v) => v.name === "PRODUCT/qa_value");
    assert.ok(qa, "qa_value is renderable");
    assert.strictEqual(qa.detectedYDim, null);
    assert.strictEqual(qa.detectedXDim, null);

    const spec = defaultSliceSpec(qa);
    assert.deepStrictEqual(
      { yDim: spec.yDim, xDim: spec.xDim, sliceIndices: spec.sliceIndices },
      { yDim: 1, xDim: 2, sliceIndices: [0, 0, 0] },
      "the panel opens on scanline × ground_pixel",
    );
    const rendered = handle.renderGrid(
      sliceOf({ variableIndex: qa.index, yDim: spec.yDim, xDim: spec.xDim, sliceIndices: spec.sliceIndices }, handle.variables()),
      { projection: "source", resampling: "nearest", orientation: "north_up" },
    );
    assert.ok(rendered.width > 0 && rendered.height > 0, "the default plane draws");

    // The webview's variable switch reads the same two fields. Pin the field
    // names it reads, in the script the page loads (#1809).
    const html = withPageScript(renderImagePanelHtml(
      fakeWebview(),
      fakeNetcdfMeta(),
      "summary",
      registry(),
      combineOps(),
      { variables, initial: spec },
    ));
    assert.ok(html.includes("yDim: v.defaultYDim,"), "a switch takes the variable's default Y");
    assert.ok(html.includes("xDim: v.defaultXDim,"), "a switch takes the variable's default X");
    assert.ok(!/detectedYDim : 0/.test(html), "no first-two fallback is left");
  });

  // A NetCDF slice carries its units to the panel, typeset (#453, ADR-0007).
  //
  // The render panel builds what it reads of a NetCDF slice itself, and that
  // builder once hard-coded the units to `""` — so the panel title and the probe
  // readout showed no units at all for a NetCDF file, where a GRIB message
  // shows them. Normalizing the string on the Rust side alone would have been
  // correct and completely invisible, which is what makes this the seam worth
  // testing rather than the normalizer.
  // The slice panel reads the slice's own answers (#574, #776).
  //
  // It used to build its meta from a stub that said `latlon`, `placed` and
  // reprojectable for every slice, so a slice with no coordinates was offered
  // every map target and each one then failed in `renderGrid`. The answers now
  // come from `sliceGrid`, which asks the placement the handle renders from.
  test("a netcdf slice panel offers the map targets exactly where the slice is placed", () => {
    const native = loadNative();
    assert.ok(native, "native binding required");
    const handle = native.open(fs.readFileSync(fixturePath("netcdf4_dimscale.nc")));
    const variables = handle.variables();
    const picker = (name: string) => {
      const v = variables.find((x) => x.name === name);
      assert.ok(v, `the fixture has ${name}`);
      const rank = v.dims.length;
      const grid = handle.sliceGrid(
        { variable: v.index, yDim: v.detectedYDim ?? rank - 2, xDim: v.detectedXDim ?? rank - 1 },
      );
      const html = renderImagePanelHtml(
        fakeWebview(),
        sliceField(v, grid),
        sliceCaption("NetCDF", grid),
        registry(),
        combineOps(),
      );
      const select = /<select id="picker-projection">([\s\S]*?)<\/select>/.exec(html);
      assert.ok(select, "the projection picker is in the panel");
      const offered = [...select[1].matchAll(/<option value="([^"]+)"/g)].map((m) => m[1]);
      return { grid, html, offered };
    };

    // A 1-D lat/lon coordinate pair places the slice.
    const placed = picker("temperature");
    assert.deepStrictEqual(placed.grid, {
      label: "latlon",
      placement: "placed",
      reprojectable: true,
      supports: { contours: true, vectors: true, longCsv: true, zonalMean: true, bilinear: true, sourceView: true },
    });
    assert.ok(placed.offered.includes("equirectangular"), `got ${placed.offered.join(", ")}`);
    assert.ok(placed.html.includes("NetCDF slice — lat/lon"), "the caption names the slice's family, in display words (#1057)");

    // `lat_bnds` has no coordinate arrays: it draws in grid coordinates only.
    const unplaced = picker("lat_bnds");
    assert.deepStrictEqual(unplaced.grid, {
      label: "source",
      placement: "unplaceable",
      reprojectable: false,
      supports: { contours: false, vectors: false, longCsv: false, zonalMean: false, bilinear: false, sourceView: true },
    });
    assert.deepStrictEqual(unplaced.offered, ["source"], `got ${unplaced.offered.join(", ")}`);
    assert.match(unplaced.html, /<summary>Not available for this grid: Projection\b/, "the picker is hidden (#1036)");
    assert.ok(unplaced.html.includes(UNPLACED_REASON), "and the reason says the slice is not placed (#960)");
    assert.ok(unplaced.html.includes("NetCDF slice — unplaced"), "the caption says so too");
  });

  test("a netcdf slice carries typeset units into the render panel", () => {
    const native = loadNative();
    assert.ok(native, "native binding required");
    const bytes = fs.readFileSync(fixturePath("ersst_v5_187001_cdf1.nc"));
    const variables = native.open(bytes).variables();
    const sst = variables.find((v) => v.name === "sst");
    assert.ok(sst, "the fixture has an sst variable");

    // A name, not a notation: `degree_C` is the author's word and stays.
    assert.strictEqual(sst.units, "degree_C");
    const meta = sliceField(sst, null);
    assert.strictEqual(
      meta.units,
      "degree_C",
      "the panel meta must carry the units, not an empty string",
    );

    const html = renderImagePanelHtml(
      fakeWebview(),
      meta,
      "summary",
      registry(),
      combineOps(),
    );
    assert.ok(
      html.includes("(degree_C)"),
      "the panel title must show the units",
    );
    assert.ok(
      // gridReady can re-point them at the variable actually drawn. What
      // matters is that the units reach the webview script, in the page's
      // data (#1809).
      pageData(html).units === "degree_C",
      "the probe readout must be given the units too",
    );
  });

  // Switching variables must re-label the panel (S1).
  //
  // A NetCDF panel keeps one webview and changes the variable inside it, so
  // the heading and probe units baked into the initial HTML describe only the
  // variable it opened on. `gridReady` therefore carries the label for the
  // field actually drawn. Without this the panel reported the opening
  // variable's units against another variable's numbers — in `oisst.nc`,
  // `Celsius` beside `ice`, which is a percentage.
  test("gridReady carries the label of the variable actually drawn", () => {
    const native = loadNative();
    assert.ok(native, "native binding required");
    const bytes = fs.readFileSync(fixturePath("ersst_v5_187001_cdf1.nc"));
    const variables = native.open(bytes).variables();
    const sst = variables.find((v) => v.name === "sst");
    assert.ok(sst, "the fixture has an sst variable");

    const rgba = Buffer.from([1, 2, 3, 4]);
    const message = buildGridReadyMessage(
      {
        rgba,
        width: 1,
        height: 1,
        usedMin: 0,
        usedMax: 1,
        maskedPixels: 0,
        nonPositivePixels: 0,
        range: { usedMin: 0, usedMax: 1, rangeSource: "auto", center: null, outOfRange: "clamp", below: 0, above: 0, present: 1, total: 1 },
        usedLatMin: null,
        usedLatMax: null,
        usedLonMin: null,
        usedLonMax: null,
        projectionSummary: "",
        truncation: null,
        summary: null,
      },
      sliceField(sst, null),
      defaultRenderOptions(),
      { kind: "variable", name: "ersst_v5_187001_cdf1.nc" },
    );

    assert.strictEqual(
      message.parameterUnits,
      "degree_C",
      "the probe readout is re-pointed from this field",
    );
    assert.ok(
      message.titleLine.includes("sst") && message.titleLine.includes("(degree_C)"),
      `the heading must name the drawn variable and its units, got ${message.titleLine}`,
    );
    // Same composer as the initial HTML, so the live update cannot drift from
    // the heading the panel was built with.
    assert.strictEqual(message.titleLine, composeTitleLine(sliceField(sst, null), "variable"));
  });

  // Every table scrolls inside itself rather than widening the page (#452).
  //
  // The cells are no-wrap, so a table is as wide as its widest row wants to be.
  // Thirteen columns for a GRIB message, four of them free text, and a center
  // name carrying WMO's own wording at up to 82 characters — that row used to
  // push the whole document sideways, taking the heading and the render panel
  // with it. #448 capped the center column alone; this is the general form.
  //
  // A CSS regression a render test cannot see, which is why it is asserted on
  // the markup: the container has to exist, wrap every table, and the
  // superseded per-column workaround has to be gone rather than kept beside it.
  test("every table is wrapped in a horizontal scroll container", () => {
    const native = loadNative();
    assert.ok(native, "native binding required");
    const bytes = fs.readFileSync(fixturePath("cmc_wind_300_2010052400_p012.grib"));
    const messages = listMessages(native.open(bytes));
    const html = renderHtml(
      fakeWebview(),
      "grib1",
      "/tmp/example.grib1",
      messages,
      undefined,
      undefined,
      false,
      undefined,
    );

    assert.ok(
      /\.table-scroll\s*\{[^}]*overflow-x:\s*auto/.test(html),
      "the scroll container rule must exist",
    );
    // Every <table> opens inside one. Counting is what catches a table added
    // later without a wrapper, which is the way this regresses.
    const tables = (html.match(/<table>/g) ?? []).length;
    const wrapped = (html.match(/<div class="table-scroll">\s*<table>/g) ?? []).length;
    assert.ok(tables > 0, "the message table must be present");
    assert.strictEqual(wrapped, tables, `${tables - wrapped} table(s) are not wrapped`);

    // The per-column workaround #448 added is superseded, not doubled up: a
    // single wrapping column in an otherwise single-line table gave that row a
    // height unlike every other, which is what makes a dense table hard to scan.
    assert.ok(
      !/center-cell/.test(html),
      "the superseded per-column cap must be gone, not kept alongside the container",
    );
  });

  // The NetCDF tables get the same container. #452 asked for that to be
  // confirmed rather than assumed, so it was measured on this fixture: its
  // longest global-attribute cell is 204 characters and its longest
  // variable attribute-preview 112, both no-wrap, on a file of four dimensions
  // and six variables. The preview joins up to three attributes each capped at
  // 120, so the ceiling is higher still.
  test("the netcdf metadata tables scroll too", () => {
    const native = loadNative();
    assert.ok(native, "native binding required");
    const bytes = fs.readFileSync(fixturePath("ersst_v5_187001_cdf1.nc"));
    const handle = native.open(bytes);
    const html = renderHtml(
      fakeWebview(),
      "netcdf",
      "/tmp/example.nc",
      undefined,
      handle.metadata(),
      undefined,
      false,
      undefined,
    );
    const tables = (html.match(/<table>/g) ?? []).length;
    const wrapped = (html.match(/<div class="table-scroll">\s*<table>/g) ?? []).length;
    assert.ok(tables >= 3, `expected the dimensions, attributes and variables tables, got ${tables}`);
    assert.strictEqual(wrapped, tables, `${tables - wrapped} netcdf table(s) are not wrapped`);
  });

  // Units belong in the variables table, not only in the render panel (S2).
  //
  // The attribute column previews three attributes and hides the rest behind
  // "+N more". `units` is regularly past that cut — fifth on every OISST
  // field — so the metadata view could show a variable with no units anywhere
  // on screen, and the only way to read them was to render it. The column is
  // fed by the native side so it prints the same string the render panel does.
  test("the netcdf variables table has a units column", () => {
    const native = loadNative();
    assert.ok(native, "native binding required");
    const bytes = fs.readFileSync(fixturePath("ersst_v5_187001_cdf1.nc"));
    const meta = native.open(bytes).metadata();

    const sst = meta.variables.find((v) => v.name === "sst");
    assert.ok(sst, "the fixture has an sst variable");
    assert.strictEqual(sst.units, "degree_C", "dataset metadata must carry units");
    assert.ok(
      meta.variables.some((v) => v.attributes.findIndex((a) => a.name === "units") >= 3),
      "fixture must have a variable whose units the 3-attribute preview would hide",
    );

    const html = renderHtml(
      fakeWebview(),
      "netcdf",
      "/tmp/example.nc",
      undefined,
      meta,
      undefined,
      false,
      undefined,
    );
    assert.ok(
      /<th>Name<\/th><th>Type<\/th><th>Units<\/th>/.test(html),
      "the variables table must declare a Units column",
    );
    assert.ok(html.includes("<td>degree_C</td>"), "sst's units must be in a cell of their own");
  });

  // A NetCDF-4 file that carries one variable in an HDF5 datatype Fieldglass
  // does not decode — a compound or variable-length type, as a station-record
  // file or a TROPOMI granule does — used to resolve to nothing at all: the
  // resolver failed on that dataset, the view came back empty, and the editor
  // showed the superblock line instead of the file (#550).
  //
  // Asserted through the real native binding and the real markup, because the
  // failure was invisible to the Rust gates: the metadata resolved to an error,
  // napi turned that into the empty fallback, and only the rendered page showed
  // that the tables had gone.
  // A variable stored through a filter Fieldglass does not decode (HDF5's
  // scale-offset) was offered with a Render button whose every render failed
  // (#1855). The file's description lists it with the other variables, marked
  // with why a read fails, as the handle does (#2057), and no Render is offered.
  test("a variable under a filter Fieldglass does not decode gets no Render", () => {
    const native = loadNative();
    assert.ok(native, "native binding required");
    const bytes = fs.readFileSync(fixturePath("hdf5_scale_offset_listing.h5"));
    const handle = native.open(bytes);
    const meta = handle.metadata();
    // Both scale-offset variables a read refuses are listed, in their place,
    // marked; neither is under Not drawn, which is for a datatype
    // the reader does not describe.
    assert.deepStrictEqual(meta.unsupportedVariables, [], "none is left out of the variables");
    const marked = meta.variables.filter((v) => v.unreadable !== null);
    assert.deepStrictEqual(marked.map((v) => v.name), ["packed", "x"], "both are marked");
    for (const v of marked) {
      assert.deepStrictEqual(v.unreadable?.cause, { code: "unsupported_codec", codec: "scaleoffset" });
      assert.match(v.unreadable?.reason ?? "", /HDF5 filter id 6/, "with the read's refusal");
    }
    const html = renderHtml(
      fakeWebview(),
      "netcdf",
      "/tmp/example.h5",
      undefined,
      meta,
      undefined,
      false,
    );
    // The file page (all a file that has nothing readable shows) gives each
    // the mark the editor's list gives, and the refusal in full as text, not
    // a tooltip.
    for (const name of ["packed", "x"]) {
      const head = `<td>${name}<div class="render-legend unreadable-mark">`
        + `<span class="not-drawn" role="note" aria-label="Not drawn">Not drawn</span> `
        + `<span class="reason-text">Stored with the &quot;scaleoffset&quot; filter, which Fieldglass doesn&#39;t read.</span></div>`
        + `<div class="render-legend unreadable-reason">`;
      const at = html.indexOf(head);
      assert.ok(at >= 0, `${name} is marked on the file page`);
      const full = html.slice(at + head.length, html.indexOf("</div></td>", at));
      assert.ok(full.includes("HDF5 filter id 6") && !full.includes("<"), `with the refusal in full as text: ${full}`);
    }
    assert.ok(!html.includes("<h2>Not drawn</h2>"), "and nothing is under Not drawn");

    // The handle names the same two. The render panel's picker lists packed,
    // marked with the filter by name, so it can show it grayed out with why
    // rather than hide it (#1136), and no render starts on it.
    assert.deepStrictEqual(handle.undecodable().map((u) => u.name), ["packed", "x"]);
    const listed = listVariables(native, handle);
    const packed = listed.find((v) => v.name === "packed");
    assert.ok(packed, "the picker lists packed");
    assert.deepStrictEqual(packed.unreadable?.cause, { code: "unsupported_codec", codec: "scaleoffset" });
    assert.match(packed.unreadable?.reason ?? "", /HDF5 filter id 6/, "with the read's refusal");
    assert.ok(!readable(packed), "and no render starts on it");
    assert.ok(listed.filter((v) => v.name !== "packed").every(readable), "the others are readable");
    assert.deepStrictEqual(
      meta.variables.find((v) => v.name === "packed")?.unreadable,
      packed.unreadable,
      "the file page's mark is the list's",
    );

    // `field` lies on `x`, which cannot be decoded: it renders source-only,
    // where every render of it failed with the filter's refusal, and says why.
    const field = listed.find((v) => v.name === "field");
    assert.ok(field, "field is offered");
    const slice = { variable: field.index, yDim: field.defaultYDim, xDim: field.defaultXDim };
    assert.strictEqual(handle.sliceGrid(slice).label, "source", "field renders source-only");
    const drawn = handle.decodeSlice({ ...slice, selection: {} });
    assert.deepStrictEqual([drawn.ni, drawn.nj], [6, 4], "and decodes");
    assert.match(field.notPlaced ?? "", /"x" cannot be decoded/, "and says why it is not placed");

    // The editor's list beside the map shows packed, but its row has no Draw
    // button: a click would start a render that fails. It says which filter,
    // once, and the read's refusal is in its Details (#1136, #2057).
    const inventory = sliceInventory(handle, listed, meta, "file");
    const rows = inventory.sections.flatMap((s) => s.rows);
    const row = rows.find((r) => r.name === "packed");
    assert.ok(row, "the list has packed");
    assert.strictEqual(row.target, null, "packed has no target");
    assert.strictEqual(row.reason, SCALEOFFSET);
    assert.match(row.fullReason ?? "", /HDF5 filter id 6/);
    assert.strictEqual(reasonLine(row), SCALEOFFSET, "said once, with no prefix (#2389)");
    assert.ok(rows.find((r) => r.name === "field")?.target, "field still draws");
    // Read off the handle alone, as a Zarr store's list is: the same.
    const bare = sliceInventory(handle, listed, undefined, "store").sections.flatMap((s) => s.rows);
    const bareRow = bare.find((r) => r.name === "packed");
    assert.ok(bareRow, "the bare list has packed");
    assert.strictEqual(bareRow.target, null, "with no target there either");
    assert.strictEqual(bareRow.reason, SCALEOFFSET);
    assert.match(bareRow.fullReason ?? "", /HDF5 filter id 6/);
    const listHtml = inventoryHtml(inventory, null);
    assert.ok(
      !new RegExp(`class="inv-draw" data-variable-index="${packed.index}"`).test(listHtml),
      "no button.inv-draw for packed",
    );
    assert.match(listHtml, new RegExp(`class="inv-draw" data-variable-index="${field.index}"`), "field has one");
    assert.ok(
      listHtml.includes(
        '<div class="inv-reason"><span class="not-drawn" role="note" aria-label="Not drawn">Not drawn</span> '
          + '<span class="reason-text">Stored with the &quot;scaleoffset&quot; filter, which Fieldglass doesn&#39;t read.</span></div>',
      ),
      "marked, then the reason, once",
    );
    assert.ok(!listHtml.includes("Can&#39;t be"), "no old prefix");
    assert.ok(!/<div class="inv-reason" title=/.test(listHtml), "and no tooltip-only reason");
    assert.match(
      listHtml,
      /aria-label="Details of packed">Details<\/summary><dl><dt>Reason<\/dt><dd>[^<]*HDF5 filter id 6[^<]*<\/dd>/,
      "the refusal is in packed's Details",
    );
    // The fixture's packed carries no attribute the Details show, so give
    // the real row two and check the order: the refusal comes before them,
    // where a keyboard user opening the Details meets it first.
    const withAttrs = {
      ...inventory,
      sections: inventory.sections.map((s) => ({
        ...s,
        rows: s.rows.map((r) => (r.name === "packed"
          ? { ...r, details: [["Units", "K"], ["long_name", "packed field"]] as const }
          : r)),
      })),
    };
    // packed's Details only: `x` is unreadable too and listed first.
    const all = inventoryHtml(withAttrs, null);
    const from = all.indexOf('aria-label="Details of packed"');
    assert.ok(from >= 0, "packed has Details");
    const ordered = all.slice(from, all.indexOf("</details>", from));
    const terms = [...ordered.matchAll(/<dt>([^<]*)<\/dt>/g)].map((m) => m[1]);
    assert.deepStrictEqual(terms, ["Reason", "Units", "long_name"], "the refusal comes before the units and attributes");
    handle.close();
  });

  // An unreadable coordinate is a coordinate on a NetCDF-4 file and in a Zarr
  // store alike (#2057). The NetCDF host used to take it out of the file's
  // variables and list it under Not read, where a store's sat under
  // Coordinates; each now says the same mark there.
  test("NetCDF and Zarr place an unreadable coordinate the same way", () => {
    const native = loadNative();
    assert.ok(native, "native binding required");
    const where = (inv: ReturnType<typeof sliceInventory>, name: string) => {
      const section = inv.sections.find((s) => s.rows.some((r) => r.name === name));
      const row = section?.rows.find((r) => r.name === name);
      return { section: section?.id, target: row?.target ?? null, line: row ? reasonLine(row) : null, full: row?.fullReason ?? null };
    };

    const nc = native.open(fs.readFileSync(fixturePath("hdf5_scale_offset_listing.h5")));
    const fromFile = where(sliceInventory(nc, listVariables(native, nc), nc.metadata(), "file"), "x");
    nc.close();

    // A store with a field on (y, x) whose x coordinate is bz2-compressed,
    // which this build does not decode.
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-unreadable-coord-"));
    const write = (key: string, body: string) => {
      fs.mkdirSync(path.dirname(path.join(dir, key)), { recursive: true });
      fs.writeFileSync(path.join(dir, key), body);
    };
    const zarray = (shape: number[], compressor: string) =>
      `{"zarr_format":2,"shape":${JSON.stringify(shape)},"chunks":${JSON.stringify(shape)},"dtype":"<f4",`
      + `"fill_value":0.0,"order":"C","compressor":${compressor},"filters":null}`;
    write(".zgroup", `{"zarr_format":2}`);
    write("field/.zarray", zarray([2, 3], "null"));
    write("field/.zattrs", `{"_ARRAY_DIMENSIONS":["y","x"]}`);
    write("y/.zarray", zarray([2], "null"));
    write("y/.zattrs", `{"_ARRAY_DIMENSIONS":["y"]}`);
    write("x/.zarray", zarray([3], `{"id":"bz2","level":5}`));
    write("x/.zattrs", `{"_ARRAY_DIMENSIONS":["x"]}`);
    try {
      const store = native.openStore(dir);
      const fromStore = where(sliceInventory(store, listVariables(native, store), undefined, "store"), "x");
      store.close();

      assert.strictEqual(fromFile.section, "coordinates", "the NetCDF-4 file's x is a coordinate");
      assert.strictEqual(fromStore.section, "coordinates", "the store's x is a coordinate");
      assert.strictEqual(fromFile.target, null);
      assert.strictEqual(fromStore.target, null);
      assert.strictEqual(fromFile.line, SCALEOFFSET);
      assert.strictEqual(fromStore.line, "Compressed with bz2, which Fieldglass doesn't read.");
      assert.match(fromFile.full ?? "", /HDF5 filter id 6/, "with the read's refusal in full");
      assert.match(fromStore.full ?? "", /bz2/, "with the read's refusal in full");
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a netcdf4 file with an undecodable variable still lists the others", () => {
    const native = loadNative();
    assert.ok(native, "native binding required");
    const bytes = fs.readFileSync(fixturePath("netcdf4_unsupported_type.nc"));
    const meta = native.open(bytes).metadata();

    assert.ok(
      meta.fullyParsed,
      "the tables are populated, so this must stay true or the view hides them",
    );
    assert.deepStrictEqual(
      meta.variables.map((v) => v.name).sort(),
      ["temperature", "time"],
      "the decodable variables must all be listed",
    );
    assert.deepStrictEqual(
      meta.unsupportedVariables.map((v) => v.name).sort(),
      ["station_info", "visits"],
      "and the two undecodable ones reported rather than dropped silently",
    );
    assert.ok(
      meta.unsupportedVariables.every((v) => /class \d+ \(/.test(v.reason)),
      `each reason must name the HDF5 class: ${JSON.stringify(meta.unsupportedVariables)}`,
    );

    const html = renderHtml(
      fakeWebview(),
      "netcdf",
      "/tmp/example.nc",
      undefined,
      meta,
      undefined,
      false,
      undefined,
    );
    assert.ok(/<h2>Variables<\/h2>/.test(html), "the variables table must render");
    assert.ok(html.includes("<td>temperature</td>"), "temperature must be in it");
    assert.ok(
      /<h2>Not drawn<\/h2>/.test(html),
      "and the skipped ones get a section of their own",
    );
    assert.ok(html.includes("<td>station_info</td>"), "naming the compound variable");
    // #1571: a file's global attributes can be left out past the metadata
    // budget with no report (#1556), so the legend must not vouch for the rest.
    const legend = /<div class="render-legend">([\s\S]*?)<\/div>/.exec(
      html.slice(html.indexOf("<h2>Not drawn</h2>")),
    );
    assert.ok(legend, "the section carries a legend");
    assert.ok(
      /could not\s+read these variables/.test(legend[1]),
      `the legend still explains the section: ${legend[1]}`,
    );
    assert.ok(
      !/complete/i.test(legend[1]),
      `the legend must not claim the metadata is complete: ${legend[1]}`,
    );
    // Every table, the new one included, stays inside the scroll container.
    const tables = (html.match(/<table>/g) ?? []).length;
    const wrapped = (html.match(/<div class="table-scroll">\s*<table>/g) ?? []).length;
    assert.strictEqual(wrapped, tables, `${tables - wrapped} table(s) are not wrapped`);
  });

  // raw P1 octet: under a 3-hourly unit the box read 12 for a P1 of 4, so
  // saving it untouched tripled the lead time.
  test("the dormant P1 edit box carries the octet it writes, not normalized hours", () => {
    const native = loadNative();
    assert.ok(native, "native binding required");
    const bytes = fs.readFileSync(fixturePath("cmc_wind_300_2010052400_p012.grib"));
    const messages = listMessages(native.open(bytes));

    // This fixture is time range 10: P1 spans octets 19 and 20 as one 16-bit
    // value, so no single octet can be offered and the cell stays read-only.
    assert.strictEqual(messages[0].forecast, "+12h");
    assert.deepStrictEqual(
      messages[0].identification,
      { edition: "grib1", p1Octet: null },
      "no writable octet for a 16-bit P1",
    );

    const html = renderHtml(
      fakeWebview(),
      "grib1",
      "/tmp/example.grib1",
      messages,
      undefined,
      undefined,
      true, // editable — the dormant path
      undefined,
    );
    assert.ok(!/class="p1-input"/.test(html), "a 16-bit P1 offers no edit box");
    assert.ok(/\+12h/.test(html), "and shows the forecast instead");

    // A one-octet P1 does get a box, carrying the octet itself.
    const patched = messages.map((m) => ({
      ...m,
      identification: { edition: "grib1" as const, p1Octet: 4 },
      forecastHours: 12,
    }));
    const editable = renderHtml(
      fakeWebview(),
      "grib1",
      "/tmp/example.grib1",
      patched,
      undefined,
      undefined,
      true,
      undefined,
    );
    const input = /class="p1-input"[^>]*value="(\d+)"/.exec(editable);
    assert.ok(input, "a one-octet P1 offers an edit box");
    assert.strictEqual(input[1], "4", "the box carries the octet, not the 12 hours it means");

    // And after an edit re-lists the file, the refreshed box carries the octet
    // too. It used to be refilled from `forecastHours`, so under a 3-hourly
    // unit a P1 of 4 came back as 12 and re-saving the untouched box tripled
    // the lead.
    assert.strictEqual(refreshedP1Value(patched[0]), "4", "the refresh writes the octet");
    assert.strictEqual(refreshedP1Value(messages[0]), null, "and leaves a 16-bit P1 alone");
    assert.strictEqual(
      refreshedP1Value({
        identification: { edition: "grib2", discipline: "", productionStatus: "", dataType: "" },
      }),
      null,
      "and GRIB2, which has no P1 octet (#773)",
    );
    assert.ok(
      withPageScript(editable).includes("function refreshedP1Value") && /const p1 = refreshedP1Value\(m\)/.test(withPageScript(editable)),
      "the table's update handler refreshes the box through it",
    );
    assert.ok(!/String\(m\.forecastHours\)/.test(withPageScript(editable)), "never from the normalized hours");
  });

  // A field the message does not state is `null` (#775), and the table writes
  // its own placeholder for it: the same text the library used to send in
  // band, so what a reader sees does not change.
  test("the metadata table writes its own placeholder for a field the message does not state", () => {
    const native = loadNative();
    assert.ok(native, "native binding required");
    const bytes = fs.readFileSync(fixturePath("regular_latlon_surface.grib2"));
    const [message] = listMessages(native.open(bytes));
    const blank: MessageListing = {
      ...message,
      parameter: null,
      abbreviation: null,
      units: null,
      level: null,
      levelType: null,
      // The reader shows a level the message does not state as `null` too.
      displayLevel: null,
      displayLevelType: null,
      forecast: null,
      packing: null,
      sizeLabel: null,
      grid: message.grid ? { ...message.grid, ni: null, nj: null } : null,
    };
    const html = renderHtml(
      fakeWebview(),
      "grib2",
      "/tmp/example.grib2",
      [blank],
      undefined,
      undefined,
      false,
    );
    const row = /<tr class="msg-row"[^>]*>([\s\S]*?)<\/tr>/.exec(html);
    assert.ok(row, "the message has a row");
    const cells = [...row[1].matchAll(/<td>([\s\S]*?)<\/td>/g)].map((m) => m[1].trim());
    // index, parameter, abbreviation, units, level, levelType, reference
    // time, forecast, grid type, size, bounds, packing, center.
    assert.deepStrictEqual(
      [cells[1], cells[2], cells[3], cells[4], cells[5], cells[7], cells[9], cells[11]],
      ["", "", "", "—", "—", "—", "—", "unknown"],
    );
  });

  // The message table's Level and Level type cells show the reader's level,
  // in hPa where GRIB2 states it in Pa (#2328), not the stated value.
  test("the metadata table shows a level stated in pascals in hPa, as the reader shows it", () => {
    const native = loadNative();
    assert.ok(native, "native binding required");
    const gfs = path.join(
      vscode.extensions.getExtension(EXT_ID)!.extensionPath, "..", "crates", "fieldglass", "tests", "fixtures",
      "gfs_1p00_groups.grib2",
    );
    const messages = listMessages(native.open(fs.readFileSync(gfs)));
    const html = renderHtml(fakeWebview(), "grib2", "/tmp/example.grib2", messages, undefined, undefined, false);
    const rows = [...html.matchAll(/<tr class="msg-row"[^>]*>([\s\S]*?)<\/tr>/g)].map((row) =>
      [...row[1].matchAll(/<td>([\s\S]*?)<\/td>/g)].map((m) => m[1].trim()));
    assert.strictEqual(rows.length, messages.length);
    // index, parameter, abbreviation, units, level, levelType: message 0 is
    // stated as 100000 Pa, message 12 as 4 Pa, message 4 at 2 m.
    assert.deepStrictEqual([0, 12, 4].map((i) => [rows[i][4], rows[i][5]]), [
      ["1000", "Isobaric surface (hPa)"],
      ["0.04", "Isobaric surface (hPa)"],
      ["2", "Specified height above ground (m)"],
    ]);
    assert.strictEqual(messages[0].level, "100000", "the message states pascals");
  });

  // A code no table names arrives as its number (#774), and the Center cell
  // shows it rather than dropping it; only the table's own "Missing" is left
  // out of the cell.
  test("the Center cell shows an unnamed status and sub-center by their codes", () => {
    const native = loadNative();
    assert.ok(native, "native binding required");
    const bytes = fs.readFileSync(fixturePath("regular_latlon_surface.grib2"));
    const [message] = listMessages(native.open(bytes));
    assert.strictEqual(message.identification.edition, "grib2");
    const withStatus = (productionStatus: string, subCentre: string | null): MessageListing => ({
      ...message,
      subCentre,
      identification: {
        edition: "grib2",
        discipline: "Meteorological products",
        productionStatus,
        dataType: "Missing",
      },
    });
    const cell = (m: MessageListing): string => {
      const html = renderHtml(
        fakeWebview(),
        "grib2",
        "/tmp/example.grib2",
        [m],
        undefined,
        undefined,
        false,
      );
      return html;
    };
    const center = message.originatingCentre;
    assert.ok(
      cell(withStatus("Production status 99", "Sub-center 105")).includes(
        `${center} (Sub-center 105) · Production status 99`,
      ),
      "an unnamed status and sub-center keep their codes",
    );
    assert.ok(
      !cell(withStatus("Missing", null)).includes("· Missing"),
      "the table's own missing status is left out",
    );
  });

  test("the panel subtitle names the level once when level repeats levelType", () => {
    const native = loadNative();
    assert.ok(native, "native binding required");
    const bytes = fs.readFileSync(fixturePath("spectral_simple_t63.grib2"));
    const meta = native.open(bytes).message(0);
    assert.strictEqual(
      meta.level,
      meta.levelType,
      "fixture precondition: the decoder reports the surface name in both fields",
    );
    const html = renderImagePanelHtml(
      fakeWebview(),
      meta,
      "summary",
      registry(),
      combineOps(),
    );
    const subtitle = /<span class="crumbs" id="crumbs">([^<]*)<\/span>/.exec(html);
    assert.ok(subtitle, "the panel header has a subtitle line");
    assert.ok(meta.levelType, "fixture precondition: the message states a level type");
    const repeats = subtitle[1].split(meta.levelType).length - 1;
    assert.strictEqual(repeats, 1, `the subtitle repeats the level: ${subtitle[1]}`);
  });

  // The webview runs the sizing function itself, not a copy of the rule. If
  // the script ever stops calling it the export silently goes back to sizing
  // on the map block, which is the clipping bug all over again.
  test("the panel script sizes its PNG export with exportCanvasWidth", () => {
    const html = withPageScript(renderImagePanelHtml(
      fakeWebview(),
      fakeNetcdfMeta(),
      "summary",
      registry(),
      combineOps(),
    ));
    assert.ok(/function exportCanvasWidth\s*\(/.test(html), "the helper is injected");
    // Anchor on the assignment, not on a bare call: the bundled function's
    // own parameter list reads `exportCanvasWidth(mapBlockW, headerW, margin)`
    // too, so matching that alone passes even when nothing calls it.
    assert.ok(
      /const outW = Math\.ceil\(exportCanvasWidth\(/.test(html),
      "and the export sizes itself with it",
    );
  });

  test("the panel HTML embeds the slice picker controls when given slice data", () => {
    const handle = netcdfHandle();
    const variables = handle.variables();
    const sst = variables.find((v) => v.name === "sst");
    assert.ok(sst);
    const slice: SlicePanelData = {
      variables,
      initial: {
        variableIndex: sst.index,
        yDim: 2,
        xDim: 3,
        sliceIndices: sst.dims.map(() => 0),
      },
    };
    const html = renderImagePanelHtml(
      fakeWebview(),
      // The panel only reads a handful of header fields; reuse the GRIB fake.
      fakeNetcdfMeta(),
      "summary",
      registry(),
      combineOps(),
      slice,
    );
    for (const id of ["slice-variable", "slice-y", "slice-x", "slice-dims"]) {
      assert.ok(
        new RegExp(`id="${id}"`).test(html),
        `slice control ${id} must be present`,
      );
    }
    assert.ok(pageData(html).slice !== null && typeof pageData(html).slice === "object", "the SLICE payload must be embedded");
    // The NetCDF Compare row (#239) is an operation selector plus a Field B
    // stepper container — no message dropdown (that's the GRIB variant).
    // The contour overlay controls (#238) are present in the panel HTML.
    for (const id of ["overlay-contours", "contour-interval", "contours-only", "color-contours"]) {
      assert.ok(html.includes(`id="${id}"`), `contour control ${id} must be present`);
    }
    // The point-probe readout element (#172) is present.
    assert.ok(html.includes('id="probe"'), "the probe readout element must be present");
    // Contour errors show in their own line, not #status, so they don't
    // clobber the render summary (#338).
    assert.ok(
      html.includes('id="contour-status"'),
      "the contour-status line must be present",
    );
    assert.ok(/id="compare-op"/.test(html), "the compare operation selector must exist");
    assert.ok(/id="compare-dims"/.test(html), "the Field B stepper container must exist");
    assert.ok(!/id="compare-field-b"/.test(html), "NetCDF uses steppers, not a message dropdown");
    for (const { value: op } of combineOps()) {
      assert.ok(
        html.includes(`value="${op}"`),
        `the compare picker must offer the "${op}" operation`,
      );
    }
    // A GRIB panel (no slice data) must not grow the slice row.
    const gribHtml = renderImagePanelHtml(
      fakeWebview(),
      fakeNetcdfMeta(),
      "summary",
      registry(),
      combineOps(),
    );
    assert.strictEqual(pageData(gribHtml).slice, null, "SLICE must be null without slice data");
    assert.ok(!/id="slice-variable"/.test(gribHtml), "no slice row without slice data");
  });

  function fakeNetcdfMeta(): PanelField {
    return {
      index: 0,
      parameter: "sst",
      units: "degree_C",
      level: null,
      levelType: null,
      referenceTime: null,
      forecast: null,
      uvRelativeToGrid: null,
      reprojectable: true,
      placement: "placed",
      supports: { contours: true, vectors: true, longCsv: true, zonalMean: true, bilinear: true },
      truncation: null,
      ensembleMember: null,
      grid: { label: "latlon" },
    };
  }

});
