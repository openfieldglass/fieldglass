// Views survive a window reload (#1065).
//
// Developer: Reload Window used to close every render panel for good: the
// extension registered no WebviewPanelSerializer. And the editor of a file of
// many fields came back on its list with nothing drawn, whatever it drew.
//
// A reload can't run inside the test host, so each test does what VS Code
// does around one. It reads the state the page saved (VS Code keeps it), closes
// the panel or editor, and opens a new one the way VS Code opens it again after
// the reload: a render panel through the provider's serializer, which is handed
// that state, and an editor through `vscode.openWith`. Either way the new page
// finds the state already saved when it loads, as VS Code gives it back
// (`presetState`). Each test then requires the same picture, the same field
// and every control as it was.

import * as assert from "assert";
import { execFileSync } from "child_process";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import type { FieldglassEditorProvider } from "../../provider";
import { FieldglassDocument, MESSAGE_GONE } from "../../provider";
import { PICK_FROM_LIST } from "../../render-panel";
import { readViewRecord, type ViewRecord } from "../../webview/render-panel/view-record";
import {
  classicNetcdf,
  extensionPath,
  fourDimensionStore,
  isType,
  type Msg,
  openEditor,
  openReal,
  openStore,
  openStorePanel,
  pageNumberOf,
  provider,
  type RealPanel,
  waitUntil,
} from "./real-panel";

const drawnOrRefused = (m: Msg) => m && (m.type === "gridReady" || m.type === "gridError");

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

/** A classic NetCDF file with two time × level × lat × lon variables, `t`
 *  and `u`, so a view has a variable to name and held steps to keep.
 *  `times`: how many time steps it has. */
function fourDimensionFile(times = 2): Buffer {
  const values = (base: number) => Array.from({ length: times * 24 }, (_, i) => base + i * 1.5);
  return classicNetcdf(
    [["time", times], ["level", 2], ["lat", 3], ["lon", 4]],
    [
      { name: "time", dims: ["time"], attrs: { units: "days since 2000-01-01" }, values: Array.from({ length: times }, (_, i) => i) },
      { name: "level", dims: ["level"], attrs: { units: "hPa" }, values: [1000, 500] },
      { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: [-10, 0, 10] },
      { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: [0, 90, 180, 270] },
      { name: "t", dims: ["time", "level", "lat", "lon"], attrs: { units: "K" }, values: values(250) },
      { name: "u", dims: ["time", "level", "lat", "lon"], attrs: { units: "m s-1" }, values: values(-20) },
    ],
  );
}

/** Wait until the page and the provider have stopped talking. */
async function settle(panel: RealPanel): Promise<void> {
  let count = -1;
  let since = Date.now();
  await waitUntil(
    () => {
      const now = panel.sent.length + panel.received.length;
      if (now !== count) {
        count = now;
        since = Date.now();
        return undefined;
      }
      return Date.now() - since > 1500 ? true : undefined;
    },
    "the panel to settle",
    45_000,
  );
}

/** The picture on screen: the last map the provider sent, by its pixels and
 *  what it names. */
function picture(panel: RealPanel) {
  const ready = panel.sent.filter(isType("gridReady"));
  assert.ok(ready.length > 0, "a map was drawn");
  const m = ready[ready.length - 1];
  return {
    messageIndex: m.messageIndex,
    titleLine: m.titleLine,
    slice: m.slice ?? null,
    width: m.width,
    height: m.height,
    rgba: Buffer.from(m.rgba).toString("base64"),
  };
}

/** The saved state as a record of this version. */
function recordOf(saved: unknown): ViewRecord {
  const read = readViewRecord(saved);
  assert.strictEqual(read.status, "read", `the page saved a record: ${JSON.stringify(saved)}`);
  return (read as { record: ViewRecord }).record;
}

/** Open a render panel again from `state`, as VS Code does after a window
 *  reload: a new panel of the render view type, handed to the serializer,
 *  whose page finds `state` already saved. */
async function reopen(p: FieldglassEditorProvider, state: unknown): Promise<RealPanel> {
  return openReal(
    p,
    () => p.renderPanelSerializer.deserializeWebviewPanel(
      vscode.window.createWebviewPanel("fieldglass.render", "Fieldglass", vscode.ViewColumn.Beside, {}),
      state,
    ),
    "panel",
    { presetState: state },
  );
}

/** Close every editor and panel an earlier step left open. */
async function closeAll(): Promise<void> {
  await vscode.commands.executeCommand("workbench.action.closeAllEditors");
}

