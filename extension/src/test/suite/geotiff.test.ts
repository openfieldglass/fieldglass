// The editor opens a GeoTIFF (#1980).
//
// A GeoTIFF's image is a variable on band, y and x, so the editor shows it as
// it shows a NetCDF variable: its list beside the map, a band stepper, the
// probe, and PNG and CSV export. `.tif` and `.tiff` are offered under Open
// With and never claimed by default (owner decision 2 on #1975), so each test
// opens the file through that view type, as a user does.
//
// The oracle is GDAL 3.12.2's `gdallocationinfo`, run in the pinned Docker
// image the fixtures' NOTICE.md names, on the committed CHIRPS crop:
//
//   gdallocationinfo strips_le_f32.tif 10 5          -> 576.933349609375
//   gdallocationinfo -wgs84 strips_le_f32.tif 49.123 -17.777
//                                                    -> (30P,35L) 253.450622558594
//   gdallocationinfo strips_le_f32.tif 63 47         -> -9999 (the no-data value)
//   gdallocationinfo scaled_i16_3band.tif 10 5       -> 5769, 627, 1054
//                                    descaled 576.9, 577, 577
//
// The same values are in `strips_le_f32.locations.ref.json` and
// `scaled_i16_3band.locations.ref.json`, which the Rust tests read. Fixtures
// are read from the crate's directory, not copied in, so there is one copy.
//
// Before this, a TIFF opened with Open With showed its format badge and the
// line "this editor can't show them yet", and nothing else.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import { FieldglassEditorProvider } from "../../provider";
import { NO_VARIABLE_ENTRY, NOTHING_DRAWABLE } from "../../render-panel";
import { extensionPath, isType, type Msg, openEditor, openReal, provider, type RealPanel, waitUntil } from "./real-panel";

const FIXTURES = () => path.join(extensionPath(), "..", "crates", "fieldglass-geotiff", "tests", "fixtures");

/** CHIRPS v2.0, January 2020, a 64 x 48 crop off Madagascar at 0.05 degrees,
 *  Float32, no-data -9999 (see the fixtures' NOTICE.md). Its geotransform, as
 *  `gdalinfo -json` reports it. */
const CHIRPS = { file: "strips_le_f32.tif", ni: 64, nj: 48, lon0: 47.60000339150429, lat0: -16.00000098347664, step: 0.0500000007450581 };

/** The center of pixel `i`, line `j` of the CHIRPS crop. */
function center(i: number, j: number): { lat: number; lon: number } {
  return { lon: CHIRPS.lon0 + (i + 0.5) * CHIRPS.step, lat: CHIRPS.lat0 - (j + 0.5) * CHIRPS.step };
}

interface Opened {
  panel: RealPanel;
  dir: string;
  close: () => Promise<void>;
}

/** Copy the fixture `name` (from the crate's fixtures, under `sub` when given)
 *  into a fresh folder as `as`, and open it as VS Code opens a TIFF the user
 *  picked Fieldglass for: through the TIFF view type. */
async function openTiff(name: string, as: string): Promise<Opened> {
  const source = path.join(FIXTURES(), name);
  assert.ok(fs.existsSync(source), `fixture missing: ${source}`);
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1980-"));
  const file = path.join(dir, as);
  fs.copyFileSync(source, file);
  const p = await provider();
  const panel = await openReal(
    p,
    () => vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(file), FieldglassEditorProvider.viewTypeTiff),
    "editor",
  );
  return {
    panel,
    dir,
    close: async () => {
      await vscode.commands.executeCommand("workbench.action.closeAllEditors");
      fs.rmSync(dir, { recursive: true, force: true });
    },
  };
}

/** The file page the editor writes for the fixture `name`, a file with
 *  nothing to draw. It is no render panel, so it is read as the provider
 *  wrote it, without the page's script. */
