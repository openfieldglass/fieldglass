// Arrows from any u/v pair over any colored field (#1048).
//
// From the 0.6.0 manual pass (§6): the arrows' u was always the message the
// panel colored, so temperature in color with wind arrows on top could not be
// made. The Vectors row now picks both components, from the file's messages
// or, on a NetCDF or Zarr panel, its variables held at the slice drawn. The
// map stays whatever the panel draws. A pair on another grid than the map's
// is refused in the words a refused u/v pair already used (#793).
//
// Driven through the real panel on committed fixtures. No committed GRIB file
// holds temperature and wind on one grid, so they are the GFS fixture with its
// §4 parameter octets rewritten, as `vector-pairing.test.ts` builds its pairs.
// The temperature's §5 reference value is moved too, so its values are not
// the wind's and arrows drawn from it would not be the pair's.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import type { ViewSpec } from "../../api.generated";
import { loadNative } from "../../native";
import { resolveRerenderOptions } from "../../provider";
import {
  classicNetcdf,
  extensionPath,
  isType,
  type Msg,
  openEditor,
  openReal,
  openStorePanel,
  provider,
  type RealPanel,
  waitUntil,
} from "./real-panel";
import { composeVectorMapNote, composeVectorMismatchNote, composeVectorUnitsNote, GRID_RELATIVE_NOTE, VECTOR_SEARCH_NOTE } from "../../webview/render-panel/shared";

/** What a pair on another grid than the map's is refused with: the words a
 *  u and a v on two grids were already refused in (#793). */
const OTHER_GRID = /^the two fields are on different grids and cannot be combined: their raster shape differs \(A: \d+x\d+, B: \d+x\d+\)$/;

function fixture(crate: string, name: string): Buffer {
  const p = path.join(extensionPath(), "..", "crates", crate, "tests", "fixtures", name);
  assert.ok(fs.existsSync(p), `fixture missing: ${p}`);
  return fs.readFileSync(p);
}

/** The offset of a GRIB2 message's section `number`. */
function section(msg: Buffer, number: number): number {
  let at = 16;
  while (msg.toString("ascii", at, at + 4) !== "7777") {
    if (msg[at + 4] === number) return at;
    at += msg.readUInt32BE(at);
  }
  throw new Error(`no section ${number}`);
}

/** A GRIB2 message as discipline-0 parameter `category`-`number`, its values
 *  moved by `shift` (the §5 reference value, octets 12-15). */
function as(msg: Buffer, category: number, number: number, shift = 0): Buffer {
  const out = Buffer.from(msg);
  const s4 = section(out, 4);
  out[s4 + 9] = category;
  out[s4 + 10] = number;
  const s5 = section(out, 5);
  out.writeFloatBE(out.readFloatBE(s5 + 11) + shift, s5 + 11);
  return out;
}

const GFS = () => fixture("fieldglass-grib2", "gfs_c255_latlon.grib2");
/** A grid of its own: 0.5 degree surface fields over a window. */
const OTHER = () => fixture("fieldglass-grib2", "regular_latlon_surface.grib2");

function file(name: string, contents: Buffer): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1048-"));
  const out = path.join(dir, name);
  fs.writeFileSync(out, contents);
  return out;
}

/** The answer to the page's latest `vectorRequest`, once it has landed, with
 *  the request and the page as it then reads. */
async function latestArrows(panel: RealPanel, from: number, what: string): Promise<{ request: Msg; result: Msg }> {
  for (;;) {
    await panel.drive([]);
    const request = panel.received.filter(isType("vectorRequest")).pop();
    assert.ok(request, `${what}: arrows were asked for`);
    const result = panel.sent.find((m: Msg) => isType("vectorResult")(m) && m.seq === request.seq);
    if (result) return { request, result };
    await panel.waitSent((m: Msg) => isType("vectorResult")(m) && m.seq === request.seq, from, what);
  }
}

/** Drive the page, then wait for the arrows it asks for. */
async function driveArrows(panel: RealPanel, actions: Parameters<RealPanel["drive"]>[0], what: string) {
  const from = panel.sent.length;
  const asked = panel.received.filter(isType("vectorRequest")).length;
  await panel.drive(actions);
  await panel.waitSent(isType("vectorResult"), from, what);
  // The answer to a request made after these actions, not one before them.
  for (;;) {
    const got = await latestArrows(panel, from, what);
    if (panel.received.filter(isType("vectorRequest")).length > asked) return got;
  }
}

/** The arrows Rust projects for `pair` under the options the panel asked
 *  with: what the panel's arrows must be when they are that pair's. */
function projected(bytes: Buffer | null, store: string | null, pair: object, request: Msg) {
  const native = loadNative();
  assert.ok(native, "native module must load");
  const handle = bytes ? native.open(bytes) : native.openStore(store!);
  try {
    return handle.projectVectors({ ...pair, spacing: request.spacing } as never, resolveRerenderOptions(request.options ?? {}));
  } finally {
    handle.close();
  }
}

/** Where the renders an owner judges go, when asked for. */
function dumpPng(panel: RealPanel, tag: string): Promise<void> {
  const dump = process.env.FIELDGLASS_1048_DUMP;
  if (!dump) return Promise.resolve();
  return (async () => {
    const saved = vscode.window.showSaveDialog;
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (vscode.window as any).showSaveDialog = () => Promise.resolve(undefined);
    try {
      const from = panel.received.length;
      await panel.drive([{ id: "export-png", click: true }]);
      let msg: Msg;
      for (let i = 0; i < 100 && !msg; i++) {
        msg = panel.received.slice(from).find(isType("exportPng"));
        if (!msg) await new Promise((r) => setTimeout(r, 100));
      }
      assert.ok(msg, "the exported PNG");
      fs.mkdirSync(dump, { recursive: true });
      fs.writeFileSync(path.join(dump, `${tag}.png`), Buffer.from(String(msg.dataUrl).replace(/^data:image\/png;base64,/, ""), "base64"));
    } finally {
      vscode.window.showSaveDialog = saved;
    }
  })();
}

