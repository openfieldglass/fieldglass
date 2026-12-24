// A render panel's header names where its field comes from, in a format-neutral
// copy (#1057).
//
// The header opens with a breadcrumb, a small badge for the file's format, then
// the file or store, the field and where it sits (`ERA5.nc › air › level 850
// millibar › time 2024-01-01`). A grid family is named in display words, never
// by the reader's token (`space_view`, `latlon`, `source`), in the caption and
// the "Not available" line. A NetCDF, Zarr or GeoTIFF panel never says "message".
//
// Opened the way a user opens each one, through the real panel and its own
// script (`real-panel.ts`), over committed fixtures and a store written here.

import * as assert from "assert";
import { execFileSync } from "child_process";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import { GRID_FAMILY_NAMES } from "../../grid-names";
import { loadNative } from "../../native";
import { FieldglassEditorProvider } from "../../provider";
import { noLongCsvNote, SATELLITE_NOT_YET_REASON, unavailableControls } from "../../render-panel";
import {
  extensionPath,
  fourDimensionStore,
  isType,
  type Msg,
  openEditor,
  openReal,
  openStore,
  openStorePanel,
  type PageState,
  provider,
  type RealPanel,
  waitUntil,
} from "./real-panel";

const SEP = " › ";

function fixture(p: string): string {
  assert.ok(fs.existsSync(p), `fixture missing: ${p}`);
  return p;
}

const crateFixture = (crate: string, name: string) =>
  fixture(path.join(extensionPath(), "..", "crates", crate, "tests", "fixtures", name));

/** The tab VS Code shows for `panel`. The tab model catches up on a later tick. */
async function tabLabel(panel: RealPanel): Promise<string> {
  const want = panel.title();
  return waitUntil(
    () => vscode.window.tabGroups.all.flatMap((g) => g.tabs).map((t) => t.label).find((l) => l === want),
    `a tab labeled "${want}"`,
  );
}

/** A NetCDF or Zarr page, read for the GRIB word. */
function assertNoMessage(state: PageState, what: string): void {
  assert.ok(state.text.includes("Export PNG"), `${what}: the page's text was read`);
  const hit = /\bmessages?\b/i.exec(state.text);
  assert.strictEqual(hit, null, `${what} says "${hit?.[0]}" near: ${state.text.slice(Math.max(0, (hit?.index ?? 0) - 60), (hit?.index ?? 0) + 60)}`);
}

/** No family token the readers produce, as a word, in what the header says. */
function assertNoToken(state: PageState, what: string): void {
  const header = [state.breadcrumb, state.title, state.caption, state.unavailable?.summary ?? "", ...(state.unavailable?.items ?? []).map((i) => i.text)];
  // The tokens that are no English word. The rest (`gaussian`, `mercator`,
  // `source`, `unstructured`) read the same in display words, capitals
  // aside; the caption's old `source:` lead is checked below.
  const raw = Object.keys(GRID_FAMILY_NAMES)
    .filter((t) => t.includes("_") || ["latlon", "lambert", "curvilinear", "healpix", "bifourier", "lookup"].includes(t));
  for (const token of raw) {
    for (const line of header) {
      assert.ok(!line.split(/[^A-Za-z0-9_]+/).includes(token), `${what}: "${token}" in "${line}"`);
    }
  }
  assert.doesNotMatch(state.caption, /^source: /, `${what}: the caption's raw lead`);
}

/** With FIELDGLASS_SHOTS_DIR set, the window as it is, for a reviewer. */
async function shot(name: string): Promise<void> {
  const dir = process.env.FIELDGLASS_SHOTS_DIR;
  if (!dir || !process.env.DISPLAY) return;
  fs.mkdirSync(dir, { recursive: true });
  // The webview paints a moment after the page reports what it shows.
  await new Promise((r) => setTimeout(r, 1500));
  execFileSync("import", ["-window", "root", path.join(dir, `${name}.png`)]);
}

const settled = (panel: RealPanel) => panel.waitSent(isType("gridReady"), 0, "the first render");

