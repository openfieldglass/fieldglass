// The addon's `*Async` methods (#1085), through the real built `.node`.
//
// Each long call has a twin that takes its arguments and then
// `{ signal }`, runs as a napi AsyncTask on a libuv pool thread, and resolves
// to what the synchronous call returns. The host's thread keeps running while
// one works; a signal already aborted rejects at once with its reason and
// starts nothing; an abort while it runs stops the work at its next row and
// rejects with the reason; a refusal rejects with the error the synchronous
// call throws.
//
// No `vscode`: this file also runs under plain mocha against `bin/`
// (`npx mocha --ui tdd out/test/suite/async-variants.test.js`).

import * as assert from "assert";
import { execFile } from "child_process";
import { getEventListeners } from "events";
import * as fs from "fs";
import * as path from "path";

import type { CombinedLines, FieldglassNative, Handle, RenderOptions, VectorPair } from "../../native";
import { nativeModulePath } from "../../native-path";

const EXTENSION = path.join(__dirname, "..", "..", "..");
const fixture = (name: string) => fs.readFileSync(path.join(EXTENSION, "src", "test", "fixtures", name));
const BUFR = (name: string) =>
  fs.readFileSync(path.join(EXTENSION, "..", "crates", "fieldglass-bufr", "tests", "fixtures", name));
const SYNOP_PATH = () => path.join(EXTENSION, "..", "crates", "fieldglass-bufr", "tests", "fixtures", "synop_compressed.bufr");
/** How many times over the compressed SYNOP fixture makes 104,000 reports. */
const COPIES = 8000;
/** 104,000 station reports: the compressed SYNOP fixture 8,000 times over. */
const MANY_STATIONS = () => Buffer.concat(Array.from({ length: COPIES }, () => BUFR("synop_compressed.bufr")));
const TEMPERATURE = { descriptor: 12101, rank: 1 };
const NBM_PATH = () => path.join(EXTENSION, "..", "crates", "fieldglass", "tests", "fixtures", "nbm_core_co_apcp.grib2");
const NBM = () => fs.readFileSync(NBM_PATH());
/** ECMWF AIFS cloud cover, 1,038,240 points in CCSDS packing: a field whose validation decodes its values. */
const GRIB2 = (name: string) =>
  fs.readFileSync(path.join(EXTENSION, "..", "crates", "fieldglass-grib2", "tests", "fixtures", name));
const CCSDS = () =>
  fs.readFileSync(path.join(EXTENSION, "..", "crates", "fieldglass", "tests", "fixtures", "ecmwf_aifs_single_0p25_mcc.grib2"));

/** The whole NBM field reprojected onto a world map: about a second. */
const SLOW: RenderOptions = { projection: "mollweide", resampling: "bilinear", orientation: "north_up" } as RenderOptions;
const QUICK: RenderOptions = { projection: "source", resampling: "nearest", orientation: "north_up" } as RenderOptions;

function addon(): FieldglassNative {
  // The path is built from a closed set of platform and arch tokens.
  // eslint-disable-next-line @typescript-eslint/no-require-imports, security/detect-non-literal-require
  return require(nativeModulePath()) as FieldglassNative;
}

/** How a promise ended, without throwing. */
async function outcome<T>(p: Promise<T>): Promise<{ value?: T; err?: unknown }> {
  try {
    return { value: await p };
  } catch (err) {
    return { err };
  }
}

/** What `call` throws. */
function thrown(call: () => unknown): Error & Record<string, unknown> {
  try {
    call();
  } catch (e) {
    return e as Error & Record<string, unknown>;
  }
  return assert.fail("the synchronous call throws");
}

/** What a host's thread ran while a call was pending, as `TURNS_CHILD`
 *  prints it for one call. */
interface Turns {
  turns: number;
  longestGapMs: number;
  tookMs: number;
}

/** The log line for a synchronous call and its `*Async` twin. */
function turnsLine(what: string, sync: Turns, off: Turns): string {
  return (
    `[#1085] ${what}: sync ${sync.tookMs.toFixed(0)} ms, ${sync.turns} timer turns, host held ${sync.longestGapMs.toFixed(0)} ms; ` +
    `async ${off.tookMs.toFixed(0)} ms, ${off.turns} timer turns, longest host gap ${off.longestGapMs.toFixed(0)} ms`
  );
}

/** Assert that `off`, the `*Async` twin, held the thread for less than half
 *  of what its synchronous call did. A turn alone passes a twin that does
 *  most of its work on the thread and yields once; this bounds how long it
 *  may hold it. The bound is relative, and the child shares its thread
 *  with nothing but the call. Measured there in 20 runs at a load average
 *  of 4 to 32, the twin's longest gap was at most 15% of the synchronous
 *  call's hold for decode (18 ms against 116 ms or more), 1.5% for render
 *  and 0.5% for the reports. Review saw decode at 21 ms against 124 ms
 *  (17%). So decode, the closest, has about three times the margin, and a
 *  twin that does its work on the thread and yields once fails (#2363). */
function heldLessThanHalf(sync: Turns, off: Turns, line: string): void {
  assert.ok(off.longestGapMs < sync.longestGapMs / 2, `the twin held the thread over half as long as the synchronous call: ${line}`);
}

const coded = (code: string) => (e: unknown) => (e as { code?: unknown }).code === code;

/** The re-entry cases of #2325, run in a child process by `reentry`: each
 *  prints what its calls settled with as JSON. */
const REENTRY_CHILD = String.raw`
const fs = require("fs");
const native = require(process.env.FG_ADDON);
const handle = native.open(fs.readFileSync(process.env.FG_FIXTURE));
const settle = (p) => p.then((value) => ({ value }), (err) => ({ err }));
const told = (s) => (s === undefined ? "none" : s.err !== undefined ? String(s.err) : s.value.values.length);
/** A signal of the caller's own whose aborted getter runs once(), the
 *  first time it is read after armed(). */
function duck(once) {
  let armed = false;
  const signal = {
    get aborted() {
      if (armed) {
        armed = false;
        once();
      }
      return false;
    },
    addEventListener() {},
    removeEventListener() {},
  };
  return { signal, arm: () => (armed = true) };
}
const cases = {
  // abortCalls reads the getter; the getter makes another call on the handle.
  async "getter starts a call"() {
    let inner;
    const { signal, arm } = duck(() => (inner = handle.decodeAsync(0)));
    const call = handle.decodeAsync(0, null, { signal });
    arm();
    handle.abortCalls("stop");
    return { outer: told(await settle(call)), inner: told(inner && (await settle(inner))) };
  },
  // abortCalls reads the getter; the getter calls abortCalls.
  async "getter calls abortCalls"() {
    const { signal, arm } = duck(() => handle.abortCalls("inner"));
    const call = handle.decodeAsync(0, null, { signal });
    arm();
    handle.abortCalls("stop");
    return { outer: told(await settle(call)) };
  },
  // Three calls; the first one's getter calls abortCalls while abortCalls
  // runs: the first abortCalls's reason stands on every call.
  async "getter calls abortCalls, three calls"() {
    const { signal, arm } = duck(() => handle.abortCalls("B"));
    const calls = [handle.decodeAsync(0, null, { signal }), handle.decodeAsync(0), handle.decodeAsync(0)];
    arm();
    handle.abortCalls("A");
    return { outer: (await Promise.all(calls.map(settle))).map(told).join(",") };
  },
  // The call reads the reason of the signal abortCalls made, from a global
  // AbortSignal of the caller's; its getter calls abortCalls and makes a call.
  async "reason getter calls abortCalls"() {
    const real = AbortSignal.abort;
    let armed = true;
    let inner;
    AbortSignal.abort = (reason) => ({
      aborted: true,
      get reason() {
        if (armed) {
          armed = false;
          handle.abortCalls("again");
          inner = handle.decodeAsync(0);
        }
        return reason;
      },
    });
    const call = handle.decodeAsync(0);
    handle.abortCalls("stop");
    AbortSignal.abort = real;
    return { outer: told(await settle(call)), inner: told(inner && (await settle(inner))) };
  },
};
cases[process.env.FG_CASE]()
  .then(async (seen) => {
    seen.after = told(await settle(handle.decodeAsync(0)));
    process.stdout.write(JSON.stringify(seen));
  })
  .catch((e) => {
    process.stderr.write(String(e && e.stack));
    process.exitCode = 1;
  });
`;

