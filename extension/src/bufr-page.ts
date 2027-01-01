// The editor's page for a BUFR file (#1998): its messages and subsets, one
// subset's report as a table, and one element of every report drawn at the
// stations.
//
// BUFR reads as reports, not fields (ADR-0020), so this page is its own
// rather than the render panel's: there is no grid to warp. The map still
// goes through the Rust drawing a field's map does: the addon places the
// stations on the same projections and overlays, and colors them through the
// same color range and palette (`pointsMap`, ADR-0006 decision 3). The page
// draws what it is handed.
//
// Each addon call is made in one place below (`BufrReader`), and each runs
// off the extension host's thread through the addon's `*Async` twin (#1085),
// under the page's signal: a page that goes away aborts its calls, and the
// file is closed once the last of them has settled (a lease each, as the
// render panel holds its handle). Only `open` stays on the host's thread,
// since the addon has no asynchronous open yet; it indexes the messages and
// reads none.
//
// It indexes columns by position and layers by a closed list of names, so
// eslint-plugin-security's object-injection rule is off for the file.
/* eslint-disable security/detect-object-injection */

import * as path from "path";
import * as vscode from "vscode";

import { anySignal } from "./abort-signals";
import type { ElementKey, PointFeatures, Report, ReportElements, ReportMessage } from "./api.generated";
import { HandleLeases } from "./handle-leases";
import { codiconStyles, escapeHtml, FOCUS_RING_CSS, nonce, pageScriptTags, THEME_CONTROLS_CSS } from "./html";
import type { FieldglassNative, Handle, MapPoints, PointsMap, ProjectedOverlay, RenderOptions } from "./native";
import { buildGraticule, loadVectorLayer, type OverlayGeometry } from "./overlay";
import { errorText as thrownText } from "./problems";
import { defaultColormap, mapDefaults, SETTING } from "./settings";
import {
  type BufrPageData,
  drawable,
  errorText,
  firstMeasured,
  type PageColormap,
  refusalText,
} from "./webview/bufr/shared";
import { MAP_PROJECTIONS } from "./webview/render-panel/shared";

/** The graticule's spacing on the station map, in degrees: the render
 *  panel's default. */
const GRATICULE_DEG = 30;

/** The projections the station map offers: plain latitude and longitude, the
 *  backdrop as stored, and the map targets. */
export const STATION_PROJECTIONS = ["source", ...MAP_PROJECTIONS.map((p) => p.value)];

/** The overlay layers the station map draws, by the name the page sends. */
export const STATION_LAYERS = ["coastlines", "borders", "graticule"] as const;
type StationLayer = (typeof STATION_LAYERS)[number];

/** The addon's BUFR calls, one place each, each off the extension host's
 *  thread under `signal` (#1085). */
const BufrReader = {
  messages: (h: Handle, signal: AbortSignal): Promise<ReportMessage[]> => h.reportMessagesAsync({ signal }),
  elements: (h: Handle, signal: AbortSignal): Promise<ReportElements> => h.reportElementsAsync({ signal }),
  featureTypes: (h: Handle, signal: AbortSignal): Promise<string[]> => h.featureTypesAsync({ signal }),
  report: (h: Handle, message: number, subset: number, signal: AbortSignal): Promise<Report> =>
    h.reportAsync(message, subset, { signal }),
  points: (h: Handle, element: ElementKey, signal: AbortSignal): Promise<PointFeatures> =>
    h.pointsAsync({ element }, { signal }),
  draw: (n: FieldglassNative, points: MapPoints, options: RenderOptions, signal: AbortSignal): Promise<PointsMap> =>
    n.pointsMapAsync(points, options, { signal }),
  overlay: (
    n: FieldglassNative,
    points: MapPoints,
    options: RenderOptions,
    lines: OverlayGeometry,
    signal: AbortSignal,
  ): Promise<ProjectedOverlay> => n.projectPointsOverlayAsync(points, options, lines, { signal }),
};

/** What the page asks the map to be drawn with. */
interface DrawRequest {
  element: ElementKey;
  projection: string;
  colormap: string;
  layers: Record<StationLayer, boolean>;
}