suite("A panel names its source and uses format-neutral words (#1057)", function () {
  this.timeout(120_000);

  test("a NetCDF panel: badge, breadcrumb down to the held time, tab, and no message", async () => {
    const p = await provider();
    const file = fixture(path.join(extensionPath(), "src", "test", "fixtures", "netcdf4_dimscale.nc"));
    const native = loadNative();
    assert.ok(native, "native binding required");
    const temperature = native.open(fs.readFileSync(file)).variables().find((v) => v.name === "temperature");
    assert.ok(temperature, "the fixture has temperature");
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: temperature.index }));
    try {
      await settled(panel);
      await panel.waitSent((m: Msg) => m && m.type === "axisResult", 0, "the time axis");
      const state = await panel.drive([]);
      await shot("netcdf-header");
      assert.strictEqual(state.badge, "NetCDF", "the format badge");
      assert.strictEqual(state.breadcrumb, `netcdf4_dimscale.nc${SEP}temperature${SEP}time 2020-01-01`);
      assert.strictEqual(panel.title(), "temperature · netcdf4_dimscale.nc", "the tab");
      assert.strictEqual(await tabLabel(panel), panel.title());
      assert.match(state.caption, /^lat\/lon \d+×\d+ → /, `the caption names the family in display words: ${state.caption}`);
      assertNoMessage(state, "the NetCDF panel");
      assertNoToken(state, "the NetCDF panel");
    } finally {
      panel.dispose();
      editor.close();
    }
  });

  test("a satellite-view NetCDF panel names its grid in display words in the caption and the Not available line", async () => {
    const p = await provider();
    const file = crateFixture("fieldglass-netcdf", "goes_geostationary.nc");
    const native = loadNative();
    assert.ok(native, "native binding required");
    const rad = native.open(fs.readFileSync(file)).variables().find((v) => v.name === "Rad");
    assert.ok(rad, "the fixture has Rad");
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: rad.index }));
    try {
      // The caption the page was written with, before any render.
      const first = panel.html();
      await settled(panel);
      const state = await panel.drive([]);
      await shot("netcdf-satellite-header");
      assert.match(first, /id="projection-summary">NetCDF slice — satellite view</, "the first caption");
      assert.strictEqual(state.badge, "NetCDF");
      assert.ok(state.breadcrumb.startsWith(`goes_geostationary.nc${SEP}Rad`), state.breadcrumb);
      assert.match(state.caption, /^satellite view \d+×\d+ → /, `the render's caption: ${state.caption}`);
      const notYet = (state.unavailable?.items ?? []).filter((i) => i.kind === "notYet").map((i) => i.text);
      assert.ok(notYet.length > 0, `a satellite view lacks controls not yet supported: ${JSON.stringify(state.unavailable)}`);
      for (const text of notYet) assert.match(text, /not yet supported for satellite view grids\.$/, text);
      assertNoMessage(state, "the satellite-view panel");
      assertNoToken(state, "the satellite-view panel");
    } finally {
      panel.dispose();
      editor.close();
    }
  });

  test("a Zarr store panel: the store, the variable, then its time and level", async () => {
    const p = await provider();
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1057-"));
    const store = path.join(dir, "four_d.zarr");
    fourDimensionStore(store);
    const panel = await openStorePanel(p, vscode.Uri.file(store), "t");
    try {
      await settled(panel);
      for (const dim of [0, 1]) {
        await panel.waitSent((m: Msg) => m && m.type === "axisResult" && m.dim === dim, 0, `axis ${dim}`);
      }
      const state = await panel.drive([]);
      await shot("zarr-header");
      assert.strictEqual(state.badge, "Zarr");
      assert.strictEqual(state.breadcrumb, `four_d.zarr${SEP}t${SEP}time 2000-01-01${SEP}level 1000 hPa`);
      assert.strictEqual(panel.title(), "t · four_d.zarr");
      assert.strictEqual(await tabLabel(panel), panel.title());
      assertNoMessage(state, "the Zarr panel");
      assertNoToken(state, "the Zarr panel");
    } finally {
      panel.dispose();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a store whose root is an array is named after the store, never Variable 0", async () => {
    const p = await provider();
    const dir = crateFixture("fieldglass-zarr", "v3_crc32c_zstd");
    const panel = await openStore(p, vscode.Uri.file(dir));
    try {
      await settled(panel);
      const state = await panel.drive([]);
      await shot("zarr-root-array-header");
      assert.strictEqual(state.badge, "Zarr");
      assert.strictEqual(state.breadcrumb, `v3_crc32c_zstd${SEP}v3_crc32c_zstd`);
      assert.ok(state.title === "v3_crc32c_zstd" || state.title.startsWith("v3_crc32c_zstd ("), state.title);
      assert.deepStrictEqual(state.sliceVariables, ["v3_crc32c_zstd"], "the Variable picker");
      assert.strictEqual(panel.title(), "v3_crc32c_zstd", "the store's page is named by the store");
      assert.ok(!/Variable \d/.test(state.text), "nothing falls back to a numbered placeholder");
      assertNoMessage(state, "the root-array panel");
    } finally {
      panel.dispose();
    }
  });

  test("a GeoTIFF panel: badge, file, image and band, a caption in display words, and no message", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1057-"));
    const file = path.join(dir, "chirps.tif");
    fs.copyFileSync(crateFixture("fieldglass-geotiff", "strips_le_f32.tif"), file);
    const p = await provider();
    // As VS Code opens a TIFF the user picked Fieldglass for: the map is the
    // editor's own page.
    const panel = await openReal(
      p,
      () => vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(file), FieldglassEditorProvider.viewTypeTiff),
      "editor",
    );
    try {
      await settled(panel);
      const state = await panel.drive([]);
      await shot("geotiff-header");
      assert.strictEqual(state.badge, "GeoTIFF", "the format badge");
      // The band axis has no coordinate values, so it reads as its stepper's
      // hint does (#2422).
      assert.strictEqual(state.breadcrumb, `chirps.tif${SEP}band_data${SEP}band (only slice)`);
      assert.match(state.caption, /^lat\/lon 64×48 → /, `the caption names the family in display words: ${state.caption}`);
      assertNoMessage(state, "the GeoTIFF panel");
      assertNoToken(state, "the GeoTIFF panel");
    } finally {
      await vscode.commands.executeCommand("workbench.action.closeAllEditors");
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a reason not yet supported names the grid's own family, and the CSV prompt says the same", () => {
    // Today only a satellite view is placed and lacks contours; a family
    // that joins it is named for itself, not called a satellite view.
    const none = { contours: false, vectors: false, longCsv: false, zonalMean: true, bilinear: true };
    const groups = unavailableControls(
      { reprojectable: true, placement: "placed", label: "lambert", supports: none },
      { arrows: true, csv: true },
    );
    const notYet = groups.filter((g) => g.kind === "notYet");
    assert.deepStrictEqual(
      notYet.map((g) => [g.controls.map((c) => c.key).join(","), g.reason]),
      [["contours,arrows,longCsv", "not yet supported for Lambert conformal grids."]],
    );
    assert.strictEqual(noLongCsvNote("lambert"), "The long layout is not yet supported for Lambert conformal grids.");
    assert.strictEqual(SATELLITE_NOT_YET_REASON, "not yet supported for satellite view grids.");
  });

  test("a GRIB panel keeps its word: badge, file, message, level and time", async () => {
    const p = await provider();
    for (const [name, badge] of [
      [path.join("src", "test", "fixtures", "regular_latlon_surface.grib2"), "GRIB2"],
      [path.join("src", "test", "fixtures", "cmc_wind_300_2010052400_p012.grib"), "GRIB1"],
    ] as const) {
      const file = fixture(path.join(extensionPath(), name));
      const native = loadNative();
      assert.ok(native, "native binding required");
      const meta = native.open(fs.readFileSync(file)).message(0);
      const editor = await openEditor(p, file);
      const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
      try {
        await settled(panel);
        const state = await panel.drive([]);
        const source = path.basename(file);
        await shot(`grib-header-${badge}`);
        assert.strictEqual(state.badge, badge, `${source}: the badge`);
        assert.ok(
          state.breadcrumb.startsWith(`${source}${SEP}message 0${SEP}`),
          `${source}: the file, then the message: ${state.breadcrumb}`,
        );
        assert.ok(state.breadcrumb.includes(meta.referenceTime), `${source}: the reference time: ${state.breadcrumb}`);
        assert.ok(!state.breadcrumb.includes(" · "), `${source}: one trail, no notes: ${state.breadcrumb}`);
        assert.strictEqual(panel.title(), `msg 0 ${meta.abbreviation ?? ""}`.trim() + ` · ${source}`);
        assert.ok(meta.parameter && state.title.startsWith(`${meta.parameter} · `), `the heading names the field: ${state.title}`);
        assertNoToken(state, source);
      } finally {
        panel.dispose();
        editor.close();
      }
    }
  });
});
