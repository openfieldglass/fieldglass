// Compare's Field B starts on the nearest field that is not Field A (#2686).
//
// Owner decision on #2686 (2026-12-30): Field B used to start on A's own
// field, so a first A − B was zero everywhere. A slice panel's Field B now
// starts one step from A along its time axis (else its first held axis of more
// than one step), the previous step where A is on the last one. A GRIB panel's
// starts on the next message of A's parameter on A's grid, else the next on
// A's grid, else the first other message. Until the user picks Field B it
// moves with A; once picked, it stays. A new variable starts it afresh. A
// saved view keeps the Field B the user picked, and one the page chose, or a
// view that names none, starts on the field nearest A again.
//
// Driven through the real editor and panel pages and the real addon.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import { loadNative } from "../../native";
import {
  classicNetcdf,
  extensionPath,
  isType,
  type Msg,
  openEditor,
  openReal,
  type PageState,
  provider,
  type RealPanel,
  waitUntil,
} from "./real-panel";

const drawnOrRefused = (m: Msg) => m && (m.type === "gridReady" || m.type === "gridError");

/** The extension's one-message GRIB2 fixture (TMP at 2 m) as parameter
 *  `number` of category 0, at forecast hour `hour`, with its §5 reference value
 *  set to `reference`: each copy has its own identity, and a map of its own
 *  that differs from another's by the difference of their references. */
function field(number: number, hour: number, reference: number): Buffer {
  const bytes = fs.readFileSync(path.join(extensionPath(), "src", "test", "fixtures", "regular_latlon_surface.grib2"));
  let at = 16;
  while (at + 5 <= bytes.length && bytes.toString("latin1", at, at + 4) !== "7777") {
    if (bytes[at + 4] === 4) {
      bytes[at + 10] = number;
      bytes.writeUInt32BE(hour, at + 18);
    }
    if (bytes[at + 4] === 5) bytes.writeFloatBE(reference, at + 11);
    at += bytes.readUInt32BE(at);
  }
  return bytes;
}

/** TMP at +0 h, POT at +0 h, TMP at +6 h and POT at +6 h, each 10 K above the
 *  one before it. TMP and POT are on one grid, so a Field B that took the
 *  next message on the grid would be POT. */
const FOUR = () => Buffer.concat([field(0, 0, 250), field(2, 0, 260), field(0, 6, 270), field(2, 6, 280)]);

/** Open the editor on a file of `bytes` named `name`, with `presetState` as
 *  the state VS Code hands back, and wait for its first answer. */
async function editorOn(name: string, bytes: Buffer, presetState?: unknown): Promise<{ panel: RealPanel; dir: string; file: string }> {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2686-"));
  const file = path.join(dir, name);
  fs.writeFileSync(file, bytes);
  const panel = await openReal(
    await provider(),
    () => vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(file), "fieldglass.viewer"),
    "editor",
    { presetState },
  );
  const first = await panel.waitSent(drawnOrRefused, 0, "the editor's first answer");
  assert.strictEqual(first.type, "gridReady", `the editor draws its first field: ${first.error ?? ""}`);
  return { panel, dir, file };
}

/** The render requests the page sent from `from` on. */
const asks = (panel: RealPanel, from: number) => panel.received.slice(from).filter(isType("rerenderRequest"));

/** Set the Compare operation and wait for its render: the compare rider it
 *  asked with, and the answer. */
async function setOp(panel: RealPanel, op: string): Promise<{ compare: Msg; drawn: Msg; state: PageState }> {
  const asked = panel.received.length;
  const from = panel.sent.length;
  await panel.drive([{ id: "compare-op", value: op }]);
  const drawn = await panel.waitSent(isType("gridReady"), from, `the render with Compare ${op || "off"}`);
  const sent = asks(panel, asked);
  assert.ok(sent.length > 0, `Compare ${op || "off"} asked for a render`);
  return { compare: sent[sent.length - 1].compare, drawn, state: await panel.drive([]) };
}

/** Draw GRIB message `index` from the editor's list, by its group's row, or
 *  by its group's slider within the group drawn (#2293): the compare rider
 *  the page asked for it with, and the answer. */
async function drawMessage(panel: RealPanel, index: number): Promise<{ compare: Msg; drawn: Msg }> {
  const asked = panel.received.length;
  const from = panel.sent.length;
  await panel.drive([{ message: index }]);
  const drawn = await panel.waitSent((m) => isType("gridReady")(m) && m.messageIndex === index, from, `message ${index} drawn`);
  const sent = asks(panel, asked);
  assert.ok(sent.length > 0, `message ${index} was asked for`);
  return { compare: sent[sent.length - 1].compare, drawn };
}