suite("Views survive a window reload (#1065)", function () {
  this.timeout(180_000);

  let dir = "";
  setup(() => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1065-"));
  });
  teardown(async () => {
    await closeAll();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  test("the extension asks to be started for a render panel VS Code opens again", () => {
    const manifest = JSON.parse(fs.readFileSync(path.join(extensionPath(), "package.json"), "utf8"));
    assert.ok(
      (manifest.activationEvents as string[]).includes("onWebviewPanel:fieldglass.render"),
      "a reload with a render panel open starts the extension, which restores it",
    );
  });

  test("a GRIB render panel comes back on its message, with every control and the same picture", async () => {
    const p = await provider();
    const file = path.join(dir, "three.grib2");
    fs.writeFileSync(file, Buffer.concat([field(0, 250), field(2, 270), field(3, 290)]));
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 1 }));
    let back: RealPanel | undefined;
    try {
      await panel.waitSent(drawnOrRefused, 0, "the first render");
      await settle(panel);
      // A panel saves its view as it opens, before any control is moved:
      // one reloaded at once comes back too.
      assert.deepStrictEqual(recordOf(await panel.saved()).selection?.kind, "message");
      await settle(panel);
      const done = await panel.perturb(["message-pick"], {
        "range-min": 260,
        "range-max": 300,
        "bounds-lat-min": 5,
        "bounds-lat-max": 25,
        "bounds-lon-min": 10,
        "bounds-lon-max": 50,
      });
      assert.deepStrictEqual(done.unknown, [], "the driver moves every kind of control");
      assert.ok(done.moved.includes("picker-colormap") && done.moved.includes("compare-op"), `${done.moved}`);
      await settle(panel);
      const controls = await panel.controls();
      const drawn = picture(panel);
      const saved = await panel.saved();
      const record = recordOf(saved);
      assert.deepStrictEqual(record.source, { kind: "file", uri: vscode.Uri.file(file).toString() });
      assert.strictEqual(record.selection?.kind, "message");
      assert.strictEqual((record.selection as { index: number }).index, 1);
      // The window reload: the panel and the editor go, and the panel comes
      // back alone, so it reads the file again itself.
      const title = panel.title();
      panel.dispose();
      editor.close();
      back = await reopen(p, JSON.parse(JSON.stringify(saved)));
      await back.waitSent(isType("gridReady"), 0, "the restored panel's map");
      await settle(back);
      assert.deepStrictEqual(await back.controls(), controls, "every control as it was");
      assert.deepStrictEqual(picture(back), drawn, "the same picture of the same message");
      assert.strictEqual(back.title(), title, "the tab names the same message");
    } finally {
      back?.dispose();
      panel.dispose();
      editor.close();
    }
  });

  test("a NetCDF render panel comes back on its variable and its held steps", async () => {
    const p = await provider();
    const file = path.join(dir, "four.nc");
    fs.writeFileSync(file, fourDimensionFile());
    const editor = await openEditor(p, file);
    const native = (await import("../../native")).loadNative();
    assert.ok(native, "native binding required");
    const u = native.open(fs.readFileSync(file)).variables().find((v) => v.name === "u");
    assert.ok(u, "the file has u");
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: u.index }));
    let back: RealPanel | undefined;
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      await settle(panel);
      // A held step on each axis besides the map's, and a colormap.
      await panel.drive([{ selector: '#slice-dims .slice-slider[data-dim="0"]', value: 1 }]);
      await settle(panel);
      await panel.drive([{ selector: '#slice-dims .slice-slider[data-dim="1"]', value: 1 }, { id: "picker-colormap", value: "turbo" }]);
      await settle(panel);
      const drawn = picture(panel);
      assert.deepStrictEqual(drawn.slice?.sliceIndices, [1, 1, 0, 0], "the steps were moved");
      const controls = await panel.controls();
      const saved = await panel.saved();
      assert.deepStrictEqual(recordOf(saved).selection, {
        kind: "variable",
        variable: "u",
        y: "lat",
        x: "lon",
        indices: { time: 1, level: 1, lat: 0, lon: 0 },
      });
      panel.dispose();
      editor.close();
      back = await reopen(p, saved);
      await back.waitSent(isType("gridReady"), 0, "the restored panel's map");
      await settle(back);
      assert.deepStrictEqual(picture(back), drawn, "the same slice of the same variable, drawn the same");
      assert.deepStrictEqual(await back.controls(), controls, "every control as it was");
    } finally {
      back?.dispose();
      panel.dispose();
      editor.close();
    }
  });

  test("a GRIB editor of many messages comes back drawing the one it drew, not on its bare list", async () => {
    const p = await provider();
    const file = path.join(dir, "three.grib2");
    fs.writeFileSync(file, Buffer.concat([field(0, 250), field(2, 270), field(3, 290)]));
    const open = (presetState?: unknown) => openReal(
      p,
      () => vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(file), "fieldglass.viewer"),
      "editor",
      { presetState },
    );
    const editor = await open();
    const first = await editor.waitSent(drawnOrRefused, 0, "the editor's first answer");
    // A file of many messages opens drawing its first (#2293).
    assert.strictEqual(first.type, "gridReady", `${first.error ?? ""}`);
    assert.strictEqual(first.messageIndex, 0);
    const from = editor.sent.length;
    await editor.drive([{ selector: `#inventory button.inv-draw[data-message-index="2"]`, click: true }]);
    await editor.waitSent(isType("gridReady"), from, "message 2 drawn");
    await settle(editor);
    // The view names the message drawn as soon as it is drawn, before any
    // control moves.
    const picked = recordOf(await editor.saved()).selection;
    assert.strictEqual(picked?.kind === "message" ? picked.index : null, 2, "the view names message 2");
    await editor.drive([{ id: "picker-colormap", value: "turbo" }, { id: "reverse-colormap", checked: true }]);
    await settle(editor);
    const drawn = picture(editor);
    assert.strictEqual(drawn.messageIndex, 2);
    const controls = await editor.controls();
    const saved = await editor.saved();
    await closeAll();

    const again = await open(saved);
    const answer = await again.waitSent(drawnOrRefused, 0, "the reopened editor's first answer");
    assert.strictEqual(answer.type, "gridReady", `it draws, rather than ${answer.error}`);
    await settle(again);
    assert.deepStrictEqual(picture(again), drawn, "the same message, drawn the same");
    assert.deepStrictEqual(await again.controls(), controls, "every control as it was");
    const state = await again.drive([]);
    assert.deepStrictEqual(
      state.inventory?.rows.map((r) => r.current),
      [false, false, true],
      "the list marks the message drawn",
    );
  });

  test("a GRIB editor whose saved message is gone opens on its list, as it would", async () => {
    const p = await provider();
    const file = path.join(dir, "three.grib2");
    fs.writeFileSync(file, Buffer.concat([field(0, 250), field(2, 270), field(3, 290)]));
    const open = (presetState?: unknown) => openReal(
      p,
      () => vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(file), "fieldglass.viewer"),
      "editor",
      { presetState },
    );
    const editor = await open();
    await editor.waitSent(drawnOrRefused, 0, "the editor's first answer");
    const from = editor.sent.length;
    await editor.drive([{ selector: `#inventory button.inv-draw[data-message-index="2"]`, click: true }]);
    await editor.waitSent(isType("gridReady"), from, "message 2 drawn");
    await settle(editor);
    const saved = await editor.saved();
    await closeAll();
    // Message 2 is replaced by another parameter while the window reloads.
    fs.writeFileSync(file, Buffer.concat([field(0, 250), field(2, 270), field(5, 290)]));

    const again = await open(saved);
    const answer = await again.waitSent(drawnOrRefused, 0, "the reopened editor's first answer");
    assert.strictEqual(answer.type, "gridError");
    assert.strictEqual(answer.error, PICK_FROM_LIST, "it asks for a pick, and draws no other message in its place");
  });

  test("a NetCDF editor of many variables comes back on its variable and steps", async () => {
    const p = await provider();
    const file = path.join(dir, "four.nc");
    fs.writeFileSync(file, fourDimensionFile());
    const open = (presetState?: unknown) => openReal(
      p,
      () => vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(file), "fieldglass.viewer"),
      "editor",
      { presetState },
    );
    const editor = await open();
    const first = await editor.waitSent(drawnOrRefused, 0, "the editor's first answer");
    // A file of many variables opens drawing its first (#2293).
    assert.strictEqual(first.type, "gridReady", `${first.error ?? ""}`);
    const native = (await import("../../native")).loadNative();
    assert.ok(native, "native binding required");
    const u = native.open(fs.readFileSync(file)).variables().find((v) => v.name === "u");
    assert.ok(u, "the file has u");
    let from = editor.sent.length;
    await editor.drive([{ selector: `#inventory button.inv-draw[data-variable-index="${u.index}"]`, click: true }]);
    await editor.waitSent(isType("gridReady"), from, "u drawn");
    await settle(editor);
    from = editor.sent.length;
    await editor.drive([{ selector: '#slice-dims .slice-slider[data-dim="0"]', value: 1 }]);
    await editor.waitSent(isType("gridReady"), from, "the step drawn");
    await settle(editor);
    const drawn = picture(editor);
    assert.deepStrictEqual(drawn.slice?.variableIndex, u.index);
    assert.deepStrictEqual(drawn.slice?.sliceIndices, [1, 0, 0, 0]);
    const controls = await editor.controls();
    const saved = await editor.saved();
    await closeAll();

    const again = await open(saved);
    const answer = await again.waitSent(drawnOrRefused, 0, "the reopened editor's first answer");
    assert.strictEqual(answer.type, "gridReady", `it draws, rather than ${answer.error}`);
    await settle(again);
    assert.deepStrictEqual(picture(again), drawn, "the same slice, drawn the same");
    assert.deepStrictEqual(await again.controls(), controls, "every control as it was");
  });

  test("a panel whose message is gone from its file comes back asking for one, not drawing another", async () => {
    const p = await provider();
    const file = path.join(dir, "three.grib2");
    fs.writeFileSync(file, Buffer.concat([field(0, 250), field(2, 270), field(3, 290)]));
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 2 }));
    let back: RealPanel | undefined;
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      await settle(panel);
      const saved = await panel.saved();
      panel.dispose();
      editor.close();
      fs.writeFileSync(file, Buffer.concat([field(0, 250), field(2, 270), field(5, 290)]));
      back = await reopen(p, saved);
      const answer = await back.waitSent(drawnOrRefused, 0, "the restored panel's answer");
      assert.strictEqual(answer.type, "gridError");
      assert.strictEqual(answer.error, MESSAGE_GONE);
      assert.ok(Array.isArray(answer.pickMessages) && answer.pickMessages.length === 3, "the file's messages to pick from");
      assert.ok(back.title().startsWith("pick a message"), back.title());
    } finally {
      back?.dispose();
      panel.dispose();
      editor.close();
    }
  });

  test("a panel whose variable is gone comes back naming it and asking for one", async () => {
    const p = await provider();
    const file = path.join(dir, "four.nc");
    fs.writeFileSync(file, fourDimensionFile());
    const editor = await openEditor(p, file);
    const native = (await import("../../native")).loadNative();
    assert.ok(native, "native binding required");
    const u = native.open(fs.readFileSync(file)).variables().find((v) => v.name === "u");
    assert.ok(u, "the file has u");
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: u.index }));
    let back: RealPanel | undefined;
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      await settle(panel);
      const saved = recordOf(await panel.saved());
      panel.dispose();
      editor.close();
      // The same view, naming a variable this file does not have.
      const gone = { ...saved, selection: { ...saved.selection, variable: "v" } };
      back = await reopen(p, gone);
      const answer = await back.waitSent(drawnOrRefused, 0, "the restored panel's answer");
      assert.strictEqual(answer.type, "gridError");
      assert.match(String(answer.error), /^v is no longer in the file/);
      assert.strictEqual(answer.pickVariable, true);
    } finally {
      back?.dispose();
      panel.dispose();
      editor.close();
    }
  });

  test("a variable's panel whose view names no variable asks for one, not drawing the first (#1528)", async () => {
    const p = await provider();
    const file = path.join(dir, "four.nc");
    fs.writeFileSync(file, fourDimensionFile());
    const source = { kind: "file", uri: vscode.Uri.file(file).toString() };
    const cases: Array<[unknown, RegExp]> = [
      [{ version: 1, source }, /^This view names no variable, so nothing was drawn\. Pick a variable to draw\./],
      [
        { version: 1, source, selection: { kind: "message", index: 0, key: { edition: "grib2" } } },
        /^This view names a GRIB message, not a variable, so nothing was drawn\. Pick a variable to draw\./,
      ],
    ];
    for (const [state, says] of cases) {
      const back = await reopen(p, state);
      try {
        const answer = await back.waitSent(drawnOrRefused, 0, "the restored panel's answer");
        assert.strictEqual(answer.type, "gridError", JSON.stringify(state));
        assert.match(String(answer.error), says);
        assert.strictEqual(answer.pickVariable, true);
        assert.strictEqual(back.sent.filter(isType("gridReady")).length, 0, "nothing drawn");
      } finally {
        back.dispose();
      }
    }
  });

  test("a view that can't be opened again says why on the panel, never leaving it blank", async () => {
    const p = await provider();
    // A FIFO the view names: reading it would wait for a writer for good.
    const fifo = () => {
      const at = path.join(dir, "pipe.grib2");
      if (!fs.existsSync(at)) execFileSync("mkfifo", [at]);
      return at;
    };
    const cases: Array<[unknown, RegExp]> = [
      [{ version: 1, source: { kind: "file", uri: vscode.Uri.file(path.join(dir, "missing.grib2")).toString() } }, /missing\.grib2 could not be read again/],
      [{ version: 2, source: { kind: "file", uri: "file:///x.grib2" } }, /newer version of Fieldglass \(view version 2; this one reads 1\)/],
      [{ version: 1, source: { kind: "kernel", notebook: "a.ipynb" } }, /source of kind "kernel"/],
      [{ version: 1 }, /does not say which file it drew/],
      // A saved view is data: one naming a web address is not fetched.
      [{ version: 1, source: { kind: "file", uri: "https://example.com/t.grib2" } }, /names a file at "https:\/\/example\.com\/t\.grib2", and Fieldglass opens a view again only from file:\./],
      // Nor one on another host's share (#1528), or one from a remote
      // window's own scheme, which the extension sees as file:.
      [{ version: 1, source: { kind: "file", uri: "file://server/share/t.grib2" } }, /names a file on the host "server", and Fieldglass opens a view again only from a file on this machine/],
      [{ version: 1, source: { kind: "file", uri: "vscode-remote://ssh-remote%2Bhost/t.grib2" } }, /only from file:\./],
      // A store is opened by its path, which only a file URI has.
      [{ version: 1, source: { kind: "store", uri: "vscode-remote://ssh-remote%2Bhost/data/t.zarr" } }, /names a Zarr store at .*only from file:\./],
      [{ version: "1" }, /could not be read/],
      [undefined, /saved no view/],
      // A URI that does not parse is said, not thrown (#1528).
      [{ version: 1, source: { kind: "file", uri: "not a scheme:x" } }, /names its file as "not a scheme:x", which is not a URI/],
      // Only a regular file: a folder, a FIFO or a device is not read (#1528).
      [{ version: 1, source: { kind: "file", uri: vscode.Uri.file(dir).toString() } }, /which is not a regular file/],
      [{ version: 1, source: { kind: "store", uri: vscode.Uri.file(path.join(extensionPath(), "package.json")).toString() } }, /as a Zarr store, and it is not a folder/],
      ...(process.platform === "win32"
        ? []
        : ([
          [{ version: 1, source: { kind: "file", uri: vscode.Uri.file(fifo()).toString() } }, /which is not a regular file/],
          [{ version: 1, source: { kind: "file", uri: "file:///dev/zero" } }, /zero, which is not a regular file/],
        ] as Array<[unknown, RegExp]>)),
    ];
    for (const [state, reason] of cases) {
      const panel = vscode.window.createWebviewPanel("fieldglass.render", "Fieldglass", vscode.ViewColumn.Beside, {});
      try {
        await p.renderPanelSerializer.deserializeWebviewPanel(panel, state);
        const html = panel.webview.html;
        assert.match(html, /Nothing drawn/, JSON.stringify(state));
        assert.match(html.replace(/&quot;/g, '"'), reason, JSON.stringify(state));
        assert.strictEqual(panel.webview.options.enableScripts, false, "no script runs on it");
      } finally {
        panel.dispose();
      }
    }
    // A file that is not one Fieldglass draws.
    const text = path.join(dir, "notes.txt");
    fs.writeFileSync(text, "not a field");
    const panel = vscode.window.createWebviewPanel("fieldglass.render", "Fieldglass", vscode.ViewColumn.Beside, {});
    try {
      await p.renderPanelSerializer.deserializeWebviewPanel(panel, {
        version: 1,
        source: { kind: "file", uri: vscode.Uri.file(text).toString() },
      });
      assert.match(panel.webview.html, /notes\.txt is no longer a file Fieldglass draws/);
    } finally {
      panel.dispose();
    }
  });

  test("a tab shown again is answered from the picture it had, not drawn again", async () => {
    const p = await provider();
    const file = path.join(dir, "three.grib2");
    fs.writeFileSync(file, Buffer.concat([field(0, 250), field(2, 270), field(3, 290)]));
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 1 }));
    const off = p.offThread;
    const run = off.run.bind(off);
    let renders = 0;
    off.run = ((handle, method, args, signal) => {
      if (method === "renderGrid") renders += 1;
      return run(handle, method, args, signal);
    }) as typeof off.run;
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      await settle(panel);
      const drawn = picture(panel);
      const before = renders;
      const from = panel.sent.length;
      await panel.hideShow();
      await panel.waitSent(isType("gridReady"), from, "the map after the tab is shown again");
      await settle(panel);
      assert.strictEqual(renders - before, 0, "nothing was drawn again");
      assert.deepStrictEqual(picture(panel), drawn, "and the page has the same picture");
      // A change is still drawn.
      const changed = panel.sent.length;
      await panel.drive([{ id: "picker-colormap", value: "turbo" }]);
      await panel.waitSent(isType("gridReady"), changed, "the new colormap's map");
      assert.strictEqual(renders - before, 1, "a new colormap is drawn");
    } finally {
      off.run = run;
      panel.dispose();
      editor.close();
    }
  });

  test("Open in New Panel during a pick opens the message on screen, not the one on its way", async () => {
    const p = await provider();
    const file = path.join(dir, "three.grib2");
    fs.writeFileSync(file, Buffer.concat([field(0, 250), field(2, 270), field(3, 290)]));
    const editor = await openReal(
      p,
      () => vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(file), "fieldglass.viewer"),
      "editor",
    );
    // The editor opens drawing message 0, its first (#2293).
    const firstDrawn = await editor.waitSent(drawnOrRefused, 0, "the editor's first answer");
    assert.strictEqual(firstDrawn.messageIndex, 0, "message 0 drawn");
    await settle(editor);
    // The next map is still being drawn: the pick of message 2 is asked
    // for, and its render waits until the test lets it go.
    const off = p.offThread;
    const run = off.run.bind(off);
    let release: () => void = () => undefined;
    const gate = new Promise<void>((resolve) => (release = resolve));
    let waiting = 0;
    off.run = (async (handle, method, args, signal) => {
      if (method === "renderGrid") {
        waiting += 1;
        await gate;
      }
      return run(handle, method, args, signal);
    }) as typeof off.run;
    let opened: RealPanel | undefined;
    try {
      await editor.drive([{ selector: `#inventory button.inv-draw[data-message-index="2"]`, click: true }]);
      await waitUntil(() => (waiting > 0 ? true : undefined), "message 2's render, started");
      off.run = run;
      opened = await openReal(p, () => editor.drive([{ id: "open-new-panel", click: true }]).then(() => undefined));
      const answer = await opened.waitSent(isType("gridReady"), 0, "the new panel's map");
      assert.strictEqual(answer.messageIndex, 0, "the message on screen when it was asked for");
    } finally {
      off.run = run;
      release();
      opened?.dispose();
    }
  });

  test("the probe and the arrows during a pick read the message on screen, not the one on its way", async () => {
    const p = await provider();
    const file = path.join(dir, "three.grib2");
    fs.writeFileSync(file, Buffer.concat([field(0, 250), field(2, 270), field(3, 290)]));
    const editor = await openReal(
      p,
      () => vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(file), "fieldglass.viewer"),
      "editor",
    );
    // The editor opens drawing message 0, its first (#2293).
    const firstDrawn = await editor.waitSent(drawnOrRefused, 0, "the editor's first answer");
    assert.strictEqual(firstDrawn.messageIndex, 0, "message 0 drawn");
    let from = editor.sent.length;
    await settle(editor);
    const off = p.offThread;
    const run = off.run.bind(off);
    let release: () => void = () => undefined;
    const gate = new Promise<void>((resolve) => (release = resolve));
    let waiting = 0;
    off.run = (async (handle, method, args, signal) => {
      if (method === "renderGrid") {
        waiting += 1;
        await gate;
      }
      return run(handle, method, args, signal);
    }) as typeof off.run;
    try {
      await editor.drive([{ selector: `#inventory button.inv-draw[data-message-index="2"]`, click: true }]);
      await waitUntil(() => (waiting > 0 ? true : undefined), "message 2's render, started");
      from = editor.sent.length;
      const page = pageNumberOf(editor.html());
      await editor.sendAsPage({ type: "probeRequest", page, seq: 9001, px: 1, py: 1 });
      await editor.sendAsPage({ type: "vectorRequest", page, seq: 9002, messageIndexV: 1 });
      const probe = await editor.waitSent((m: Msg) => m && m.type === "probeResult" && m.seq === 9001, from, "the probe's answer");
      const arrows = await editor.waitSent((m: Msg) => m && m.type === "vectorResult" && m.seq === 9002, from, "the arrows' answer");
      assert.strictEqual(probe.messageIndex, 0, "the probe reads the message on screen");
      assert.strictEqual(arrows.messageIndex, 0, "the arrows are of the message on screen");
    } finally {
      off.run = run;
      release();
    }
  });

  test("a view saved before its message's identity gained a field still finds the message", async () => {
    const p = await provider();
    const file = path.join(dir, "three.grib2");
    fs.writeFileSync(file, Buffer.concat([field(0, 250), field(2, 270), field(3, 290)]));
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 2 }));
    let back: RealPanel | undefined;
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      await settle(panel);
      const drawn = picture(panel);
      const saved = recordOf(await panel.saved());
      const key = saved.selection?.kind === "message" ? saved.selection.key : null;
      assert.ok(key && typeof key === "object" && !Array.isArray(key), `the identity is kept as its fields: ${JSON.stringify(key)}`);
      // As a build before the fingerprint gained a field saved it: one of
      // its fields left out. The file is also written with the message
      // first, so its index no longer names it: it is found by identity.
      const older: Record<string, unknown> = { ...key };
      const dropped = Object.keys(older).find((k) => k !== "edition");
      assert.ok(dropped, "the fingerprint has a field to leave out");
      delete older[dropped];
      panel.dispose();
      editor.close();
      fs.writeFileSync(file, Buffer.concat([field(3, 290), field(0, 250), field(2, 270)]));
      back = await reopen(p, { ...saved, selection: { kind: "message", index: 2, key: older } });
      const answer = await back.waitSent(drawnOrRefused, 0, "the restored panel's answer");
      assert.strictEqual(answer.type, "gridReady", `it draws, rather than ${answer.error}`);
      assert.strictEqual(answer.messageIndex, 0, "the message, where it now is");
      assert.strictEqual(picture(back).rgba, drawn.rgba, "the same picture");
    } finally {
      back?.dispose();
      panel.dispose();
      editor.close();
    }
  });

  test("a panel opened again beside its file's editor draws from the editor's copy, not a second one", async () => {
    const p = await provider();
    const file = path.join(dir, "three.grib2");
    fs.writeFileSync(file, Buffer.concat([field(0, 250), field(2, 270), field(3, 290)]));
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 1 }));
    let back: RealPanel | undefined;
    const create = FieldglassDocument.create;
    let reads = 0;
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      await settle(panel);
      const drawn = picture(panel);
      const saved = await panel.saved();
      panel.dispose();
      FieldglassDocument.create = (uri) => {
        reads += 1;
        return create.call(FieldglassDocument, uri);
      };
      back = await reopen(p, saved);
      await back.waitSent(isType("gridReady"), 0, "the restored panel's map");
      assert.strictEqual(reads, 0, "the file is not read again while its editor holds it");
      assert.deepStrictEqual(picture(back), drawn);
    } finally {
      FieldglassDocument.create = create;
      back?.dispose();
      panel.dispose();
      editor.close();
    }
  });

  test("a held step the file no longer has is not drawn as another one", async () => {
    const p = await provider();
    const file = path.join(dir, "four.nc");
    fs.writeFileSync(file, fourDimensionFile());
    const editor = await openEditor(p, file);
    const native = (await import("../../native")).loadNative();
    assert.ok(native, "native binding required");
    const u = native.open(fs.readFileSync(file)).variables().find((v) => v.name === "u");
    assert.ok(u, "the file has u");
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: u.index }));
    let back: RealPanel | undefined;
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      await settle(panel);
      await panel.drive([{ selector: '#slice-dims .slice-slider[data-dim="0"]', value: 1 }]);
      await settle(panel);
      const saved = await panel.saved();
      const sel = recordOf(saved).selection;
      assert.strictEqual(sel?.kind === "variable" ? sel.indices.time : null, 1, "the view holds the second time");
      panel.dispose();
      editor.close();
      // The file now has one time: the second is gone.
      fs.writeFileSync(file, fourDimensionFile(1));
      back = await reopen(p, saved);
      const answer = await back.waitSent(drawnOrRefused, 0, "the restored panel's answer");
      assert.strictEqual(answer.type, "gridError", "nothing is drawn, not the first time in its place");
      assert.match(String(answer.error), /^u no longer has step 2 of time, which now has 1, so nothing was drawn\. Pick a variable to draw\.$/);
      assert.strictEqual(answer.pickVariable, true);
    } finally {
      back?.dispose();
      panel.dispose();
      editor.close();
    }
  });

  test("an editor whose held step is gone opens on its list rather than on another step", async () => {
    const p = await provider();
    const file = path.join(dir, "four.nc");
    fs.writeFileSync(file, fourDimensionFile());
    const open = (presetState?: unknown) => openReal(
      p,
      () => vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(file), "fieldglass.viewer"),
      "editor",
      { presetState },
    );
    const editor = await open();
    await editor.waitSent(drawnOrRefused, 0, "the editor's first answer");
    const native = (await import("../../native")).loadNative();
    assert.ok(native, "native binding required");
    const u = native.open(fs.readFileSync(file)).variables().find((v) => v.name === "u");
    assert.ok(u, "the file has u");
    let from = editor.sent.length;
    await editor.drive([{ selector: `#inventory button.inv-draw[data-variable-index="${u.index}"]`, click: true }]);
    await editor.waitSent(isType("gridReady"), from, "u drawn");
    await settle(editor);
    from = editor.sent.length;
    await editor.drive([{ selector: '#slice-dims .slice-slider[data-dim="0"]', value: 1 }]);
    await editor.waitSent(isType("gridReady"), from, "the second time drawn");
    await settle(editor);
    const saved = await editor.saved();
    await closeAll();
    fs.writeFileSync(file, fourDimensionFile(1));

    const again = await open(saved);
    const answer = await again.waitSent(drawnOrRefused, 0, "the reopened editor's first answer");
    assert.strictEqual(answer.type, "gridError", "the first time is not drawn in the second's place");
    assert.strictEqual(answer.error, PICK_FROM_LIST);
  });

  suite("a Zarr store", () => {
    /** Step `panel`'s time to its second and change its colormap. */
    async function moveOn(panel: RealPanel): Promise<void> {
      await settle(panel);
      await panel.drive([{ selector: '#slice-dims .slice-slider[data-dim="0"]', value: 1 }, { id: "picker-colormap", value: "turbo" }]);
      await settle(panel);
    }

    test("a panel of its own comes back on its variable and its steps", async () => {
      const p = await provider();
      const store = path.join(dir, "four.zarr");
      fourDimensionStore(store);
      const panel = await openStorePanel(p, vscode.Uri.file(store), "t");
      let back: RealPanel | undefined;
      try {
        await panel.waitSent(isType("gridReady"), 0, "the panel's first render");
        await moveOn(panel);
        const drawn = picture(panel);
        assert.deepStrictEqual(drawn.slice?.sliceIndices.slice(0, 1), [1], "the step was moved");
        const controls = await panel.controls();
        const saved = await panel.saved();
        const record = recordOf(saved);
        assert.deepStrictEqual(record.source, { kind: "store", uri: vscode.Uri.file(store).toString() });
        assert.strictEqual(record.page?.viewer, undefined, "a panel of its own, not the store's page");
        panel.dispose();
        back = await reopen(p, saved);
        await back.waitSent(isType("gridReady"), 0, "the restored panel's map");
        await settle(back);
        assert.deepStrictEqual(picture(back), drawn, "the same slice of the same variable");
        assert.deepStrictEqual(await back.controls(), controls, "every control as it was");
      } finally {
        back?.dispose();
        panel.dispose();
      }
    });

    test("the store's own page comes back drawing the variable it drew", async () => {
      const p = await provider();
      const store = path.join(dir, "four.zarr");
      fourDimensionStore(store);
      const page = await openStore(p, vscode.Uri.file(store), "u");
      let back: RealPanel | undefined;
      try {
        await page.waitSent(isType("gridReady"), 0, "u drawn");
        await moveOn(page);
        const drawn = picture(page);
        const controls = await page.controls();
        const saved = await page.saved();
        assert.strictEqual(recordOf(saved).page?.viewer, true, "the store's page says so");
        page.dispose();
        back = await reopen(p, saved);
        const answer = await back.waitSent(drawnOrRefused, 0, "the restored page's first answer");
        assert.strictEqual(answer.type, "gridReady", `it draws, rather than ${answer.error}`);
        await settle(back);
        assert.deepStrictEqual(picture(back), drawn, "the same slice of the same variable");
        assert.deepStrictEqual(await back.controls(), controls, "every control as it was");
        const state = await back.drive([]);
        assert.ok(state.inventory, "with the store's list beside the map");
      } finally {
        back?.dispose();
        page.dispose();
      }
    });

    test("a panel whose variable is gone from the store comes back naming it and asking for one", async () => {
      const p = await provider();
      const store = path.join(dir, "four.zarr");
      fourDimensionStore(store);
      const panel = await openStorePanel(p, vscode.Uri.file(store), "t");
      let back: RealPanel | undefined;
      try {
        await panel.waitSent(isType("gridReady"), 0, "the panel's first render");
        await settle(panel);
        const saved = await panel.saved();
        panel.dispose();
        fs.rmSync(path.join(store, "t"), { recursive: true, force: true });
        back = await reopen(p, saved);
        const answer = await back.waitSent(drawnOrRefused, 0, "the restored panel's answer");
        assert.strictEqual(answer.type, "gridError");
        assert.match(String(answer.error), /^t is no longer in the store, so nothing was drawn/);
        assert.strictEqual(answer.pickVariable, true);
      } finally {
        back?.dispose();
        panel.dispose();
      }
    });
  });
});
