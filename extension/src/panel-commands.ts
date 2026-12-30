// A command for every action a map panel offers (#1062).
//
// Owner decision on #1062 (question 1): commands and settings are the
// canonical surface for every action, and the panel's buttons are shortcuts
// to them. A command acts on the active map: a render panel, a Zarr store's
// page, or a file's editor showing its map. The provider asks that panel's
// page to run it (`runCommand`), and the page runs it as its button would,
// with the same checks, then answers (`commandDone`) with what the command
// needs back, or with why it can't run there, which is shown here.
//
// The page is what knows which controls the field drawn can use, so every
// refusal is the page's: the host only finds the panel.

import * as vscode from "vscode";

import type { CompareMode, CompareViews } from "./compare-views";
import {
  isExportBackground,
  type ExportBackground,
  type FieldChoice,
  type PanelAction,
} from "./webview/render-panel/shared";

/** A command that asks the active map's page to run `action`. `buttons` are
 *  the page's buttons it stands for, by id, or by class with a leading `.`;
 *  `commands.test.ts` holds every button the page writes against them. */
export interface PanelCommand {
  command: string;
  title: string;
  action: PanelAction;
  buttons: readonly string[];
}

/** Every command that runs on a map panel, as `package.json` contributes
 *  them. Export… (a menu of the export commands) and Render Variable…
 *  (`listFields`, then `drawField`) are here by the action they start
 *  from. */
export const PANEL_COMMANDS: readonly PanelCommand[] = [
  { command: "fieldglass.renderVariable", title: "Render Variable…", action: "listFields", buttons: [".inv-draw"] },
  { command: "fieldglass.exportImage", title: "Export Image…", action: "exportImage", buttons: ["export-png"] },
  { command: "fieldglass.exportCsv", title: "Export CSV…", action: "exportCsv", buttons: ["export-csv"] },
  { command: "fieldglass.copyImage", title: "Copy Image to Clipboard", action: "copyImage", buttons: [] },
  { command: "fieldglass.copyView", title: "Copy View as JSON", action: "copyView", buttons: ["copy-view"] },
  { command: "fieldglass.saveView", title: "Save View…", action: "saveView", buttons: ["save-view"] },
  { command: "fieldglass.compareWith", title: "Compare With…", action: "compare", buttons: [] },
  { command: "fieldglass.copyProbeValue", title: "Copy Value at Probe", action: "probeValue", buttons: [] },
  { command: "fieldglass.resetView", title: "Reset View", action: "resetView", buttons: ["zoom-reset"] },
  { command: "fieldglass.zoomIn", title: "Zoom In", action: "zoomIn", buttons: ["zoom-in"] },
  { command: "fieldglass.zoomOut", title: "Zoom Out", action: "zoomOut", buttons: ["zoom-out"] },
  { command: "fieldglass.toggleControls", title: "Toggle Controls", action: "toggleControls", buttons: ["drawer-toggle"] },
  { command: "fieldglass.toggleContents", title: "Toggle Contents", action: "toggleContents", buttons: ["inventory-toggle"] },
  { command: "fieldglass.openInNewPanel", title: "Open in New Panel", action: "openInNewPanel", buttons: ["open-new-panel"] },
  { command: "fieldglass.cancelDrawing", title: "Cancel Drawing", action: "cancel", buttons: ["cancel-work"] },
  { command: "fieldglass.animationPlayPause", title: "Play or Pause Animation", action: "animationPlayPause", buttons: ["anim-play"] },
  { command: "fieldglass.animationFirst", title: "Animation: First Step", action: "animationFirst", buttons: ["anim-first"] },
  { command: "fieldglass.animationBack", title: "Animation: Step Back", action: "animationBack", buttons: ["anim-back"] },
  { command: "fieldglass.animationForward", title: "Animation: Step Forward", action: "animationForward", buttons: ["anim-forward"] },
  { command: "fieldglass.animationLast", title: "Animation: Last Step", action: "animationLast", buttons: ["anim-last"] },
];