/** One open BUFR page. */
interface Open {
  handle: Handle;
  page: number;
  /** The elements read so far, by key, most recent last: an element's
   *  points are read once per open file, and a projection, colormap or
   *  layer change draws them again from here. A new file, or the same file
   *  changed, is a new `Open`. */
  read: Map<string, ReadElement>;
  /** Aborted when the page lets go of the file: its calls stop, and their
   *  answers are dropped. */
  stop: AbortController;
  /** The latest request of each kind: a newer one aborts the one before, so
   *  a run of quick picker changes leaves one drawing running, not one for
   *  each change (an element's read is part of its drawing). */
  latest: Map<RequestKind, AbortController>;
}

/** The requests a page makes, each superseding its own kind only. */
type RequestKind = "report" | "draw";

/** An element read at every report, ready to draw. */
interface ReadElement {
  points: MapPoints;
  /** What the page is sent with every drawing of it. */
  columns: Record<string, unknown>;
}

/** How many elements a page keeps read. Each holds a few numbers a report,
 *  so a file of 100,000 reports keeps a few megabytes an element. */
const READ_KEPT = 4;

/** Whether the user left an overlay setting at its default: the station map
 *  then draws coastlines and borders, since stations on an empty canvas
 *  can't be placed by eye. A setting the user set, either way, is kept. */
function layerDefault(name: string): boolean | undefined {
  const seen = vscode.workspace.getConfiguration("fieldglass").inspect<unknown>(name);
  const set = seen?.workspaceFolderValue ?? seen?.workspaceValue ?? seen?.globalValue;
  return typeof set === "boolean" ? set : undefined;
}

/** A request from the page, checked: the element, projection, colormap and
 *  layers it names, or `undefined` for one that names something else. */
function drawRequest(m: Record<string, unknown>, colormaps: ReadonlySet<string>): DrawRequest | undefined {
  const e = m.element as { descriptor?: unknown; rank?: unknown } | null | undefined;
  if (!e || !Number.isInteger(e.descriptor) || !Number.isInteger(e.rank)) return undefined;
  if (typeof m.projection !== "string" || !STATION_PROJECTIONS.includes(m.projection)) return undefined;
  if (typeof m.colormap !== "string" || !colormaps.has(m.colormap)) return undefined;
  const given = (m.layers ?? {}) as Record<string, unknown>;
  const layers = Object.fromEntries(STATION_LAYERS.map((l) => [l, given[l] === true])) as Record<StationLayer, boolean>;
  return { element: { descriptor: e.descriptor as number, rank: e.rank as number }, projection: m.projection, colormap: m.colormap, layers };
}

/** The editor pages of BUFR files. */
export class BufrPages {
  private readonly open = new Map<vscode.WebviewPanel, Open>();
  /** Who holds each page's handle: the page while it shows the file, and
   *  each call while it runs, so the file is closed only once nothing reads
   *  it. */
  private readonly leases = new HandleLeases<Handle>();

  /** Whether `panel` shows a BUFR page now. */
  owns(panel: vscode.WebviewPanel): boolean {
    return this.open.has(panel);
  }

  /** Let go of `panel`'s file, if it shows one: the panel closed, or shows
   *  another page now. */
  forget(panel: vscode.WebviewPanel): void {
    const was = this.open.get(panel);
    if (!was) return;
    this.open.delete(panel);
    was.stop.abort();
    this.leases.release(was.handle, was);
  }

  /** How many holders `panel`'s handle has: the page and each call still
   *  running, for tests. */
  holders(panel: vscode.WebviewPanel): number {
    const open = this.open.get(panel);
    return open ? this.leases.holderCount(open.handle) : 0;
  }

  /** Run `call` on `open`'s file under `signal`, holding the file until
   *  the call settles. */
  private async reading<T>(open: Open, signal: AbortSignal, call: (signal: AbortSignal) => Promise<T>): Promise<T> {
    const lease = {};
    this.leases.hold(open.handle, lease);
    try {
      return await call(signal);
    } finally {
      this.leases.release(open.handle, lease);
    }
  }

  /** A signal for a new request of `kind` on `open`: it aborts the one
   *  before of the same kind, and aborts with the page. (`anySignal`, not
   *  `AbortSignal.any`, which VS Code 1.85's Node lacks: #2682.) */
  private supersede(open: Open, kind: RequestKind): AbortSignal {
    open.latest.get(kind)?.abort(new Error(`replaced by a newer ${kind} request`));
    const mine = new AbortController();
    open.latest.set(kind, mine);
    return anySignal([open.stop.signal, mine.signal]);
  }

