// A message pick canceled in the editor leaves the editor on the message drawn
// before (#2143).
//
// Cancel keeps the picture on screen (#1060), and the page keeps its message.
// The host had already moved to the message picked, so the next control
// change drew the message the user canceled, in the projection the request
// named for it. Each test holds the pick's render until Cancel is pressed, as
// on a machine too slow to draw first, then changes the colormap, and reads
// the screen, Export PNG, Copy View and the tab title.
//
// Driven through the real editor panel and the real addon.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import type { ViewSpec } from "../../api.generated";
import { loadNative } from "../../native";
import { KEPT_PICTURE_NOTE, PICK_FROM_LIST } from "../../render-panel";
import {
  assertExports,
  cancelDuring,
  classicNetcdf,
  extensionPath,
  holdCalls,
  isType,
  marked,
  answerToRender,
  type Msg,
  openEditor,
  openReal,
  provider,
  pageNumberOf,
  type RealPanel,
  waitUntil,
} from "./real-panel";

const drawnOrRefused = (m: Msg) => m && (m.type === "gridReady" || m.type === "gridError");
const canceledRender = (m: Msg) => isType("gridError")(m);

const GRIB2_FIXTURES = path.join(extensionPath(), "..", "crates", "fieldglass-grib2", "tests", "fixtures");

/** The extension's one-message GRIB2 fixture as parameter `number`, with its
 *  §5 reference value set to `reference`, so each copy draws its own picture
 *  and has its own identity. */
function field(number: number, reference: number): Buffer {
  const bytes = fs.readFileSync(path.join(extensionPath(), "src", "test", "fixtures", "regular_latlon_surface.grib2"));
  let at = 16;
  while (at + 5 <= bytes.length && bytes.toString("latin1", at, at + 4) !== "7777") {
    if (bytes[at + 4] === 4) bytes[at + 10] = number;
    if (bytes[at + 4] === 5) bytes.writeFloatBE(reference, at + 11);
    at += bytes.readUInt32BE(at);
  }
  return bytes;
}

/** Open the editor on a file of `bytes`, and wait for its first answer. */
async function editorOn(name: string, bytes: Buffer, presetState?: unknown): Promise<{ panel: RealPanel; first: Msg; file: string; dir: string }> {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2143-"));
  const file = path.join(dir, name);
  fs.writeFileSync(file, bytes);
  return { ...(await reopenEditor(file, presetState)), file, dir };
}

async function reopenEditor(file: string, presetState?: unknown): Promise<{ panel: RealPanel; first: Msg }> {
  const panel = await openReal(
    await provider(),
    () => vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(file), "fieldglass.viewer"),
    "editor",
    { presetState },
  );
  const first = await panel.waitSent(drawnOrRefused, 0, "the editor's first answer");
  return { panel, first };
}

/** Click the list's row for message `index`. */
async function clickRow(panel: RealPanel, index: number): Promise<void> {
  await panel.drive([{ selector: `#inventory button.inv-draw[data-message-index="${index}"]`, click: true }]);
}

/** Click the list's row for message `index` and wait for it to be drawn. The
 *  editor opens drawing its first field (#2293), so a pick of the message
 *  drawn is that picture. */
async function pick(panel: RealPanel, index: number): Promise<Msg> {
  const shown = panel.sent.filter(drawnOrRefused).pop();
  if (shown && shown.type === "gridReady" && shown.messageIndex === index) {
    return shown;
  }
  const from = panel.sent.length;
  await clickRow(panel, index);
  const drawn = await panel.waitSent(drawnOrRefused, from, `message ${index} drawn`);
  assert.strictEqual(drawn.type, "gridReady", `message ${index}: ${drawn.error ?? ""}`);
  assert.strictEqual(drawn.messageIndex, index);
  return drawn;
}

