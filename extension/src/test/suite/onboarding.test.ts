// Onboarding (#1069): the page of a file Fieldglass can't show, the page when
// the file reader doesn't load, the Get Started walkthrough, and the sample it
// opens.
//
// The pages are written by the real provider over real files: an unknown
// file, an empty one, and a committed GRIB2 fixture opened while the reader
// is made to fail. The walkthrough is read from the manifest VS Code loaded,
// and its commands are checked against the commands VS Code has registered.
// The sample is opened by the walkthrough's own command, drawn in a real
// webview, probed, and stepped through time.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import { SUPPORTED_FORMATS, supportedExtensions } from "../../formats";
import { loadNative } from "../../native";
import { OPEN_SAMPLE_COMMAND, SAMPLE_PATH } from "../../onboarding";
import { asksRecentMap, EXPORT_MENU, noMapText, PanelCommandRunner } from "../../panel-commands";
import { FieldglassEditorProvider, fileSizeText, READER_MISSING_TEXT, REOPEN_WITH_COMMAND, UNRECOGNIZED_TEXT, sliceOf } from "../../provider";
import { pageBundle } from "./fake-webview";
import { extensionPath, isType, type Msg, openEditor, openReal, provider, waitUntil } from "./real-panel";
import { waitFor } from "./themed-panel";

const EXT_ID = "fieldglass.fieldglass";

interface Step {
  id: string;
  title: string;
  description: string;
  media: { svg?: string; image?: unknown; markdown?: string; altText?: string };
  completionEvents?: string[];
}

