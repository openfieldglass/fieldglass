// Shared by the suites that drive the Animate row's real panel in a chosen
// color theme (#1042, #1118).

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import { loadNative } from "../../native";
import {
  classicNetcdf,
  extensionPath,
  interceptHtml,
  isType,
  type Msg,
  openEditor,
  openReal,
  type PageState,
  provider,
  type RealPanel,
  waitUntil,
} from "./real-panel";
import { THEME_ONLY_DRIVER, type ThemeSpec, type ThemeState } from "./theme-probe";

const height = (b: { top: number; bottom: number }) => b.bottom - b.top;

export type Opened = { panel: RealPanel; close: () => void };

/** A u/v pair of GFS winds (the fixture as parameters 2-2 and 2-3) drawn on
 *  Equirectangular in a real panel, every drawer section open: the Vectors,
 *  Compare (GRIB Field B) and Bounds rows on screen (#2685). */
export async function openWindMap(): Promise<Opened> {
  const fixture = fs.readFileSync(path.join(extensionPath(), "..", "crates", "fieldglass-grib2", "tests", "fixtures", "gfs_c255_latlon.grib2"));
  const as = (category: number, number: number) => {
    const msg = Buffer.from(fixture);
    let at = 16;
    while (msg[at + 4] !== 4) at += msg.readUInt32BE(at);
    msg[at + 9] = category;
    msg[at + 10] = number;
    return msg;
  };
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-wind-"));
  const file = path.join(dir, "wind.grib2");
  fs.writeFileSync(file, Buffer.concat([as(2, 2), as(2, 3)]));
  const p = await provider();
  const editor = await openEditor(p, file);
  const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
  const close = () => {
    panel.dispose();
    editor.close();
    fs.rmSync(dir, { recursive: true, force: true });
  };
  try {
    await panel.waitSent(isType("gridReady"), 0, "the first render");
    const from = panel.sent.length;
    await panel.drive([{ id: "picker-projection", value: "equirectangular" }]);
    await panel.waitSent(isType("gridReady"), from, "the render on equirectangular");
    const ids = (await panel.drive([])).layout.drawer?.sections.map((s) => s.id) ?? [];
    await panel.drive(ids.map((id) => ({ id: `section-${id}`, open: true })));
  } catch (e) {
    close();
    throw e;
  }
  return { panel, close };
}

/** A classic NetCDF file of `air(time, lat, lon)` over five steps, opened in
 *  a real slice panel, once its Animate row is on screen. */
export async function openAnimated(): Promise<Opened> {
  const p = await provider();
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-themed-"));
  const file = path.join(dir, "steps.nc");
  fs.writeFileSync(
    file,
    classicNetcdf(
      [["time", 5], ["lat", 3], ["lon", 4]],
      [
        { name: "time", dims: ["time"], attrs: { units: "hours since 2024-01-01 00:00:00" }, values: [0, 6, 12, 18, 24] },
        { name: "lat", dims: ["lat"], attrs: { units: "degrees_north" }, values: [-10, 0, 10] },
        { name: "lon", dims: ["lon"], attrs: { units: "degrees_east" }, values: [0, 90, 180, 270] },
        {
          name: "air",
          dims: ["time", "lat", "lon"],
          attrs: { units: "K" },
          values: Array.from({ length: 60 }, (_, i) => 250 + Math.floor(i / 12)),
        },
      ],
    ),
  );
  const native = loadNative();
  assert.ok(native, "native binding required");
  const air = native.open(fs.readFileSync(file)).variables().find((v) => v.name === "air");
  assert.ok(air, "air is renderable");
  const editor = await openEditor(p, file);
  const panel = await openReal(p, () => editor.send({ type: "renderVariable", variableIndex: air.index }));
  await panel.waitSent(isType("gridReady"), 0, "the first render");
  await shown(panel);
  return {
    panel,
    close: () => {
      panel.dispose();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    },
  };
}

/** Read the page once its Animate row is laid out. */
export function shown(panel: RealPanel): Promise<PageState> {
  return waitFor(
    panel,
    (s) => s.animateRowDisplay !== "none" && !!s.transport && s.transport.every((b) => height(b.box) > 0),
    "the Animate row on screen",
  );
}

/** Read a page through `read` until `ok` holds. */
export async function waitForRead<T extends { themeKind: string }>(
  read: () => Promise<T>,
  ok: (s: T) => boolean,
  what: string,
): Promise<T> {
  const until = Date.now() + 15_000;
  for (;;) {
    const state = await read();
    if (ok(state)) return state;
    if (Date.now() > until) throw new Error(`timed out waiting for ${what}; the page is in ${state.themeKind}`);
    await new Promise((r) => setTimeout(r, 50));
  }
}

/** Read the page until `ok` holds. */
export function waitFor(panel: RealPanel, ok: (s: PageState) => boolean, what: string): Promise<PageState> {
  return waitForRead(() => panel.drive([]), ok, what);
}

/** Run `check` with the page drawn in each of the named themes (`read` is how
 *  the page is read), then put the theme back and call `close`. `close` sits
 *  in a nested `finally`, so a failed assertion is the error reported, and
 *  the page, editor and temp directory are closed even if the restore never
 *  lands. */
