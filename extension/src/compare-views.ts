// Compare With… across open maps (#1070).
//
// Owner decision on #1070 (2026-12-10): any open Fieldglass map can be
// compared with another one whose field is on the same grid, including a map
// of another file. Two views, not layers: the two maps stay two panels.
//
// - Side by side: the two panels sit next to each other, and a change of map
//   window or projection in one, or a click that reads a value, is made in
//   the other too.
// - Difference: the map compared from draws its field minus the other map's,
//   in the colors a difference takes (#1972). Its page sends a Compare rider
//   naming the other map, which the host reads into that map's file and field
//   at each request, so the difference follows a field picked there.
//
// Two fields that are not on one grid are refused, in the words a combine of
// them is refused with (`Handle.gridMismatch`). Regridding one onto the other,
// swipe, opacity and a spy lens are #2002.

import * as vscode from "vscode";

import type { CombineOp, GridField, Handle } from "./native";

/** The operation a difference with another map draws: this map's field
 *  minus the other's. */
export const DIFFERENCE_OP: CombineOp = "a_minus_b";

/** A map another can be compared with. */
export interface MapView {
  panel: vscode.WebviewPanel;
  /** What a list names the map by: its file's name. */
  name(): string;
  /** The file the panel reads now; none once it cannot be read. */
  handle(): Handle | undefined;
  /** The field the panel shows now, and how a list names it; `null` while
   *  it shows none. */
  drawn(): { field: GridField; label: string; units: string | null } | null;
  /** The editor the panel is, as its tab names it: the file and the custom
   *  editor's view type. None for a panel of its own (a render panel or a
   *  store's page), which has no editor's tab. */
  editor?(): EditorTab | undefined;
}

/** What names an editor's tab: its file and its custom editor's view type. */
export interface EditorTab {
  uri: vscode.Uri;
  viewType: string;
}

/** What a page sends, and is told back, for a difference with another map:
 *  the operation, the other map's id, and the words its status line names
 *  that map by. */
export interface CrossRider {
  op: CombineOp;
  view: string;
  caption: string;
}

/** A difference with another map as a request's rider resolves now: that
 *  map's field and file, and what the page is told back. */
export interface CrossCompare {
  op: CombineOp;
  b: GridField;
  fileB: Handle;
  /** B's units as its map states them, which the summary of the difference
   *  is said in when they are A's (#1059). */
  unitsB: string | null;
  echo: CrossRider;
}

/** Whether a resolved Compare rider is a difference with another map. */
export function isCross(compare: unknown): compare is CrossCompare {
  return typeof compare === "object" && compare !== null && "fileB" in compare;
}

/** How two maps are compared. */
export type CompareMode = "sideBySide" | "difference";

/** One map Compare With… offers. */
export interface OfferedView {
  id: string;
  /** The panel's tab title. */
  title: string;
  /** The field it shows, or `null` for none. */
  label: string | null;
  /** Why it can't be compared with the map asking, or `null` when it can. */
  refusal: string | null;
}

/** What a page is told about a comparison it is part of. */
export type CompareMessage =
  | { type: "compareWith"; rider: CrossRider }
  | { type: "compareEnded"; reason: string | null }
  | { type: "compareFollow" }
  | { type: "linkedCamera"; camera: Camera }
  | { type: "linkedProbe"; fx: number; fy: number };

/** The part of a render request two linked maps share: the map they are
 *  drawn on, and the window of it shown. */
export interface Camera {
  projection: unknown;
  projectionPreset: unknown;
  centerLat: unknown;
  centerLon: unknown;
  boundsLatMin: unknown;
  boundsLatMax: unknown;
  boundsLonMin: unknown;
  boundsLonMax: unknown;
}

/** The camera a render request asks for. */
export function cameraOf(m: Record<string, unknown>): Camera {
  return {
    projection: m.projection,
    projectionPreset: m.projectionPreset,
    centerLat: m.centerLat,
    centerLon: m.centerLon,
    boundsLatMin: m.boundsLatMin,
    boundsLatMax: m.boundsLatMax,
    boundsLonMin: m.boundsLonMin,
    boundsLonMax: m.boundsLonMax,
  };
}

/** Said when the map a difference is drawn with has been closed. */
export const COMPARED_MAP_CLOSED = "The map this one was compared with was closed, so it shows its own field again.";

