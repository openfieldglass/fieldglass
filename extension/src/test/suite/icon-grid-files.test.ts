// An ICON field whose grid isn't open says which grid it needs, finds it
// beside the file, or asks for it, and remembers what the user chose
// (#1987, ADR-0019 D2 steps 3 to 5).
//
// DWD's ICON-D2 2 m temperature and its grid's CLAT and CLON, as committed by
// #1985, laid out in folders of their own the way a user downloads them.
// Driven through the real addon, the real editor and the real panel; the file
// dialog and the pick list are stubbed with the files a user would choose.

import * as assert from "assert";
import { execFileSync } from "child_process";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import { GRID_FILES_NAME, gridKey, RememberedGridFiles } from "../../grid-files";
import { type Handle, loadNative } from "../../native";
import { FieldglassEditorProvider } from "../../provider";
import { extensionPath, isType, openEditor, openReal, pageNumberOf, provider } from "./real-panel";

const FIXTURES = path.join(extensionPath(), "..", "crates", "fieldglass-grib2", "tests", "fixtures");

function fixture(name: string): Buffer {
  return Buffer.from(fs.readFileSync(path.join(FIXTURES, name)));
}

const D2 = {
  uuid: "c6b12daa-91ad-6404-5b26-c1b6452a2a20",
  numberOfGridUsed: 47,
  numberOfGridInReference: 1,
  points: 542040,
};
const D2_KEY = gridKey(D2);

/** D2's CLAT with every latitude a tenth of a degree further north: the same
 *  grid, other values. The reference value (§5 octets 12-15) is raised. */
function otherClat(): Buffer {
  const lat = fixture("icon_d2_clat.grib2");
  let at = 16;
  while (lat[at + 4] !== 5) at += lat.readUInt32BE(at);
  lat.writeFloatBE(lat.readFloatBE(at + 11) + 0.1, at + 11);
  return lat;
}

/** The grid NetCDF files `tools/build_icon_grid_netcdf_fixtures.py` builds. */
const GRID_FILES = path.join(extensionPath(), "..", "crates", "fieldglass", "tests", "fixtures");

/** A regular 2049 by 2048 grid as a grid file on D2's grid key, 318 kB:
 *  4,196,352 cells, whose centers read into 2048 cells' worth more than the
 *  64 MiB the look beside a field allows. */
const OVER_LIMIT = { file: "icon_grid_regular_2049_by_2048.nc", points: 2049 * 2048 };

/** D2's T_2M with §3's point count set to `points` and its values one
 *  constant packed in zero bits (template 5.0): a field a few hundred bytes
 *  long on D2's grid key with any number of cells. */
function t2mOf(points: number): Buffer {
  const bytes = fixture("icon_d2_t_2m.grib2");
  const piece = (n: number): Buffer => {
    let at = 16;
    while (bytes[at + 4] !== n) at += bytes.readUInt32BE(at);
    return Buffer.from(bytes.subarray(at, at + bytes.readUInt32BE(at)));
  };
  const s3 = piece(3);
  s3.writeUInt32BE(points, 6);
  const s5 = Buffer.alloc(21);
  s5.writeUInt32BE(21, 0);
  s5[4] = 5;
  s5.writeUInt32BE(points, 5);
  s5.writeFloatBE(280, 11);
  const body = Buffer.concat([
    piece(1),
    piece(2),
    s3,
    piece(4),
    s5,
    Buffer.from([0, 0, 0, 6, 6, 255]),
    Buffer.from([0, 0, 0, 5, 7]),
    Buffer.from("7777"),
  ]);
  const head = Buffer.from("GRIB\0\0\0\x02\0\0\0\0\0\0\0\0", "latin1");
  head.writeBigUInt64BE(BigInt(16 + body.length), 8);
  return Buffer.concat([head, body]);
}

/** A folder holding `files`, by name. */
function folder(files: Record<string, Buffer>): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1987-"));
  for (const [name, bytes] of Object.entries(files)) {
    fs.mkdirSync(path.dirname(path.join(dir, name)), { recursive: true });
    fs.writeFileSync(path.join(dir, name), bytes);
  }
  return dir;
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
type Any = any;

/** The document's own handle, as the editor holds it. */
function handleOf(p: FieldglassEditorProvider, file: string): Handle {
  const handle = (p as Any)._handlesByDoc.get(vscode.Uri.file(file).toString()) as Handle | undefined;
  assert.ok(handle, "the editor holds a handle");
  return handle;
}