async function filePage(name: string, as: string): Promise<string> {
  const source = path.join(FIXTURES(), name);
  assert.ok(fs.existsSync(source), `fixture missing: ${source}`);
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1980-"));
  const file = path.join(dir, as);
  fs.copyFileSync(source, file);
  const editor = await openEditor(await provider(), file);
  try {
    return editor.html();
  } finally {
    editor.close();
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

/** Click the middle of pixel `i`, line `j` of a `ni` x `nj` map, and return
 *  the probe's answer. */
async function probeCell(panel: RealPanel, i: number, j: number, ni: number, nj: number): Promise<Msg> {
  return probeAt(panel, (i + 0.5) / ni, (j + 0.5) / nj);
}

/** Click `fx` of the way across the map and `fy` down, and return the
 *  probe's answer. */
async function probeAt(panel: RealPanel, fx: number, fy: number): Promise<Msg> {
  const from = panel.sent.length;
  await panel.probe(fy, fx);
  const reply = await panel.waitSent(isType("probeResult"), from, `the probe at ${fx}, ${fy}`);
  assert.ok(reply.result, `the click at ${fx}, ${fy} lands on the map`);
  return reply.result;
}

/** What the stubbed dialogs were asked while `act` ran: the CSV layout
 *  prompt picks `layout`, and the save dialog answers `answer`. */
async function withDialogs(answer: vscode.Uri, layout: "long" | "matrix", act: () => Promise<void>, done: () => boolean): Promise<void> {
  const w = vscode.window as unknown as Record<string, unknown>;
  const saved = {
    showSaveDialog: w.showSaveDialog,
    showQuickPick: w.showQuickPick,
    showInformationMessage: w.showInformationMessage,
  };
  w.showSaveDialog = () => Promise.resolve(answer);
  w.showQuickPick = (items: Array<{ format?: string }>) =>
    Promise.resolve(Array.isArray(items) ? items.find((i) => i.format === layout) : undefined);
  w.showInformationMessage = () => Promise.resolve(undefined);
  try {
    await act();
    await waitUntil(() => (done() ? true : undefined), "the export to finish");
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    await ((await provider()) as any)._csvExport;
  } finally {
    Object.assign(w, saved);
  }
}

suite("GeoTIFF in the editor (#1980)", function () {
  this.timeout(120_000);

  teardown(async () => {
    await vscode.commands.executeCommand("workbench.action.closeAllEditors");
  });

  test("a CHIRPS GeoTIFF opens on its map, listed as a variable on band, y and x", async () => {
    const opened = await openTiff(CHIRPS.file, "chirps.tif");
    try {
      const first = await opened.panel.waitSent((m) => m && (m.type === "gridReady" || m.type === "gridError"), 0, "the first answer");
      assert.strictEqual(first.type, "gridReady", `drawn on open: ${first.error ?? ""}`);
      assert.strictEqual(first.width, CHIRPS.ni, "one pixel a cell across");
      assert.strictEqual(first.height, CHIRPS.nj, "one pixel a cell down");
      const state = await opened.panel.drive([]);
      assert.ok(opened.panel.html().includes("GeoTIFF slice"), "the map is captioned as a GeoTIFF's");
      const inv = state.inventory;
      assert.ok(inv && inv.shown, "the list is beside the map");
      assert.strictEqual(inv.label, "GeoTIFF");
      const dims = inv.sections.find((s) => s.id === "dimensions");
      assert.deepStrictEqual(dims?.chips, ["band: 1", "y: 48", "x: 64"]);
      assert.deepStrictEqual(inv.rows.map((r) => r.name), ["band_data"]);
      assert.strictEqual(inv.rows[0].current, true, "the one image is the field drawn");
      assert.deepStrictEqual(state.pageErrors, []);
    } finally {
      await opened.close();
    }
  });

  test("the probe reads what gdallocationinfo reads, and nothing at the no-data value", async () => {
    const opened = await openTiff(CHIRPS.file, "chirps.tif");
    try {
      await opened.panel.waitSent(isType("gridReady"), 0, "the first render");
      // By pixel: gdallocationinfo strips_le_f32.tif 10 5. By position:
      // gdallocationinfo -wgs84 strips_le_f32.tif 49.123 -17.777, which GDAL
      // finds in pixel 30, line 35. That point is well inside its cell (0.46
      // and 0.54 of the way across and down), so a half-cell slip lands in
      // another cell, and the click goes where the point is, not to the
      // center of the cell GDAL named.
      const point = { lon: 49.123, lat: -17.777 };
      const at = {
        x: (point.lon - CHIRPS.lon0) / CHIRPS.step,
        y: (CHIRPS.lat0 - point.lat) / CHIRPS.step,
      };
      for (const [where, i, j, value] of [
        [{ x: 10.5, y: 5.5 }, 10, 5, 576.933349609375],
        [at, 30, 35, 253.450622558594],
      ] as const) {
        const result = await probeAt(opened.panel, where.x / CHIRPS.ni, where.y / CHIRPS.nj);
        assert.ok(result.value != null, `a value at (${i}, ${j})`);
        assert.ok(Math.abs(result.value - value) < 1e-9, `(${i}, ${j}) reads ${result.value}; GDAL says ${value}`);
        // The probe answers with the center of the cell it read, which is
        // GDAL's cell.
        const c = center(i, j);
        assert.ok(
          result.lat != null && result.lon != null
            && Math.abs(result.lat - c.lat) < 1e-6 && Math.abs(result.lon - c.lon) < 1e-6,
          `(${i}, ${j}) is at ${result.lat}, ${result.lon}; GDAL's cell is centered on ${c.lat}, ${c.lon}`,
        );
      }
      // The sea is -9999, the file's no-data value: no value there.
      const sea = await probeCell(opened.panel, 63, 47, CHIRPS.ni, CHIRPS.nj);
      assert.strictEqual(sea.value, null, `the no-data cell reads ${sea.value}`);
    } finally {
      await opened.close();
    }
  });

  test("each band of a three-band GeoTIFF is drawn with its own scale and offset", async () => {
    // scaled_i16_3band: Int16 x 3, scale 0.1, 1 and 0.5, offset 0, -50 and 50.
    // gdallocationinfo scaled_i16_3band.tif 10 5 gives 5769, 627 and 1054,
    // descaled 576.9, 577 and 577.
    const opened = await openTiff("scaled_i16_3band.tif", "scaled.tif");
    try {
      await opened.panel.waitSent(isType("gridReady"), 0, "the first render");
      const inv = (await opened.panel.drive([])).inventory;
      assert.deepStrictEqual(inv?.sections.find((s) => s.id === "dimensions")?.chips, ["band: 3", "y: 48", "x: 64"]);
      const expected = [5769 * 0.1, 627 * 1 - 50, 1054 * 0.5 + 50];
      for (const band of [0, 1, 2]) {
        if (band > 0) {
          const from = opened.panel.sent.length;
          await opened.panel.drive([{ selector: '#slice-dims .slice-slider[data-dim="0"]', value: band }]);
          await opened.panel.waitSent(isType("gridReady"), from, `band ${band} drawn`);
        }
        const result = await probeCell(opened.panel, 10, 5, 64, 48);
        assert.ok(
          result.value != null && Math.abs(result.value - expected[band]) < 1e-9,
          `band ${band} reads ${result.value} at (10, 5); GDAL's descaled value is ${expected[band]}`,
        );
      }
    } finally {
      await opened.close();
    }
  });

  test("a GeoTIFF exports as PNG and as CSV", async () => {
    const opened = await openTiff(CHIRPS.file, "chirps.tif");
    const out = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1980-out-"));
    try {
      await opened.panel.waitSent(isType("gridReady"), 0, "the first render");
      const state = await opened.panel.drive([]);
      const png = state.exports.find((b) => b.text === "Export PNG…");
      const csv = state.exports.find((b) => b.text === "Export CSV…");
      assert.ok(png?.shown && csv?.shown, `both export buttons: ${JSON.stringify(state.exports)}`);

      // CSV, in the long layout: one lat,lon,value row a cell.
      const csvFile = path.join(out, "chirps.csv");
      await withDialogs(
        vscode.Uri.file(csvFile),
        "long",
        () => opened.panel.drive([{ id: csv.id, click: true }]).then(() => undefined),
        () => fs.existsSync(csvFile),
      );
      const lines = fs.readFileSync(csvFile, "utf8").replace(/\n$/, "").split("\n");
      assert.strictEqual(lines[0], "lat,lon,value");
      assert.strictEqual(lines.length - 1, CHIRPS.ni * CHIRPS.nj, "one row a cell");
      const rows = lines.slice(1).map((l) => l.split(","));
      const at = (i: number, j: number) => {
        const c = center(i, j);
        const found = rows.filter(([lat, lon]) => Math.abs(Number(lat) - c.lat) < 1e-6 && Math.abs(Number(lon) - c.lon) < 1e-6);
        assert.strictEqual(found.length, 1, `one row at the center of (${i}, ${j}), ${c.lat}, ${c.lon}`);
        return found[0][2];
      };
      assert.ok(Math.abs(Number(at(10, 5)) - 576.933349609375) < 1e-9, `the CSV holds GDAL's value at (10, 5): ${at(10, 5)}`);
      assert.strictEqual(at(63, 47), "", "the no-data cell is empty");

      // PNG, composited by the page and written through the same dialog.
      const pngFile = path.join(out, "chirps.png");
      const from = opened.panel.sent.length;
      await withDialogs(
        vscode.Uri.file(pngFile),
        "matrix",
        () => opened.panel.drive([{ id: png.id, click: true }]).then(() => undefined),
        () => fs.existsSync(pngFile),
      );
      const done = await opened.panel.waitSent(isType("exportPngDone"), from, "the PNG export's outcome");
      assert.strictEqual(done.outcome.status, "saved");
      assert.deepStrictEqual([...fs.readFileSync(pngFile).subarray(1, 4)], [...Buffer.from("PNG")], "a PNG");
    } finally {
      await opened.close();
      fs.rmSync(out, { recursive: true, force: true });
    }
  });

  test("an RGB GeoTIFF opens on its list, which says its pixels aren't decoded", async () => {
    // Owner decision 1 on #1975: imagery is listed, not drawn. A file of only
    // variables this build can't decode opens its map page, its Variable
    // picker saying none can be drawn (#2293, the owner's judgement of #1055).
    const opened = await openTiff("rgb_jpeg_ycbcr.tif", "photo.tif");
    try {
      const first = await opened.panel.waitSent((m: Msg) => m && (m.type === "gridReady" || m.type === "gridError"), 0, "the first answer");
      assert.strictEqual(first.type, "gridError");
      assert.strictEqual(first.error, NOTHING_DRAWABLE, "nothing is drawn, and the page says why");
      const state = await opened.panel.drive([]);
      assert.strictEqual(state.badge, "GeoTIFF", "the format badge says GeoTIFF");
      // The picker says none can be drawn, and lists the image grayed out (#1136).
      assert.deepStrictEqual(state.sliceVariables, [NO_VARIABLE_ENTRY, "band_data (color image, not drawn)"]);
      assert.strictEqual(state.sliceVariable, NO_VARIABLE_ENTRY);
      const rows = state.inventory!.rows;
      const band = rows.find((r) => r.name === "band_data");
      assert.ok(band, `the image is listed: ${JSON.stringify(rows.map((r) => r.name))}`);
      assert.strictEqual(band.button, null, "with nothing to draw it");
      assert.strictEqual(band.meta, "(band, y, x) ubyte", "with its axes and type");
      const dims = state.inventory!.sections.find((x) => x.id === "dimensions");
      assert.deepStrictEqual(dims?.chips, ["band: 3", "y: 48", "x: 64"], "and the length of each axis");
      assert.ok(band.reason, "its row says why it isn't drawn");
      // As imagery, by design, not as something Fieldglass can't read (#2389).
      assert.strictEqual(band.reason, "A color image (YCbCr), not a data field, so Fieldglass doesn't draw it.");
      assert.strictEqual(band.notDrawn?.text, "Not drawn");
      assert.strictEqual(band.notDrawn?.label, "Not drawn", "the marker has an accessible name");
      assert.ok(band.notDrawn?.shown, "the marker is on the page, not only for a screen reader");
      assert.ok(
        band.details.some(([, v]) => /its pixels aren't decoded/.test(v)),
        `the reader's reason is in its Details, not only in a tooltip: ${JSON.stringify(band.details)}`,
      );
      // Nothing on the page shows the structure or footprint yet (the inspect
      // view, #1980), so the reason doesn't claim it.
      assert.ok(!state.text.includes("footprint"), "no claim of a footprint the page doesn't show");
    } finally {
      await opened.close();
    }
  });

  // Samples with no one type, or a complex one, have a type too long for a
  // row (#2537): the row says which it is, and gives the type as the reader
  // spells it apart. GDAL 3.12.2 reads the complex file as CInt16 and cannot
  // open the mixed image (see the fixtures' NOTICE.md).
  test("an image of mixed sample types is listed with a short reason, and its type in Details (#2537)", async () => {
    // A Byte image, which is drawn, and then the mixed one.
    const opened = await openTiff(path.join("hand", "mixed_sample_types.tif"), "mixed.tif");
    try {
      await opened.panel.waitSent(isType("gridReady"), 0, "the readable image's map");
      const state = await opened.panel.drive([]);
      const row = state.inventory!.rows.find((r) => r.name === "image_1");
      assert.ok(row, `the image is listed: ${JSON.stringify(state.inventory!.rows)}`);
      assert.strictEqual(row.reason, "Holds mixed sample types, which Fieldglass doesn't read.");
      assert.deepStrictEqual(
        row.details.filter(([k]) => k === "Type"),
        [["Type", "mixed samples: 8-bit unsigned integer, 16-bit signed integer"]],
        `the type in full, in its Details: ${JSON.stringify(row.details)}`,
      );
    } finally {
      await opened.close();
    }
  });

  test("a complex image is listed with a short reason, and its type under it (#2537)", async () => {
    // The file's only image, so the editor keeps the contents page.
    const html = await filePage(path.join("hand", "complex_samples.tif"), "complex.tif");
    assert.ok(html.includes('<span class="reason-text">Holds complex values, which Fieldglass doesn&#39;t read.</span>'), html);
    assert.ok(
      html.includes('<div class="contents-reason">Type: 32-bit complex signed integer (two 16-bit parts)</div>'),
      "the type in full",
    );
  });

  test("an image this build can't read shows the unreadable mark, naming the codec (#2050)", async () => {
    // masks/mask_g4.tif: an image whose internal mask is CCITT Group 4, which
    // this build does not decode, though GDAL reads it.
    const html = await filePage(path.join("masks", "mask_g4.tif"), "g4.tif");
    assert.ok(html.includes("Compressed with CCITT Group 4, which Fieldglass doesn&#39;t read."), "the mark names the codec");
    assert.ok(html.includes('<span class="not-drawn" role="note" aria-label="Not drawn">Not drawn</span>'), "and is marked");
    for (const [, said] of html.matchAll(/<span class="reason-text">([^<]*)<\/span>/g)) {
      assert.doesNotMatch(said, /in this build|\byet\b/, "and says what is true now (#2389)");
    }
    assert.ok(html.includes("compression 4 (CCITT Group 4) is not decoded"), "and the reader's whole reason is there");
    // A TIFF has no sections, so the reason names none (#2057).
    assert.ok(html.includes("unsupported: TIFF: compression 4"), "the reason starts as every format's does");
    assert.ok(!html.includes("unsupported section"), "and names no section");
  });

  test("a directory the chain ends at is listed under Not read, by its index (#2416)", async () => {
    // hand/second_ifd_no_width.tif: three one-row images, the second with no
    // ImageWidth. GDAL reads the first and nothing after it; so does the
    // reader, and the list says what it left out rather than nothing.
    const opened = await openTiff(path.join("hand", "second_ifd_no_width.tif"), "chain.tif");
    try {
      const first = await opened.panel.waitSent((m: Msg) => m && (m.type === "gridReady" || m.type === "gridError"), 0, "the first answer");
      assert.strictEqual(first.type, "gridReady", `the first image is drawn: ${first.error ?? ""}`);
      const inv = (await opened.panel.drive([])).inventory!;
      assert.deepStrictEqual(
        inv.rows.map((r) => [r.section, r.name]),
        [["variables", "band_data"], ["not-read", "IFD 1"]],
        "the image read, then the directory not read, and no row for the image past it",
      );
      const lost = inv.rows[1];
      assert.strictEqual(lost.button, null, "with nothing to draw");
      // The row says why in plain words, and keeps the reader's own in its
      // Details (#2389).
      assert.strictEqual(lost.reason, "Fieldglass couldn't read its metadata.", "the plain reason");
      const said = JSON.stringify(lost.details);
      assert.ok(lost.details.some(([, v]) => v.includes("no ImageWidth (256)")), `the reader's reason: ${said}`);
      assert.ok(
        lost.details.some(([, v]) => v.includes("any IFDs after it are not read, so how many there are is not known")),
        `and no count it can't give: ${said}`,
      );
    } finally {
      await opened.close();
    }
  });

  test("a damaged GeoTIFF is reported as a GeoTIFF file", async () => {
    // The CHIRPS crop cut to 60 bytes: its first directory runs past the end.
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1980-"));
    const file = path.join(dir, "cut.tif");
    fs.writeFileSync(file, fs.readFileSync(path.join(FIXTURES(), CHIRPS.file)).subarray(0, 60));
    const errors: string[] = [];
    const w = vscode.window as unknown as Record<string, unknown>;
    const real = w.showErrorMessage;
    w.showErrorMessage = (message: string) => {
      errors.push(message);
      return Promise.resolve(undefined);
    };
    try {
      const editor = await openEditor(await provider(), file);
      editor.close();
    } finally {
      w.showErrorMessage = real;
      fs.rmSync(dir, { recursive: true, force: true });
    }
    assert.deepStrictEqual(errors, [
      `Fieldglass couldn't open "cut.tif": the file looks damaged or cut short. If it was downloaded, download it again.`,
    ]);
  });

  test("a GeoTIFF's render panel comes back after a window reload (#1065)", async () => {
    // As view-reload.test.ts does it: the state the page saved is handed to
    // the serializer with a new panel, as VS Code does after the reload.
    const p = await provider();
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1980-"));
    const file = path.join(dir, "scaled.tif");
    fs.copyFileSync(path.join(FIXTURES(), "scaled_i16_3band.tif"), file);
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: 0 }));
    let back: RealPanel | undefined;
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      const from = panel.sent.length;
      await panel.drive([{ selector: '#slice-dims .slice-slider[data-dim="0"]', value: 2 }]);
      const drawn = await panel.waitSent(isType("gridReady"), from, "band 2 drawn");
      // The view the page saved once it drew band 2, as VS Code keeps it.
      let saved: unknown;
      for (let tries = 0; tries < 50; tries++) {
        saved = await panel.saved();
        const selection = (saved as { selection?: { indices?: Record<string, number> } } | null)?.selection;
        if (selection?.indices?.band === 2) break;
        await panel.pageTimer(100);
      }
      assert.deepStrictEqual(
        (saved as { selection?: unknown }).selection,
        { kind: "variable", variable: "band_data", y: "y", x: "x", indices: { band: 2, y: 0, x: 0 } },
        "the view names the image by its name and the band by its axis",
      );
      panel.dispose();
      editor.close();
      back = await openReal(
        p,
        () => p.renderPanelSerializer.deserializeWebviewPanel(
          vscode.window.createWebviewPanel("fieldglass.render", "Fieldglass", vscode.ViewColumn.Beside, {}),
          JSON.parse(JSON.stringify(saved)),
        ),
        "panel",
        { presetState: JSON.parse(JSON.stringify(saved)) },
      );
      const again = await back.waitSent(isType("gridReady"), 0, "the restored panel's map");
      assert.strictEqual(back.html().includes("GeoTIFF slice"), true, "captioned as a GeoTIFF's");
      assert.deepStrictEqual(again.slice, drawn.slice, "the same band of the same image");
      assert.strictEqual(Buffer.from(again.rgba).toString("base64"), Buffer.from(drawn.rgba).toString("base64"), "the same picture");
    } finally {
      back?.dispose();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});

// "Open in Fieldglass" in the Explorer's context menu for TIFF files (owner
// decision 2 on #1975). VS Code evaluates the menu's `when` itself, so the
// tests check the clause as the manifest holds it and run the command with
// the arguments the Explorer passes: the clicked file, then the selection.
suite("Open in Fieldglass from the Explorer (#1980)", function () {
  this.timeout(60_000);

  const COMMAND = FieldglassEditorProvider.openInFieldglassCommand;

  teardown(async () => {
    await vscode.commands.executeCommand("workbench.action.closeAllEditors");
  });

  /** Copy fixtures into a fresh folder under the names given (an empty
   *  source makes a folder of that name), and return their URIs and the
   *  folder. */
  function copies(names: Record<string, string>): { dir: string; uris: Record<string, vscode.Uri> } {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1980-"));
    const uris: Record<string, vscode.Uri> = {};
    for (const [as, from] of Object.entries(names)) {
      const file = path.join(dir, as);
      if (from === "") fs.mkdirSync(file);
      else fs.copyFileSync(path.join(FIXTURES(), from), file);
      uris[as] = vscode.Uri.file(file);
    }
    return { dir, uris };
  }

  /** The files open in a Fieldglass TIFF editor, by base name, once `want`
   *  of them are open or a second has passed. */
  async function tiffTabs(want: number): Promise<string[]> {
    const names = () =>
      vscode.window.tabGroups.all
        .flatMap((g) => g.tabs)
        .map((t) => t.input)
        .filter((i): i is vscode.TabInputCustom => i instanceof vscode.TabInputCustom)
        .filter((i) => i.viewType === FieldglassEditorProvider.viewTypeTiff)
        .map((i) => path.basename(i.uri.fsPath))
        .sort();
    for (let i = 0; i < 40 && names().length < want; i += 1) await new Promise((r) => setTimeout(r, 25));
    return names();
  }

  /** Run `body` with warning toasts recorded and not shown. Each toast's
   *  Details button is pressed, and the text of the dialog it opens is
   *  recorded in `details`. */
  async function recordingWarnings(body: () => Thenable<unknown>, details: string[] = []): Promise<string[]> {
    const w = vscode.window as unknown as Record<string, unknown>;
    const real = w.showWarningMessage;
    const seen: string[] = [];
    w.showWarningMessage = (m: string, ...rest: unknown[]) => {
      const dialog = rest[0] as { modal?: boolean; detail?: string } | undefined;
      if (dialog?.modal) {
        details.push(dialog.detail ?? "");
        return Promise.resolve(undefined);
      }
      seen.push(m);
      return Promise.resolve(rest.includes("Details") ? "Details" : undefined);
    };
    try {
      await body();
    } finally {
      w.showWarningMessage = real;
    }
    return seen;
  }

  function contributes(): {
    commands: { command: string; title: string }[];
    menus: Record<string, { command: string; when: string }[]>;
  } {
    return vscode.extensions.getExtension("fieldglass.fieldglass")?.packageJSON.contributes;
  }

  test("the command package.json contributes is registered, and kept off the palette", async () => {
    await provider();
    assert.ok((await vscode.commands.getCommands(true)).includes(COMMAND), `${COMMAND} is not registered`);
    assert.strictEqual(contributes().commands.find((c) => c.command === COMMAND)?.title, "Open in Fieldglass");
    // It acts on the file the Explorer hands it, and the palette hands it
    // none, so the palette doesn't offer it.
    assert.strictEqual(contributes().menus.commandPalette.find((c) => c.command === COMMAND)?.when, "false");
  });

  test("the Explorer menu offers it on .tif and .tiff files, among the others Fieldglass reads (#1062)", () => {
    const entry = contributes().menus["explorer/context"].find((e) => e.command === COMMAND);
    assert.ok(entry, "an explorer/context entry");
    // No scheme clause (orchestrator decision on #2100): a TIFF is read
    // through `workspace.fs`, so it opens from a remote window's files too,
    // as Open With opens it there. #1062 extends it to every name the
    // editor reads; `commands.test.ts` checks the rest of the list.
    assert.strictEqual(entry.when, "!explorerResourceIsFolder && resourceExtname =~ /^\\.(grb|grib|grib1|grb1|grb2|grib2|nc|nc4|netcdf|tiff?|h5|hdf5|he5|bufr|bfr)$/i || !explorerResourceIsFolder && resourceFilename =~ /\\.zarr\\.zip$/i");
    // The clause's pattern, tried on extensions as VS Code gives them.
    const pattern = /^\.(grb|grib|grib1|grb1|grb2|grib2|nc|nc4|netcdf|tiff?|h5|hdf5|he5|bufr|bfr)$/i;
    for (const yes of [".tif", ".tiff", ".TIF", ".Tiff"]) assert.ok(pattern.test(yes), yes);
    for (const no of [".tf", ".tifff", ".gtif", ".xml", ""]) assert.ok(!pattern.test(no), no);
  });

  test("the clicked TIFF opens in the TIFF editor, which draws its map", async () => {
    const { dir, uris } = copies({ "chirps.tif": CHIRPS.file });
    try {
      const clicked = uris["chirps.tif"];
      const panel = await openReal(await provider(), () => vscode.commands.executeCommand(COMMAND, clicked, [clicked]), "editor");
      await panel.waitSent(isType("gridReady"), 0, "the map");
      assert.deepStrictEqual(await tiffTabs(1), ["chirps.tif"]);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a name in capitals opens too", async () => {
    const { dir, uris } = copies({ "CHIRPS.TIFF": CHIRPS.file });
    try {
      await vscode.commands.executeCommand(COMMAND, uris["CHIRPS.TIFF"]);
      assert.deepStrictEqual(await tiffTabs(1), ["CHIRPS.TIFF"]);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a selection opens each TIFF in it, and one message names what was skipped", async () => {
    const { dir, uris } = copies({
      "a.tif": CHIRPS.file,
      "b.tiff": "scaled_i16_3band.tif",
      "notes.txt": "NOTICE.md",
      "folder.tif": "",
    });
    try {
      const all = [uris["a.tif"], uris["notes.txt"], uris["b.tiff"], uris["folder.tif"]];
      const details: string[] = [];
      const seen = await recordingWarnings(() => vscode.commands.executeCommand(COMMAND, uris["a.tif"], all), details);
      assert.deepStrictEqual(await tiffTabs(2), ["a.tif", "b.tiff"], "each TIFF has a tab of its own");
      assert.deepStrictEqual(details, [
        `${uris["notes.txt"].fsPath} (not named as a GRIB, NetCDF, HDF5, GeoTIFF, zipped Zarr or BUFR file)\n${uris["folder.tif"].fsPath} (a folder)`,
      ]);
      const preview = vscode.window.tabGroups.all.flatMap((g) => g.tabs).filter((t) => t.input instanceof vscode.TabInputCustom && t.isPreview);
      assert.deepStrictEqual(preview.map((t) => t.label), [], "no tab is a preview, which the next file opened would replace");
      assert.deepStrictEqual(seen, ["Fieldglass: skipped 2 items, which are not files Fieldglass opens. Details has which."]);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("one item skipped is named in the singular", async () => {
    const { dir, uris } = copies({ "a.tif": CHIRPS.file, "notes.txt": "NOTICE.md" });
    try {
      const all = [uris["a.tif"], uris["notes.txt"]];
      const seen = await recordingWarnings(() => vscode.commands.executeCommand(COMMAND, uris["a.tif"], all));
      assert.deepStrictEqual(await tiffTabs(1), ["a.tif"]);
      assert.deepStrictEqual(seen, ["Fieldglass: skipped 1 item, which is not a file Fieldglass opens. Details has which."]);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a clicked file outside the selection opens alone", async () => {
    const { dir, uris } = copies({ "a.tif": CHIRPS.file, "b.tif": CHIRPS.file, "c.tif": CHIRPS.file });
    try {
      await vscode.commands.executeCommand(COMMAND, uris["a.tif"], [uris["b.tif"], uris["c.tif"]]);
      assert.deepStrictEqual(await tiffTabs(1), ["a.tif"]);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("run with no file, it says so and opens nothing", async () => {
    const seen = await recordingWarnings(() => vscode.commands.executeCommand(COMMAND));
    assert.deepStrictEqual(await tiffTabs(0), []);
    assert.deepStrictEqual(seen, [
      "Fieldglass: Open in Fieldglass needs a file. Right-click a GRIB, NetCDF, HDF5, GeoTIFF, zipped Zarr or BUFR file in the Explorer.",
    ]);
  });
});