/** The open maps and how they are compared. */
export class CompareViews {
  private next = 1;
  /** Told apart from the ids of an earlier window: a page loaded again
   *  after a reload asks for the id it was given then, which must not name
   *  another map now. */
  private readonly session = Date.now().toString(36);
  /** The map each page was last told it can't draw a difference with. */
  private readonly told = new WeakMap<vscode.WebviewPanel, string>();
  private readonly views = new Map<string, MapView>();
  private readonly ids = new Map<vscode.WebviewPanel, string>();
  /** Each side-by-side map's partner, both ways. */
  private readonly partners = new Map<vscode.WebviewPanel, vscode.WebviewPanel>();
  /** The camera a side-by-side pair shares, one object held for both: the
   *  last one the user moved either map to. A map that draws another as
   *  told, because a move of its own crossed the one it was told of, is
   *  told it again, once per camera; a page loaded again is told it
   *  whenever it asks for another. */
  private readonly shared = new Map<vscode.WebviewPanel, SharedCamera>();
  /** The camera each map last asked for. */
  private readonly cameras = new Map<vscode.WebviewPanel, Camera>();
  /** The map each map draws a difference with, as its last render asked. */
  private readonly differencing = new Map<vscode.WebviewPanel, string>();
  /** The field of the other map each difference was last drawn with: a
   *  click or the contours read the picture on screen, not a field the
   *  other map moved to since, until the difference is drawn again. */
  private readonly pinned = new Map<
    vscode.WebviewPanel,
    { view: string; b: GridField; fileB: Handle; unitsB: string | null; echo: CrossRider }
  >();
  /** The field each map showed when the maps differencing with it were last
   *  told, so they redraw only when it changes. */
  private readonly followed = new Map<vscode.WebviewPanel, string>();

  /** `opLabel` names an operation as the Compare picker does. */
  constructor(private readonly opLabel: (op: CombineOp) => string) {}

  /** Offer `view` to Compare With… for as long as its panel is open. */
  add(view: MapView): vscode.Disposable {
    const id = `map-${this.session}-${this.next++}`;
    this.views.set(id, view);
    this.ids.set(view.panel, id);
    return { dispose: () => this.closed(view.panel) };
  }

  /** The map `panel` shows, if it is one. */
  private viewOf(panel: vscode.WebviewPanel): MapView | undefined {
    const id = this.ids.get(panel);
    return id === undefined ? undefined : this.views.get(id);
  }

  /** Whether `panel` is being compared with another map now. */
  comparing(panel: vscode.WebviewPanel): boolean {
    return this.partners.has(panel) || this.differencing.has(panel);
  }

  /** The maps `panel` can be compared with, each with why not when it can't;
   *  none while it draws nothing, which its page says itself. */
  offer(panel: vscode.WebviewPanel): OfferedView[] {
    const own = this.viewOf(panel);
    if (!own || !own.drawn()) return [];
    const offered: OfferedView[] = [];
    for (const [id, view] of this.views) {
      if (view.panel === panel) continue;
      const drawn = view.drawn();
      offered.push({
        id,
        title: view.name(),
        label: drawn?.label ?? null,
        refusal: this.refusal(own, view),
      });
    }
    return offered;
  }

  /** Why `own`'s field can't be compared with `other`'s, or `null`. */
  private refusal(own: MapView, other: MapView): string | null {
    const a = own.drawn();
    const b = other.drawn();
    if (!a) return "Nothing is drawn on this map yet.";
    if (!b) return `Nothing is drawn on ${other.name()} yet.`;
    const fileA = own.handle();
    const fileB = other.handle();
    if (!fileA) return "This map's file can no longer be read.";
    if (!fileB) return `The file of ${other.name()} can no longer be read.`;
    try {
      const why = fileA.gridMismatch(a.field, fileB, b.field);
      return why === null ? null : sentence(why);
    } catch (err) {
      return sentence(err instanceof Error ? err.message : String(err));
    }
  }

