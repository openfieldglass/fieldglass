// File: Revert File on an open editor (#1217).
//
// Revert reads the file from disk again. The editor page used to be left as it
// was: the provider posted an `update` the read-only page ignores, so the table
// kept the old file's rows, and a row clicked afterwards sent its number, which
// was served against the new file. A NetCDF document was opened into the GRIB
// handle map instead, and its own handle was never replaced, so its dump and
// every slice panel stayed on the old bytes.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vm from "vm";
import * as vscode from "vscode";

import { loadNative } from "../../native";
import { type FieldglassEditorProvider, groupLevelLabels, listMessages, renderHtml } from "../../provider";
import { extensionPath, inventoryOf, isType, type Msg, openEditor, openReal, pageNumberOf, provider, waitUntil } from "./real-panel";
import { PAGE_DATA_SELECTOR } from "../../webview/page-data";
import { fakeWebview, pageBundle, pageData } from "./fake-webview";

function gribFixture(name: string): Buffer {
  return fs.readFileSync(path.join(extensionPath(), "src", "test", "fixtures", name));
}

function netcdfFixture(name: string): Buffer {
  return fs.readFileSync(
    path.join(extensionPath(), "..", "crates", "fieldglass-netcdf", "tests", "fixtures", name),
  );
}

/** The name of each row in the editor's list of messages (#1055), with the
 *  message number its button draws. */
function tableRows(html: string): string[] {
  const inv = inventoryOf(html);
  assert.ok(inv, "the editor lists the file's messages");
  return inv.rows.map((r) => `${r.draws} ${r.name}`);
}

/** What the list would show for `bytes`: a row per group, named by its
 *  label (#2293, #2309), drawing its first message. */
function rowsOf(bytes: Buffer): string[] {
  const native = loadNative();
  assert.ok(native, "native binding required");
  const h = native.open(bytes);
  assert.strictEqual(listMessages(h).length, h.count(), "every message is listed");
  return h.messageGroups().map((g) => `${g.cells[0].message} ${g.label}`);
}

async function revert(p: FieldglassEditorProvider, doc: Parameters<FieldglassEditorProvider["revertCustomDocument"]>[0]) {
  await p.revertCustomDocument(doc, new vscode.CancellationTokenSource().token);
}