/** The Export… menu, in the editor title and the palette (owner decision on
 *  #1068): one entry per export, each also a command of its own. */
export const EXPORT_COMMAND = "fieldglass.export";

/** What the Export… menu offers, and the command each entry runs. */
export const EXPORT_MENU: ReadonlyArray<{ label: string; detail: string; command: string }> = [
  { label: "Image (PNG)…", detail: "Save the map, its color bar and title as a PNG", command: "fieldglass.exportImage" },
  { label: "Data (CSV)…", detail: "Save the values drawn as a CSV", command: "fieldglass.exportCsv" },
  { label: "Copy Image to Clipboard", detail: "The PNG Export Image would save, on the theme's background", command: "fieldglass.copyImage" },
  { label: "Copy View as JSON", detail: "The view, to share or reopen", command: "fieldglass.copyView" },
  { label: "Save View…", detail: "The view, as a .fgview.json file Open View reopens", command: "fieldglass.saveView" },
];

/** Export Image…'s pick of a PNG background, one entry for each of
 *  `EXPORT_BACKGROUNDS`, in its order. */
export const BACKGROUND_ITEMS: ReadonlyArray<{ background: ExportBackground; label: string; detail: string }> = [
  { background: "theme", label: "Theme", detail: "As on screen: the map on the editor's background, on a white page" },
  { background: "white", label: "White", detail: "White throughout" },
  { background: "transparent", label: "Transparent", detail: "No background. The text is outlined in white so it reads on any color" },
];

/** Compare With…'s entry that ends a comparison with another map (#1070). */
export const STOP_COMPARING = "Stop Comparing";

/** Compare With…'s entry for the page's own Compare controls. */
export const OWN_FIELDS = "Another Field of This File…";

/** The choices of Compare With… that are not a map, apart from any map id. */
const STOP = "stop:";
const OWN = "own:";

/** How Compare With… compares two maps (#1070). */
export const COMPARE_MODES: ReadonlyArray<{ mode: CompareMode; label: string; detail: string }> = [
  { mode: "sideBySide", label: "Side by Side", detail: "The two maps next to each other, zoomed, panned and probed together" },
  { mode: "difference", label: "Difference (A − B)", detail: "This map draws its field minus the other map's" },
];

/** The page's answer to a command. */
export interface CommandAnswer {
  refused?: string;
  text?: string;
  fields?: FieldChoice[];
}

/** The actions that need the page to have the focus: Copy Image writes to
 *  the clipboard, and Compare With… puts the focus on a control. */
const FOCUSING: readonly PanelAction[] = ["copyImage", "compare"];

/** How long a page has to answer. It answers at once; this only ends the
 *  wait on one that never will, such as a page closed meanwhile. */
const ANSWER_MS = 10_000;

/** The argument the Get Started walkthrough's buttons pass a map command
 *  (#1069): run on the map last used when no map is the active editor. The
 *  walkthrough is the active editor when its button is pressed, and the map
 *  it opened is beside it, so without this the command would find no map. */
export interface RecentMapArg {
  recentMap: true;
}

/** Whether a command was passed {@link RecentMapArg}. */
export function asksRecentMap(arg: unknown): boolean {
  return typeof arg === "object" && arg !== null && (arg as { recentMap?: unknown }).recentMap === true;
}

/** How long a command passed {@link RecentMapArg} waits for the map it
 *  brought forward to become the active editor. */
const REVEAL_MS = 2_000;

/** What a command says when there is no map to run it on. */
export function noMapText(title: string): string {
  return `Fieldglass: ${title} works on a map Fieldglass draws. Open a file in Fieldglass, or click its tab, first.`;
}