/** A synchronous call and its `*Async` twin on the addon, run by `hostTurns`
 *  in a child process, each under a probe of the host's thread. The probe
 *  counts the turns of a 1 ms timer, set before the call is made and set
 *  again by each turn, that ran before the call settled. A call that holds
 *  the thread to its end lets none run: its promise settles before any
 *  timer can fire. So one turn is an event the host serviced while the call
 *  ran, observed before it settled, and proves the thread was free (#2363).
 *  The longest gap between turns is bounded by `heldLessThanHalf`; the
 *  call's time is for the log.
 *
 *  The probe runs in a process of its own because the extension host's
 *  thread also runs VS Code's own work. Under load something there held it
 *  for 2.4 s of one 2.5 s renderGridAsync call, where the same probe in
 *  plain Node never saw more than 14 ms in 30 calls. A probe in the
 *  extension host can't tell the call's hold from the host's, and can see
 *  no turn at all. */
const TURNS_CHILD = String.raw`
const fs = require("fs");
const native = require(process.env.FG_ADDON);
const bytes = fs.readFileSync(process.env.FG_FIXTURE);
const options = JSON.parse(process.env.FG_OPTIONS);
async function turnsWhile(during) {
  let settled = false;
  let turns = 0;
  let last = performance.now();
  let longestGapMs = 0;
  let timer;
  const turn = () => {
    const now = performance.now();
    longestGapMs = Math.max(longestGapMs, now - last);
    last = now;
    if (settled) return;
    turns++;
    timer = setTimeout(turn, 1);
  };
  timer = setTimeout(turn, 1);
  const start = performance.now();
  try {
    await during();
  } finally {
    settled = true;
    clearTimeout(timer);
  }
  // A synchronous call holds the thread to its end, so the gap still open
  // when it returns counts as well.
  longestGapMs = Math.max(longestGapMs, performance.now() - last);
  return { turns, longestGapMs, tookMs: performance.now() - start };
}
/** sync and off: the probe over each call; seen: what to check of the answers. */
async function twins(open, sync, off, seen) {
  const blocking = open();
  let want;
  const s = await turnsWhile(async () => (want = sync(blocking)));
  blocking.close();
  const handle = open();
  try {
    let got;
    const o = await turnsWhile(async () => (got = await off(handle)));
    return { sync: s, off: o, seen: seen(want, got) };
  } finally {
    handle.close();
  }
}
const cases = {
  render: () =>
    twins(() => native.open(bytes), (h) => h.renderGrid(0, options), (h) => h.renderGridAsync(0, options),
      (want, got) => ({ same: want.width === got.width && want.height === got.height })),
  decode: () =>
    twins(() => native.open(bytes), (h) => h.decode(0, options), (h) => h.decodeAsync(0, options),
      (want, got) => ({ points: got.ni * got.nj, same: want.ni === got.ni && want.nj === got.nj })),
  reports: () => {
    const many = Buffer.concat(Array.from({ length: +process.env.FG_COPIES }, () => bytes));
    return twins(() => native.open(many), (h) => h.reportElements(), (h) => h.reportElementsAsync(),
      (want, got) => ({ same: JSON.stringify(want) === JSON.stringify(got) }));
  },
};
cases[process.env.FG_CASE]()
  .then((seen) => process.stdout.write(JSON.stringify(seen)))
  .catch((e) => {
    process.stderr.write(String(e && e.stack));
    process.exitCode = 1;
  });
`;

/** Run one of `TURNS_CHILD`'s cases on `fixture` with `options`: what the
 *  probe saw over the synchronous call and its twin. */
async function hostTurns(
  name: string,
  fixture: string,
  options: unknown,
  extra: Record<string, string> = {},
): Promise<{ sync: Turns; off: Turns; seen: Record<string, unknown> }> {
  const got = await child(TURNS_CHILD, name, { FG_FIXTURE: fixture, FG_OPTIONS: JSON.stringify(options ?? null), ...extra }, 60_000);
  return got as unknown as { sync: Turns; off: Turns; seen: Record<string, unknown> };
}

/** #2329 with one libuv thread, which a slow map on another handle holds: a
 *  call on the ICON handle waits for it, queued and not started, and
 *  `attachGrid` must still be busy. Prints what each step gave as JSON. */
const QUEUED_CHILD = String.raw`
const fs = require("fs");
const native = require(process.env.FG_ADDON);
const fixture = (name) => fs.readFileSync(process.env.FG_FIXTURES + "/" + name);
const code = (f) => {
  try {
    f();
    return "ok";
  } catch (e) {
    return e.code;
  }
};
(async () => {
  const blocker = native.open(fs.readFileSync(process.env.FG_NBM));
  const icon = native.open(fixture("icon_d2_t_2m.grib2"));
  const holding = blocker.renderGridAsync(0, { projection: "mollweide", resampling: "bilinear", orientation: "north_up" });
  const queued = icon.decodeAsync(0);
  const seen = { queued: code(() => icon.attachGrid(fixture("icon_d2_clat.grib2"))) };
  await holding;
  await queued;
  seen.after = code(() => icon.attachGrid(fixture("icon_d2_clat.grib2")));
  process.stdout.write(JSON.stringify(seen));
})().catch((e) => {
  process.stderr.write(String(e && e.stack));
  process.exitCode = 1;
});
`;

/** Run one of `REENTRY_CHILD`'s cases on the addon in a child process, and
 *  what it printed. A deadlock holds the host's thread, where no timer of a
 *  test's own can fire, so the child is killed after `timeoutMs` and the
 *  test fails as hung. */
