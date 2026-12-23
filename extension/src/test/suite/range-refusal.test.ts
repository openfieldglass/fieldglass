// A color range Rust refuses is shown at the min/max fields (#1155).
//
// The panel used to drop a manual range it judged wrong (both ends needed,
// `max > min`) and draw the automatic one instead, so a typo looked like the
// field's own colors. Now each end is sent as typed, Rust applies the one
// rule both hosts follow, and a refusal comes back as fields on the error
// (`rangeRefusal`): the panel writes Rust's words under the fields and marks
// the one it names. The log toggle's self-heal reads the refusal's code rather
// than matching "log10" in the text.
//
// Driven through the real panel, whose own script runs in a real webview.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import { loadNative } from "../../native";
import {
  answerToRender,
  marked,
  classicNetcdf,
  type Editor,
  extensionPath,
  isType,
  type Msg,
  openEditor,
  openReal,
  provider,
  type RealPanel,
  waitUntil,
} from "./real-panel";

const FIXTURE = path.join(extensionPath(), "src", "test", "fixtures", "regular_latlon_surface.grib2");

const MANUAL = { selector: 'input[name="range-mode"][value="manual"]', checked: true };

/** Drive `actions`, then wait for the render answer `pred` picks out. Each
 *  control's change asks for a render of its own, so the answers to the
 *  steps in between arrive first. */
async function answer(panel: RealPanel, actions: object[], pred: (m: Msg) => boolean, what: string): Promise<Msg> {
  const from = panel.sent.length;
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  await panel.drive(actions as any);
  return panel.waitSent(pred, from, what);
}

/** A refusal about `end`. */
const refusedAt = (end: string, given?: number) => (m: Msg) =>
  m.type === "gridError" && m.rangeRefusal?.end === end && (given === undefined || m.rangeRefusal?.given === given);