/** Whether a map's values are all zero, read from its color range. */
const allZero = (drawn: Msg) => drawn.usedMin === 0 && drawn.usedMax === 0;

/** A slice panel on `variable` of `file`. */
async function openSlice(file: string, variable: string, presetState?: unknown): Promise<{ panel: RealPanel; close: () => void }> {
  const native = loadNative();
  assert.ok(native, "native binding required");
  const found = native.open(fs.readFileSync(file)).variables().find((v) => v.name === variable);
  assert.ok(found, `the fixture has ${variable}`);
  const p = await provider();
  const editor = await openEditor(p, file);
  const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: found.index }), undefined, { presetState });
  const close = () => {
    panel.dispose();
    editor.close();
  };
  try {
    await panel.waitSent(isType("gridReady"), 0, "the first render");
  } catch (e) {
    close();
    throw e;
  }
  return { panel, close };
}

/** Field B's positions on its steppers, by dimension, counted from 0. */
const fieldB = (state: PageState) =>
  Object.fromEntries((state.steppers?.fieldB ?? []).map((s) => [s.dim, Number(s.index) - 1]));

/** Step Field A's (`#slice-dims`) or Field B's (`#compare-dims`) stepper for
 *  `dim` to `index`, and wait for the render: its compare rider. */
async function step(panel: RealPanel, container: "#slice-dims" | "#compare-dims", dim: number, index: number): Promise<{ compare: Msg; drawn: Msg }> {
  const asked = panel.received.length;
  const from = panel.sent.length;
  await panel.drive([{ selector: `${container} .slice-slider[data-dim="${dim}"]`, value: index }]);
  const drawn = await panel.waitSent(isType("gridReady"), from, `the render with ${container} stepped`);
  const sent = asks(panel, asked);
  return { compare: sent[sent.length - 1].compare, drawn };
}

/** `temperature` is time (2) × lat × lon: Field B has one step to take. */
const DIMSCALE = () => path.join(extensionPath(), "src", "test", "fixtures", "netcdf4_dimscale.nc");
/** `sst` is time (1) × lev (1) × lat × lon: no other field of it. */
const ERSST = () => path.join(extensionPath(), "src", "test", "fixtures", "ersst_v5_187001_cdf1.nc");

/** A classic NetCDF file of `t` over lev (2) × time (3) × lat (3) × lon (4),
 *  its time axis second: every cell of a plane is 10 × lev + time, so each
 *  plane differs from every other. */
function levTime(dir: string): string {
  const file = path.join(dir, "lev_time.nc");
  const values: number[] = [];
  for (let l = 0; l < 2; l++) for (let t = 0; t < 3; t++) for (let k = 0; k < 12; k++) values.push(10 * l + t);
  fs.writeFileSync(file, classicNetcdf(
    [["lev", 2], ["time", 3], ["lat", 3], ["lon", 4]],
    [
      { name: "lev", dims: ["lev"], attrs: { units: "hPa" }, values: [850, 500] },
      { name: "time", dims: ["time"], attrs: { units: "hours since 2024-01-01 00:00:00" }, values: [0, 6, 12] },
      { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: [10, 20, 30] },
      { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: [0, 10, 20, 30] },
      { name: "t", dims: ["lev", "time", "lat", "lon"], attrs: { units: "K" }, values },
    ],
  ));
  return file;
}

/** The view Copy View as JSON puts on the clipboard (#1528), as text. */
async function copiedView(panel: RealPanel): Promise<string> {
  await vscode.env.clipboard.writeText("");
  const from = panel.sent.length;
  await panel.drive([{ id: "copy-view", click: true }]);
  const done = await panel.waitSent(isType("viewDone"), from, "the view copied");
  assert.deepStrictEqual(done.outcome, { status: "copied" });
  return vscode.env.clipboard.readText();
}

/** Open the view file `text`, written as `name` in `dir`, as Open View does. */
async function openView(dir: string, name: string, text: string): Promise<RealPanel> {
  const target = path.join(dir, name);
  fs.writeFileSync(target, text);
  const p = await provider();
  const panel = await openReal(p, () => p.openViewFile(vscode.Uri.file(target)), "panel");
  await panel.waitSent(isType("gridReady"), 0, "the view's map");
  return panel;
}

