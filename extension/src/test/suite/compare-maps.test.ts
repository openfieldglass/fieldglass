// Compare With… another open map (#1070).
//
// Owner decision on #1070 (2026-12-10): Compare With accepts any open
// Fieldglass map whose field is on the same grid, a map of another file
// included, side by side with the camera and the probe linked, or as a
// difference in the diverging colors of #1972. Fields on other grids are
// refused, saying why. Run the way a user does: the command through
// `vscode.commands`, its quick picks answered, on real pages.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import { COMPARE_MODES, OWN_FIELDS } from "../../panel-commands";
import { FieldglassEditorProvider } from "../../provider";
import { loadNative } from "../../native";
import { answerToRender, marked, classicNetcdf, extensionPath, isType, type Msg, openReal, provider, type RealPanel, waitUntil } from "./real-panel";

const NI = 4;
const NJ = 5;
/** Field A, cell `k` in file order. */
const A = (k: number) => 280 + k;
/** Field B: not a constant offset from A, so a value read at the wrong
 *  cell is a wrong value. */
const B = (k: number) => (k * k) % 7 + 0.5;

/** A classic NetCDF file of one variable `t` in `units` on `nj` latitudes
 *  from 10 degrees north and 4 longitudes from 0, 10 degrees apart, and a
 *  second variable `u` on the same grid when `u` is given. */
function oneField(values: (k: number) => number, nj = NJ, units = "K", u?: (k: number) => number): Buffer {
  const cells = (f: (k: number) => number) => Array.from({ length: nj * NI }, (_, k) => f(k));
  return classicNetcdf(
    [["lat", nj], ["lon", NI]],
    [
      { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: Array.from({ length: nj }, (_, k) => 10 + 10 * k) },
      { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: Array.from({ length: NI }, (_, k) => 10 * k) },
      { name: "t", dims: ["lat", "lon"], attrs: { units }, values: cells(values) },
      ...(u ? [{ name: "u", dims: ["lat", "lon"], attrs: { units }, values: cells(u) }] : []),
    ],
  );
}

/** `oneField`'s grid with a `time` axis of two steps in front, so Field B
 *  has a stepper to hold. */
function steppedField(values: (k: number) => number): Buffer {
  return classicNetcdf(
    [["time", 2], ["lat", NJ], ["lon", NI]],
    [
      { name: "time", dims: ["time"], attrs: { units: "hours since 2024-01-01 00:00:00" }, values: [0, 6] },
      { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: Array.from({ length: NJ }, (_, k) => 10 + 10 * k) },
      { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: Array.from({ length: NI }, (_, k) => 10 * k) },
      { name: "t", dims: ["time", "lat", "lon"], attrs: { units: "K" }, values: Array.from({ length: 2 * NJ * NI }, (_, k) => values(k)) },
    ],
  );
}

/** A GRIB2 file of two messages on one grid, so its Compare row has a
 *  Field B picker. */
function twoMessages(): Buffer {
  const gfs = fs.readFileSync(path.join(extensionPath(), "..", "crates", "fieldglass-grib2", "tests", "fixtures", "gfs_c255_latlon.grib2"));
  return Buffer.concat([gfs, gfs]);
}

const DRAWN = (m: Msg) => m && (m.type === "gridReady" || m.type === "gridError");

/** Run `body` with each quick pick answered by the next of `picks`, which
 *  is handed the items offered; every list offered is kept. */
async function picking<T>(
  picks: Array<(items: vscode.QuickPickItem[]) => vscode.QuickPickItem | undefined>,
  body: () => Thenable<T>,
): Promise<{ result: T; offered: vscode.QuickPickItem[][] }> {
  const w = vscode.window as unknown as Record<string, unknown>;
  const real = w.showQuickPick;
  const offered: vscode.QuickPickItem[][] = [];
  w.showQuickPick = async (items: readonly vscode.QuickPickItem[] | Thenable<readonly vscode.QuickPickItem[]>) => {
    const list = [...(await items)];
    offered.push(list);
    const next = picks.shift();
    return next ? next(list) : undefined;
  };
  try {
    return { result: await body(), offered };
  } finally {
    w.showQuickPick = real;
  }
}