export async function inThemesRead<T extends { themeKind: string }>(
  read: () => Promise<T>,
  close: () => void,
  themes: ReadonlyArray<readonly [name: string, kind: string]>,
  check: (state: T, theme: string) => void | Promise<void>,
): Promise<void> {
  const config = vscode.workspace.getConfiguration("workbench");
  const original = config.inspect<string>("colorTheme")?.globalValue;
  try {
    const startKind = (await read()).themeKind;
    try {
      for (const [theme, kind] of themes) {
        await vscode.workspace.getConfiguration("workbench").update("colorTheme", theme, vscode.ConfigurationTarget.Global);
        const state = await waitForRead(read, (s) => s.themeKind === kind, `the page in ${theme}`);
        await check(state, theme);
      }
    } finally {
      await config.update("colorTheme", original, vscode.ConfigurationTarget.Global);
      // The suites after this one start in the theme this one found.
      await waitForRead(read, (s) => s.themeKind === startKind, "the restored theme");
    }
  } finally {
    close();
  }
}

/** `inThemesRead` for a real render panel. */
export function inThemes(
  opened: Opened,
  themes: ReadonlyArray<readonly [name: string, kind: string]>,
  check: (state: PageState, theme: string, panel: RealPanel) => void | Promise<void>,
): Promise<void> {
  const { panel, close } = opened;
  return inThemesRead(() => panel.drive([]), close, themes, (state, theme) => check(state, theme, panel));
}

/** A focus ring shows only on a page that has focus. A panel's page does not
 *  have it when it first loads, so ask for it and wait until the page has it.
 *  `take` focuses the page's own tab: focusing the active editor group instead
 *  lands on whatever that group shows, which an earlier suite can leave as
 *  another editor (#1257). */
export async function pageHasFocus(has: () => Promise<boolean>, take: () => void, what: string): Promise<void> {
  for (let i = 0; i < 50; i++) {
    if (await has()) return;
    take();
    await new Promise((r) => setTimeout(r, 100));
  }
  const active = vscode.window.tabGroups.activeTabGroup;
  throw new Error(
    `${what} never took focus, so no focus ring can show ` +
      `(window focused: ${vscode.window.state.focused}; active tab: ${active.activeTab?.label ?? "none"} ` +
      `in column ${active.viewColumn} of ${vscode.window.tabGroups.all.length})`,
  );
}

/** The file page (a file with nothing to draw), opened through VS Code with
 *  the theme probe on it. */
export async function openFilePage(): Promise<{ theme: (spec: ThemeSpec) => Promise<ThemeState>; close: () => Promise<void> }> {
  const p = await provider();
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1056-"));
  const file = path.join(dir, "flat.grib2");
  fs.copyFileSync(
    path.join(extensionPath(), "..", "crates", "fieldglass-grib2", "tests", "fixtures", "bifourier_ellipse_ieee32.grib2"),
    file,
  );
  let page: vscode.WebviewPanel | undefined;
  const received: Msg[] = [];
  const orig = p.resolveCustomEditor;
  p.resolveCustomEditor = (document, webviewPanel) => {
    if (!page) {
      page = webviewPanel;
      interceptHtml(webviewPanel.webview, (html) => {
        const nonce = /<script nonce="([^"]+)"/.exec(html);
        return nonce ? html.replace("</head>", `<script nonce="${nonce[1]}">${THEME_ONLY_DRIVER}</script>\n</head>`) : html;
      });
      webviewPanel.webview.onDidReceiveMessage((m: Msg) => received.push(m));
    }
    return orig.call(p, document, webviewPanel);
  };
  try {
    await vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(file), "fieldglass.viewer");
    await waitUntil(() => page, "the file page");
  } finally {
    p.resolveCustomEditor = orig;
  }
  const webview = page!.webview;
  assert.match(webview.html, /<table>/, "a file with nothing to draw opens on its metadata page");
  let tag = 0;
  return {
    theme: async (spec) => {
      const mine = ++tag;
      // Not before the page's script runs: one posted earlier is not heard,
      // and on VS Code 1.85 the promise of a post to a page not yet ready
      // never settles. So wait for the page's `ready`, then post without
      // awaiting the post, again until the page answers.
      await waitUntil(() => received.find((m) => m.type === "ready"), "the file page's ready");
      const until = Date.now() + 15_000;
      for (;;) {
        void webview.postMessage({ type: "test:theme", tag: mine, spec });
        const reply = received.find((m) => m.type === "test:theme" && m.tag === mine);
        if (reply) {
          if (reply.error) throw new Error(`the file page's theme report failed: ${reply.error}`);
          return reply.state as ThemeState;
        }
        if (Date.now() > until) throw new Error("timed out waiting for the file page's theme report");
        await new Promise((r) => setTimeout(r, 200));
      }
    },
    close: async () => {
      await vscode.commands.executeCommand("workbench.action.closeAllEditors");
      fs.rmSync(dir, { recursive: true, force: true });
    },
  };
}