function reentry(name: string, timeoutMs = 20_000): Promise<Record<string, unknown>> {
  const fixture = path.join(EXTENSION, "src", "test", "fixtures", "regular_latlon_surface.grib2");
  return child(REENTRY_CHILD, name, { FG_FIXTURE: fixture }, timeoutMs);
}

/** Run case `name` of the child `script` on the addon, with `env` added, and
 *  what it printed as JSON; killed after `timeoutMs`. */
function child(script: string, name: string, env: Record<string, string>, timeoutMs: number): Promise<Record<string, unknown>> {
  return new Promise((resolve, reject) => {
    execFile(
      process.execPath,
      ["-e", script],
      {
        // Under the extension host `execPath` is Electron, run as Node.
        env: {
          ...process.env,
          ELECTRON_RUN_AS_NODE: "1",
          FG_ADDON: nativeModulePath(),
          FG_CASE: name,
          ...env,
        },
        timeout: timeoutMs,
        killSignal: "SIGKILL",
      },
      (err, stdout, stderr) => {
        if (err && (err as { killed?: boolean }).killed) {
          reject(new Error(`"${name}" hung: killed after ${timeoutMs} ms`));
        } else if (err) {
          reject(new Error(`"${name}" failed: ${stderr || err.message}`));
        } else {
          resolve(JSON.parse(stdout) as Record<string, unknown>);
        }
      },
    );
  });
}

