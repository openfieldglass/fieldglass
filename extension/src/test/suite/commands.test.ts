// Commands, menus, keybindings and settings for every action (#1062).
//
// Owner decision on #1062: commands and settings are the canonical surface
// for every action, and the panel's buttons are shortcuts. So these tests run
// each command the way VS Code does, through `vscode.commands`, on a real
// map page, and read what the page did: the request it sent, the state it
// saved, the PNG it composed. The manifest is checked against the code that
// answers it, since VS Code reads one and runs the other.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import { importedColorTables, saveImportedColorTable } from "../../color-tables";
import { BACKGROUND_ITEMS, EXPORT_COMMAND, EXPORT_MENU, noMapText, OWN_FIELDS, PANEL_COMMANDS, PanelCommandRunner } from "../../panel-commands";
import { csvSizeText, FieldglassEditorProvider, openWithViewType, LatestSearch, searchExcludeGlob, withSettingColormap, zarrStoreFolderPaths } from "../../provider";
import type { RenderOptions } from "../../native";
import { csvWarnBytes, forgetReportedSettings, mapDefaults, PROJECTION_SETTING_VALUES, SETTING } from "../../settings";
import { EXPORT_BACKGROUNDS, MAP_PROJECTIONS, NO_ANIMATION } from "../../webview/render-panel/shared";
import { decodePng, extensionPath, isType, type Msg, openReal, type PageState, provider, type RealPanel, waitUntil } from "./real-panel";

const EXT_ID = "fieldglass.fieldglass";

/** The `when` clause every map command and editor-title action carries: a
 *  Fieldglass editor, or a Fieldglass render panel, is the active one. */
const MAP_WHEN = "activeCustomEditorId =~ /^fieldglass\\.viewer/ || activeWebviewPanelId == 'fieldglass.render'";

interface Manifest {
  activationEvents: string[];
  contributes: {
    commands: Array<{ command: string; title: string; category?: string; icon?: string }>;
    menus: Record<string, Array<{ command: string; when?: string; group?: string }>>;
    keybindings?: Array<{ command: string; key: string; mac?: string; when?: string }>;
    configuration: { title: string; properties: Record<string, { type: string; default: unknown; enum?: string[]; minimum?: number }> };
    customEditors: Array<{ viewType: string; displayName: string; priority?: string; selector: Array<{ filenamePattern: string }> }>;
    languages?: unknown;
  };
}

function manifest(): Manifest {
  const ext = vscode.extensions.getExtension(EXT_ID);
  assert.ok(ext, "extension is installed");
  return ext.packageJSON as Manifest;
}

function fixture(name: string): string {
  return path.join(extensionPath(), "src", "test", "fixtures", name);
}

/** Open `file` in the Fieldglass editor as Open With does, with the driver
 *  on its page, and wait for its first answer. */
async function openMap(file: string): Promise<RealPanel> {
  const p = await provider();
  const panel = await openReal(
    p,
    () => vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(file), FieldglassEditorProvider.viewType),
    "editor",
  );
  await panel.waitSent((m: Msg) => m && (m.type === "gridReady" || m.type === "gridError"), 0, "the first answer");
  panel.takeFocus();
  await waitUntil(() => (p.panelCommands.active() ? true : undefined), "the map to be the active panel");
  return panel;
}

/** Run `body` with the toasts VS Code would show recorded and not shown.
 *  Each resolves as dismissed, unless `answer` names a button to press. */
async function recordingToasts<T>(
  body: () => Thenable<T> | Promise<T>,
  answer: (message: string, buttons: string[]) => string | undefined = () => undefined,
): Promise<{ result: T; info: string[]; warnings: string[] }> {
  const w = vscode.window as unknown as Record<string, unknown>;
  const realInfo = w.showInformationMessage;
  const realWarn = w.showWarningMessage;
  const info: string[] = [];
  const warnings: string[] = [];
  const fake = (into: string[]) => (m: string, ...rest: unknown[]) => {
    into.push(m);
    const buttons = rest.filter((r): r is string => typeof r === "string");
    return Promise.resolve(answer(m, buttons));
  };
  w.showInformationMessage = fake(info);
  w.showWarningMessage = fake(warnings);
  try {
    const result = await body();
    return { result, info, warnings };
  } finally {
    w.showInformationMessage = realInfo;
    w.showWarningMessage = realWarn;
  }
}

/** Run `body` with every quick pick answered by `pick`, which is handed the
 *  items offered and returns the ones chosen. */
async function pickingWith<T>(
  pick: (items: vscode.QuickPickItem[]) => vscode.QuickPickItem | vscode.QuickPickItem[] | undefined,
  body: () => Thenable<T> | Promise<T>,
): Promise<{ result: T; offered: vscode.QuickPickItem[][] }> {
  const w = vscode.window as unknown as Record<string, unknown>;
  const real = w.showQuickPick;
  const offered: vscode.QuickPickItem[][] = [];
  w.showQuickPick = async (items: readonly vscode.QuickPickItem[] | Thenable<readonly vscode.QuickPickItem[]>) => {
    const list = [...(await items)];
    offered.push(list);
    return pick(list);
  };
  try {
    return { result: await body(), offered };
  } finally {
    w.showQuickPick = real;
  }
}

/** The PNG the page last handed the host to save. */
async function exportedPng(panel: RealPanel, from: number): Promise<{ width: number; height: number; rgba: Uint8Array }> {
  const m = await waitUntil(() => panel.received.slice(from).find(isType("exportPng")), "the page's exportPng");
  const b64 = String(m.dataUrl).replace(/^data:image\/png;base64,/, "");
  return decodePng(Buffer.from(b64, "base64"));
}