suite("Arrows from any u/v pair over any colored field (#1048)", function () {
  this.timeout(180_000);

  test("temperature colors with the u/v pair's arrows, not arrows of the temperature", async () => {
    // #0 TMP, its values 40 above the wind's; #1 UGRD; #2 VGRD; one grid.
    const bytes = Buffer.concat([as(GFS(), 0, 0, 40), as(GFS(), 2, 2), as(GFS(), 2, 3)]);
    const tuv = file("t_uv.grib2", bytes);
    const p = await provider();
    const editor = await openEditor(p, tuv);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
    try {
      const drawn = await panel.waitSent(isType("gridReady"), 0, "the temperature");
      assert.strictEqual(drawn.messageIndex, 0);
      // The row starts on the file's u/v pair, not on the temperature.
      const controls = await panel.controls();
      assert.strictEqual(controls["vector-field-u"], "1", "U starts on UGRD");
      assert.strictEqual(controls["vector-field-v"], "2", "V starts on VGRD");

      const { request, result } = await driveArrows(panel, [{ id: "overlay-vectors", checked: true }], "the wind's arrows");
      assert.ok(!result.error, result.error);
      assert.strictEqual(request.messageIndexU, 1);
      assert.strictEqual(request.messageIndexV, 2);
      // Drawn over the temperature, and the wind's own.
      assert.strictEqual(result.messageIndex, 0, "over the map of the temperature");
      assert.deepStrictEqual(result.pair, [1, 2]);
      assert.deepStrictEqual(result.pairNames, ["UGRD", "VGRD"]);
      assert.strictEqual(result.pairing, "recognized");
      assert.ok(result.segLengths.length > 0, "arrows are drawn");
      const wind = projected(bytes, null, { u: 1, v: 2 }, request);
      const ofTemperature = projected(bytes, null, { u: 0, v: 2 }, request);
      assert.deepStrictEqual(Array.from(result.xy), Array.from(wind.xy), "the arrows are UGRD's and VGRD's");
      assert.strictEqual(result.segLengths.length, wind.segLengths.length, "arrow for arrow");
      assert.notDeepStrictEqual(Array.from(ofTemperature.xy), Array.from(wind.xy), "the temperature's would be others");
      // The key's speed is in the wind's units, not the map's kelvin.
      const native = loadNative()!;
      const listed = native.open(bytes);
      const windUnits = listed.messageListing(1).units;
      const mapUnits = listed.messageListing(0).units;
      listed.close();
      assert.ok(windUnits && windUnits !== mapUnits, `${windUnits} against ${mapUnits}`);
      assert.strictEqual(result.units, windUnits);
      const state = await panel.drive([]);
      assert.ok(state.vectorScale?.includes(windUnits), `the key in ${windUnits}: ${state.vectorScale}`);
      assert.strictEqual(state.vectorPairNote, "", "a u/v pair gets no note");
      assert.strictEqual(state.vectorStatus, "", "and no refusal");
      await dumpPng(panel, "temperature_with_wind_arrows");

      // The temperature picked as U is drawn as asked, and is not the wind.
      const t = await driveArrows(panel, [{ id: "vector-field-u", value: 0 }], "the temperature as u");
      assert.deepStrictEqual(t.result.pair, [0, 2]);
      assert.deepStrictEqual(Array.from(t.result.xy), Array.from(ofTemperature.xy));
      assert.strictEqual(t.result.pairing, "not_a_pair");
    } finally {
      panel.dispose();
      editor.close();
      fs.rmSync(path.dirname(tuv), { recursive: true, force: true });
    }
  });

  test("a pair on another grid than the map's is refused in the u/v alignment's words", async () => {
    // #0 TMP and #1 RH on the GFS grid; #2 UGRD and #3 VGRD on another.
    const bytes = Buffer.concat([as(GFS(), 0, 0, 40), as(GFS(), 1, 1), as(OTHER(), 2, 2), as(OTHER(), 2, 3)]);
    const mixed = file("two_grids.grib2", bytes);
    const p = await provider();
    const editor = await openEditor(p, mixed);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
    try {
      await panel.waitSent(isType("gridReady"), 0, "the temperature");
      const off = await driveArrows(
        panel,
        [{ id: "vector-field-u", value: 2 }, { id: "vector-field-v", value: 3 }, { id: "overlay-vectors", checked: true }],
        "a pair on another grid",
      );
      assert.deepStrictEqual([off.request.messageIndexU, off.request.messageIndexV], [2, 3]);
      assert.match(off.result.error ?? "", OTHER_GRID, "refused over the temperature's grid");
      const state = await panel.drive([]);
      assert.strictEqual(state.vectorStatus, `Vectors: ${off.result.error}`, "and the page says so");

      // The same words a u and a v on two grids are refused in.
      const split = await driveArrows(panel, [{ id: "vector-field-u", value: 1 }], "a u and a v on two grids");
      assert.match(split.result.error ?? "", OTHER_GRID);

      // A pair on the map's grid draws again, and the refusal goes.
      const back = await driveArrows(panel, [{ id: "vector-field-v", value: 0 }], "a pair on the map's grid");
      assert.ok(!back.result.error, back.result.error);
      assert.strictEqual((await panel.drive([])).vectorStatus, "");
    } finally {
      panel.dispose();
      editor.close();
      fs.rmSync(path.dirname(mixed), { recursive: true, force: true });
    }
  });

  test("the pair picked survives the panel being written again", async () => {
    const bytes = Buffer.concat([as(GFS(), 0, 0, 40), as(GFS(), 2, 2), as(GFS(), 2, 3), as(GFS(), 1, 1, 10)]);
    const four = file("t_uv_rh.grib2", bytes);
    const p = await provider();
    const editor = await openEditor(p, four);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
    try {
      await panel.waitSent(isType("gridReady"), 0, "the temperature");
      // Not the pair the row starts on: VGRD as u and RH as v.
      const before = await driveArrows(
        panel,
        [{ id: "vector-field-u", value: 2 }, { id: "vector-field-v", value: 3 }, { id: "overlay-vectors", checked: true }],
        "the pair picked",
      );
      assert.deepStrictEqual(before.result.pair, [2, 3]);
      const saved = (await panel.saved()) as { overlays?: { vectors?: { u?: string; v?: string } } };
      assert.strictEqual(saved.overlays?.vectors?.u, "2", "the page saves its U");
      assert.strictEqual(saved.overlays?.vectors?.v, "3");

      const from = panel.sent.length;
      const asked = panel.received.length;
      panel.rebuild();
      await panel.waitSent(isType("vectorResult"), from, "the arrows after the rebuild");
      assert.ok(panel.received.slice(asked).some(isType("ready")), "the page was written again");
      const controls = await panel.controls();
      assert.strictEqual(controls["vector-field-u"], "2", "U is kept");
      assert.strictEqual(controls["vector-field-v"], "3", "V is kept");
      assert.strictEqual(controls["overlay-vectors"], true, "and Arrows");
      const after = await latestArrows(panel, from, "the arrows after the rebuild");
      assert.deepStrictEqual(after.result.pair, [2, 3], "the rebuilt page asks for the same pair");
      assert.deepStrictEqual(Array.from(after.result.xy), Array.from(before.result.xy));
    } finally {
      panel.dispose();
      editor.close();
      fs.rmSync(path.dirname(four), { recursive: true, force: true });
    }
  });

  /** A time × lat × lon file of `u10`, `v10` and `t2m`, the wind turning
   *  round between the two steps, and `w` on a level axis `t2m` has not. */
  function windVariables() {
    const cells = 3 * 4;
    const at = (t: number, f: (i: number) => number) => Array.from({ length: cells }, (_, i) => f(i + t * cells));
    const both = (f: (i: number) => number) => [...at(0, f), ...at(1, f)];
    return {
      dims: [["time", 2], ["level", 2], ["lat", 3], ["lon", 4]] as Array<[string, number]>,
      lat: [-10, 0, 10],
      lon: [0, 90, 180, 270],
      // East at step 0, west at step 1; a little north at both.
      u10: both((i) => (i < cells ? 5 + (i % 3) : -5 - (i % 3))),
      v10: both((i) => 1 + (i % 4)),
      t2m: both((i) => 270 + i),
      w: both((i) => i),
    };
  }

  /** Check a slice panel's arrows over `t2m`: the pair it starts on, the
   *  arrows Rust projects for that pair at each step, and a variable that
   *  cannot be held on the map's slice refused, saying why. */
  async function slicePanel(panel: RealPanel, project: (pair: object, request: Msg) => { xy: Float64Array }, names: Map<string, number>) {
    await panel.waitSent(isType("gridReady"), 0, "t2m");
    const controls = await panel.controls();
    assert.strictEqual(controls["vector-field-u"], String(names.get("u10")), "U starts on u10");
    assert.strictEqual(controls["vector-field-v"], String(names.get("v10")), "V starts on v10");
    const first = await driveArrows(panel, [{ id: "overlay-vectors", checked: true }], "the arrows at step 0");
    assert.ok(!first.result.error, first.result.error);
    assert.strictEqual(first.result.messageIndex, names.get("t2m"), "over the map of t2m");
    assert.deepStrictEqual(first.result.pairNames, ["u10", "v10"]);
    assert.strictEqual(first.result.pairing, "recognized");
    // u10's units, as the panel writes a variable's (`m s-1` in the file).
    assert.strictEqual(first.result.units, "m s⁻¹");
    assert.ok((await panel.drive([])).vectorScale?.includes("m s⁻¹"), "the key in u10's units, not t2m's K");
    assert.deepStrictEqual(first.request.slice?.sliceIndices?.[0], 0);
    const slice = (name: string, time: number) => ({ variable: names.get(name), yDim: 1, xDim: 2, selection: { time: { index: time } } });
    const at0 = project({ u: slice("u10", 0), v: slice("v10", 0) }, first.request);
    assert.ok(at0.xy.length > 0, "arrows at step 0");
    assert.deepStrictEqual(Array.from(first.result.xy), Array.from(at0.xy), "u10's and v10's at step 0");

    // Another step is other arrows: the wind turned round.
    const second = await driveArrows(
      panel,
      [{ selector: '#slice-dims .slice-slider[data-dim="0"]', value: 1 }],
      "the arrows at step 1",
    );
    assert.strictEqual(second.request.slice?.sliceIndices?.[0], 1);
    const at1 = project({ u: slice("u10", 1), v: slice("v10", 1) }, second.request);
    assert.deepStrictEqual(Array.from(second.result.xy), Array.from(at1.xy), "u10's and v10's at step 1");
    assert.notDeepStrictEqual(Array.from(at1.xy), Array.from(at0.xy), "the two steps' arrows differ");

    const w = await driveArrows(panel, [{ id: "vector-field-u", value: String(names.get("w")) }], "w as u");
    assert.strictEqual(w.result.error, "w is not held on the map's slice: it has the axis level, which t2m has not");
  }

  test("a NetCDF panel draws arrows from two variables on the slice it draws", async () => {
    const d = windVariables();
    const lat = { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: d.lat };
    const lon = { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: d.lon };
    const v3 = (name: string, standard: string, units: string, values: number[]) =>
      ({ name, dims: ["time", "lat", "lon"], attrs: { standard_name: standard, units }, values });
    const bytes = classicNetcdf(d.dims, [
      lat,
      lon,
      v3("t2m", "air_temperature", "K", d.t2m),
      v3("u10", "eastward_wind", "m s-1", d.u10),
      v3("v10", "northward_wind", "m s-1", d.v10),
      { name: "w", dims: ["level", "lat", "lon"], attrs: { units: "1" }, values: d.w.slice(0, 24) },
    ]);
    const nc = file("wind.nc", bytes);
    const native = loadNative()!;
    const names = new Map(native.open(bytes).variables().map((v) => [v.name, v.index] as [string, number]));
    const p = await provider();
    const editor = await openEditor(p, nc);
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: names.get("t2m") }));
    try {
      await slicePanel(panel, (pair, request) => projected(bytes, null, pair, request), names);
      await dumpPng(panel, "netcdf_t2m_with_wind_arrows");
    } finally {
      panel.dispose();
      editor.close();
      fs.rmSync(path.dirname(nc), { recursive: true, force: true });
    }
  });

  test("a NetCDF pair held on the map's slice but on another grid is refused in the alignment's words", async () => {
    // t2m is placed by 2-D coordinates of its own, off u10's and v10's lat
    // and lon: the same axes, so the pair is held on its slice, and another
    // grid, which Rust refuses as a combine is (#793).
    const lat = [-10, 0, 10];
    const lon = [0, 90, 180, 270];
    const cells = 12;
    const field = (name: string, standard: string, attrs: Record<string, string> = {}) =>
      ({ name, dims: ["lat", "lon"], attrs: { standard_name: standard, units: "m s-1", ...attrs }, values: Array.from({ length: cells }, (_, i) => i + 1) });
    const bytes = classicNetcdf([["lat", 3], ["lon", 4]], [
      { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: lat },
      { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: lon },
      { name: "glat", dims: ["lat", "lon"], attrs: { units: "degrees_north", standard_name: "latitude" }, values: Array.from({ length: cells }, (_, i) => lat[Math.floor(i / 4)] + 1) },
      { name: "glon", dims: ["lat", "lon"], attrs: { units: "degrees_east", standard_name: "longitude" }, values: Array.from({ length: cells }, (_, i) => lon[i % 4] + 3) },
      field("t2m", "air_temperature", { units: "K", coordinates: "glat glon" }),
      field("u10", "eastward_wind"),
      field("v10", "northward_wind"),
    ]);
    const nc = file("other_grid.nc", bytes);
    const native = loadNative()!;
    const names = new Map(native.open(bytes).variables().map((v) => [v.name, v.index] as [string, number]));
    const p = await provider();
    const editor = await openEditor(p, nc);
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: names.get("t2m") }));
    try {
      await panel.waitSent(isType("gridReady"), 0, "t2m");
      const off = await driveArrows(
        panel,
        [
          { id: "vector-field-u", value: String(names.get("u10")) },
          { id: "vector-field-v", value: String(names.get("v10")) },
          { id: "overlay-vectors", checked: true },
        ],
        "a pair on another grid",
      );
      assert.match(off.result.error ?? "", /^the two fields are on different grids and cannot be combined: their grid differs \(A: curvilinear 4x3, B: latlon 4x3/);
      assert.strictEqual((await panel.drive([])).vectorStatus, `Vectors: ${off.result.error}`);
    } finally {
      panel.dispose();
      editor.close();
      fs.rmSync(path.dirname(nc), { recursive: true, force: true });
    }
  });

  test("a Zarr panel draws arrows from two variables on the slice it draws", async () => {
    const d = windVariables();
    const root = path.join(fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1048-")), "wind.zarr");
    fs.mkdirSync(root);
    fs.writeFileSync(path.join(root, ".zgroup"), JSON.stringify({ zarr_format: 2 }));
    const array = (name: string, dims: string[], shape: number[], values: number[], attrs: object) => {
      const dir = path.join(root, name);
      fs.mkdirSync(dir);
      fs.writeFileSync(
        path.join(dir, ".zarray"),
        JSON.stringify({ zarr_format: 2, shape, chunks: shape, dtype: "<f8", compressor: null, fill_value: null, order: "C", filters: null }),
      );
      fs.writeFileSync(path.join(dir, ".zattrs"), JSON.stringify({ _ARRAY_DIMENSIONS: dims, ...attrs }));
      const bytes = Buffer.alloc(values.length * 8);
      values.forEach((v, i) => bytes.writeDoubleLE(v, i * 8));
      fs.writeFileSync(path.join(dir, shape.map(() => "0").join(".")), bytes);
    };
    array("lat", ["lat"], [3], d.lat, { units: "degrees_north" });
    array("lon", ["lon"], [4], d.lon, { units: "degrees_east" });
    const grid = ["time", "lat", "lon"];
    array("t2m", grid, [2, 3, 4], d.t2m, { standard_name: "air_temperature", units: "K" });
    array("u10", grid, [2, 3, 4], d.u10, { standard_name: "eastward_wind", units: "m s-1" });
    array("v10", grid, [2, 3, 4], d.v10, { standard_name: "northward_wind", units: "m s-1" });
    array("w", ["level", "lat", "lon"], [2, 3, 4], d.w.slice(0, 24), { units: "1" });
    const native = loadNative()!;
    const opened = native.openStore(root);
    const names = new Map(opened.variables().map((v) => [v.name, v.index] as [string, number]));
    opened.close();
    const p = await provider();
    const panel = await openStorePanel(p, vscode.Uri.file(root), "t2m");
    try {
      await slicePanel(panel, (pair, request) => projected(null, root, pair, request), names);
    } finally {
      panel.dispose();
      fs.rmSync(path.dirname(root), { recursive: true, force: true });
    }
  });

  test("the editor stepping UGRD 850 hPa to UGRD 500 hPa steps the arrows' pair too, unless the user picked it", async () => {
    // #0 UGRD 850, #1 VGRD 850, #2 UGRD 500, #3 VGRD 500.
    const bytes = Buffer.concat([
      atLevel(as(GFS(), 2, 2), 85000),
      atLevel(as(GFS(), 2, 3, 5), 85000),
      atLevel(as(GFS(), 2, 2, 10), 50000),
      atLevel(as(GFS(), 2, 3, 15), 50000),
    ]);
    const levels = file("levels.grib2", bytes);
    const p = await provider();
    const panel = await openReal(
      p,
      () => vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(levels), "fieldglass.viewer"),
      "editor",
    );
    try {
      await pickMessage(panel, 0);
      let controls = await panel.controls();
      assert.deepStrictEqual([controls["vector-field-u"], controls["vector-field-v"]], ["0", "1"], "850 hPa's pair");
      const at850 = await driveArrows(panel, [{ id: "overlay-vectors", checked: true }], "the 850 hPa arrows");
      assert.deepStrictEqual(at850.result.pair, [0, 1]);

      const from = panel.sent.length;
      await pickMessage(panel, 2);
      controls = await panel.controls();
      assert.deepStrictEqual([controls["vector-field-u"], controls["vector-field-v"]], ["2", "3"], "500 hPa's pair, not 850's");
      await panel.waitSent((m: Msg) => isType("vectorResult")(m) && Array.isArray(m.pair) && m.pair[0] === 2, from, "the 500 hPa arrows");
      const at500 = await latestArrows(panel, from, "the 500 hPa arrows");
      assert.deepStrictEqual(at500.result.pair, [2, 3], "the arrows are 500 hPa's");
      assert.deepStrictEqual(Array.from(at500.result.xy), Array.from(projected(bytes, null, { u: 2, v: 3 }, at500.request).xy));

      // A pair the user picked stays theirs on a move to another field on
      // the grid: VGRD, whose row draws its 850 hPa message.
      await driveArrows(panel, [{ id: "vector-field-u", value: 0 }, { id: "vector-field-v", value: 1 }], "850 hPa picked");
      await pickMessage(panel, 1);
      controls = await panel.controls();
      assert.deepStrictEqual([controls["vector-field-u"], controls["vector-field-v"]], ["0", "1"], "the picked pair is kept");
    } finally {
      panel.dispose();
      await vscode.commands.executeCommand("workbench.action.closeAllEditors");
      fs.rmSync(path.dirname(levels), { recursive: true, force: true });
    }
  });

  test("the row starts on UGRD and VGRD among 700 messages, and says so when its search stops", async () => {
    const others = (n: number) => Array.from({ length: n }, (_, i) => as(GFS(), 0, 0, i));
    const wind = Buffer.concat([...others(10), as(GFS(), 2, 2), as(GFS(), 2, 3), ...others(688)]);
    const none = Buffer.concat(others(700));
    const p = await provider();
    for (const [name, bytes] of [["wind.grib2", wind], ["none.grib2", none]] as const) {
      const f = file(name, bytes);
      const editor = await openEditor(p, f);
      const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
      try {
        await panel.waitSent(isType("gridReady"), 0, "message 0");
        const controls = await panel.controls();
        const state = await panel.drive([{ id: "overlay-vectors", checked: true }]);
        if (bytes === wind) {
          assert.deepStrictEqual([controls["vector-field-u"], controls["vector-field-v"]], ["10", "11"], "UGRD and VGRD at #10 and #11");
          assert.strictEqual(state.vectorSearchNote, "", "a pair found says nothing");
        } else {
          assert.strictEqual(controls["vector-field-u"], "0", "no pair: U on the map");
          assert.strictEqual(state.vectorSearchNote, VECTOR_SEARCH_NOTE, "the row says its search stopped");
          assert.strictEqual(state.vectorSearchNoteShown, true);
          const picked = await panel.drive([{ id: "vector-field-v", value: 3 }]);
          assert.strictEqual(picked.vectorSearchNote, "", "a pick answers it");
        }
      } finally {
        panel.dispose();
        editor.close();
        fs.rmSync(path.dirname(f), { recursive: true, force: true });
      }
    }
  });

  test("the note on rotating to true north follows the pair's frame, not the map's", async () => {
    // TMP stating grid-relative components with an earth-relative pair, and
    // the other way round.
    for (const [mapGrid, pairGrid] of [[true, false], [false, true]]) {
      const bytes = Buffer.concat([
        relative(as(GFS(), 0, 0, 40), mapGrid),
        relative(as(GFS(), 2, 2), pairGrid),
        relative(as(GFS(), 2, 3), pairGrid),
        // A second pair in the other frame, for the note to follow to.
        relative(as(GFS(), 2, 2, 3), !pairGrid),
        relative(as(GFS(), 2, 3, 3), !pairGrid),
      ]);
      const f = file("frames.grib2", bytes);
      const p = await provider();
      const editor = await openEditor(p, f);
      const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
      try {
        await panel.waitSent(isType("gridReady"), 0, "the temperature");
        const said = pairGrid ? GRID_RELATIVE_NOTE : "";
        assert.strictEqual((await panel.drive([])).vectorNote, said, `written for the pair (map ${mapGrid}, pair ${pairGrid})`);
        const drawn = await driveArrows(panel, [{ id: "overlay-vectors", checked: true }], "the arrows");
        assert.strictEqual(drawn.result.componentFrame, pairGrid ? "grid_relative" : "earth_relative");
        const state = await panel.drive([]);
        assert.strictEqual(state.vectorNote, said, "and still once the arrows are drawn");
        if (pairGrid) assert.strictEqual(state.vectorNoteShown, true, "and shown");
        // Another pair, in the other frame: the note follows it.
        const other = await driveArrows(panel, [{ id: "vector-field-u", value: 3 }, { id: "vector-field-v", value: 4 }], "the other pair");
        assert.strictEqual(other.result.componentFrame, pairGrid ? "earth_relative" : "grid_relative");
        assert.strictEqual((await panel.drive([])).vectorNote, pairGrid ? "" : GRID_RELATIVE_NOTE, "the note follows the pair picked");
      } finally {
        panel.dispose();
        editor.close();
        fs.rmSync(path.dirname(f), { recursive: true, force: true });
      }
    }
  });

  test("a pair refused for its frames takes the note on rotating to true north with it", async () => {
    const cells = 12;
    const v2 = (name: string, standard: string, k: number) =>
      ({ name, dims: ["lat", "lon"], attrs: { standard_name: standard, units: "m s-1" }, values: Array.from({ length: cells }, (_, i) => k + i) });
    const bytes = classicNetcdf([["lat", 3], ["lon", 4]], [
      { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: [-10, 0, 10] },
      { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: [0, 90, 180, 270] },
      v2("t2m", "air_temperature", 270),
      v2("gx", "x_wind", 5),
      v2("gy", "y_wind", 2),
      v2("vn", "northward_wind", 3),
    ]);
    const nc = file("frames.nc", bytes);
    const names = new Map(loadNative()!.open(bytes).variables().map((v) => [v.name, v.index] as [string, number]));
    const p = await provider();
    const editor = await openEditor(p, nc);
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: names.get("t2m") }));
    try {
      await panel.waitSent(isType("gridReady"), 0, "t2m");
      const along = await driveArrows(
        panel,
        [
          { id: "overlay-vectors", checked: true },
          { id: "vector-field-u", value: String(names.get("gx")) },
          { id: "vector-field-v", value: String(names.get("gy")) },
        ],
        "x_wind and y_wind",
      );
      assert.strictEqual(along.result.componentFrame, "grid_relative");
      assert.strictEqual((await panel.drive([])).vectorNote, GRID_RELATIVE_NOTE, "x and y winds are rotated");
      const mixed = await driveArrows(panel, [{ id: "vector-field-v", value: String(names.get("vn")) }], "x_wind and northward_wind");
      assert.match(String(mixed.result.error), /component frame differs/);
      const state = await panel.drive([]);
      assert.strictEqual(state.vectorNote, "", "no arrows were rotated, so the note goes");
      assert.match(state.vectorStatus ?? "", /^Vectors: .*component frame differs/);
    } finally {
      panel.dispose();
      editor.close();
      fs.rmSync(path.dirname(nc), { recursive: true, force: true });
    }
  });

  test("a WRF wind is drawn along the model grid, says so, and the row can set the frame (#2199)", async () => {
    // WRF writes U10 and V10 along its grid with no standard_name. Before
    // #2199 they were drawn as east and north, about 20 degrees off at this
    // domain's western edge, with nothing said and no way to correct it.
    const bytes = fixture("fieldglass-netcdf", "wrf_lambert_winds.nc");
    const nc = file("wrf_winds.nc", bytes);
    const names = new Map(loadNative()!.open(bytes).variables().map((v) => [v.name, v.index] as [string, number]));
    const p = await provider();
    const editor = await openEditor(p, nc);
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: names.get("T2") }));
    try {
      await panel.waitSent(isType("gridReady"), 0, "T2");
      const own = await driveArrows(
        panel,
        [
          { id: "overlay-vectors", checked: true },
          { id: "vector-field-u", value: String(names.get("U10")) },
          { id: "vector-field-v", value: String(names.get("V10")) },
        ],
        "U10 and V10",
      );
      assert.strictEqual(own.request.componentFrame, undefined, "the pair's own frame is asked for");
      assert.strictEqual(own.result.componentFrame, "grid_relative");
      assert.strictEqual(own.result.frameBasis, "convention");
      assert.match(String(own.result.frameNote), /WRF writes its winds along the model grid/);
      let state = await panel.drive([]);
      assert.strictEqual(state.vectorNote, own.result.frameNote, "the row says how the frame was read");
      assert.strictEqual(state.vectorNoteShown, true);
      assert.strictEqual(state.vectorFrameShown, true, "and offers the choice");

      const east = await driveArrows(panel, [{ id: "vector-frame", value: "earth_relative" }], "east and north, picked");
      assert.strictEqual(east.request.componentFrame, "earth_relative");
      assert.strictEqual(east.result.componentFrame, "earth_relative");
      assert.strictEqual(east.result.frameBasis, "convention", "the file's own, whatever was picked");
      assert.notDeepStrictEqual(Array.from(east.result.xy as Float64Array), Array.from(own.result.xy as Float64Array));
      state = await panel.drive([]);
      assert.strictEqual(state.vectorNote, "", "the picker says the frame now");
      assert.strictEqual(state.vectorFrameShown, true, "and stays to be picked back");

      // Another pair starts on its own frame again.
      const again = await driveArrows(panel, [{ id: "vector-field-v", value: String(names.get("T2")) }], "another pair");
      assert.strictEqual(again.request.componentFrame, undefined);
      assert.strictEqual(again.result.componentFrame, "grid_relative");
    } finally {
      panel.dispose();
      editor.close();
      fs.rmSync(path.dirname(nc), { recursive: true, force: true });
    }
  });

  test("a u with no units gives the key no units, not the map's, and two units are said", async () => {
    const cells = 12;
    const values = (k: number) => Array.from({ length: cells }, (_, i) => k + i);
    const v2 = (name: string, attrs: Record<string, string>, k: number) => ({ name, dims: ["lat", "lon"], attrs, values: values(k) });
    const bytes = classicNetcdf([["lat", 3], ["lon", 4]], [
      { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: [-10, 0, 10] },
      { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: [0, 90, 180, 270] },
      v2("t2m", { standard_name: "air_temperature", units: "K" }, 270),
      v2("u10", { standard_name: "eastward_wind" }, 5),
      v2("v10", { standard_name: "northward_wind" }, 2),
      v2("um", { standard_name: "eastward_wind", units: "m s-1" }, 7),
    ]);
    const nc = file("no_units.nc", bytes);
    const names = new Map(loadNative()!.open(bytes).variables().map((v) => [v.name, v.index] as [string, number]));
    const p = await provider();
    const editor = await openEditor(p, nc);
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: names.get("t2m") }));
    try {
      await panel.waitSent(isType("gridReady"), 0, "t2m");
      const bare = await driveArrows(
        panel,
        [
          { id: "vector-field-u", value: String(names.get("u10")) },
          { id: "vector-field-v", value: String(names.get("v10")) },
          { id: "overlay-vectors", checked: true },
        ],
        "u10 and v10",
      );
      assert.strictEqual(bare.result.units, null);
      let state = await panel.drive([]);
      assert.match(state.vectorScale ?? "", /^Full-length arrow: [\d.e+-]+$/, `no units, not t2m's K: ${state.vectorScale}`);
      assert.strictEqual(state.vectorPairNote, "", "one unit, none, says nothing");

      await driveArrows(panel, [{ id: "vector-field-u", value: String(names.get("um")) }], "um and v10");
      state = await panel.drive([]);
      assert.match(state.vectorScale ?? "", / m s⁻¹$/);
      assert.strictEqual(state.vectorPairNote, composeVectorUnitsNote("m s⁻¹", null));
      assert.strictEqual(state.vectorPairNote, "U is in m s⁻¹ and V states no units. The key's speed is in U's units.");
    } finally {
      panel.dispose();
      editor.close();
      fs.rmSync(path.dirname(nc), { recursive: true, force: true });
    }
  });

  test("a slice panel's U and V are found by name in a file read again, or said lost", async () => {
    const cells = 12;
    const v2 = (name: string, standard: string, k: number) =>
      ({ name, dims: ["lat", "lon"], attrs: { standard_name: standard, units: "m s-1" }, values: Array.from({ length: cells }, (_, i) => k + i) });
    const axes = [
      { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: [-10, 0, 10] },
      { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: [0, 90, 180, 270] },
    ];
    const dims: Array<[string, number]> = [["lat", 3], ["lon", 4]];
    const t2m = v2("t2m", "air_temperature", 270);
    const u10 = v2("u10", "eastward_wind", 5);
    const v10 = v2("v10", "northward_wind", 2);
    const first = classicNetcdf(dims, [...axes, t2m, u10, v10]);
    // The same variables numbered otherwise: v10 first, then u10.
    const renumbered = classicNetcdf(dims, [...axes, v10, t2m, u10]);
    const lost = classicNetcdf(dims, [...axes, t2m, v10, v2("speed", "wind_speed", 1)]);
    const indexIn = (bytes: Buffer) => new Map(loadNative()!.open(bytes).variables().map((v) => [v.name, v.index] as [string, number]));
    const nc = file("renumbered.nc", first);
    const p = await provider();
    const editor = await openEditor(p, nc);
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: indexIn(first).get("t2m") }));
    try {
      await panel.waitSent(isType("gridReady"), 0, "t2m");
      // A pair the row would not start on, so only the saved names can
      // bring it back: v10 as U and u10 as V.
      const before = indexIn(first);
      await driveArrows(
        panel,
        [
          { id: "overlay-vectors", checked: true },
          { id: "vector-field-u", value: String(before.get("v10")) },
          { id: "vector-field-v", value: String(before.get("u10")) },
        ],
        "v10 and u10",
      );
      const reread = async (bytes: Buffer) => {
        fs.writeFileSync(nc, bytes);
        const from = panel.received.length;
        const sentFrom = panel.sent.length;
        await p.revertCustomDocument(editor.document, new vscode.CancellationTokenSource().token);
        await waitUntil(() => panel.received.slice(from).find(isType("ready")), "the page written again");
        await waitUntil(() => panel.sent.slice(sentFrom).find(isType("gridReady")), "t2m drawn again");
        return panel.controls();
      };
      const again = indexIn(renumbered);
      let controls = await reread(renumbered);
      assert.strictEqual(controls["vector-field-u"], String(again.get("v10")), "U is v10 by name");
      assert.strictEqual(controls["vector-field-v"], String(again.get("u10")), "V is u10 by name");
      assert.strictEqual(controls["overlay-vectors"], true);

      controls = await reread(lost);
      assert.strictEqual(controls["overlay-vectors"], false, "u10 gone: the arrows go off");
      assert.strictEqual(controls["vector-field-v"], "", "and V says it is lost");
    } finally {
      panel.dispose();
      editor.close();
      fs.rmSync(path.dirname(nc), { recursive: true, force: true });
    }
  });

  test("temperature with picked UGRD and VGRD arrows survives Copy View and Open View (#1528)", async () => {
    // TMP, then UGRD/VGRD at 850 hPa, then at 500 hPa. The row starts on
    // 850 hPa; the user picks 500 hPa, which only the view can bring back.
    const bytes = Buffer.concat([
      as(GFS(), 0, 0, 40),
      atLevel(as(GFS(), 2, 2), 85000),
      atLevel(as(GFS(), 2, 3, 5), 85000),
      atLevel(as(GFS(), 2, 2, 10), 50000),
      atLevel(as(GFS(), 2, 3, 15), 50000),
    ]);
    const f = file("t_wind.grib2", bytes);
    const p = await provider();
    const editor = await openEditor(p, f);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
    let back: RealPanel | undefined;
    try {
      await panel.waitSent(isType("gridReady"), 0, "the temperature");
      const drawn = await driveArrows(
        panel,
        [
          { id: "overlay-vectors", checked: true },
          { id: "vector-field-u", value: 3 },
          { id: "vector-field-v", value: 4 },
        ],
        "the 500 hPa arrows",
      );
      assert.deepStrictEqual(drawn.result.pair, [3, 4]);
      const view = await copiedView(panel);
      const vectors = view.overlays?.arrows;
      assert.ok(vectors, "the view has arrows");
      assert.strictEqual(vectors.on, true);
      assert.strictEqual(vectors.picked, true, "the user picked the pair");
      const named = (sel: unknown) => sel as { kind: string; index: number; identity: Record<string, unknown> };
      assert.strictEqual(named(vectors.u).kind, "message");
      assert.strictEqual(named(vectors.u).index, 3);
      assert.strictEqual(named(vectors.u).identity.parameterNumber, 2, "u is UGRD by its identity");
      assert.strictEqual(named(vectors.v).index, 4);
      assert.strictEqual(named(vectors.v).identity.parameterNumber, 3, "v is VGRD by its identity");
      assert.strictEqual(named(view.selection).index, 0, "the map is still the temperature");

      const target = path.join(path.dirname(f), "arrows.fgview.json");
      fs.writeFileSync(target, JSON.stringify(view));
      panel.dispose();
      editor.close();
      back = await openReal(p, () => p.openViewFile(vscode.Uri.file(target)), "panel");
      await back.waitSent(isType("gridReady"), 0, "the reopened temperature");
      const again = await latestArrows(back, 0, "the reopened arrows");
      assert.deepStrictEqual(again.result.pair, [3, 4], "the same pair");
      assert.deepStrictEqual(Array.from(again.result.xy), Array.from(drawn.result.xy), "the same arrows");
      const controls = await back.controls();
      assert.deepStrictEqual([controls["vector-field-u"], controls["vector-field-v"]], ["3", "4"]);
      const reread = await copiedView(back);
      assert.deepStrictEqual(reread.overlays?.arrows, { ...vectors }, "and the same view of them");
    } finally {
      back?.dispose();
      panel.dispose();
      editor.close();
      await vscode.commands.executeCommand("workbench.action.closeAllEditors");
      fs.rmSync(path.dirname(f), { recursive: true, force: true });
    }
  });

  test("a NetCDF panel's arrows survive Copy View and Open View as variables at its slice (#1528)", async () => {
    const cells = 12;
    const v2 = (name: string, standard: string, k: number) =>
      ({ name, dims: ["lat", "lon"], attrs: { standard_name: standard, units: "m s-1" }, values: Array.from({ length: cells }, (_, i) => k + i) });
    const bytes = classicNetcdf([["lat", 3], ["lon", 4]], [
      { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: [-10, 0, 10] },
      { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: [0, 90, 180, 270] },
      v2("t2m", "air_temperature", 270),
      v2("u10", "eastward_wind", 5),
      v2("v10", "northward_wind", 2),
    ]);
    const nc = file("slice_view.nc", bytes);
    const names = new Map(loadNative()!.open(bytes).variables().map((v) => [v.name, v.index] as [string, number]));
    const p = await provider();
    const editor = await openEditor(p, nc);
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: names.get("t2m") }));
    let back: RealPanel | undefined;
    try {
      await panel.waitSent(isType("gridReady"), 0, "t2m");
      // v10 as U and u10 as V: a pair the row would not start on.
      const drawn = await driveArrows(
        panel,
        [
          { id: "overlay-vectors", checked: true },
          { id: "vector-field-u", value: String(names.get("v10")) },
          { id: "vector-field-v", value: String(names.get("u10")) },
        ],
        "v10 and u10",
      );
      const view = await copiedView(panel);
      const vectors = view.overlays?.arrows;
      assert.ok(vectors, "the view has arrows");
      const map = view.selection as { kind: string; y: string; x: string; indices: Record<string, number> };
      assert.deepStrictEqual(vectors.u, { kind: "variable", variable: "v10", y: map.y, x: map.x, indices: map.indices });
      assert.deepStrictEqual(vectors.v, { kind: "variable", variable: "u10", y: map.y, x: map.x, indices: map.indices });
      assert.strictEqual(vectors.picked, true);

      const target = path.join(path.dirname(nc), "slice.fgview.json");
      fs.writeFileSync(target, JSON.stringify(view));
      panel.dispose();
      editor.close();
      back = await openReal(p, () => p.openViewFile(vscode.Uri.file(target)), "panel");
      await back.waitSent(isType("gridReady"), 0, "the reopened t2m");
      const again = await latestArrows(back, 0, "the reopened arrows");
      assert.deepStrictEqual(Array.from(again.result.xy), Array.from(drawn.result.xy), "the same arrows");
      const controls = await back.controls();
      assert.deepStrictEqual(
        [controls["vector-field-u"], controls["vector-field-v"]],
        [String(names.get("v10")), String(names.get("u10"))],
        "v10 as U and u10 as V",
      );
    } finally {
      back?.dispose();
      panel.dispose();
      editor.close();
      await vscode.commands.executeCommand("workbench.action.closeAllEditors");
      fs.rmSync(path.dirname(nc), { recursive: true, force: true });
    }
  });

  // The default pair is at the map's time and level (#2198). Parameters as
  // `as` writes them: 0-0 TMP, 2-2 UGRD, 2-3 VGRD.
  /** The first two controls of the Vectors row, once the map has drawn. */
  async function startedOn(bytes: Buffer, map: number) {
    const f = file("starts.grib2", bytes);
    const p = await provider();
    const editor = await openEditor(p, f);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: map }));
    try {
      await panel.waitSent(isType("gridReady"), 0, `message ${map}`);
      const controls = await panel.controls();
      return { u: controls["vector-field-u"], v: controls["vector-field-v"], panel, editor, f };
    } catch (err) {
      panel.dispose();
      editor.close();
      throw err;
    }
  }

  test("a map on the later forecast step starts on that step's winds, not the first winds in the file", async () => {
    // #0 UGRD +0h, #1 VGRD +0h, #2 TMP +0h, #3 UGRD +24h, #4 VGRD +24h, #5 TMP +24h.
    const bytes = Buffer.concat([
      forecast(as(GFS(), 2, 2), 0),
      forecast(as(GFS(), 2, 3), 0),
      forecast(as(GFS(), 0, 0, 40), 0),
      forecast(as(GFS(), 2, 2, 5), 24),
      forecast(as(GFS(), 2, 3, 5), 24),
      forecast(as(GFS(), 0, 0, 45), 24),
    ]);
    for (const [map, u, v] of [[5, "3", "4"], [2, "0", "1"]] as const) {
      const on = await startedOn(bytes, map);
      try {
        assert.deepStrictEqual([on.u, on.v], [u, v], `TMP #${map}`);
        const { request, result } = await driveArrows(on.panel, [{ id: "overlay-vectors", checked: true }], "the arrows");
        assert.deepStrictEqual(result.pair, [Number(u), Number(v)]);
        assert.deepStrictEqual(Array.from(result.xy), Array.from(projected(bytes, null, { u: Number(u), v: Number(v) }, request).xy));
        assert.strictEqual((await on.panel.drive([])).vectorPairNote, "", "arrows at the map's time say nothing");
      } finally {
        on.panel.dispose();
        on.editor.close();
        fs.rmSync(path.dirname(on.f), { recursive: true, force: true });
      }
    }
  });

  test("a map starts on the winds at its own level when the file has them, else at its time", async () => {
    // #0-#5 winds at 10 m, 850 hPa and 500 hPa; #6 TMP at 850 hPa; #7 TMP at 2 m.
    const wind = (pa: number | null, shift: number) =>
      [2, 3].map((n) => (pa === null ? aboveGround(as(GFS(), 2, n, shift), 10) : atLevel(as(GFS(), 2, n, shift), pa)));
    const bytes = Buffer.concat([
      ...wind(null, 0),
      ...wind(85000, 5),
      ...wind(50000, 10),
      atLevel(as(GFS(), 0, 0, 40), 85000),
      aboveGround(as(GFS(), 0, 0, 40), 2),
    ]);
    const at850 = await startedOn(bytes, 6);
    try {
      assert.deepStrictEqual([at850.u, at850.v], ["2", "3"], "850 hPa temperature on 850 hPa wind");
    } finally {
      at850.panel.dispose();
      at850.editor.close();
      fs.rmSync(path.dirname(at850.f), { recursive: true, force: true });
    }
    const at2m = await startedOn(bytes, 7);
    try {
      assert.deepStrictEqual([at2m.u, at2m.v], ["0", "1"], "2 m temperature has no 2 m wind: the 10 m wind, at its time");
      // The row says the level apart (#2251).
      const { result } = await driveArrows(at2m.panel, [{ id: "overlay-vectors", checked: true }], "the arrows");
      assert.deepStrictEqual(result.mapMismatch.level, ["10 m above ground", "2 m above ground"]);
      assert.strictEqual(
        (await at2m.panel.drive([])).vectorPairNote,
        "The arrows are at 10 m above ground and the map at 2 m above ground.",
      );
    } finally {
      at2m.panel.dispose();
      at2m.editor.close();
      fs.rmSync(path.dirname(at2m.f), { recursive: true, force: true });
    }
  });

  test("a map with winds only at another time starts on them, and the row says where they are", async () => {
    // #0 UGRD +0h, #1 VGRD +0h, #2 TMP +24h.
    const bytes = Buffer.concat([
      forecast(as(GFS(), 2, 2), 0),
      forecast(as(GFS(), 2, 3), 0),
      forecast(as(GFS(), 0, 0, 40), 24),
    ]);
    const on = await startedOn(bytes, 2);
    try {
      assert.deepStrictEqual([on.u, on.v], ["0", "1"], "the last resort: the winds there are");
      const drawn = await driveArrows(on.panel, [{ id: "overlay-vectors", checked: true }], "the +0h winds");
      assert.ok(!drawn.result.error, drawn.result.error);
      assert.deepStrictEqual(drawn.result.pair, [0, 1]);
      assert.strictEqual(drawn.result.mismatch.time, null, "u and v agree");
      const said = composeVectorMapNote(drawn.result.mapMismatch);
      assert.strictEqual(said, "The arrows are for +0h and the map for +24h.");
      assert.strictEqual((await on.panel.drive([])).vectorPairNote, said);
    } finally {
      on.panel.dispose();
      on.editor.close();
      fs.rmSync(path.dirname(on.f), { recursive: true, force: true });
    }
  });

  test("a map of a maximum over 0-3h starts on the +3h winds, and the row says the arrows are at another time", async () => {
    // #0 UGRD +3h, #1 VGRD +3h, #2 TMP, the maximum over 0-3h (template 4.8).
    const bytes = Buffer.concat([
      forecast(as(GFS(), 2, 2), 3),
      forecast(as(GFS(), 2, 3), 3),
      overWindow(as(GFS(), 0, 0, 40), 3, 2),
    ]);
    const on = await startedOn(bytes, 2);
    try {
      assert.deepStrictEqual([on.u, on.v], ["0", "1"], "a window has no wind at its time: the winds at its end");
      const drawn = await driveArrows(on.panel, [{ id: "overlay-vectors", checked: true }], "the +3h winds");
      assert.ok(!drawn.result.error, drawn.result.error);
      assert.strictEqual(drawn.result.mismatch.time, null, "u and v agree");
      assert.ok(drawn.result.mapMismatch.time, "the arrows' time is not the map's");
      const said = composeVectorMapNote(drawn.result.mapMismatch);
      assert.match(said, /^The arrows are for \+3h and the map for .*3h/);
      assert.strictEqual((await on.panel.drive([])).vectorPairNote, said);
    } finally {
      on.panel.dispose();
      on.editor.close();
      fs.rmSync(path.dirname(on.f), { recursive: true, force: true });
    }
  });

  test("a map at a level no wind is at starts on the winds at its time, not the first winds", async () => {
    // #0-#1 10 m winds +0h, #2-#3 10 m winds +24h, #4 TMP at 2 m +24h.
    const bytes = Buffer.concat([
      forecast(aboveGround(as(GFS(), 2, 2), 10), 0),
      forecast(aboveGround(as(GFS(), 2, 3), 10), 0),
      forecast(aboveGround(as(GFS(), 2, 2, 5), 10), 24),
      forecast(aboveGround(as(GFS(), 2, 3, 5), 10), 24),
      forecast(aboveGround(as(GFS(), 0, 0, 40), 2), 24),
    ]);
    const on = await startedOn(bytes, 4);
    try {
      assert.deepStrictEqual([on.u, on.v], ["2", "3"]);
      await driveArrows(on.panel, [{ id: "overlay-vectors", checked: true }], "the arrows");
      assert.strictEqual(
        (await on.panel.drive([])).vectorPairNote,
        "The arrows are at 10 m above ground and the map at 2 m above ground.",
        "the time agrees, and the level is said (#2251)",
      );
    } finally {
      on.panel.dispose();
      on.editor.close();
      fs.rmSync(path.dirname(on.f), { recursive: true, force: true });
    }
  });

  test("a pair at the map's time that is not adjacent beats an adjacent pair at another time", async () => {
    // #0 UGRD +0h, #1 VGRD +0h, #2-#7 TMP +6h, #8 UGRD +6h, #9-#13 TMP +6h,
    // #14 VGRD +6h, #15 the map: TMP +6h. The +6h pair is further apart than
    // the neighbors the search first asks.
    const filler = (n: number) => Array.from({ length: n }, (_, i) => forecast(as(GFS(), 0, 0, i), 6));
    const bytes = Buffer.concat([
      forecast(as(GFS(), 2, 2), 0),
      forecast(as(GFS(), 2, 3), 0),
      ...filler(6),
      forecast(as(GFS(), 2, 2, 5), 6),
      ...filler(5),
      forecast(as(GFS(), 2, 3, 5), 6),
      forecast(as(GFS(), 0, 0, 40), 6),
    ]);
    const on = await startedOn(bytes, 15);
    try {
      assert.deepStrictEqual([on.u, on.v], ["8", "14"], "the winds at the map's time");
      assert.strictEqual((await on.panel.drive([])).vectorPairNote, "");
    } finally {
      on.panel.dispose();
      on.editor.close();
      fs.rmSync(path.dirname(on.f), { recursive: true, force: true });
    }
  });

  test("70 fields at the map's time and no wind there still reach the winds at another time", async () => {
    // #0 UGRD +0h, #1-#5 TMP +0h, #6 VGRD +0h (not adjacent), #7-#76 TMP +6h,
    // #77 the map: TMP +6h. Every pair of the 71 fields at the map's time is
    // more than half of the search's budget.
    const temps = (n: number, hours: number) => Array.from({ length: n }, (_, i) => forecast(as(GFS(), 0, 0, i), hours));
    const bytes = Buffer.concat([
      forecast(as(GFS(), 2, 2), 0),
      ...temps(5, 0),
      forecast(as(GFS(), 2, 3), 0),
      ...temps(70, 6),
      forecast(as(GFS(), 0, 0, 40), 6),
    ]);
    const on = await startedOn(bytes, 77);
    try {
      assert.deepStrictEqual([on.u, on.v], ["0", "6"], "the last resort is reached");
      assert.strictEqual((await on.panel.drive([])).vectorSearchNote, "", "and the search did not stop");
    } finally {
      on.panel.dispose();
      on.editor.close();
      fs.rmSync(path.dirname(on.f), { recursive: true, force: true });
    }
  });

  test("70 fields at the map's time and no pair there still reach a pair that is not wind at another time", async () => {
    // As above with the momentum flux (0-2-17, 0-2-18), which the search
    // over the winds first does not find (#2251): #0 UFLX +0h, #1-#5 TMP
    // +0h, #6 VFLX +0h, #7-#76 TMP +6h, #77 the map: TMP +6h. The every-pair
    // step at any time asks about the fields at the map's time last.
    const temps = (n: number, hours: number) => Array.from({ length: n }, (_, i) => forecast(as(GFS(), 0, 0, i), hours));
    const bytes = Buffer.concat([
      forecast(as(GFS(), 2, 17), 0),
      ...temps(5, 0),
      forecast(as(GFS(), 2, 18), 0),
      ...temps(70, 6),
      forecast(as(GFS(), 0, 0, 40), 6),
    ]);
    const on = await startedOn(bytes, 77);
    try {
      assert.deepStrictEqual([on.u, on.v], ["0", "6"], "the last resort is reached");
      assert.strictEqual((await on.panel.drive([])).vectorSearchNote, "", "and the search did not stop");
    } finally {
      on.panel.dispose();
      on.editor.close();
      fs.rmSync(path.dirname(on.f), { recursive: true, force: true });
    }
  });

  test("70 fields at the map's level and time do not stop the search short of the 10 m pair", async () => {
    // #0-#69 TMP at 2 m, #70 UGRD and #71 VGRD at 10 m, #72 the map at 2 m.
    const same = Array.from({ length: 70 }, (_, i) => aboveGround(as(GFS(), 0, 0, i), 2));
    const bytes = Buffer.concat([
      ...same,
      aboveGround(as(GFS(), 2, 2), 10),
      aboveGround(as(GFS(), 2, 3), 10),
      aboveGround(as(GFS(), 0, 0, 40), 2),
    ]);
    const on = await startedOn(bytes, 72);
    try {
      assert.deepStrictEqual([on.u, on.v], ["70", "71"], "the 10 m pair, found");
      assert.strictEqual((await on.panel.drive([])).vectorSearchNote, "", "and the search did not stop");
    } finally {
      on.panel.dispose();
      on.editor.close();
      fs.rmSync(path.dirname(on.f), { recursive: true, force: true });
    }
  });

  test("a map picked as V is not said to be at another time twice", async () => {
    // #0 UGRD at 10 m +0h, #1 VGRD at 850 hPa +6h: the map, and the pair's v.
    const bytes = Buffer.concat([
      forecast(aboveGround(as(GFS(), 2, 2), 10), 0),
      forecast(atLevel(as(GFS(), 2, 3), 85000), 6),
    ]);
    const on = await startedOn(bytes, 1);
    try {
      const drawn = await driveArrows(
        on.panel,
        [{ id: "vector-field-u", value: 0 }, { id: "vector-field-v", value: 1 }, { id: "overlay-vectors", checked: true }],
        "u with the map as v",
      );
      assert.ok(!drawn.result.error, drawn.result.error);
      assert.deepStrictEqual(drawn.result.pair, [0, 1]);
      assert.ok(drawn.result.mismatch.time, "u and v are at two times");
      assert.ok(!drawn.result.mapMismatch, "which says it already");
      const said = composeVectorMismatchNote(drawn.result.mismatch);
      assert.strictEqual((await on.panel.drive([])).vectorPairNote, said);
    } finally {
      on.panel.dispose();
      on.editor.close();
      fs.rmSync(path.dirname(on.f), { recursive: true, force: true });
    }
  });

  // Which pair ranks first (#2251). `uv_steps.grib2` is a GFS file's shape
  // over two steps, +0h and +24h, in NCEP's order: the boundary-layer winds
  // first, then the 2 m temperature, the 18-24h statistics (the momentum
  // flux among them) and the 10 m winds. Its NOTICE.md lists the messages.
  /** The pair the row starts on for map `map` of `bytes`, and the row's note
   *  once its arrows are drawn. */
  async function startsWith(bytes: Buffer, map: number): Promise<{ pair: [string, string]; note: string; result: Msg }> {
    const on = await startedOn(bytes, map);
    try {
      const { result } = await driveArrows(on.panel, [{ id: "overlay-vectors", checked: true }], `the arrows over #${map}`);
      assert.ok(!result.error, result.error);
      return { pair: [String(on.u), String(on.v)], note: String((await on.panel.drive([])).vectorPairNote), result };
    } finally {
      on.panel.dispose();
      on.editor.close();
      fs.rmSync(path.dirname(on.f), { recursive: true, force: true });
    }
  }
  const STEPS = () => fixture("fieldglass", "uv_steps.grib2");

  test("a 2 m map starts on the 10 m winds of its step, not the boundary layer's first in the file", async () => {
    const at24 = await startsWith(STEPS(), 7);
    assert.deepStrictEqual(at24.pair, ["13", "14"], "TMP 2 m +24h on UGRD/VGRD 10 m +24h, not the boundary layer's #5/#6");
    assert.strictEqual(at24.note, "The arrows are at 10 m above ground and the map at 2 m above ground.");
    const at0 = await startsWith(STEPS(), 2);
    assert.deepStrictEqual(at0.pair, ["3", "4"], "TMP 2 m +0h on UGRD/VGRD 10 m +0h, not #0/#1");
  });

  test("an 18-24h maximum starts on the +24h winds at 10 m, not the file's first winds at +0h", async () => {
    const tmax = await startsWith(STEPS(), 8);
    assert.deepStrictEqual(tmax.pair, ["13", "14"]);
    assert.strictEqual(
      tmax.note,
      "The arrows are at 10 m above ground and the map at 2 m above ground. The arrows are for +24h and the map for 18–24h max.",
    );
  });

  test("an 18-24h average starts on UGRD and VGRD, not on the momentum flux at its time", async () => {
    // TMP at the low cloud top: UFLX/VFLX are at its time and not its level.
    const tmp = await startsWith(STEPS(), 11);
    assert.deepStrictEqual(tmp.pair, ["13", "14"], "not UFLX/VFLX #9/#10");
    assert.deepStrictEqual(tmp.result.pairNames, ["UGRD", "VGRD"]);
    // PRATE at the surface: UFLX/VFLX are at its time and its level too.
    const prate = await startsWith(STEPS(), 12);
    assert.deepStrictEqual(prate.pair, ["13", "14"], "not UFLX/VFLX #9/#10");
  });

  test("a wind stress is not a wind: a surface map starts on the 10 m wind, not the stress at its level", async () => {
    // #0-#1 u- and v-component of wind stress (0-2-52, 0-2-53, N m⁻²) at
    // the surface, #2-#3 UGRD/VGRD at 10 m, #4 TMP at the surface.
    const ground = (m: Buffer) => {
      const out = Buffer.from(m);
      const s4 = section(out, 4);
      out[s4 + 22] = 1;
      out.writeUInt32BE(0, s4 + 24);
      return out;
    };
    const bytes = Buffer.concat([
      ground(as(GFS(), 2, 52)),
      ground(as(GFS(), 2, 53)),
      aboveGround(as(GFS(), 2, 2, 5), 10),
      aboveGround(as(GFS(), 2, 3, 5), 10),
      ground(as(GFS(), 0, 0, 40)),
    ]);
    const native = loadNative()!;
    const listed = native.open(bytes);
    try {
      assert.strictEqual(listed.messageListing(0).parameter, "u-component of wind stress");
      assert.strictEqual(listed.vectorPairing(0, 1), "recognized", "a u/v pair Rust reads");
    } finally {
      listed.close();
    }
    const on = await startsWith(bytes, 4);
    assert.deepStrictEqual(on.pair, ["2", "3"], "the 10 m wind");
  });

  test("a map of a window with no winds at its end starts on the nearest, the earlier of two as near", async () => {
    // #0-#1 winds +0h, #2-#3 +30h, #4-#5 +12h, #6 TMP 18-24h max: +30h is 6 h
    // from the window's end, +12h 12 h, +0h 24 h.
    const winds = (hours: number, shift: number, meters = 10) =>
      [2, 3].map((n) => forecast(aboveGround(as(GFS(), 2, n, shift), meters), hours));
    const tmax = aboveGround(overWindow(as(GFS(), 0, 4, 40), 6, 2, 18), 2);
    const nearest = await startsWith(Buffer.concat([...winds(0, 0), ...winds(30, 5), ...winds(12, 10), tmax]), 6);
    assert.deepStrictEqual(nearest.pair, ["2", "3"], "the +30h winds");
    // #0-#1 winds +30h, #2-#3 +18h, #4-#5 +36h: +30h and +18h are both 6 h
    // from +24h, and the earlier wins.
    const tie = await startsWith(Buffer.concat([...winds(30, 0), ...winds(18, 5), ...winds(36, 10), tmax]), 6);
    assert.deepStrictEqual(tie.pair, ["2", "3"], "the +18h winds");
    // #0-#1 winds at 10 m +24h, #2-#3 at 2 m +24h, #4-#5 at 10 m +24h
    // again: the map's own level first, at another time too.
    const own = await startsWith(Buffer.concat([...winds(24, 0), ...winds(24, 5, 2), ...winds(24, 10), tmax]), 6);
    assert.deepStrictEqual(own.pair, ["2", "3"], "the 2 m winds");
  });

  test("a map at the ground starts on 10 m, then the lowest height above ground", async () => {
    const pair = (surface: (m: Buffer) => Buffer, shift: number) => [2, 3].map((n) => surface(as(GFS(), 2, n, shift)));
    const fixed = (type: number) => (m: Buffer) => {
      const out = Buffer.from(m);
      const s4 = section(out, 4);
      out[s4 + 22] = type;
      out.writeUInt32BE(0, s4 + 24);
      return out;
    };
    const height = (meters: number) => (m: Buffer) => aboveGround(m, meters);
    // A 2 m map: pairs in the boundary layer, at 80 m, 40 m and 60 m.
    const low = await startsWith(Buffer.concat([
      ...pair(fixed(220), 0), ...pair(height(80), 5), ...pair(height(40), 10), ...pair(height(60), 15),
      aboveGround(as(GFS(), 0, 0, 40), 2),
    ]), 8);
    assert.deepStrictEqual(low.pair, ["4", "5"], "40 m, before 60 m, 80 m and the boundary layer");
    // A 2 m map: pairs at 5 m, 10 m and 80 m. 5 m is nearer 2 m, and 10 m
    // still comes first.
    const ten = await startsWith(Buffer.concat([
      ...pair(height(5), 0), ...pair(height(10), 5), ...pair(height(80), 10), aboveGround(as(GFS(), 0, 0, 40), 2),
    ]), 6);
    assert.deepStrictEqual(ten.pair, ["2", "3"], "10 m before 5 m");
    // A surface map: pairs at 2 m, 10 m and 80 m.
    const surface = await startsWith(Buffer.concat([
      ...pair(height(2), 0), ...pair(height(10), 5), ...pair(height(80), 10), fixed(1)(as(GFS(), 0, 0, 40)),
    ]), 6);
    assert.deepStrictEqual(surface.pair, ["2", "3"], "10 m before 2 m");
  });

  test("a map on a pressure level starts on the nearest pressure level, not the 10 m wind", async () => {
    // #0-#1 10 m, #2-#3 850 hPa, #4-#5 250 hPa, #6 TMP at 700 hPa.
    const bytes = Buffer.concat([
      ...[2, 3].map((n) => aboveGround(as(GFS(), 2, n), 10)),
      ...[2, 3].map((n) => atLevel(as(GFS(), 2, n, 5), 85000)),
      ...[2, 3].map((n) => atLevel(as(GFS(), 2, n, 10), 25000)),
      atLevel(as(GFS(), 0, 0, 40), 70000),
    ]);
    const near = await startsWith(bytes, 6);
    assert.deepStrictEqual(near.pair, ["2", "3"], "850 hPa is 150 hPa away, 250 hPa 450");
    assert.strictEqual(near.note, "The arrows are at 850 hPa and the map at 700 hPa.");
  });

  test("a pair the neighbor pass misses is ranked too", async () => {
    // A 2 m map at +6h. Each u is past the neighbors the search first asks
    // for its v, among the winds too: #0 UGRD in the boundary layer, #1 UGRD
    // 10 m, #2-#6 wind speed (0-2-1, a wind but no component) at 80 m, #7
    // VGRD in the boundary layer, #8 VGRD 10 m, #9 the map.
    const pbl = (m: Buffer) => {
      const out = Buffer.from(m);
      const s4 = section(out, 4);
      out[s4 + 22] = 220;
      out.writeUInt32BE(0, s4 + 24);
      return out;
    };
    const filler = Array.from({ length: 5 }, (_, i) => forecast(aboveGround(as(GFS(), 2, 1, i), 80), 6));
    const bytes = Buffer.concat([
      forecast(pbl(as(GFS(), 2, 2)), 6),
      forecast(aboveGround(as(GFS(), 2, 2, 5), 10), 6),
      ...filler,
      forecast(pbl(as(GFS(), 2, 3)), 6),
      forecast(aboveGround(as(GFS(), 2, 3, 5), 10), 6),
      forecast(aboveGround(as(GFS(), 0, 0, 40), 2), 6),
    ]);
    const scanned = await startsWith(bytes, 9);
    assert.deepStrictEqual(scanned.pair, ["1", "8"], "the 10 m pair, not the boundary layer's first in the file");
  });

  test("a member's map starts on its own member's winds at another time before another member's at its time", async () => {
    // Template 4.1 messages, perturbation number at §4 octet 36: #0-#1
    // member 1 at +24h, #2-#3 member 7 at +0h, #4-#5 member 1 at +12h, #6
    // member 7's TMP at +24h.
    const MEMBER = () => fixture("fieldglass-grib2", "ensemble_member_4_1.grib2");
    const of = (category: number, number: number, member: number, hours: number) => {
      const out = forecast(as(MEMBER(), category, number), hours);
      out[section(out, 4) + 35] = member;
      return out;
    };
    const bytes = Buffer.concat([
      of(2, 2, 1, 24), of(2, 3, 1, 24), of(2, 2, 7, 0), of(2, 3, 7, 0), of(2, 2, 1, 12), of(2, 3, 1, 12), of(0, 0, 7, 24),
    ]);
    const own = await startsWith(bytes, 6);
    assert.deepStrictEqual(own.pair, ["2", "3"], "member 7's winds");
    assert.match(own.note, /^The arrows are for \+0h and the map for \+24h\.$/);
  });

  test("a GRIB1 maximum over 18-24h starts on the 10 m winds at P2, not at P1 or on a pressure level", async () => {
    // ECMWF table 128, from `j_consecutive_latlon.grib1`: #0-#1 u/v (131,
    // 132) at 850 hPa, P1 24; #2-#3 10u/10v (165, 166) at 10 m, P1 0; #4-#5
    // 10u/10v at 10 m, P1 12; #6-#7 10u/10v at 5 m, P1 24; #8-#9 10u/10v at
    // 10 m, P1 24; #10 mx2t (201) at 2 m, its maximum from P1 18 to P2 24
    // (time range indicator 2). 5 m is nearer 2 m, and 10 m comes first.
    const ECMWF = () => fixture("fieldglass-grib1", "j_consecutive_latlon.grib1");
    const of = (parameter: number, levelType: number, level: number, p1: number, p2 = 0, timeRange = 0) => {
      const out = Buffer.from(ECMWF());
      const pds = 8;
      out[pds + 8] = parameter;
      out[pds + 9] = levelType;
      out.writeUInt16BE(level, pds + 10);
      out[pds + 18] = p1;
      out[pds + 19] = p2;
      out[pds + 20] = timeRange;
      return out;
    };
    const bytes = Buffer.concat([
      of(131, 100, 850, 24), of(132, 100, 850, 24),
      of(165, 105, 10, 0), of(166, 105, 10, 0),
      of(165, 105, 10, 12), of(166, 105, 10, 12),
      of(165, 105, 5, 24), of(166, 105, 5, 24),
      of(165, 105, 10, 24), of(166, 105, 10, 24),
      of(201, 105, 2, 18, 24, 2),
    ]);
    const tmax = await startsWith(bytes, 10);
    assert.deepStrictEqual(tmax.pair, ["8", "9"], "10 m at +24h");
  });

  test("a GRIB1 map on an isobaric level in pascals starts on the nearest pressure level (#2565)", async () => {
    // From `j_consecutive_latlon.grib1`: #0-#1 a u/v pair at 100 hPa, #2-#3
    // at 600 hPa, #4 temperature at 500 hPa, all in pascals. Type 210 is
    // pressure in pascals at ECMWF (98), and 126 is at NCEP (7), where 210
    // is a cloud level. Rust places both from Code Table 3 at the center.
    const at = (centre: number, table: number, parameter: number, levelType: number, pascals: number) => {
      const out = Buffer.from(fixture("fieldglass-grib1", "j_consecutive_latlon.grib1"));
      const pds = 8;
      out[pds + 3] = table;
      out[pds + 4] = centre;
      out[pds + 8] = parameter;
      out[pds + 9] = levelType;
      out.writeUInt16BE(pascals, pds + 10);
      return out;
    };
    // ECMWF's table 128: u 131, v 132, t 130. NCEP's table 2: UGRD 33,
    // VGRD 34, TMP 11.
    for (const [centre, table, [u, v, t], levelType] of [
      [98, 128, [131, 132, 130], 210],
      [7, 2, [33, 34, 11], 126],
    ] as const) {
      const bytes = Buffer.concat([
        at(centre, table, u, levelType, 10000), at(centre, table, v, levelType, 10000),
        at(centre, table, u, levelType, 60000), at(centre, table, v, levelType, 60000),
        at(centre, table, t, levelType, 50000),
      ]);
      const near = await startsWith(bytes, 4);
      assert.deepStrictEqual(near.pair, ["2", "3"], `type ${levelType} at center ${centre}: 600 hPa is 100 hPa away, 100 hPa 400`);
      assert.match(near.note, /600 hPa/, `type ${levelType} at center ${centre}`);
    }
  });

  /** A GRIB2 message at fixed surface `type` (§4 octet 23), its value 0, and
   *  `second` as the layer's bottom (octets 29-34) when given. */
  function surface(msg: Buffer, type: number, second?: { type: number; value: number }): Buffer {
    const out = Buffer.from(msg);
    const s4 = section(out, 4);
    out[s4 + 22] = type;
    out[s4 + 23] = 0;
    out.writeUInt32BE(0, s4 + 24);
    if (second) {
      out[s4 + 28] = second.type;
      out[s4 + 29] = 0;
      out.writeUInt32BE(second.value, s4 + 30);
    }
    return out;
  }

  test("a mean sea level map starts on the 10 m winds, as a map at the ground does", async () => {
    // #0-#1 winds in the boundary layer, #2-#3 at 10 m, #4-#5 at 80 m, #6
    // PRMSL (0-3-1) at mean sea level (101).
    const bytes = Buffer.concat([
      ...[2, 3].map((n) => surface(as(GFS(), 2, n), 220)),
      ...[2, 3].map((n) => aboveGround(as(GFS(), 2, n, 5), 10)),
      ...[2, 3].map((n) => aboveGround(as(GFS(), 2, n, 10), 80)),
      surface(as(GFS(), 3, 1, 40), 101),
    ]);
    const prmsl = await startsWith(bytes, 6);
    assert.deepStrictEqual(prmsl.pair, ["2", "3"], "the 10 m winds");
  });

  test("winds in a layer rank after the 10 m winds over a 2 m map", async () => {
    // #0-#1 winds in the layer from 10 m above ground down to the ground
    // (103, 10, then 1), #2-#3 at 10 m, #4-#5 at 80 m, #6 TMP at 2 m.
    const layer = (m: Buffer) => {
      const out = surface(m, 103, { type: 1, value: 0 });
      out.writeUInt32BE(10, section(out, 4) + 24);
      return out;
    };
    const bytes = Buffer.concat([
      ...[2, 3].map((n) => layer(as(GFS(), 2, n))),
      ...[2, 3].map((n) => aboveGround(as(GFS(), 2, n, 5), 10)),
      ...[2, 3].map((n) => aboveGround(as(GFS(), 2, n, 10), 80)),
      aboveGround(as(GFS(), 0, 0, 40), 2),
    ]);
    const native = loadNative()!;
    const listed = native.open(bytes);
    try {
      assert.ok(listed.vectorMismatch(0, 2).level, "the layer is not the 10 m level");
    } finally {
      listed.close();
    }
    const at2m = await startsWith(bytes, 6);
    assert.deepStrictEqual(at2m.pair, ["2", "3"], "10 m, not the layer down from it");
  });

  test("many winds that pair with nothing leave the search over every field its share of the budget", async () => {
    // #0 u-component of current (10-1-2) +0h, #1-#10 TMP +0h, #11
    // v-component of current (10-1-3) +0h, #12-#111 wind speed (0-2-1) at
    // +6h, #112 the map: TMP +6h. The winds are all at the map's time and
    // pair with nothing; the current pair is past the neighbors.
    const current = (n: number) => {
      const out = as(GFS(), 1, n);
      out[6] = 10;
      return out;
    };
    const bytes = Buffer.concat([
      current(2),
      ...Array.from({ length: 10 }, (_, i) => as(GFS(), 0, 0, i)),
      current(3),
      ...Array.from({ length: 100 }, (_, i) => forecast(as(GFS(), 2, 1, i), 6)),
      forecast(as(GFS(), 0, 0, 40), 6),
    ]);
    const native = loadNative()!;
    const listed = native.open(bytes);
    try {
      assert.strictEqual(listed.vectorPairing(0, 11), "recognized");
      assert.strictEqual(listed.messageListing(12).parameter, "Wind speed");
    } finally {
      listed.close();
    }
    const on = await startedOn(bytes, 112);
    try {
      assert.deepStrictEqual([on.u, on.v], ["0", "11"], "the current pair at +0h");
      assert.strictEqual((await on.panel.drive([])).vectorSearchNote, "", "and the search did not stop");
    } finally {
      on.panel.dispose();
      on.editor.close();
      fs.rmSync(path.dirname(on.f), { recursive: true, force: true });
    }
  });

  test("a window whose end is coded missing ranks by its forecast time", async () => {
    // #0-#1 winds +0h, #2-#3 +18h, #4-#5 +30h, #6 TMP 18-24h max with its
    // end time (§4 octets 35-41) coded missing: valid from +18h.
    const winds = (hours: number, shift: number) =>
      [2, 3].map((n) => forecast(aboveGround(as(GFS(), 2, n, shift), 10), hours));
    const tmax = aboveGround(overWindow(as(GFS(), 0, 4, 40), 6, 2, 18), 2);
    tmax.fill(0xff, section(tmax, 4) + 34, section(tmax, 4) + 41);
    const native = loadNative()!;
    const listed = native.open(tmax);
    try {
      const fp = listed.messageListing(0).fingerprint;
      assert.ok(fp.edition === "grib2" && Number.isNaN(Date.parse(String(fp.rangeEnd))), `an end that does not parse: ${JSON.stringify(fp)}`);
    } finally {
      listed.close();
    }
    const on = await startsWith(Buffer.concat([...winds(0, 0), ...winds(18, 5), ...winds(30, 10), tmax]), 6);
    assert.deepStrictEqual(on.pair, ["2", "3"], "the +18h winds");
  });
});