  /** Compare `panel` with the map `id` in `mode`; `null` once begun, or why
   *  not. Either map's earlier comparison ends. */
  start(panel: vscode.WebviewPanel, id: string, mode: CompareMode): string | null {
    const own = this.viewOf(panel);
    const other = this.views.get(id);
    if (!own) return "This panel draws no map to compare.";
    if (!other || other.panel === panel) return "That map is no longer open.";
    const refused = this.refusal(own, other);
    if (refused !== null) return `${other.name()} can't be compared with this map: ${refused}`;
    this.stop(panel);
    if (mode === "difference") {
      post(panel, { type: "compareWith", rider: { op: DIFFERENCE_OP, view: id, caption: this.caption(DIFFERENCE_OP, own, other, id) } });
      return null;
    }
    // Beside the map asking, unless it is on screen beside it already.
    if (other.panel.visible && other.panel.viewColumn !== panel.viewColumn) {
      this.link(own, other);
      other.panel.reveal(other.panel.viewColumn, true);
      return null;
    }
    // A second editor of the other map's file on screen beside is the one
    // the user sees: `reveal` would only bring it forward (#2723).
    const copy = this.copies(own, other).find((c) => c.panel.visible && c.panel.viewColumn !== panel.viewColumn);
    if (copy) {
      this.link(own, copy, other);
      return null;
    }
    this.link(own, other);
    revealBeside(other.panel, other.editor?.(), other.panel.viewColumn, panel.viewColumn, (column) => this.broughtForward(own, other, column));
    return null;
  }

  /** Side by side `own` and `other`, which shows the map `picked` (by
   *  default itself): a third map beside `other` loses it, and is told, and
   *  `other` is told the camera `own` asked for last. When `other` is a
   *  copy drawing another field than `picked`, the user is told which. */
  private link(own: MapView, other: MapView, picked: MapView = other): void {
    const panel = own.panel;
    const third = this.partners.get(other.panel);
    if (this.unlink(other.panel) && third) {
      const was = this.viewOf(third)?.name() ?? "A map";
      void vscode.window.showInformationMessage(
        `Fieldglass: ${was} is no longer side by side with ${other.name()}, which is now beside ${own.name()}.`,
      );
    }
    this.partners.set(panel, other.panel);
    this.partners.set(other.panel, panel);
    const camera = this.cameras.get(panel);
    if (camera) this.share(other.panel, camera);
    const shows = other.drawn();
    const asked = picked.drawn();
    if (other !== picked && shows && asked && JSON.stringify(shows.field) !== JSON.stringify(asked.field)) {
      void vscode.window.showInformationMessage(
        `Fieldglass: ${other.name()} is open twice, and Side by Side links the copy on screen beside ${own.name()}, which shows ${shows.label}.`,
      );
    }
  }

  /** The other editors of `other`'s file, as its tab names it, that `own`
   *  can be compared with. A panel of its own (a render panel) has none. */
  private copies(own: MapView, other: MapView): MapView[] {
    const editor = other.editor?.();
    if (!editor) return [];
    const key = tabKey(editor);
    return [...this.views.values()].filter((v) => {
      const e = v.editor?.();
      return v !== other && v !== own && e !== undefined && tabKey(e) === key && this.refusal(own, v) === null;
    });
  }

  /** Side by Side brought forward, in `column`, a second editor of the file
   *  of `other`, which it linked with `own`, and opened no tab for `other`
   *  (#2723): that copy is the one beside `own` now. */
  private broughtForward(own: MapView, other: MapView, column: vscode.ViewColumn | undefined): void {
    if (this.partners.get(own.panel) !== other.panel) return;
    const copy = this.copies(own, other).find((c) => c.panel.viewColumn === column);
    if (!copy) {
      void vscode.window.showInformationMessage(
        `Fieldglass: ${other.name()} is open twice. The copy on screen can't be compared with ${own.name()}, so Side by Side links the hidden copy you picked.`,
      );
      return;
    }
    this.unlink(own.panel);
    this.link(own, copy, other);
  }

  /** End what `panel` is compared in: its side by side, and a difference it
   *  draws. Whether there was one. */
  stop(panel: vscode.WebviewPanel): boolean {
    const linked = this.unlink(panel);
    const differencing = this.differencing.delete(panel);
    this.pinned.delete(panel);
    if (differencing) post(panel, { type: "compareEnded", reason: null });
    return linked || differencing;
  }

  private unlink(panel: vscode.WebviewPanel): boolean {
    const other = this.partners.get(panel);
    if (!other) return false;
    this.partners.delete(panel);
    this.partners.delete(other);
    this.shared.delete(panel);
    this.shared.delete(other);
    return true;
  }