/** Run `body` with the information messages it shows recorded, not shown. */
async function recordingInfo<T>(body: () => Thenable<T>): Promise<{ result: T; info: string[] }> {
  const w = vscode.window as unknown as Record<string, unknown>;
  const real = w.showInformationMessage;
  const info: string[] = [];
  w.showInformationMessage = (m: string) => (info.push(m), Promise.resolve(undefined));
  try {
    return { result: await body(), info };
  } finally {
    w.showInformationMessage = real;
  }
}

const byLabel = (label: string) => (items: vscode.QuickPickItem[]) => items.find((i) => i.label === label);
const mode = (m: "sideBySide" | "difference") => byLabel(COMPARE_MODES.find((x) => x.mode === m)!.label);

/** `panel`'s page once VS Code takes the focus away to the Panel and the
 *  page takes it back itself, which gives it to the element it was last
 *  given (#2295). The Panel is closed again, as left open it would shrink
 *  every editor after the test. */
async function refocused(panel: RealPanel): Promise<Awaited<ReturnType<RealPanel["drive"]>>> {
  try {
    await vscode.commands.executeCommand("workbench.action.focusPanel");
    await pollAsync(async () => ((await panel.drive([])).docHasFocus ? undefined : true), "the page to lose the focus");
    return await pollAsync(async () => {
      const s = await panel.drive([{ id: "body", focus: true }]);
      return s.docHasFocus ? s : undefined;
    }, "the page to have the focus");
  } finally {
    await vscode.commands.executeCommand("workbench.action.closePanel");
  }
}

/** `get`'s first defined answer, asked every 20 ms for up to 15 s. */
async function pollAsync<T>(get: () => Promise<T | undefined>, what: string, ms = 15_000): Promise<T> {
  const until = Date.now() + ms;
  for (;;) {
    const got = await get();
    if (got !== undefined) return got;
    if (Date.now() > until) throw new Error(`timed out waiting for ${what}`);
    await new Promise((r) => setTimeout(r, 20));
  }
}