/** A GRIB2 message as a statistic over the `hours` from its reference time
 *  plus `start` (product template 4.8, `process` of Code Table 4.10: 2 is the
 *  maximum): §4 rebuilt with the overall time interval after the template 4.0
 *  octets, its forecast time `start`. */
function overWindow(msg: Buffer, hours: number, process: number, start = 0): Buffer {
  const s4 = section(msg, 4);
  const len4 = msg.readUInt32BE(s4);
  const head = Buffer.from(msg.subarray(s4, s4 + 34));
  head.writeUInt32BE(58, 0);
  head.writeUInt16BE(8, 7);
  head.writeUInt32BE(start, 18);
  const s1 = section(msg, 1);
  const end = new Date(Date.UTC(
    msg.readUInt16BE(s1 + 12), msg[s1 + 14] - 1, msg[s1 + 15], msg[s1 + 16] + start + hours, msg[s1 + 17], msg[s1 + 18],
  ));
  const tail = Buffer.alloc(24);
  tail.writeUInt16BE(end.getUTCFullYear(), 0);
  tail[2] = end.getUTCMonth() + 1;
  tail[3] = end.getUTCDate();
  tail[4] = end.getUTCHours();
  tail[5] = end.getUTCMinutes();
  tail[6] = end.getUTCSeconds();
  tail[7] = 1; // one time range
  tail.writeUInt32BE(0, 8); // none missing
  tail[12] = process;
  tail[13] = 2; // successive times with the same start (Code Table 4.11)
  tail[14] = 1; // hours
  tail.writeUInt32BE(hours, 15);
  tail[19] = 1; // hours
  tail.writeUInt32BE(0, 20);
  const out = Buffer.concat([msg.subarray(0, s4), head, tail, msg.subarray(s4 + len4)]);
  out.writeBigUInt64BE(BigInt(out.length), 8);
  return out;
}

