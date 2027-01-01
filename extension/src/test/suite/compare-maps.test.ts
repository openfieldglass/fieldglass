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
import {
  answerToRender,
  marked,
  classicNetcdf,
  isType,
  type Msg,
  openEditor,
  openReal,
  provider,
  type RealPanel,
  waitUntil,
} from "./real-panel";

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

/** Like {@link oneField}, with a second variable `w` on 6 latitudes of
 *  its own: a field `t` can't be compared with. */
function twoGrids(values: (k: number) => number): Buffer {
  const nj = NJ + 1;
  return classicNetcdf(
    [["lat", NJ], ["lon", NI], ["lat2", nj]],
    [
      { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: Array.from({ length: NJ }, (_, k) => 10 + 10 * k) },
      { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: Array.from({ length: NI }, (_, k) => 10 * k) },
      { name: "lat2", dims: ["lat2"], attrs: { units: "degrees_north" }, values: Array.from({ length: nj }, (_, k) => 10 + 10 * k) },
      { name: "t", dims: ["lat", "lon"], attrs: { units: "K" }, values: Array.from({ length: NJ * NI }, (_, k) => values(k)) },
      { name: "w", dims: ["lat2", "lon"], attrs: { units: "K" }, values: Array.from({ length: nj * NI }, (_, k) => values(k)) },
    ],
  );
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
  async function map(name: string, bytes: Buffer, column?: vscode.ViewColumn): Promise<RealPanel> {
    const file = path.join(dir, name);
    fs.writeFileSync(file, bytes);
    const p = await provider();
    const panel = await openReal(
      p,
      () => vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(file), FieldglassEditorProvider.viewType, column),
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
    // VS Code 1.85 can give the focus back to the group focused before, a
    // moment after this panel takes it: measured, its map active 7 ms after
    // the reveal and the map in the group before active again 10 ms later,
    // with nothing asked in between. So the focus is asked for again each
    // time another group takes it, until this page is drawn.
    const again = vscode.window.tabGroups.onDidChangeTabGroups(() => {
      if (vscode.window.tabGroups.activeTabGroup.viewColumn !== panel.column()) panel.takeFocus();
    });
    try {
      panel.takeFocus();
      const active = await waitUntil(() => {
        const now = p.panelCommands.active();
        return now && now.title === panel.title() && now.active ? now : undefined;
      }, `${panel.title()} to be the active map`);
      await settled(panel);
      return active;
    } finally {
      again.dispose();
    }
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

  /** The columns holding a tab of the map of `name`. */
  const tabsOf = (name: string) => {
    const uri = vscode.Uri.file(path.join(dir, name)).toString();
    return vscode.window.tabGroups.all.flatMap((g) =>
      g.tabs.filter((t) => t.input instanceof vscode.TabInputCustom && t.input.uri.toString() === uri).map(() => g.viewColumn),
    );
  };
  /** Put the focus on the editor group in `column`, as a click in it does. */
  const focusGroup = async (column: vscode.ViewColumn) => {
    const which = ["First", "Second", "Third", "Fourth"][column - 1];
    assert.ok(which, `column ${column}`);
    await vscode.commands.executeCommand(`workbench.action.focus${which}EditorGroup`);
  };

  test("a map moved beside another leaves no tab of its own behind, so a click there can't blank it (#2670)", async () => {
    const a = await map("a11.nc", oneField(A));
    const b = await map("b11.nc", oneField(B));
    await focused(a);
    const left = a.column();
    assert.ok(left !== undefined && b.column() === left, "both maps start in one column");
    assert.strictEqual((await compare(a, b, "sideBySide")).result, true);
    await settled(b);
    const right = b.column();
    assert.ok(right !== undefined && right !== left, `B beside A: A in ${left}, B in ${right}`);
    assert.strictEqual(a.column(), left, "A stays where it was");

    // A click on each tab of A's column in turn, as a user going back to
    // that column does, and then on B's column again.
    await focusGroup(left);
    const group = vscode.window.tabGroups.all.find((g) => g.viewColumn === left)!;
    for (let i = 0; i < Math.min(group.tabs.length, 9); i++) {
      await vscode.commands.executeCommand(`workbench.action.openEditorAtIndex${i + 1}`);
      await pause(300);
    }
    await focusGroup(right);
    await pause(300);

    // B is still on screen in its own column, and its tab is only there:
    // VS Code shows one webview per editor, so a second tab of B's would
    // take B's page away from the one beside A.
    assert.deepStrictEqual(tabsOf(nameOf(b)), [right], "B's one tab, beside A");
    assert.deepStrictEqual(tabsOf(nameOf(a)), [left], "A's one tab");
    assert.strictEqual(b.column(), right, "B's page beside A");
    assert.ok(b.visible(), "B on screen");
    assert.ok(a.visible(), "A on screen");

    // And B still draws, there, what it is asked to.
    await settled(b);
    const drawnB = b.sent.length;
    await b.drive([{ id: "picker-projection", value: "equirectangular" }]);
    await b.waitSent((m) => isType("gridReady")(m) && m.options?.projection === "equirectangular", drawnB, "B drawn again");
    assert.strictEqual(b.column(), right, "B's page still beside A");
  });

  /** Where every tab is, by column, for a failure to show. */
  const layout = () =>
    JSON.stringify(vscode.window.tabGroups.all.map((g) => [g.viewColumn, g.tabs.map((t) => `${t.label}${t.isActive ? "*" : ""}`)]));

  test("the tab left behind is found when the reveal renumbers its column (#2670)", async () => {
    // Column 1, and 2 over 3: a group added beside 2 takes number 3, and
    // the group B is in becomes 4.
    // From one group: set over the two an earlier test left, the same
    // layout comes out as three side by side.
    await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 0, groups: [{}] });
    await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 0, groups: [{}, { groups: [{}, {}] }] });
    try {
      const shape = (await vscode.commands.executeCommand("vscode.getEditorLayout")) as { groups: Array<{ groups?: unknown[] }> };
      assert.ok(shape.groups.length === 2 && shape.groups[1].groups?.length === 2, `1 | (2 over 3): ${JSON.stringify(shape)}`);
      const b = await map("b13.nc", oneField(B), vscode.ViewColumn.Three);
      const c = await map("c13.nc", oneField(B), vscode.ViewColumn.Three);
      const a = await map("a13.nc", oneField(A), vscode.ViewColumn.Two);
      // C in front of B, then the focus on A.
      await focused(c);
      await focused(a);
      assert.deepStrictEqual([a.column(), b.column(), c.column(), b.visible()], [2, 3, 3, false], layout());
      assert.strictEqual((await compare(a, b, "sideBySide")).result, true);
      await settled(b);
      await pause(500);
      assert.strictEqual(tabsOf(nameOf(b)).length, 1, `B's one tab: ${layout()}`);
      assert.notStrictEqual(b.column(), a.column(), layout());
      assert.deepStrictEqual([tabsOf(nameOf(a)).length, tabsOf(nameOf(c)).length], [1, 1], layout());
      assert.ok(a.visible() && b.visible() && c.visible(), layout());
      const drawnB = b.sent.length;
      await b.drive([{ id: "picker-projection", value: "equirectangular" }]);
      await b.waitSent((m) => isType("gridReady")(m) && m.options?.projection === "equirectangular", drawnB, "B drawn again");
    } finally {
      for (const p of open.splice(0)) p.dispose();
      await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 0, groups: [{}] });
    }
  });

  test("a render panel moved beside closes no tab, not even one opened elsewhere just after (#2670)", async () => {
    const a = await map("a14.nc", oneField(A));
    const d = await map("d14.nc", oneField(B));
    // B: a render panel of its own, opened from an editor of its file.
    const file = path.join(dir, "b14.nc");
    fs.writeFileSync(file, oneField(B));
    const native = loadNative();
    assert.ok(native, "native binding required");
    const t = native.open(fs.readFileSync(file)).variables().find((v) => v.name === "t")!.index;
    const p = await provider();
    const editor = await openEditor(p, file);
    const b = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: t }));
    open.push(b);
    try {
      await b.waitSent(isType("gridReady"), 0, "B drawn");
      // B behind A and D in A's column.
      const left = a.column()!;
      b.reveal(left, true);
      await waitUntil(() => (b.column() === left ? true : undefined), `B in column ${left}: ${layout()}`);
      await focused(a);
      assert.ok(!b.visible() && tabsOf(nameOf(d)).length === 1, layout());
      // The editor's own map is offered under the file's name too, before
      // the panel it opened, which is the last.
      const offered = (items: vscode.QuickPickItem[]) => [...items].reverse().find((i) => i.label === nameOf(d).replace("d14", "b14"));
      const asked = await picking([offered, mode("sideBySide")], () => vscode.commands.executeCommand<boolean>("fieldglass.compareWith"));
      assert.strictEqual(asked.result, true, JSON.stringify(asked.offered[0]?.map((i) => i.label)));
      await waitUntil(() => (b.column() !== left ? true : undefined), `B moved beside: ${layout()}`);
      // D opened in another column while a watch for B's tab would still run.
      await vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(path.join(dir, nameOf(d))), FieldglassEditorProvider.viewType, b.column());
      await waitUntil(() => (tabsOf(nameOf(d)).length === 2 ? true : undefined), `D in two columns: ${layout()}`);
      await pause(1000);
      assert.deepStrictEqual(tabsOf(nameOf(d)).sort(), [left, b.column()].sort(), `D's tab beside A kept: ${layout()}`);
    } finally {
      const uri = vscode.Uri.file(path.join(dir, nameOf(d))).toString();
      for (const g of vscode.window.tabGroups.all) {
        for (const tab of g.tabs) {
          if (g.viewColumn !== a.column() && tab.input instanceof vscode.TabInputCustom && tab.input.uri.toString() === uri) {
            await vscode.window.tabGroups.close(tab, true);
          }
        }
      }
      editor.close();
    }
  });

  /** Mark the file of `name` changed, as an edit of it does, so its tab
   *  shows it unsaved. */
  async function makeDirty(name: string): Promise<void> {
    const p = await provider();
    const uri = vscode.Uri.file(path.join(dir, name));
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const internals = p as any;
    const document = internals._editorDocs.get(uri.toString());
    assert.ok(document, `${name} is open`);
    internals._onDidChangeCustomDocument.fire({ document, label: "test edit", undo: () => undefined, redo: () => undefined });
    await waitUntil(
      () => (vscode.window.tabGroups.all.some((g) => g.tabs.some((t) => t.isDirty && t.input instanceof vscode.TabInputCustom && t.input.uri.toString() === uri.toString())) ? true : undefined),
      `${name} shown unsaved`,
    );
  }

  /** Put the unsaved file of `panel` back as it is on disk. */
  async function revertTo(panel: RealPanel): Promise<void> {
    await focused(panel);
    await vscode.commands.executeCommand("workbench.action.files.revert");
  }

  test("an unsaved map moved beside leaves no tab behind either (#2670)", async () => {
    await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 0, groups: [{}] });
    const b = await map("b15.nc", oneField(B));
    const a = await map("a15.nc", oneField(A));
    try {
      await focused(a);
      // Changed while hidden behind A.
      await makeDirty(nameOf(b));
      assert.ok(!b.visible(), layout());
      assert.strictEqual((await compare(a, b, "sideBySide")).result, true);
      await settled(b);
      await pause(500);
      assert.strictEqual(tabsOf(nameOf(b)).length, 1, `B's one tab: ${layout()}`);
      assert.ok(a.visible() && b.visible(), layout());
    } finally {
      await revertTo(b);
    }
  });

  test("two groups of the same tabs can't be told apart, and neither tab is closed (#2670)", async () => {
    // Column 1 and 3 each hold B behind A, as two editors of each file;
    // column 2 is where B opens beside A.
    await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 0, groups: [{}] });
    await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 0, groups: [{}, {}, {}] });
    const b = await map("b16.nc", oneField(B), vscode.ViewColumn.One);
    const a = await map("a16.nc", oneField(A), vscode.ViewColumn.One);
    await map("b16.nc", oneField(B), vscode.ViewColumn.Three);
    const a3 = await map("a16.nc", oneField(A), vscode.ViewColumn.Three);
    await focused(a3);
    await focused(a);
    assert.deepStrictEqual([tabsOf(nameOf(b)).sort(), a.column(), b.visible()], [[1, 3], 1, false], layout());
    assert.strictEqual((await compare(a, b, "sideBySide")).result, true);
    await settled(b);
    await pause(1000);
    assert.strictEqual(b.column(), 2, layout());
    assert.deepStrictEqual(tabsOf(nameOf(b)).sort(), [1, 2, 3], `no tab of B closed: ${layout()}`);
  });

  /** The copy of B's file on screen in a column other than A's: the one
   *  the user sees beside A. */
  const shownBeside = (a: RealPanel, copies: RealPanel[]) => {
    const shown = copies.filter((c) => c.visible() && c.column() !== a.column());
    assert.strictEqual(shown.length, 1, `one copy of B on screen beside A: ${layout()}`);
    return shown[0];
  };

  /** A on Equirectangular, and `shown` drawn on it too, as a linked map is. */
  async function projectionReaches(a: RealPanel, shown: RealPanel): Promise<void> {
    const drawnA = a.sent.length;
    const drawnB = shown.sent.length;
    await a.drive([{ id: "picker-projection", value: "equirectangular" }]);
    const onEquirect = (m: Msg) => isType("gridReady")(m) && m.options?.projection === "equirectangular";
    await a.waitSent(onEquirect, drawnA, "A on Equirectangular");
    await shown.waitSent(onEquirect, drawnB, "the copy of B on screen drawn on A's projection");
  }

  /** Run Compare With… Side by Side on `from`, picking the first map
   *  offered under `name`: with a file open twice, the copy opened first. */
  async function besideFirst(from: RealPanel, name: string): Promise<void> {
    await focused(from);
    const first = (items: vscode.QuickPickItem[]) => {
      assert.strictEqual(items.filter((i) => i.label === name).length, 2, "both copies offered");
      return items.find((i) => i.label === name);
    };
    const asked = await recordingInfo(() =>
      picking([first, mode("sideBySide")], () => vscode.commands.executeCommand<boolean>("fieldglass.compareWith")),
    );
    assert.strictEqual(asked.result.result, true);
    assert.deepStrictEqual(asked.info, [], "nothing to tell: both copies show one field");
  }

  test("with B's file open twice, the copy on screen beside A is the one linked (#2723)", async () => {
    // B hidden behind A in column 1; a second editor of B's file on screen
    // in column 2.
    await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 0, groups: [{}] });
    await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 0, groups: [{}, {}] });
    const b = await map("b17.nc", oneField(B), vscode.ViewColumn.One);
    const a = await map("a17.nc", oneField(A), vscode.ViewColumn.One);
    const copy = await map("b17.nc", oneField(B), vscode.ViewColumn.Two);
    await focused(copy);
    await focused(a);
    assert.deepStrictEqual([a.column(), b.column(), b.visible(), copy.column(), copy.visible()], [1, 1, false, 2, true], layout());
    await besideFirst(a, nameOf(b));
    await pause(500);
    const shown = shownBeside(a, [b, copy]);
    await projectionReaches(a, shown);
    assert.deepStrictEqual(tabsOf(nameOf(b)).sort(), [1, 2], `no tab of B opened or closed: ${layout()}`);
  });

  test("a copy on screen beside that shows another field is linked, and the user is told which (#2723)", async () => {
    await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 0, groups: [{}] });
    await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 0, groups: [{}, {}] });
    const bytes = oneField(B, NJ, "K", (k) => 2 * k);
    const b = await map("b20.nc", bytes, vscode.ViewColumn.One);
    const a = await map("a20.nc", oneField(A), vscode.ViewColumn.One);
    const copy = await map("b20.nc", bytes, vscode.ViewColumn.Two);
    const native = loadNative();
    assert.ok(native, "native binding required");
    const u = native.open(bytes).variables().find((v) => v.name === "u")!.index;
    const sent = copy.sent.length;
    await copy.drive([{ id: "slice-variable", value: u }]);
    await copy.waitSent(isType("gridReady"), sent, "the copy drawn on u");
    await focused(copy);
    await focused(a);
    assert.deepStrictEqual([b.visible(), copy.column(), copy.visible()], [false, 2, true], layout());
    const first = (items: vscode.QuickPickItem[]) => items.find((i) => i.label === nameOf(b));
    const asked = await recordingInfo(() =>
      picking([first, mode("sideBySide")], () => vscode.commands.executeCommand<boolean>("fieldglass.compareWith")),
    );
    assert.strictEqual(asked.result.result, true);
    assert.strictEqual(asked.info.length, 1, JSON.stringify(asked.info));
    assert.match(asked.info[0], /b20\.nc is open twice, and Side by Side links the copy on screen beside a20\.nc, which shows .*u/);
    await projectionReaches(a, copy);
  });

  test("with B's file open twice, a copy brought forward is linked, and an editor of B opened after closes nothing (#2723, #2732)", async () => {
    // B hidden behind A in column 1; a second editor of B's file hidden
    // behind C in column 2, which Side by Side brings forward.
    await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 0, groups: [{}] });
    await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 0, groups: [{}, {}, {}] });
    const b = await map("b18.nc", oneField(B), vscode.ViewColumn.One);
    const a = await map("a18.nc", oneField(A), vscode.ViewColumn.One);
    const copy = await map("b18.nc", oneField(B), vscode.ViewColumn.Two);
    const c = await map("c18.nc", oneField(B), vscode.ViewColumn.Two);
    const hiddenB = await focused(b);
    await focused(c);
    const panelA = await focused(a);
    let gone = false;
    const watching = vscode.window.tabGroups.onDidChangeTabs((e) => {
      if (e.closed.some((t) => t.input instanceof vscode.TabInputCustom && t.input.uri.toString().endsWith("/b18.nc"))) gone = true;
    });
    try {
      assert.deepStrictEqual([b.column(), b.visible(), copy.column(), copy.visible()], [1, false, 2, false], layout());
      await besideFirst(a, nameOf(b));
      await waitUntil(() => (copy.visible() || b.visible() ? true : undefined), `a copy of B on screen: ${layout()}`);
      // An editor of B's file opened in column 3 while a watch for the tab
      // left behind would still run.
      await vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(path.join(dir, nameOf(b))), FieldglassEditorProvider.viewType, vscode.ViewColumn.Three);
      await waitUntil(() => (tabsOf(nameOf(b)).length >= 3 || gone ? true : undefined), `B in column 3: ${layout()}`);
      await pause(1000);
      assert.ok(!gone, `no tab of B closed: ${layout()}`);
      assert.deepStrictEqual(tabsOf(nameOf(b)).sort(), [1, 2, 3], layout());
      assert.strictEqual(b.column(), 1, "the map picked is still open in column 1");
      await vscode.commands.executeCommand("workbench.action.focusThirdEditorGroup");
      await vscode.commands.executeCommand("workbench.action.closeActiveEditor");
      await focused(a);
      const shown = shownBeside(a, [b, copy]);
      assert.strictEqual(shown.column(), 2, layout());
      await projectionReaches(a, shown);
      // The copy picked is no longer linked with A, so its camera can't
      // drive A, nor can its Compare stop A's.
      const views = (await provider()).compareViews;
      assert.ok(!views.comparing(hiddenB), "the hidden copy of B is compared with nothing");
      assert.ok(views.comparing(panelA), "A still side by side, with the copy on screen");
    } finally {
      watching.dispose();
    }
  });

  test("a map brought forward in its own column, beside A, closes nothing when its file is opened just after (#2732)", async () => {
    // A in column 1; B behind C in column 2, the column beside, where the
    // reveal brings B's own tab forward and opens none.
    await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 0, groups: [{}] });
    await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 0, groups: [{}, {}, {}] });
    const a = await map("a21.nc", oneField(A), vscode.ViewColumn.One);
    const b = await map("b21.nc", oneField(B), vscode.ViewColumn.Two);
    const c = await map("c21.nc", oneField(B), vscode.ViewColumn.Two);
    await focused(c);
    await focused(a);
    let gone = false;
    const watching = vscode.window.tabGroups.onDidChangeTabs((e) => {
      if (e.closed.some((t) => t.input instanceof vscode.TabInputCustom && t.input.uri.toString().endsWith("/b21.nc"))) gone = true;
    });
    try {
      assert.deepStrictEqual([b.column(), b.visible()], [2, false], layout());
      assert.strictEqual((await compare(a, b, "sideBySide")).result, true);
      await waitUntil(() => (b.visible() ? true : undefined), `B on screen: ${layout()}`);
      assert.strictEqual(b.column(), 2, layout());
      await vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(path.join(dir, nameOf(b))), FieldglassEditorProvider.viewType, vscode.ViewColumn.Three);
      await waitUntil(() => (tabsOf(nameOf(b)).length >= 2 || gone ? true : undefined), `B in column 3: ${layout()}`);
      await pause(1000);
      assert.ok(!gone, `no tab of B closed: ${layout()}`);
      assert.deepStrictEqual(tabsOf(nameOf(b)).sort(), [2, 3], layout());
      await vscode.commands.executeCommand("workbench.action.focusThirdEditorGroup");
      await vscode.commands.executeCommand("workbench.action.closeActiveEditor");
      await focused(a);
      await projectionReaches(a, b);
    } finally {
      watching.dispose();
    }
  });

  test("with B's file open twice, a copy already in front beside A that can't be compared closes nothing when B's file is opened just after (#2732)", async () => {
    // B hidden behind A in column 1; a second editor of B's file in front
    // in column 2, the column beside, drawing a field on another grid. It
    // is not linked, so the reveal runs, and brings forward a tab that is
    // in front already: no tab opens or changes.
    await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 0, groups: [{}] });
    await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 0, groups: [{}, {}, {}] });
    const bytes = twoGrids(B);
    const b = await map("b22.nc", bytes, vscode.ViewColumn.One);
    const a = await map("a22.nc", oneField(A), vscode.ViewColumn.One);
    const copy = await map("b22.nc", bytes, vscode.ViewColumn.Two);
    const native = loadNative();
    assert.ok(native, "native binding required");
    const w = native.open(bytes).variables().find((v) => v.name === "w")!.index;
    const sent = copy.sent.length;
    await copy.drive([{ id: "slice-variable", value: w }]);
    await copy.waitSent(isType("gridReady"), sent, "the copy drawn on w");
    await focused(copy);
    const panelA = await focused(a);
    let gone = false;
    const watching = vscode.window.tabGroups.onDidChangeTabs((e) => {
      if (e.closed.some((t) => t.input instanceof vscode.TabInputCustom && t.input.uri.toString().endsWith("/b22.nc"))) gone = true;
    });
    try {
      assert.deepStrictEqual([b.column(), b.visible(), copy.column(), copy.visible()], [1, false, 2, true], layout());
      const first = (items: vscode.QuickPickItem[]) => items.find((i) => i.label === nameOf(b) && i.detail === "On the same grid");
      const asked = await recordingInfo(() =>
        picking([first, mode("sideBySide")], () => vscode.commands.executeCommand<boolean>("fieldglass.compareWith")),
      );
      assert.strictEqual(asked.result.result, true);
      await pause(500);
      assert.deepStrictEqual(tabsOf(nameOf(b)).sort(), [1, 2], `no tab of B opened: ${layout()}`);
      // An editor of B's file opened in column 3 within the 5 s a watch
      // for the tab left behind would run.
      await vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(path.join(dir, nameOf(b))), FieldglassEditorProvider.viewType, vscode.ViewColumn.Three);
      await waitUntil(() => (tabsOf(nameOf(b)).length >= 3 || gone ? true : undefined), `B in column 3: ${layout()}`);
      await pause(300);
      assert.ok(!gone, `no tab of B closed when B's file opened in column 3: ${layout()}`);
      // And the map picked shown in its own column, still within the 5 s:
      // its view state changes, but it has not moved.
      b.takeFocus();
      await waitUntil(() => (b.visible() || gone ? true : undefined), `B on screen in column 1: ${layout()}`);
      await pause(1000);
      assert.ok(!gone, `no tab of B closed: ${layout()}`);
      assert.deepStrictEqual(tabsOf(nameOf(b)).sort(), [1, 2, 3], layout());
      assert.strictEqual(b.column(), 1, "the map picked is still open in column 1");
      const views = (await provider()).compareViews;
      assert.ok(views.comparing(panelA), "A still side by side with the map picked");
      await vscode.commands.executeCommand("workbench.action.focusThirdEditorGroup");
      await vscode.commands.executeCommand("workbench.action.closeActiveEditor");
    } finally {
      watching.dispose();
    }
  });

  test("with B's file open twice and a copy in front beside A, a copy brought forward elsewhere after is not linked (#2732)", async () => {
    // B hidden behind A in column 1; a second editor of B's file in front
    // in column 2, the column beside, on a field that can't be compared; a
    // third, which can, hidden behind C in column 3. The reveal changes no
    // tab. The user then brings the third forward, which Side by Side did
    // not do.
    await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 0, groups: [{}] });
    await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 0, groups: [{}, {}, {}] });
    const bytes = twoGrids(B);
    const b = await map("b23.nc", bytes, vscode.ViewColumn.One);
    const a = await map("a23.nc", oneField(A), vscode.ViewColumn.One);
    const copy = await map("b23.nc", bytes, vscode.ViewColumn.Two);
    const third = await map("b23.nc", bytes, vscode.ViewColumn.Three);
    const c = await map("c23.nc", oneField(B), vscode.ViewColumn.Three);
    const native = loadNative();
    assert.ok(native, "native binding required");
    const w = native.open(bytes).variables().find((v) => v.name === "w")!.index;
    const sent = copy.sent.length;
    await copy.drive([{ id: "slice-variable", value: w }]);
    await copy.waitSent(isType("gridReady"), sent, "the copy drawn on w");
    // The two copies share a title, so each panel is told by its column.
    const panelOf = async (copyOf: RealPanel) => {
      await focused(copyOf);
      const p = await provider();
      return waitUntil(() => {
        const now = p.panelCommands.active();
        return now && now.title === copyOf.title() && now.viewColumn === copyOf.column() ? now : undefined;
      }, `the panel in column ${copyOf.column()}`);
    };
    const panelB = await panelOf(b);
    const panelThird = await panelOf(third);
    assert.notStrictEqual(panelB, panelThird);
    await focused(c);
    await focused(copy);
    const panelA = await focused(a);
    assert.deepStrictEqual(
      [b.column(), b.visible(), copy.column(), copy.visible(), third.column(), third.visible()],
      [1, false, 2, true, 3, false],
      layout(),
    );
    const first = (items: vscode.QuickPickItem[]) => {
      const same = items.filter((i) => i.label === nameOf(b) && i.detail === "On the same grid");
      assert.strictEqual(same.length, 2, "the two copies that can be compared offered");
      return same[0];
    };
    const asked = await recordingInfo(async () => {
      const r = await picking([first, mode("sideBySide")], () => vscode.commands.executeCommand<boolean>("fieldglass.compareWith"));
      await pause(300);
      assert.deepStrictEqual(tabsOf(nameOf(b)).sort(), [1, 2, 3], `no tab of B opened: ${layout()}`);
      await vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(path.join(dir, nameOf(b))), FieldglassEditorProvider.viewType, vscode.ViewColumn.Three);
      await waitUntil(() => (third.visible() ? true : undefined), `the third copy in front in column 3: ${layout()}`);
      await pause(1000);
      return r;
    });
    assert.strictEqual(asked.result.result, true);
    const views = (await provider()).compareViews;
    assert.ok(views.comparing(panelB), "A still linked with the map picked");
    assert.ok(!views.comparing(panelThird), "the copy the user brought forward is linked with nothing");
    assert.ok(views.comparing(panelA));
    assert.deepStrictEqual(asked.info, [], "nothing told: Side by Side moved nothing");
    assert.deepStrictEqual(tabsOf(nameOf(b)).sort(), [1, 2, 3], `no tab of B closed: ${layout()}`);
  });

  test("a copy in front in a column not beside A doesn't stop the copy beside being linked when it comes forward (#2723, #2732)", async () => {
    // B hidden behind A in column 1; a copy that can be compared hidden
    // behind C in column 2, the column beside; a copy that can't, in front
    // in column 3. The reveal brings column 2's copy forward.
    await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 0, groups: [{}] });
    await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 0, groups: [{}, {}, {}] });
    const bytes = twoGrids(B);
    const b = await map("b25.nc", bytes, vscode.ViewColumn.One);
    const a = await map("a25.nc", oneField(A), vscode.ViewColumn.One);
    const beside = await map("b25.nc", bytes, vscode.ViewColumn.Two);
    const c = await map("c25.nc", oneField(B), vscode.ViewColumn.Two);
    const far = await map("b25.nc", bytes, vscode.ViewColumn.Three);
    const native = loadNative();
    assert.ok(native, "native binding required");
    const w = native.open(bytes).variables().find((v) => v.name === "w")!.index;
    const sent = far.sent.length;
    await far.drive([{ id: "slice-variable", value: w }]);
    await far.waitSent(isType("gridReady"), sent, "the far copy drawn on w");
    await focused(c);
    await focused(far);
    const panelA = await focused(a);
    assert.deepStrictEqual(
      [b.column(), b.visible(), beside.column(), beside.visible(), far.column(), far.visible()],
      [1, false, 2, false, 3, true],
      layout(),
    );
    const first = (items: vscode.QuickPickItem[]) => items.find((i) => i.label === nameOf(b) && i.detail === "On the same grid");
    const asked = await recordingInfo(() => picking([first, mode("sideBySide")], () => vscode.commands.executeCommand<boolean>("fieldglass.compareWith")));
    assert.strictEqual(asked.result.result, true);
    await waitUntil(() => (beside.visible() ? true : undefined), `the copy beside A in front: ${layout()}`);
    await pause(500);
    assert.ok((await provider()).compareViews.comparing(panelA));
    assert.deepStrictEqual(tabsOf(nameOf(b)).sort(), [1, 2, 3], `no tab of B opened or closed: ${layout()}`);
    // The copy on screen beside A is the one linked: it follows A.
    await projectionReaches(a, beside);
  });

  test("the tab left behind is closed though the column B opens in holds the same tabs (#2732)", async () => {
    // Column 1: A, then B. Column 2: a second editor of A's file alone,
    // after which B opens, so both columns hold A's file then B's.
    await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 0, groups: [{}] });
    await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 0, groups: [{}, {}] });
    const a = await map("a24.nc", oneField(A), vscode.ViewColumn.One);
    const b = await map("b24.nc", oneField(B), vscode.ViewColumn.One);
    await map("a24.nc", oneField(A), vscode.ViewColumn.Two);
    await focused(a);
    assert.deepStrictEqual([a.column(), b.column(), b.visible(), tabsOf(nameOf(a)).sort()], [1, 1, false, [1, 2]], layout());
    assert.strictEqual((await compare(a, b, "sideBySide")).result, true);
    await waitUntil(() => (b.visible() && b.column() === 2 ? true : undefined), `B beside A: ${layout()}`);
    await pause(1000);
    assert.deepStrictEqual(tabsOf(nameOf(b)), [2], `B's one tab, beside A: ${layout()}`);
    assert.deepStrictEqual(tabsOf(nameOf(a)).sort(), [1, 2], layout());
    assert.ok(b.visible() && a.visible(), layout());
  });

  test("a render panel moved beside an editor of its own file is the one linked (#2723)", async () => {
    // B: a render panel behind A in column 1; an editor of B's file on
    // screen in column 2. The render panel is no copy of that editor.
    await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 0, groups: [{}] });
    await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 0, groups: [{}, {}] });
    const a = await map("a19.nc", oneField(A), vscode.ViewColumn.One);
    const editorB = await map("b19.nc", oneField(B), vscode.ViewColumn.Two);
    const native = loadNative();
    assert.ok(native, "native binding required");
    const file = path.join(dir, nameOf(editorB));
    const t = native.open(fs.readFileSync(file)).variables().find((v) => v.name === "t")!.index;
    const p = await provider();
    const opener = await openEditor(p, file);
    const b = await openReal(p, () => opener.send({ type: "renderVariable", variableIndex: t }));
    open.push(b);
    try {
      await b.waitSent(isType("gridReady"), 0, "B drawn");
      b.reveal(vscode.ViewColumn.One, true);
      await waitUntil(() => (b.column() === 1 ? true : undefined), `B in column 1: ${layout()}`);
      await focused(editorB);
      await focused(a);
      assert.deepStrictEqual([b.visible(), editorB.column(), editorB.visible()], [false, 2, true], layout());
      // The render panel is offered last under the file's name.
      const last = (items: vscode.QuickPickItem[]) => [...items].reverse().find((i) => i.label === nameOf(editorB));
      await focused(a);
      const asked = await picking([last, mode("sideBySide")], () => vscode.commands.executeCommand<boolean>("fieldglass.compareWith"));
      assert.strictEqual(asked.result, true);
      await waitUntil(() => (b.visible() && b.column() !== a.column() ? true : undefined), `B moved beside: ${layout()}`);
      await settled(b);
      await projectionReaches(a, b);
    } finally {
      opener.close();
    }
  });
});