suite("The *Async methods on the real addon (#1085)", function () {
  this.timeout(120_000);

  test("the host's thread keeps running while renderGridAsync draws for a second", async () => {
    const { sync, off, seen } = await hostTurns("render", NBM_PATH(), SLOW);
    const line = turnsLine("NBM Mollweide render", sync, off);
    console.log(line);
    assert.ok(seen.same, "the twin draws the same raster");
    assert.strictEqual(sync.turns, 0, `the synchronous render holds the thread: ${line}`);
    assert.ok(off.turns > 0, `the host's thread ran nothing while renderGridAsync drew: ${line}`);
    heldLessThanHalf(sync, off, line);
  });

  test("the host's thread keeps running while decodeAsync decodes 3.7 million points", async () => {
    const { sync, off, seen } = await hostTurns("decode", NBM_PATH(), { dtype: "f64" });
    const line = turnsLine("NBM decode", sync, off);
    console.log(line);
    assert.strictEqual(seen.points, 2345 * 1597);
    assert.ok(seen.same, "the twin decodes the same grid");
    assert.strictEqual(sync.turns, 0, `the synchronous decode holds the thread: ${line}`);
    assert.ok(off.turns > 0, `the host's thread ran nothing while decodeAsync decoded: ${line}`);
    heldLessThanHalf(sync, off, line);
  });

  test("each *Async method answers as its synchronous call does", async () => {
    const native = addon();
    const grib = native.open(fixture("regular_latlon_surface.grib2"));
    const netcdf = native.open(fixture("ersst_v5_187001_cdf1.nc"));
    try {
      const sst = netcdf.variables()[0];
      const held = (skip: number[]) =>
        Object.fromEntries(sst.dims.filter((_, i) => !skip.includes(i)).map((d) => [d.name, { index: 0 }]));
      const slice = { variable: sst.index, yDim: 2, xDim: 3, selection: held([2, 3]) };
      const line = { variable: sst.index, alongDim: 3, selection: held([3]) };
      const combined: CombinedLines = { a: line, b: line, op: "a_minus_b", readB: "along" };
      const pair = { u: 0, v: 0, spacing: 8, componentFrame: "grid_relative" } as unknown as VectorPair;
      const lines = { latlon: Float64Array.of(40, -100, 45, -90, 50, -80), ringLengths: Uint32Array.of(3) };
      const stats = grib.decode(0).stats;
      const pairs: [string, () => unknown, () => Promise<unknown>][] = [
        ["decode", () => grib.decode(0, { dtype: "f32" }), () => grib.decodeAsync(0, { dtype: "f32" })],
        ["decodeSlice", () => netcdf.decodeSlice(slice), () => netcdf.decodeSliceAsync(slice)],
        ["decodeLine", () => netcdf.decodeLine(line), () => netcdf.decodeLineAsync(line)],
        ["decodeLineCombined", () => netcdf.decodeLineCombined(combined), () => netcdf.decodeLineCombinedAsync(combined)],
        ["renderGrid", () => grib.renderGrid(0, SLOW), () => grib.renderGridAsync(0, SLOW)],
        ["renderGrid (a slice)", () => netcdf.renderGrid(slice, QUICK), () => netcdf.renderGridAsync(slice, QUICK)],
        ["projectOverlay", () => grib.projectOverlay(0, SLOW, lines), () => grib.projectOverlayAsync(0, SLOW, lines)],
        ["projectContours", () => grib.projectContours(0, QUICK), () => grib.projectContoursAsync(0, QUICK)],
        [
          "projectContours (spaced)",
          () => grib.projectContours(0, QUICK, { interval: 5 }),
          () => grib.projectContoursAsync(0, QUICK, { interval: 5 }),
        ],
        ["projectVectors", () => grib.projectVectors(pair, QUICK), () => grib.projectVectorsAsync(pair, QUICK)],
        ["probePixel", () => grib.probePixel(0, QUICK, 3, 2), () => grib.probePixelAsync(0, QUICK, 3, 2)],
        ["probePixel (off the raster)", () => grib.probePixel(0, QUICK, 1e6, 1e6), () => grib.probePixelAsync(0, QUICK, 1e6, 1e6)],
        ["zonalMean", () => grib.zonalMean(0), () => grib.zonalMeanAsync(0)],
        ["exportCsv", () => grib.exportCsv(0, "long"), () => grib.exportCsvAsync(0, "long")],
      ];
      for (const [name, sync, async] of pairs) {
        const want = sync();
        const got = await async();
        assert.deepStrictEqual(got, want, name);
      }
      // A class: compared by what it says.
      const display = grib.decodeDisplay(0);
      const displayAsync = await grib.decodeDisplayAsync(0);
      assert.deepStrictEqual(
        [displayAsync.reduction(), displayAsync.ni(), displayAsync.nj(), displayAsync.grid()],
        [display.reduction(), display.ni(), display.nj(), display.grid()],
        "decodeDisplay",
      );
      assert.deepStrictEqual(
        await grib.renderDisplayGridAsync(displayAsync, stats, QUICK),
        grib.renderDisplayGrid(display, stats, QUICK),
        "renderDisplayGrid",
      );
      // The grid is copied when the call is made: closing it while the call
      // runs takes nothing from the call.
      const running = grib.renderDisplayGridAsync(displayAsync, stats, QUICK);
      displayAsync.close();
      assert.ok((await running).width > 0, "the copy draws");
      await assert.rejects(grib.renderDisplayGridAsync(displayAsync, stats, QUICK), coded("closed"), "a closed grid");
      display.close();
    } finally {
      grib.close();
      netcdf.close();
    }
  });

  test("the BUFR reads and the station map answer as their synchronous calls do", async () => {
    const native = addon();
    const bufr = native.open(BUFR("synop_compressed.bufr"));
    try {
      const points = bufr.points({ element: TEMPERATURE });
      const at = {
        lat: Float64Array.from(points.lat),
        lon: Float64Array.from(points.lon),
        values: Float64Array.from(points.values.data as ArrayLike<number>),
      };
      const lines = { latlon: Float64Array.of(40, -100, 45, -90, 50, -80), ringLengths: Uint32Array.of(3) };
      const pairs: [string, () => unknown, () => Promise<unknown>][] = [
        ["reportMessages", () => bufr.reportMessages(), () => bufr.reportMessagesAsync()],
        ["report", () => bufr.report(0, 2), () => bufr.reportAsync(0, 2)],
        ["reportElements", () => bufr.reportElements(), () => bufr.reportElementsAsync()],
        ["featureTypes", () => bufr.featureTypes(), () => bufr.featureTypesAsync()],
        ["points", () => bufr.points({ element: TEMPERATURE }), () => bufr.pointsAsync({ element: TEMPERATURE })],
        ["pointsMap", () => native.pointsMap(at, QUICK), () => native.pointsMapAsync(at, QUICK)],
        [
          "projectPointsOverlay",
          () => native.projectPointsOverlay(at, SLOW, lines),
          () => native.projectPointsOverlayAsync(at, SLOW, lines),
        ],
      ];
      for (const [name, sync, async] of pairs) {
        const want = sync();
        const got = await async();
        assert.deepStrictEqual(got, want, name);
      }
      // The points are copied when the call is made.
      const before = native.pointsMap(at, QUICK);
      const running = native.pointsMapAsync(at, QUICK);
      at.values.fill(NaN);
      assert.deepStrictEqual(await running, before, "drawn from the copy");
      // Refusals reject with what the synchronous call throws.
      const past = thrown(() => bufr.report(99, 0));
      await assert.rejects(bufr.reportAsync(99, 0), (e: unknown) => {
        assert.deepStrictEqual({ ...(e as object), message: (e as Error).message }, { ...past, message: past.message });
        return true;
      });
      const uneven = thrown(() => native.pointsMap({ ...at, lat: at.lat.subarray(1) }, QUICK));
      await assert.rejects(native.pointsMapAsync({ ...at, lat: at.lat.subarray(1) }, QUICK), coded(String(uneven.code)));
      // A signal already aborted starts nothing, the module functions too.
      const stop = AbortSignal.abort("gone");
      for (const call of [
        () => bufr.reportElementsAsync({ signal: stop }),
        () => bufr.pointsAsync({ element: TEMPERATURE }, { signal: stop }),
        () => native.pointsMapAsync(at, QUICK, { signal: stop }),
        () => native.projectPointsOverlayAsync(at, QUICK, lines, { signal: stop }),
      ]) {
        await assert.rejects(call(), (e: unknown) => e === "gone");
      }
    } finally {
      bufr.close();
    }
  });

  test("validateGrib2Async answers as validateGrib2 does, and an abort stops it between fields (#2267)", async () => {
    const native = addon();
    const validator = (name: string) =>
      fs.readFileSync(path.join(EXTENSION, "..", "crates", "fieldglass-grib2", "tests", "validator_fixtures", name));
    // A file `open` refuses, read past, from the bytes as they were when the
    // call was made.
    const broken = validator("resume_after_delimited.grib2");
    const want = native.validateGrib2(broken);
    assert.ok(want.some((f) => f.severity === "fatal"), JSON.stringify(want));
    const running = native.validateGrib2Async(broken);
    broken.fill(0);
    assert.deepStrictEqual(await running, want);
    // The budget's finding crosses as the synchronous call's does: two
    // fields past the point cap, each refused and counted at it.
    const budget = validator("validation_budget_refused.grib2");
    const limited = await native.validateGrib2Async(budget);
    assert.deepStrictEqual(limited, native.validateGrib2(budget));
    assert.deepStrictEqual(
      limited.map((f) => [f.rule, f.location.messageIndex]),
      [
        ["fieldglass.grib2.point-limit", 0],
        ["fieldglass.grib2.validation-budget", 1],
      ],
    );
    // A signal already aborted starts nothing.
    await assert.rejects(native.validateGrib2Async(broken, { signal: AbortSignal.abort("gone") }), (e: unknown) => e === "gone");

    // A CCSDS field 40 times over: 40 fields of real data, far under the
    // budget, so the whole file is decoded. (NBM's complex fields are checked
    // by their groups without their values, #2314, which takes too little
    // time to abort.) An abort after 20 ms rejects with its reason once the
    // validation has stopped at its next field.
    const many = Buffer.concat(Array.from({ length: 40 }, () => CCSDS()));
    const whole = performance.now();
    const all = await native.validateGrib2Async(many);
    const wholeMs = performance.now() - whole;
    assert.ok(all.every((f) => f.rule !== "fieldglass.grib2.validation-budget"), JSON.stringify(all.slice(0, 3)));
    const controller = new AbortController();
    const reason = new Error("closed the page");
    const start = performance.now();
    const validating = outcome(native.validateGrib2Async(many, { signal: controller.signal }));
    setTimeout(() => controller.abort(reason), 20);
    const { err } = await validating;
    const stoppedMs = performance.now() - start;
    assert.strictEqual(err, reason);
    console.log(`      validateGrib2 of CCSDS x40: whole ${wholeMs.toFixed(0)} ms; aborted after 20 ms, rejected at ${stoppedMs.toFixed(0)} ms`);
    assert.ok(stoppedMs < wholeMs / 2, `the validation stopped: rejected at ${stoppedMs} ms of ${wholeMs}`);
    assert.strictEqual(getEventListeners(controller.signal, "abort").length, 0, "no listener left");
  });

  test("104,000 reports: the host's thread keeps running, and an abort stops the read at its next message", async () => {
    const native = addon();
    const bufr = native.open(MANY_STATIONS());
    try {
      const want = bufr.reportElements();
      const begun = performance.now();
      const got = await bufr.reportElementsAsync();
      const read = { tookMs: performance.now() - begun };
      assert.deepStrictEqual(got, want);
      const probed = await hostTurns("reports", SYNOP_PATH(), null, { FG_COPIES: String(COPIES) });
      const line = turnsLine("reportElements on 104k reports", probed.sync, probed.off);
      console.log(line);
      assert.ok(probed.seen.same, "the twin reads the same reports");
      assert.strictEqual(probed.sync.turns, 0, `the synchronous read holds the thread: ${line}`);
      assert.ok(probed.off.turns > 0, `the host's thread ran nothing while reportElementsAsync read: ${line}`);
      heldLessThanHalf(probed.sync, probed.off, line);

      const controller = new AbortController();
      const start = performance.now();
      const running = outcome(bufr.reportElementsAsync({ signal: controller.signal }));
      setTimeout(() => controller.abort("closed the page"), 20);
      const { err } = await running;
      const stoppedMs = performance.now() - start;
      assert.strictEqual(err, "closed the page");
      // The promise settles once the work on the pool thread has returned,
      // so an early rejection is the read stopping at its next message
      // rather than running through the whole file.
      console.log(`      aborted after 20 ms: rejected at ${stoppedMs.toFixed(0)} ms`);
      assert.ok(stoppedMs < read.tookMs / 2, `the read stopped: rejected at ${stoppedMs} ms of ${read.tookMs}`);

      // `points` stops the same way.
      const whole = performance.now();
      await bufr.pointsAsync({ element: TEMPERATURE });
      const wholeMs = performance.now() - whole;
      const stop = new AbortController();
      const at = performance.now();
      const reading = outcome(bufr.pointsAsync({ element: TEMPERATURE }, { signal: stop.signal }));
      setTimeout(() => stop.abort("closed the page"), 20);
      assert.strictEqual((await reading).err, "closed the page");
      const pointsMs = performance.now() - at;
      console.log(`      points: whole ${wholeMs.toFixed(0)} ms; aborted after 20 ms, rejected at ${pointsMs.toFixed(0)} ms`);
      assert.ok(pointsMs < wholeMs / 2, `the points read stopped: rejected at ${pointsMs} ms of ${wholeMs}`);
    } finally {
      bufr.close();
    }
  });

  test("a refusal rejects, rather than throws, with the error the synchronous call throws", async () => {
    const native = addon();
    const grib = native.open(fixture("regular_latlon_surface.grib2"));
    try {
      const refusals: [() => unknown, () => Promise<unknown>][] = [
        [() => grib.renderGrid(99, QUICK), () => grib.renderGridAsync(99, QUICK)],
        [() => grib.decode(0, { dType: "f32" } as never), () => grib.decodeAsync(0, { dType: "f32" } as never)],
        [() => grib.decodeSlice({ variable: 0, yDim: 0, xDim: 1, selection: {} }), () => grib.decodeSliceAsync({ variable: 0, yDim: 0, xDim: 1, selection: {} })],
        [() => grib.exportCsv(0, "matirx" as "matrix"), () => grib.exportCsvAsync(0, "matirx" as "matrix")],
        [() => grib.renderGrid(0, { projection: "nope" } as never), () => grib.renderGridAsync(0, { projection: "nope" } as never)],
      ];
      for (const [sync, async] of refusals) {
        const here = thrown(sync);
        let promise: Promise<unknown> | undefined;
        assert.doesNotThrow(() => (promise = async()), `${here.message}: rejects rather than throws`);
        const there = (await outcome(promise!)).err as Error & Record<string, unknown>;
        assert.ok(there instanceof Error, `${here.message}: rejected with an Error`);
        assert.deepStrictEqual(Object.keys(there).sort(), Object.keys(here).sort(), `${here.message}: the same own keys`);
        for (const key of ["name", "message", "code", "location", "detail", "help", "rangeRefusal"]) {
          assert.deepStrictEqual(there[key], here[key], `${here.message}: ${key}`);
        }
      }
      // The asynchronous options themselves.
      for (const bad of [{ signal: 3 }, { signal: {} }, { sinal: new AbortController().signal }, 7]) {
        await assert.rejects(grib.renderGridAsync(0, QUICK, bad as never), coded("invalid_option"), JSON.stringify(bad));
      }
      for (const fine of [undefined, null, {}, { signal: undefined }, { signal: null }]) {
        assert.ok((await grib.renderGridAsync(0, QUICK, fine as never)).width > 0, String(fine));
      }
    } finally {
      grib.close();
    }
  });

  test("a signal already aborted rejects at once with its reason, and nothing starts", async () => {
    const native = addon();
    const handle = native.open(NBM());
    try {
      for (const reason of [new Error("stop"), "a string reason", undefined]) {
        const signal = AbortSignal.abort(reason);
        const start = performance.now();
        const { err } = await outcome(handle.renderGridAsync(0, SLOW, { signal }));
        const took = performance.now() - start;
        assert.strictEqual(err, signal.reason, "rejected with signal.reason itself");
        // The map takes about a second; nothing of it ran.
        assert.ok(took < 50, `rejected at once: ${took.toFixed(1)} ms`);
        assert.strictEqual(getEventListeners(signal, "abort").length, 0, "no listener is left on it");
      }
      // Before the handle is checked too: a closed handle rejects with the reason.
      const closed = native.open(fixture("regular_latlon_surface.grib2"));
      closed.close();
      const signal = AbortSignal.abort("first");
      assert.strictEqual((await outcome(closed.decodeAsync(0, null, { signal }))).err, "first");
      await assert.rejects(closed.decodeAsync(0), coded("closed"), "a closed handle rejects with `closed`");
      // And before the arguments are read: a refusal does not win.
      assert.strictEqual((await outcome(handle.decodeAsync(0, { dType: "f32" } as never, { signal }))).err, "first");
      assert.strictEqual((await outcome(handle.renderGridAsync(99, QUICK, { signal }))).err, "first");
    } finally {
      handle.close();
    }
  });

  test("an abort while the work runs stops it at its next row and rejects with the reason", async () => {
    const native = addon();
    const handle = native.open(NBM());
    try {
      const controller = new AbortController();
      const reason = new Error("canceled by the test");
      const start = performance.now();
      const running = handle.renderGridAsync(0, SLOW, { signal: controller.signal });
      assert.strictEqual(getEventListeners(controller.signal, "abort").length, 1, "the call listens while it runs");
      setTimeout(() => controller.abort(reason), 100);
      const { value, err } = await outcome(running);
      const took = performance.now() - start;
      console.log(`[#1085] an abort 100 ms into the NBM render settled the call ${took.toFixed(0)} ms in`);
      assert.strictEqual(value, undefined, "not answered");
      assert.strictEqual(err, reason, "rejected with signal.reason itself");
      // The whole map takes about a second; stopped, it settles soon after the abort.
      assert.ok(took < 600, `stopped, not drawn to the end: ${took.toFixed(0)} ms`);
      assert.strictEqual(getEventListeners(controller.signal, "abort").length, 0, "the listener is removed");
      // The handle draws as before.
      assert.ok((await handle.renderGridAsync(0, QUICK)).width > 0);
    } finally {
      handle.close();
    }
  });

  test("an abort right after the call returns rejects with the reason, and the map is not drawn to the end", async () => {
    const native = addon();
    const handle = native.open(NBM());
    try {
      // The whole map, for the bound below: the same handle, so the abort
      // below is not timed against a decode this one paid for.
      const wholeStart = performance.now();
      assert.ok((await handle.renderGridAsync(0, SLOW)).width > 0);
      const wholeMs = performance.now() - wholeStart;
      const controller = new AbortController();
      const reason = new Error("canceled at once");
      const start = performance.now();
      const running = handle.renderGridAsync(0, SLOW, { signal: controller.signal });
      controller.abort(reason);
      const { value, err } = await outcome(running);
      const took = performance.now() - start;
      console.log(`[#2261] whole map ${wholeMs.toFixed(0)} ms; aborted at once, settled ${took.toFixed(0)} ms in`);
      assert.strictEqual(value, undefined, "not answered");
      assert.strictEqual(err, reason, "rejected with signal.reason itself");
      assert.ok(took < wholeMs / 2, `stopped, not drawn to the end: ${took.toFixed(0)} ms of ${wholeMs.toFixed(0)}`);
      assert.strictEqual(getEventListeners(controller.signal, "abort").length, 0, "the listener is removed");
    } finally {
      handle.close();
    }
  });

  test("the arguments are read when the call is made: a change afterwards is not seen, and a getter's throw is thrown", async () => {
    const native = addon();
    const grib = native.open(fixture("regular_latlon_surface.grib2"));
    try {
      const options: Record<string, unknown> = { ...QUICK };
      const drawing = grib.renderGridAsync(0, options as unknown as RenderOptions);
      options.projection = "nope";
      options.bogus = 1;
      assert.ok((await drawing).width > 0, "drawn with the options as they were");
      const decodeOptions: Record<string, unknown> = {};
      const decoding = grib.decodeAsync(0, decodeOptions as never);
      decodeOptions.dType = "f32";
      assert.ok((await decoding).values.length > 0, "decoded with the options as they were");
      // An exception the caller's own getter throws while the arguments are
      // read is thrown, not turned into a rejection.
      const mine = new Error("my getter");
      assert.throws(
        () => grib.decodeAsync(0, { get dType() { throw mine; } } as never),
        (e: unknown) => e === mine,
      );
    } finally {
      grib.close();
    }
  });

  test("an abort after the call settled changes nothing, and the caller's onabort is left alone", async () => {
    const native = addon();
    const handle = native.open(fixture("regular_latlon_surface.grib2"));
    try {
      const controller = new AbortController();
      let fired = 0;
      const onabort = () => (fired += 1);
      controller.signal.onabort = onabort;
      // `onabort` counts as one listener.
      const before = getEventListeners(controller.signal, "abort").length;
      // One signal for many calls, as a panel keeps one per view.
      for (let i = 0; i < 3; i++) {
        assert.ok((await handle.renderGridAsync(0, QUICK, { signal: controller.signal })).width > 0);
      }
      assert.strictEqual(getEventListeners(controller.signal, "abort").length, before, "no call left a listener");
      controller.abort();
      assert.strictEqual(controller.signal.onabort, onabort, "onabort is the caller's");
      assert.strictEqual(fired, 1);
    } finally {
      handle.close();
    }
  });

  test("abortCalls stops every call on the handle, waiting or running, and the handle still works (#2288)", async () => {
    const native = addon();
    // One whole map on a handle of its own, as cold as the calls below: a
    // handle that has drawn one keeps its plan, and draws the next quickly.
    const timing = native.open(NBM());
    const wholeStart = performance.now();
    assert.ok((await timing.renderGridAsync(0, SLOW)).width > 0);
    const wholeMs = performance.now() - wholeStart;
    timing.close();
    const handle = native.open(NBM());
    const other = native.open(fixture("regular_latlon_surface.grib2"));
    try {
      const mine = new AbortController();
      const reason = new Error("stop them all");
      // More calls than the pool has threads, so some wait while others run.
      const start = performance.now();
      const calls: Promise<unknown>[] = [
        ...Array.from({ length: 6 }, () => handle.renderGridAsync(0, SLOW)),
        handle.renderGridAsync(0, SLOW, { signal: mine.signal }),
        handle.decodeAsync(0, { dtype: "f64" }),
      ];
      const untouched = other.decodeAsync(0);
      await new Promise((resolve) => setTimeout(resolve, 50));
      handle.abortCalls(reason);
      const settled = await Promise.all(calls.map((call) => outcome(call)));
      const took = performance.now() - start;
      console.log(`[#2288] abortCalls 50 ms into 8 calls settled them ${took.toFixed(0)} ms in; one map ${wholeMs.toFixed(0)} ms`);
      settled.forEach(({ err }, i) => assert.strictEqual(err, reason, `call ${i} rejected with the reason`));
      assert.ok(took < wholeMs / 2, `stopped, not drawn to the end: ${took.toFixed(0)} ms for 8 calls of ${wholeMs.toFixed(0)}`);
      assert.strictEqual(getEventListeners(mine.signal, "abort").length, 0, "the call's own listener is removed");
      assert.ok((await untouched).values.length > 0, "another handle's call is not reached");
      // The handle stays usable, with the same signal too.
      assert.ok((await handle.renderGridAsync(0, QUICK, { signal: mine.signal })).width > 0, "a later call runs");
      // No reason: the AbortError `AbortController.abort()` gives; `null` is a reason.
      const plain = handle.renderGridAsync(0, SLOW);
      handle.abortCalls();
      const { err: plainErr } = await outcome(plain);
      assert.ok(plainErr instanceof DOMException && plainErr.name === "AbortError", `an AbortError: ${String(plainErr)}`);
      const nulled = handle.renderGridAsync(0, SLOW);
      handle.abortCalls(null);
      assert.strictEqual((await outcome(nulled)).err, null);
      // The first abort wins: the call's own signal, then the handle's, and the reverse.
      const first = new AbortController();
      const signalFirst = handle.renderGridAsync(0, SLOW, { signal: first.signal });
      first.abort("mine");
      handle.abortCalls("handle");
      assert.strictEqual((await outcome(signalFirst)).err, "mine");
      const second = new AbortController();
      const handleFirst = handle.renderGridAsync(0, SLOW, { signal: second.signal });
      handle.abortCalls("handle");
      second.abort("mine");
      assert.strictEqual((await outcome(handleFirst)).err, "handle");
      // A listener of the caller's own on its signal, added before the call,
      // that calls `abortCalls`: the signal's abort came first, so its reason wins.
      const nested = new AbortController();
      nested.signal.addEventListener("abort", () => handle.abortCalls("nested"));
      const nestedCall = handle.renderGridAsync(0, SLOW, { signal: nested.signal });
      nested.abort("own");
      assert.strictEqual((await outcome(nestedCall)).err, "own");
      // Nothing in flight: nothing to do, and a settled call is not reached.
      const done = await handle.renderGridAsync(0, QUICK);
      assert.doesNotThrow(() => handle.abortCalls("late"));
      assert.ok(done.width > 0);
    } finally {
      handle.close();
      other.close();
    }
  });

  for (const order of ["close, then abortCalls", "abortCalls, then close"] as const) {
    test(`${order}: a call made before rejects with the reason, and a later one with closed (#2288)`, async () => {
      const native = addon();
      const handle = native.open(NBM());
      const reason = new Error("stop now");
      const running = handle.renderGridAsync(0, SLOW);
      if (order === "close, then abortCalls") {
        handle.close();
        handle.abortCalls(reason);
      } else {
        handle.abortCalls(reason);
        handle.close();
      }
      assert.strictEqual((await outcome(running)).err, reason);
      await assert.rejects(handle.decodeAsync(0), coded("closed"));
      assert.doesNotThrow(() => handle.abortCalls(), "abortCalls on a closed handle");
    });
  }

  test("a signal whose addEventListener getter throws on the second read fails the call with that error, and the handle still works (#2288)", async () => {
    const native = addon();
    const handle = native.open(fixture("regular_latlon_surface.grib2"));
    try {
      const mine = new Error("my getter");
      let reads = 0;
      const signal = {
        aborted: false,
        get addEventListener() {
          reads += 1;
          if (reads > 1) throw mine;
          return () => {};
        },
        removeEventListener: () => {},
      } as unknown as AbortSignal;
      let failed: unknown;
      try {
        failed = (await outcome(handle.decodeAsync(0, null, { signal }))).err;
      } catch (e) {
        failed = e;
      }
      assert.strictEqual(failed, mine, "the getter's error, thrown or rejected");
      assert.ok(reads >= 2, "listened after the check");
      assert.ok((await handle.decodeAsync(0)).values.length > 0, "the handle still decodes");
      // A call that failed to start is not on the handle's list.
      const later = handle.renderGridAsync(0, QUICK);
      handle.abortCalls("after");
      assert.strictEqual((await outcome(later)).err, "after");
    } finally {
      handle.close();
    }
  });

  test("[Symbol.dispose] is close() here, so abortCalls after it still stops a call made before (#2288)", async () => {
    const native = addon();
    const handle: Handle = native.open(NBM());
    const dispose = (handle as unknown as Record<symbol, (() => void) | undefined>)[Symbol.dispose];
    if (dispose === undefined) {
      handle.close();
      return; // a runtime with no `Symbol.dispose`
    }
    const reason = new Error("disposed, then stopped");
    const running = handle.renderGridAsync(0, SLOW);
    dispose.call(handle);
    assert.doesNotThrow(() => handle.abortCalls(reason));
    assert.strictEqual((await outcome(running)).err, reason);
  });

  // A getter of the caller's that abortCalls runs, which calls back into the
  // handle (#2325). Each ran with a lock held, and hung the host's thread.
  test("a signal's aborted getter that starts a call while abortCalls runs: the call it started is not stopped (#2325)", async () => {
    assert.deepStrictEqual(await reentry("getter starts a call"), { outer: "stop", inner: 16 * 31, after: 16 * 31 });
  });

  test("a signal's aborted getter that calls abortCalls while abortCalls runs: the first abortCalls wins (#2325)", async () => {
    assert.deepStrictEqual(await reentry("getter calls abortCalls"), { outer: "stop", after: 16 * 31 });
  });

  test("three calls, the first one's aborted getter calls abortCalls while abortCalls runs: every call keeps the first reason (#2325)", async () => {
    assert.deepStrictEqual(await reentry("getter calls abortCalls, three calls"), { outer: "A,A,A", after: 16 * 31 });
  });

  test("an abort reason's getter that calls abortCalls and starts a call while the call settles (#2325)", async () => {
    assert.deepStrictEqual(await reentry("reason getter calls abortCalls"), { outer: "stop", inner: 16 * 31, after: 16 * 31 });
  });

  test("a signal's aborted getter that throws while abortCalls runs: every call is stopped, then the error is thrown (#2325)", async () => {
    const native = addon();
    const handle = native.open(fixture("regular_latlon_surface.grib2"));
    try {
      const mine = new Error("my getter");
      let armed = false;
      const signal = {
        get aborted() {
          if (armed) throw mine;
          return false;
        },
        addEventListener: () => {},
        removeEventListener: () => {},
      } as unknown as AbortSignal;
      const calls = [handle.decodeAsync(0, null, { signal }), handle.decodeAsync(0), handle.decodeAsync(0, null, { signal })];
      armed = true;
      assert.strictEqual(thrown(() => handle.abortCalls("stop")), mine);
      armed = false;
      const settled = await Promise.all(calls.map((call) => outcome(call)));
      settled.forEach(({ err }, i) => assert.strictEqual(err, "stop", `call ${i} rejected with the reason`));
    } finally {
      handle.close();
    }
  });

  test("a getter that throws while abortCalls runs leaves the next call's own signal readable: it keeps its own reason (#2325)", async () => {
    const native = addon();
    const handle = native.open(fixture("regular_latlon_surface.grib2"));
    try {
      const g0 = new Error("g0");
      let armed = false;
      const listener = () => {};
      const throws = {
        get aborted() {
          if (armed) throw g0;
          return false;
        },
        addEventListener: listener,
        removeEventListener: listener,
      } as unknown as AbortSignal;
      // Aborted, with its own reason, though its listener never ran.
      const own = {
        get aborted() {
          return armed;
        },
        reason: "own1",
        addEventListener: listener,
        removeEventListener: listener,
      } as unknown as AbortSignal;
      const calls = [handle.decodeAsync(0, null, { signal: throws }), handle.decodeAsync(0, null, { signal: own })];
      armed = true;
      assert.strictEqual(thrown(() => handle.abortCalls("A")), g0);
      const settled = await Promise.all(calls.map((call) => outcome(call)));
      armed = false;
      assert.deepStrictEqual(settled.map(({ err }) => err), ["A", "own1"]);
      assert.doesNotThrow(() => handle.abortCalls("later"));
    } finally {
      handle.close();
    }
  });

  // A call that changes the handle while a call reads it (#2329): refused
  // with `busy`, as in the browser module, so no call sees a grid attached
  // after it was made.
  test("attachGrid and attachGridFile throw busy while a call made on the handle has not settled, and run once it has (#2329)", async () => {
    const native = addon();
    const handle = native.open(GRIB2("icon_d2_t_2m.grib2"));
    const clat = path.join(EXTENSION, "..", "crates", "fieldglass-grib2", "tests", "fixtures", "icon_d2_clat.grib2");
    try {
      const pending = handle.decodeAsync(0);
      assert.strictEqual(thrown(() => handle.attachGrid(GRIB2("icon_d2_clat.grib2"))).code, "busy");
      assert.strictEqual(thrown(() => handle.attachGridFile(clat)).code, "busy");
      assert.strictEqual(handle.messageListing(0).placement, "grid_unresolved", "nothing was attached");
      await pending;
      assert.deepStrictEqual(handle.attachGrid(GRIB2("icon_d2_clat.grib2")).skipped, []);
      // A call stopped by abortCalls lets go too, once it has settled.
      const stopped = handle.decodeAsync(0);
      handle.abortCalls("stop");
      assert.strictEqual(thrown(() => handle.attachGridFile(clat)).code, "busy");
      assert.strictEqual((await outcome(stopped)).err, "stop");
      assert.doesNotThrow(() => handle.attachGridFile(clat));
    } finally {
      handle.close();
    }
  });

  test("attachGrid throws busy while a call made on the handle waits for a thread, not yet started (#2329)", async () => {
    const seen = await new Promise<string>((resolve, reject) => {
      execFile(
        process.execPath,
        ["-e", QUEUED_CHILD],
        {
          env: {
            ...process.env,
            ELECTRON_RUN_AS_NODE: "1",
            UV_THREADPOOL_SIZE: "1",
            FG_ADDON: nativeModulePath(),
            FG_FIXTURES: path.join(EXTENSION, "..", "crates", "fieldglass-grib2", "tests", "fixtures"),
            FG_NBM: path.join(EXTENSION, "..", "crates", "fieldglass", "tests", "fixtures", "nbm_core_co_apcp.grib2"),
          },
          timeout: 60_000,
          killSignal: "SIGKILL",
        },
        (err, stdout, stderr) => (err ? reject(new Error(stderr || err.message)) : resolve(stdout)),
      );
    });
    assert.deepStrictEqual(JSON.parse(seen), { queued: "busy", after: "ok" });
  });

  test("attachGrid throws busy on a handle handed as fileB while the call reads it (#2329)", async () => {
    const native = addon();
    const a = native.open(NBM());
    const b = native.open(NBM());
    try {
      const running = a.renderGridAsync({ a: 0, b: 0, op: "a_minus_b", fileB: b }, SLOW);
      assert.strictEqual(thrown(() => b.attachGrid(GRIB2("icon_d2_clat.grib2"))).code, "busy");
      assert.ok((await running).width > 0);
      // Idle again: refused for the bytes, not for a call.
      assert.strictEqual(thrown(() => b.attachGrid(GRIB2("icon_d2_clat.grib2"))).code, "invalid_option");
    } finally {
      a.close();
      b.close();
    }
  });

  // Signals of the caller's own that no real AbortSignal can be (#2342).
  test("abortCalls throws the value a getter threw, a number or an object whose toString throws, unchanged (#2342)", async () => {
    const native = addon();
    const handle = native.open(fixture("regular_latlon_surface.grib2"));
    try {
      const unprintable = { toString: () => { throw new Error("no text"); } };
      for (const value of [42, "text", unprintable]) {
        let armed = false;
        const signal = {
          get aborted() {
            if (armed) throw value;
            return false;
          },
          addEventListener: () => {},
          removeEventListener: () => {},
        } as unknown as AbortSignal;
        const calls = [handle.decodeAsync(0, null, { signal }), handle.decodeAsync(0)];
        armed = true;
        let threw: unknown = "nothing";
        try {
          handle.abortCalls("A");
        } catch (e) {
          threw = e;
        }
        armed = false;
        assert.strictEqual(threw, value, `abortCalls threw what the getter threw (${typeof value})`);
        const settled = await Promise.all(calls.map((call) => outcome(call)));
        assert.deepStrictEqual(settled.map(({ err }) => err), ["A", "A"]);
      }
    } finally {
      handle.close();
    }
  });

  test("a call whose own signal aborted keeps its reason when the signal later says it has not (#2342)", async () => {
    const native = addon();
    const handle = native.open(NBM());
    try {
      // Read by abortCalls: aborted the third time `aborted` is read (after
      // the call's own two reads), and never again; its reason is the one
      // read then.
      let reads = 0;
      let reasons = 0;
      const once = {
        get aborted() {
          reads += 1;
          return reads === 3;
        },
        get reason() {
          reasons += 1;
          return reasons === 1 ? "own" : "later";
        },
        addEventListener: () => {},
        removeEventListener: () => {},
      } as unknown as AbortSignal;
      const read = handle.renderGridAsync(0, SLOW, { signal: once });
      handle.abortCalls("handle");
      assert.strictEqual((await outcome(read)).err, "own");
      // Heard by the call's own listener, then reporting not aborted, with
      // a reason that changes afterwards: the one read at the abort stands.
      let listener: (() => void) | undefined;
      let heardReason = "heard";
      const heard = {
        aborted: false,
        get reason() {
          return heardReason;
        },
        addEventListener: (_: string, l: () => void) => (listener = l),
        removeEventListener: () => {},
      };
      const call = handle.renderGridAsync(0, SLOW, { signal: heard as unknown as AbortSignal });
      heard.aborted = true;
      listener!();
      heard.aborted = false;
      heardReason = "later";
      assert.strictEqual((await outcome(call)).err, "heard");
    } finally {
      handle.close();
    }
  });

  test("a signal's reason getter that throws: its own abort rejects with the value, and during abortCalls it is thrown and the handle's reason stands (#2342)", async () => {
    const native = addon();
    const handle = native.open(NBM());
    try {
      let listener: (() => void) | undefined;
      const own = {
        aborted: false,
        get reason(): unknown {
          throw 13;
        },
        addEventListener: (_: string, l: () => void) => (listener = l),
        removeEventListener: () => {},
      };
      const call = handle.renderGridAsync(0, SLOW, { signal: own as unknown as AbortSignal });
      own.aborted = true;
      listener!();
      assert.strictEqual((await outcome(call)).err, 13);
      let armed = false;
      const during = {
        get aborted() {
          return armed;
        },
        get reason(): unknown {
          throw 21;
        },
        addEventListener: () => {},
        removeEventListener: () => {},
      } as unknown as AbortSignal;
      const stopped = handle.decodeAsync(0, null, { signal: during });
      armed = true;
      assert.strictEqual(thrown(() => handle.abortCalls("H")), 21);
      armed = false;
      assert.strictEqual((await outcome(stopped)).err, "H");
    } finally {
      handle.close();
    }
  });

  for (const how of ["close()", "[Symbol.dispose]()"] as const) {
    test(`${how} while an *Async call runs: the call settles with its answer, and later calls reject`, async () => {
      const native = addon();
      const handle: Handle = native.open(NBM());
      const dispose = (handle as unknown as Record<symbol, (() => void) | undefined>)[Symbol.dispose];
      if (how === "[Symbol.dispose]()" && dispose === undefined) {
        handle.close();
        return; // a runtime with no `Symbol.dispose`: `close()` covers it
      }
      const running = handle.renderGridAsync(0, SLOW);
      assert.doesNotThrow(() => (how === "close()" ? handle.close() : dispose!.call(handle)));
      const grid = await running;
      assert.ok(grid.width > 0 && grid.rgba.length === grid.width * grid.height * 4, "the call in flight draws its map");
      let later: Promise<unknown> | undefined;
      assert.doesNotThrow(() => (later = handle.decodeAsync(0)), "a later call rejects rather than throws");
      await assert.rejects(later!, coded("closed"));
    });
  }
});