suite("Compare's Field B starts on the nearest other field (#2686)", function () {
  this.timeout(180_000);

  teardown(async () => {
    await vscode.commands.executeCommand("workbench.action.closeAllEditors");
  });

  test("GRIB: Field B starts on A's parameter at another step, and follows A until picked", async () => {
    const { panel, dir } = await editorOn("four.grib2", FOUR());
    try {
      // On first use, before Compare is on: TMP +6 h, not POT on the same grid.
      assert.strictEqual((await panel.drive([])).compareFieldB, "2", "Field B starts on TMP at +6 h");
      const { compare, drawn, state } = await setOp(panel, "a_minus_b");
      assert.deepStrictEqual(compare, { op: "a_minus_b", messageIndexB: 2 }, "the first difference is with TMP at +6 h");
      assert.strictEqual(state.compareFieldB, "2", "the picker shows it");
      assert.ok(!allZero(drawn), `A − B is not zero everywhere: ${drawn.usedMin}..${drawn.usedMax}`);
      // A difference is drawn on a range mirrored about zero.
      assert.deepStrictEqual([drawn.usedMin, drawn.usedMax], [-20, 20], "TMP +0 h minus TMP +6 h");

      // A moves to TMP +6 h: Field B follows, to the TMP before it, and the
      // request for A already names it.
      let moved = await drawMessage(panel, 2);
      assert.deepStrictEqual(moved.compare, { op: "a_minus_b", messageIndexB: 0 }, "Field B follows A to TMP +0 h");
      assert.ok(!allZero(moved.drawn), "A − B is not zero everywhere after A moved");
      assert.strictEqual((await panel.drive([])).compareFieldB, "0");
      // POT +0 h, from its own row in the list: POT +6 h.
      moved = await drawMessage(panel, 1);
      assert.deepStrictEqual(moved.compare, { op: "a_minus_b", messageIndexB: 3 }, "POT +0 h compares with POT +6 h");

      // The user picks Field B: it stays as A moves.
      let from = panel.sent.length;
      await panel.drive([{ id: "compare-field-b", value: 0 }]);
      await panel.waitSent(isType("gridReady"), from, "the render with Field B picked");
      moved = await drawMessage(panel, 3);
      assert.deepStrictEqual(moved.compare, { op: "a_minus_b", messageIndexB: 0 }, "the user's Field B is kept");
      assert.strictEqual((await panel.drive([])).compareFieldB, "0", "the picker still shows the user's pick");

      // And through a hide and show, which restores the page's saved view.
      from = panel.sent.length;
      await panel.hideShow();
      await panel.waitSent(isType("gridReady"), from, "the render after a hide and show");
      moved = await drawMessage(panel, 1);
      assert.deepStrictEqual(moved.compare, { op: "a_minus_b", messageIndexB: 0 }, "the pick survives a hide and show");
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("GRIB: a Field B the page chose still follows A after a hide and show", async () => {
    const { panel, dir } = await editorOn("four.grib2", FOUR());
    try {
      await setOp(panel, "a_minus_b");
      // A on TMP +6 h, Field B on TMP +0 h, both the page's.
      await drawMessage(panel, 2);
      const from = panel.sent.length;
      await panel.hideShow();
      const drawn = await panel.waitSent(isType("gridReady"), from, "the render after a hide and show");
      assert.strictEqual(drawn.messageIndex, 2, "A is TMP +6 h again");
      assert.strictEqual((await panel.drive([])).compareFieldB, "0", "Field B comes back where it was");
      const asked = panel.received.filter(isType("ready")).pop();
      assert.strictEqual(asked?.compare?.messageIndexB, 0, "and the page asks for it");
      const moved = await drawMessage(panel, 0);
      assert.deepStrictEqual(moved.compare, { op: "a_minus_b", messageIndexB: 2 }, "and still follows A");
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("GRIB: with no other field of A's parameter, Field B starts on the next message", async () => {
    const { panel, dir } = await editorOn("two.grib2", Buffer.concat([field(0, 0, 250), field(2, 0, 260)]));
    try {
      const { compare, drawn } = await setOp(panel, "a_minus_b");
      assert.deepStrictEqual(compare, { op: "a_minus_b", messageIndexB: 1 });
      assert.ok(!allZero(drawn), "A − B is not zero everywhere");
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("GRIB: a saved view keeps a Field B it names, and one that names none starts on the nearest", async () => {
    // A view saved before #2686 says nothing of a pick: its Field B is kept.
    const named = await editorOn("four.grib2", FOUR(), { version: 1, compare: { op: "a_minus_b", fieldB: "3" } });
    try {
      assert.strictEqual((await named.panel.drive([])).compareFieldB, "3", "the saved Field B");
      const moved = await drawMessage(named.panel, 2);
      assert.strictEqual(moved.compare.messageIndexB, 3, "kept as the user's as A moves");
    } finally {
      fs.rmSync(named.dir, { recursive: true, force: true });
    }
    await vscode.commands.executeCommand("workbench.action.closeAllEditors");
    // One saved before #2686 with Field B on A itself, where the page used to
    // start it: the page's choice, so it starts on the nearest and follows A.
    // The state the page saves, with its selection, as it was before #2686.
    const first = await editorOn("four.grib2", FOUR());
    const state: Msg = JSON.parse(JSON.stringify(await first.panel.saved()));
    fs.rmSync(first.dir, { recursive: true, force: true });
    await vscode.commands.executeCommand("workbench.action.closeAllEditors");
    assert.strictEqual(state.selection?.index, 0, "the saved state names message 0");
    delete state.compare.picked;
    state.compare.op = "a_minus_b";
    state.compare.fieldB = "0";
    delete state.compare.keyB;
    const own = await editorOn("four.grib2", FOUR(), state);
    try {
      assert.strictEqual((await own.panel.drive([])).compareFieldB, "2", "B = A starts on the nearest");
      const moved = await drawMessage(own.panel, 2);
      assert.strictEqual(moved.compare.messageIndexB, 0, "and follows A");
    } finally {
      fs.rmSync(own.dir, { recursive: true, force: true });
    }
    await vscode.commands.executeCommand("workbench.action.closeAllEditors");
    const none = await editorOn("four.grib2", FOUR(), { version: 1, compare: { op: "a_minus_b" } });
    try {
      const state = await none.panel.drive([]);
      assert.strictEqual(state.compareFieldB, "2", "a view with no Field B starts on the nearest");
      const first = none.panel.received.find(isType("ready"));
      assert.deepStrictEqual(first?.compare, { op: "a_minus_b", messageIndexB: 2 }, "and the first render compares with it");
    } finally {
      fs.rmSync(none.dir, { recursive: true, force: true });
    }
  });

  test("GRIB: an ensemble spread, a maximum or another statistic is not A's parameter", async () => {
    // palette_defaults.grib2: #0 wind direction at +0 h; #1 and #2 2 m
    // temperature; #3 the spread of the 0-6 h average direction (4.12, derived
    // 4); #4 its standard deviation (4.8, process 6); #5 the mean of the
    // average (derived 0); #6 its change (process 8); #7 a probability (4.9).
    const file = path.join(extensionPath(), "..", "crates", "fieldglass", "tests", "fixtures", "palette_defaults.grib2");
    const p = await provider();
    const editor = await openEditor(p, file);
    try {
      for (const [a, b, why] of [
        [0, "1", "no other direction at an instant: the next message on the grid"],
        [3, "4", "the spread and the mean are two parameters"],
        [4, "5", "a standard deviation and a change are two parameters"],
      ] as const) {
        const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: a }));
        try {
          await panel.waitSent(drawnOrRefused, 0, `message ${a} drawn`);
          assert.strictEqual((await panel.drive([])).compareFieldB, b, `A = message ${a}: ${why}`);
        } finally {
          panel.dispose();
        }
      }
    } finally {
      editor.close();
    }
  });

  test("NetCDF: Field B starts one time step from A, the previous one on the last, and follows A until picked", async () => {
    const { panel, close } = await openSlice(DIMSCALE(), "temperature");
    try {
      // On first use, before Compare is on.
      assert.deepStrictEqual(fieldB(await panel.drive([])), { 0: 1 }, "Field B's stepper shows time step 2");
      const { compare, drawn } = await setOp(panel, "a_minus_b");
      assert.deepStrictEqual(compare.sliceIndicesB, [1, 0, 0], "the first difference is with the next time step");
      assert.ok(!allZero(drawn), `A − B is not zero everywhere: ${drawn.usedMin}..${drawn.usedMax}`);

      // A steps to the last time: Field B follows, to the one before it.
      let moved = await step(panel, "#slice-dims", 0, 1);
      assert.deepStrictEqual(moved.compare.sliceIndicesB, [0, 0, 0], "Field B follows A to the previous step");
      assert.ok(!allZero(moved.drawn), "A − B is not zero everywhere after A moved");
      assert.deepStrictEqual(fieldB(await panel.drive([])), { 0: 0 }, "the stepper shows it");

      // The user steps Field B: it stays as A moves.
      await step(panel, "#compare-dims", 0, 1);
      moved = await step(panel, "#slice-dims", 0, 0);
      assert.deepStrictEqual(moved.compare.sliceIndicesB, [1, 0, 0], "the user's Field B is kept");
      moved = await step(panel, "#slice-dims", 0, 1);
      assert.deepStrictEqual(moved.compare.sliceIndicesB, [1, 0, 0], "still kept, though now A's own step");
      assert.deepStrictEqual(fieldB(await panel.drive([])), { 0: 1 });

      // A hide and show keeps the pick.
      let from = panel.sent.length;
      await panel.hideShow();
      await panel.waitSent(isType("gridReady"), from, "the render after a hide and show");
      moved = await step(panel, "#slice-dims", 0, 0);
      assert.deepStrictEqual(moved.compare.sliceIndicesB, [1, 0, 0], "the pick survives a hide and show");

      // A new variable starts Field B afresh, and back on temperature it
      // follows A again.
      const native = loadNative()!;
      const variables = native.open(fs.readFileSync(DIMSCALE())).variables();
      const other = variables.find((v) => v.name === "lat_bnds")!;
      const temperature = variables.find((v) => v.name === "temperature")!;
      from = panel.sent.length;
      await panel.drive([{ id: "slice-variable", value: other.index }]);
      await panel.waitSent(drawnOrRefused, from, "lat_bnds drawn");
      from = panel.sent.length;
      await panel.drive([{ id: "slice-variable", value: temperature.index }]);
      await panel.waitSent(isType("gridReady"), from, "temperature drawn again");
      assert.deepStrictEqual(fieldB(await panel.drive([])), { 0: 1 }, "Field B starts afresh on the new variable");
      moved = await step(panel, "#slice-dims", 0, 1);
      assert.deepStrictEqual(moved.compare.sliceIndicesB, [0, 0, 0], "and follows A again");
    } finally {
      close();
    }
  });

  test("NetCDF: Field B steps the time axis, not the first held axis, when time is not first", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2686-"));
    const { panel, close } = await openSlice(levTime(dir), "t");
    try {
      const { compare, drawn } = await setOp(panel, "a_minus_b");
      assert.deepStrictEqual(compare.sliceIndicesB, [0, 1, 0, 0], "one time step on, at A's level");
      // A difference is drawn on a range mirrored about zero.
      assert.deepStrictEqual([drawn.usedMin, drawn.usedMax], [-1, 1], "time 0 minus time 1, not lev 0 minus lev 1");
    } finally {
      close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("NetCDF: an axis swap that draws the stepped axis moves Field B to another", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2686-"));
    const { panel, close } = await openSlice(levTime(dir), "t");
    try {
      await setOp(panel, "a_minus_b");
      // Time becomes the Y axis, lat a held one: Field B steps lev.
      const received = panel.received.length;
      const sent = panel.sent.length;
      await panel.drive([{ id: "slice-y", value: 1 }]);
      const asked: Msg = await waitUntil(
        () => panel.received.slice(received).filter(isType("rerenderRequest")).pop(),
        "the render the swap asks for",
      );
      const drawn = await panel.waitSent(isType("gridReady"), sent, "the render after the swap");
      assert.deepStrictEqual(asked.slice && [asked.slice.yDim, asked.slice.xDim], [1, 3], "time on Y");
      assert.deepStrictEqual(asked.compare.sliceIndicesB, [1, 0, 0, 0], "Field B one level on");
      assert.ok(!allZero(drawn), `A − B is not zero everywhere: ${drawn.usedMin}..${drawn.usedMax}`);
    } finally {
      close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("NetCDF: a view saved before #2686 keeps a Field B of its own and starts one on A's slice afresh", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2686-"));
    try {
      const file = levTime(dir);
      const { panel, close } = await openSlice(file, "t");
      let saved: Msg;
      try {
        await step(panel, "#slice-dims", 1, 1);
        saved = JSON.parse(JSON.stringify(await panel.saved()));
      } finally {
        close();
      }
      delete saved.compare.picked;
      saved.compare.op = "a_minus_b";
      // Field B on A's own slice, where the page used to start it.
      saved.compare.indicesB = [0, 1, 0, 0];
      let again = await openSlice(file, "t", saved);
      try {
        assert.deepStrictEqual(fieldB(await again.panel.drive([])), { 0: 0, 1: 2 }, "B = A starts on the nearest");
      } finally {
        again.close();
      }
      // Field B elsewhere: the user's, kept.
      saved.compare.indicesB = [1, 0, 0, 0];
      again = await openSlice(file, "t", saved);
      try {
        assert.deepStrictEqual(fieldB(await again.panel.drive([])), { 0: 1, 1: 0 }, "B ≠ A is kept");
        const moved = await step(again.panel, "#slice-dims", 1, 2);
        assert.deepStrictEqual(moved.compare.sliceIndicesB, [1, 0, 0, 0], "and does not follow A");
      } finally {
        again.close();
      }
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a view file saved with Compare off lets Field B follow A; one with Compare on keeps it", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2686-"));
    try {
      // NetCDF, Compare off: the Field B the view names (time 2) is the
      // page's guess. Stepping A onto it moves it on.
      const file = levTime(dir);
      const { panel, close } = await openSlice(file, "t");
      let text: string;
      try {
        text = await copiedView(panel);
      } finally {
        close();
      }
      let back = await openView(dir, "off.fgview.json", text);
      try {
        assert.deepStrictEqual(fieldB(await back.drive([])), { 0: 0, 1: 1 }, "Field B starts a step after A");
        await step(back, "#slice-dims", 1, 1);
        const { compare, drawn } = await setOp(back, "a_minus_b");
        assert.deepStrictEqual(compare.sliceIndicesB, [0, 2, 0, 0], "Field B followed A");
        assert.ok(!allZero(drawn), `A − B is not zero everywhere: ${drawn.usedMin}..${drawn.usedMax}`);
      } finally {
        back.dispose();
      }

      // GRIB, Compare on with Field B on A itself, as the user picked: kept.
      const grib = path.join(dir, "four.grib2");
      fs.writeFileSync(grib, FOUR());
      const p = await provider();
      const editor = await openEditor(p, grib);
      const own = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
      try {
        await own.waitSent(isType("gridReady"), 0, "message 0 drawn");
        await setOp(own, "a_minus_b");
        const from = own.sent.length;
        await own.drive([{ id: "compare-field-b", value: 0 }]);
        await own.waitSent(isType("gridReady"), from, "the render with Field B on A");
        text = await copiedView(own);
      } finally {
        own.dispose();
        editor.close();
      }
      back = await openView(dir, "on.fgview.json", text);
      try {
        const state = await back.drive([]);
        assert.strictEqual(state.compareFieldB, "0", "the view's Field B, A itself, is kept");
        const ready = back.received.find(isType("ready"));
        assert.deepStrictEqual(ready?.compare, { op: "a_minus_b", messageIndexB: 0 }, "and drawn");
      } finally {
        back.dispose();
      }
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("NetCDF: with one step on every held axis, Field B is Field A", async () => {
    const { panel, close } = await openSlice(ERSST(), "sst");
    try {
      assert.deepStrictEqual(fieldB(await panel.drive([])), { 0: 0, 1: 0 }, "Field B's steppers are A's");
      const { compare, drawn, state } = await setOp(panel, "a_minus_b");
      assert.deepStrictEqual(compare.sliceIndicesB, [0, 0, 0, 0], "the difference is with A itself");
      assert.ok(allZero(drawn), "so it is zero everywhere");
      assert.ok(state.steppers?.fieldB.every((s) => s.index === "1"), "the steppers show step 1 of 1");
    } finally {
      close();
    }
  });

  test("NetCDF: a saved view that names no Field B starts it one step from the restored A", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2686-"));
    try {
      const file = levTime(dir);
      const { panel, close } = await openSlice(file, "t");
      let saved: Msg;
      try {
        await step(panel, "#slice-dims", 1, 1);
        saved = JSON.parse(JSON.stringify(await panel.saved()));
      } finally {
        close();
      }
      assert.ok(saved && saved.compare, "the page saved its view");
      delete saved.compare.indicesB;
      delete saved.compare.picked;
      saved.compare.op = "a_minus_b";
      const again = await openSlice(file, "t", saved);
      try {
        const state = await again.panel.drive([]);
        assert.strictEqual(state.steppers?.main.find((s) => s.dim === 1)?.index, "2", "A is restored at time step 2");
        assert.deepStrictEqual(fieldB(state), { 0: 0, 1: 2 }, "Field B starts on the time step after it");
        const first = again.panel.received.find(isType("ready"));
        assert.deepStrictEqual(first?.compare?.sliceIndicesB, [0, 2, 0, 0], "and the first render compares with it");
      } finally {
        again.close();
      }
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
