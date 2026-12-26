// The "Open Zarr Store…" command, and the panel behind it (#659).
//
// A Zarr store is a **directory**, and `registerCustomEditorProvider` binds to
// file patterns — so a folder has no editor path to arrive by and the entry point
// has to be a command. That is the design decision this file pins, along with the
// two behaviors the Rust gates cannot see: that the command is actually
// registered under the id `package.json` contributes, and that a folder which is
// not a store is *reported* rather than opened as an empty editor. What that
// report says is `open-problems.test.ts` (#1040).
//
// The store used is the committed oracle one — the same directory
// `fieldglass-zarr`'s own tests read, written by `tools/build_zarr_fixtures.py`
// from zarr-python. Reached by a path relative to the extension rather than
// copied in, because a CF store hand-built here would be a second, unverified
// implementation of that generator.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import { loadNative } from "../../native";
import { nothingToDraw } from "../../problems";
import { FieldglassEditorProvider, sliceInventory, sliceOf } from "../../provider";
import type { FieldglassApi } from "../../extension";

const EXT_ID = "fieldglass.fieldglass";

/** The repo root, from the extension's own directory. */
function repoRoot(): string {
  const ext = vscode.extensions.getExtension(EXT_ID);
  assert.ok(ext, "extension is installed in the test host");
  return path.join(ext.extensionPath, "..");
}

/** A committed Zarr store. Asserted to exist, so a moved fixture fails loudly
 *  rather than quietly skipping the only test of this path. */
function storePath(name: string): string {
  const p = path.join(repoRoot(), "crates", "fieldglass-zarr", "tests", "fixtures", "stores", name);
  assert.ok(fs.existsSync(p), `fixture store missing: ${p}`);
  return p;
}

async function provider(): Promise<FieldglassEditorProvider> {
  const ext = vscode.extensions.getExtension<FieldglassApi>(EXT_ID);
  assert.ok(ext, "extension is installed");
  const api = await ext.activate();
  return api.provider;
}