/** Finds the active map and asks its page to run a command. */
export class PanelCommandRunner {
  private nextId = 1;
  private readonly waiting = new Map<number, { panel: vscode.WebviewPanel; answer: (a: CommandAnswer | "closed" | undefined) => void }>();
  private readonly heard = new WeakSet<vscode.WebviewPanel>();
  /** The map panel last active, for a command passed {@link RecentMapArg}. */
  private recent: vscode.WebviewPanel | undefined;

  /** `maps` lists every open map panel. `views` are the open maps Compare
   *  With… offers beside the page's own fields (#1070); none offers only
   *  those. */
  constructor(
    private readonly maps: () => Iterable<vscode.WebviewPanel>,
    private readonly views?: CompareViews,
  ) {}

  /** Hear `panel`'s answers. Called for every map panel as it opens. */
  listen(panel: vscode.WebviewPanel): void {
    if (this.heard.has(panel)) return;
    this.heard.add(panel);
    if (panel.active) this.recent = panel;
    const viewState = panel.onDidChangeViewState((e) => {
      if (e.webviewPanel.active) this.recent = panel;
    });
    const listening = panel.webview.onDidReceiveMessage((m: unknown) => {
      const msg = m as { type?: unknown; id?: unknown } | null;
      if (!msg || msg.type !== "commandDone" || typeof msg.id !== "number") return;
      const asked = this.waiting.get(msg.id);
      // An answer is taken only from the panel asked.
      if (!asked || asked.panel !== panel) return;
      this.waiting.delete(msg.id);
      const a = m as { refused?: unknown; text?: unknown; fields?: unknown };
      asked.answer({
        refused: typeof a.refused === "string" ? a.refused : undefined,
        text: typeof a.text === "string" ? a.text : undefined,
        fields: Array.isArray(a.fields) ? (a.fields as FieldChoice[]) : undefined,
      });
    });
    panel.onDidDispose(() => {
      listening.dispose();
      viewState.dispose();
      if (this.recent === panel) this.recent = undefined;
      for (const [id, asked] of this.waiting) {
        if (asked.panel !== panel) continue;
        this.waiting.delete(id);
        asked.answer("closed");
      }
    });
  }

  /** The map panel the user is on, if any. */
  active(): vscode.WebviewPanel | undefined {
    for (const panel of this.maps()) if (panel.active) return panel;
    return undefined;
  }

  /** The map a command runs on: the active one; or, when `recentMap` and no
   *  map is active, the one last active, brought forward with the focus, so
   *  it is the active editor for the rest of the command. `undefined`, with
   *  the user told why, when there is none. */
  private async target(title: string, recentMap: boolean): Promise<vscode.WebviewPanel | undefined> {
    const active = this.active();
    if (active) return active;
    const open = [...this.maps()];
    const recent = recentMap ? (this.recent && open.includes(this.recent) ? this.recent : open[open.length - 1]) : undefined;
    if (!recent) {
      void vscode.window.showInformationMessage(noMapText(title));
      return undefined;
    }
    recent.reveal(recent.viewColumn, false);
    if (!recent.active) {
      await new Promise<void>((resolve) => {
        const timer = setTimeout(done, REVEAL_MS);
        const watching = recent.onDidChangeViewState((e) => {
          if (e.webviewPanel.active) done();
        });
        const closing = recent.onDidDispose(done);
        function done(): void {
          clearTimeout(timer);
          watching.dispose();
          closing.dispose();
          resolve();
        }
      });
      // The map may have closed while it was coming forward; its page can
      // no longer answer.
      if (![...this.maps()].includes(recent)) {
        void vscode.window.showInformationMessage(noMapText(title));
        return undefined;
      }
    }
    return recent;
  }

