// The render panel's saved view (#1065), read and written in plain mocha:
// `npm run test:unit` runs it without Electron, and the Electron suite runs
// it too. The page and the provider both read a saved state through
// `readViewRecord`, so what it accepts and refuses is what a reload does.

import * as assert from "assert";
import * as fs from "fs";
import * as path from "path";

import {
  defaultsRecord,
  dimensionKeys,
  IDENTITY_KEYS,
  recordOfView,
  VIEW_SPEC_VERSION,
  viewSpecOf,
  readFingerprint,
  readSelection,
  readSource,
  readViewRecord,
  type RecordVariable,
  sameFingerprint,
  shareableView,
  sliceFromSelection,
  sliceSelection,
  VIEW_RECORD_VERSION,
  type ViewRecord,
} from "../../webview/render-panel/view-record";

const T: RecordVariable = {
  index: 2,
  name: "t",
  dims: [{ name: "time" }, { name: "level" }, { name: "lat" }, { name: "lon" }],
};

/** A record with every group, as a page saves one. */
function full(): ViewRecord {
  return {
    version: VIEW_RECORD_VERSION,
    source: { kind: "file", uri: "file:///data/t.nc" },
    selection: { kind: "variable", variable: "t", y: "lat", x: "lon", indices: { time: 3, level: 1, lat: 0, lon: 0 } },
    colormap: { name: "turbo", reverse: true },
    scale: { log: false },
    range: { mode: "manual", min: "250.5", max: "300", shown: { min: "250.5", max: "300" }, filled: { min: false, max: true } },
    projection: { target: "mollweide", centralMeridian: "30", resampling: "bilinear", flipY: false },
    camera: { mode: "manual", latMin: "-10", latMax: "60", lonMin: "170", lonMax: "190", shown: { "lat-min": "-10" }, filled: { "lat-min": false } },
    overlays: {
      layers: { coastline: { on: true, color: "#ff0000", colorUserSet: true, width: "2" } },
      graticuleSpacing: "15",
      contours: { on: true, interval: "5", only: false },
      vectors: { on: false, v: "4", vKey: { edition: "grib2", parameter: 3 }, spacing: "20" },
    },
    compare: { op: "sub", fieldB: "1", keyB: { edition: "grib2", parameter: 1 }, indicesB: [0, 0, 0, 0] },
    animation: { dim: "time", speed: "2", loop: true },
    plots: { zonal: false, line: true, lineAxis: "level" },
    page: { drawer: { open: true, closed: ["overlays"], last: "color" }, inventory: { open: true, closed: [], scroll: 40 } },
  };
}