suite("Commands, menus, keybindings and settings (#1062)", function () {
  this.timeout(60_000);

  teardown(async () => {
    await vscode.commands.executeCommand("workbench.action.closeAllEditors");
  });

  // --- The manifest -----------------------------------------------------

  test("every map command is contributed, under Fieldglass, and registered", async () => {
    await provider();
    const registered = await vscode.commands.getCommands(true);
    const contributed = manifest().contributes.commands;
    const ids = [
      ...PANEL_COMMANDS.map((c) => c.command),
      EXPORT_COMMAND,
      FieldglassEditorProvider.manageColorTablesCommand,
    ];
    for (const id of ids) {
      const entry = contributed.find((c) => c.command === id);
      assert.ok(entry, `${id} is not contributed`);
      assert.strictEqual(entry.category, "Fieldglass", id);
      assert.ok(registered.includes(id), `${id} is not registered`);
    }
    for (const c of PANEL_COMMANDS) {
      assert.strictEqual(contributed.find((e) => e.command === c.command)?.title, c.title, c.command);
    }
    // Every command the manifest contributes is registered, the existing
    // ones included.
    for (const c of contributed) assert.ok(registered.includes(c.command), `${c.command} is contributed but not registered`);
  });

  test("the map commands are offered in the palette only on a map, and Export and Compare in its title", () => {
    const menus = manifest().contributes.menus;
    for (const id of [...PANEL_COMMANDS.map((c) => c.command), EXPORT_COMMAND]) {
      assert.strictEqual(menus.commandPalette.find((m) => m.command === id)?.when, MAP_WHEN, id);
    }
    // Manage Color Tables… acts on no map, so the palette always offers it.
    assert.ok(!menus.commandPalette.some((m) => m.command === FieldglassEditorProvider.manageColorTablesCommand));
    const title = menus["editor/title"];
    assert.deepStrictEqual(title.map((m) => [m.command, m.when, m.group]), [
      [EXPORT_COMMAND, MAP_WHEN, "navigation@1"],
      ["fieldglass.compareWith", MAP_WHEN, "navigation@2"],
    ]);
    const commands = manifest().contributes.commands;
    for (const m of title) assert.ok(commands.find((c) => c.command === m.command)?.icon, `${m.command} has no icon for the title bar`);
  });

  test("Export… ships with no default keybinding", () => {
    // Owner decision, 2026-12-16: Ctrl+Alt+E is AltGr+E, which types the euro
    // sign on many layouts, and Ctrl+K E is VS Code's Focus Open Editors. The
    // user binds a key of their own to Fieldglass: Export… if they want one.
    const bindings = manifest().contributes.keybindings ?? [];
    assert.deepStrictEqual(bindings.filter((b) => b.command === EXPORT_COMMAND), [], "Export… has a default keybinding");
  });

  test("the Export menu offers every export command, and only those", () => {
    assert.deepStrictEqual(EXPORT_MENU.map((e) => e.command), [
      "fieldglass.exportImage",
      "fieldglass.exportCsv",
      "fieldglass.copyImage",
      "fieldglass.copyView",
      "fieldglass.saveView",
    ]);
    assert.deepStrictEqual(BACKGROUND_ITEMS.map((b) => b.background), [...EXPORT_BACKGROUNDS]);
  });

  test("the settings are the six the owner chose, with their defaults (#1062 question 2)", () => {
    const props = manifest().contributes.configuration.properties;
    assert.deepStrictEqual(Object.keys(props), Object.values(SETTING).map((s) => `fieldglass.${s}`));
    assert.strictEqual(props["fieldglass.colormap.default"].default, "viridis");
    assert.strictEqual(props["fieldglass.projection.default"].default, "source");
    for (const o of ["coastlines", "borders", "graticule"]) {
      assert.strictEqual(props[`fieldglass.overlays.${o}`].type, "boolean");
      assert.strictEqual(props[`fieldglass.overlays.${o}`].default, false);
    }
    assert.strictEqual(props["fieldglass.export.csvWarnSizeMB"].default, 50);
    assert.strictEqual(props["fieldglass.export.csvWarnSizeMB"].minimum, 0);
  });

  test("the colormap setting offers exactly the renderer's colormaps, its first as the default", async () => {
    await provider();
    // eslint-disable-next-line @typescript-eslint/no-require-imports
    const { loadNative } = require("../../native") as typeof import("../../native");
    const native = loadNative();
    assert.ok(native, "the addon loads");
    const names = native.colormaps().map((c) => c.name);
    const setting = manifest().contributes.configuration.properties["fieldglass.colormap.default"];
    assert.deepStrictEqual(setting.enum, names);
    assert.strictEqual(setting.default, names[0]);
  });

  test("the projection setting offers the source view and every map target the picker has", () => {
    const setting = manifest().contributes.configuration.properties["fieldglass.projection.default"];
    assert.deepStrictEqual(setting.enum, ["source", ...MAP_PROJECTIONS.map((t) => t.value)]);
    assert.deepStrictEqual([...PROJECTION_SETTING_VALUES], setting.enum);
  });

  test("HDF5 is offered at option priority, the catch-all says it is for any file, and no languages are claimed", () => {
    const editors = manifest().contributes.customEditors;
    const hdf5 = editors.find((e) => e.viewType === FieldglassEditorProvider.viewTypeHdf5);
    assert.ok(hdf5, "an HDF5 view type");
    assert.strictEqual(hdf5.priority, "option", "H5Web stays the default for .h5 (owner decision 3 on #1062)");
    assert.deepStrictEqual(hdf5.selector.map((s) => s.filenamePattern), ["*.h5", "*.hdf5", "*.he5"]);
    for (const e of editors) {
      if (e.priority === "option") continue;
      assert.ok(!e.selector.some((s) => /\.(h5|hdf5|he5)$/i.test(s.filenamePattern)), `${e.viewType} claims HDF5 by default`);
    }
    assert.strictEqual(editors.find((e) => e.viewType === FieldglassEditorProvider.viewTypeAny)?.displayName, "Fieldglass Viewer (any file)");
    assert.strictEqual(manifest().contributes.languages, undefined, "binary formats are not languages");
  });

  test("Open in Fieldglass is offered on every file name Fieldglass reads, and opens each with its view type", () => {
    const entry = manifest().contributes.menus["explorer/context"].find((m) => m.command === FieldglassEditorProvider.openInFieldglassCommand);
    assert.ok(entry?.when);
    // The clause's extension pattern, as the manifest spells it.
    const pattern = /^\.(grb|grib|grib1|grb1|grb2|grib2|nc|nc4|netcdf|tiff?|h5|hdf5|he5|bufr|bfr)$/i;
    assert.ok(entry.when.startsWith(`!explorerResourceIsFolder && resourceExtname =~ /${pattern.source}/i || `), entry.when);
    const names: Array<[string, string | undefined]> = [
      ["a.grb", FieldglassEditorProvider.viewType],
      ["a.GRIB2", FieldglassEditorProvider.viewType],
      ["a.grib1", FieldglassEditorProvider.viewType],
      ["a.nc", FieldglassEditorProvider.viewType],
      ["a.nc4", FieldglassEditorProvider.viewType],
      ["a.netcdf", FieldglassEditorProvider.viewType],
      ["a.zarr.zip", FieldglassEditorProvider.viewType],
      ["a.tif", FieldglassEditorProvider.viewTypeTiff],
      ["a.TIFF", FieldglassEditorProvider.viewTypeTiff],
      ["a.h5", FieldglassEditorProvider.viewTypeHdf5],
      ["a.hdf5", FieldglassEditorProvider.viewTypeHdf5],
      ["a.he5", FieldglassEditorProvider.viewTypeHdf5],
      ["a.bufr", FieldglassEditorProvider.viewType],
      ["a.BFR", FieldglassEditorProvider.viewType],
      ["a.txt", undefined],
      ["a.zip", undefined],
      ["a.nc.bak", undefined],
    ];
    for (const [name, viewType] of names) {
      assert.strictEqual(openWithViewType(vscode.Uri.file(`/data/${name}`)), viewType, name);
      const dot = name.indexOf(".");
      const extname = name.slice(name.lastIndexOf("."));
      // The menu takes a name by its extension, and a zipped store by its
      // whole name.
      const offered = pattern.test(extname) || /\.zarr\.zip$/i.test(name.slice(dot));
      assert.strictEqual(offered, viewType !== undefined, `${name}: the menu and the handler disagree`);
    }
    assert.ok(entry.when.includes("resourceFilename =~ /\\.zarr\\.zip$/i"), entry.when);
  });

  test("Open Zarr Store is offered on a folder the workspace search found to be a store, whatever its name", () => {
    const entry = manifest().contributes.menus["explorer/context"].find((m) => m.command === FieldglassEditorProvider.openStoreCommand);
    assert.ok(entry?.when);
    assert.ok(entry.when.includes("resourcePath in fieldglass.zarrStoreFolders"), entry.when);
    for (const event of ["workspaceContains:**/zarr.json", "workspaceContains:**/.zgroup", "workspaceContains:**/.zarray"]) {
      assert.ok(manifest().activationEvents.includes(event), event);
    }
    // The folders listed are the stores holding the metadata, once each, as
    // `resourcePath` names them; a store's own groups and arrays are not.
    // Real v2 and v3 stores, each a group with arrays inside it, as the
    // workspace search finds their metadata files.
    const fixtures = path.join(path.dirname(extensionPath()), "crates", "fieldglass-zarr", "tests", "fixtures", "windows");
    const metadata = (dir: string): vscode.Uri[] =>
      fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) =>
        e.isDirectory()
          ? metadata(path.join(dir, e.name))
          : ["zarr.json", ".zgroup", ".zarray"].includes(e.name)
            ? [vscode.Uri.file(path.join(dir, e.name))]
            : [],
      );
    const v2 = path.join(fixtures, "window_v2");
    const v3 = path.join(fixtures, "window_sharded_v3");
    const found = [...metadata(v2), ...metadata(v3)];
    assert.ok(found.filter((u) => u.fsPath.startsWith(v2 + path.sep)).length > 2, "the v2 store has arrays inside it");
    assert.ok(found.filter((u) => u.fsPath.startsWith(v3 + path.sep)).length > 2, "the v3 store has arrays inside it");
    assert.deepStrictEqual(zarrStoreFolderPaths(found).sort(), [v3, v2].sort());
    // A sibling whose name starts with a store's is not inside it, and a
    // remote store is named by its path.
    const root = path.join(os.tmpdir(), "stores");
    assert.deepStrictEqual(
      zarrStoreFolderPaths([
        vscode.Uri.file(path.join(root, "a", "zarr.json")),
        vscode.Uri.file(path.join(root, "a", "t", "zarr.json")),
        vscode.Uri.file(path.join(root, "a-b", ".zgroup")),
        vscode.Uri.from({ scheme: "vscode-remote", authority: "ssh-remote+h", path: "/srv/c.zarr/zarr.json" }),
        vscode.Uri.from({ scheme: "vscode-remote", authority: "ssh-remote+h", path: "/srv/c.zarr/g/.zarray" }),
      ]),
      [path.join(root, "a"), path.join(root, "a-b"), "/srv/c.zarr"],
    );
  });

  test("the search for stores skips what the user's searches skip, and keeps only the latest result", async () => {
    // VS Code's own default excludes `node_modules` from searches.
    const exclude = searchExcludeGlob();
    const excluded = (exclude ?? "").replace(/^\{|\}$/g, "").split(",");
    assert.ok(excluded.includes("**/node_modules") && excluded.includes("**/node_modules/**"), String(exclude));
    // A slow search started first, and a quick one started after it: the
    // slow one is canceled, and its result, arriving last, is dropped.
    const latest = new LatestSearch<string[]>();
    const applied: string[][] = [];
    let finishSlow: (r: string[]) => void = () => undefined;
    let slowToken: vscode.CancellationToken | undefined;
    const slow = latest.run(
      (token) => {
        slowToken = token;
        return new Promise<string[]>((r) => (finishSlow = r));
      },
      (r) => void applied.push(r),
      [],
    );
    await latest.run(async () => ["/new"], (r) => void applied.push(r), []);
    assert.strictEqual(slowToken?.isCancellationRequested, true, "the older search is canceled");
    finishSlow(["/old"]);
    await slow;
    assert.deepStrictEqual(applied, [["/new"]]);
    latest.dispose();
  });

  test("Open in Fieldglass opens a GRIB and an HDF5 file from the Explorer, each in its own view type", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1062-"));
    try {
      const grib = path.join(dir, "a.grib2");
      const h5 = path.join(dir, "b.h5");
      fs.copyFileSync(fixture("regular_latlon_surface.grib2"), grib);
      fs.copyFileSync(fixture("hdf5_scale_offset_listing.h5"), h5);
      const uris = [vscode.Uri.file(grib), vscode.Uri.file(h5)];
      await provider();
      await vscode.commands.executeCommand(FieldglassEditorProvider.openInFieldglassCommand, uris[0], uris);
      const opened = () =>
        vscode.window.tabGroups.all
          .flatMap((g) => g.tabs)
          .map((t) => t.input)
          .filter((i): i is vscode.TabInputCustom => i instanceof vscode.TabInputCustom)
          .map((i) => [path.basename(i.uri.fsPath), i.viewType])
          .sort();
      const got = await waitUntil(() => (opened().length >= 2 ? opened() : undefined), "both files open");
      assert.deepStrictEqual(got, [
        ["a.grib2", FieldglassEditorProvider.viewType],
        ["b.h5", FieldglassEditorProvider.viewTypeHdf5],
      ]);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  // --- Every button has a command --------------------------------------

  test("every button a map page writes has a command", async () => {
    const pages = [
      await openMap(fixture("regular_latlon_surface.grib2")),
      await openMap(fixture("ersst_v5_187001_cdf1.nc")),
    ];
    const covered = new Set(PANEL_COMMANDS.flatMap((c) => c.buttons));
    const seen = new Set<string>();
    for (const page of pages) {
      for (const tag of page.html().match(/<button\b[^>]*>/g) ?? []) {
        const id = /\bid="([^"]+)"/.exec(tag);
        const cls = /\bclass="([^"]+)"/.exec(tag);
        const names = [id ? id[1] : null, ...(cls ? cls[1].split(/\s+/).map((c) => "." + c) : [])].filter((n): n is string => !!n);
        assert.ok(names.length > 0, `a button with no id or class: ${tag}`);
        seen.add(names.join(" "));
        assert.ok(names.some((n) => covered.has(n)), `no command for the button ${tag}`);
      }
    }
    // The pages wrote the buttons the commands name, so the check above
    // looked at something.
    for (const b of ["export-png", "export-csv", "zoom-reset", "drawer-toggle", "inventory-toggle", "open-new-panel", "anim-play", "cancel-work"]) {
      assert.ok([...seen].some((s) => s.split(" ").includes(b)), `${b} was not on either page`);
    }
    for (const page of pages) page.dispose();
  });

  // --- Commands run on the active map -----------------------------------

  test("a map command with no map open says so and does nothing", async () => {
    await provider();
    await vscode.commands.executeCommand("workbench.action.closeAllEditors");
    const { result, info } = await recordingToasts(() => vscode.commands.executeCommand<boolean>("fieldglass.resetView"));
    assert.strictEqual(result, false);
    assert.deepStrictEqual(info, [noMapText("Reset View")]);
  });

  test("Toggle Controls puts the drawer away and brings it back, as its button does", async () => {
    const panel = await openMap(fixture("regular_latlon_surface.grib2"));
    const drawerOpen = async () => ((await panel.saved()) as { page?: { drawer?: { open?: boolean } } })?.page?.drawer?.open;
    assert.notStrictEqual(await drawerOpen(), false, "the drawer starts open");
    assert.strictEqual(await vscode.commands.executeCommand("fieldglass.toggleControls"), true);
    assert.strictEqual(await pollAsync(async () => ((await drawerOpen()) === false ? true : undefined), "the drawer put away"), true);
    assert.strictEqual(await vscode.commands.executeCommand("fieldglass.toggleControls"), true);
    assert.strictEqual(await pollAsync(async () => ((await drawerOpen()) === true ? true : undefined), "the drawer back"), true);
    panel.dispose();
  });

  test("a command whose control this field doesn't have says why, and the page does nothing", async () => {
    // A GRIB map has no animation.
    const panel = await openMap(fixture("regular_latlon_surface.grib2"));
    const from = panel.received.length;
    const { result, info } = await recordingToasts(() => vscode.commands.executeCommand<boolean>("fieldglass.animationPlayPause"));
    assert.strictEqual(result, false);
    assert.deepStrictEqual(info, [`Fieldglass: ${NO_ANIMATION}`]);
    const asked = panel.received.slice(from).filter((m: Msg) => m && m.type !== "commandDone");
    assert.deepStrictEqual(asked, [], "the page asked for nothing");
    // Nothing is being drawn, so Cancel, which is put away, says so.
    const cancel = await recordingToasts(() => vscode.commands.executeCommand<boolean>("fieldglass.cancelDrawing"));
    assert.strictEqual(cancel.result, false);
    assert.deepStrictEqual(cancel.info, ["Fieldglass: Nothing is being drawn now."]);
    panel.dispose();
  });

  test("an animation command on a variable with one step says there is no animation", async () => {
    // ERSST holds one month at one level, so its Animate row is put away.
    const panel = await openMap(fixture("ersst_v5_187001_cdf1.nc"));
    // The editor opens drawing its first variable (#2293). sst is picked
    // from Render Variable…, which draws it unless it is drawn already.
    const from = panel.sent.length;
    const asked = panel.received.length;
    await pickingWith(
      (items) => items.find((i) => i.label === "sst"),
      () => vscode.commands.executeCommand<boolean>("fieldglass.renderVariable"),
    );
    if (panel.received.slice(asked).some(isType("rerenderRequest"))) await panel.waitSent(isType("gridReady"), from, "sst drawn");
    assert.strictEqual((await panel.drive([])).sliceVariable, "sst");
    const { result, info } = await recordingToasts(() => vscode.commands.executeCommand<boolean>("fieldglass.animationForward"));
    assert.strictEqual(result, false);
    assert.deepStrictEqual(info, [`Fieldglass: ${NO_ANIMATION}`]);
    panel.dispose();
  });

  test("Export Image… exports on the background picked: theme, white, or transparent", async () => {
    const panel = await openMap(fixture("regular_latlon_surface.grib2"));
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1062-png-"));
    const w = vscode.window as unknown as Record<string, unknown>;
    const realSave = w.showSaveDialog;
    w.showSaveDialog = () => Promise.resolve(vscode.Uri.file(path.join(dir, "out.png")));
    try {
      const corners: Record<string, number[]> = {};
      const haloed: Record<string, number> = {};
      for (const background of ["theme", "white", "transparent"]) {
        const from = panel.received.length;
        const { result } = await recordingToasts(() =>
          pickingWith(
            (items) => items.find((i) => i.label.toLowerCase() === background),
            () => vscode.commands.executeCommand<boolean>("fieldglass.exportImage"),
          ),
        );
        assert.strictEqual(result.result, true, background);
        assert.strictEqual(result.offered.length, 1, "one pick: the background");
        assert.deepStrictEqual(result.offered[0].map((i) => i.label), ["Theme", "White", "Transparent"]);
        const png = await exportedPng(panel, from);
        // The page's margin, top left.
        corners[background] = Array.from(png.rgba.subarray(0, 4));
        // Opaque near-white pixels in the title's band: the white page, or
        // on a transparent PNG the ring round the title's letters.
        let white = 0;
        for (let y = 14; y < 34; y++) {
          for (let x = 14; x < Math.min(png.width, 200); x++) {
            const i = (y * png.width + x) * 4;
            if (png.rgba[i + 3] === 255 && png.rgba[i] > 240 && png.rgba[i + 1] > 240 && png.rgba[i + 2] > 240) white++;
          }
        }
        haloed[background] = white;
        await waitUntil(() => panel.sent.slice(0).reverse().find(isType("exportPngDone")), "the export's outcome");
      }
      assert.deepStrictEqual(corners.theme, [255, 255, 255, 255], "theme: a white page, as before");
      assert.deepStrictEqual(corners.white, [255, 255, 255, 255]);
      assert.strictEqual(corners.transparent[3], 0, "transparent: nothing behind the page");
      assert.ok(haloed.transparent > 0, "the title is ringed in white on a transparent PNG");
    } finally {
      w.showSaveDialog = realSave;
      fs.rmSync(dir, { recursive: true, force: true });
      panel.dispose();
    }
  });

  test("Export… offers the exports, and runs the one picked", async () => {
    const panel = await openMap(fixture("regular_latlon_surface.grib2"));
    const from = panel.received.length;
    const { result, offered } = await pickingWith(
      (items) => items.find((i) => i.label === "Copy View as JSON"),
      () => vscode.commands.executeCommand<boolean>(EXPORT_COMMAND),
    );
    assert.strictEqual(result, true);
    assert.deepStrictEqual(offered[0].map((i) => i.label), EXPORT_MENU.map((e) => e.label));
    await waitUntil(() => panel.received.slice(from).find(isType("copyView")), "the page's copyView");
    panel.dispose();
  });

  test("Copy Value at Probe copies the reading under the last click, and before one says to click", async () => {
    const panel = await openMap(fixture("regular_latlon_surface.grib2"));
    const before = await recordingToasts(() => vscode.commands.executeCommand<boolean>("fieldglass.copyProbeValue"));
    assert.strictEqual(before.result, false);
    assert.deepStrictEqual(before.info, ["Fieldglass: Click a point on the map first. Copy Value at Probe copies the value read there."]);
    const from = panel.sent.length;
    await panel.probe();
    await panel.waitSent(isType("probeResult"), from, "the probe");
    const state = await pollAsync(async () => {
      const s = await panel.drive([]);
      return s.probe ? s : undefined;
    }, "the readout");
    panel.takeFocus();
    assert.strictEqual(await vscode.commands.executeCommand("fieldglass.copyProbeValue"), true);
    assert.strictEqual(await vscode.env.clipboard.readText(), state.probe);
    panel.dispose();
  });

  test("Render Variable… offers the file's fields, and draws the one picked", async () => {
    const panel = await openMap(fixture("ersst_v5_187001_cdf1.nc"));
    const from = panel.received.length;
    const { result, offered } = await pickingWith(
      (items) => items.find((i) => i.label === "ssta"),
      () => vscode.commands.executeCommand<boolean>("fieldglass.renderVariable"),
    );
    assert.strictEqual(result, true);
    const labels = offered[0].map((i) => i.label);
    assert.ok(labels.includes("sst") && labels.includes("ssta"), labels.join(", "));
    const asked = await waitUntil(
      () => panel.received.slice(from).find((m: Msg) => m && m.type === "rerenderRequest" && m.slice),
      "a render of the variable picked",
    );
    const state = await panel.drive([]);
    assert.strictEqual(state.sliceVariable, "ssta");
    assert.ok(asked.slice, "the render names its slice");
    panel.dispose();
  });

  test("Compare With… opens the drawer on Compare and puts the focus on its first control", async () => {
    const panel = await openMap(fixture("ersst_v5_187001_cdf1.nc"));
    // A file of two variables opens drawing its first (#2293); sst is drawn
    // from Render Variable… unless it is that one.
    const from = panel.sent.length;
    const asked = panel.received.length;
    await pickingWith(
      (items) => items.find((i) => i.label === "sst"),
      () => vscode.commands.executeCommand<boolean>("fieldglass.renderVariable"),
    );
    if (panel.received.slice(asked).some(isType("rerenderRequest"))) await panel.waitSent(isType("gridReady"), from, "sst drawn");
    await vscode.commands.executeCommand("fieldglass.toggleControls");
    // Another map an earlier test left open is offered too (#1070); this
    // field's own Compare is the one asked for.
    const own = await pickingWith(
      (items) => items.find((i) => i.label === OWN_FIELDS),
      () => vscode.commands.executeCommand("fieldglass.compareWith"),
    );
    assert.strictEqual(own.result, true);
    await focusOnCompare(panel);
    // The command's focus shows its ring even after a click in the page
    // (#2678): a test can't click, so it holds that the page asked for it.
    const onCompare = (await panel.drive([])).focusCalls.filter((c) => c.id === "compare-op");
    assert.ok(onCompare.length > 0 && onCompare.every((c) => c.focusVisible), `Compare's focus asked for the ring: ${JSON.stringify(onCompare)}`);
    const saved = (await panel.saved()) as { page?: { drawer?: { open?: boolean } } };
    assert.strictEqual(saved.page?.drawer?.open, true, "the drawer is open again");
    panel.dispose();
  });

  test("Compare With… keeps the focus on Compare when the page gets the focus after it moved it (#2295)", async () => {
    const panel = await openMap(fixture("ersst_v5_187001_cdf1.nc"));
    // sst is the file's first variable, so the editor draws it on open (#2293).
    await panel.waitSent(isType("gridReady"), 0, "sst drawn");
    const compare = () =>
      pickingWith(
        (items) => items.find((i) => i.label === OWN_FIELDS),
        () => vscode.commands.executeCommand("fieldglass.compareWith"),
      );
    // The Panel this opens is closed again after, as the suites that
    // measure the panel's layout need the editor's full height.
    try {
      assert.strictEqual((await compare()).result, true);
      await focusOnCompare(panel);
      // The reveal the command makes to give the page the focus can land
      // after the page has moved it, and VS Code can then drop the page's
      // focus to its body. Here the focus comes back from the Panel late
      // on purpose, through VS Code.
      await focusAway(panel);
      await focusOnCompare(panel, "once VS Code gives the page the focus back");
      // And when the page takes it back itself.
      await focusAway(panel);
      let state = await pageTakesFocus(panel);
      assert.ok(state.focused?.startsWith("select#compare-op"), `the page taking the focus back: ${state.focused}`);
      // The focus the user moves is the one that comes back.
      await panel.drive([{ id: "drawer-toggle", focus: true }]);
      await focusAway(panel);
      state = await pageTakesFocus(panel);
      assert.ok(state.focused?.startsWith("button#drawer-toggle"), `focused after the user moved it: ${state.focused}`);
      // A press on the map leaves nothing to come back to.
      assert.strictEqual((await compare()).result, true);
      await focusOnCompare(panel, "after the command again");
      await panel.probe();
      await focusAway(panel);
      state = await pageTakesFocus(panel);
      assert.ok(!state.focused?.startsWith("select#compare-op"), `focused after a press on the map: ${state.focused}`);
      // Nor does a control put away since: the drawer closed and opened
      // again by Toggle Controls.
      assert.strictEqual((await compare()).result, true);
      await focusOnCompare(panel, "after the command a third time");
      assert.strictEqual(await vscode.commands.executeCommand("fieldglass.toggleControls"), true);
      assert.strictEqual(await vscode.commands.executeCommand("fieldglass.toggleControls"), true);
      await focusAway(panel);
      state = await pageTakesFocus(panel);
      assert.ok(!state.focused?.startsWith("select#compare-op"), `focused after the drawer was put away: ${state.focused}`);
      // Or put away while the page was without the focus, and back before
      // the next time it has gone: the page's own button, pressed by a
      // script, moves no focus.
      assert.strictEqual((await compare()).result, true);
      await focusOnCompare(panel, "after the command a fourth time");
      assert.strictEqual(await vscode.commands.executeCommand("fieldglass.toggleControls"), true);
      await focusAway(panel);
      await pageTakesFocus(panel);
      await panel.drive([{ id: "drawer-toggle", click: true }]);
      await focusAway(panel);
      state = await pageTakesFocus(panel);
      assert.ok(!state.focused?.startsWith("select#compare-op"), `focused after the drawer came back: ${state.focused}`);
    } finally {
      await vscode.commands.executeCommand("workbench.action.closePanel");
      panel.dispose();
    }
  });

  // Copy Image needs the page to have the focus, which the display gives
  // or doesn't: Xvfb without a window manager never does, and with one it
  // can come late (#2343). So what the copy does with the focus is checked
  // against the page's stand-in clipboard and focus, and one check uses the
  // real clipboard once the page reports that it has the focus.

  test("Copy Image to Clipboard puts the PNG on the clipboard and leaves the focus on the control that had it (#2295)", async () => {
    // The command reveals the map to give its page the focus, and VS Code
    // can drop the page's focus to its body as that lands, though the page
    // had the focus already.
    const panel = await openMap(fixture("regular_latlon_surface.grib2"));
    await panel.drive([{ id: "drawer-toggle", focus: true }]);
    await focusOn(panel, "button#drawer-toggle", "the focus on the drawer's button before the copy");
    assert.strictEqual(await vscode.commands.executeCommand("fieldglass.copyImage"), true);
    const copied = await copyOutcome(panel);
    assert.strictEqual(copied.exportStatus, "Copied the image.");
    assert.strictEqual(copied.exportStatusFailed, false);
    assert.ok((copied.copiedImageBytes ?? 0) > 0, "a PNG was put on the clipboard");
    await focusOn(panel, "button#drawer-toggle", "the focus on the drawer's button after the copy");
    panel.dispose();
  });

  test("Copy Image copies at once when the page has the focus", async () => {
    const panel = await openMap(fixture("regular_latlon_surface.grib2"));
    await panel.clipboard({ op: "install", focused: true });
    assert.strictEqual(await vscode.commands.executeCommand("fieldglass.copyImage"), true);
    const copied = await copyOutcome(panel);
    assert.strictEqual(copied.exportStatus, "Copied the image.");
    assert.strictEqual(copied.exportStatusFailed, false);
    const { writes } = await panel.clipboard({ op: "record" });
    assert.strictEqual(writes.length, 1, "one write");
    assert.deepStrictEqual(writes[0].types, ["image/png"]);
    assert.strictEqual(writes[0].focused, true);
    assert.ok(writes[0].bytes && writes[0].bytes > 0, "a PNG was written");
    assert.strictEqual(copied.copiedImageBytes, writes[0].bytes, "the size the page reports is the PNG's");
    panel.dispose();
  });

  test("Copy Image waits for the focus, and copies once it comes", async () => {
    const panel = await openMap(fixture("regular_latlon_surface.grib2"));
    await panel.clipboard({ op: "install", focused: false });
    // The page has started the copy, and its wait, by the time it answers
    // the command. The focus is given at once, well inside the wait, with
    // no clock in the test to fall behind on a loaded machine.
    assert.strictEqual(await vscode.commands.executeCommand("fieldglass.copyImage"), true);
    const before = await panel.clipboard({ op: "focus" });
    // The record is read as the focus is given, before the page can act on it.
    assert.deepStrictEqual(before.writes, [], "no write before the focus comes");
    const copied = await copyOutcome(panel);
    assert.strictEqual(copied.exportStatus, "Copied the image.");
    const { writes, focusedAt } = await panel.clipboard({ op: "record" });
    assert.strictEqual(writes.length, 1, "one write");
    assert.strictEqual(writes[0].focused, true);
    assert.ok(writes[0].at >= focusedAt[0], `written once the focus came: ${writes[0].at} ms, focus at ${focusedAt[0]} ms`);
    panel.dispose();
  });

  test("Copy Image says the panel didn't have the focus when it never comes", async () => {
    const panel = await openMap(fixture("regular_latlon_surface.grib2"));
    await panel.clipboard({ op: "install", focused: false });
    assert.strictEqual(await vscode.commands.executeCommand("fieldglass.copyImage"), true);
    // Tried once at the end of the wait. That wait has run out, so the
    // focus given as soon as the try is seen is not waited for, and the
    // refusal is not tried again.
    const { writes } = await pollAsync(async () => {
      const r = await panel.clipboard({ op: "record" });
      return r.writes.length > 0 ? r : undefined;
    }, "the copy's try");
    assert.ok(writes[0].at >= COPY_FOCUS_WAIT_MS, `tried at the end of the wait: ${writes[0].at} ms`);
    await panel.clipboard({ op: "focus" });
    const refused = await copyOutcome(panel);
    assert.strictEqual(refused.exportStatus, FOCUS_REFUSAL);
    assert.strictEqual(refused.exportStatusFailed, true);
    assert.strictEqual(refused.copiedImageBytes, null, "nothing copied");
    await panel.pageTimer(300);
    assert.strictEqual((await panel.clipboard({ op: "record" })).writes.length, 1, "not tried again once the focus came");
    panel.dispose();
  });

  test("Copy Image tries once more when the write is refused as the page loses the focus, and it comes back", async () => {
    // As VS Code can drop the page's focus as the command's reveal lands.
    const panel = await openMap(fixture("regular_latlon_surface.grib2"));
    await panel.clipboard({ op: "install", focused: true, blurOnWrite: 1, refocusMs: 200 });
    assert.strictEqual(await vscode.commands.executeCommand("fieldglass.copyImage"), true);
    const copied = await copyOutcome(panel);
    assert.strictEqual(copied.exportStatus, "Copied the image.");
    assert.strictEqual(copied.exportStatusFailed, false);
    const { writes, focusedAt } = await panel.clipboard({ op: "record" });
    assert.deepStrictEqual(writes.map((w) => w.focused), [false, true], "refused, then written");
    assert.ok(writes[1].at >= focusedAt[0], `tried again once the focus came back: ${writes[1].at} ms, focus at ${focusedAt[0]} ms`);
    panel.dispose();
  });

  test("Copy Image tries once more only once, and not when the focus doesn't come back", async () => {
    const panel = await openMap(fixture("regular_latlon_surface.grib2"));
    // Refused twice, the focus back after each: tried twice, then the
    // refusal says why.
    await panel.clipboard({ op: "install", focused: true, blurOnWrite: 2, refocusMs: 200 });
    assert.strictEqual(await vscode.commands.executeCommand("fieldglass.copyImage"), true);
    let refused = await copyOutcome(panel);
    assert.strictEqual(refused.exportStatus, FOCUS_REFUSAL);
    assert.strictEqual(refused.exportStatusFailed, true);
    let record = await panel.clipboard({ op: "record" });
    assert.strictEqual(record.writes.length, 2, "tried twice, not more");
    panel.dispose();

    // The focus not back within the wait: tried once.
    const again = await openMap(fixture("regular_latlon_surface.grib2"));
    await again.clipboard({ op: "install", focused: true, blurOnWrite: 1 });
    assert.strictEqual(await vscode.commands.executeCommand("fieldglass.copyImage"), true);
    refused = await copyOutcome(again);
    assert.strictEqual(refused.exportStatus, FOCUS_REFUSAL);
    record = await again.clipboard({ op: "record" });
    assert.strictEqual(record.writes.length, 1, "tried once");
    again.dispose();
  });

  test("Copy Image refused for another reason says it, and doesn't try again", async () => {
    const panel = await openMap(fixture("regular_latlon_surface.grib2"));
    await panel.clipboard({ op: "install", focused: true, error: "The clipboard is busy." });
    assert.strictEqual(await vscode.commands.executeCommand("fieldglass.copyImage"), true);
    const refused = await copyOutcome(panel);
    assert.strictEqual(refused.exportStatus, "Image not copied: The clipboard is busy.");
    assert.strictEqual(refused.exportStatusFailed, true);
    assert.strictEqual((await panel.clipboard({ op: "record" })).writes.length, 1, "tried once");
    panel.dispose();
  });

  // --- Settings ---------------------------------------------------------

  test("an answer is taken only from the panel asked, and a panel closed while it runs one says nothing", async () => {
    // Two stand-in panels: the runner asks the active one, and the other
    // answering with the same id is not taken for it.
    type Listener = (m: unknown) => void;
    const fake = (active: boolean) => {
      const heard: Listener[] = [];
      const disposed: (() => void)[] = [];
      const posted: Msg[] = [];
      const panel = {
        active,
        viewColumn: vscode.ViewColumn.One,
        reveal: () => undefined,
        onDidDispose: (f: () => void) => (disposed.push(f), { dispose: () => undefined }),
        onDidChangeViewState: () => ({ dispose: () => undefined }),
        webview: {
          postMessage: async (m: Msg) => (posted.push(m), true),
          onDidReceiveMessage: (f: Listener) => (heard.push(f), { dispose: () => undefined }),
        },
      };
      return { panel: panel as unknown as vscode.WebviewPanel, posted, say: (m: unknown) => heard.forEach((f) => f(m)), close: () => disposed.forEach((f) => f()) };
    };
    const a = fake(true);
    const b = fake(false);
    const runner = new PanelCommandRunner(() => [a.panel, b.panel]);
    runner.listen(a.panel);
    runner.listen(b.panel);
    const asked = runner.ask("Reset View", "resetView");
    await waitUntil(() => a.posted.length === 1, "the active panel was asked");
    assert.strictEqual(b.posted.length, 0, "the other panel was not asked");
    const id = a.posted[0].id;
    b.say({ type: "commandDone", id, refused: "not mine" });
    a.say({ type: "commandDone", id, text: "done" });
    assert.deepStrictEqual(await asked, { refused: undefined, text: "done", fields: undefined });

    const { result, warnings } = await recordingToasts(async () => {
      const pending = runner.ask("Reset View", "resetView");
      await waitUntil(() => a.posted.length === 2, "asked again");
      a.close();
      return pending;
    });
    // Closed by the user while it ran: nothing to say.
    assert.strictEqual(result, undefined);
    assert.deepStrictEqual(warnings, []);
  });

  suite("settings", () => {
    const config = () => vscode.workspace.getConfiguration("fieldglass");
    teardown(async () => {
      for (const s of Object.values(SETTING)) await config().update(s, undefined, vscode.ConfigurationTarget.Global);
      forgetReportedSettings();
    });

    test("a new map starts on the default projection and overlays the settings name", async () => {
      await config().update(SETTING.projection, "robinson", vscode.ConfigurationTarget.Global);
      await config().update(SETTING.coastlines, true, vscode.ConfigurationTarget.Global);
      await config().update(SETTING.graticule, true, vscode.ConfigurationTarget.Global);
      const panel = await openMap(fixture("regular_latlon_surface.grib2"));
      const ready = panel.received.find(isType("ready"));
      assert.strictEqual(ready.projection, "robinson", "the first render asks for the setting's projection");
      const state = await panel.drive([]);
      assert.strictEqual(state.projection, "robinson");
      assert.strictEqual(state.coastlines, true);
      assert.strictEqual(state.graticule, true);
      const overlay = await waitUntil(() => panel.received.find(isType("overlayRequest")), "the overlays asked for");
      assert.strictEqual(overlay.coastlines, true);
      assert.strictEqual(overlay.borders, false);
      assert.strictEqual(overlay.graticule, true);
      panel.dispose();
    });

    test("with every setting at its default, a new map starts as it always has", async () => {
      const panel = await openMap(fixture("regular_latlon_surface.grib2"));
      const ready = panel.received.find(isType("ready"));
      assert.strictEqual(ready.projection, "source");
      const state = await panel.drive([]);
      assert.strictEqual(state.coastlines, false);
      assert.strictEqual(state.graticule, false);
      const first = panel.sent.find(isType("gridReady"));
      assert.strictEqual(first.options.colormap, undefined, "drawn in the renderer's own default, named by nobody");
      panel.dispose();
    });

    test("a new map is drawn in the default colormap, and the picker shows it", async () => {
      await config().update(SETTING.colormap, "plasma", vscode.ConfigurationTarget.Global);
      const panel = await openMap(fixture("regular_latlon_surface.grib2"));
      const first = await panel.waitSent(isType("gridReady"), 0, "the map");
      assert.strictEqual(first.options.colormap, "plasma");
      const controls = await panel.controls();
      assert.strictEqual(controls["picker-colormap"], "plasma");
      panel.dispose();
    });

    test("a field's own colormap and the user's pick win over the setting", () => {
      const opts = (o: object): RenderOptions => ({ projection: "source", resampling: "nearest", ...o }) as RenderOptions;
      assert.deepStrictEqual(withSettingColormap(opts({ colormap: "balance" }), "plasma"), opts({ colormap: "balance" }));
      assert.deepStrictEqual(withSettingColormap(opts({ colormapTable: [1] }), "plasma"), opts({ colormapTable: [1] }));
      assert.deepStrictEqual(withSettingColormap(opts({}), "plasma"), opts({ colormap: "plasma" }));
      assert.deepStrictEqual(withSettingColormap(opts({}), undefined), opts({}));
    });

    test("a value the setting doesn't take is reported once, and the default used", async () => {
      await config().update(SETTING.projection, "lambert", vscode.ConfigurationTarget.Global);
      await config().update(SETTING.csvWarnSizeMB, -3, vscode.ConfigurationTarget.Global);
      const { result, warnings } = await recordingToasts(async () => [mapDefaults(), mapDefaults(), csvWarnBytes()] as const);
      assert.strictEqual(result[0].projection, "source");
      assert.strictEqual(result[2], 50 * 1024 * 1024);
      assert.deepStrictEqual(warnings, [
        'Fieldglass: the setting fieldglass.projection.default is "lambert", which isn\'t a value it takes. Using "source" instead.',
        "Fieldglass: the setting fieldglass.export.csvWarnSizeMB is -3, which isn't a value it takes. Using 50 instead.",
      ]);
    });

    test("the CSV question comes above the size set, and 0 asks every time", async () => {
      await config().update(SETTING.csvWarnSizeMB, 0, vscode.ConfigurationTarget.Global);
      assert.strictEqual(csvWarnBytes(), 0);
      await config().update(SETTING.csvWarnSizeMB, 2.5, vscode.ConfigurationTarget.Global);
      assert.strictEqual(csvWarnBytes(), 2.5 * 1024 * 1024);
      assert.strictEqual(csvSizeText(1000), "under 1 MB");
      assert.strictEqual(csvSizeText(60 * 1024 * 1024), "about 60 MB");
    });
  });

  // --- Manage Color Tables… ---------------------------------------------

  test("Manage Color Tables… deletes the tables picked, once confirmed", async () => {
    const p = await provider();
    const table = (name: string) => ({ name: `imported:${name}`, label: name, stops: ["#000000", "#ffffff"], table: new Array(768).fill(0) });
    await saveImportedColorTable(table("one-1062"));
    await saveImportedColorTable(table("two-1062"));
    try {
      const { result } = await recordingToasts(
        () => pickingWith((items) => items.filter((i) => i.label === "one-1062"), () => p.manageColorTables()),
        (_m, buttons) => (buttons.includes("Delete") ? "Delete" : undefined),
      );
      assert.strictEqual(result.result, 1);
      const left = importedColorTables().map((t) => t.label);
      assert.ok(!left.includes("one-1062") && left.includes("two-1062"), left.join(", "));
      // Not confirmed, nothing goes.
      const kept = await recordingToasts(() => pickingWith((items) => items, () => p.manageColorTables()));
      assert.strictEqual(kept.result.result, 0);
      assert.ok(importedColorTables().some((t) => t.label === "two-1062"));
    } finally {
      await recordingToasts(
        () => pickingWith((items) => items.filter((i) => /-1062$/.test(i.label)), () => p.manageColorTables()),
        (_m, buttons) => (buttons.includes("Delete") ? "Delete" : undefined),
      );
    }
    assert.ok(!importedColorTables().some((t) => /-1062$/.test(t.label)));
  });
});