  /** Ask the active map's page to run `action`, and resolve to its answer.
   *  `undefined`, with the user told why, when there is no active map or
   *  its page did not answer. */
  async ask(
    title: string,
    action: PanelAction,
    extra: Record<string, unknown> = {},
    // Run on the map last used when none is active (#1069).
    recentMap = false,
  ): Promise<CommandAnswer | undefined> {
    const panel = await this.target(title, recentMap);
    if (!panel) return undefined;
    // The page writes to the clipboard, and moves the focus to a control,
    // only once it has the focus itself, which a command run from the
    // palette or the title bar has taken from it.
    if (FOCUSING.includes(action)) panel.reveal(panel.viewColumn, false);
    const id = this.nextId++;
    const answered = new Promise<CommandAnswer | "closed" | undefined>((resolve) => {
      const timer = setTimeout(() => {
        if (this.waiting.delete(id)) resolve(undefined);
      }, ANSWER_MS);
      this.waiting.set(id, {
        panel,
        answer: (a) => {
          clearTimeout(timer);
          resolve(a);
        },
      });
    });
    // Not awaited before the answer: on VS Code 1.85, a message posted to a
    // page loading again after it was hidden is delivered, but its
    // `postMessage` never settles, and the command never finished (#2682).
    // The answer's timer bounds the wait either way.
    const unsent = () => {
      this.waiting.get(id)?.answer(undefined);
      this.waiting.delete(id);
    };
    panel.webview.postMessage({ type: "runCommand", id, action, ...extra }).then((posted) => {
      if (!posted) unsent();
    }, unsent);
    const answer = await answered;
    // The map was closed while it ran the command: the user closed it, and
    // needs no word about it.
    if (answer === "closed") return undefined;
    if (!answer) {
      void vscode.window.showWarningMessage(`Fieldglass: the map didn't answer ${title}. Try again once it has drawn.`);
      return undefined;
    }
    if (answer.refused) {
      void vscode.window.showInformationMessage(`Fieldglass: ${answer.refused}`);
      return undefined;
    }
    return answer;
  }

  /** Register every map command. */
  register(): vscode.Disposable[] {
    const byCommand = new Map(PANEL_COMMANDS.map((c) => [c.command, c]));
    const simple = PANEL_COMMANDS.filter(
      (c) => ![
        "fieldglass.renderVariable",
        "fieldglass.exportImage",
        "fieldglass.copyProbeValue",
        "fieldglass.compareWith",
      ].includes(c.command),
    );
    return [
      ...simple.map((c) =>
        vscode.commands.registerCommand(c.command, async (arg?: unknown) => (await this.ask(c.title, c.action, {}, asksRecentMap(arg))) !== undefined),
      ),
      vscode.commands.registerCommand("fieldglass.exportImage", (background?: unknown) =>
        this.exportImage(byCommand.get("fieldglass.exportImage")!.title, background),
      ),
      vscode.commands.registerCommand("fieldglass.renderVariable", (field?: unknown) =>
        this.renderVariable(byCommand.get("fieldglass.renderVariable")!.title, field),
      ),
      vscode.commands.registerCommand("fieldglass.copyProbeValue", () =>
        this.copyProbeValue(byCommand.get("fieldglass.copyProbeValue")!.title),
      ),
      vscode.commands.registerCommand("fieldglass.compareWith", () =>
        this.compareWith(byCommand.get("fieldglass.compareWith")!.title),
      ),
      vscode.commands.registerCommand(EXPORT_COMMAND, (arg?: unknown) => this.exportMenu(asksRecentMap(arg))),
    ];
  }

  /** Export…: pick an export, then run its command, which runs on the map
   *  now active. With `recentMap`, the map last used is brought forward
   *  first when none is active (#1069). */
  private async exportMenu(recentMap = false): Promise<boolean> {
    if (!(await this.target("Export…", recentMap))) return false;
    const picked = await vscode.window.showQuickPick(
      EXPORT_MENU.map((e) => ({ label: e.label, detail: e.detail, command: e.command })),
      { title: "Export", placeHolder: "What to export from this map" },
    );
    if (!picked) return false;
    return (await vscode.commands.executeCommand<boolean>(picked.command)) === true;
  }