  /** Whether `open` is still `panel`'s page, so an answer is still wanted. */
  private current(panel: vscode.WebviewPanel, open: Open): boolean {
    return this.open.get(panel) === open && !open.stop.signal.aborted;
  }

  /** Write `panel`'s page for the BUFR file `bytes`, numbered `page`, once
   *  its messages and elements are read off the host's thread. A file that
   *  doesn't open is reported on the page itself. */
  async show(panel: vscode.WebviewPanel, native: FieldglassNative, uri: vscode.Uri, bytes: Uint8Array, page: number): Promise<void> {
    const first = !this.open.has(panel);
    this.forget(panel);
    if (first) panel.onDidDispose(() => this.forget(panel));
    const file = path.basename(uri.fsPath);
    let data: BufrPageData;
    try {
      const colormaps: PageColormap[] = native.colormaps().map((c) => ({ name: c.name, label: c.label, stops: c.stops }));
      data = {
        page,
        file,
        messages: [],
        elements: [],
        elementsSkipped: [],
        pointable: false,
        listError: null,
        colormaps,
        defaults: this.defaults(colormaps),
      };
    } catch (err) {
      // Nothing to build the page from: say why on a page of its own.
      panel.webview.html = statusHtml(panel.webview, `${file} can't be shown: ${thrownText(err)}`);
      return;
    }
    let open: Open | undefined;
    try {
      const handle = native.open(bytes);
      open = { handle, page, read: new Map(), stop: new AbortController(), latest: new Map() };
      this.leases.hold(handle, open);
      this.open.set(panel, open);
      const reading = open;
      panel.webview.html = statusHtml(panel.webview, `Reading ${file}…`);
      const [messages, elements, types] = await this.reading(reading, reading.stop.signal, (signal) =>
        Promise.all([
          BufrReader.messages(reading.handle, signal),
          BufrReader.elements(reading.handle, signal),
          BufrReader.featureTypes(reading.handle, signal),
        ]),
      );
      data.messages = messages;
      data.elements = elements.elements.filter(drawable);
      data.elementsSkipped = elements.skipped.map((s) => skippedLine(s.message, s.fromSubset, refusalText(s.refusal)));
      data.pointable = types.includes("point");
      data.defaults.element = data.pointable ? firstMeasured(data.elements) : null;
    } catch (err) {
      data.listError = thrownText(err);
    }
    // A page replaced or closed while it read writes nothing.
    if (open && !this.current(panel, open)) return;
    panel.webview.html = bufrPageHtml(panel.webview, data);
  }

  /** What a new page starts from: the map settings (#1062), with the
   *  coastlines and borders on unless the user turned them off. */
  private defaults(colormaps: readonly PageColormap[]): BufrPageData["defaults"] {
    const d = mapDefaults();
    const known = new Set(colormaps.map((c) => c.name));
    const colormap = defaultColormap(known, colormaps[0]?.name) ?? colormaps[0]?.name ?? "viridis";
    return {
      projection: d.projection,
      colormap,
      coastlines: layerDefault(SETTING.coastlines) ?? true,
      borders: layerDefault(SETTING.borders) ?? true,
      graticule: d.graticule,
      element: null,
    };
  }

  /** Answer a message from `panel`'s page. The answer is posted once its
   *  calls settle off the host's thread; the page drops one that a newer
   *  request overtook, by `seq`. */
  async receive(panel: vscode.WebviewPanel, native: FieldglassNative, m: Record<string, unknown>): Promise<void> {
    const open = this.open.get(panel);
    if (!open || m.page !== open.page) return;
    const seq = typeof m.seq === "number" ? m.seq : 0;
    // Nothing is posted to a page that went away meanwhile, nor for a
    // request a newer one of its kind replaced.
    const post = (signal: AbortSignal, reply: Record<string, unknown>) => {
      if (this.current(panel, open) && !signal.aborted) void panel.webview.postMessage({ ...reply, seq });
    };
    if (m.type === "report") {
      const { message, subset } = m;
      if (!Number.isInteger(message) || !Number.isInteger(subset)) return;
      const signal = this.supersede(open, "report");
      try {
        const report = await this.reading(open, signal, (s) =>
          BufrReader.report(open.handle, message as number, subset as number, s),
        );
        post(signal, { type: "report", message, subset, report });
      } catch (err) {
        post(signal, { type: "report", message, subset, error: refusedText(err) });
      }
      return;
    }
    if (m.type === "draw") {
      let ask: DrawRequest | undefined;
      try {
        ask = drawRequest(m, new Set(native.colormaps().map((c) => c.name)));
      } catch (err) {
        post(open.stop.signal, { type: "drawn", element: m.element, error: refusedText(err) });
        return;
      }
      if (!ask) return;
      const signal = this.supersede(open, "draw");
      try {
        post(signal, { type: "drawn", ...(await this.draw(native, open, ask, signal)) });
      } catch (err) {
        post(signal, { type: "drawn", element: ask.element, error: refusedText(err) });
      }
    }
  }