/** Give the map the focus back from elsewhere in the window, as the
 *  keyboard does (View: Focus Active Editor Group), and again each second
 *  the page is still without it: asked again sooner, VS Code can drop the
 *  focus it is giving. The suite closes every editor after each test, so
 *  the active group holds only the map. */
const focusMap = (() => {
  let last = 0;
  return async (): Promise<void> => {
    if (Date.now() - last < 1000) return;
    last = Date.now();
    await vscode.commands.executeCommand("workbench.action.focusActiveEditorGroup");
  };
})();

/** Wait until `panel`'s page has the focus on the element `want` (its
 *  `tag#id` at the start of the driver's description), giving the page the
 *  focus back whenever something else in the window has taken it. */
async function focusOn(panel: RealPanel, want: string, what: string): Promise<void> {
  let seen = "";
  await pollAsync(async () => {
    const s = await panel.drive([]);
    seen = `${s.focused} (page focused: ${s.docHasFocus}; window focused: ${vscode.window.state.focused}; active tab: ${vscode.window.tabGroups.activeTabGroup.activeTab?.label})`;
    if (!s.docHasFocus) await focusMap();
    return s.docHasFocus && s.focused?.startsWith(want) ? true : undefined;
  }, what).catch((e: Error) => {
    throw new Error(`${e.message}; the focus was last on ${seen}`);
  });
}