suite("Saved view record (#1065)", () => {
  test("a record reads back as itself, through JSON as VS Code keeps it", () => {
    const rec = full();
    const read = readViewRecord(JSON.parse(JSON.stringify(rec)));
    assert.deepStrictEqual(read, { status: "read", record: rec });
  });

  test("nothing saved is no view", () => {
    assert.deepStrictEqual(readViewRecord(undefined), { status: "none" });
    assert.deepStrictEqual(readViewRecord(null), { status: "none" });
  });

  test("a newer version is refused with its version named, not read as this one", () => {
    assert.deepStrictEqual(readViewRecord({ version: 2, colormap: { name: "turbo" } }), { status: "newer", version: 2 });
  });

  test("a version that is not a whole number from 1, or a state that is not an object, is malformed", () => {
    for (const bad of [{ version: "1" }, { version: 0 }, { version: 1.5 }, { version: null }, { version: -1 }]) {
      assert.strictEqual(readViewRecord(bad).status, "malformed", JSON.stringify(bad));
    }
    for (const bad of [[], "view", 3, true]) {
      assert.strictEqual(readViewRecord(bad).status, "malformed", JSON.stringify(bad));
    }
  });

  test("an unknown key is ignored, and a group of the wrong type is left out", () => {
    const read = readViewRecord({ version: 1, colormap: "turbo", range: [1, 2], futureKey: { a: 1 }, scale: { log: true } });
    assert.deepStrictEqual(read, { status: "read", record: { version: 1, scale: { log: true } } });
  });

  test("a source is a file or a store with a URI; any other kind is not read as one", () => {
    assert.deepStrictEqual(readSource({ kind: "file", uri: "file:///a.grib2" }), { kind: "file", uri: "file:///a.grib2" });
    assert.deepStrictEqual(readSource({ kind: "store", uri: "file:///s.zarr" }), { kind: "store", uri: "file:///s.zarr" });
    for (const bad of [{ kind: "kernel", uri: "x" }, { kind: "file" }, { kind: "file", uri: "" }, { uri: "file:///a" }, "file:///a"]) {
      assert.strictEqual(readSource(bad), undefined, JSON.stringify(bad));
    }
    const read = readViewRecord({ version: 1, source: { kind: "inline", bytes: "AAAA" } });
    assert.deepStrictEqual(read, { status: "read", record: { version: 1 } }, "a source of an unknown kind is not taken as a file");
  });

  test("a message selection needs a whole index; one with no identity keeps the index alone", () => {
    const key = { edition: "grib2", parameter: 3 };
    assert.deepStrictEqual(readSelection({ kind: "message", index: 3, key }), { kind: "message", index: 3, key });
    assert.deepStrictEqual(readSelection({ kind: "message", index: 3 }), { kind: "message", index: 3, key: null });
    for (const none of ["k", "", 3, [], {}, null]) {
      assert.deepStrictEqual(readSelection({ kind: "message", index: 3, key: none }), { kind: "message", index: 3, key: null }, JSON.stringify(none));
    }
    for (const bad of [{ kind: "message", index: -1 }, { kind: "message", index: 1.5 }, { kind: "message", index: "3" }, { kind: "msg", index: 3 }]) {
      assert.strictEqual(readSelection(bad), undefined, JSON.stringify(bad));
    }
  });

  test("a message's identity is kept as its fields, and matched on the fields both sides have", () => {
    // As Rust writes a GRIB1 fingerprint today: a field (#994's
    // extensionOctets) has been added since an older record was saved.
    const older = {
      edition: "grib1",
      tableVersion: 128,
      parameter: 167,
      levelType: 1,
      levelOctets: [0, 0],
      referenceTime: "2020-01-01T00:00:00Z",
      timeUnit: 1,
      p1: 0,
      p2: 0,
      timeRange: 0,
    };
    const now = { ...older, extensionOctets: "0a0b" };
    assert.ok(sameFingerprint(older, now), "a saved identity lacking a field the file's has still matches");
    assert.ok(sameFingerprint({ ...now, futureField: [1, 2] }, now), "and so does one with a field this build lacks");
    assert.ok(!sameFingerprint({ ...older, parameter: 168 }, now), "a field both have that differs keeps them apart");
    assert.ok(!sameFingerprint({ levelOctets: [500, 0] }, now), "a saved identity with no field in common names nothing");
    assert.ok(sameFingerprint(older, JSON.stringify(now)), "the page's option keys are the JSON of one");
    assert.ok(!sameFingerprint(older, "not json"));
    assert.deepStrictEqual(readFingerprint(JSON.stringify(older)), older);
    // A field named __proto__ is kept as a field, never a prototype.
    const proto = readFingerprint(JSON.parse('{"__proto__": {"edition": "grib1"}}'));
    assert.ok(proto && Object.prototype.hasOwnProperty.call(proto, "__proto__"));
    assert.ok(!sameFingerprint(proto!, { edition: "grib1" }));
  });

  test("an identity names a message only when it says which parameter, level and time (#1528)", () => {
    const g2 = {
      edition: "grib2",
      discipline: 0,
      parameterCategory: 1,
      parameterNumber: 1,
      firstSurface: { surfaceType: 100, scaleFactor: 0, scaledValue: 200 },
      secondSurface: { surfaceType: 255, scaleFactor: 0, scaledValue: 0 },
      referenceTime: "2026-09-04T00:00:00Z",
      forecastTimeUnit: 1,
      forecastTime: 0,
    };
    assert.ok(sameFingerprint(g2, { ...g2, productTemplate: 0 }));
    // One shared field is not enough: each required field left out, on
    // either side, names nothing.
    for (const k of IDENTITY_KEYS.grib2) {
      const short: Record<string, unknown> = { ...g2 };
      delete short[k];
      assert.ok(!sameFingerprint(short, g2), `saved without ${k}`);
      assert.ok(!sameFingerprint(g2, short), `file's without ${k}`);
    }
    assert.ok(!sameFingerprint({ ...g2, edition: "grib1" }, g2), "another edition");
    assert.ok(!sameFingerprint({ ...g2, edition: undefined }, g2), "no edition");
    assert.ok(!sameFingerprint({ ...g2, forecastTime: 6 }, g2), "another time");
  });

  test("an identity is matched within its fields on the keys both have, as Rust matches it (#2153)", () => {
    const g2 = {
      edition: "grib2",
      discipline: 0,
      parameterCategory: 1,
      parameterNumber: 1,
      firstSurface: { surfaceType: 100, scaleFactor: 0, scaledValue: 200 },
      secondSurface: { surfaceType: 255, scaleFactor: 0, scaledValue: 0 },
      referenceTime: "2026-09-04T00:00:00Z",
      forecastTimeUnit: 1,
      forecastTime: 0,
      statistics: [{ process: 1, lengthUnit: 1, length: 6, incrementType: 2, incrementUnit: 1, increment: 0 }],
    };
    // A step saved before 0.6.2 gave it its increment keys.
    const before = { ...g2, statistics: [{ process: 1, lengthUnit: 1, length: 6 }] };
    assert.ok(sameFingerprint(before, g2), "a step without the increment keys");
    // Any other key of a surface or a step is stated: `{}`, or a surface of
    // its type alone, would match any level, so it names no message.
    for (const [what, saved] of [
      ["an empty surface", { ...g2, firstSurface: {} }],
      ["a surface of its type alone", { ...g2, firstSurface: { surfaceType: 100 } }],
      ["a surface without its scale factor", { ...g2, secondSurface: { surfaceType: 255, scaledValue: 0 } }],
      ["an empty step", { ...g2, statistics: [{}] }],
      ["a step without its length", { ...g2, statistics: [{ process: 1, lengthUnit: 1 }] }],
      // Written by its keys, not as a list of its values, which Rust refuses.
      ["a surface as a list", { ...g2, firstSurface: [100, 0, 200] }],
      ["a step as a list", { ...g2, statistics: [[1, 1, 6]] }],
    ] as const) {
      assert.ok(!sameFingerprint(saved, g2), what);
    }
    assert.ok(sameFingerprint({ ...g2, secondSurface: { surfaceType: 1, scaleFactor: null, scaledValue: null } }, { ...g2, secondSurface: { surfaceType: 1, scaleFactor: null, scaledValue: null } }), "null is stated");
    assert.ok(sameFingerprint({ ...g2, firstSurface: { ...g2.firstSurface, futureKey: 1 } }, g2), "a surface with a key this build lacks");
    assert.ok(!sameFingerprint({ ...g2, firstSurface: { ...g2.firstSurface, scaledValue: 850 } }, g2), "a surface at another level");
    assert.ok(!sameFingerprint({ ...g2, statistics: [{ ...g2.statistics[0], increment: 1 }] }, g2), "a step of another increment");
    assert.ok(!sameFingerprint({ ...g2, statistics: [] }, g2), "a list of another length");
    assert.ok(!sameFingerprint({ ...g2, firstSurface: [100] }, g2), "a list where an object is");
    assert.ok(!sameFingerprint({ ...g2, firstSurface: null }, g2), "null where an object is");
  });

  test("a manual window the renderer does not draw is shared as auto (#2153)", () => {
    const bounds = (latMin: string, latMax: string, lonMin: string, lonMax: string) =>
      viewSpecOf({ version: 1, camera: { mode: "manual", latMin, latMax, lonMin, lonMax } }, null).camera?.mode;
    assert.strictEqual(bounds("-10", "60", "170", "190"), "manual", "a box it draws");
    assert.strictEqual(bounds("60", "-10", "170", "190"), "auto", "south above north");
    assert.strictEqual(bounds("20", "20", "170", "190"), "auto", "no height");
    assert.strictEqual(bounds("-10", "60", "190", "170"), "manual", "west past east crosses the date line (#2695)");
    assert.strictEqual(bounds("-10", "60", "170", "-190"), "auto", "a whole turn west of the west edge");
    assert.strictEqual(bounds("-10", "60", "170", "170"), "auto", "no width");
    assert.strictEqual(bounds("-10", "", "170", "190"), "auto", "an edge left empty");
    assert.strictEqual(bounds("-10", "abc", "170", "190"), "auto", "an edge that is no number");
    // The edges typed are kept, for the page to show again.
    const spec = viewSpecOf({ version: 1, camera: { mode: "manual", latMin: "60", latMax: "-10", lonMin: "170", lonMax: "190" } }, null);
    assert.deepStrictEqual(spec.camera, { mode: "auto", latMin: 60, latMax: -10, lonMin: 170, lonMax: 190 });
  });

  test("a Bounds latitude past a pole is left out of the view, which would refuse it (#2810)", () => {
    const camera = (mode: "manual" | "auto", latMin: string, latMax: string) =>
      viewSpecOf({ version: 1, camera: { mode, latMin, latMax, lonMin: "10", lonMax: "60" } }, null).camera;
    for (const mode of ["manual", "auto"] as const) {
      assert.deepStrictEqual(camera(mode, "-30", "95"), { mode: "auto", latMin: -30, latMax: null, lonMin: 10, lonMax: 60 }, `${mode}: 95`);
      assert.deepStrictEqual(camera(mode, "-90.0001", "30"), { mode: "auto", latMin: null, latMax: 30, lonMin: 10, lonMax: 60 }, `${mode}: -90.0001`);
    }
    assert.deepStrictEqual(camera("manual", "-90", "90"), { mode: "manual", latMin: -90, latMax: 90, lonMin: 10, lonMax: 60 }, "a pole is drawn");
    assert.deepStrictEqual(camera("auto", "-90", "90"), { mode: "auto", latMin: -90, latMax: 90, lonMin: 10, lonMax: 60 }, "and kept on Auto");
  });

  test("a manual window across the date line is shared as the box drawn (#2695)", () => {
    const spec = viewSpecOf({ version: 1, camera: { mode: "manual", latMin: "-30", latMax: "30", lonMin: "179", lonMax: "-179.5" } }, null);
    assert.deepStrictEqual(spec.camera, { mode: "manual", latMin: -30, latMax: 30, lonMin: 179, lonMax: 180.5 });
  });

  test("a required field stated as null names no message, but for a template the reader does not parse (#1528)", () => {
    const g2: Record<string, unknown> = {
      edition: "grib2",
      discipline: 0,
      parameterCategory: 1,
      parameterNumber: 1,
      firstSurface: { surfaceType: 100, scaleFactor: 0, scaledValue: 200 },
      secondSurface: { surfaceType: 255, scaleFactor: 0, scaledValue: 0 },
      referenceTime: "2026-09-04T00:00:00Z",
      forecastTimeUnit: 1,
      forecastTime: 0,
      productOctets: null,
    };
    const asNull = (base: Record<string, unknown>, keys: readonly string[]) =>
      Object.fromEntries(Object.entries(base).map(([k, v]) => [k, keys.includes(k) ? null : v]));
    const selection = (identity: Record<string, unknown>) =>
      viewSpecOf({ version: 1, selection: { kind: "message", index: 0, key: identity } }, null).selection;
    assert.ok(selection(g2), "every field stated");
    for (const k of IDENTITY_KEYS.grib2) {
      const one = asNull(g2, [k]);
      assert.strictEqual(selection(one), undefined, `${k} null`);
      assert.ok(!sameFingerprint(one, one), `${k} null matches nothing, itself included`);
    }
    assert.strictEqual(selection(asNull(g2, IDENTITY_KEYS.grib2)), undefined, "all null");
    // An unparsed template: the six it cannot read are null together, and
    // its octets say them.
    const unread = IDENTITY_KEYS.grib2.filter((k) => k !== "discipline" && k !== "referenceTime");
    const unparsed = { ...asNull(g2, unread), productOctets: "0a0b0c" };
    assert.ok(selection(unparsed));
    assert.ok(sameFingerprint(unparsed, unparsed));
    assert.strictEqual(selection({ ...unparsed, productOctets: null }), undefined, "no octets");
    assert.strictEqual(selection({ ...unparsed, productOctets: "" }), undefined, "empty octets");
    assert.strictEqual(selection({ ...unparsed, forecastTime: 0 }), undefined, "five of the six");
    assert.strictEqual(selection({ ...unparsed, referenceTime: null }), undefined, "and the time");
    const g1: Record<string, unknown> = Object.fromEntries(IDENTITY_KEYS.grib1.map((k) => [k, 1]));
    g1.edition = "grib1";
    assert.ok(selection(g1));
    assert.strictEqual(selection({ ...g1, parameter: null, productOctets: "0a" }), undefined, "GRIB1 has no such template");
  });

  test("the required fields are Rust's IDENTITY_KEYS", () => {
    const rust = fs.readFileSync(path.join(REPO, "crates/fieldglass/src/view.rs"), "utf8");
    const block = rust.slice(rust.indexOf("pub const IDENTITY_KEYS"));
    for (const edition of ["grib1", "grib2"] as const) {
      const start = block.indexOf(`"${edition}",`);
      const list = block.slice(start + edition.length + 3, block.indexOf("]", start));
      const keys = [...list.matchAll(/"([A-Za-z0-9]+)"/g)].map((m) => m[1]);
      assert.deepStrictEqual(keys, [...IDENTITY_KEYS[edition]], edition);
    }
  });

  test("a variable selection needs its name, both axes and whole indices", () => {
    const ok = { kind: "variable", variable: "t", y: "lat", x: "lon", indices: { time: 1 } };
    assert.deepStrictEqual(readSelection(ok), ok);
    for (const bad of [
      { ...ok, variable: 3 },
      { ...ok, y: undefined },
      { ...ok, indices: [1] },
      { ...ok, indices: { time: -1 } },
      { ...ok, indices: { time: 0.5 } },
    ]) {
      assert.strictEqual(readSelection(bad), undefined, JSON.stringify(bad));
    }
  });

  test("a slice is saved by dimension name and read back to the same positions", () => {
    const spec = { yDim: 2, xDim: 3, sliceIndices: [3, 1, 0, 0] };
    const sel = sliceSelection(T, spec);
    assert.deepStrictEqual(sel, { kind: "variable", variable: "t", y: "lat", x: "lon", indices: { time: 3, level: 1, lat: 0, lon: 0 } });
    assert.deepStrictEqual(sliceFromSelection(T, sel!), spec);
  });

  test("the same names find the slice when the file orders its dimensions differently", () => {
    const sel = sliceSelection(T, { yDim: 2, xDim: 3, sliceIndices: [3, 1, 0, 0] })!;
    const reordered: RecordVariable = { index: 0, name: "t", dims: [{ name: "level" }, { name: "time" }, { name: "lon" }, { name: "lat" }] };
    assert.deepStrictEqual(sliceFromSelection(reordered, sel), { yDim: 3, xDim: 2, sliceIndices: [1, 3, 0, 0] });
  });

  test("a generated name skips one a dimension already has, as Rust's Selection does (#1075)", () => {
    const named = (...names: string[]): RecordVariable => ({ index: 0, name: "v", dims: names.map((name) => ({ name })) });
    assert.deepStrictEqual(dimensionKeys(named("d", "d", "d#2", "y", "x")), ["d", "d#3", "d#2", "y", "x"]);
    assert.deepStrictEqual(dimensionKeys(named("d#2", "d", "d", "d#3", "d")), ["d#2", "d", "d#4", "d#3", "d#5"]);
    // So each position keeps its own index through a saved view.
    const v = named("d", "d", "d#2", "y", "x");
    const spec = { yDim: 3, xDim: 4, sliceIndices: [1, 2, 3, 0, 0] };
    assert.deepStrictEqual(sliceFromSelection(v, sliceSelection(v, spec)!), spec);
  });

  test("a dimension used twice is named by its use, so a (x, x) map keeps both axes", () => {
    const cov: RecordVariable = { index: 0, name: "cov", dims: [{ name: "t" }, { name: "x" }, { name: "x" }] };
    assert.deepStrictEqual(dimensionKeys(cov), ["t", "x", "x#2"]);
    const spec = { yDim: 1, xDim: 2, sliceIndices: [4, 0, 0] };
    const sel = sliceSelection(cov, spec)!;
    assert.deepStrictEqual(sel, { kind: "variable", variable: "cov", y: "x", x: "x#2", indices: { t: 4, x: 0, "x#2": 0 } });
    assert.deepStrictEqual(sliceFromSelection(cov, sel), spec);
  });

  test("a dimension named __proto__ is kept as a name like any other", () => {
    const odd: RecordVariable = { index: 0, name: "v", dims: [{ name: "__proto__" }, { name: "y" }, { name: "x" }] };
    const spec = { yDim: 1, xDim: 2, sliceIndices: [5, 0, 0] };
    const sel = sliceSelection(odd, spec)!;
    const wire = JSON.parse(JSON.stringify(sel));
    assert.strictEqual(wire.indices.__proto__, 5, "written as a key");
    const back = readSelection(wire)!;
    assert.deepStrictEqual(sliceFromSelection(odd, back), spec, "and read back as one");
  });

  test("a selection is not read onto another variable, an axis it lacks, or one axis twice", () => {
    const sel = sliceSelection(T, { yDim: 2, xDim: 3, sliceIndices: [0, 0, 0, 0] })!;
    assert.strictEqual(sliceFromSelection({ ...T, name: "u" }, sel), null, "another variable");
    assert.strictEqual(sliceFromSelection({ ...T, dims: [{ name: "time" }, { name: "lat" }, { name: "lon2" }] }, sel), null, "no lon");
    assert.strictEqual(sliceFromSelection(T, { ...sel, x: "lat" } as typeof sel), null, "one axis twice");
    assert.strictEqual(sliceFromSelection(T, { kind: "message", index: 0, key: null }), null, "a message");
  });

  test("a dimension the selection does not name is held at 0", () => {
    const sel = { kind: "variable" as const, variable: "t", y: "lat", x: "lon", indices: { time: 2 } };
    assert.deepStrictEqual(sliceFromSelection(T, sel), { yDim: 2, xDim: 3, sliceIndices: [2, 0, 0, 0] });
  });

  test("a slice that does not fit its variable has no selection", () => {
    assert.strictEqual(sliceSelection(T, { yDim: 2, xDim: 2, sliceIndices: [0, 0, 0, 0] }), null, "one axis twice");
    assert.strictEqual(sliceSelection(T, { yDim: 2, xDim: 9, sliceIndices: [0, 0, 0, 0] }), null, "no such axis");
    assert.strictEqual(sliceSelection(T, { yDim: 2, xDim: 3, sliceIndices: [0, 0] }), null, "too few indices");
    assert.strictEqual(sliceSelection(T, { yDim: 2, xDim: 3, sliceIndices: [0, -1, 0, 0] }), null, "a negative index");
  });

  test("another panel starts from everything but this page's own part", () => {
    const rec = full();
    const shared = shareableView(rec);
    assert.ok(!("page" in shared));
    assert.deepStrictEqual({ ...shared, page: rec.page }, rec);
    assert.ok(rec.page, "the page's own record is left as it was");
  });

  test("a state saved before #1065 is read into the groups, its slice by name", () => {
    const legacy = {
      projection: "mollweide",
      centerLon: "10",
      resampling: "bilinear",
      colormap: "turbo",
      reverseColormap: true,
      scaleLog: false,
      compareOp: "sub",
      compareFieldB: "1",
      // As the page kept an identity before #1065: its JSON.
      compareKeyB: JSON.stringify({ edition: "grib2", parameter: 1 }),
      compareIndices: [0, 0, 0, 0],
      flipY: true,
      rangeMode: "manual",
      rangeMin: "250",
      rangeMax: "300",
      rangeShown: { min: "250", max: "300" },
      rangeFilled: { min: false, max: true },
      boundsMode: "auto",
      boundsShown: { "lat-min": "" },
      boundsFilled: { "lat-min": false },
      layers: { coastline: { on: true, width: "2" } },
      graticuleSpacing: "15",
      contours: true,
      contourInterval: "5",
      contoursOnly: false,
      vectors: false,
      vectorFieldV: "4",
      zonal: false,
      linePlot: true,
      animateDim: "time",
      animSpeed: "2",
      animLoop: true,
      lineAxis: "level",
      pausedRange: [1, 2],
      pausedPage: 0,
      slice: { variableIndex: 7, yDim: 2, xDim: 3, sliceIndices: [3, 1, 0, 0] },
      sliceName: "t",
      drawer: { open: false, closed: [], last: null },
      inventory: { open: true, closed: ["attributes"], scroll: 12 },
    };
    const read = readViewRecord(legacy, [T]);
    assert.strictEqual(read.status, "read");
    const rec = (read as { record: ViewRecord }).record;
    assert.deepStrictEqual(rec, {
      version: 1,
      selection: { kind: "variable", variable: "t", y: "lat", x: "lon", indices: { time: 3, level: 1, lat: 0, lon: 0 } },
      colormap: { name: "turbo", reverse: true },
      scale: { log: false },
      range: { mode: "manual", min: "250", max: "300", shown: { min: "250", max: "300" }, filled: { min: false, max: true } },
      projection: { target: "mollweide", centerLon: "10", resampling: "bilinear", flipY: true },
      camera: { mode: "auto", shown: { "lat-min": "" }, filled: { "lat-min": false } },
      overlays: {
        layers: { coastline: { on: true, width: "2" } },
        graticuleSpacing: "15",
        contours: { on: true, interval: "5", only: false },
        vectors: { on: false, v: "4" },
      },
      compare: { op: "sub", fieldB: "1", keyB: { edition: "grib2", parameter: 1 }, indicesB: [0, 0, 0, 0] },
      animation: { dim: "time", speed: "2", loop: true },
      plots: { zonal: false, line: true, lineAxis: "level" },
      page: {
        drawer: { open: false, closed: [], last: null },
        inventory: { open: true, closed: ["attributes"], scroll: 12 },
        pausedRange: [1, 2],
        pausedPage: 0,
      },
    });
  });

  test("an old state's slice is found by index when it saved no name, and left out with no variables to name it", () => {
    const legacy = { slice: { variableIndex: 2, yDim: 2, xDim: 3, sliceIndices: [0, 0, 0, 0] } };
    const byIndex = readViewRecord(legacy, [T]) as { record: ViewRecord };
    assert.strictEqual(byIndex.record.selection?.kind, "variable");
    const none = readViewRecord(legacy) as { record: ViewRecord };
    assert.strictEqual(none.record.selection, undefined);
  });

  test("an old state holding only the drawer reads as only the page's own part", () => {
    const read = readViewRecord({ drawer: { open: false, closed: [], last: null } }) as { record: ViewRecord };
    assert.deepStrictEqual(read.record, { version: 1, page: { drawer: { open: false, closed: [], last: null } } });
  });
});