suite("Zarr store", () => {
  test("the command package.json contributes is the one registered", async () => {
    await provider();
    const commands = await vscode.commands.getCommands(true);
    assert.ok(
      commands.includes(FieldglassEditorProvider.openStoreCommand),
      `${FieldglassEditorProvider.openStoreCommand} is not registered`,
    );

    // And it is the id the manifest promises. A mismatch would leave the palette
    // entry pointing at nothing — which is the failure mode a `package.json`
    // string and a `registerCommand` string can have between them.
    const manifest = JSON.parse(
      fs.readFileSync(path.join(repoRoot(), "extension", "package.json"), "utf8"),
    ) as { contributes?: { commands?: { command: string; title: string }[] } };
    const contributed = (manifest.contributes?.commands ?? []).find(
      (c) => c.command === FieldglassEditorProvider.openStoreCommand,
    );
    assert.ok(contributed, "the manifest and the registration disagree");
    assert.match(contributed.title, /Zarr/, "the palette entry should say Zarr");
  });

  test("detection is by metadata, not by the .zarr suffix", () => {
    const native = loadNative();
    assert.ok(native, "native binding required");

    // Every committed store, none of which is named `*.zarr`.
    for (const name of ["v2_nested", "v2_slash", "v3_nested", "cf_v2", "cf_v3"]) {
      assert.ok(native.isStore(storePath(name)), `${name} is a store`);
    }
    // The directory that holds them is not one, and neither is a file.
    assert.ok(
      !native.isStore(path.join(repoRoot(), "crates", "fieldglass-zarr", "tests", "fixtures")),
      "a directory of stores is not a store",
    );
    assert.ok(!native.isStore(path.join(repoRoot(), "README.md")));
  });

  test("a store lists its variables and renders a slice", () => {
    const native = loadNative();
    assert.ok(native, "native binding required");
    const handle = native.openStore(storePath("cf_v3"));

    const variables = handle.variables();
    assert.ok(variables.length > 0, "the store lists variables");
    const t = variables.find((v) => v.name === "t");
    assert.ok(t, "the packed array is listed");
    // Nullish checks, which see `null` and `undefined` alike: a strict
    // `!== null` guard over a value that turns out to be `undefined` fails
    // *open* (#288).
    assert.ok(t.detectedYDim != null, "a latitude axis was detected");
    assert.ok(t.detectedXDim != null, "a longitude axis was detected");

    const grid = handle.renderGrid(
      sliceOf({ variableIndex: t.index, yDim: t.detectedYDim, xDim: t.detectedXDim, sliceIndices: t.dims.map(() => 0) }, handle.variables()),
      {
        projection: "equirectangular",
        resampling: "nearest",
        orientation: "north_up",
        colormap: "viridis",
      },
    );
    assert.ok(grid.width > 0 && grid.height > 0, "a raster was produced");
    assert.strictEqual(grid.rgba.length, grid.width * grid.height * 4);
    const [lo, hi] = [grid.usedMin, grid.usedMax];
    assert.ok(lo != null && hi != null && hi > lo, "a real range was resolved");
    // Physical units, so the CF scale/offset ran: the fixture is packed int16
    // around 240-290 K.
    assert.ok(lo > 100 && hi < 400, `range looks unscaled: ${lo}..${hi}`);
  });

  // A v3 `data_type` this reader doesn't know reaches the list as the file
  // wrote it, here in the words the GeoTIFF reader has for its own types
  // (#2574).
  test("a data type spelled like a GeoTIFF's is quoted whole, in the list and the toast (#2574)", () => {
    const native = loadNative();
    assert.ok(native, "native binding required");
    const dtypes = ["64-bit complex floating point", "mixed samples: a"];
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2574-"));
    try {
      fs.writeFileSync(path.join(dir, "zarr.json"), JSON.stringify({ zarr_format: 3, node_type: "group" }));
      dtypes.forEach((dtype, i) => {
        fs.mkdirSync(path.join(dir, `a${i}`));
        fs.writeFileSync(path.join(dir, `a${i}`, "zarr.json"), JSON.stringify({
          zarr_format: 3,
          node_type: "array",
          shape: [2, 2],
          data_type: dtype,
          chunk_grid: { name: "regular", configuration: { chunk_shape: [2, 2] } },
          chunk_key_encoding: { name: "default" },
          fill_value: 0,
          codecs: [{ name: "bytes", configuration: { endian: "little" } }],
        }));
      });
      const handle = native.openStore(dir);
      const rows = sliceInventory(handle, handle.variables(), undefined, "Zarr").sections.flatMap((s) => s.rows);
      dtypes.forEach((dtype, i) => {
        const row = rows.find((r) => r.name === `a${i}`);
        assert.ok(row, `a${i} is listed: ${JSON.stringify(rows)}`);
        assert.strictEqual(row.reason, `Holds values of type "${dtype}", which Fieldglass doesn't read.`);
        assert.ok(!row.fullType, `no Type line apart from the reason, which quotes it: ${row.fullType}`);
      });
      const toast = nothingToDraw(dir, handle.leftOut(), handle.undrawable(), handle.undecodable()).summary;
      assert.ok(toast.includes('"a0" and "a1" hold values Fieldglass doesn\'t read'), toast);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("opening a store opens a render panel", async () => {
    const p = await provider();
    const before = vscode.window.tabGroups.all.flatMap((g) => g.tabs).length;
    p.openZarrStore(vscode.Uri.file(storePath("cf_v3")));

    // `createWebviewPanel` returns synchronously, but the tab model catches up
    // on a later tick — so this polls rather than asserting immediately. The
    // tab list is the oracle on purpose: it is what a user would actually see,
    // where a count kept by the provider would only say the code ran.
    const tabs = async () => vscode.window.tabGroups.all.flatMap((g) => g.tabs);
    let after = await tabs();
    for (let i = 0; i < 40 && after.length === before; i += 1) {
      await new Promise((r) => setTimeout(r, 25));
      after = await tabs();
    }
    const opened = after.length > before ? after[after.length - 1] : undefined;
    try {
      assert.strictEqual(after.length, before + 1, "a panel opened");
      // The store's one tab, named for the store as a file's editor is for
      // the file (#1055).
      assert.strictEqual(opened?.label, "cf_v3", `unexpected panel title: ${opened?.label}`);
    } finally {
      // Left open, the panel sat in the first column for every suite after
      // this one, where focusing the active group could land on it (#1257).
      if (opened) await vscode.window.tabGroups.close(opened);
    }
  });

  test("the command given a folder opens that store without the picker", async () => {
    await provider();
    const before = vscode.window.tabGroups.all.flatMap((g) => g.tabs).length;
    // A picker would either return at once and open nothing, failing as
    // "a panel opened" with 0 !== 1, or wait for a choice nobody makes and
    // fail on mocha's timeout. It fails either way.
    await vscode.commands.executeCommand(
      FieldglassEditorProvider.openStoreCommand,
      vscode.Uri.file(storePath("cf_v3")),
    );
    const tabs = async () => vscode.window.tabGroups.all.flatMap((g) => g.tabs);
    let after = await tabs();
    for (let i = 0; i < 40 && after.length === before; i += 1) {
      await new Promise((r) => setTimeout(r, 25));
      after = await tabs();
    }
    const opened = after.length > before ? after[after.length - 1] : undefined;
    try {
      assert.strictEqual(after.length, before + 1, "a panel opened");
      assert.strictEqual(opened?.label, "cf_v3");
    } finally {
      if (opened) await vscode.window.tabGroups.close(opened);
    }
  });

  test("the command given no folder asks for one with the picker", async () => {
    await provider();
    const win = vscode.window as { showOpenDialog: typeof vscode.window.showOpenDialog };
    const original = win.showOpenDialog;
    let asked: vscode.OpenDialogOptions | undefined;
    // Cancelled, so nothing opens. The call is the oracle: the palette path
    // must reach the picker, for folders.
    win.showOpenDialog = async (options) => {
      asked = options;
      return undefined;
    };
    try {
      await vscode.commands.executeCommand(FieldglassEditorProvider.openStoreCommand);
    } finally {
      win.showOpenDialog = original;
    }
    assert.ok(asked, "the picker was shown");
    assert.strictEqual(asked.canSelectFolders, true);
    assert.strictEqual(asked.canSelectFiles, false);
  });

  /** Count tabs, waiting up to a second for the tab model to catch up to
   *  `want` more than `before`, and close what opened. */
  async function opened(before: number, want: number): Promise<number> {
    const tabs = () => vscode.window.tabGroups.all.flatMap((g) => g.tabs);
    let now = tabs();
    for (let i = 0; i < 40 && now.length < before + want; i += 1) {
      await new Promise((r) => setTimeout(r, 25));
      now = tabs();
    }
    const fresh = now.slice(before);
    await vscode.window.tabGroups.close(fresh);
    return fresh.length;
  }

  /** Run `body` with the warning and error toasts recorded and not shown. */
  async function recordingToasts(body: () => Promise<void>): Promise<string[]> {
    const win = vscode.window as unknown as Record<string, unknown>;
    const saved = { w: win.showWarningMessage, e: win.showErrorMessage };
    const seen: string[] = [];
    win.showWarningMessage = async (m: string) => (seen.push(m), undefined);
    win.showErrorMessage = async (m: string) => (seen.push(m), undefined);
    try {
      await body();
    } finally {
      win.showWarningMessage = saved.w;
      win.showErrorMessage = saved.e;
    }
    return seen;
  }

  test("a folder that is not on this machine is refused with a message, not opened", async () => {
    await provider();
    const before = vscode.window.tabGroups.all.flatMap((g) => g.tabs).length;
    const remote = vscode.Uri.parse("vscode-vfs://github/o/r/store.zarr");
    const seen = await recordingToasts(async () => {
      await vscode.commands.executeCommand(FieldglassEditorProvider.openStoreCommand, remote, [remote]);
    });
    assert.strictEqual(await opened(before, 0), 0, "no panel opened");
    assert.strictEqual(seen.length, 1, `one message: ${seen}`);
    assert.match(seen[0], /skipped 1 folder/);
  });

  test("a selection of stores opens each, and one message names what was skipped", async () => {
    await provider();
    const before = vscode.window.tabGroups.all.flatMap((g) => g.tabs).length;
    const a = vscode.Uri.file(storePath("cf_v3"));
    const b = vscode.Uri.file(storePath("v3_nested"));
    const notStore = vscode.Uri.file(path.join(repoRoot(), "extension", "package.json"));
    const remote = vscode.Uri.parse("vscode-vfs://github/o/r/store.zarr");
    const seen = await recordingToasts(async () => {
      await vscode.commands.executeCommand(FieldglassEditorProvider.openStoreCommand, a, [a, notStore, b, remote]);
    });
    assert.strictEqual(await opened(before, 2), 2, "both stores opened");
    assert.strictEqual(seen.length, 1, `one message for both skipped: ${seen}`);
    assert.match(seen[0], /skipped 2 folders/);
  });

  test("a clicked folder outside the selection opens alone", async () => {
    await provider();
    const before = vscode.window.tabGroups.all.flatMap((g) => g.tabs).length;
    const a = vscode.Uri.file(storePath("cf_v3"));
    const b = vscode.Uri.file(storePath("v3_nested"));
    await vscode.commands.executeCommand(FieldglassEditorProvider.openStoreCommand, a, [b, b]);
    assert.strictEqual(await opened(before, 1), 1);
  });

  test("the Explorer menu offers the command on .zarr folders, and on folders found to be stores (#1062)", () => {
    const ext = vscode.extensions.getExtension(EXT_ID);
    const entries = ext?.packageJSON.contributes.menus["explorer/context"] as
      | { command: string; when: string }[]
      | undefined;
    const entry = entries?.find((e) => e.command === FieldglassEditorProvider.openStoreCommand);
    assert.ok(entry, "an explorer/context entry");
    assert.strictEqual(
      entry.when,
      "explorerResourceIsFolder && resourceScheme =~ /^(file|vscode-remote)$/ && resourceExtname =~ /^\\.zarr$/i"
        + " || explorerResourceIsFolder && resourceScheme =~ /^(file|vscode-remote)$/ && resourcePath in fieldglass.zarrStoreFolders",
    );
    // The pattern the manifest holds, tried on names: any case, and only the
    // whole extension.
    const pattern = /^\.zarr$/i;
    assert.ok(pattern.test(".zarr") && pattern.test(".ZARR"));
    assert.ok(!pattern.test(".zarr.zip") && !pattern.test(".zarrx"));
  });
});