/** `focusOn` Compare's first control. */
async function focusOnCompare(panel: RealPanel, when = "after the command"): Promise<void> {
  await focusOn(panel, "select#compare-op", `the focus on Compare ${when}`);
}

/** Take the focus out of `panel`'s page, to the Panel, and wait until the
 *  page has lost it. */
async function focusAway(panel: RealPanel): Promise<void> {
  await vscode.commands.executeCommand("workbench.action.focusPanel");
  await pollAsync(async () => ((await panel.drive([])).docHasFocus ? undefined : true), "the page to lose the focus");
}

/** The page taking the focus back itself (`window.focus()`), with nothing
 *  else focused by it. Its state once it has the focus. */
async function pageTakesFocus(panel: RealPanel): Promise<PageState> {
  return pollAsync(async () => {
    const s = await panel.drive([{ id: "body", focus: true }]);
    return s.docHasFocus ? s : undefined;
  }, "the page to have the focus");
}

/** How long Copy Image waits for the page to get the focus
 *  (`COPY_FOCUS_WAIT_MS` in the page's script). */
const COPY_FOCUS_WAIT_MS = 1500;

/** What the export line says when the copy is refused for the focus. */
const FOCUS_REFUSAL = "Image not copied: the panel didn't have the focus. Click the map, then copy again.";

/** The page once Copy Image has ended, copied or refused. */
async function copyOutcome(panel: RealPanel): Promise<PageState> {
  return pollAsync(async () => {
    const s = await panel.drive([]);
    return /^(Copied|Image not copied)/.test(s.exportStatus) ? s : undefined;
  }, "the copy's outcome");
}

/** `waitUntil` for a getter that awaits. */
async function pollAsync<T>(get: () => Promise<T | undefined>, what: string, ms = 15_000): Promise<T> {
  const until = Date.now() + ms;
  for (;;) {
    const got = await get();
    if (got !== undefined) return got;
    if (Date.now() > until) throw new Error(`timed out waiting for ${what}`);
    await new Promise((r) => setTimeout(r, 20));
  }
}