suite("Compare With… another open map (#1070)", function () {
  this.timeout(120_000);
  let dir: string;
  const open: RealPanel[] = [];
  /** The file name Compare With… names each map by. */
  const names = new Map<RealPanel, string>();
  const nameOf = (panel: RealPanel) => names.get(panel)!;

  suiteSetup(() => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1070-"));
  });
  teardown(() => {
    for (const p of open.splice(0)) p.dispose();
  });
  suiteTeardown(() => {
    fs.rmSync(dir, { recursive: true, force: true });
  });

  /** A map of a file holding `bytes`, as Open With opens it, with `t` drawn. */
  async function map(name: string, bytes: Buffer): Promise<RealPanel> {
    const file = path.join(dir, name);
    fs.writeFileSync(file, bytes);
    const p = await provider();
    const panel = await openReal(
      p,
      () => vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(file), FieldglassEditorProvider.viewType),
      "editor",
    );
    open.push(panel);
    names.set(panel, name);
    const first = await panel.waitSent(DRAWN, 0, `${name} answered`);
    if (first.type !== "gridReady") {
      const from = panel.sent.length;
      panel.takeFocus();
      await focused(panel);
      await picking([byLabel("t")], () => vscode.commands.executeCommand("fieldglass.renderVariable"));
      const drawn = await panel.waitSent(isType("gridReady"), from, `${name}: t drawn`);
      assert.strictEqual(drawn.type, "gridReady");
    }
    return panel;
  }

  /** Make `panel` the active map, as a click on its tab does, and wait
   *  for its page, loaded again if it was hidden, to be drawn. */
  async function focused(panel: RealPanel): Promise<vscode.WebviewPanel> {
    const p = await provider();
    panel.takeFocus();
    const active = await waitUntil(() => {
      const now = p.panelCommands.active();
      return now && now.title === panel.title() && now.active ? now : undefined;
    }, `${panel.title()} to be the active map`);
    await settled(panel);
    return active;
  }

  /** Wait until the page has asked for nothing for a moment, and the last
   *  render it asked for is drawn. */
  async function latestDrawn(panel: RealPanel, what: string): Promise<void> {
    await panel.pageTimer(300);
    const asked = [...panel.received].reverse().find((m) => isType("rerenderRequest")(m) || isType("ready")(m));
    assert.ok(asked, what);
    await waitUntil(() => (panel.sent.some((m) => DRAWN(m) && m.seq === asked.seq) ? true : undefined), what);
  }

  /** Wait for the answer to `panel`'s page's last load. */
  async function settled(panel: RealPanel): Promise<void> {
    await panel.drive([]);
    const ready = [...panel.received].reverse().find(isType("ready"));
    if (ready) await waitUntil(() => (panel.sent.some((m) => DRAWN(m) && m.seq === ready.seq) ? true : undefined), "the page drawn");
  }

  /** Run Compare With… on `from`, picking the map `to` and then `how`. */
  async function compare(from: RealPanel, to: RealPanel, how: "sideBySide" | "difference") {
    await focused(from);
    return recordingInfo(() =>
      picking([byLabel(nameOf(to)), mode(how)], () => vscode.commands.executeCommand<boolean>("fieldglass.compareWith")),
    ).then(({ result, info }) => ({ result: result.result, offered: result.offered, info }));
  }

  test("a difference with a map of another file on the same grid reads A − B at the cell clicked", async () => {
    const a = await map("a.nc", oneField(A));
    const b = await map("b.nc", oneField(B));
    const from = a.sent.length;
    const asked = await compare(a, b, "difference");
    assert.deepStrictEqual(asked.info, []);
    assert.strictEqual(asked.result, true);
    const list = asked.offered[0];
    assert.ok(list.some((i) => i.label === OWN_FIELDS), "the page's own Compare is still offered");
    const entry = list.find((i) => i.label === nameOf(b))!;
    assert.strictEqual(entry.detail, "On the same grid");

    const diff = await a.waitSent((m) => isType("gridReady")(m) && !!m.compare, from, "the difference drawn");
    assert.strictEqual(typeof diff.compare.view, "string");
    assert.strictEqual(diff.compare.op, "a_minus_b");
    assert.ok(!("fileB" in diff.compare), "no handle crosses to the page");
    assert.ok(diff.compare.caption.endsWith(nameOf(b)), diff.compare.caption);
    // The diverging colors a difference takes (#1972).
    assert.strictEqual(diff.options.colormap, "balance");
    assert.strictEqual(diff.paletteNote, "diverging, centered on 0: difference");

    // The value under a click, against the two files' own values there.
    for (const [fy, fx] of [[0.5, 0.5], [0.1, 0.9], [0.9, 0.1]]) {
      const sent = a.sent.length;
      await a.probe(fy, fx);
      const probed = await a.waitSent(isType("probeResult"), sent, "the probe");
      const r = probed.result;
      assert.ok(r, "a value");
      const k = r.gridJ * NI + r.gridI;
      assert.strictEqual(r.value, A(k) - B(k), `cell ${r.gridI},${r.gridJ}`);
    }

    // B drawn again on another field is followed; B closed ends it.
    const ended = a.sent.length;
    b.dispose();
    const back = await a.waitSent((m) => isType("gridReady")(m) && m.compare === null, ended, "A's own field again");
    assert.strictEqual(back.options.colormap, undefined, "the registry's default again");
    assert.ok(a.sent.slice(ended).some(isType("compareEnded")));
  });

  test("a map on another grid is offered with why not, and refused saying so", async () => {
    const a = await map("a2.nc", oneField(A));
    const c = await map("c.nc", oneField(A, NJ + 1));
    const from = a.sent.length;
    const asked = await compare(a, c, "difference");
    assert.strictEqual(asked.result, false);
    const entry = asked.offered[0].find((i) => i.label === nameOf(c))!;
    assert.strictEqual(
      entry.detail,
      "The two fields are on different grids and cannot be combined: their raster shape differs (A: 4x5, B: 4x6).",
    );
    assert.deepStrictEqual(asked.info, [`Fieldglass: ${nameOf(c)} can't be compared with this map: ${entry.detail}`]);
    // Nothing was asked of the page.
    assert.ok(!a.sent.slice(from).some((m) => isType("compareWith")(m)));
  });

  test("side by side, a zoom, a projection and a click on one map are made on the other", async () => {
    const a = await map("a3.nc", oneField(A));
    const b = await map("b3.nc", oneField(B));
    const asked = await compare(a, b, "sideBySide");
    assert.strictEqual(asked.result, true);
    // B moved beside A, and its page loaded again there.
    await settled(b);

    // A projection picked on A.
    let fromB = b.received.length;
    const drawnA = a.sent.length;
    const drawnB = b.sent.length;
    await a.drive([{ id: "picker-projection", value: "equirectangular" }]);
    const projected = await waitUntil(
      () => b.received.slice(fromB).find((m) => isType("rerenderRequest")(m) && m.projection === "equirectangular"),
      "B asked for the projection A was drawn in",
    );
    assert.ok(projected);
    const onEquirect = (m: Msg) => isType("gridReady")(m) && m.options?.projection === "equirectangular";
    await a.waitSent(onEquirect, drawnA, "A drawn on Equirectangular");
    await b.waitSent(onEquirect, drawnB, "B drawn on Equirectangular");

    // A zoom on A: B asks for the window A asked for.
    fromB = b.received.length;
    const fromA = a.received.length;
    await a.wheel([0.4, 0.6], -400);
    const zoomed = await waitUntil(
      () => [...a.received.slice(fromA)].reverse().find((m) => isType("rerenderRequest")(m) && m.boundsLatMin !== undefined),
      "A's zoom",
    );
    const window = (m: Msg) => [m.boundsLatMin, m.boundsLatMax, m.boundsLonMin, m.boundsLonMax];
    const followed = await waitUntil(
      () => b.received.slice(fromB).find((m) => isType("rerenderRequest")(m) && m.boundsLatMin !== undefined),
      "B's window",
    );
    window(zoomed).forEach((v, i) => assert.ok(Math.abs(v - window(followed)[i]) < 1e-6, `edge ${i}: ${v} against ${window(followed)[i]}`));

    // A click on A reads B at the same cell, once both show the zoom.
    await latestDrawn(a, "A zoomed");
    await latestDrawn(b, "B zoomed");
    const sentA = a.sent.length;
    const sentB = b.sent.length;
    await a.probe(0.3, 0.7);
    const readA = (await a.waitSent(isType("probeResult"), sentA, "A's probe")).result;
    const readB = (await b.waitSent(isType("probeResult"), sentB, "B's probe")).result;
    assert.ok(readA && readB);
    assert.deepStrictEqual([readB.gridI, readB.gridJ], [readA.gridI, readA.gridJ], "the same cell");
    const k = readA.gridJ * NI + readA.gridI;
    assert.strictEqual(readA.value, A(k));
    assert.strictEqual(readB.value, B(k));
    // B's own click is not passed back to A as one of A's.
    assert.ok(!a.received.slice(0).some((m) => isType("probeRequest")(m) && m.linked === true));
  });

  test("a map moved beside another takes its projection, though its page was loading again when told", async () => {
    const a = await map("a4.nc", oneField(A));
    const b = await map("b4.nc", oneField(B));
    await focused(a);
    const drawnA = a.sent.length;
    await a.drive([{ id: "picker-projection", value: "equirectangular" }]);
    await a.waitSent((m) => isType("gridReady")(m) && m.options?.projection === "equirectangular", drawnA, "A on Equirectangular");
    // B is behind A in A's column: moved beside, its page loads again, and
    // draws A's camera all the same.
    const sentB = b.sent.length;
    const asked = await compare(a, b, "sideBySide");
    assert.strictEqual(asked.result, true);
    const drawn = await b.waitSent(
      (m) => isType("gridReady")(m) && m.options?.projection === "equirectangular",
      sentB,
      "B drawn on A's projection",
    );
    assert.ok(drawn);
  });

  /** Side by side `a` and `b`, both drawn on Equirectangular. */
  async function beside(a: RealPanel, b: RealPanel): Promise<void> {
    const asked = await compare(a, b, "sideBySide");
    assert.strictEqual(asked.result, true);
    await settled(b);
    const drawnA = a.sent.length;
    const drawnB = b.sent.length;
    await a.drive([{ id: "picker-projection", value: "equirectangular" }]);
    const onEquirect = (m: Msg) => isType("gridReady")(m) && m.options?.projection === "equirectangular";
    await a.waitSent(onEquirect, drawnA, "A on Equirectangular");
    await b.waitSent(onEquirect, drawnB, "B on Equirectangular");
  }

  const renders = (panel: RealPanel) => panel.received.filter(isType("rerenderRequest")).length;
  const lastWindow = (panel: RealPanel) => {
    const m = [...panel.received].reverse().find(isType("rerenderRequest"))!;
    return [m.boundsLatMin, m.boundsLatMax, m.boundsLonMin, m.boundsLonMax];
  };
  const pause = (ms: number) => new Promise((r) => setTimeout(r, ms));

  test("two maps zoomed at once side by side settle on one window, and stop asking", async () => {
    const a = await map("a5.nc", oneField(A));
    const b = await map("b5.nc", oneField(B));
    await beside(a, b);
    await Promise.all([a.wheel([0.3, 0.3], -300), b.wheel([0.7, 0.7], -300)]);
    await pause(3000);
    const [ra, rb] = [renders(a), renders(b)];
    await pause(2000);
    assert.deepStrictEqual([renders(a) - ra, renders(b) - rb], [0, 0], "no render asked once settled");
    await latestDrawn(a, "A settled");
    await latestDrawn(b, "B settled");
    assert.deepStrictEqual(lastWindow(b), lastWindow(a), "the same window");
    assert.ok(lastWindow(a).every((v) => typeof v === "number"), "a window");

    // The render B asks for to draw A's zoom says it draws what it was told.
    const fromB = b.received.length;
    await a.wheel([0.5, 0.5], -200);
    const told = await waitUntil(
      () => b.received.slice(fromB).find(isType("rerenderRequest")),
      "B's render of A's zoom",
    );
    assert.strictEqual(told.linked, true);
    await latestDrawn(a, "A zoomed");
    await latestDrawn(b, "B zoomed");
    // A render drawn as told is never passed back, even when it draws
    // another window than the one told, as a map that cannot draw it would.
    const sentA = a.sent.length;
    const last = [...b.received].reverse().find(isType("rerenderRequest"))!;
    await b.sendAsPage({ ...last, seq: last.seq + 1_000_000, boundsLatMin: last.boundsLatMin + 1, linked: true });
    await pause(1500);
    assert.ok(!a.sent.slice(sentA).some(isType("linkedCamera")), "nothing passed to A");
  });

  test("a camera the map beside missed while hidden is drawn when it is shown again", async () => {
    const a = await map("a6.nc", oneField(A));
    const b = await map("b6.nc", oneField(B));
    const asked = await compare(a, b, "sideBySide");
    assert.strictEqual(asked.result, true);
    await settled(b);
    // The camera never reaches B's page, as when B is hidden.
    const held = b.hold(isType("linkedCamera"));
    const drawnA = a.sent.length;
    await a.drive([{ id: "picker-projection", value: "equirectangular" }]);
    await a.waitSent((m) => isType("gridReady")(m) && m.options?.projection === "equirectangular", drawnA, "A on Equirectangular");
    await waitUntil(() => (held.held.length > 0 ? true : undefined), "the camera posted to B");
    held.held.splice(0);
    await held.release();
    const sentB = b.sent.length;
    await b.hideShow();
    await b.waitSent(
      (m) => isType("gridReady")(m) && m.options?.projection === "equirectangular",
      sentB,
      "B drawn on A's projection once shown",
    );
  });

  test("a difference survives its page being hidden and shown", async () => {
    const a = await map("a7.nc", oneField(A));
    const b = await map("b7.nc", oneField(B));
    const from = a.sent.length;
    assert.strictEqual((await compare(a, b, "difference")).result, true);
    await a.waitSent((m) => isType("gridReady")(m) && !!m.compare, from, "the difference drawn");
    // A's page has read the difference, as a user who saw it has: a page
    // hidden before reading an answer keeps the picture before it, and asks
    // for that first when shown again (#1427).
    await a.controls();
    // B in front hides A; A in front again loads its page again. The
    // answer looked at is the one to that load's `ready`, not one sent
    // before the page was hidden.
    await focused(b);
    const hidden = a.received.length;
    await focused(a);
    const ready = await waitUntil(() => a.received.slice(hidden).find(isType("ready")), "A loaded again");
    const again = await waitUntil(() => a.sent.find((m) => DRAWN(m) && m.seq === ready.seq), "A drawn again");
    assert.strictEqual(again.type, "gridReady");
    assert.ok(again.compare && typeof again.compare.view === "string", "still the difference");
    assert.strictEqual(again.options.colormap, "balance");
  });

  test("a difference names units that differ, and a map that draws a difference itself", async () => {
    const a = await map("a8.nc", oneField(A));
    const b = await map("b8.nc", oneField(B));
    const c = await map("c8.nc", oneField(B, NJ, "degC"));
    // B draws B − C, in kelvin minus degrees Celsius.
    let from = b.sent.length;
    assert.strictEqual((await compare(b, c, "difference")).result, true);
    const bc = await b.waitSent((m) => isType("gridReady")(m) && !!m.compare, from, "B − C drawn");
    assert.ok(bc.compare.caption.endsWith("units differ: K vs degC"), bc.compare.caption);
    // A − B subtracts B's own field, not the difference B shows.
    from = a.sent.length;
    assert.strictEqual((await compare(a, b, "difference")).result, true);
    const ab = await a.waitSent((m) => isType("gridReady")(m) && !!m.compare, from, "A − B drawn");
    assert.ok(ab.compare.caption.endsWith(`${nameOf(b)} · B's own field`), ab.compare.caption);
    assert.ok(!ab.compare.caption.includes("units differ"), ab.compare.caption);
    // Kelvin spelled out is kelvin.
    const d = await map("d8.nc", oneField(B, NJ, "kelvin"));
    from = a.sent.length;
    assert.strictEqual((await compare(a, d, "difference")).result, true);
    const ad = await a.waitSent((m) => isType("gridReady")(m) && m.compare?.caption?.includes(nameOf(d)), from, "A − D drawn");
    assert.ok(!ad.compare.caption.includes("units differ"), ad.compare.caption);
  });

  test("a map taken away side by side tells the map it was beside", async () => {
    const a = await map("a9.nc", oneField(A));
    const b = await map("b9.nc", oneField(B));
    const c = await map("c9.nc", oneField(B));
    assert.strictEqual((await compare(a, b, "sideBySide")).result, true);
    const taken = await compare(c, b, "sideBySide");
    assert.strictEqual(taken.result, true);
    assert.deepStrictEqual(taken.info, [
      `Fieldglass: ${nameOf(a)} is no longer side by side with ${nameOf(b)}, which is now beside ${nameOf(c)}.`,
    ]);
  });

  test("a click on a difference reads the field B was drawn with, until it is drawn again", async () => {
    const U = (k: number) => 100 + 3 * k;
    const bytes = oneField(B, NJ, "K", U);
    const a = await map("a10.nc", oneField(A));
    const b = await map("b10.nc", bytes);
    // Beside A, so both pages stay loaded, then A − B.
    assert.strictEqual((await compare(a, b, "sideBySide")).result, true);
    await settled(b);
    const from = marked(a);
    assert.strictEqual((await compare(a, b, "difference")).result, true);
    // The command can ask A for two renders: once the page has answered a
    // later question, both requests are in, and the last one's answer is taken
    // (#2349).
    await a.drive([]);
    const drawnT = await answerToRender(a, from, "A − B(t) drawn");
    assert.ok(drawnT.type === "gridReady" && drawnT.compare, `${drawnT.error ?? drawnT.type}`);
    // B moves to `u`, and A's redraw is kept back.
    const follow = a.hold(isType("compareFollow"));
    const native = loadNative();
    assert.ok(native, "native binding required");
    const u = native.open(bytes).variables().find((v) => v.name === "u")!.index;
    const sentB = b.sent.length;
    await b.drive([{ id: "slice-variable", value: u }]);
    await b.waitSent(isType("gridReady"), sentB, "B drawn on u");
    await waitUntil(() => (follow.held.length > 0 ? true : undefined), "A told B moved");
    const probe = async () => {
      const sent = a.sent.length;
      await a.probe(0.5, 0.5);
      return (await a.waitSent(isType("probeResult"), sent, "the probe")).result;
    };
    const before = await probe();
    let k = before.gridJ * NI + before.gridI;
    assert.strictEqual(before.value, A(k) - B(k), "the picture on screen: A − t");
    const redrawn = a.sent.length;
    await follow.release();
    await a.waitSent((m) => isType("gridReady")(m) && !!m.compare, redrawn, "A − B(u) drawn");
    const after = await probe();
    k = after.gridJ * NI + after.gridI;
    assert.strictEqual(after.value, A(k) - U(k), "the new picture: A − u");
  });

  // While a difference with another map is drawn, the page's own Compare is
  // dimmed, saying why: its request is the host's then (#2685). Begun with the
  // Operation focused, the focus moves to the Compare header, as the
  // Operation is dimmed too; ended, the controls are usable again with their
  // values, and the focus stays where it is.
  test("a difference dims the page's own Compare, and its end makes it usable again (#2685)", async () => {
    const a = await map("a11.nc", oneField(A));
    const b = await map("b11.nc", oneField(B));
    await focused(a);
    let from = a.sent.length;
    await a.drive([{ id: "compare-op", value: "a_minus_b" }]);
    await a.waitSent(isType("gridReady"), from, "A's own difference");
    assert.strictEqual((await a.drive([{ id: "compare-op", focus: true }])).focused, "select#compare-op");
    from = a.sent.length;
    assert.strictEqual((await compare(a, b, "difference")).result, true);
    await a.waitSent((m) => isType("gridReady")(m) && !!m.compare && typeof m.compare.view === "string", from, "the difference drawn");
    // The quick pick had the focus. The page taking it back (#2295) gives
    // it to the Compare header, not to the dimmed Operation it left: take
    // it away to the Panel and let the page take it again.
    let state = await refocused(a);
    let controls = await a.controls();
    assert.strictEqual(state.focused, "summary#section-compare-summary", "the focus left the dimmed Operation for the Compare header");
    assert.strictEqual(state.dependents["compare-dims"]?.dimmed, true, "Field B is dimmed");
    assert.ok(state.text.includes("Compare With\u2026 sets the difference now"), "the note says why");
    assert.strictEqual(controls["compare-op"], "a_minus_b", "the Operation keeps its value");

    // B closed ends it.
    const ended = a.sent.length;
    b.dispose();
    await a.waitSent(isType("compareEnded"), ended, "the difference ended");
    await a.waitSent((m) => isType("gridReady")(m) && !(m.compare && m.compare.view), ended, "A's own difference again");
    // Closing B moves VS Code's focus, so the page is given it back as
    // above: enabling the controls did not move it off the header.
    state = await refocused(a);
    controls = await a.controls();
    assert.strictEqual(state.dependents["compare-dims"]?.dimmed, false, "Field B is usable, an operation being picked");
    assert.ok(!state.text.includes("Compare With\u2026 sets the difference now"), "the note is gone");
    assert.strictEqual(controls["compare-op"], "a_minus_b", "the Operation kept its value");
    assert.strictEqual(state.focused, "summary#section-compare-summary", "enabling moves no focus");
  });

  // "This map's own fields" in Compare With… goes to the page's Compare: while
  // a difference with another map is drawn there, that ends it, so the
  // Operation it focuses is usable (#2685).
  test("picking this map's own fields ends a difference with another map (#2685)", async () => {
    const a = await map("a12.nc", oneField(A));
    const b = await map("b12.nc", oneField(B));
    let from = a.sent.length;
    assert.strictEqual((await compare(a, b, "difference")).result, true);
    await a.waitSent((m) => isType("gridReady")(m) && !!m.compare && typeof m.compare.view === "string", from, "the difference drawn");
    await focused(a);
    from = a.sent.length;
    await picking([byLabel(OWN_FIELDS)], () => vscode.commands.executeCommand<boolean>("fieldglass.compareWith"));
    await a.waitSent((m) => isType("gridReady")(m) && !(m.compare && m.compare.view), from, "A's own field again");
    const state = await a.drive([]);
    assert.strictEqual(state.focused, "select#compare-op", "the Operation has the focus");
    assert.ok(!state.text.includes("Compare With\u2026 sets the difference now"));
    assert.strictEqual(state.dependents["compare-dims"]?.dimmed, true, "Field B dimmed: no operation picked");
  });

  // Field B itself focused when a difference with another map begins: its
  // switch, Operation, is dimmed in the same pass, so the focus goes to the
  // Compare header, not to Operation, where it would be dropped (#2685).
  for (const [kind, focus] of [
    ["GRIB Field B picker", { id: "compare-field-b", focus: true }],
    ["NetCDF Field B stepper", { selector: '#compare-dims input.slice-number[data-dim="0"]', focus: true }],
  ] as const) {
    test(`the focus on the ${kind} goes to the Compare header when Compare With… dims it (#2685)`, async () => {
      const grib = kind.startsWith("GRIB");
      const openMap = async (name: string, bytes: Buffer) => {
        if (!grib) return map(name, bytes);
        const file = path.join(dir, name);
        fs.writeFileSync(file, bytes);
        const p = await provider();
        const panel = await openReal(p, () => vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(file), FieldglassEditorProvider.viewType), "editor");
        open.push(panel);
        names.set(panel, name);
        // Drawn on its first message, or on its list: then draw the first.
        const first = await panel.waitSent(DRAWN, 0, `${name} answered`);
        if (first.type !== "gridReady") {
          const from = panel.sent.length;
          await panel.drive([{ selector: "button.inv-draw", click: true }]);
          await panel.waitSent(isType("gridReady"), from, `${name} drawn`);
        }
        return panel;
      };
      const a = await openMap(grib ? "ga.grib2" : "sa.nc", grib ? twoMessages() : steppedField(A));
      const b = await openMap(grib ? "gb.grib2" : "sb.nc", grib ? twoMessages() : steppedField(B));
      await focused(a);
      let from = a.sent.length;
      await a.drive([{ id: "compare-op", value: "a_minus_b" }]);
      await a.waitSent(isType("gridReady"), from, "A's own difference");
      const held = await a.drive([focus]);
      assert.ok(held.focused && /compare-field-b|slice-number/.test(held.focused), `Field B has the focus: ${held.focused}`);
      from = a.sent.length;
      assert.strictEqual((await compare(a, b, "difference")).result, true);
      await a.waitSent((m) => isType("gridReady")(m) && !!m.compare && typeof m.compare.view === "string", from, "the difference drawn");
      const state = await refocused(a);
      assert.strictEqual(state.focused, "summary#section-compare-summary", "the focus is on the Compare header, not dropped");
    });
  }
});