  /** Read the element `ask` names at every report and draw it. */
  private async draw(native: FieldglassNative, open: Open, ask: DrawRequest, signal: AbortSignal): Promise<Record<string, unknown>> {
    const { points, columns } = await this.readElement(open, ask.element, signal);
    // Replaced while its element was read: draw nothing.
    signal.throwIfAborted();
    const options: RenderOptions = { projection: ask.projection as RenderOptions["projection"], resampling: "nearest", colormap: ask.colormap };
    const [map, overlays] = await Promise.all([
      BufrReader.draw(native, points, options, signal),
      Promise.all(
        STATION_LAYERS.filter((l) => ask.layers[l]).map(async (layer) => {
          const lines = layer === "graticule" ? buildGraticule(GRATICULE_DEG) : loadVectorLayer(layer === "coastlines" ? "coastline" : "borders");
          const o = await BufrReader.overlay(native, points, options, lines, signal);
          return { layer, xy: Array.from(o.xy), segLengths: Array.from(o.segLengths) };
        }),
      ),
    ]);
    return {
      ...columns,
      width: map.width,
      height: map.height,
      x: Array.from(map.x),
      y: Array.from(map.y),
      rgba: Array.from(map.rgba),
      range: map.range,
      overlays,
    };
  }

  /** `element` at every report of `open`'s file, read once and kept. */
  private async readElement(open: Open, element: ElementKey, signal: AbortSignal): Promise<ReadElement> {
    const key = `${element.descriptor}:${element.rank}`;
    const kept = open.read.get(key);
    if (kept) {
      // Most recent last, so the oldest goes first.
      open.read.delete(key);
      open.read.set(key, kept);
      return kept;
    }
    const p = await this.reading(open, signal, (s) => BufrReader.points(open.handle, element, s));
    return keep(open, key, p);
  }
}

/** `p`, an element read at every report, kept on `open` under `key`. */
function keep(open: Open, key: string, p: PointFeatures): ReadElement {
  const n = p.lat.length;
  const values = new Float64Array(n);
  for (let i = 0; i < n; i++) values[i] = p.mask[i] === 1 ? p.values.data[i] : NaN;
  const read: ReadElement = {
    points: { lat: Float64Array.from(p.lat), lon: Float64Array.from(p.lon), values },
    columns: {
      element: p.element,
      name: p.name,
      unit: p.unit,
      message: p.message,
      subset: p.subset,
      lat: p.lat,
      lon: p.lon,
      // A missing value is `null`, read from the mask.
      values: Array.from(values, (v) => (Number.isNaN(v) ? null : v)),
      positionless: p.positionless,
      skipped: p.skipped.map((s) => skippedLine(s.message, s.fromSubset, refusalText(s.refusal))),
    },
  };
  open.read.set(key, read);
  if (open.read.size > READ_KEPT) open.read.delete(open.read.keys().next().value as string);
  return read;
}

/** A message, or the rest of one, that wasn't read, in words. */
function skippedLine(message: number, fromSubset: number, why: string): string {
  return fromSubset > 0 ? `message ${message} from subset ${fromSubset} (${why})` : `message ${message} (${why})`;
}

/** A thrown refusal in words: the API's `detail` behind its code, as a
 *  listed refusal reads. */
function refusedText(err: unknown): string {
  const code = (err as { code?: unknown })?.code;
  const detail = (err as { detail?: unknown })?.detail;
  if (typeof code === "string" && typeof detail === "string") {
    return errorText({ code, detail } as Parameters<typeof errorText>[0]);
  }
  return thrownText(err);
}

/** A page of one status line and no script: what the page shows while its
 *  file's messages are read, or why it can't be shown. */