/** A GRIB2 message `hours` ahead (§4 octets 19-22). */
function forecast(msg: Buffer, hours: number): Buffer {
  const out = Buffer.from(msg);
  out.writeUInt32BE(hours, section(out, 4) + 18);
  return out;
}

/** A GRIB2 message `metres` above ground (surface 103). */
function aboveGround(msg: Buffer, metres: number): Buffer {
  const out = Buffer.from(msg);
  const s4 = section(out, 4);
  out[s4 + 22] = 103;
  out[s4 + 23] = 0;
  out.writeUInt32BE(metres, s4 + 24);
  return out;
}

/** A GRIB2 message at isobaric level `pa` (§4 octets 23-28). */
function atLevel(msg: Buffer, pa: number): Buffer {
  const out = Buffer.from(msg);
  const s4 = section(out, 4);
  out[s4 + 22] = 100;
  out[s4 + 23] = 0;
  out.writeUInt32BE(pa, s4 + 24);
  return out;
}

/** A GRIB2 message stating its components along the grid's axes, or east
 *  and north (§3 octet 55, flag 3.3 bit 5). */
function relative(msg: Buffer, grid: boolean): Buffer {
  const out = Buffer.from(msg);
  const s3 = section(out, 3);
  if (grid) out[s3 + 54] |= 0x08;
  else out[s3 + 54] &= ~0x08;
  return out;
}

/** Click the editor list's row for message `index` and wait for its answer. */
async function pickMessage(panel: RealPanel, index: number): Promise<Msg> {
  // The editor opens drawing its first field (#2293): a pick of the message
  // drawn is that picture. Any other is drawn from its row or, in the group
  // drawn, its sliders.
  const shown = panel.sent.filter((m: Msg) => m && (m.type === "gridReady" || m.type === "gridError")).pop();
  if (shown && shown.type === "gridReady" && shown.messageIndex === index) return shown;
  const from = panel.sent.length;
  await panel.drive([{ message: index }]);
  return panel.waitSent((m: Msg) => m && (m.type === "gridReady" || m.type === "gridError") && m.messageIndex === index, from, `message ${index} drawn`);
}

/** The view Copy View as JSON puts on the clipboard, read back (#1528). */
async function copiedView(panel: RealPanel): Promise<ViewSpec> {
  await vscode.env.clipboard.writeText("");
  const from = panel.sent.length;
  await panel.drive([{ id: "copy-view", click: true }]);
  const done = await panel.waitSent(isType("viewDone"), from, "the view copied");
  assert.deepStrictEqual(done.outcome, { status: "copied" });
  return loadNative()!.readView(await vscode.env.clipboard.readText());
}