suite("File: Revert File", function () {
  this.timeout(60_000);

  test("a GRIB editor's table is written from the reverted file, and the old table's rows open nothing", async () => {
    // Temperature then MSLP, overwritten by MSLP then temperature: every row
    // number names another field after the revert.
    const before = Buffer.concat([gribFixture("regular_latlon_surface.grib2"), gribFixture("eta_lambert_msg0.grib2")]);
    const after = Buffer.concat([gribFixture("eta_lambert_msg0.grib2"), gribFixture("regular_latlon_surface.grib2")]);
    const p = await provider();
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1217-"));
    const file = path.join(dir, "reverted.grib2");
    fs.writeFileSync(file, before);
    const editor = await openEditor(p, file);
    try {
      assert.deepStrictEqual(tableRows(editor.html()), rowsOf(before));
      const oldPage = pageNumberOf(editor.html());

      fs.writeFileSync(file, after);
      await revert(p, editor.document);
      // The editor's page asks again once it is written, and is written from
      // the new file (#1055).
      editor.asksAgain();
      await waitUntil(
        () => (JSON.stringify(tableRows(editor.html())) === JSON.stringify(rowsOf(after)) ? true : undefined),
        "the list to name the new file's messages",
      );
      assert.notStrictEqual(pageNumberOf(editor.html()), oldPage, "the page is numbered afresh");

      // The new list's first message draws the new file's message 0 under its own
      // heading.
      const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
      try {
        const drawn = await panel.waitSent(isType("gridReady"), 0, "the render");
        const native = loadNative();
        assert.ok(native);
        const h = native.open(after);
        const m = h.message(0);
        // A level with no number is named by its type.
        const level = groupLevelLabels(h.messageGroups()).get(0) ?? m.displayLevelType;
        assert.strictEqual(drawn.titleLine, `${m.parameter} · ${level}` + (m.units ? ` (${m.units})` : ""));
      } finally {
        panel.dispose();
      }
    } finally {
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a NetCDF editor and its slice panel are written from the reverted file", async () => {
    // `sst` is the first of ERSST's two variables and the second of OISST's.
    const before = netcdfFixture("ersst_v5_187001_cdf1.nc");
    const after = netcdfFixture("oisst_avhrr_v2.nc");
    const native = loadNative();
    assert.ok(native, "native binding required");
    const indexIn = (bytes: Buffer) => native.open(bytes).variables().find((v) => v.name === "sst")!.index;
    assert.notStrictEqual(indexIn(before), indexIn(after), "sst moves");

    const p = await provider();
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1217-"));
    const file = path.join(dir, "reverted.nc");
    const key = vscode.Uri.file(file).toString();
    fs.writeFileSync(file, before);
    const editor = await openEditor(p, file);
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const gribHandles = (p as any)._handlesByDoc as Map<string, unknown>;
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: indexIn(before) }));
    try {
      const opened = await panel.waitSent(isType("gridReady"), 0, "the first render");
      assert.strictEqual(opened.messageIndex, indexIn(before));
      const listsIce = () => !!inventoryOf(editor.html())?.rows.some((r) => r.name === "ice" && r.draws !== null);
      assert.ok(!listsIce(), "ERSST has no ice");
      const oldPage = pageNumberOf(editor.html());

      fs.writeFileSync(file, after);
      const from = panel.sent.length;
      await revert(p, editor.document);
      // The editor's page asks again once it is written, and is written from
      // the new file (#1055).
      editor.asksAgain();
      await waitUntil(() => (listsIce() ? true : undefined), "the list to name the new file's variables");
      assert.ok(!gribHandles.has(key), "a NetCDF document has no GRIB handle");

      // The slice panel asks again on its own, and finds sst by name.
      const reply = await panel.waitSent(
        (m: Msg) => m && (m.type === "gridReady" || m.type === "gridError"),
        from,
        "the render after the revert",
      );
      assert.strictEqual(reply.type, "gridReady", `${reply.error ?? ""}`);
      assert.strictEqual(reply.messageIndex, indexIn(after), "sst at its number in the new file");
      assert.match(reply.titleLine, /^sst\b/);
      const state = await panel.drive([]);
      assert.strictEqual(state.sliceVariable, "sst");
      assert.deepStrictEqual(state.sliceVariables, ["ice", "sst"]);
      assert.notStrictEqual(pageNumberOf(editor.html()), oldPage, "the page is numbered afresh");
    } finally {
      panel.dispose();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  // Since #1055 the metadata page is the editor's only for a file with
  // nothing to draw, and has no Render buttons. Its script still drops a
  // message for a page it replaced, and one from another origin, which these
  // check through its dormant P1 boxes on pages `renderHtml` writes under two
  // numbers.
  function editablePage(page: number): string {
    const native = loadNative();
    assert.ok(native, "native binding required");
    const messages = listMessages(native.open(gribFixture("spectral_simple_t63.grib1")));
    return renderHtml(fakeWebview(), "grib1", "reverted.grib1", messages, undefined, undefined, true, page);
  }
  const update = (p1Octet: number, page: number) => ({
    type: "update",
    page,
    messages: [{ index: 0, identification: { edition: "grib1", p1Octet } }],
  });

  test("an update from a replaced metadata page changes nothing on the new page (#1219)", () => {
    const page = runEditorScript(editablePage(5));
    assert.deepStrictEqual(page.posted.map((m) => m.page), [5], "the page's own ready is numbered");
    const before = page.p1(0);
    page.receive(update(9, 4));
    assert.strictEqual(page.p1(0), before, "the old page's update is dropped");
    page.receive(update(9, 5));
    assert.strictEqual(page.p1(0), "9", "this page's own is taken");
  });

  test("the metadata page ignores a message from another origin (#1809)", () => {
    const page = runEditorScript(editablePage(3));
    const before = page.p1(0);
    page.receive(update(11, 3), "https://example.invalid");
    assert.strictEqual(page.p1(0), before, "another origin's message is ignored");
    page.receive(update(11, 3));
    assert.strictEqual(page.p1(0), "11");
  });

  test("a CSV export whose file was reverted during the layout prompt writes nothing (#1219)", async () => {
    const before = Buffer.concat([gribFixture("regular_latlon_surface.grib2"), gribFixture("eta_lambert_msg0.grib2")]);
    const after = Buffer.concat([gribFixture("eta_lambert_msg0.grib2"), gribFixture("regular_latlon_surface.grib2")]);
    const p = await provider();
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1219-"));
    const file = path.join(dir, "reverted.grib2");
    fs.writeFileSync(file, before);
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
    await panel.waitSent(isType("gridReady"), 0, "the first render");
    const errors: string[] = [];
    let saveAsked = false;
    const w = vscode.window as unknown as Record<string, unknown>;
    const saved = { showQuickPick: w.showQuickPick, showSaveDialog: w.showSaveDialog, showErrorMessage: w.showErrorMessage };
    w.showQuickPick = async (items: Array<{ format?: string }>) => {
      // The revert lands while the layout prompt is open.
      fs.writeFileSync(file, after);
      await revert(p, editor.document);
      return items.find((i) => i.format === "matrix");
    };
    w.showSaveDialog = () => {
      saveAsked = true;
      return Promise.resolve(undefined);
    };
    w.showErrorMessage = (message: string) => {
      errors.push(message);
      return Promise.resolve(undefined);
    };
    try {
      await panel.drive([{ id: "export-csv", click: true }]);
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      await (p as any)._csvExport;
      assert.ok(!saveAsked, "no destination is asked for a CSV of the old file");
      assert.strictEqual(errors.length, 1, `one refusal: ${errors.join("; ")}`);
      assert.match(errors[0], /file changed/);
    } finally {
      Object.assign(w, saved);
      panel.dispose();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a CSV export whose file was reverted during the save dialog writes nothing (#1219)", async () => {
    const before = Buffer.concat([gribFixture("regular_latlon_surface.grib2"), gribFixture("eta_lambert_msg0.grib2")]);
    const after = Buffer.concat([gribFixture("eta_lambert_msg0.grib2"), gribFixture("regular_latlon_surface.grib2")]);
    const p = await provider();
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1219-"));
    const file = path.join(dir, "reverted.grib2");
    const out = path.join(dir, "out.csv");
    fs.writeFileSync(file, before);
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
    await panel.waitSent(isType("gridReady"), 0, "the first render");
    const errors: string[] = [];
    const w = vscode.window as unknown as Record<string, unknown>;
    const saved = { showQuickPick: w.showQuickPick, showSaveDialog: w.showSaveDialog, showErrorMessage: w.showErrorMessage };
    w.showQuickPick = (items: Array<{ format?: string }>) => Promise.resolve(items.find((i) => i.format === "matrix"));
    w.showSaveDialog = async () => {
      // The revert lands while the destination dialog is open.
      fs.writeFileSync(file, after);
      await revert(p, editor.document);
      return vscode.Uri.file(out);
    };
    w.showErrorMessage = (message: string) => {
      errors.push(message);
      return Promise.resolve(undefined);
    };
    try {
      await panel.drive([{ id: "export-csv", click: true }]);
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      await (p as any)._csvExport;
      assert.ok(!fs.existsSync(out), "the old file's field is not written");
      assert.strictEqual(errors.length, 1, `one refusal: ${errors.join("; ")}`);
      assert.match(errors[0], /file changed/);
    } finally {
      Object.assign(w, saved);
      panel.dispose();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a slice CSV export whose file was reverted during the layout prompt writes nothing (#1219)", async () => {
    const before = netcdfFixture("ersst_v5_187001_cdf1.nc");
    const after = netcdfFixture("oisst_avhrr_v2.nc");
    const p = await provider();
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1219-"));
    const file = path.join(dir, "reverted.nc");
    fs.writeFileSync(file, before);
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: 0 }));
    const errors: string[] = [];
    let saveAsked = false;
    const w = vscode.window as unknown as Record<string, unknown>;
    const saved = { showQuickPick: w.showQuickPick, showSaveDialog: w.showSaveDialog, showErrorMessage: w.showErrorMessage };
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      w.showQuickPick = async (items: Array<{ format?: string }>) => {
        fs.writeFileSync(file, after);
        await revert(p, editor.document);
        return items.find((i) => i.format === "matrix");
      };
      w.showSaveDialog = () => {
        saveAsked = true;
        return Promise.resolve(undefined);
      };
      w.showErrorMessage = (message: string) => {
        errors.push(message);
        return Promise.resolve(undefined);
      };
      await panel.drive([{ id: "export-csv", click: true }]);
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      await (p as any)._csvExport;
      assert.ok(!saveAsked, "no destination is asked for a CSV of the old file");
      assert.strictEqual(errors.length, 1, `one refusal: ${errors.join("; ")}`);
      assert.match(errors[0], /file changed/);
    } finally {
      Object.assign(w, saved);
      panel.dispose();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  // Export PNG has the same shape as the CSV export (#1315): the image and its
  // name were made from the old file before the save dialog opened.
  for (const kind of ["GRIB", "NetCDF"] as const) {
    test(`a ${kind} render panel's PNG export whose file was reverted during the save dialog writes nothing (#1315)`, async () => {
      const grib = kind === "GRIB";
      const before = grib ? gribFixture("regular_latlon_surface.grib2") : netcdfFixture("ersst_v5_187001_cdf1.nc");
      const after = grib ? gribFixture("eta_lambert_msg0.grib2") : netcdfFixture("oisst_avhrr_v2.nc");
      const p = await provider();
      const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1315-"));
      const file = path.join(dir, grib ? "reverted.grib2" : "reverted.nc");
      const out = path.join(dir, "out.png");
      fs.writeFileSync(file, before);
      const editor = await openEditor(p, file);
      const panel = await openReal(p, () =>
        editor.send(grib ? { type: "decodeGrid", messageIndex: 0 } : { type: "renderVariable", variableIndex: 0 }),
      );
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      const errors: string[] = [];
      const w = vscode.window as unknown as Record<string, unknown>;
      const saved = { showSaveDialog: w.showSaveDialog, showErrorMessage: w.showErrorMessage };
      w.showSaveDialog = async () => {
        // The revert lands while the destination dialog is open.
        fs.writeFileSync(file, after);
        await revert(p, editor.document);
        return vscode.Uri.file(out);
      };
      w.showErrorMessage = (message: string) => {
        errors.push(message);
        return Promise.resolve(undefined);
      };
      try {
        const sentFrom = panel.sent.length;
        await panel.drive([{ id: "export-png", click: true }]);
        const done = await panel.waitSent(isType("exportPngDone"), sentFrom, "the PNG export's outcome");
        assert.strictEqual((done as { outcome?: { status?: string } }).outcome?.status, "failed");
        assert.ok(!fs.existsSync(out), "the old file's image is not written");
        assert.strictEqual(errors.length, 1, `one refusal: ${errors.join("; ")}`);
        assert.match(errors[0], /file changed/);
      } finally {
        Object.assign(w, saved);
        panel.dispose();
        editor.close();
        fs.rmSync(dir, { recursive: true, force: true });
      }
    });
  }
});

/** The stand-in page's origin, as a webview's reads. */
const PAGE_ORIGIN = "vscode-webview://fieldglass-test";

/** The editor page's own script, run against a stand-in document: the status
 *  elements it writes to, and the messages it posts. `receive` delivers a
 *  message to it as the webview would. The script is the bundle the page
 *  loads, and it reads the page's data block as it does there (#1809). */
function runEditorScript(html: string) {
  const script = pageBundle(html);
  assert.ok(script, "the page has its script");
  const dataBlock = { textContent: JSON.stringify(pageData(html)) };
  const elements = new Map<string, { textContent: string }>();
  const posted: Msg[] = [];
  const listeners: Array<(e: { data: Msg; origin: string }) => void> = [];
  // The dormant P1 boxes, by message number.
  const inputs = new Map<string, { value: string }>();
  const input = (index: string) => {
    let e = inputs.get(index);
    if (!e) inputs.set(index, (e = { value: "" }));
    return e;
  };
  const el = (id: string) => {
    let e = elements.get(id);
    if (!e) elements.set(id, (e = { textContent: "" }));
    return e;
  };
  vm.runInNewContext(script, {
    acquireVsCodeApi: () => ({ postMessage: (m: Msg) => posted.push(m) }),
    document: {
      getElementById: el,
      // The page finds its data block by type and id, never by id alone.
      querySelector: (selector: string) => {
        if (selector === PAGE_DATA_SELECTOR) return dataBlock;
        const p1 = /^input\.p1-input\[data-message-index="(\d+)"\]$/.exec(selector);
        return p1 ? input(p1[1]) : null;
      },
      querySelectorAll: () => [],
      activeElement: null,
      addEventListener: () => {},
    },
    window: {
      origin: PAGE_ORIGIN,
      addEventListener: (_t: string, cb: (e: { data: Msg; origin: string }) => void) => listeners.push(cb),
    },
  });
  return {
    posted,
    /** Deliver `m` as the webview host does, from the page's own origin, or
     *  from `origin` as another frame would. */
    receive: (m: Msg, origin = PAGE_ORIGIN) => listeners.forEach((cb) => cb({ data: m, origin })),
    text: (id: string) => el(id).textContent,
    /** What message `index`'s P1 box holds. */
    p1: (index: number) => input(String(index)).value,
  };
}