  /** The Compare rider of a request from `panel`, when it names another map:
   *  that map's field and file. A render reads them now, and anything else
   *  the request reads, a click or the contours, reads the ones the picture
   *  on screen was drawn with. A string says why it can't be drawn;
   *  `undefined` is a rider of the page's own file, or none. */
  rider(panel: vscode.WebviewPanel, req: unknown, render = false): CrossCompare | string | undefined {
    const c = (req as { compare?: { op?: unknown; view?: unknown } } | null)?.compare;
    if (!c || typeof c.view !== "string") return undefined;
    if (c.op !== DIFFERENCE_OP) return `Fieldglass draws a difference with another map as A − B, not ${String(c.op)}.`;
    const op: CombineOp = DIFFERENCE_OP;
    const other = this.views.get(c.view);
    if (!other || other.panel === panel) {
      // Each request the page sent before it hears names the map; it is
      // told once.
      if (this.told.get(panel) !== c.view) {
        this.told.set(panel, c.view);
        this.ended(panel, COMPARED_MAP_CLOSED);
      }
      return COMPARED_MAP_CLOSED;
    }
    const pin = this.pinned.get(panel);
    if (!render && pin && pin.view === c.view) return { op, b: pin.b, fileB: pin.fileB, unitsB: pin.unitsB, echo: pin.echo };
    const b = other.drawn();
    const fileB = other.handle();
    if (!b) return `Nothing is drawn on ${other.name()} to compare with.`;
    if (!fileB) return `The file of ${other.name()} can no longer be read.`;
    const own = this.viewOf(panel);
    const echo = { op, view: c.view, caption: own ? this.caption(op, own, other, c.view) : this.opLabel(op) };
    if (render) this.pinned.set(panel, { view: c.view, b: b.field, fileB, unitsB: b.units, echo });
    return { op, b: b.field, fileB, unitsB: b.units, echo };
  }

  /** What `panel`'s page asked for, once its panel admitted it: the camera
   *  and click a side-by-side partner follows, and which map a difference is
   *  drawn with. */
  heard(panel: vscode.WebviewPanel, m: { type: string } & Record<string, unknown>): void {
    if (m.type === "ready" || m.type === "rerenderRequest") {
      const c = m.compare as { view?: unknown } | null | undefined;
      if (c && typeof c.view === "string") this.differencing.set(panel, c.view);
      else {
        this.differencing.delete(panel);
        this.pinned.delete(panel);
      }
      const camera = cameraOf(m);
      this.cameras.set(panel, camera);
      const other = this.partners.get(panel);
      if (!other) return;
      const pair = this.shared.get(panel);
      const key = keyOf(camera);
      if (m.type === "rerenderRequest" && m.linked !== true) {
        // The user moved this map, or changed something else on it.
        if (!pair || pair.key !== key) this.share(other, camera);
        return;
      }
      // A page loaded again, or one drawing the camera it was told: one
      // that asks for another is told the pair's again. A map is never
      // told a camera it asked for as told, so the two can't pass one back
      // and forth.
      if (!pair || pair.key === key) return;
      if (m.type === "ready") post(panel, { type: "linkedCamera", camera: pair.camera });
      else if (!pair.resent.has(panel)) {
        pair.resent.add(panel);
        post(panel, { type: "linkedCamera", camera: pair.camera });
      }
      return;
    }
    if (m.type === "probeRequest" && m.linked !== true) {
      const other = this.partners.get(panel);
      const { fx, fy } = m;
      if (other && typeof fx === "number" && typeof fy === "number") post(other, { type: "linkedProbe", fx, fy });
    }
  }

  /** `panel` drew a field: a map drawing a difference with it draws again
   *  when that field is another. */
  drew(panel: vscode.WebviewPanel): void {
    const view = this.viewOf(panel);
    const id = this.ids.get(panel);
    const drawn = view?.drawn();
    if (!view || id === undefined || !drawn) return;
    const key = JSON.stringify(drawn.field);
    const before = this.followed.get(panel);
    this.followed.set(panel, key);
    if (before === undefined || before === key) return;
    for (const [a, with_] of this.differencing) {
      if (with_ === id) post(a, { type: "compareFollow" });
    }
  }

  /** `camera` is now the one `to` and its partner share: `to` is told it,
   *  unless it asked for it last. */
  private share(to: vscode.WebviewPanel, camera: Camera): void {
    const from = this.partners.get(to);
    if (!from) return;
    const pair: SharedCamera = { key: keyOf(camera), camera, resent: new Set() };
    this.shared.set(to, pair);
    this.shared.set(from, pair);
    const known = this.cameras.get(to);
    if (known && keyOf(known) === pair.key) return;
    post(to, { type: "linkedCamera", camera });
  }