/** The repository's root, from `out/test/unit`. */
const REPO = path.resolve(__dirname, "../../../..");
const VIEWS = path.join(REPO, "crates/fieldglass/tests/fixtures/views");

suite("A saved record as a ViewSpec (#1528)", () => {
  const G2 = JSON.parse(fs.readFileSync(path.join(VIEWS, "message.fgview.json"), "utf8")).selection.identity;

  test("every group moves to the ViewSpec typed, flipY as orientation and log as scaleMode", () => {
    const rec = full();
    const spec = viewSpecOf(rec, "0.7.0", [T]);
    assert.deepStrictEqual(spec, {
      version: VIEW_SPEC_VERSION,
      fieldglass: "0.7.0",
      source: { kind: "file", uri: "file:///data/t.nc" },
      selection: { kind: "variable", variable: "t", y: "lat", x: "lon", indices: { time: 3, level: 1, lat: 0, lon: 0 } },
      colormap: { name: "turbo", reverse: true },
      scaleMode: "linear",
      range: { mode: "manual", min: 250.5, max: 300 },
      // A world target reads the world meridian, which this record left empty;
      // the polar one it kept is not this target's.
      projection: { target: "mollweide", preset: null, centerLat: null, centerLon: null, resampling: "bilinear", orientation: "north_up" },
      camera: { mode: "manual", latMin: -10, latMax: 60, lonMin: 170, lonMax: 190 },
      overlays: {
        layers: { coastlines: { on: true, color: "#ff0000", width: 2 } },
        graticuleSpacing: 15,
        contours: { on: true, color: null, width: null, interval: 5, only: false },
        // V's identity names no message (it lacks the required fields), so
        // V is left out rather than written as a selection a reader refuses.
        arrows: { on: false, u: null, v: null, picked: false, spacing: 20, color: null, width: null },
      },
      // Field B's identity names none either; on this slice panel it is the
      // same variable at its held indices.
      compare: { op: "sub", fieldB: { kind: "variable", variable: "t", y: "lat", x: "lon", indices: { time: 0, level: 0, lat: 0, lon: 0 } } },
      animation: { dim: "time", speed: 2, loop: true },
      plots: { zonal: false, line: true, lineAxis: "level" },
    });
    // The other way of each flag.
    const flipped = viewSpecOf({ ...rec, scale: { log: true }, projection: { flipY: true } }, null);
    assert.strictEqual(flipped.scaleMode, "log10");
    assert.strictEqual(flipped.projection?.orientation, "flipped");
    assert.ok(!("page" in spec), "the page's own part stays with the page");
    // A color the page set from the theme is not the user's, and follows the
    // theme wherever the view is opened.
    const themed = viewSpecOf({ version: 1, overlays: { layers: { borders: { on: true, color: "#123456", colorUserSet: false } } } }, null);
    assert.deepStrictEqual(themed.overlays?.layers, { borders: { on: true, color: null, width: null } });
  });

  test("a legacy state migrates through the record", () => {
    const read = readViewRecord({ flipY: true, scaleLog: true, projection: "polar_stereographic", polarPreset: "south", centralMeridian: "-45", worldMeridian: "99" }) as { record: ViewRecord };
    const spec = viewSpecOf(read.record, null);
    assert.strictEqual(spec.scaleMode, "log10");
    assert.deepStrictEqual(spec.projection, { target: "polar_stereographic", preset: "south", centerLat: null, centerLon: -45, resampling: null, orientation: "flipped" });
  });

  test("text that is no number is null, and a message with no identity is left out", () => {
    const spec = viewSpecOf({ version: 1, selection: { kind: "message", index: 2, key: null }, range: { mode: "manual", min: "", max: "abc" } }, null);
    assert.strictEqual(spec.selection, undefined);
    assert.deepStrictEqual(spec.range, { mode: "manual", min: null, max: null });
    // Only a decimal number: `Number` would read these as others.
    for (const text of ["0x10", "0b1", "0o7", "Infinity", "1_000", "1,5", "."]) {
      const r = viewSpecOf({ version: 1, range: { mode: "manual", min: text, max: " -2.5e3 " } }, null).range;
      assert.deepStrictEqual(r, { mode: "manual", min: null, max: -2500 }, text);
    }
    for (const [text, n] of [["10", 10], ["+.5", 0.5], ["3.", 3], ["1E-2", 0.01]] as const) {
      assert.strictEqual(viewSpecOf({ version: 1, range: { mode: "manual", min: text } }, null).range?.min, n, text);
    }
  });

  test("a slice panel's Field B is the same variable at its held indices, by name", () => {
    const rec: ViewRecord = { version: 1, selection: { kind: "variable", variable: "t", y: "lat", x: "lon", indices: { time: 0, level: 0, lat: 0, lon: 0 } }, compare: { op: "a_minus_b", indicesB: [5, 2, 0, 0] } };
    const spec = viewSpecOf(rec, null, [T]);
    assert.deepStrictEqual(spec.compare, { op: "a_minus_b", fieldB: { kind: "variable", variable: "t", y: "lat", x: "lon", indices: { time: 5, level: 2, lat: 0, lon: 0 } } });
    assert.deepStrictEqual(recordOfView(spec, [T]).compare, { op: "a_minus_b", indicesB: [5, 2, 0, 0] });
  });

  test("a ViewSpec moves back to the record the page restores, and round-trips", () => {
    const rec: ViewRecord = {
      version: 1,
      source: { kind: "file", uri: "file:///g.grib2" },
      selection: { kind: "message", index: 3, key: G2 },
      colormap: { name: "viridis", reverse: false },
      scale: { log: true },
      range: { mode: "auto" },
      projection: { target: "orthographic", centerLat: "45", centerLon: "-100", resampling: "nearest", flipY: true },
      camera: { mode: "auto" },
      overlays: {
        layers: { coastline: { on: true, color: "#00ff00", colorUserSet: true, width: "1.5" }, borders: { on: false, colorUserSet: false } },
        graticuleSpacing: "10",
        contours: { on: false, colorUserSet: false, only: false },
        vectors: { on: true, v: "4", vKey: G2, colorUserSet: false },
      },
      compare: { op: "a_minus_b", fieldB: "1", keyB: G2 },
      animation: { loop: false },
      plots: { zonal: true, line: false },
    };
    const spec = viewSpecOf(rec, "0.7.0");
    assert.deepStrictEqual(recordOfView(spec), rec);
    // Through JSON, as a file holds it.
    assert.deepStrictEqual(recordOfView(JSON.parse(JSON.stringify(spec))), rec);
  });

  test("the arrows' U and V are named as messages, with whether the user picked them (#1048)", () => {
    const U = { ...G2, parameterCategory: 2, parameterNumber: 2 };
    const V = { ...G2, parameterCategory: 2, parameterNumber: 3 };
    const rec: ViewRecord = {
      version: 1,
      selection: { kind: "message", index: 0, key: G2 },
      overlays: { vectors: { on: true, u: "1", uKey: U, picked: true, v: "2", vKey: V, colorUserSet: false } },
    };
    const spec = viewSpecOf(rec, "0.7.0");
    assert.deepStrictEqual(spec.overlays?.arrows, {
      on: true,
      u: { kind: "message", index: 1, identity: U },
      v: { kind: "message", index: 2, identity: V },
      picked: true,
      spacing: null,
      color: null,
      width: null,
    });
    assert.deepStrictEqual(recordOfView(JSON.parse(JSON.stringify(spec))), rec);
    // A pair the page started on itself is not picked, and says so.
    const started = viewSpecOf({ ...rec, overlays: { vectors: { ...rec.overlays!.vectors, picked: false } } }, null);
    assert.strictEqual(started.overlays?.arrows?.picked, false);
    assert.strictEqual(recordOfView(started).overlays?.vectors?.picked, undefined);
    // A view from before U could be picked names only V: the record has no
    // U, so the page draws the map's own message as u, as it did.
    const older = recordOfView({ overlays: { arrows: { on: true, v: { kind: "message", index: 2, identity: V } } } });
    assert.deepStrictEqual(older.overlays?.vectors, { on: true, v: "2", vKey: V, colorUserSet: false });
  });

  test("a slice panel's U and V are their variables at the map's slice, by name (#1048)", () => {
    const U10: RecordVariable = { index: 5, name: "u10", dims: [{ name: "time" }, { name: "lat" }, { name: "lon" }] };
    const V10: RecordVariable = { index: 6, name: "v10", dims: [{ name: "time" }, { name: "level" }, { name: "lat" }, { name: "lon" }] };
    const rec: ViewRecord = {
      version: 1,
      selection: { kind: "variable", variable: "t", y: "lat", x: "lon", indices: { time: 3, level: 1, lat: 0, lon: 0 } },
      overlays: { vectors: { on: true, u: "5", uKey: { variable: "u10" }, v: "6", vKey: { variable: "v10" }, colorUserSet: false } },
    };
    const spec = viewSpecOf(rec, null, [T, U10, V10]);
    // Held where the map is, whole, though u10 has no level: a reader
    // refuses a component held anywhere else.
    assert.deepStrictEqual(spec.overlays?.arrows?.u, { kind: "variable", variable: "u10", y: "lat", x: "lon", indices: { time: 3, level: 1, lat: 0, lon: 0 } });
    assert.deepStrictEqual(spec.overlays?.arrows?.v, { kind: "variable", variable: "v10", y: "lat", x: "lon", indices: { time: 3, level: 1, lat: 0, lon: 0 } });
    assert.deepStrictEqual(recordOfView(spec, [T, U10, V10]), rec);
    // Opened against a file that numbers them otherwise, the names hold and
    // the page finds them by name; against one without them, by name alone.
    const moved = recordOfView(spec, [T, { ...U10, index: 1 }, { ...V10, index: 0 }]).overlays?.vectors;
    assert.deepStrictEqual([moved?.u, moved?.uKey, moved?.v, moved?.vKey], ["1", { variable: "u10" }, "0", { variable: "v10" }]);
    const gone = recordOfView(spec, [T]).overlays?.vectors;
    assert.deepStrictEqual([gone?.u, gone?.uKey], ["", { variable: "u10" }]);
  });

  test("the arrows documents read into the page's record (#1048)", () => {
    const grib = recordOfView(JSON.parse(fs.readFileSync(path.join(VIEWS, "arrows.fgview.json"), "utf8")));
    assert.strictEqual(grib.overlays?.vectors?.u, "1");
    assert.strictEqual(grib.overlays?.vectors?.uKey?.parameterNumber, 2);
    assert.strictEqual(grib.overlays?.vectors?.picked, true);
    const slice = recordOfView(JSON.parse(fs.readFileSync(path.join(VIEWS, "slice_arrows.fgview.json"), "utf8")));
    assert.deepStrictEqual(slice.overlays?.vectors?.uKey, { variable: "u10" });
    assert.deepStrictEqual(slice.overlays?.vectors?.vKey, { variable: "v10" });
    assert.strictEqual(slice.overlays?.vectors?.picked, undefined);
  });

  test("the view names coastlines and arrows as the theme does, and the page by its own ids (#2149)", () => {
    // A panel 0.6.2 saved: its controls' own keys, the coastline by the
    // page's id and the arrows as `vectors`.
    const read = readViewRecord({ layers: { coastline: { on: true, color: "#ff0000", colorUserSet: true, width: "2" } }, vectors: true, vectorSpacing: "30" });
    const rec = (read as { record: ViewRecord }).record;
    assert.deepStrictEqual(rec.overlays?.layers, { coastline: { on: true, color: "#ff0000", colorUserSet: true, width: "2" } });
    assert.deepStrictEqual(rec.overlays?.vectors, { on: true, spacing: "30" });
    // The view it is shared as says `coastlines` and `arrows`.
    const spec = viewSpecOf(rec, null);
    assert.deepStrictEqual(spec.overlays?.layers, { coastlines: { on: true, color: "#ff0000", width: 2 } });
    assert.deepStrictEqual(spec.overlays?.arrows, { on: true, u: null, v: null, picked: false, spacing: 30, color: null, width: null });
    assert.ok(!("vectors" in (spec.overlays as object)), "no `vectors` key in a view");
    // And back: the page's ids, so its controls find them.
    const back = recordOfView(JSON.parse(JSON.stringify(spec)));
    assert.deepStrictEqual(back.overlays?.layers, rec.overlays?.layers);
    assert.deepStrictEqual(back.overlays?.vectors, { on: true, spacing: "30", colorUserSet: false });
    // The committed document says `coastlines`, which the page restores as
    // its coastline.
    const doc = recordOfView(JSON.parse(fs.readFileSync(path.join(VIEWS, "message.fgview.json"), "utf8")));
    assert.strictEqual(doc.overlays?.layers?.coastline?.on, true);
    assert.strictEqual(doc.overlays?.layers?.coastline?.color, "#ff8800");
    // A view that names the page's id is not of this format, and asks for
    // nothing; every other name passes as it is.
    const odd = recordOfView({ overlays: { layers: { coastline: { on: true }, borders: { on: true }, glaciers: { on: true } } } });
    assert.deepStrictEqual(Object.keys(odd.overlays?.layers ?? {}), ["borders", "glaciers"]);
  });

  test("the reader's own documents restore: the center lands on the field its target reads", () => {
    const doc = JSON.parse(fs.readFileSync(path.join(VIEWS, "message.fgview.json"), "utf8"));
    const rec = recordOfView(doc);
    assert.strictEqual(rec.selection?.kind, "message");
    const world = recordOfView({ projection: { target: "robinson", centerLon: 150 } });
    assert.deepStrictEqual(world.projection, { target: "robinson", worldMeridian: "150" });
    const polar = recordOfView({ projection: { target: "polar_stereographic", preset: "north", centerLon: 10 } });
    assert.deepStrictEqual(polar.projection, { target: "polar_stereographic", polarPreset: "north", centralMeridian: "10" });
  });
});

