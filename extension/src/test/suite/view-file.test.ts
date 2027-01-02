// A view as a document (#1528): Copy View as JSON, Save View…, Open View…,
// and the view an exported PNG carries.
//
// Each test drives a real panel as a user would: it moves the controls,
// presses the button, and reads what landed on the clipboard or on disk
// through the addon's own reader. Save then reopen requires the same picture
// and the same view; a PNG must read back to the view the page copies.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import type { ViewSpec } from "../../api.generated";
import { loadNative } from "../../native";
import { FieldglassEditorProvider, isBareName, isLocalFile, pngSource, relativeSource, resolveViewSource } from "../../provider";
import { extensionPath, isType, type Msg, openEditor, openReal, provider, type RealPanel, waitUntil } from "./real-panel";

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

/** The picture on screen: the last map the provider sent. */
function picture(panel: RealPanel) {
  const ready = panel.sent.filter(isType("gridReady"));
  assert.ok(ready.length > 0, "a map was drawn");
  const m = ready[ready.length - 1];
  return { messageIndex: m.messageIndex, titleLine: m.titleLine, width: m.width, height: m.height, rgba: Buffer.from(m.rgba).toString("base64") };
}

/** Answer the next save dialog with `to`, run `body`, and put it back. */
async function savingTo<T>(to: vscode.Uri | undefined, body: () => Promise<T>): Promise<T> {
  const w = vscode.window as unknown as { showSaveDialog: unknown };
  const saved = w.showSaveDialog;
  w.showSaveDialog = () => Promise.resolve(to);
  try {
    return await body();
  } finally {
    w.showSaveDialog = saved;
  }
}

/** Run `body`, and the warnings VS Code was asked to show meanwhile. */
async function warnings<T>(body: () => Promise<T>): Promise<[T, string[]]> {
  const w = vscode.window as unknown as { showWarningMessage: unknown };
  const saved = w.showWarningMessage;
  const shown: string[] = [];
  w.showWarningMessage = (m: string) => {
    shown.push(m);
    return Promise.resolve(undefined);
  };
  try {
    return [await body(), shown];
  } finally {
    w.showWarningMessage = saved;
  }
}

/** Press `button` on the page and wait for the provider's answer of `type`. */
async function press(panel: RealPanel, button: string, type: string): Promise<Msg> {
  const from = panel.sent.length;
  await panel.drive([{ id: button, click: true }]);
  return panel.waitSent(isType(type), from, `the answer to ${button}`);
}

/** The view Copy View as JSON puts on the clipboard, read back. */
async function copied(panel: RealPanel): Promise<{ text: string; view: ViewSpec }> {
  await vscode.env.clipboard.writeText("");
  const done = await press(panel, "copy-view", "viewDone");
  assert.deepStrictEqual(done.outcome, { status: "copied" });
  const text = await vscode.env.clipboard.readText();
  const native = loadNative();
  assert.ok(native, "native binding required");
  return { text, view: native.readView(text) };
}