  /** A difference `panel` draws can't be drawn any more: its page draws its
   *  own field again, and the user is told why. */
  private ended(panel: vscode.WebviewPanel, reason: string): void {
    this.differencing.delete(panel);
    this.pinned.delete(panel);
    post(panel, { type: "compareEnded", reason });
    void vscode.window.showInformationMessage(`Fieldglass: ${reason}`);
  }

  /** `panel` closed. */
  private closed(panel: vscode.WebviewPanel): void {
    const id = this.ids.get(panel);
    this.unlink(panel);
    this.ids.delete(panel);
    this.cameras.delete(panel);
    this.differencing.delete(panel);
    this.pinned.delete(panel);
    this.followed.delete(panel);
    if (id === undefined) return;
    this.views.delete(id);
    for (const [a, with_] of [...this.differencing]) {
      if (with_ === id) {
        this.told.set(a, id);
        this.ended(a, COMPARED_MAP_CLOSED);
      }
    }
  }

  /** How `own`'s page names a difference with `other`, the map `id`. */
  private caption(op: CombineOp, own: MapView, other: MapView, id: string): string {
    const a = own.drawn();
    const b = other.drawn();
    // A difference the other map draws is not what is subtracted: its
    // field is.
    const showsDifference = [...this.differencing.entries()].some(([p, with_]) => p === other.panel && with_ !== id);
    return differenceCaption(this.opLabel(op), other.name(), a?.units ?? null, b, showsDifference);
  }
}

/** The camera a side-by-side pair shares, and the maps told it again. */
interface SharedCamera {
  key: string;
  camera: Camera;
  resent: Set<vscode.WebviewPanel>;
}

/** Spellings of one unit that say nothing differs: kelvin and degrees
 *  Celsius as CF and GRIB tables write them. Others are compared as
 *  written. */
const UNIT_SPELLINGS: Record<string, string> = {
  k: "K",
  kelvin: "K",
  degk: "K",
  degc: "degC",
  deg_c: "degC",
  degree_c: "degC",
  degrees_c: "degC",
  "°c": "degC",
  celsius: "degC",
  degree_celsius: "degC",
  degrees_celsius: "degC",
};

function unitKey(units: string | null): string | null {
  if (units === null) return null;
  return UNIT_SPELLINGS[units.toLowerCase()] ?? units;
}

/** Whether a combined map's figures are in A's units (#1059): when B states
 *  the same unit, however spelled ({@link UNIT_SPELLINGS}), as the "units
 *  differ" caption compares them. Not when either field leaves its units
 *  unstated, since a combine converts nothing, and not for a ratio, which
 *  of two fields in one unit has none of its own. */
export function combinedInUnitsOfA(op: string, unitsA: string | null, unitsB: string | null): boolean {
  const ua = unitsA?.trim() || null;
  const ub = unitsB?.trim() || null;
  if (op === "ratio" || ua === null || ub === null) return false;
  return unitKey(ua) === unitKey(ub);
}

function keyOf(camera: Camera): string {
  return JSON.stringify(camera);
}

/** How a difference names map B: the operation, B's field and file, that
 *  it is B's own field when B shows a difference of its own, and the two
 *  units when they differ, which a difference does not convert (#1070). */
export function differenceCaption(
  opLabel: string,
  nameB: string,
  unitsA: string | null,
  b: { label: string; units: string | null } | null,
  bShowsDifference: boolean,
): string {
  const parts = [`${opLabel}, B: ${b?.label ? `${b.label} in ` : ""}${nameB}`];
  if (bShowsDifference) parts.push("B's own field");
  const ua = unitsA?.trim() || null;
  const ub = b?.units?.trim() || null;
  if (unitKey(ua) !== unitKey(ub)) parts.push(`units differ: ${ua ?? "none"} vs ${ub ?? "none"}`);
  return parts.join(" · ");
}


/** `text` as a sentence: a capital first, a full stop last. */
function sentence(text: string): string {
  const t = text.trim();
  const capital = t.charAt(0).toUpperCase() + t.slice(1);
  return /[.!?]$/.test(capital) ? capital : `${capital}.`;
}

/** How long {@link revealBeside} watches for the tab it opens. */
const BESIDE_MS = 5_000;