suite("A refused color range is shown at its fields (#1155)", function () {
  this.timeout(120_000);

  test("an inverted range, one end past the data, and a fixed range", async () => {
    const p = await provider();
    const editor = await openEditor(p, FIXTURE);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
    try {
      const first = await panel.waitSent(isType("gridReady"), 0, "the first render");
      const hi: number = first.usedMax;
      // Contours on, so a refused range has a second place it could be said.
      await answer(panel, [{ id: "overlay-contours", checked: true }], isType("contourReady"), "the contours");

      // Both ends typed, the wrong way round: refused naming both, and both
      // fields marked.
      let got = await answer(
        panel,
        [MANUAL, { id: "range-min", value: 300 }, { id: "range-max", value: 200 }],
        refusedAt("both"),
        "the inverted range refused, not drawn on the auto range",
      );
      assert.deepStrictEqual(
        [got.rangeRefusal?.reason, got.rangeRefusal?.end],
        ["inverted", "both"],
        "the refusal arrives as fields",
      );
      let state = await panel.drive([]);
      assert.strictEqual(state.rangeNote, "minimum 300 is not below maximum 200; set a minimum below the maximum");
      assert.deepStrictEqual(state.rangeInvalid, ["range-min", "range-max"]);
      // Said once: the status line points at the fields, and contours, which
      // share the range, are dropped rather than refused in the same words,
      // even when their own control asks for them again.
      assert.strictEqual(state.status, "Color range not drawn: see the range fields");
      const asked = panel.received.length;
      const told = panel.sent.length;
      state = await panel.drive([{ id: "contour-interval", value: 5 }]);
      assert.strictEqual(state.contourStatus, "", "no contour error repeats the refusal");
      assert.ok(
        !panel.received.slice(asked).some(isType("contourRequest")),
        "no contours are asked for over a refused range",
      );
      assert.ok(!panel.sent.slice(told).some(isType("contourError")));
      await panel.drive([{ id: "contour-interval", value: "" }]);

      // A minimum past the data's maximum, with the maximum left blank: the
      // other end came from the data, and the message says so.
      const past = Math.ceil(hi) + 1000;
      got = await answer(
        panel,
        [{ id: "range-max", value: "" }, { id: "range-min", value: past }],
        refusedAt("min", past),
        "the minimum past the data refused",
      );
      assert.deepStrictEqual([got.rangeRefusal?.end, got.rangeRefusal?.given], ["min", past]);
      state = await panel.drive([]);
      assert.ok(state.rangeNote?.includes("(taken from the data); set a maximum too"), String(state.rangeNote));
      assert.deepStrictEqual(state.rangeInvalid, ["range-min"], "only the minimum is marked");

      // One end alone, inside the data, draws: the other comes from the
      // field, and the note and the marks go.
      const lo = Math.floor(hi) - 10;
      got = await answer(
        panel,
        [{ id: "range-min", value: lo }],
        (m: Msg) => m.type === "gridReady" && m.usedMin === lo,
        "one manual end drawn, not dropped",
      );
      assert.deepStrictEqual([got.usedMin, got.usedMax], [lo, hi]);
      assert.strictEqual(got.range.rangeSource, "manual_min");
      state = await panel.drive([]);
      assert.strictEqual(state.rangeNote, null);
      assert.deepStrictEqual(state.rangeInvalid, []);
    } finally {
      panel.dispose();
      editor.close();
    }
  });

  test("text a number field cannot parse is refused at its field, not drawn on the data (#1341)", async () => {
    const p = await provider();
    const editor = await openEditor(p, FIXTURE);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      // The first render filled both fields with the data's ends; empty them,
      // so a blank end is what Manual starts from.
      await answer(
        panel,
        [MANUAL, { id: "range-min", value: "" }, { id: "range-max", value: "" }],
        (m: Msg) => m.type === "gridReady" && m.range.rangeSource === "auto",
        "Manual with both ends empty, drawn from the data",
      );
      // 1e999 overflows a double, and a lone minus sign or an e is not a
      // number at all: each reads as '' with validity.badInput set.
      for (const [id, end, word] of [
        ["range-max", "max", "maximum"],
        ["range-min", "min", "minimum"],
      ]) {
        for (const text of ["1e999", "-", "e"]) {
          const from = panel.sent.length;
          await panel.drive([{ id, type: text }]);
          const got = await panel.waitSent(refusedAt(end), from, `${text} refused at ${id}`);
          assert.strictEqual(got.rangeRefusal?.reason, "not_finite", text);
          const state = await panel.drive([]);
          assert.ok(
            state.rangeNote?.includes(`the ${word} `) && state.rangeNote.includes("is not a number"),
            `${text}: ${state.rangeNote}`,
          );
          assert.deepStrictEqual(state.rangeInvalid, [id], `${text}: only ${id} is marked`);
          assert.ok(
            !panel.sent.slice(from).some(isType("gridReady")),
            `${text}: nothing was drawn on the automatic range`,
          );
        }
        // Clearing the field on purpose still means "from the data".
        const cleared = await answer(
          panel,
          [{ id, value: "" }],
          (m: Msg) => m.type === "gridReady",
          `${id} cleared, drawn from the data`,
        );
        assert.strictEqual(cleared.range.rangeSource, "auto");
        const state = await panel.drive([]);
        assert.strictEqual(state.rangeNote, null);
        assert.deepStrictEqual(state.rangeInvalid, []);
      }
    } finally {
      panel.dispose();
      editor.close();
    }
  });

  // The field's own value stays '' for text it cannot parse, so the browser
  // fires no change on leaving it or on deleting it. The panel reads the field
  // as the user leaves it (#1341).
  const NOT_A_NUMBER = "the maximum is not a number; set a number or clear it";

  /** A Manual panel with both ends emptied, drawn from the data. */
  async function manualEmpty(panel: RealPanel): Promise<void> {
    await panel.waitSent(isType("gridReady"), 0, "the first render");
    await answer(
      panel,
      [MANUAL, { id: "range-min", value: "" }, { id: "range-max", value: "" }],
      (m: Msg) => m.type === "gridReady" && m.range.rangeSource === "auto",
      "Manual with both ends empty",
    );
  }

  test("leaving a field holding text it cannot parse is refused, with no change event (#1341)", async () => {
    const p = await provider();
    const editor = await openEditor(p, FIXTURE);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
    try {
      await manualEmpty(panel);
      const from = panel.sent.length;
      const asked = panel.received.length;
      await panel.drive([{ id: "range-max", keys: "-" }]);
      assert.ok(
        !panel.received.slice(asked).some(isType("rerenderRequest")),
        "nothing is asked for while typing",
      );
      await panel.drive([{ id: "range-max", blur: true }]);
      await panel.waitSent(refusedAt("max"), from, "- refused on leaving Max");
      const state = await panel.drive([]);
      assert.strictEqual(state.rangeNote, NOT_A_NUMBER);
      assert.deepStrictEqual(state.rangeInvalid, ["range-max"]);
      assert.ok(!panel.sent.slice(from).some(isType("gridReady")), "nothing was drawn on the automatic range");
      // Enter reads the field the same way.
      const again = panel.sent.length;
      await panel.drive([
        { id: "range-max", keys: "e" },
        { id: "range-max", key: "Enter" },
      ]);
      await panel.waitSent(refusedAt("max"), again, "e refused on Enter");
    } finally {
      panel.dispose();
      editor.close();
    }
  });

  test("a bad entry is refused again after Auto's prefill rewrote the field (#1341)", async () => {
    const p = await provider();
    const editor = await openEditor(p, FIXTURE);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
    try {
      await manualEmpty(panel);
      let from = panel.sent.length;
      await panel.drive([
        { id: "range-max", keys: "-" },
        { id: "range-max", blur: true },
      ]);
      await panel.waitSent(refusedAt("max"), from, "the first refusal");
      // Auto draws and fills Max with the data's end, with no event of its
      // own. Back on Manual, the field is typed over and left again.
      await answer(
        panel,
        [{ selector: 'input[name="range-mode"][value="auto"]', checked: true }],
        (m: Msg) => m.type === "gridReady" && m.range.rangeSource === "auto",
        "Auto drawn",
      );
      await answer(panel, [MANUAL], isType("gridReady"), "Manual drawn on the filled ends");
      from = panel.sent.length;
      await panel.drive([
        { id: "range-max", keys: "-" },
        { id: "range-max", blur: true },
      ]);
      await panel.waitSent(refusedAt("max"), from, "refused again");
      assert.strictEqual((await panel.drive([])).rangeNote, NOT_A_NUMBER);
      assert.ok(!panel.sent.slice(from).some(isType("gridReady")), "the data's end was not drawn");
    } finally {
      panel.dispose();
      editor.close();
    }
  });

  test("deleting the refused text and leaving the field draws on the data again (#1341)", async () => {
    const p = await provider();
    const editor = await openEditor(p, FIXTURE);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
    try {
      await manualEmpty(panel);
      const from = panel.sent.length;
      await panel.drive([
        { id: "range-max", keys: "-" },
        { id: "range-max", blur: true },
      ]);
      await panel.waitSent(refusedAt("max"), from, "the refusal");
      const got = await answer(
        panel,
        [
          { id: "range-max", keys: "" },
          { id: "range-max", blur: true },
        ],
        (m: Msg) => m.type === "gridReady",
        "drawn on the data once the text is deleted",
      );
      assert.strictEqual(got.range.rangeSource, "auto");
      const state = await panel.drive([]);
      assert.strictEqual(state.rangeNote, null);
      assert.deepStrictEqual(state.rangeInvalid, []);
    } finally {
      panel.dispose();
      editor.close();
    }
  });

  test("typing -5 passes through a lone minus sign without a refusal (#1341)", async () => {
    const p = await provider();
    const editor = await openEditor(p, FIXTURE);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
    try {
      await manualEmpty(panel);
      const from = panel.sent.length;
      const asked = panel.received.length;
      await panel.drive([{ id: "range-min", keys: "-" }]);
      let state = await panel.drive([]);
      assert.strictEqual(state.rangeNote, null, "no refusal while a minus sign is all there is");
      await panel.drive([{ id: "range-min", keys: "5" }]);
      assert.ok(
        !panel.received.slice(asked).some(isType("rerenderRequest")),
        "nothing is asked for before the field is left",
      );
      const got = await answer(
        panel,
        [{ id: "range-min", blur: true }],
        (m: Msg) => m.type === "gridReady",
        "-5 drawn",
      );
      assert.strictEqual(got.usedMin, -5);
      assert.strictEqual(got.range.rangeSource, "manual_min");
      state = await panel.drive([]);
      assert.strictEqual(state.rangeNote, null);
      assert.ok(!panel.sent.slice(from).some(isType("gridError")), "no refusal at any point");
    } finally {
      panel.dispose();
      editor.close();
    }
  });

  test("log10 on a field with no positive floor drops back to linear, by the refusal's code", async () => {
    const p = await provider();
    // Two copies of one message: A − B is zero everywhere, a floor log10
    // has no logarithm for.
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1155-"));
    const file = path.join(dir, "pair.grib2");
    const bytes = fs.readFileSync(FIXTURE);
    fs.writeFileSync(file, Buffer.concat([bytes, bytes]));
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      let got = await answer(
        panel,
        [{ id: "scale-log", checked: true }],
        (m: Msg) => m.type === "gridReady" && m.options.scaleMode === "log10",
        "the field drawn on log10, having a positive floor",
      );

      const from = panel.sent.length;
      await panel.drive([
        { id: "compare-op", value: "a_minus_b" },
        { id: "compare-field-b", value: 1 },
      ]);
      const refused = await panel.waitSent(isType("gridError"), from, "the refused log10 difference");
      assert.strictEqual(refused.rangeRefusal?.reason, "log10_not_positive");
      got = await panel.waitSent(
        (m: Msg) => m.type === "gridReady" && m.options.scaleMode === undefined,
        from,
        "the linear redraw",
      );
      assert.strictEqual(got.options.scaleMode, undefined, "drawn linearly");
      const state = await panel.drive([]);
      assert.strictEqual(state.rangeNote, null, "an automatic range is healed, not reported at the fields");
    } finally {
      panel.dispose();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  // A fixture pair on two grids, so a Compare of them fails before the range
  // is read (#1174).
  function twoGrids(): { dir: string; file: string } {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1174-"));
    const file = path.join(dir, "two-grids.grib2");
    const other = path.join(extensionPath(), "src", "test", "fixtures", "eta_lambert_msg0.grib2");
    fs.writeFileSync(file, Buffer.concat([fs.readFileSync(FIXTURE), fs.readFileSync(other)]));
    return { dir, file };
  }

  test("a render error that is not about the range leaves the standing refusal up (#1174)", async () => {
    const p = await provider();
    const { dir, file } = twoGrids();
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      await answer(
        panel,
        [MANUAL, { id: "range-min", value: 300 }, { id: "range-max", value: 290 }],
        refusedAt("both"),
        "the inverted range refused",
      );
      // Field B on another grid: combined_field fails before the range is read.
      const from = panel.sent.length;
      await panel.drive([
        { id: "compare-op", value: "a_minus_b" },
        { id: "compare-field-b", value: 1 },
      ]);
      const err = await panel.waitSent(
        (m: Msg) => m.type === "gridError" && !m.rangeRefusal,
        from,
        "the different-grid error, which carries no range refusal",
      );
      assert.ok(err.error, "an error about the grids");
      let state = await panel.drive([]);
      assert.strictEqual(state.rangeNote, "minimum 300 is not below maximum 290; set a minimum below the maximum");
      assert.deepStrictEqual(state.rangeInvalid, ["range-min", "range-max"], "the fields are still marked");
      // The refusal still stands, so contours are not asked for with the bad range.
      const asked = panel.received.length;
      state = await panel.drive([{ id: "overlay-contours", checked: true }]);
      assert.ok(!panel.received.slice(asked).some(isType("contourRequest")), "no contours over a refused range");
      assert.strictEqual(state.rangeNote !== null, true, "the note is still up after ticking Contours");

      // Editing the range fields ends it: the refusal was said of the old values.
      await panel.drive([{ id: "range-min", value: 200 }]);
      state = await panel.drive([]);
      assert.strictEqual(state.rangeNote, null);
      assert.deepStrictEqual(state.rangeInvalid, []);
    } finally {
      panel.dispose();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("Export PNG while the range is refused says so and exports nothing (#1174)", async () => {
    const p = await provider();
    const editor = await openEditor(p, FIXTURE);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
    // The last step exports for real: answer the save dialog, which would
    // otherwise stay open and keep the window's focus for every later suite.
    const savedDialog = vscode.window.showSaveDialog;
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (vscode.window as any).showSaveDialog = () => Promise.resolve(undefined);
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      await answer(
        panel,
        [MANUAL, { id: "range-min", value: 300 }, { id: "range-max", value: 290 }],
        refusedAt("both"),
        "the inverted range refused",
      );
      const asked = panel.received.length;
      let state = await panel.drive([{ id: "export-png", click: true }]);
      assert.ok(!panel.received.slice(asked).some(isType("exportPng")), "no PNG is written of the old picture");
      assert.ok(state.exportStatus.startsWith("Export failed:"), state.exportStatus);
      assert.ok(state.exportStatus.includes("range fields"), state.exportStatus);

      // Fixing the range clears the line; the export then goes ahead.
      await answer(panel, [{ id: "range-min", value: 200 }], (m: Msg) => m.type === "gridReady", "the redraw");
      state = await panel.drive([]);
      assert.strictEqual(state.exportStatus, "");
      const before = panel.received.length;
      const sentBefore = panel.sent.length;
      await panel.drive([{ id: "export-png", click: true }]);
      assert.ok(panel.received.slice(before).some(isType("exportPng")), "export works once the range holds");
      // Wait for the host's answer, so the save dialog has been asked (and
      // answered by the stub) before the stub is put back. Otherwise the real
      // dialog can open after the test and hold the window's focus.
      const done = await panel.waitSent(isType("exportPngDone"), sentBefore, "the PNG export's outcome");
      assert.strictEqual(done.outcome?.status, "canceled");
    } finally {
      vscode.window.showSaveDialog = savedDialog;
      panel.dispose();
      editor.close();
    }
  });

  // Clicking Export PNG takes focus from a range field, so the field's blur (or
  // change) asks for a render just before the click runs. Driven as one script
  // the page sees the same order: keys, blur, click, with no wait between.
  test("Export PNG clicked straight from a field holding text it cannot parse saves nothing of the old picture (#1374)", async () => {
    const p = await provider();
    const editor = await openEditor(p, FIXTURE);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
    const savedDialog = vscode.window.showSaveDialog;
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (vscode.window as any).showSaveDialog = () => Promise.resolve(undefined);
    try {
      await manualEmpty(panel);
      const from = panel.sent.length;
      const asked = panel.received.length;
      await panel.drive([
        { id: "range-max", keys: "-" },
        { id: "range-max", blur: true },
        { id: "export-png", click: true },
      ]);
      await panel.waitSent(refusedAt("max"), from, "- refused on leaving Max");
      // The export, having waited for the answer, saw the refusal.
      const state = await panel.drive([]);
      assert.ok(state.exportStatus.startsWith("Export failed:"), state.exportStatus);
      assert.ok(state.exportStatus.includes("range fields"), state.exportStatus);
      assert.ok(!panel.received.slice(asked).some(isType("exportPng")), "no PNG is written of the old picture");
    } finally {
      vscode.window.showSaveDialog = savedDialog;
      panel.dispose();
      editor.close();
    }
  });

  test("Export PNG clicked straight from a field with a new value saves the picture drawn on it (#1374)", async () => {
    const p = await provider();
    const editor = await openEditor(p, FIXTURE);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
    const savedDialog = vscode.window.showSaveDialog;
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (vscode.window as any).showSaveDialog = () => Promise.resolve(undefined);
    try {
      await manualEmpty(panel);
      const from = panel.sent.length;
      const asked = panel.received.length;
      await panel.drive([
        { id: "range-max", keys: "300" },
        { id: "range-max", blur: true },
        { id: "export-png", click: true },
      ]);
      await panel.waitSent((m: Msg) => m.type === "gridReady" && m.usedMax === 300, from, "the picture drawn on 300");
      const first = await waitUntil(() => panel.received.slice(asked).find(isType("exportPng")), "the exported PNG");
      await panel.waitSent(isType("exportPngDone"), from, "the PNG export's outcome");

      // Once everything has settled, an export of the same panel is the same
      // picture: the early click did not save the one from before 300.
      const settled = panel.received.length;
      const sentSettled = panel.sent.length;
      await panel.drive([{ id: "export-png", click: true }]);
      const second = await waitUntil(() => panel.received.slice(settled).find(isType("exportPng")), "the settled PNG");
      await panel.waitSent(isType("exportPngDone"), sentSettled, "the second export's outcome");
      assert.strictEqual(first.dataUrl, second.dataUrl, "the early export is the picture drawn on 300");
    } finally {
      vscode.window.showSaveDialog = savedDialog;
      panel.dispose();
      editor.close();
    }
  });

  test("a Manual log10 refusal read off the data goes when the field changes and the new render fails for another reason (#1186)", async () => {
    const p = await provider();
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1174-"));
    const file = path.join(dir, "three.grib2");
    const a = fs.readFileSync(FIXTURE);
    const other = fs.readFileSync(path.join(extensionPath(), "src", "test", "fixtures", "eta_lambert_msg0.grib2"));
    fs.writeFileSync(file, Buffer.concat([a, a, other]));
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
    // The test ends with an export click, which asks for a save dialog: answer
    // it, or a real native dialog opens and keeps the window's focus.
    const savedDialog = vscode.window.showSaveDialog;
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (vscode.window as any).showSaveDialog = () => Promise.resolve(undefined);
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      // Manual, the minimum left to the data, log on: drawn, the floor is positive.
      await answer(
        panel,
        [MANUAL, { id: "range-min", value: "" }, { id: "range-max", value: 400 }, { id: "scale-log", checked: true }],
        (m: Msg) => m.type === "gridReady" && m.options.scaleMode === "log10",
        "log10 drawn",
      );
      // A minus A is zero: the data's minimum has no logarithm, and Manual keeps the refusal.
      await answer(
        panel,
        [{ id: "compare-op", value: "a_minus_b" }, { id: "compare-field-b", value: 1 }],
        (m: Msg) => m.type === "gridError" && m.rangeRefusal?.reason === "log10_not_positive",
        "the log10 refusal under a Manual range",
      );
      let state = await panel.drive([]);
      assert.notStrictEqual(state.rangeNote, null, "the refusal is up");
      // Field B on another grid: the render fails for a reason that is not the
      // range, and the refusal was read off the data of a field no longer
      // chosen, so it goes (#1186).
      const from = panel.sent.length;
      await panel.drive([{ id: "compare-field-b", value: 2 }]);
      await panel.waitSent((m: Msg) => m.type === "gridError" && !m.rangeRefusal, from, "the different-grid error");
      const receivedBefore = panel.received.length;
      state = await panel.drive([{ id: "export-png", click: true }]);
      assert.strictEqual(state.rangeNote, null);
      assert.deepStrictEqual(state.rangeInvalid, []);
      assert.ok(!state.exportStatus.includes("range fields"), "export is not blocked by a range refusal about another field");
      // The render failed, so the PNG would be of an older picture: it is
      // refused, for that and not for the range (#1187).
      assert.ok(state.exportStatus.includes("last render failed"), state.exportStatus);
      assert.ok(!panel.received.slice(receivedBefore).some(isType("exportPng")), "no PNG was posted");
    } finally {
      vscode.window.showSaveDialog = savedDialog;
      panel.dispose();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a minimum past the data's maximum goes when the field changes and the new render fails (#1186)", async () => {
    const p = await provider();
    const { dir, file } = twoGrids();
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
    try {
      const first = await panel.waitSent(isType("gridReady"), 0, "the first render");
      const past = Math.ceil(first.usedMax as number) + 1000;
      // The other end came from the data, so this is said of field A's maximum.
      await answer(
        panel,
        [MANUAL, { id: "range-max", value: "" }, { id: "range-min", value: past }],
        refusedAt("min", past),
        "the minimum past the data refused",
      );
      const from = panel.sent.length;
      await panel.drive([
        { id: "compare-op", value: "a_minus_b" },
        { id: "compare-field-b", value: 1 },
      ]);
      await panel.waitSent((m: Msg) => m.type === "gridError" && !m.rangeRefusal, from, "the different-grid error");
      const state = await panel.drive([]);
      assert.strictEqual(state.rangeNote, null, "no note about the old field's maximum");
      assert.deepStrictEqual(state.rangeInvalid, []);
      // Each answer names the request it answers, so the panel knows which
      // field a refusal was said of.
      const answers = panel.sent.filter((m: Msg) => m.type === "gridReady" || m.type === "gridError");
      assert.ok(answers.length >= 3, "the renders were answered");
      assert.ok(
        answers.every((m: Msg) => typeof m.seq === "number"),
        "every render answer echoes its request's seq",
      );
      assert.strictEqual(new Set(answers.map((m: Msg) => m.seq)).size, answers.length, "one seq each");
    } finally {
      panel.dispose();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a refusal that names only typed values stands for any field, until the range is edited (#1186)", async () => {
    const p = await provider();
    const { dir, file } = twoGrids();
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
    const savedDialog = vscode.window.showSaveDialog;
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (vscode.window as any).showSaveDialog = () => Promise.resolve(undefined);
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      // The panel disables log10 whenever the typed minimum is not above 0, so
      // the typed-only refusal a user can reach is the inverted pair.
      await answer(
        panel,
        [MANUAL, { id: "range-min", value: 300 }, { id: "range-max", value: 290 }],
        refusedAt("both"),
        "the inverted range refused",
      );
      // Field B on another grid fails before the range is read, and a second
      // field change after it: the refusal is about the typed values, so it
      // stands through both.
      for (const b of [1, 0]) {
        const from = marked(panel);
        await panel.drive([
          { id: "compare-op", value: "a_minus_b" },
          { id: "compare-field-b", value: b },
        ]);
        // Each change asks for a render: take the last's answer, not the first (#2349).
        assert.strictEqual((await answerToRender(panel, from, `the answer with B = ${b}`)).type, "gridError");
        const state = await panel.drive([]);
        assert.notStrictEqual(state.rangeNote, null, `still up with B = ${b}`);
        assert.deepStrictEqual(state.rangeInvalid, ["range-min", "range-max"]);
      }
      // Back on the other grid, an edit of the range ends it while the render
      // still fails for the grids.
      let from = panel.sent.length;
      await panel.drive([{ id: "compare-field-b", value: 1 }]);
      await panel.waitSent((m: Msg) => m.type === "gridError", from, "the grid error");
      from = panel.sent.length;
      await panel.drive([{ id: "scale-log", checked: true }]);
      const err = await panel.waitSent(
        (m: Msg) => m.type === "gridError" && !m.rangeRefusal,
        from,
        "the grid error after the log toggle",
      );
      assert.ok(err.error);
      const receivedBefore = panel.received.length;
      const state = await panel.drive([{ id: "export-png", click: true }]);
      assert.strictEqual(state.rangeNote, null, "the edit ended the refusal");
      assert.deepStrictEqual(state.rangeInvalid, []);
      assert.ok(!state.exportStatus.includes("range fields"), "export is not blocked by the range");
      // The render failed, so the PNG would be of an older picture (#1187).
      assert.ok(state.exportStatus.includes("last render failed"), state.exportStatus);
      assert.ok(!panel.received.slice(receivedBefore).some(isType("exportPng")), "no PNG was posted");
    } finally {
      vscode.window.showSaveDialog = savedDialog;
      panel.dispose();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a refusal read off the data goes when the file is rewritten and the message is gone (#1194)", async () => {
    const p = await provider();
    const { dir, file } = twoGrids();
    let editor: Editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
    try {
      const first = await panel.waitSent(isType("gridReady"), 0, "the first render");
      const past = Math.ceil(first.usedMax as number) + 1000;
      await answer(
        panel,
        [MANUAL, { id: "range-max", value: "" }, { id: "range-min", value: past }],
        refusedAt("min", past),
        "the minimum past the data refused",
      );
      assert.notStrictEqual((await panel.drive([])).rangeNote, null, "the refusal is up");
      // Message 0 is gone: the file now holds only the other grid's message.
      editor.close();
      fs.writeFileSync(file, fs.readFileSync(path.join(extensionPath(), "src", "test", "fixtures", "eta_lambert_msg0.grib2")));
      editor = await openEditor(p, file);
      const from = panel.sent.length;
      await panel.drive([{ id: "flip-y", checked: true }]);
      const gone = await panel.waitSent(isType("gridError"), from, "the refusal of the missing message");
      assert.ok(gone.pickMessages, "the new file's messages are offered");
      assert.strictEqual(typeof gone.seq, "number", "the answer echoes its request's seq");
      const state = await panel.drive([]);
      assert.strictEqual(state.rangeNote, null, "no note about a field that no longer exists");
      assert.deepStrictEqual(state.rangeInvalid, []);
    } finally {
      panel.dispose();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  /** A NetCDF file of `air(time, lat, lon)`, and a file with no variable. */
  function sliceFile(): { dir: string; file: string; air: number; empty: Buffer } {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1194-"));
    const file = path.join(dir, "air.nc");
    const bytes = classicNetcdf(
      [["time", 3], ["lat", 3], ["lon", 4]],
      [
        { name: "air", dims: ["time", "lat", "lon"], attrs: { units: "K" }, values: Array.from({ length: 36 }, (_, i) => 250 + i) },
      ],
    );
    fs.writeFileSync(file, bytes);
    const native = loadNative();
    assert.ok(native, "native binding required");
    const air = native.open(bytes).variables().find((v) => v.name === "air");
    assert.ok(air, "air is renderable");
    return { dir, file, air: air.index, empty: classicNetcdf([["time", 3]], []) };
  }

  test("every render answer of a slice panel echoes its request's seq, and a refusal ends with its variable (#1194)", async () => {
    const p = await provider();
    const { dir, file, air, empty } = sliceFile();
    let editor: Editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: air }));
    try {
      const first = await panel.waitSent(isType("gridReady"), 0, "the first render");
      const past = Math.ceil(first.usedMax as number) + 1000;
      await answer(
        panel,
        [MANUAL, { id: "range-max", value: "" }, { id: "range-min", value: past }],
        refusedAt("min", past),
        "the minimum past the data refused",
      );
      assert.notStrictEqual((await panel.drive([])).rangeNote, null, "the refusal is up");
      // The file loses its variables under the panel.
      editor.close();
      fs.writeFileSync(file, empty);
      editor = await openEditor(p, file);
      const from = panel.sent.length;
      await panel.drive([{ id: "flip-y", checked: true }]);
      const gone = await panel.waitSent(
        (m: Msg) => m.type === "gridError" && String(m.error).includes("no longer has a variable"),
        from,
        "the error for a file with no variable",
      );
      assert.strictEqual(typeof gone.seq, "number", "the answer echoes its request's seq");
      const state = await panel.drive([]);
      assert.strictEqual(state.rangeNote, null, "no note about a variable that no longer exists");
      assert.deepStrictEqual(state.rangeInvalid, []);
      // Every render answer comes under its own request's seq, the refusals
      // included, at most once and in order, and the latest render asked is
      // answered. One asked again before it was answered may go unanswered:
      // the newer request supersedes it (#1060). (The file stays without a
      // variable, so a request of any other kind is answered with the same
      // error, and has no render's seq to echo.)
      const asked = panel.received
        .filter((m: Msg) => m.type === "ready" || m.type === "rerenderRequest")
        .map((m: Msg) => m.seq);
      const answered = panel.sent
        .filter((m: Msg) => m.type === "gridReady" || m.type === "gridError")
        .map((m: Msg) => m.seq)
        .filter((s: unknown) => typeof s === "number");
      assert.ok(asked.length >= 5, `the renders were asked: ${asked.length}`);
      let at = 0;
      for (const seq of answered) {
        at = asked.indexOf(seq, at);
        assert.ok(at >= 0, `answer ${seq} echoes a request's seq, in order: asked ${asked}, answered ${answered}`);
        at += 1;
      }
      assert.strictEqual(answered[answered.length - 1], asked[asked.length - 1], "the latest render asked is answered");
    } finally {
      panel.dispose();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