function statusHtml(webview: vscode.Webview, status: string): string {
  const csp = [`default-src 'none'`, `style-src ${webview.cspSource} 'unsafe-inline'`].join("; ");
  return `<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8" />
  <meta http-equiv="Content-Security-Policy" content="${csp}" />
  <title>Fieldglass</title>
  <style>
    body { font-family: var(--vscode-font-family); font-size: var(--vscode-font-size); color: var(--vscode-foreground); background: var(--vscode-editor-background); padding: 0.75em 1em; }
  </style>
</head>
<body>
  <p role="status">${escapeHtml(status)}</p>
</body>
</html>`;
}

/** The page. Everything it shows is built by its script from `data`. */
export function bufrPageHtml(webview: vscode.Webview, data: BufrPageData): string {
  const cspNonce = nonce();
  // The CSP the file page has (provider.ts `renderHtml`): only the page's
  // own bundled script runs.
  const csp = [
    `default-src 'none'`,
    `script-src 'nonce-${cspNonce}'`,
    `style-src ${webview.cspSource} 'unsafe-inline'`,
    `img-src ${webview.cspSource} blob: data:`,
    `font-src ${webview.cspSource}`,
  ].join("; ");
  return `<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8" />
  <meta http-equiv="Content-Security-Policy" content="${csp}" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>Fieldglass</title>
  <style>
    [hidden] { display: none !important; }
    ${codiconStyles(webview)}
    ${THEME_CONTROLS_CSS}
    body {
      font-family: var(--vscode-font-family);
      font-size: var(--vscode-font-size);
      color: var(--vscode-foreground);
      background: var(--vscode-editor-background);
      margin: 0;
      padding: 0.75em 1em;
    }
    h1 { font-size: 1.15em; margin: 0 0 0.25em; }
    h2 { font-size: 1em; margin: 0.75em 0 0.35em; }
    .badge { display: inline-block; font-size: 0.8em; padding: 0 0.5em; border-radius: 3px; background: var(--vscode-badge-background); color: var(--vscode-badge-foreground); margin-right: 0.5em; }
    .layout { display: grid; grid-template-columns: minmax(14em, 22em) 1fr; gap: 1em; align-items: start; }
    @media (max-width: 640px) { .layout { grid-template-columns: 1fr; } }
    /* The list fits the window under where it starts, above the body's
       bottom padding, so Tab down it scrolls the list and not the page
       and the map beside it (#2673). The page sets --messages-start to
       that start, under the heading and the status line. */
    nav#messages { max-height: min(85vh, calc(100vh - var(--messages-start, 0px) - 0.75em)); overflow: auto; }
    nav#messages details { margin: 0 0 0.35em; }
    nav#messages summary { cursor: pointer; }
    .refusal { color: var(--vscode-errorForeground); margin: 0.2em 0 0.4em 1em; }
    .refusal-detail { color: var(--vscode-descriptionForeground); margin: 0 0 0.4em 1em; font-size: 0.9em; }
    .note { opacity: 0.8; margin: 0.2em 0 0.4em 1em; }
    .subsets { display: flex; flex-wrap: wrap; gap: 0.25em; margin: 0.25em 0 0.25em 1em; }
    .pager-row { display: flex; flex-basis: 100%; align-items: center; gap: 0.5em; margin: 0.25em 0; }
    button {
      font-family: inherit; font-size: inherit;
      color: var(--vscode-button-secondaryForeground, var(--vscode-foreground));
      background: var(--vscode-button-secondaryBackground, transparent);
      border: 1px solid var(--vscode-button-border, var(--vscode-contrastBorder, transparent));
      border-radius: 2px; padding: 0.15em 0.6em; cursor: pointer;
    }
    button:hover { background: var(--vscode-button-secondaryHoverBackground, var(--vscode-list-hoverBackground)); }
    button[aria-current="true"] { background: var(--vscode-button-background); color: var(--vscode-button-foreground); }
    /* A high-contrast theme has no fill for the subset shown: it is marked
       with a line in the contrast color, as VS Code marks the item picked,
       doubled inside the border so it does not rest on the outline the focus
       ring and the hover line use (#2678). */
    body.vscode-high-contrast button[aria-current="true"] {
      border-color: var(--vscode-contrastActiveBorder);
      box-shadow: inset 0 0 0 1px var(--vscode-contrastActiveBorder);
    }
    /* The dashed line high contrast draws under the pointer (html.ts) sits
       1px inside the border, on that mark; on the subset shown it goes 1px
       outside instead, where the focus ring would be. */
    body.vscode-high-contrast button[aria-current="true"]:hover:not(:disabled):not(:focus-visible) {
      outline-offset: 1px;
    }
    button:focus-visible { ${FOCUS_RING_CSS} }
    .controls { display: flex; flex-wrap: wrap; gap: 0.5em 1em; align-items: center; margin-bottom: 0.5em; }
    .controls label { display: inline-flex; gap: 0.35em; align-items: center; }
    #element { max-width: 32em; }
    .map-wrap { position: relative; display: inline-block; max-width: 100%; }
    #map { display: block; max-width: 100%; height: auto; border: 1px solid var(--vscode-panel-border, transparent); }
    #hover { position: absolute; pointer-events: none; padding: 0.15em 0.4em; border-radius: 3px;
      background: var(--vscode-editorHoverWidget-background); color: var(--vscode-editorHoverWidget-foreground);
      border: 1px solid var(--vscode-editorHoverWidget-border); white-space: nowrap; font-size: 0.9em; }
    .colorbar { display: flex; align-items: center; gap: 0.5em; margin: 0.35em 0; }
    #colorbar-ramp { width: 12em; height: 0.8em; border: 1px solid var(--vscode-panel-border, transparent); }
    .visually-hidden { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); white-space: nowrap; }
    #left-out { margin: 0.25em 0; }
    .table-scroll { overflow: auto; max-height: 60vh; }
    .table-scroll:focus-visible { ${FOCUS_RING_CSS} }
    table { border-collapse: collapse; }
    th, td { text-align: left; padding: 0.1em 0.6em; border-bottom: 1px solid var(--vscode-panel-border, transparent); vertical-align: top; }
    th { position: sticky; top: 0; background: var(--vscode-editor-background); }
    tr:focus-visible { ${FOCUS_RING_CSS} outline-offset: -2px; }
    tr.replication td, tr.repetition td { font-style: italic; opacity: 0.85; }
    td.descriptor { font-family: var(--vscode-editor-font-family); white-space: nowrap; }
    td.value { font-family: var(--vscode-editor-font-family); }
  </style>
</head>
<body>
  <h1><span class="badge">BUFR</span><span id="file-name">${escapeHtml(data.file)}</span></h1>
  <p id="status" role="status"></p>
  <div class="layout">
    <nav id="messages" aria-label="Messages and subsets"></nav>
    <main>
      <section id="map-section" aria-labelledby="map-heading">
        <h2 id="map-heading">Stations</h2>
        <div class="controls">
          <label for="element">Element</label><select id="element"></select>
          <label for="projection">Projection</label><select id="projection"></select>
          <label for="colormap">Colors</label><select id="colormap"></select>
          <label><input type="checkbox" id="layer-coastlines" /> Coastlines</label>
          <label><input type="checkbox" id="layer-borders" /> Borders</label>
          <label><input type="checkbox" id="layer-graticule" /> Graticule</label>
        </div>
        <div class="map-wrap">
          <canvas id="map" role="img" aria-label="Map: nothing drawn" aria-describedby="map-summary" width="1" height="1"></canvas>
          <div id="hover" hidden></div>
        </div>
        <p id="map-summary" class="visually-hidden"></p>
        <div class="colorbar" id="colorbar" hidden>
          <span id="colorbar-min"></span>
          <div id="colorbar-ramp" role="img"></div>
          <span id="colorbar-max"></span>
        </div>
        <p id="point-readout" aria-live="polite"></p>
        <p id="left-out"></p>
      </section>
      <section id="report-section" aria-labelledby="report-heading">
        <h2 id="report-heading">Report</h2>
        <p id="report-status" role="status"></p>
        <div class="table-scroll" id="report-scroll" tabindex="0" role="region" aria-labelledby="report-heading">
          <table id="report-table">
            <thead><tr><th scope="col">Descriptor</th><th scope="col">Name</th><th scope="col">Value</th><th scope="col">Unit</th><th scope="col">Meaning</th></tr></thead>
            <tbody></tbody>
          </table>
        </div>
      </section>
    </main>
  </div>
  ${pageScriptTags(webview, cspNonce, "bufr", data)}
</body>
</html>`;
}