/** Show `moved`, now in `column`, in the column beside the active one,
 *  `asking`, keeping the focus where it is.
 *
 *  `reveal` moves a webview panel, but an editor's panel (a custom editor)
 *  is opened in the other column as a second tab of the same editor, and
 *  its tab in `column` stays. The two tabs share one webview: a click on the
 *  one left behind takes the page there, and the tab beside stays blank
 *  (#2670). So when `moved` is the editor `editor`, the tab it left behind
 *  is closed once `moved` shows in the new tab, which its view state says
 *  just after the tab opens. A tab of the file the user opens meanwhile is
 *  another editor's, where `moved` never shows (#2732). A panel of its own
 *  has no `editor`: `reveal` moves it, and nothing is watched or closed.
 *
 *  When `column` is the one beside, `reveal` brings `moved` forward there
 *  and opens no tab. The editor can be open twice, and when the column
 *  beside holds a second editor of the file behind another tab, `reveal`
 *  brings that one forward instead: `broughtForward` is told its column.
 *  Either way nothing is closed then, nor later (#2723, #2732). When the
 *  column beside shows a second editor of the file already, `reveal`
 *  changes no tab at all, so no tab coming forward after is taken for one
 *  it brought forward. */
function revealBeside(
  moved: vscode.WebviewPanel,
  editor: EditorTab | undefined,
  column: vscode.ViewColumn | undefined,
  asking: vscode.ViewColumn | undefined,
  broughtForward: (column: vscode.ViewColumn | undefined) => void,
): void {
  const key = editor ? tabKey(editor) : undefined;
  const before = column === undefined ? undefined : vscode.window.tabGroups.all.find((g) => g.viewColumn === column);
  if (key === undefined || !before || !before.tabs.some((t) => editorKey(t) === key)) {
    moved.reveal(vscode.ViewColumn.Beside, true);
    return;
  }
  // Only when an editor of the file is in front in another column already
  // can `reveal` change nothing, and then which column is beside decides.
  const inFront = vscode.window.tabGroups.all.some(
    (g) => g.viewColumn !== asking && g.activeTab !== undefined && editorKey(g.activeTab) === key,
  );
  if (!inFront) {
    watchBeside(moved, key, before, column, asking, true, broughtForward);
    return;
  }
  void besideColumn(asking).then(
    (beside) => {
      // Not known: a group in front could be the one beside, so no tab
      // coming forward is taken for one `reveal` brought.
      const unchanged = beside === null || (beside !== undefined && shows(beside, key));
      watchBeside(moved, key, before, column, asking, !unchanged, broughtForward);
    },
    () => watchBeside(moved, key, before, column, asking, false, broughtForward),
  );
}

/** Watch the tabs while `moved`, the editor whose tabs are `key`, is
 *  revealed beside `asking`, and reveal it; see {@link revealBeside}.
 *  `forward` says whether a tab of the editor coming forward can be one
 *  `reveal` brought. */