interface Manifest {
  contributes: {
    commands: Array<{ command: string; title: string }>;
    customEditors: Array<{ viewType: string; selector: Array<{ filenamePattern: string }> }>;
    menus: Record<string, Array<{ command: string; when?: string }>>;
    walkthroughs?: Array<{ id: string; title: string; description: string; steps: Step[] }>;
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

/** Run `body` with `vscode.commands.executeCommand` recording every call to
 *  `id` instead of running it. Other commands run as usual. */
async function recordingCommand(id: string, body: () => Promise<void> | void): Promise<unknown[][]> {
  const commands = vscode.commands as unknown as Record<string, unknown>;
  const real = commands.executeCommand as (command: string, ...rest: unknown[]) => Thenable<unknown>;
  const calls: unknown[][] = [];
  commands.executeCommand = (command: string, ...rest: unknown[]) => {
    if (command === id) {
      calls.push(rest);
      return Promise.resolve(undefined);
    }
    return real.call(vscode.commands, command, ...rest);
  };
  try {
    await body();
  } finally {
    commands.executeCommand = real;
  }
  return calls;
}

/** Open the walkthrough beside the map, or put the focus back on it, as a
 *  user does who goes back to it for the next step. */
async function focusWalkthrough(p: FieldglassEditorProvider): Promise<void> {
  const welcome = () =>
    vscode.window.tabGroups.all.find((g) => g.tabs.some((t) => t.input === undefined && /Welcome|Walkthrough/.test(t.label)));
  const open = welcome();
  if (!open) {
    await vscode.commands.executeCommand("workbench.action.openWalkthrough", `${EXT_ID}#fieldglass.gettingStarted`, true);
  } else {
    const focus = ["First", "Second", "Third", "Fourth"][open.viewColumn - 1];
    await vscode.commands.executeCommand(`workbench.action.focus${focus}EditorGroup`);
    // VS Code 1.85 opens the walkthrough in the map's group, not beside it
    // (#2682), so focusing the group brings the map forward. The
    // walkthrough's own tab is chosen there.
    const at = open.tabs.findIndex((t) => t.input === undefined && /Welcome|Walkthrough/.test(t.label));
    assert.ok(at >= 0, "the walkthrough's tab is in its group");
    if (!open.tabs[at].isActive) await vscode.commands.executeCommand(`workbench.action.openEditorAtIndex${at + 1}`);
  }
  await waitUntil(() => (p.panelCommands.active() ? undefined : true), "the walkthrough to be the active editor");
}

/** The text of a page's markup, tags taken out and space collapsed. */
function textOf(html: string): string {
  return html
    .replace(/<style[\s\S]*?<\/style>/g, " ")
    .replace(/<script[\s\S]*?<\/script>/g, " ")
    .replace(/<[^>]+>/g, " ")
    .replace(/&#39;/g, "'")
    .replace(/&amp;/g, "&")
    .replace(/\s+/g, " ")
    .trim();
}

/** What every page of a file Fieldglass can't show carries: each format by
 *  name, the format detected and the size, and Open With… wired to VS Code's
 *  Reopen Editor With…. */
function assertCantShow(html: string, detected: string, size: string, what: string): void {
  const text = textOf(html);
  assert.ok(text.includes(`Detected format: ${detected}. Size: ${size}.`), `${what}: format and size, in ${text}`);
  assert.ok(text.includes("Formats Fieldglass reads"), `${what}: the formats heading`);
  for (const f of SUPPORTED_FORMATS) {
    assert.ok(text.includes(f.name), `${what}: lists ${f.name}`);
    for (const e of f.extensions) assert.ok(text.includes(e), `${what}: lists ${e} for ${f.name}`);
  }
  assert.match(html, /<button type="button" class="open-with">Open With…<\/button>/, `${what}: an Open With… button`);
  assert.match(pageBundle(html), /button\.open-with[\s\S]{0,200}openWith/, `${what}: the page sends openWith when it is pressed`);
}

suite("Onboarding (#1069)", function () {
  this.timeout(60_000);

  test("the formats the pages list are the files the extension offers itself for", () => {
    const contributes = manifest().contributes;
    const patterns = contributes.customEditors
      .flatMap((e) => e.selector.map((s) => s.filenamePattern))
      .filter((p) => p !== "*");
    const offered = new Set(patterns.map((p) => {
      assert.match(p, /^\*\.[a-z0-9.]+$/, `a pattern the list can't name: ${p}`);
      return p.slice(1);
    }));
    assert.deepStrictEqual([...supportedExtensions()].sort(), [...offered].sort(), "the list and the custom editors name the same endings");
    // The Explorer's Open in Fieldglass offers itself for the same files.
    const when = contributes.menus["explorer/context"].find((m) => m.command === FieldglassEditorProvider.openInFieldglassCommand)?.when;
    assert.ok(when, "Open in Fieldglass has a when clause");
    const regexes = [...when.matchAll(/=~ \/(.+?)\/(i?)(?= |$)/g)].map((m) => new RegExp(m[1], m[2]));
    assert.ok(regexes.length >= 2, `the clause's patterns: ${when}`);
    for (const ending of supportedExtensions()) {
      const name = `file${ending}`;
      const extname = ending === ".zarr.zip" ? ".zip" : ending;
      assert.ok(regexes.some((r) => r.test(name) || r.test(extname)), `Open in Fieldglass is offered for ${name}`);
    }
    // BUFR is listed now that the extension opens it (#1998).
    assert.ok(SUPPORTED_FORMATS.some((f) => /bufr/i.test(f.name)), "BUFR is listed");
  });

  test("an unknown file shows the formats, its detected format and size, and Open With…", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1069-"));
    const file = path.join(dir, "notes.xyz");
    const bytes = Buffer.alloc(3000, "plain text, not data. ");
    fs.writeFileSync(file, bytes);
    const editor = await openEditor(await provider(), file);
    try {
      const html = editor.html();
      assert.match(html, /<div class="badge">Unknown<\/div>/, "badged unknown");
      assert.ok(textOf(html).includes(UNRECOGNIZED_TEXT), "says it doesn't recognize the format");
      assertCantShow(html, "Unknown", "2.9 KiB (3,000 bytes)", "an unknown file");
      assert.ok(html.includes("First 32 bytes"), "its first bytes are still shown");
      // Pressed, the button reopens this editor with another.
      const calls = await recordingCommand(REOPEN_WITH_COMMAND, () => editor.send({ type: "openWith" }));
      assert.deepStrictEqual(calls, [[]], "Open With… runs Reopen Editor With… on this editor");
    } finally {
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("an empty file says it is empty, with the formats and Open With…", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1069-"));
    const file = path.join(dir, "empty.grib2");
    fs.writeFileSync(file, Buffer.alloc(0));
    const editor = await openEditor(await provider(), file);
    try {
      const html = editor.html();
      assert.ok(textOf(html).includes("This file is empty."), textOf(html));
      assertCantShow(html, "Unknown", "0 bytes", "an empty file");
    } finally {
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a NetCDF file with nothing to list keeps Open With… but not the list of formats", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1069-"));
    const file = path.join(dir, "broken.nc");
    // NetCDF's magic and then nothing a header needs.
    fs.writeFileSync(file, Buffer.from([0x43, 0x44, 0x46, 0x01, 0, 0, 0, 0]));
    const editor = await openEditor(await provider(), file);
    try {
      const html = editor.html();
      const text = textOf(html);
      assert.match(text, /Detected format: NetCDF[^.]*\. Size: 8 bytes\./, text);
      assert.ok(html.includes('class="open-with"'), "Open With… is offered");
      assert.ok(!text.includes("Formats Fieldglass reads"), "no list of formats under a format Fieldglass reads");
    } finally {
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a file the reader can't load says the reader is missing, not that the file is unknown", async () => {
    const p = await provider();
    const file = fixture("regular_latlon_surface.grib2");
    const size = fs.statSync(file).size;
    const real = p.loadReader;
    p.loadReader = () => undefined;
    let html: string;
    try {
      const editor = await openEditor(p, file);
      html = editor.html();
      editor.close();
    } finally {
      p.loadReader = real;
    }
    const text = textOf(html);
    assert.ok(text.includes(READER_MISSING_TEXT), `the reader's own message: ${text}`);
    assert.match(html, /<div class="badge">Not read<\/div>/, "badged as not read, not as unknown");
    assert.ok(!text.includes(UNRECOGNIZED_TEXT), "not called a file it doesn't recognize");
    assert.ok(!html.includes("First 32 bytes"), "no byte dump, which would suggest the file is at fault");
    assertCantShow(html, "not checked, since the file reader didn't load", fileSizeText(size), "no reader");
    // With the reader, the same file draws.
    const editor = await openEditor(p, file);
    try {
      assert.ok(!textOf(editor.html()).includes(READER_MISSING_TEXT), "the message is the missing reader's alone");
    } finally {
      editor.close();
    }
  });

  test("the walkthrough has three steps, each one verb-labeled action whose command is registered", async () => {
    const walkthroughs = manifest().contributes.walkthroughs ?? [];
    assert.strictEqual(walkthroughs.length, 1, "one walkthrough");
    const [walkthrough] = walkthroughs;
    assert.deepStrictEqual(walkthrough.steps.map((s) => s.id), ["openSample", "probeAndStep", "export"]);
    const registered = new Set(await vscode.commands.getCommands(true));
    const titles = new Map(manifest().contributes.commands.map((c) => [c.command, c.title]));
    const actions: Array<[string, string, string, boolean[]]> = [];
    for (const step of walkthrough.steps) {
      const links = [...step.description.matchAll(/\[([^\]]+)\]\(([^)]+)\)/g)];
      assert.strictEqual(links.length, 1, `${step.id}: one action`);
      const [whole, label, target] = links[0];
      // A link on a line of its own is drawn as a button.
      assert.ok(step.description.split("\n").includes(whole), `${step.id}: the action is a button`);
      const parsed = /^command:(toSide:)?([\w.]+)(?:\?(.+))?$/.exec(target);
      assert.ok(parsed, `${step.id}: the action runs a command, not ${target}`);
      const [, toSide, command, query] = parsed;
      assert.ok(registered.has(command), `${step.id}: ${command} is registered`);
      assert.ok(titles.has(command), `${step.id}: ${command} is one of Fieldglass's`);
      assert.deepStrictEqual(step.completionEvents, [`onCommand:${command}`], `${step.id}: done when its command runs`);
      // VS Code passes the query, decoded and parsed, as the arguments.
      const args: unknown = query === undefined ? [] : JSON.parse(decodeURIComponent(query));
      actions.push([label, command, toSide ? "beside" : "here", (Array.isArray(args) ? args : [args]).map((a) => asksRecentMap(a))]);
      // No shortcut is printed: VS Code shows the one bound, if any.
      assert.doesNotMatch(step.description, /\b(ctrl|cmd|alt|shift)\s*\+/i, `${step.id}: names no key`);
      // A theme-aware picture that exists, with text for a screen reader.
      assert.ok(step.media.svg, `${step.id}: an SVG, which takes the theme's colors`);
      const svg = fs.readFileSync(path.join(extensionPath(), step.media.svg), "utf8");
      assert.match(svg, /var\(--vscode-editor-background\)/, `${step.id}: drawn on the editor's background`);
      assert.match(svg, /var\(--vscode-foreground\)/, `${step.id}: in the theme's text color`);
      // VS Code shows an SVG step by its path and reads none of `altText`
      // to a screen reader; the SVG's own label is what is read.
      const root = /<svg\b[^>]*>/.exec(svg)?.[0] ?? "";
      assert.match(root, /\brole="img"/, `${step.id}: the SVG is an image to a screen reader`);
      const ariaLabel = /\baria-label="([^"]*)"/.exec(root)?.[1] ?? "";
      assert.ok(ariaLabel.trim().split(/\s+/).length >= 8, `${step.id}: the SVG's label describes the picture: "${ariaLabel}"`);
      assert.ok((step.media.altText ?? "").length > 20, `${step.id}: alt text`);
    }
    // The sample opens beside the walkthrough; the map commands then run on
    // it, the map last used, since the walkthrough is the active editor.
    assert.deepStrictEqual(actions, [
      ["Open Sample File", OPEN_SAMPLE_COMMAND, "beside", []],
      ["Step Forward", "fieldglass.animationForward", "here", [true]],
      ["Export Map", "fieldglass.export", "here", [true]],
    ]);
  });

  test("the sample opens on its map, probes, and steps through more than one time", async function () {
    this.timeout(120_000);
    const sample = path.join(extensionPath(), ...SAMPLE_PATH);
    assert.ok(fs.existsSync(sample), `the sample ships: ${sample}`);
    const native = loadNative();
    assert.ok(native, "native module must load");
    const handle = native.open(fs.readFileSync(sample));
    const sst = handle.variables().find((v) => v.name === "sst");
    assert.ok(sst, "the sample holds sst");
    assert.strictEqual(sst.dims[sst.detectedTimeDim ?? -1]?.name, "time", "its time axis is detected");
    assert.ok(sst.dims[0].length > 1, `more than one time step: ${sst.dims[0].length}`);

    const p = await provider();
    const panel = await openReal(p, () => vscode.commands.executeCommand(OPEN_SAMPLE_COMMAND), "editor");
    try {
      const tab = vscode.window.tabGroups.all
        .flatMap((g) => g.tabs)
        .map((t) => t.input)
        .find((i): i is vscode.TabInputCustom => i instanceof vscode.TabInputCustom && i.uri.fsPath === sample);
      assert.strictEqual(tab?.viewType, FieldglassEditorProvider.viewType, "opened in Fieldglass's editor");
      const drawn = await panel.waitSent((m: Msg) => m && (m.type === "gridReady" || m.type === "gridError"), 0, "the map");
      assert.strictEqual(drawn.type, "gridReady", `${drawn.error ?? ""}`);
      // The frame label: the month, then the step of 4 (#1041).
      const first = await waitFor(panel, (s) => /step 1 of 4\)$/.test(s.animateLabel ?? ""), "the first month");
      assert.match(first.animateLabel ?? "", /^2023-01/, "January first");

      // Probe the middle of the map, the tropical Pacific: the value the
      // decoder gives at the cell the probe names.
      const at = (time: number) => {
        const grid = handle.decodeSlice(sliceOf({ variableIndex: sst.index, yDim: 1, xDim: 2, sliceIndices: [time, 0, 0] }, handle.variables()));
        return (i: number, j: number) => grid.values[j * grid.ni + i];
      };
      let from = panel.sent.length;
      await panel.probe(0.5, 0.5);
      const probed = await panel.waitSent(isType("probeResult"), from, "the probe");
      const r = probed.result;
      assert.ok(r && r.value != null && r.gridI != null && r.gridJ != null, `a value under the probe: ${JSON.stringify(r)}`);
      assert.ok(Math.abs(r.value - at(0)(r.gridI, r.gridJ)) < 1e-4, `January's value: ${r.value}`);

      // Step Forward, as the walkthrough's second step runs it: from the
      // walkthrough, which is then the active editor, with the map beside it.
      await focusWalkthrough(p);
      from = panel.sent.length;
      assert.strictEqual(await vscode.commands.executeCommand<boolean>("fieldglass.animationForward", { recentMap: true }), true);
      assert.ok(p.panelCommands.active(), "the map is brought forward");
      await panel.waitSent(isType("gridReady"), from, "the next month drawn");
      const second = await waitFor(panel, (s) => /step 2 of 4\)$/.test(s.animateLabel ?? ""), "the second month");
      assert.match(second.animateLabel ?? "", /^2023-04/, "then April");
      from = panel.sent.length;
      await panel.probe(0.5, 0.5);
      const again = (await panel.waitSent(isType("probeResult"), from, "the probe, a month on")).result;
      // The map may have been laid out anew beside the walkthrough, so the
      // cell is the one this probe names.
      assert.ok(again && again.value != null, `a value a month on: ${JSON.stringify(again)}`);
      const april = at(1)(again.gridI, again.gridJ);
      assert.ok(Math.abs(again.value - april) < 1e-4, `April's value: ${again.value}, not ${april}`);
      assert.notStrictEqual(at(1)(again.gridI, again.gridJ), at(0)(again.gridI, again.gridJ), "the month moved the value");

      // Export Map, as the third step runs it, from the walkthrough again.
      await focusWalkthrough(p);
      const w = vscode.window as unknown as Record<string, unknown>;
      const realPick = w.showQuickPick;
      const offered: string[][] = [];
      w.showQuickPick = async (items: readonly vscode.QuickPickItem[]) => {
        offered.push([...items].map((i) => i.label));
        return undefined;
      };
      try {
        await vscode.commands.executeCommand("fieldglass.export", { recentMap: true });
      } finally {
        w.showQuickPick = realPick;
      }
      assert.deepStrictEqual(offered, [EXPORT_MENU.map((e) => e.label)], "the Export list is offered for the map");
      // From the palette, with no map active, a map command still says so.
      await focusWalkthrough(p);
      const before = panel.received.length;
      const realInfo = w.showInformationMessage;
      const told: string[] = [];
      w.showInformationMessage = (m: string) => (told.push(m), Promise.resolve(undefined));
      try {
        assert.strictEqual(await vscode.commands.executeCommand<boolean>("fieldglass.animationForward"), false);
      } finally {
        w.showInformationMessage = realInfo;
      }
      assert.deepStrictEqual(told, [noMapText("Animation: Step Forward")]);
      assert.deepStrictEqual(panel.received.slice(before).filter((m: Msg) => m && m.type === "commandDone"), [], "the map was not asked");
    } finally {
      await vscode.commands.executeCommand("workbench.action.closeAllEditors");
    }
  });

  // A stand-in map panel for the runner: `focus` makes it the active editor
  // and `blur` takes that away, as a click on the walkthrough does.
  function standIn(name: string, open: vscode.WebviewPanel[], onReveal: (me: ReturnType<typeof standIn>) => void = (me) => me.focus()) {
    const viewState: ((e: { webviewPanel: vscode.WebviewPanel }) => void)[] = [];
    const disposed: (() => void)[] = [];
    const heard: ((m: unknown) => void)[] = [];
    const posted: { id?: number }[] = [];
    const state = { active: false };
    const panel = {
      get active() {
        return state.active;
      },
      viewColumn: vscode.ViewColumn.One,
      reveal: () => onReveal(me),
      onDidChangeViewState: (f: (e: { webviewPanel: vscode.WebviewPanel }) => void) => {
        viewState.push(f);
        return { dispose: () => viewState.splice(viewState.indexOf(f) >>> 0, 1) };
      },
      onDidDispose: (f: () => void) => {
        disposed.push(f);
        return { dispose: () => disposed.splice(disposed.indexOf(f) >>> 0, 1) };
      },
      webview: {
        postMessage: async (m: { id?: number }) => (posted.push(m), true),
        onDidReceiveMessage: (f: (m: unknown) => void) => (heard.push(f), { dispose: () => undefined }),
      },
    } as unknown as vscode.WebviewPanel;
    const set = (active: boolean) => {
      state.active = active;
      [...viewState].forEach((f) => f({ webviewPanel: panel }));
    };
    const me = {
      name,
      panel,
      posted,
      focus: () => set(true),
      blur: () => set(false),
      answer: () => heard.forEach((f) => f({ type: "commandDone", id: posted[posted.length - 1]?.id, text: name })),
      close: () => {
        open.splice(open.indexOf(panel), 1);
        [...disposed].forEach((f) => f());
      },
    };
    open.push(panel);
    return me;
  }

  /** Run `body` with the information toasts recorded instead of shown. */
  async function recordingInfo<T>(body: () => Promise<T>): Promise<{ result: T; info: string[] }> {
    const w = vscode.window as unknown as Record<string, unknown>;
    const real = w.showInformationMessage;
    const info: string[] = [];
    w.showInformationMessage = (m: string) => (info.push(m), Promise.resolve(undefined));
    try {
      return { result: await body(), info };
    } finally {
      w.showInformationMessage = real;
    }
  }

  test("with recentMap, a command runs on the map used last of two", async () => {
    const open: vscode.WebviewPanel[] = [];
    const a = standIn("a", open);
    const b = standIn("b", open);
    const runner = new PanelCommandRunner(() => open);
    runner.listen(a.panel);
    runner.listen(b.panel);
    // Used a, then b, then went back to the walkthrough: b is the one.
    for (const [used, other] of [[a, b], [b, a]] as const) {
      used.focus();
      used.blur();
      const before = other.posted.length;
      const asked = runner.ask("Reset View", "resetView", {}, true);
      await waitUntil(() => used.posted.length > 0 && used.panel.active, `${used.name} brought forward and asked`);
      used.answer();
      assert.deepStrictEqual(await asked, { refused: undefined, text: used.name, fields: undefined });
      assert.strictEqual(other.posted.length, before, `${other.name} was not asked`);
      used.blur();
    }
    // The fallback is not "the last in the list": a was opened first.
    assert.strictEqual(open[0], a.panel);
  });

  test("with recentMap, a map closed while it comes forward is not asked", async () => {
    const open: vscode.WebviewPanel[] = [];
    // The reveal doesn't take: the map closes instead.
    const a = standIn("a", open, (me) => void setTimeout(() => me.close(), 50));
    const runner = new PanelCommandRunner(() => open);
    runner.listen(a.panel);
    a.focus();
    a.blur();
    const started = Date.now();
    const { result, info } = await recordingInfo(() => runner.ask("Reset View", "resetView", {}, true));
    assert.strictEqual(result, undefined);
    assert.deepStrictEqual(a.posted, [], "nothing posted to a closed page");
    assert.deepStrictEqual(info, [noMapText("Reset View")]);
    assert.ok(Date.now() - started < 1500, "the close ends the wait");
  });
});