  /** Export Image…: the PNG on the background named, or picked. */
  private async exportImage(title: string, background: unknown): Promise<boolean> {
    let chosen: ExportBackground | undefined = isExportBackground(background) ? background : undefined;
    if (!chosen) {
      if (!this.active()) {
        void vscode.window.showInformationMessage(noMapText(title));
        return false;
      }
      const picked = await vscode.window.showQuickPick(
        BACKGROUND_ITEMS.map((b) => ({ ...b })),
        { title: "Export Image", placeHolder: "The PNG's background" },
      );
      if (!picked) return false;
      chosen = picked.background;
    }
    return (await this.ask(title, "exportImage", { background: chosen })) !== undefined;
  }

  /** Render Variable…: pick one of the fields the map can draw, or draw the
   *  one named by its key. */
  private async renderVariable(title: string, field: unknown): Promise<boolean> {
    let key = typeof field === "string" ? field : undefined;
    if (key === undefined) {
      const listed = await this.ask(title, "listFields");
      const fields = listed?.fields ?? [];
      if (!listed) return false;
      const picked = await vscode.window.showQuickPick(
        fields.map((f) => ({
          label: f.label,
          description: f.description,
          detail: f.current ? "Drawn now" : undefined,
          key: f.key,
        })),
        { title: "Render Variable", placeHolder: "The field to draw", matchOnDescription: true },
      );
      if (!picked) return false;
      key = picked.key;
    }
    return (await this.ask(title, "drawField", { field: key })) !== undefined;
  }

  /** Compare With…: another field of this file, in the page's Compare
   *  controls, or another open map (#1070), side by side or as a difference.
   *  With no other map open it is the page's controls, as before. */
  private async compareWith(title: string): Promise<boolean> {
    const panel = this.active();
    const views = this.views;
    if (!panel || !views) return (await this.ask(title, "compare")) !== undefined;
    const offered = views.offer(panel);
    const comparing = views.comparing(panel);
    if (offered.length === 0 && !comparing) return (await this.ask(title, "compare")) !== undefined;
    type Item = vscode.QuickPickItem & { choice: string };
    const items: Item[] = [
      ...(comparing ? [{ label: STOP_COMPARING, detail: "Each map shows its own field, on its own", choice: STOP }] : []),
      { label: OWN_FIELDS, detail: "Pick Field B and the operation in this map's Compare controls", choice: OWN },
      ...offered.map((v) => ({
        label: v.title,
        description: v.label ?? "nothing drawn",
        detail: v.refusal ?? "On the same grid",
        choice: v.id,
      })),
    ];
    const picked = await vscode.window.showQuickPick(items, {
      title: "Compare With",
      placeHolder: "Another field of this file, or another open map",
      matchOnDescription: true,
    });
    if (!picked) return false;
    if (picked.choice === STOP) return views.stop(panel);
    if (picked.choice === OWN) return (await this.ask(title, "compare")) !== undefined;
    const how = await vscode.window.showQuickPick(
      COMPARE_MODES.map((m) => ({ ...m })),
      { title: `Compare With ${picked.label}`, placeHolder: "How to compare the two maps" },
    );
    if (!how) return false;
    const refused = views.start(panel, picked.choice, how.mode);
    if (refused !== null) {
      void vscode.window.showInformationMessage(`Fieldglass: ${refused}`);
      return false;
    }
    return true;
  }

  /** Copy Value at Probe: the reading under the last click, as the probe
   *  readout shows it, onto the clipboard. */
  private async copyProbeValue(title: string): Promise<boolean> {
    const answer = await this.ask(title, "probeValue");
    if (!answer || answer.text === undefined) return false;
    await vscode.env.clipboard.writeText(answer.text);
    vscode.window.setStatusBarMessage(`Fieldglass: copied ${answer.text}`, 4000);
    return true;
  }
}