/** Change the colormap to `name`, and wait for the answer to that render. */
async function recolor(panel: RealPanel, name: string): Promise<Msg> {
  const from = marked(panel);
  await panel.drive([{ id: "picker-colormap", value: name }]);
  return answerToRender(panel, from, `the render in ${name}`);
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

/** The view Export PNG writes into its PNG (#1528), with the save dialog
 *  answered "cancel". */
async function exportedView(panel: RealPanel): Promise<ViewSpec> {
  const saved = vscode.window.showSaveDialog;
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  (vscode.window as any).showSaveDialog = () => Promise.resolve(undefined);
  try {
    const from = panel.received.length;
    const sentFrom = panel.sent.length;
    await panel.drive([{ id: "export-png", click: true }]);
    await panel.waitSent(isType("exportPngDone"), sentFrom, "the PNG export's outcome");
    const exported = panel.received.slice(from).find(isType("exportPng"));
    assert.ok(exported, "the page sent its PNG");
    return loadNative()!.readView(JSON.stringify(exported.view));
  } finally {
    vscode.window.showSaveDialog = saved;
  }
}

const indexOf = (view: ViewSpec): number | null => (view.selection?.kind === "message" ? view.selection.index : null);

/** Everything that names the message on screen agrees on `index`, drawn in
 *  `projection`: the last picture, the list's mark, Copy View, the view in
 *  Export PNG and the tab title `title`. */
async function agreeOn(panel: RealPanel, index: number, projection: string, title: string, when: string): Promise<void> {
  const drawn = panel.sent.filter(isType("gridReady")).slice(-1)[0];
  assert.strictEqual(drawn.messageIndex, index, `${when}: the picture is of message ${index}`);
  assert.strictEqual(drawn.options.projection, projection, `${when}: drawn in ${projection}`);
  const state = await panel.drive([]);
  assert.deepStrictEqual(
    state.inventory?.rows.flatMap((r, i) => (r.current ? [i] : [])),
    [index],
    `${when}: the list marks message ${index}`,
  );
  assert.strictEqual(state.projection, projection, `${when}: the picker shows ${projection}`);
  assert.strictEqual(state.keptNote, null, `${when}: the picture is not marked as an older one`);
  const copied = await copiedView(panel);
  assert.strictEqual(indexOf(copied), index, `${when}: Copy View names message ${index}`);
  assert.strictEqual(copied.projection?.target, projection, `${when}: Copy View records ${projection}`);
  const exported = await exportedView(panel);
  assert.strictEqual(indexOf(exported), index, `${when}: Export PNG names message ${index}`);
  assert.strictEqual(exported.projection?.target, projection, `${when}: Export PNG records ${projection}`);
  assert.strictEqual(panel.title(), title, `${when}: the tab title`);
}

suite("A canceled message pick leaves the editor on the message drawn before (#2143)", function () {
  this.timeout(180_000);

  teardown(async () => {
    await vscode.commands.executeCommand("workbench.action.closeAllEditors");
  });

  test("pick, cancel, recolor: the message drawn before is drawn again", async () => {
    const { panel, dir } = await editorOn("three.grib2", Buffer.concat([field(0, 250), field(2, 270), field(3, 290)]));
    try {
      await pick(panel, 0);
      const title = panel.title();
      const projection = (await panel.drive([])).projection;
      await agreeOn(panel, 0, projection, title, "before the pick");

      const canceled = await cancelDuring(panel, ["renderGrid"], () => clickRow(panel, 2), canceledRender, "the pick of message 2");
      assert.strictEqual(canceled.canceled, true);
      await agreeOn(panel, 0, projection, title, "after the cancel");

      const again = await recolor(panel, "magma");
      assert.strictEqual(again.type, "gridReady", `${again.error ?? ""}`);
      assert.strictEqual(again.messageIndex, 0, "the recolor draws message 0, not the one canceled");
      assert.strictEqual(again.picked?.index, 0, "and names it");
      await agreeOn(panel, 0, projection, title, "after the recolor");

      // The pick asked again is drawn, and a recolor canceled after it
      // leaves the panel on it: the move ended when its render landed.
      await pick(panel, 2);
      await cancelDuring(panel, ["renderGrid"], async () => {
        await panel.drive([{ id: "picker-colormap", value: "viridis" }]);
      }, canceledRender, "a recolor of message 2");
      const after = await recolor(panel, "turbo");
      assert.strictEqual(after.messageIndex, 2, "a recolor canceled after the pick landed leaves message 2");
    } finally {
      panel.dispose();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("two picks, the second canceled: the message drawn before both is drawn again", async () => {
    const { panel, dir } = await editorOn("three.grib2", Buffer.concat([field(0, 250), field(2, 270), field(3, 290)]));
    try {
      await pick(panel, 0);
      const title = panel.title();
      const projection = (await panel.drive([])).projection;
      // The first pick is replaced by the second while it is held, and the
      // second is canceled.
      await cancelDuring(panel, ["renderGrid"], async () => {
        await clickRow(panel, 1);
        await clickRow(panel, 2);
      }, canceledRender, "the picks of messages 1 and 2", 2);
      const again = await recolor(panel, "magma");
      assert.strictEqual(again.messageIndex, 0, "the recolor draws message 0");
      await agreeOn(panel, 0, projection, title, "after the recolor");
    } finally {
      panel.dispose();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a recolor while a pick is on its way draws the message picked; canceled, the one before", async () => {
    const { panel, dir } = await editorOn("three.grib2", Buffer.concat([field(0, 250), field(2, 270), field(3, 290)]));
    try {
      await pick(panel, 0);
      const title = panel.title();
      const projection = (await panel.drive([])).projection;
      // The recolor replaces the pick's render and draws the message picked.
      await cancelDuring(panel, ["renderGrid"], async () => {
        await clickRow(panel, 2);
        await panel.drive([{ id: "picker-colormap", value: "magma" }]);
      }, canceledRender, "the pick and the recolor", 2);
      const again = await recolor(panel, "viridis");
      assert.strictEqual(again.messageIndex, 0, "the next recolor draws message 0");
      await agreeOn(panel, 0, projection, title, "after the recolor");

      // Not canceled, a recolor asked while the pick is on its way draws the
      // message picked, as before.
      const from = marked(panel);
      await clickRow(panel, 2);
      await panel.drive([{ id: "picker-colormap", value: "magma" }]);
      const landed = await answerToRender(panel, from, "the recolor after the pick", 2);
      assert.strictEqual(landed.messageIndex, 2, "the recolor draws the message picked");
    } finally {
      panel.dispose();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a pick that fails is the panel's message: a cancel after it does not go back (#1388)", async () => {
    const { panel, dir } = await editorOn("three.grib2", Buffer.concat([field(0, 250), field(2, 270), field(3, 290)]));
    const offThread = (await provider()).offThread;
    try {
      await pick(panel, 0);
      // Message 2's render fails once.
      const run = offThread.run;
      let failed = false;
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      (offThread as any).run = async (...call: Parameters<typeof run>) => {
        if (!failed && call[1] === "renderGrid") {
          failed = true;
          throw new Error("a decode that fails");
        }
        return run.apply(offThread, call);
      };
      let refused: Msg;
      try {
        const from = panel.sent.length;
        await clickRow(panel, 2);
        refused = await panel.waitSent(drawnOrRefused, from, "message 2 refused");
      } finally {
        // eslint-disable-next-line @typescript-eslint/no-explicit-any
        delete (offThread as any).run;
      }
      assert.strictEqual(refused.type, "gridError");
      assert.strictEqual(refused.picked?.index, 2, "the failure names message 2");
      await cancelDuring(panel, ["renderGrid"], async () => {
        await panel.drive([{ id: "picker-colormap", value: "viridis" }]);
      }, canceledRender, "a recolor after the failure");
      const after = await recolor(panel, "turbo");
      assert.strictEqual(after.messageIndex, 2, "the next render is of message 2, the one asked for");
    } finally {
      panel.dispose();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a file changed while a pick is on its way places the panel itself: a cancel after it does not go back", async () => {
    const { panel, file, dir } = await editorOn("three.grib2", Buffer.concat([field(0, 250), field(2, 270), field(3, 290)]));
    await pick(panel, 0);
    const hold = holdCalls(await provider(), ["renderGrid"]);
    try {
      const readies = panel.received.filter(isType("ready")).length;
      await clickRow(panel, 2);
      await waitUntil(() => (hold.held() >= 1 ? true : undefined), "the pick of message 2 held");
      // The file changes on disk and is read again: the message picked
      // (parameter 3) is now message 1, and message 0 is parameter 2.
      fs.writeFileSync(file, Buffer.concat([field(2, 270), field(3, 290), field(0, 250)]));
      // File: Revert File, on the editor's own document.
      const p = await provider();
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const doc = (p as any)._editorDocs.get(vscode.Uri.file(file).toString());
      assert.ok(doc, "the editor's document");
      await p.revertCustomDocument(doc, new vscode.CancellationTokenSource().token);
      // The page is written again for the message picked, found by its
      // identity, and its render is held and canceled.
      await waitUntil(() => (hold.held() >= 2 ? true : undefined), "the render of the page written again held");
      assert.ok(panel.received.filter(isType("ready")).length > readies, "the page was written again");
      const from = panel.sent.length;
      await panel.drive([{ id: "cancel-work", click: true }]);
      await panel.waitSent((m: Msg) => isType("gridError")(m) && m.canceled === true, from, "the canceled answer");
    } finally {
      hold.release();
    }
    try {
      // The page draws nothing now and sends no render on a control change:
      // one sent as it would be names no message.
      const ready = panel.received.filter(isType("ready")).slice(-1)[0];
      const from = panel.sent.length;
      const { restoring: _restoring, ...options } = ready;
      await panel.sendAsPage({ ...options, type: "rerenderRequest", page: pageNumberOf(panel.html()), seq: 9001 });
      const answer = await panel.waitSent((m: Msg) => drawnOrRefused(m) && m.seq === 9001, from, "the render without a message");
      assert.strictEqual(answer.type, "gridReady", `${answer.error ?? ""}`);
      assert.strictEqual(answer.messageIndex, 1, "the message the file change placed the panel on");
    } finally {
      panel.dispose();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("the source view, an ICON field, then a pick of an ordinary message canceled: the ICON field on its map", async () => {
    const fixture = (name: string) => fs.readFileSync(path.join(GRIB2_FIXTURES, name));
    // Messages: 0 and 1 are CLAT and CLON, 2 the ICON field, 3 an ordinary
    // lat/lon field.
    const ICON = 2;
    const ORDINARY = 3;
    const { panel, dir } = await editorOn(
      "icon_then_ordinary.grib2",
      Buffer.concat([
        fixture("icon_d2_clat.grib2"),
        fixture("icon_d2_clon.grib2"),
        fixture("icon_d2_t_2m.grib2"),
        fixture("regular_latlon_surface.grib2"),
      ]),
    );
    try {
      await pick(panel, ORDINARY);
      const from = panel.sent.length;
      await panel.drive([{ id: "picker-projection", value: "source" }]);
      await panel.waitSent(isType("gridReady"), from, "the ordinary field in the source view");
      const onIcon = await pick(panel, ICON);
      assert.strictEqual(onIcon.options.projection, "equirectangular", "the ICON field is drawn on a map");
      const title = panel.title();
      await agreeOn(panel, ICON, "equirectangular", title, "on the ICON field");

      // The pick asks for the source view the picker holds (#2134).
      const asked = panel.received.length;
      await cancelDuring(panel, ["renderGrid"], () => clickRow(panel, ORDINARY), canceledRender, "the pick of the ordinary message");
      const pickAsk = panel.received.slice(asked).find(isType("rerenderRequest"));
      assert.strictEqual(pickAsk?.message, ORDINARY);
      assert.strictEqual(pickAsk?.projection, "source", "the pick asked for the source view");
      await agreeOn(panel, ICON, "equirectangular", title, "after the cancel");

      const again = await recolor(panel, "magma");
      assert.strictEqual(again.type, "gridReady", `${again.error ?? ""}`);
      assert.strictEqual(again.messageIndex, ICON, "the recolor draws the ICON field, not the one canceled");
      assert.strictEqual(again.options.projection, "equirectangular", "on its map, not in a source view");
      await agreeOn(panel, ICON, "equirectangular", title, "after the recolor");

      // The source view comes back with the ordinary message, as #2134 has it.
      const back = await pick(panel, ORDINARY);
      assert.strictEqual(back.options.projection, "source");
    } finally {
      panel.dispose();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a saved view's message restored on ready, canceled: the editor waits for a pick", async () => {
    const bytes = Buffer.concat([field(0, 250), field(2, 270), field(3, 290)]);
    const { panel, first, file, dir } = await editorOn("three.grib2", bytes);
    try {
      // A file of many messages opens drawing its first (#2293).
      assert.strictEqual(first.type, "gridReady");
      assert.strictEqual(first.messageIndex, 0);
      await pick(panel, 2);
      const saved = await panel.saved();
      panel.dispose();
      await vscode.commands.executeCommand("workbench.action.closeAllEditors");

      // Opened again, as after a window reload, with message 2's draw held
      // and canceled.
      const p = await provider();
      const hold = holdCalls(p, ["renderGrid"]);
      let again: RealPanel | undefined;
      let ready: Msg;
      try {
        again = await openReal(
          p,
          () => vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(file), "fieldglass.viewer"),
          "editor",
          { presetState: saved },
        );
        ready = await waitUntil(() => again!.received.find(isType("ready")), "the reopened page's ready");
        assert.strictEqual(ready.restoring?.index, 2, "the page asks for the message its view names");
        await waitUntil(() => (hold.held() >= 1 ? true : undefined), "the restored message's draw held");
        await again.drive([{ id: "cancel-work", click: true }]);
        const canceled = await again.waitSent((m: Msg) => isType("gridError")(m) && m.canceled === true, 0, "the canceled answer");
        assert.strictEqual(canceled.seq, ready.seq);
      } finally {
        hold.release();
      }
      try {
        // The draw restored was canceled before anything was drawn: the
        // editor waits for a pick, as one restored on its list did, and draws
        // no other message in its place, not its first either.
        assert.deepStrictEqual(again.sent.filter(isType("gridReady")).map((m: Msg) => m.messageIndex), [], "nothing is drawn");
        // After this cancel the page draws nothing and sends no render on a
        // control change. A render it sent would name no message, as a
        // recolor does: sent here as one.
        const page = pageNumberOf(again.html());
        const from = again.sent.length;
        const { restoring: _restoring, ...options } = ready;
        await again.sendAsPage({ ...options, type: "rerenderRequest", page, seq: 9001 });
        const answer = await again.waitSent((m: Msg) => drawnOrRefused(m) && m.seq === 9001, from, "the render without a message");
        assert.strictEqual(answer.type, "gridError", `the render draws nothing: message ${answer.messageIndex}`);
        assert.strictEqual(answer.error, PICK_FROM_LIST, "it asks for a pick");
        assert.strictEqual(answer.choose, true);
        // And a pick then draws.
        await pick(again, 1);
      } finally {
        again.dispose();
      }
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});

/** Click Export PNG with the save dialog answered "cancel": the view the
 *  PNG carries, or `null` and the line the page said instead. */
async function tryExport(panel: RealPanel): Promise<{ view: ViewSpec | null; status: string }> {
  const saved = vscode.window.showSaveDialog;
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  (vscode.window as any).showSaveDialog = () => Promise.resolve(undefined);
  try {
    const from = panel.received.length;
    const sentFrom = panel.sent.length;
    await panel.drive([{ id: "export-png", click: true }]);
    const until = Date.now() + 15_000;
    for (;;) {
      const exported = panel.received.slice(from).find(isType("exportPng"));
      if (exported) {
        await panel.waitSent(isType("exportPngDone"), sentFrom, "the PNG export's outcome");
        return { view: loadNative()!.readView(JSON.stringify(exported.view)), status: "" };
      }
      const status = (await panel.drive([])).exportStatus;
      if (status.startsWith("Export failed")) return { view: null, status };
      if (Date.now() > until) throw new Error(`no export and no refusal: ${status}`);
      await new Promise((r) => setTimeout(r, 50));
    }
  } finally {
    vscode.window.showSaveDialog = saved;
  }
}

const LAST_RENDER_FAILED = "Export failed: the last render failed or was canceled; see the status line.";
const FAILED_REASON = "the last render failed or was canceled; see the status line.";
const RANGE_REASON = "the color range in the fields was refused; see the range fields.";

/** Copy View and Save View refuse for `reason`, as Export PNG does, and
 *  nothing is copied or saved (#2142): the picture on screen is not the
 *  view the controls describe. */
async function viewRefused(panel: RealPanel, what: string, reason = FAILED_REASON): Promise<void> {
  const from = panel.received.length;
  const copied = await panel.drive([{ id: "copy-view", click: true }]);
  assert.strictEqual(copied.exportStatus, "View not copied: " + reason, `${what}: Copy View is refused`);
  const saved = await panel.drive([{ id: "save-view", click: true }]);
  assert.strictEqual(saved.exportStatus, "View not saved: " + reason, `${what}: Save View is refused`);
  const asked = panel.received.slice(from).filter((m: Msg) => m.type === "copyView" || m.type === "saveView");
  assert.deepStrictEqual(asked, [], `${what}: no view is sent to be copied or saved`);
}

suite("A canceled change to the controls leaves a picture older than they are (#2143)", function () {
  this.timeout(180_000);

  teardown(async () => {
    await vscode.commands.executeCommand("workbench.action.closeAllEditors");
  });

  /** On a fresh editor with message 0 drawn, `act` held and canceled:
   *  Export PNG, Copy View and Save View are refused, and the picture is
   *  marked as an older one. A render that lands then makes all three
   *  describe it again. */
  async function canceledChange(act: (panel: RealPanel) => Promise<void>, what: string): Promise<void> {
    const { panel, dir } = await editorOn("three.grib2", Buffer.concat([field(0, 250), field(2, 270), field(3, 290)]));
    try {
      await pick(panel, 0);
      await cancelDuring(panel, ["renderGrid"], () => act(panel), canceledRender, what);
      const state = await panel.drive([]);
      assert.strictEqual(state.keptNote, KEPT_PICTURE_NOTE, `${what}: the picture is marked as the last one drawn`);
      const out = await tryExport(panel);
      assert.strictEqual(out.view, null, `${what}: Export PNG writes no view the picture does not match`);
      assert.strictEqual(out.status, LAST_RENDER_FAILED);
      await viewRefused(panel, what);

      const drawn = await recolor(panel, "plasma");
      assert.strictEqual(drawn.type, "gridReady", `${drawn.error ?? ""}`);
      const colormap = "plasma";
      assert.strictEqual((await panel.controls())["picker-colormap"], colormap);
      assert.strictEqual((await panel.drive([])).keptNote, null, `${what}, then drawn: the picture is current`);
      assert.strictEqual((await copiedView(panel)).colormap?.name, colormap, `${what}, then drawn: Copy View describes it`);
      assert.strictEqual((await tryExport(panel)).view?.colormap?.name, colormap, `${what}, then drawn: so does Export PNG`);
    } finally {
      panel.dispose();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  }

  test("a colormap change canceled: Export PNG is refused", async () => {
    await canceledChange((panel) => panel.drive([{ id: "picker-colormap", value: "turbo" }]).then(() => undefined), "turbo");
  });

  test("a projection change canceled: Export PNG is refused", async () => {
    await canceledChange((panel) => panel.drive([{ id: "picker-projection", value: "mollweide" }]).then(() => undefined), "mollweide");
  });

  test("a NetCDF slice step canceled: Export PNG is refused", async () => {
    const ny = 11;
    const nx = 20;
    const vals = (t: number) => Array.from({ length: ny * nx }, (_, i) => 270 + t * 10 + (i % nx));
    const bytes = classicNetcdf([["time", 2], ["lat", ny], ["lon", nx]], [
      { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: Array.from({ length: ny }, (_, j) => -5 + j) },
      { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: Array.from({ length: nx }, (_, k) => k * 2) },
      { name: "t2m", dims: ["time", "lat", "lon"], attrs: { units: "K" }, values: [...vals(0), ...vals(1)] },
    ]);
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2143-"));
    const file = path.join(dir, "t.nc");
    fs.writeFileSync(file, bytes);
    const p = await provider();
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: 2 }));
    try {
      await panel.waitSent(isType("gridReady"), 0, "time 0 drawn");
      await cancelDuring(panel, ["renderGrid"], async () => {
        await panel.drive([{ selector: '#slice-dims .slice-number[data-dim="0"]', value: 1 }]);
      }, canceledRender, "the step to time 1");
      const state = await panel.drive([]);
      assert.strictEqual(state.keptNote, KEPT_PICTURE_NOTE, "the picture is marked as the last one drawn");
      const out = await tryExport(panel);
      assert.strictEqual(out.view, null, "Export PNG writes no view of time 1 over time 0");
      assert.strictEqual(out.status, LAST_RENDER_FAILED);
      await viewRefused(panel, "the step to time 1");
    } finally {
      panel.dispose();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a render that fails: Copy View and Save View refuse, as Export PNG does, until one is drawn (#2142)", async () => {
    const { panel, dir } = await editorOn("three.grib2", Buffer.concat([field(0, 250), field(2, 270), field(3, 290)]));
    const offThread = (await provider()).offThread;
    try {
      await pick(panel, 0);
      // The recolor's render fails once.
      const run = offThread.run;
      let failed = false;
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      (offThread as any).run = async (...call: Parameters<typeof run>) => {
        if (!failed && call[1] === "renderGrid") {
          failed = true;
          throw new Error("a decode that fails");
        }
        return run.apply(offThread, call);
      };
      try {
        const failure = await recolor(panel, "turbo");
        assert.strictEqual(failure.type, "gridError");
        assert.notStrictEqual(failure.canceled, true, "a failure, not a cancel");
      } finally {
        // eslint-disable-next-line @typescript-eslint/no-explicit-any
        delete (offThread as any).run;
      }
      const out = await tryExport(panel);
      assert.strictEqual(out.status, LAST_RENDER_FAILED);
      await viewRefused(panel, "after a failed render");
      const drawn = await recolor(panel, "plasma");
      assert.strictEqual(drawn.type, "gridReady", `${drawn.error ?? ""}`);
      assert.strictEqual((await copiedView(panel)).colormap?.name, "plasma", "once drawn, Copy View describes the picture");
    } finally {
      panel.dispose();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a range refused after a canceled recolor: Copy View still refuses (#2142)", async () => {
    const ny = 11;
    const nx = 20;
    const vals = Array.from({ length: ny * nx }, (_, i) => 270 + (i % 30));
    const bytes = classicNetcdf([["lat", ny], ["lon", nx]], [
      { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: Array.from({ length: ny }, (_, j) => -5 + j) },
      { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: Array.from({ length: nx }, (_, k) => k * 2) },
      { name: "t2m", dims: ["lat", "lon"], attrs: { units: "K" }, values: vals },
    ]);
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2142-"));
    const file = path.join(dir, "t.nc");
    fs.writeFileSync(file, bytes);
    const p = await provider();
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: 2 }));
    try {
      await panel.waitSent(isType("gridReady"), 0, "t2m drawn");
      let from = panel.sent.length;
      await panel.drive([
        { selector: 'input[name="range-mode"][value="manual"]', checked: true },
        { id: "range-min", value: 270 },
        { id: "range-max", value: 300 },
      ]);
      await waitUntil(() => {
        const last = panel.sent.slice(from).filter(drawnOrRefused).pop();
        return last && last.type === "gridReady" && last.usedMin === 270 && last.usedMax === 300 ? last : undefined;
      }, "t2m drawn over 270 to 300");
      await cancelDuring(panel, ["renderGrid"], async () => {
        await panel.drive([{ id: "picker-colormap", value: "turbo" }]);
      }, canceledRender, "the recolor to turbo");
      from = panel.sent.length;
      await panel.drive([{ id: "range-min", value: 400 }]);
      await panel.waitSent((m: Msg) => m.type === "gridError" && !!m.rangeRefusal, from, "the range refused");
      const out = await tryExport(panel);
      assert.strictEqual(out.view, null, "Export PNG is refused");
      assert.strictEqual(out.status, "Export failed: " + RANGE_REASON);
      await viewRefused(panel, "a range refused after a canceled recolor", RANGE_REASON);
    } finally {
      panel.dispose();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a range refused with nothing failed before: Export PNG, Copy View and Save View refuse, and go through once it is fixed (#2142)", async () => {
    const { panel, dir } = await editorOn("three.grib2", Buffer.concat([field(0, 250), field(2, 270), field(3, 290)]));
    try {
      await pick(panel, 0);
      const inverted = marked(panel);
      await panel.drive([
        { selector: 'input[name="range-mode"][value="manual"]', checked: true },
        { id: "range-min", value: 300 },
        { id: "range-max", value: 200 },
      ]);
      // Each change asks for a render: take the last's answer, not the first (#2349).
      const refused2349 = await answerToRender(panel, inverted, "the inverted range refused");
      assert.ok(refused2349.type === "gridError" && refused2349.rangeRefusal, JSON.stringify(refused2349.error ?? refused2349.type));
      assert.ok((await panel.drive([])).rangeNote, "the refusal is said at the range fields");
      const out = await tryExport(panel);
      assert.strictEqual(out.view, null, "Export PNG is refused");
      assert.strictEqual(out.status, "Export failed: " + RANGE_REASON);
      await viewRefused(panel, "a refused range", RANGE_REASON);

      // The range fixed: drawn, and all three go through.
      let from = panel.sent.length;
      await panel.drive([{ id: "range-max", value: 400 }]);
      await waitUntil(() => {
        const last = panel.sent.slice(from).filter(drawnOrRefused).pop();
        return last && last.type === "gridReady" ? last : undefined;
      }, "the fixed range drawn");
      const exported = await tryExport(panel);
      assert.strictEqual(exported.view?.range?.max, 400, `Export PNG goes through: ${exported.status}`);
      const copied = await copiedView(panel);
      assert.strictEqual(copied.range?.max, 400, "Copy View goes through");
      const saveFrom = panel.received.length;
      const saved = vscode.window.showSaveDialog;
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      (vscode.window as any).showSaveDialog = () => Promise.resolve(undefined);
      try {
        const sentFrom = panel.sent.length;
        await panel.drive([{ id: "save-view", click: true }]);
        await panel.waitSent(isType("viewDone"), sentFrom, "Save View's outcome");
      } finally {
        vscode.window.showSaveDialog = saved;
      }
      assert.ok(panel.received.slice(saveFrom).some(isType("saveView")), "Save View goes through");
    } finally {
      panel.dispose();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a range refused off the data stands through a canceled pick", async () => {
    const { panel, dir } = await editorOn("three.grib2", Buffer.concat([field(0, 250), field(2, 270), field(3, 290)]));
    try {
      const first = await pick(panel, 0);
      const past = Math.ceil(first.usedMax as number) + 1000;
      const changed = marked(panel);
      await panel.drive([
        { selector: 'input[name="range-mode"][value="manual"]', checked: true },
        { id: "range-max", value: "" },
        { id: "range-min", value: past },
      ]);
      // Each change asks for a render: take the last's answer, not an earlier one's (#2349).
      const answer = await answerToRender(panel, changed, "the range refused");
      assert.ok(answer.type === "gridError" && answer.rangeRefusal?.end === "min", JSON.stringify(answer.error ?? answer.type));
      const before = await panel.drive([]);
      assert.ok(before.rangeNote, "the refusal is said at the range fields");
      const refused = await tryExport(panel);
      assert.strictEqual(refused.view, null);

      await cancelDuring(panel, ["renderGrid"], () => clickRow(panel, 2), canceledRender, "the pick of message 2");
      const after = await panel.drive([]);
      assert.strictEqual(after.rangeNote, before.rangeNote, "the refusal still stands");
      assert.strictEqual(after.keptNote, KEPT_PICTURE_NOTE, "over a picture the controls do not ask for");
      const out = await tryExport(panel);
      assert.strictEqual(out.view, null, "and Export PNG is still refused");
      assert.strictEqual(out.status, refused.status);
    } finally {
      panel.dispose();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a pick refused after it replaced another on its way leaves the message drawn before", async () => {
    const { panel, dir } = await editorOn("three.grib2", Buffer.concat([field(0, 250), field(2, 270), field(3, 290)]));
    try {
      await pick(panel, 0);
      const ready = panel.received.filter(isType("ready")).slice(-1)[0];
      const { restoring: _restoring, seq: _seq, ...options } = ready;
      const page = pageNumberOf(panel.html());
      const hold = holdCalls(await provider(), ["renderGrid"]);
      try {
        await clickRow(panel, 2);
        await waitUntil(() => (hold.held() >= 1 ? true : undefined), "the pick of message 2 held");
        // A pick of a message the file does not hold replaces it, and is
        // refused.
        const from = panel.sent.length;
        await panel.sendAsPage({ ...options, type: "rerenderRequest", page, seq: 9001, message: 99 });
        const refused = await panel.waitSent((m: Msg) => drawnOrRefused(m) && m.seq === 9001, from, "the refused pick");
        assert.strictEqual(refused.type, "gridError");
      } finally {
        hold.release();
      }
      const from = panel.sent.length;
      await panel.sendAsPage({ ...options, type: "rerenderRequest", page, seq: 9002 });
      const answer = await panel.waitSent((m: Msg) => drawnOrRefused(m) && m.seq === 9002, from, "the render without a message");
      assert.strictEqual(answer.type, "gridReady", `${answer.error ?? ""}`);
      assert.strictEqual(answer.messageIndex, 0, "message 0, the one on screen");
    } finally {
      panel.dispose();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});

suite("Copy View and Save View wait for the picture and refuse where Export PNG does (#2168)", function () {
  this.timeout(180_000);

  teardown(async () => {
    await vscode.commands.executeCommand("workbench.action.closeAllEditors");
  });

  const VIEW_BUTTONS = [
    { id: "copy-view", type: "copyView", doing: "copying the view", refused: "View not copied: " },
    { id: "save-view", type: "saveView", doing: "saving the view", refused: "View not saved: " },
  ] as const;

  /** The views the page sent to be copied or saved since `from`. */
  const viewsSent = (panel: RealPanel, from: number) =>
    panel.received.slice(from).filter((m: Msg) => m.type === "copyView" || m.type === "saveView");

  /** The export line, once it starts with `prefix`. */
  async function exportLine(panel: RealPanel, prefix: string, what: string): Promise<string> {
    const until = Date.now() + 15_000;
    for (;;) {
      const status = (await panel.drive([])).exportStatus;
      if (status.startsWith(prefix)) return status;
      if (Date.now() > until) throw new Error(`${what}: the export line says "${status}"`);
      await new Promise((r) => setTimeout(r, 50));
    }
  }

  test("pressed while a recolor is drawing, then canceled: no view is copied or saved", async () => {
    const { panel, dir } = await editorOn("three.grib2", Buffer.concat([field(0, 250), field(2, 270), field(3, 290)]));
    try {
      await pick(panel, 0);
      for (const [i, button] of VIEW_BUTTONS.entries()) {
        // A recolor drawn first, so nothing failed before this one.
        const drawn = await recolor(panel, i === 0 ? "magma" : "inferno");
        assert.strictEqual(drawn.type, "gridReady", `${drawn.error ?? ""}`);
        const from = panel.received.length;
        await cancelDuring(panel, ["renderGrid"], async () => {
          await panel.drive([{ id: "picker-colormap", value: "turbo" }]);
          const pressed = await panel.drive([{ id: button.id, click: true }]);
          assert.strictEqual(
            pressed.exportStatus,
            `Waiting for the picture to finish drawing before ${button.doing}…`,
            `${button.id}: waits for the picture`,
          );
          assert.strictEqual(pressed.exportStatusFailed, false, `${button.id}: waiting is not a refusal`);
          assert.deepStrictEqual(viewsSent(panel, from), [], `${button.id}: nothing sent while the picture is drawing`);
        }, canceledRender, `${button.id}: the recolor to turbo`);
        const status = await exportLine(panel, button.refused, `${button.id} after the cancel`);
        assert.strictEqual(status, button.refused + FAILED_REASON, `${button.id}: refused after the cancel`);
        assert.strictEqual((await panel.drive([])).exportStatusFailed, true, `${button.id}: styled as a refusal`);
        assert.deepStrictEqual(viewsSent(panel, from), [], `${button.id}: no view of the canceled picture is sent`);
      }
    } finally {
      panel.dispose();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("pressed while a recolor is drawing that finishes: the view of the finished picture is copied and saved", async () => {
    const { panel, dir } = await editorOn("three.grib2", Buffer.concat([field(0, 250), field(2, 270), field(3, 290)]));
    const saved = vscode.window.showSaveDialog;
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (vscode.window as any).showSaveDialog = () => Promise.resolve(undefined);
    try {
      await pick(panel, 0);
      for (const [button, colormap] of [[VIEW_BUTTONS[0], "turbo"], [VIEW_BUTTONS[1], "plasma"]] as const) {
        await vscode.env.clipboard.writeText("");
        const from = panel.received.length;
        const sentFrom = panel.sent.length;
        const renders = marked(panel);
        const hold = holdCalls(await provider(), ["renderGrid"]);
        try {
          await panel.drive([{ id: "picker-colormap", value: colormap }]);
          await waitUntil(() => (hold.held() >= 1 ? true : undefined), `the render in ${colormap} held`);
          const pressed = await panel.drive([{ id: button.id, click: true }]);
          assert.strictEqual(pressed.exportStatus, `Waiting for the picture to finish drawing before ${button.doing}…`);
          assert.deepStrictEqual(viewsSent(panel, from), [], `${button.id}: nothing sent before the picture is drawn`);
        } finally {
          hold.release();
        }
        const drawn = await answerToRender(panel, renders, `the render in ${colormap}`);
        assert.strictEqual(drawn.type, "gridReady", `${drawn.error ?? ""}`);
        const done = await panel.waitSent(isType("viewDone"), sentFrom, `${button.id}: the view sent once drawn`);
        const sent = viewsSent(panel, from);
        assert.deepStrictEqual(sent.map((m: Msg) => m.type), [button.type], `${button.id}: one view sent`);
        assert.strictEqual(sent[0].view.colormap?.name, colormap, `${button.id}: the view of the picture drawn`);
        if (button.type === "copyView") {
          assert.deepStrictEqual(done.outcome, { status: "copied" });
          const copied = loadNative()!.readView(await vscode.env.clipboard.readText());
          assert.strictEqual(copied.colormap?.name, colormap, "the clipboard holds the view of the picture drawn");
          // The wait's timer went with it: once its time is up, the line
          // still says the view was copied.
          const line = await exportLine(panel, "Copied", "Copy View's outcome");
          await panel.pageTimer(15_000);
          assert.strictEqual((await panel.drive([])).exportStatus, line, "no timeout after the view was copied");
        } else {
          assert.deepStrictEqual(done.outcome, { status: "canceled" }, "the save dialog was answered cancel");
        }
      }
    } finally {
      vscode.window.showSaveDialog = saved;
      panel.dispose();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("pressed while a render is never answered: refused once the wait is over", async () => {
    const { panel, dir } = await editorOn("three.grib2", Buffer.concat([field(0, 250), field(2, 270), field(3, 290)]));
    try {
      await pick(panel, 0);
      const from = panel.received.length;
      const renders = marked(panel);
      const hold = holdCalls(await provider(), ["renderGrid"]);
      try {
        await panel.drive([{ id: "picker-colormap", value: "turbo" }]);
        await waitUntil(() => (hold.held() >= 1 ? true : undefined), "the recolor held");
        await panel.drive([{ id: "copy-view", click: true }]);
        await panel.pageTimer(15_000);
        const state = await panel.drive([]);
        assert.strictEqual(state.exportStatus, "View not copied: the picture is still being drawn; try again.");
        assert.strictEqual(state.exportStatusFailed, true, "styled as a refusal");
        assert.deepStrictEqual(viewsSent(panel, from), [], "nothing copied");
      } finally {
        hold.release();
      }
      // The render answered after the wait gave up sends nothing then.
      const drawn = await answerToRender(panel, renders, "the recolor drawn");
      assert.strictEqual(drawn.type, "gridReady", `${drawn.error ?? ""}`);
      await panel.pageTimer(50);
      assert.deepStrictEqual(viewsSent(panel, from), [], "nothing copied after the wait gave up");
    } finally {
      panel.dispose();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("on a field with no cells, Copy View and Save View are disabled as Export PNG is (#2309)", async () => {
    const fixture = path.join(extensionPath(), "src", "test", "fixtures", "netcdf_classic_dummy.nc");
    const agc = loadNative()!.open(fs.readFileSync(fixture)).variables().find((v) => v.name === "AGC_1202");
    assert.ok(agc, "AGC_1202 is offered for rendering");
    const p = await provider();
    const editor = await openEditor(p, fixture);
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: agc.index }));
    try {
      const first = await panel.waitSent(isType("gridError"), 0, "the refused first render");
      assert.strictEqual(first.nothingToDraw, true, "a field with no cells");
      // Nothing is drawn, so all four are disabled and say why (owner
      // decision on #2293 question 5, #2309), rather than refusing once
      // pressed.
      const exported = await panel.drive([{ id: "export-png", click: true }]);
      assertExports(exported, false, "a field with no cells");
      assert.strictEqual(exported.exportStatus, "", "Export PNG, disabled, says nothing when pressed");
      const from = panel.received.length;
      for (const button of VIEW_BUTTONS) {
        const state = await panel.drive([{ id: button.id, click: true }]);
        assert.strictEqual(state.exportStatus, "", `${button.id}: nothing said, as Export PNG`);
      }
      assert.deepStrictEqual(viewsSent(panel, from), [], "no view is copied or saved");
    } finally {
      panel.dispose();
      editor.close();
    }
  });

  test("a view the host cannot write is said of the button pressed, styled as a failure", async () => {
    const { panel, dir } = await editorOn("three.grib2", Buffer.concat([field(0, 250), field(2, 270), field(3, 290)]));
    const errors = vscode.window.showErrorMessage;
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (vscode.window as any).showErrorMessage = () => Promise.resolve(undefined);
    try {
      await pick(panel, 0);
      for (const button of VIEW_BUTTONS) {
        // The request as the page sends it, with no view: the provider's own
        // refusal comes back.
        const sentFrom = panel.sent.length;
        await panel.sendAsPage({ type: button.type, page: pageNumberOf(panel.html()), view: null });
        const done = await panel.waitSent(isType("viewDone"), sentFrom, `${button.id}: the host's answer`);
        assert.strictEqual(done.request, button.type, "the answer names the request");
        assert.strictEqual(done.outcome.status, "failed");
        const line = await exportLine(panel, button.refused, `${button.id}: the failure`);
        assert.strictEqual(line, button.refused + "the panel sent no view to write.");
        assert.strictEqual((await panel.drive([])).exportStatusFailed, true, `${button.id}: styled as a failure`);
      }
    } finally {
      vscode.window.showErrorMessage = errors;
      panel.dispose();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