function store(p: FieldglassEditorProvider): RememberedGridFiles {
  const s = (p as Any)._gridStore as RememberedGridFiles | undefined;
  assert.ok(s, "the provider has a grid store");
  return s;
}

/** Stub the dialogs a choice goes through. Each stub fails the test if it is
 *  called and was not given. */
function stubDialogs(given: {
  open?: () => string[];
  quickPick?: (items: Array<{ label: string; file: string | null }>, opts: { placeHolder?: string }) => string[];
}): { warnings: string[]; infos: string[]; restore: () => void } {
  const w = vscode.window as Any;
  const saved = {
    showOpenDialog: w.showOpenDialog,
    showQuickPick: w.showQuickPick,
    showWarningMessage: w.showWarningMessage,
    showInformationMessage: w.showInformationMessage,
  };
  const warnings: string[] = [];
  const infos: string[] = [];
  w.showOpenDialog = async () => {
    assert.ok(given.open, "the file dialog was not expected");
    return given.open().map((f) => vscode.Uri.file(f));
  };
  w.showQuickPick = async (items: Array<{ label: string; file: string | null }>, opts: { placeHolder?: string }) => {
    assert.ok(given.quickPick, "the pick list was not expected");
    const labels = given.quickPick(items, opts);
    return items.filter((i) => labels.includes(i.label));
  };
  w.showWarningMessage = async (text: string) => {
    warnings.push(text);
    return undefined;
  };
  w.showInformationMessage = async (text: string) => {
    infos.push(text);
    return undefined;
  };
  return { warnings, infos, restore: () => Object.assign(w, saved) };
}

/** Wait until `done` holds, polling. */
async function until(done: () => boolean, what: string): Promise<void> {
  const deadline = Date.now() + 15_000;
  while (!done()) {
    if (Date.now() > deadline) assert.fail(`timed out waiting for ${what}`);
    await new Promise((r) => setTimeout(r, 25));
  }
}