// The view a page with none of its own starts from: the user's settings
// (#1062), as a saved view the page restores.
suite("Default view from the settings (#1062)", () => {
  const off = { projection: "source", coastlines: false, borders: false, graticule: false };

  test("is nothing when every setting is the page's own default", () => {
    assert.strictEqual(defaultsRecord(null), null);
    assert.strictEqual(defaultsRecord(off), null);
  });

  test("names the projection and the overlays turned on, and nothing else", () => {
    assert.deepStrictEqual(defaultsRecord({ ...off, projection: "mollweide" }), {
      version: VIEW_RECORD_VERSION,
      projection: { target: "mollweide" },
    });
    assert.deepStrictEqual(defaultsRecord({ ...off, coastlines: true, graticule: true }), {
      version: VIEW_RECORD_VERSION,
      overlays: { layers: { coastline: { on: true }, graticule: { on: true } } },
    });
    assert.deepStrictEqual(defaultsRecord({ ...off, borders: true }), {
      version: VIEW_RECORD_VERSION,
      overlays: { layers: { borders: { on: true } } },
    });
  });

  test("reads back as the record the page restores", () => {
    const record = defaultsRecord({ projection: "robinson", coastlines: true, borders: true, graticule: false });
    assert.deepStrictEqual(readViewRecord(record), { status: "read", record });
  });
});