suite("A view as a document (#1528)", function () {
  this.timeout(180_000);
  let dir = "";
  setup(() => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1528-"));
  });
  teardown(async () => {
    await vscode.commands.executeCommand("workbench.action.closeAllEditors");
    fs.rmSync(dir, { recursive: true, force: true });
  });

  test("Open View… is a command, offered on a .fgview.json in the Explorer", () => {
    const manifest = JSON.parse(fs.readFileSync(path.join(extensionPath(), "package.json"), "utf8"));
    const id = FieldglassEditorProvider.openViewCommand;
    assert.ok((manifest.contributes.commands as Array<{ command: string }>).some((c) => c.command === id));
    const menu = (manifest.contributes.menus["explorer/context"] as Array<{ command: string; when: string }>).find((m) => m.command === id);
    assert.ok(menu && /fgview/.test(menu.when), "the Explorer offers it on a view file");
  });

  test("Copy View as JSON puts the view on the clipboard, typed, by identity", async () => {
    const p = await provider();
    const file = path.join(dir, "two.grib2");
    fs.writeFileSync(file, Buffer.concat([field(0, 250), field(2, 270)]));
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 1 }));
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      await settle(panel);
      await panel.drive([{ id: "flip-y", checked: true }, { id: "scale-log", checked: true }, { id: "picker-colormap", value: "turbo" }]);
      await settle(panel);
      const { text, view } = await copied(panel);
      assert.ok(text.endsWith("}\n"), "the text is the file Save View writes");
      assert.strictEqual(view.version, 2);
      assert.strictEqual(view.fieldglass, JSON.parse(fs.readFileSync(path.join(extensionPath(), "package.json"), "utf8")).version);
      assert.deepStrictEqual(view.source, { kind: "file", uri: vscode.Uri.file(file).toString() });
      assert.strictEqual(view.selection?.kind, "message");
      const sel = view.selection as { index: number; identity: Record<string, unknown> };
      assert.strictEqual(sel.index, 1);
      assert.strictEqual(sel.identity.parameterNumber, 2, "named by the message's identity");
      assert.strictEqual(view.projection?.orientation, "flipped", "flip-y is an orientation");
      assert.strictEqual(view.scaleMode, "log10", "the log toggle is a scale mode");
      assert.strictEqual(view.colormap?.name, "turbo");
      assert.ok(!("page" in (JSON.parse(text) as object)), "the page's own part stays with the page");
    } finally {
      panel.dispose();
      editor.close();
    }
  });

  test("Save View… then Open View… draws the same picture with the same view", async () => {
    const p = await provider();
    const file = path.join(dir, "three.grib2");
    fs.writeFileSync(file, Buffer.concat([field(0, 250), field(2, 270), field(3, 290)]));
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 1 }));
    let back: RealPanel | undefined;
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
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
      await settle(panel);
      const drawn = picture(panel);
      const { view } = await copied(panel);
      const target = vscode.Uri.file(path.join(dir, "saved.fgview.json"));
      const saved = await savingTo(target, () => press(panel, "save-view", "viewDone"));
      assert.deepStrictEqual(saved.outcome, { status: "saved", path: target.fsPath });
      const text = fs.readFileSync(target.fsPath, "utf8");
      const native = loadNative()!;
      const onDisk = native.readView(text);
      assert.deepStrictEqual(onDisk.source, { kind: "file", uri: "./three.grib2" }, "a file beside the view is named relative to it");
      assert.deepStrictEqual({ ...onDisk, source: view.source }, view, "the file holds the view copied");
      panel.dispose();
      editor.close();
      const [reopened, warned] = await warnings(() => openReal(p, () => p.openViewFile(target), "panel"));
      back = reopened;
      assert.deepStrictEqual(warned, [], "a file beside the view is no name-only view");
      await back.waitSent(isType("gridReady"), 0, "the reopened panel's map");
      await settle(back);
      assert.deepStrictEqual(picture(back), drawn, "the same picture of the same message");
      assert.deepStrictEqual((await copied(back)).view, view, "and the same view");
    } finally {
      back?.dispose();
      panel.dispose();
      editor.close();
    }
  });

  test("a panel 0.6.2 saved restores its coastlines and arrows, which its view names as the theme does (#2149)", async () => {
    const p = await provider();
    const file = path.join(dir, "three.grib2");
    fs.writeFileSync(file, Buffer.concat([field(0, 250), field(2, 270), field(3, 290)]));
    // The state 0.6.2's page saved: its controls' own keys, the coastline
    // by the page's id and the arrows as `vectors`, with no version.
    const legacy = {
      layers: { coastline: { on: true, color: "#ff0000", colorUserSet: true, width: "2" } },
      vectors: true,
      vectorFieldV: "2",
      vectorSpacing: "30",
    };
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }), "panel", { presetState: legacy });
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      await panel.waitSent(
        (m: Msg) => isType("overlayReady")(m) && (m.layers || []).some((l: { name: string }) => l.name === "coastline"),
        0,
        "the coastlines",
      );
      await panel.waitSent(isType("vectorResult"), 0, "the arrows");
      await settle(panel);
      const controls = await panel.controls();
      assert.strictEqual(controls["overlay-coastlines"], true, "Coastlines ticked");
      assert.strictEqual(controls["color-coastline"], "#ff0000", "in the color picked");
      assert.strictEqual(controls["width-coastline"], "2");
      assert.strictEqual(controls["overlay-vectors"], true, "Arrows ticked");
      assert.strictEqual(controls["vector-spacing"], "30");
      // The view it is shared as names them as the theme colors do.
      const { text, view } = await copied(panel);
      assert.deepStrictEqual(view.overlays?.layers?.coastlines, { on: true, color: "#ff0000", width: 2 });
      assert.strictEqual(view.overlays?.arrows?.on, true);
      assert.strictEqual(view.overlays?.arrows?.spacing, 30);
      const written = JSON.parse(text) as { overlays: Record<string, unknown> & { layers: Record<string, unknown> } };
      assert.ok(!("vectors" in written.overlays) && !("coastline" in written.overlays.layers), text);
    } finally {
      panel.dispose();
      editor.close();
    }
  });

  test("a mistyped Bounds box, which draws the grid's own window, is shared as auto (#2153)", async () => {
    const p = await provider();
    const file = path.join(dir, "bounds.grib2");
    fs.writeFileSync(file, field(0, 250));
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      await settle(panel);
      // South above north, and no width: a box the renderer does not draw.
      await panel.drive([
        { selector: 'input[name="bounds-mode"][value="manual"]', checked: true },
        { id: "bounds-lat-min", value: 60 },
        { id: "bounds-lat-max", value: -10 },
        { id: "bounds-lon-min", value: 20 },
        { id: "bounds-lon-max", value: 20 },
      ]);
      await settle(panel);
      const { view } = await copied(panel);
      assert.strictEqual(view.camera?.mode, "auto", "the window the page draws");
      assert.strictEqual(view.camera?.latMin, 60, "with the edges typed");
      const target = vscode.Uri.file(path.join(dir, "bounds.png"));
      const done = await savingTo(target, () => press(panel, "export-png", "exportPngDone"));
      assert.deepStrictEqual(done.outcome, { status: "saved", path: target.fsPath });
      assert.deepStrictEqual(
        loadNative()!.viewInPng(fs.readFileSync(target.fsPath)),
        { ...view, source: { kind: "file", uri: "./bounds.grib2" } },
        "the PNG carries its view",
      );
    } finally {
      panel.dispose();
      editor.close();
    }
  });

  test("an exported PNG carries the view and a footer naming where it came from", async () => {
    const p = await provider();
    const file = path.join(dir, "one.grib2");
    fs.writeFileSync(file, field(0, 250));
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      await settle(panel);
      await panel.drive([{ id: "picker-colormap", value: "viridis" }]);
      await settle(panel);
      const { view } = await copied(panel);
      const target = vscode.Uri.file(path.join(dir, "map.png"));
      const done = await savingTo(target, () => press(panel, "export-png", "exportPngDone"));
      assert.deepStrictEqual(done.outcome, { status: "saved", path: target.fsPath });
      const native = loadNative()!;
      const bytes = fs.readFileSync(target.fsPath);
      assert.deepStrictEqual(
        native.viewInPng(bytes),
        { ...view, source: { kind: "file", uri: "./one.grib2" } },
        "the PNG reads back to the view, its file named beside it",
      );
      // No path to the file is carried with the picture: not the folder it
      // sits in, not the user's home, not the user's name.
      const chunk = bytes.toString("latin1");
      for (const leak of [dir, os.homedir(), os.userInfo().username, "file:"]) {
        // A name of one or two letters could be any two bytes of the image.
        if (leak.length > 2) assert.ok(!chunk.includes(leak), `the PNG carries ${JSON.stringify(leak)}`);
      }
      const { exportedHeading, exportedSubLine, exportedFooter: footer } = await panel.drive([]);
      const version = JSON.parse(fs.readFileSync(path.join(extensionPath(), "package.json"), "utf8")).version;
      for (const part of ["one.grib2", "Colormap Viridis", `Fieldglass ${version}`]) {
        assert.ok(footer.includes(part), `the footer names ${part}: ${footer}`);
      }
      // The level is stated once over the map, in the heading, and once in
      // the footer, which is made of the two lines (#2422).
      const { parameter, referenceTime, forecast } = native.open(fs.readFileSync(file)).message(0);
      assert.ok(parameter && referenceTime && forecast, "the fixture states all three");
      assert.strictEqual(exportedHeading, `${parameter} · 2 m above ground (K)`);
      assert.strictEqual(exportedSubLine, `one.grib2 · ${referenceTime} · ${forecast}`);
      assert.strictEqual(
        footer,
        `one.grib2 · ${exportedHeading} · ${referenceTime} · ${forecast} · Colormap Viridis · Fieldglass ${version}`,
      );
      // And Open View… takes the PNG as it takes a view file.
      panel.dispose();
      const [back, warned] = await warnings(() => openReal(p, () => p.openViewFile(target), "panel"));
      try {
        assert.deepStrictEqual(warned, [], "a file beside the PNG is no name-only view");
        await back.waitSent(isType("gridReady"), 0, "the PNG's view drawn");
        await settle(back);
        assert.deepStrictEqual((await copied(back)).view, view);
      } finally {
        back.dispose();
      }
    } finally {
      panel.dispose();
      editor.close();
    }
  });

  test("a view naming another host, a web address or a path outside a URI is not opened", () => {
    const at = vscode.Uri.file(path.join(dir, "v.fgview.json"));
    assert.strictEqual(resolveViewSource("t.grib2", at), vscode.Uri.file(path.join(dir, "t.grib2")).toString());
    assert.strictEqual(resolveViewSource("./t.grib2", at), vscode.Uri.file(path.join(dir, "t.grib2")).toString());
    assert.strictEqual(resolveViewSource("./sub/../t.grib2", at), vscode.Uri.file(path.join(dir, "t.grib2")).toString());
    assert.strictEqual(resolveViewSource("sub/t%20x.grib2", at), vscode.Uri.file(path.join(dir, "sub", "t x.grib2")).toString());
    assert.strictEqual(resolveViewSource("file://localhost/data/t.grib2", at), "file:///data/t.grib2");
    for (const [source, why] of [
      ["file://server/share/t.grib2", /on the host "server"/],
      ["https://example.com/t.grib2", /only from file:/],
      ["vscode-remote://ssh-remote%2Bhost/t.grib2", /only from file:/],
      ["/data/t.grib2", /absolute path/],
      ["%E0%A4%A", /not a path/],
    ] as const) {
      const r = resolveViewSource(source, at);
      assert.ok(typeof r !== "string" && why.test(r.reason), `${source}: ${JSON.stringify(r)}`);
    }
    assert.ok(!isLocalFile(vscode.Uri.parse("file://server/x")));
    // A source is made relative only below the view's own folder.
    assert.strictEqual(relativeSource(vscode.Uri.file(path.join(dir, "a b.grib2")).toString(), at), "./a%20b.grib2");
    assert.strictEqual(relativeSource(vscode.Uri.file(path.join(dir, "sub", "a.grib2")).toString(), at), "sub/a.grib2");
    const outside = vscode.Uri.file(path.join(os.tmpdir(), "elsewhere.grib2")).toString();
    assert.strictEqual(relativeSource(outside, at), outside);
  });

  test("a PNG names its file relative to itself, or by its name alone, never by a path from the root", () => {
    const png = vscode.Uri.file("/home/someone/maps/out/map.png");
    const named = (p: string) => pngSource(vscode.Uri.file(p).toString(), png);
    assert.strictEqual(named("/home/someone/maps/out/t.grib2"), "./t.grib2");
    assert.strictEqual(named("/home/someone/maps/out/sub/t x.grib2"), "sub/t%20x.grib2");
    assert.strictEqual(named("/home/someone/data/t.grib2"), "../../data/t.grib2");
    // Sharing only the root: the name alone, not ../../../../srv/...
    assert.strictEqual(named("/srv/t.grib2"), "t.grib2");
    assert.strictEqual(named("/t.grib2"), "t.grib2");
    assert.strictEqual(pngSource("file://localhost/home/someone/maps/out/t.grib2", png), "./t.grib2");
    // Beside a PNG at the root: still beside it.
    assert.strictEqual(pngSource(vscode.Uri.file("/t.grib2").toString(), vscode.Uri.file("/map.png")), "./t.grib2");
    // Another drive, or sharing only a drive's root.
    const win = vscode.Uri.file("c:/Users/someone/map.png");
    assert.strictEqual(pngSource(vscode.Uri.file("d:/data/t.grib2").toString(), win), "t.grib2");
    assert.strictEqual(pngSource(vscode.Uri.file("c:/data/t.grib2").toString(), win), "t.grib2");
    assert.strictEqual(pngSource(vscode.Uri.file("c:/Users/someone/t.grib2").toString(), win), "./t.grib2");
    assert.strictEqual(pngSource(vscode.Uri.file("c:/Users/other/t.grib2").toString(), win), "../other/t.grib2");
    // Not a local file: its name, and never the host.
    assert.strictEqual(pngSource("file://server/share/t.grib2", png), "t.grib2");
    assert.strictEqual(pngSource("not a uri", png), "not%20a%20uri");
    // What it writes opens beside the PNG again.
    const back = resolveViewSource(named("/home/someone/data/t.grib2"), png);
    assert.strictEqual(back, vscode.Uri.file("/home/someone/data/t.grib2").toString());
  });

  test("a view that names its file by name only says which file it opened", async () => {
    const p = await provider();
    const sub = path.join(dir, "sub");
    fs.mkdirSync(sub);
    fs.writeFileSync(path.join(dir, "t x.grib2"), field(0, 250));
    fs.writeFileSync(path.join(sub, "t x.grib2"), field(0, 250));
    const warned: string[] = [];
    const w = vscode.window as unknown as { showWarningMessage: unknown };
    const saved = w.showWarningMessage;
    w.showWarningMessage = (m: string) => {
      warned.push(m);
      return Promise.resolve(undefined);
    };
    const open = async (uri: string) => {
      const view = path.join(dir, `v${warned.length}.fgview.json`);
      fs.writeFileSync(view, JSON.stringify({ version: 2, source: { kind: "file", uri } }));
      const before = warned.length;
      const panel = await openReal(p, () => p.openViewFile(vscode.Uri.file(view)), "panel");
      try {
        // The view names no message, so the panel opens on the file asking
        // for one: the file was opened either way.
        await panel.waitSent((m: Msg) => m && (m.type === "gridReady" || m.type === "gridError"), 0, "the panel's first answer");
      } finally {
        panel.dispose();
      }
      return warned.slice(before);
    };
    try {
      const bare = await open("t%20x.grib2");
      assert.strictEqual(bare.length, 1, bare.join("\n"));
      assert.ok(bare[0].includes("names its file by name only (t x.grib2)"), bare[0]);
      assert.ok(bare[0].includes(path.join(dir, "t x.grib2")), `it names the file opened: ${bare[0]}`);
      // A path, relative or whole, says where the file is: no notice.
      assert.deepStrictEqual(await open("sub/t%20x.grib2"), []);
      assert.deepStrictEqual(await open(vscode.Uri.file(path.join(sub, "t x.grib2")).toString()), []);
    } finally {
      w.showWarningMessage = saved;
    }
    assert.ok(isBareName("t.grib2") && !isBareName("a/t.grib2") && !isBareName("file:///t.grib2"));
  });

  test("a hand-edited manual window is read as the renderer reads it: all four edges or none, across the date line in either form (#2791)", async () => {
    const p = await provider();
    const file = path.join(dir, "window.grib2");
    fs.writeFileSync(file, field(0, 250));
    const editor = await openEditor(p, file);
    const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
    let view: ViewSpec;
    try {
      await panel.waitSent(isType("gridReady"), 0, "the first render");
      await settle(panel);
      view = (await copied(panel)).view;
    } finally {
      panel.dispose();
      editor.close();
    }
    const write = (name: string, camera: NonNullable<ViewSpec["camera"]>): vscode.Uri => {
      const at = path.join(dir, name);
      const projection = { ...view.projection!, target: "equirectangular" as const };
      fs.writeFileSync(at, JSON.stringify({ ...view, source: { kind: "file", uri: "./window.grib2" }, projection, camera }));
      return vscode.Uri.file(at);
    };
    const shown: string[] = [];
    const w = vscode.window as unknown as { showErrorMessage: unknown };
    const saved = w.showErrorMessage;
    w.showErrorMessage = (m: string) => {
      shown.push(m);
      return Promise.resolve(undefined);
    };
    try {
      // One edge left out: refused in a message naming it, and no panel.
      const partial = write("partial.fgview.json", { mode: "manual", latMin: -30, latMax: 30, lonMin: 179, lonMax: null });
      assert.strictEqual(await p.openViewFile(partial), undefined, "no panel opens");
      assert.strictEqual(shown.length, 1, shown.join("\n"));
      assert.ok(shown[0].startsWith("Fieldglass: partial.fgview.json could not be opened as a view"), shown[0]);
      assert.ok(shown[0].includes("camera.lonMax is missing: a manual window needs all four edges"), shown[0]);
    } finally {
      w.showErrorMessage = saved;
    }
    // Across the date line, written both ways: each opens on the box east
    // from 179, and draws the same picture.
    const drawn = [];
    for (const [name, lonMax] of [["wrapped.fgview.json", -179.5], ["past180.fgview.json", 180.5]] as const) {
      const opened = await openReal(p, () => p.openViewFile(write(name, { mode: "manual", latMin: -30, latMax: 30, lonMin: 179, lonMax })), "panel");
      try {
        const ready = await opened.waitSent(
          (m: Msg) => isType("gridReady")(m) && m.usedLonMin === 179,
          0,
          `${name}: the map drawn on the box`,
        );
        assert.deepStrictEqual([ready.usedLatMin, ready.usedLatMax, ready.usedLonMin, ready.usedLonMax], [-30, 30, 179, 180.5], name);
        await settle(opened);
        drawn.push(picture(opened));
      } finally {
        opened.dispose();
      }
    }
    assert.deepStrictEqual(drawn[0], drawn[1], "the two spellings draw one picture");
  });

  test("a view file the reader refuses is said, and opens nothing", async () => {
    const p = await provider();
    const shown: string[] = [];
    const w = vscode.window as unknown as { showErrorMessage: unknown };
    const saved = w.showErrorMessage;
    w.showErrorMessage = (m: string) => {
      shown.push(m);
      return Promise.resolve(undefined);
    };
    try {
      const newer = path.join(dir, "newer.fgview.json");
      fs.writeFileSync(newer, JSON.stringify({ version: 3 }));
      assert.strictEqual(await p.openViewFile(vscode.Uri.file(newer)), undefined);
      assert.ok(/newer Fieldglass/.test(shown[0] ?? ""), shown.join("\n"));
      const remote = path.join(dir, "remote.fgview.json");
      fs.writeFileSync(remote, JSON.stringify({ version: 2, source: { kind: "file", uri: "file://server/share/t.grib2" } }));
      assert.strictEqual(await p.openViewFile(vscode.Uri.file(remote)), undefined);
      assert.ok(/on the host "server"/.test(shown[1] ?? ""), shown.join("\n"));
    } finally {
      w.showErrorMessage = saved;
    }
  });
});