function watchBeside(
  moved: vscode.WebviewPanel,
  key: string,
  before: vscode.TabGroup,
  column: vscode.ViewColumn | undefined,
  asking: vscode.ViewColumn | undefined,
  forward: boolean,
  broughtForward: (column: vscode.ViewColumn | undefined) => void,
): void {
  // The group the tab is left in is found again by its tabs, not by its
  // column: a group the reveal adds before it renumbers it. Nor by the
  // object, which VS Code 1.85 makes anew on each change, and whose tabs it
  // then refuses to close ("Invalid tab not found").
  const shape = groupShape(before);
  let shown: vscode.Disposable | undefined;
  const done = (): void => {
    clearTimeout(timer);
    watching.dispose();
    gone.dispose();
    shown?.dispose();
  };
  const watching = vscode.window.tabGroups.onDidChangeTabs((e) => {
    // Once a tab of the editor has opened, the watch waits only for
    // `moved` to show in it, below.
    if (shown) return;
    const opened = e.opened.find((t) => editorKey(t) === key);
    if (!opened) {
      // A tab of the editor brought forward instead of one opened: `moved`
      // in its own column, when that is the one beside, or a second editor
      // of the file in another. `moved` stays where it was, and leaves no
      // tab behind. A tab of the file opened later is someone else's
      // (#2732). The group is told by the tab: `moved.viewColumn` still
      // names the old one here. A tab in `asking`'s column is not one
      // brought forward, as `reveal` shows nothing there; VS Code 1.85 can
      // report an unsaved tab there in front while it is hidden.
      const ahead = forward && e.changed.find((t) => editorKey(t) === key && t.isActive && t.group.viewColumn !== asking);
      if (!ahead) return;
      done();
      if (ahead.group.viewColumn !== column) broughtForward(ahead.group.viewColumn);
      return;
    }
    // The tab opened is the moved one only once `moved` shows in its
    // column. `moved.viewColumn` names the old column until its view state
    // comes, after this event on VS Code 1.85 and 1.151; the check is made
    // here too in case it comes first.
    const into = opened.group.viewColumn;
    const check = (): boolean => moved.viewColumn === into && (done(), closeLeft(into), true);
    if (!check()) shown = moved.onDidChangeViewState(check);
  });
  const closeLeft = (into: vscode.ViewColumn): void => {
    // Not `into`: the group `moved` now shows in can hold the same tabs
    // as the one it left (a second editor of the other file beside), and
    // its tab there is the one to keep.
    const left = vscode.window.tabGroups.all.filter((g) => g.viewColumn !== into && groupShape(g) === shape);
    // Two groups of the same tabs can't be told apart: none is closed.
    const tab = left.length === 1 ? left[0].tabs.find((t) => editorKey(t) === key) : undefined;
    if (!tab) {
      console.error("[Fieldglass] Side by Side could not find the tab it left behind, so it stays open.");
      return;
    }
    vscode.window.tabGroups.close(tab, true).then(undefined, (err: unknown) => {
      console.error("[Fieldglass] the tab left behind by Side by Side could not be closed:", err);
    });
  };
  const gone = moved.onDidDispose(done);
  const timer = setTimeout(done, BESIDE_MS);
  moved.reveal(vscode.ViewColumn.Beside, true);
}

/** The column `ViewColumn.Beside` opens in from `asking`: `undefined` for
 *  a group it adds, `null` when it can't be told. VS Code takes the group
 *  next to the active one in `workbench.editor.openSideBySideDirection`,
 *  or adds one; that is worked out here only for a layout of one row or
 *  one column of groups, numbered in order. */
async function besideColumn(asking: vscode.ViewColumn | undefined): Promise<vscode.ViewColumn | undefined | null> {
  const layout = await vscode.commands.executeCommand<{ orientation?: number; groups?: Array<{ groups?: unknown[] }> }>("vscode.getEditorLayout");
  const groups = layout?.groups;
  if (asking === undefined || !groups || groups.some((g) => (g.groups?.length ?? 0) > 0)) return null;
  // `orientation` 0 lays the groups out side by side, 1 one over another.
  const across = vscode.workspace.getConfiguration("workbench.editor").get("openSideBySideDirection") === "down" ? 1 : 0;
  if ((layout.orientation ?? 0) !== across) return undefined;
  return asking < groups.length ? asking + 1 : undefined;
}

/** Whether the group in `column` shows an editor whose tabs are `key`. */
function shows(column: vscode.ViewColumn, key: string): boolean {
  const active = vscode.window.tabGroups.all.find((g) => g.viewColumn === column)?.activeTab;
  return active !== undefined && editorKey(active) === key;
}

/** What tells an editor's tab from another's: its editor and file. A tab
 *  that is not an editor's has none. */
function editorKey(tab: vscode.Tab): string | undefined {
  return tab.input instanceof vscode.TabInputCustom ? tabKey(tab.input) : undefined;
}

/** The editor and file a tab names, as one key. */
function tabKey(editor: EditorTab): string {
  return `${editor.viewType}\n${editor.uri.toString()}`;
}

/** A group's tabs in order, each by what it shows. Not which is in front:
 *  VS Code 1.85 can still report an unsaved tab in front of its group when
 *  the other tab is, and then the group would not be found again. */
function groupShape(group: vscode.TabGroup): string {
  return JSON.stringify(group.tabs.map(tabIdentity));
}

function tabIdentity(tab: vscode.Tab): string {
  const input = tab.input;
  if (input instanceof vscode.TabInputCustom) return `custom:${input.viewType}:${input.uri.toString()}`;
  if (input instanceof vscode.TabInputText) return `text:${input.uri.toString()}`;
  if (input instanceof vscode.TabInputWebview) return `webview:${input.viewType}:${tab.label}`;
  return `other:${tab.label}`;
}

function post(panel: vscode.WebviewPanel, m: CompareMessage): void {
  void panel.webview.postMessage(m);
}