/** The page's text, as a reader sees it. */
function text(html: string): string {
  return html
    .replace(/<[^>]*>/g, " ")
    .replace(/&#39;/g, "'")
    .replace(/&amp;/g, "&")
    .replace(/\s+/g, " ")
    .replace(/ ([,.])/g, "$1");
}

suite("An ICON field whose grid isn't open (#1987)", () => {
  // Nothing remembered from another test, or from before.
  setup(async () => {
    ((await provider()) as Any)._gridStore?.clear();
  });
  suiteTeardown(async () => {
    ((await provider()) as Any)._gridStore?.clear();
  });

  test("alone, it lists and decodes, names the grid it needs and where DWD publishes it, and offers Choose Grid File…", async () => {
    const p = await provider();
    const dir = folder({ "t_2m.grib2": fixture("icon_d2_t_2m.grib2"), "notes.txt": Buffer.from("not a grid") });
    const file = path.join(dir, "t_2m.grib2");
    const editor = await openEditor(p, file);
    try {
      const html = editor.html();
      const page = text(html);
      assert.match(
        page,
        /A field in this file is on grid 47 \(ICON-D2\), whose cell positions are in two other files, its CLAT and CLON\./,
      );
      // DWD's two folders, each the whole of a <code>, and no link.
      const quoted = [...html.matchAll(/<code>([^<]*)<\/code>/g)].map((m) => m[1]);
      assert.deepStrictEqual(quoted, [
        "https://opendata.dwd.de/weather/nwp/v1/m/icon-d2/p/CLAT/",
        "https://opendata.dwd.de/weather/nwp/v1/m/icon-d2/p/CLON/",
      ]);
      const note = html.slice(html.indexOf('class="grid-needed"'), html.indexOf('class="choose-grid"'));
      assert.ok(note.length > 0 && !/<a\b/.test(note), "no link");
      assert.match(html, /<button type="button" class="choose-grid">Choose Grid File…<\/button>/);
      assert.ok(!page.includes("disagree"), "no files disagree");
      assert.ok(
        page.includes(
          "Render not available: the cell positions of grid 47 (ICON-D2) are in its CLAT and CLON files, which aren't open. "
            + "Run Fieldglass: Choose Grid File… to choose them, or the grid's NetCDF file, which holds them too.",
        ),
        page,
      );
      // It lists normally, and its values and their statistics decode.
      const handle = handleOf(p, file);
      const m = handle.messageListing(0);
      assert.strictEqual(m.placement, "grid_unresolved");
      assert.strictEqual(m.abbreviation, "TMP");
      const decoded = handle.decode(0);
      assert.strictEqual(decoded.ni * decoded.nj, D2.points);
      const { min, max } = decoded.stats;
      assert.ok(min != null && max != null && min > 200 && max < 320, JSON.stringify(decoded.stats));
    } finally {
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("with its CLAT and CLON beside it, it renders; a folder below is not looked in", async () => {
    const p = await provider();
    const dir = folder({
      "t_2m.grib2": fixture("icon_d2_t_2m.grib2"),
      "clat.grib2": fixture("icon_d2_clat.grib2"),
      "clon.grib2": fixture("icon_d2_clon.grib2"),
      // Disagrees with clat.grib2, but sits a folder down.
      "below/clat.grib2": otherClat(),
      "README": Buffer.from("not a grid"),
    });
    const file = path.join(dir, "t_2m.grib2");
    // A named pipe, which would hold the scan forever if it were opened.
    if (process.platform !== "win32") execFileSync("mkfifo", [path.join(dir, "pipe")]);
    const dialogs = stubDialogs({});
    // Each file the look attaches, by name: the look tries them on the
    // document's own handle, so each is read once, not once on a scratch
    // session and again on the handle (#2207).
    const attached: string[] = [];
    const proto = (loadNative() as Any).Handle.prototype;
    const attach = proto.attachGridFile;
    proto.attachGridFile = function (this: Handle, file: string, ...rest: unknown[]) {
      attached.push(path.relative(dir, file));
      return attach.call(this, file, ...rest);
    };
    const editor = await openEditor(p, file).finally(() => {
      proto.attachGridFile = attach;
    });
    try {
      assert.deepStrictEqual(
        attached.filter((f) => f.endsWith(".grib2")).sort(),
        ["clat.grib2", "clon.grib2"],
        "each file beside it is read once",
      );
      assert.ok(!editor.html().includes("choose-grid"), "nothing to choose");
      assert.strictEqual(handleOf(p, file).messageListing(0).placement, "placed");
      const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
      try {
        const ready = await panel.waitSent(isType("gridReady"), 0, "the ICON field's render");
        assert.deepStrictEqual([ready.width, ready.height], [941, 576]);
      } finally {
        panel.dispose();
      }
      assert.strictEqual(store(p).get(D2_KEY), undefined, "files found beside it are not remembered");
      assert.deepStrictEqual(dialogs.warnings, []);
    } finally {
      dialogs.restore();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("two copies of the same CLAT beside it agree, so nothing is asked", async () => {
    const p = await provider();
    const dir = folder({
      "t_2m.grib2": fixture("icon_d2_t_2m.grib2"),
      "a_clat.grib2": fixture("icon_d2_clat.grib2"),
      "b_clat_copy.grib2": fixture("icon_d2_clat.grib2"),
      "clon.grib2": fixture("icon_d2_clon.grib2"),
    });
    const file = path.join(dir, "t_2m.grib2");
    const editor = await openEditor(p, file);
    try {
      assert.strictEqual(handleOf(p, file).messageListing(0).placement, "placed");
    } finally {
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a file beside it with two members' CLAT and CLON, or with another point set's coordinates too, places it (#2257, #2282)", async () => {
    const p = await provider();
    const synthetic = (name: string): Buffer => Buffer.from(fs.readFileSync(path.join(GRID_FILES, name)));
    // Two ensemble members' CLAT and CLON in one file; the cell centers'
    // pair with the reference-3 pair, which no field here is on.
    for (const coordinates of ["icon_synthetic_two_members.grib2", "icon_synthetic_two_point_sets.grib2"]) {
      const dir = folder({
        "t.grib2": synthetic("icon_synthetic_t.grib2"),
        "coordinates.grib2": synthetic(coordinates),
      });
      const file = path.join(dir, "t.grib2");
      const dialogs = stubDialogs({});
      const editor = await openEditor(p, file);
      try {
        assert.strictEqual(handleOf(p, file).messageListing(0).placement, "placed", coordinates);
        assert.ok(!editor.html().includes("choose-grid"), `${coordinates}: nothing to choose`);
        assert.deepStrictEqual(dialogs.warnings, []);
      } finally {
        dialogs.restore();
        editor.close();
        fs.rmSync(dir, { recursive: true, force: true });
      }
    }
    // What the addon returns names the point set it passed over.
    const native = loadNative();
    assert.ok(native, "the addon loads");
    const handle = native.open(synthetic("icon_synthetic_t.grib2"));
    try {
      const attached = handle.attachGrid(synthetic("icon_synthetic_two_point_sets.grib2"));
      assert.deepStrictEqual(
        attached.skipped.map((s) => [s.message, s.grid.numberOfGridInReference]),
        [
          [2, 3],
          [3, 3],
        ],
      );
    } finally {
      handle.close();
    }
  });

  test("its CLAT and CLON and its grid file beside it agree to within the CLAT's packing, so it renders in either order (#2208)", async function () {
    this.timeout(60_000);
    const p = await provider();
    const synthetic = (name: string): Buffer => Buffer.from(fs.readFileSync(path.join(GRID_FILES, name)));
    // By name, the look tries the CLAT and CLON first in one folder and the
    // grid file first in the other.
    for (const [messages, grid] of [
      ["a_clat_clon.grib2", "b_grid.nc"],
      ["b_clat_clon.grib2", "a_grid.nc"],
    ]) {
      const dir = folder({
        "t.grib2": synthetic("icon_synthetic_t.grib2"),
        [messages]: synthetic("icon_synthetic_clat_clon.grib2"),
        [grid]: synthetic("icon_synthetic_grid.nc"),
      });
      const file = path.join(dir, "t.grib2");
      const dialogs = stubDialogs({});
      const editor = await openEditor(p, file);
      try {
        const page = text(editor.html());
        assert.strictEqual(handleOf(p, file).messageListing(0).placement, "placed", `${messages}, ${grid}`);
        assert.ok(!page.includes("disagree"), page);
        assert.ok(!editor.html().includes("choose-grid"), "nothing to choose");
        const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
        try {
          await panel.waitSent(isType("gridReady"), 0, "the ICON field's render");
        } finally {
          panel.dispose();
        }
        assert.deepStrictEqual(dialogs.warnings, []);
      } finally {
        dialogs.restore();
        editor.close();
        fs.rmSync(dir, { recursive: true, force: true });
      }
    }
  });

  test("files beside it that disagree are not picked from: the page names them, and the pick list offers them", async () => {
    const p = await provider();
    const dir = folder({
      "t_2m.grib2": fixture("icon_d2_t_2m.grib2"),
      "clat.grib2": fixture("icon_d2_clat.grib2"),
      "clat_shifted.grib2": otherClat(),
      "clon.grib2": fixture("icon_d2_clon.grib2"),
    });
    const file = path.join(dir, "t_2m.grib2");
    let offered: string[] = [];
    let placeHolder: string | undefined;
    const dialogs = stubDialogs({
      quickPick: (items, opts) => {
        offered = items.map((i) => i.label);
        placeHolder = opts.placeHolder;
        return ["clat.grib2", "clon.grib2"];
      },
    });
    const editor = await openEditor(p, file);
    try {
      const page = text(editor.html());
      assert.strictEqual(handleOf(p, file).messageListing(0).placement, "grid_unresolved", "nothing was guessed");
      assert.ok(
        page.includes("These files in the same folder hold coordinates for it, and some of them disagree. Choose which to use: clat.grib2, clat_shifted.grib2, clon.grib2."),
        page,
      );
      editor.send({ type: "chooseGridFile" });
      await until(() => handleOf(p, file).messageListing(0).placement === "placed", "the chosen files to place it");
      assert.deepStrictEqual(offered, ["clat.grib2", "clat_shifted.grib2", "clon.grib2", "Browse…"]);
      assert.match(placeHolder ?? "", /disagree/);
      assert.deepStrictEqual(store(p).get(D2_KEY), [path.join(dir, "clat.grib2"), path.join(dir, "clon.grib2")]);
      assert.ok(!editor.html().includes("choose-grid"), "the page is written again, with nothing to choose");
      assert.deepStrictEqual(dialogs.warnings, []);
    } finally {
      dialogs.restore();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  // The look tries the files on the document's own handle (#2207). A session
  // keeps what it takes, so a handle that took files it must not keep is
  // put aside: the user's choice is then not overruled by them.
  test("of files beside it that disagree, the one the user picks is used, not the one the look tried first", async () => {
    const p = await provider();
    const dir = folder({
      "t_2m.grib2": fixture("icon_d2_t_2m.grib2"),
      "clat.grib2": fixture("icon_d2_clat.grib2"),
      "clat_shifted.grib2": otherClat(),
      "clon.grib2": fixture("icon_d2_clon.grib2"),
    });
    const file = path.join(dir, "t_2m.grib2");
    const dialogs = stubDialogs({ quickPick: () => ["clat_shifted.grib2", "clon.grib2"] });
    const editor = await openEditor(p, file);
    try {
      assert.strictEqual(handleOf(p, file).messageListing(0).placement, "grid_unresolved");
      editor.send({ type: "chooseGridFile" });
      await until(() => handleOf(p, file).messageListing(0).placement === "placed", "the chosen files to place it");
      assert.deepStrictEqual(dialogs.warnings, [], "neither chosen file was refused");
      assert.deepStrictEqual(store(p).get(D2_KEY), [path.join(dir, "clat_shifted.grib2"), path.join(dir, "clon.grib2")]);
    } finally {
      dialogs.restore();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("remembered files that no longer place the grid leave nothing attached", async () => {
    const p = await provider();
    const fields = folder({ "t_2m.grib2": fixture("icon_d2_t_2m.grib2") });
    const grid = folder({
      "CLAT.grib2": fixture("icon_d2_clat.grib2"),
      "CLAT_shifted.grib2": otherClat(),
      "CLON.grib2": fixture("icon_d2_clon.grib2"),
      "wrong.grib2": fixture("regular_latlon_surface.grib2"),
    });
    const file = path.join(fields, "t_2m.grib2");
    // Remembered with a CLON that has since been replaced: the CLAT is
    // taken, the CLON is not.
    store(p).remember(D2_KEY, [path.join(grid, "CLAT.grib2"), path.join(grid, "wrong.grib2")]);
    const dialogs = stubDialogs({
      open: () => [path.join(grid, "CLAT_shifted.grib2"), path.join(grid, "CLON.grib2")],
    });
    const editor = await openEditor(p, file);
    try {
      assert.strictEqual(handleOf(p, file).messageListing(0).placement, "grid_unresolved");
      assert.strictEqual(store(p).get(D2_KEY), undefined, "forgotten");
      editor.send({ type: "chooseGridFile" });
      await until(() => handleOf(p, file).messageListing(0).placement === "placed", "the chosen files to place it");
      assert.deepStrictEqual(dialogs.warnings, [], "the remembered CLAT was not kept to refuse the chosen one");
    } finally {
      dialogs.restore();
      editor.close();
      fs.rmSync(fields, { recursive: true, force: true });
      fs.rmSync(grid, { recursive: true, force: true });
    }
  });

  test("a chosen file is remembered across reloads, and forgotten by the command or when it no longer fits", async () => {
    const p = await provider();
    const fields = folder({ "t_2m.grib2": fixture("icon_d2_t_2m.grib2") });
    const grid = folder({
      "CLAT.grib2": fixture("icon_d2_clat.grib2"),
      "CLON.grib2": fixture("icon_d2_clon.grib2"),
      "wrong.grib2": fixture("regular_latlon_surface.grib2"),
    });
    const file = path.join(fields, "t_2m.grib2");
    const chosen = ["wrong.grib2", "CLAT.grib2", "CLON.grib2"].map((n) => path.join(grid, n));
    let dialogs = stubDialogs({ open: () => chosen });
    try {
      // Chosen once: the file that holds no coordinates is skipped and
      // reported, and the other two place the field.
      let editor = await openEditor(p, file);
      try {
        assert.ok(editor.html().includes("choose-grid"));
        editor.send({ type: "chooseGridFile" });
        await until(() => handleOf(p, file).messageListing(0).placement === "placed", "the chosen files to place it");
        assert.strictEqual(dialogs.warnings.length, 1, JSON.stringify(dialogs.warnings));
        assert.match(dialogs.warnings[0], /^Fieldglass: 1 file couldn't be used for this file's grid, and was skipped/);
        // The file opened again while its editor is open (the edit path's
        // reparse): the new handle is given the same files.
        (p as Any).reparseAndCache(editor.document);
        assert.strictEqual(handleOf(p, file).messageListing(0).placement, "placed", "the new handle has them too");
      } finally {
        editor.close();
      }
      dialogs.restore();

      // Kept on disk under the extension's global storage, as a window
      // reloaded reads it.
      const kept = new RememberedGridFiles(path.dirname(store(p).file));
      assert.strictEqual(path.basename(kept.file), GRID_FILES_NAME);
      assert.deepStrictEqual(kept.get(D2_KEY), chosen.slice(1));

      // Opened again with nothing in memory: drawn at once, no dialog.
      dialogs = stubDialogs({});
      editor = await openEditor(p, file);
      try {
        assert.ok(!editor.html().includes("choose-grid"), "nothing to choose");
        assert.strictEqual(handleOf(p, file).messageListing(0).placement, "placed");
      } finally {
        editor.close();
      }

      // A remembered file that can't be read now, as on a drive not
      // mounted, is passed over and kept.
      fs.renameSync(path.join(grid, "CLAT.grib2"), path.join(grid, "away.grib2"));
      editor = await openEditor(p, file);
      try {
        assert.strictEqual(handleOf(p, file).messageListing(0).placement, "grid_unresolved");
        assert.deepStrictEqual(store(p).get(D2_KEY), chosen.slice(1), "kept while it can't be read");
      } finally {
        editor.close();
        fs.renameSync(path.join(grid, "away.grib2"), path.join(grid, "CLAT.grib2"));
      }

      // A remembered file that no longer fits the grid is forgotten.
      fs.copyFileSync(path.join(grid, "wrong.grib2"), path.join(grid, "CLAT.grib2"));
      editor = await openEditor(p, file);
      try {
        assert.strictEqual(handleOf(p, file).messageListing(0).placement, "grid_unresolved");
        assert.ok(editor.html().includes("choose-grid"));
        assert.strictEqual(store(p).get(D2_KEY), undefined, "forgotten");
      } finally {
        editor.close();
      }

      // Forget Remembered Grid Files clears the store.
      store(p).remember(D2_KEY, chosen.slice(1));
      await vscode.commands.executeCommand(FieldglassEditorProvider.forgetGridFilesCommand);
      assert.ok(!fs.existsSync(store(p).file), "the store is gone");
      assert.deepStrictEqual(dialogs.infos, [
        "Fieldglass: forgot the grid files chosen for 1 grid. Open files keep theirs until closed.",
      ]);
    } finally {
      dialogs.restore();
      fs.rmSync(fields, { recursive: true, force: true });
      fs.rmSync(grid, { recursive: true, force: true });
    }
  });

  test("the same file chosen twice is attached once and changes nothing; a half alone says more is needed", async () => {
    const p = await provider();
    const fields = folder({ "t_2m.grib2": fixture("icon_d2_t_2m.grib2") });
    const grid = folder({ "CLAT.grib2": fixture("icon_d2_clat.grib2") });
    const file = path.join(fields, "t_2m.grib2");
    const clat = path.join(grid, "CLAT.grib2");
    const dialogs = stubDialogs({ open: () => [clat, clat] });
    const editor = await openEditor(p, file);
    try {
      editor.send({ type: "chooseGridFile" });
      await until(() => dialogs.infos.length > 0, "the note that more is needed");
      assert.deepStrictEqual(dialogs.infos, [
        "Fieldglass: grid 47 (ICON-D2) still needs more of its coordinates. Choose its CLAT and CLON files, or its grid file.",
      ]);
      assert.deepStrictEqual(dialogs.warnings, [], "the second copy is not refused");
      assert.deepStrictEqual((p as Any)._gridsByDoc.get(vscode.Uri.file(file).toString()).attached, [clat]);
      assert.strictEqual(store(p).get(D2_KEY), undefined, "nothing placed, nothing remembered");
    } finally {
      dialogs.restore();
      editor.close();
      fs.rmSync(fields, { recursive: true, force: true });
      fs.rmSync(grid, { recursive: true, force: true });
    }
  });

  test("a choice waits for a render in flight, and reaches a render panel's own handle", async function () {
    this.timeout(60_000);
    const p = await provider();
    // The ICON field, and a large lat/lon field whose world map takes about a
    // second to draw: a render that holds its handle while the choice is made.
    const nbm = fs.readFileSync(path.join(extensionPath(), "..", "crates", "fieldglass", "tests", "fixtures", "nbm_core_co_apcp.grib2"));
    const fields = folder({ "both.grib2": Buffer.concat([fixture("icon_d2_t_2m.grib2"), nbm]) });
    const grid = folder({ "CLAT.grib2": fixture("icon_d2_clat.grib2"), "CLON.grib2": fixture("icon_d2_clon.grib2") });
    const file = path.join(fields, "both.grib2");
    const key = vscode.Uri.file(file).toString();
    const dialogs = stubDialogs({ open: () => ["CLAT.grib2", "CLON.grib2"].map((n) => path.join(grid, n)) });
    let editor = await openEditor(p, file);
    const panels: Array<{ dispose(): void }> = [];
    try {
      // A render panel that keeps the first handle once its editor closes
      // (#1204), and a second one on the editor opened again.
      const own = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 1 }));
      panels.push(own);
      await own.waitSent(isType("gridReady"), 0, "the first panel's render");
      editor.close();
      editor = await openEditor(p, file);
      const busy = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 1 }));
      panels.push(busy);
      await busy.waitSent(isType("gridReady"), 0, "the second panel's render");
      const gates = (p as Any)._renderPanelGates as Map<unknown, { handle?: Handle }>;
      const docs = [...((p as Any)._renderPanelDocs as Map<unknown, string>)];
      const ownHandle = docs
        .filter(([, doc]) => doc === key)
        .map(([panel]) => gates.get(panel)?.handle)
        .find((h) => h !== undefined && h !== handleOf(p, file));
      assert.ok(ownHandle, "a render panel holds a handle of its own");
      assert.strictEqual(ownHandle.messageListing(0).placement, "grid_unresolved");

      const from = busy.sent.length;
      await busy.sendAsPage({
        type: "rerenderRequest",
        page: pageNumberOf(busy.html()),
        seq: 1987,
        projection: "mollweide",
        resampling: "bilinear",
        orientation: "north_up",
      });
      await until(() => (p.offThread as Any).busy === true, "the slow render to start");
      // With one field it can draw, the editor is that field's map page, which
      // takes no file page message: asked as the Command Palette asks.
      const choosing = p.chooseGridFiles(editor.document);
      await until(() => handleOf(p, file).messageListing(0).placement === "placed", "the chosen files to place it");
      assert.deepStrictEqual(dialogs.warnings, [], "nothing skipped for a handle in use");
      assert.strictEqual(ownHandle.messageListing(0).placement, "placed", "the render panel's own handle has them too");
      const drawn = await busy.waitSent(
        (m: Any) => (m.type === "gridReady" || m.type === "gridError") && m.seq === 1987,
        from,
        "the slow render",
      );
      assert.strictEqual(drawn.type, "gridReady", "the render in flight is drawn");
      await choosing;
    } finally {
      for (const panel of panels) panel.dispose();
      dialogs.restore();
      editor.close();
      fs.rmSync(fields, { recursive: true, force: true });
      fs.rmSync(grid, { recursive: true, force: true });
    }
  });

  test("a document read again, or closed, while the dialog is open is handled as it is then", async () => {
    const p = await provider();
    const fields = folder({ "t_2m.grib2": fixture("icon_d2_t_2m.grib2") });
    const grid = folder({ "CLAT.grib2": fixture("icon_d2_clat.grib2"), "CLON.grib2": fixture("icon_d2_clon.grib2") });
    const file = path.join(fields, "t_2m.grib2");
    const files = ["CLAT.grib2", "CLON.grib2"].map((n) => path.join(grid, n));
    let editor = await openEditor(p, file);
    // Read from disk again while the dialog is open: the new handle is given
    // the files.
    let dialogs = stubDialogs({
      open: () => {
        (p as Any).reloadDocument(editor.document);
        return files;
      },
    });
    try {
      const old = handleOf(p, file);
      editor.send({ type: "chooseGridFile" });
      await until(
        () => handleOf(p, file) !== old && handleOf(p, file).messageListing(0).placement === "placed",
        "the new handle to be placed",
      );
      assert.deepStrictEqual(dialogs.warnings, []);
    } finally {
      dialogs.restore();
      editor.close();
    }
    // Closed while the dialog is open: nothing is attached, and nothing fails.
    store(p).clear();
    editor = await openEditor(p, file);
    let asked = false;
    dialogs = stubDialogs({
      open: () => {
        asked = true;
        editor.close();
        return files;
      },
    });
    try {
      editor.send({ type: "chooseGridFile" });
      await until(() => asked, "the dialog");
      await new Promise((r) => setTimeout(r, 200));
      assert.deepStrictEqual(dialogs.warnings, []);
      assert.strictEqual((p as Any)._handlesByDoc.get(vscode.Uri.file(file).toString()), undefined);
      assert.strictEqual(store(p).get(D2_KEY), undefined, "nothing remembered for a closed file");
    } finally {
      dialogs.restore();
      fs.rmSync(fields, { recursive: true, force: true });
      fs.rmSync(grid, { recursive: true, force: true });
    }
  });

  test("a grid is remembered with the files that serve it, not every file chosen", async () => {
    const p = await provider();
    const fields = folder({ "t_2m.grib2": fixture("icon_d2_t_2m.grib2") });
    const grid = folder({
      "CLAT.grib2": fixture("icon_d2_clat.grib2"),
      "CLAT_copy.grib2": fixture("icon_d2_clat.grib2"),
      "CLON.grib2": fixture("icon_d2_clon.grib2"),
    });
    const file = path.join(fields, "t_2m.grib2");
    const dialogs = stubDialogs({
      open: () => ["CLAT.grib2", "CLAT_copy.grib2", "CLON.grib2"].map((n) => path.join(grid, n)),
    });
    const editor = await openEditor(p, file);
    try {
      editor.send({ type: "chooseGridFile" });
      await until(() => handleOf(p, file).messageListing(0).placement === "placed", "the chosen files to place it");
      const kept = store(p).get(D2_KEY) ?? [];
      assert.strictEqual(kept.length, 2, JSON.stringify(kept));
      assert.ok(kept.includes(path.join(grid, "CLON.grib2")));
    } finally {
      dialogs.restore();
      editor.close();
      fs.rmSync(fields, { recursive: true, force: true });
      fs.rmSync(grid, { recursive: true, force: true });
    }
  });

  test("a CLAT followed by more than the look's read limit is passed over beside, and taken when chosen", async function () {
    this.timeout(60_000);
    const p = await provider();
    const long = Buffer.concat([fixture("icon_d2_clat.grib2"), Buffer.alloc(65 * 1024 * 1024)]);
    const dir = folder({
      "t_2m.grib2": fixture("icon_d2_t_2m.grib2"),
      "clat.grib2": long,
      "clon.grib2": fixture("icon_d2_clon.grib2"),
    });
    const file = path.join(dir, "t_2m.grib2");
    const dialogs = stubDialogs({ open: () => [path.join(dir, "clat.grib2")] });
    const editor = await openEditor(p, file);
    try {
      assert.strictEqual(handleOf(p, file).messageListing(0).placement, "grid_unresolved", "not read to its end");
      editor.send({ type: "chooseGridFile" });
      await until(
        () => handleOf(p, file).messageListing(0).placement === "placed",
        "the chosen CLAT, with the CLON found beside it",
      );
      assert.deepStrictEqual(dialogs.warnings, []);
    } finally {
      dialogs.restore();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a grid file whose centers read into more than the look beside a field allows is passed over there, and taken when chosen", async function () {
    this.timeout(60_000);
    const p = await provider();
    const grid = Buffer.from(fs.readFileSync(path.join(GRID_FILES, OVER_LIMIT.file)));
    const dir = folder({ "t_2m.grib2": t2mOf(OVER_LIMIT.points), "grid.nc": grid });
    const file = path.join(dir, "t_2m.grib2");
    const dialogs = stubDialogs({ open: () => [path.join(dir, "grid.nc")] });
    const editor = await openEditor(p, file);
    try {
      assert.strictEqual(handleOf(p, file).messageListing(0).placement, "grid_unresolved", "not read beside it");
      editor.send({ type: "chooseGridFile" });
      await until(() => handleOf(p, file).messageListing(0).placement === "placed", "the chosen grid file to place it");
      assert.deepStrictEqual(dialogs.warnings, []);
    } finally {
      dialogs.restore();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a remembered grid file whose centers read into more than the look beside a field allows is read on open", async function () {
    this.timeout(60_000);
    const p = await provider();
    const fields = folder({ "t_2m.grib2": t2mOf(OVER_LIMIT.points) });
    const grids = folder({ "grid.nc": Buffer.from(fs.readFileSync(path.join(GRID_FILES, OVER_LIMIT.file))) });
    const file = path.join(fields, "t_2m.grib2");
    const key = gridKey({ ...D2, points: OVER_LIMIT.points });
    store(p).remember(key, [path.join(grids, "grid.nc")]);
    const editor = await openEditor(p, file);
    try {
      // The user chose it, so it is read whatever it claims, and kept.
      assert.strictEqual(handleOf(p, file).messageListing(0).placement, "placed");
      assert.deepStrictEqual(store(p).get(key), [path.join(grids, "grid.nc")]);
    } finally {
      editor.close();
      fs.rmSync(fields, { recursive: true, force: true });
      fs.rmSync(grids, { recursive: true, force: true });
    }
  });

  test("the commands are contributed under the ids the provider registers", () => {
    const pkg = JSON.parse(fs.readFileSync(path.join(extensionPath(), "package.json"), "utf8"));
    const ids = (pkg.contributes.commands as Array<{ command: string; title: string }>).map((c) => [c.command, c.title]);
    assert.deepStrictEqual(
      ids.filter(([id]) => id === FieldglassEditorProvider.chooseGridFileCommand || id === FieldglassEditorProvider.forgetGridFilesCommand),
      [
        [FieldglassEditorProvider.chooseGridFileCommand, "Choose Grid File…"],
        [FieldglassEditorProvider.forgetGridFilesCommand, "Forget Remembered Grid Files"],
      ],
    );
  });
});
