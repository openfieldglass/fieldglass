// The BUFR page's script (#1998): the message and subset list, the report
// table, the element picker and the station map. Bundled into
// `out/webview/bufr.js` (`npm run compile`), which the page `bufrPageHtml`
// writes loads under its CSP nonce.
//
// Every number on the map is the addon's: where each station is drawn and
// its color come from `pointsMap`, and the overlays from
// `projectPointsOverlay`. This script draws them as given.
//
// It indexes columns and buffers by position, so eslint-plugin-security's
// object-injection rule is off for the file.
/* eslint-disable security/detect-object-injection */

import { counted } from "../../counted";
import type { ColorRange, ElementKey, Report } from "../../api.generated";
import { keepFocusAcrossVisits } from "../focus-return";
import { readPageData } from "../page-data";
import { MAP_PROJECTIONS } from "../render-panel/shared";
import {
  type BufrPageData,
  elementLabel,
  firstReadable,
  keyText,
  leftOutText,
  type MapPoint,
  messageLine,
  noMapText,
  pointLine,
  pointsSummary,
  rangeEnds,
  refusalLines,
  reportRows,
  tablesNote,
} from "./shared";

/** The API VS Code gives a webview's page. */
interface VsCodeApi {
  postMessage(message: unknown): void;
  getState(): unknown;
  setState(state: unknown): void;
}
declare function acquireVsCodeApi(): VsCodeApi;

/** The map as the provider sends it (`BufrPages.draw`). */
interface Drawn {
  type: "drawn";
  seq: number;
  element: ElementKey;
  error?: string;
  name: string | null;
  unit: string | null;
  width: number;
  height: number;
  x: (number | null)[];
  y: (number | null)[];
  rgba: number[];
  range: ColorRange;
  message: number[];
  subset: number[];
  lat: number[];
  lon: number[];
  values: (number | null)[];
  positionless: number;
  skipped: string[];
  overlays: { layer: string; xy: number[]; segLengths: number[] }[];
}

/** What the page keeps through a reload (#1065). */
interface Saved {
  element?: ElementKey | null;
  projection?: string;
  colormap?: string;
  layers?: Record<string, boolean>;
  report?: { message: number; subset: number } | null;
}

const DATA = readPageData<BufrPageData>();
const vscode = acquireVsCodeApi();
const PAGE = DATA.page;
function post(m: { type: string } & Record<string, unknown>) {
  vscode.postMessage(Object.assign({}, m, { page: PAGE }));
}
const saved = (vscode.getState() ?? {}) as Saved;
function save(patch: Saved) {
  Object.assign(saved, patch);
  vscode.setState(saved);
}

const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;
const status = $<HTMLParagraphElement>("status");
const nav = $<HTMLElement>("messages");
const elementPick = $<HTMLSelectElement>("element");
const projectionPick = $<HTMLSelectElement>("projection");
const colormapPick = $<HTMLSelectElement>("colormap");
const layerBoxes: Record<string, HTMLInputElement> = {
  coastlines: $<HTMLInputElement>("layer-coastlines"),
  borders: $<HTMLInputElement>("layer-borders"),
  graticule: $<HTMLInputElement>("layer-graticule"),
};
const canvas = $<HTMLCanvasElement>("map");
const hover = $<HTMLDivElement>("hover");
const summary = $<HTMLParagraphElement>("map-summary");
const readout = $<HTMLParagraphElement>("point-readout");
const leftOut = $<HTMLParagraphElement>("left-out");
const colorbar = $<HTMLDivElement>("colorbar");
const tbody = $<HTMLTableElement>("report-table").tBodies[0];
const reportHeading = $<HTMLHeadingElement>("report-heading");
const reportStatus = $<HTMLParagraphElement>("report-status");
const mapSection = $<HTMLElement>("map-section");

// ---------------------------------------------------------------------------
// The message and subset list
// ---------------------------------------------------------------------------

/** How many messages the list shows at once, and how many subsets of one.
 *  A file of 100,000 reports would otherwise write as many buttons; the
 *  rest are a page away. */
const MESSAGES_PER_PAGE = 200;
const SUBSETS_PER_PAGE = 100;

/** The page of the message list shown, and of each message's subsets. */
let messagePage = 0;
const subsetPages = new Map<number, number>();
/** The messages' places in `DATA.messages`, by index. */
const messageAt = new Map(DATA.messages.map((m, i) => [m.index, i]));
/** Whether every message starts open: a file of a few small messages. */
const OPEN_ALL = DATA.messages.reduce((n, x) => n + (x.subsetCount ?? 0), 0) <= 50;
const messageList = document.createElement("div");
const messagePager = document.createElement("div");

/** Where this load of the page starts numbering its requests: a page
 *  reloaded (its webview hidden and shown again, or VS Code restarting it)
 *  starts afresh, and a reply to the load before could otherwise carry a
 *  number this one also uses (#1085). Milliseconds since 1970, times 1000,
 *  plus a random 0 to 999, stays a safe integer for centuries. */
const SEQ_BASE = Date.now() * 1000 + Math.floor(Math.random() * 1000);

let reportSeq = SEQ_BASE;
let shownReport: { message: number; subset: number } | null = null;

/** A button for the list's pagers. */
function pagerButton(text: string, label: string, go: () => void): HTMLButtonElement {
  const b = document.createElement("button");
  b.type = "button";
  b.className = "pager";
  b.textContent = text;
  b.setAttribute("aria-label", label);
  b.addEventListener("click", go);
  return b;
}

/** `from`–`to` of `n`, as a pager names its page. */
function rangeText(what: string, from: number, to: number, n: number): string {
  return `${what} ${from.toLocaleString("en-US")}–${to.toLocaleString("en-US")} of ${n.toLocaleString("en-US")}`;
}

/** Write the subset buttons of message `m` that its page shows. */
function writeSubsets(list: HTMLElement, m: BufrPageData["messages"][number]) {
  list.textContent = "";
  const n = m.subsetCount ?? 0;
  const page = subsetPages.get(m.index) ?? 0;
  const from = page * SUBSETS_PER_PAGE;
  const to = Math.min(n, from + SUBSETS_PER_PAGE);
  for (let s = from; s < to; s++) {
    const b = document.createElement("button");
    b.type = "button";
    b.className = "subset";
    b.dataset.message = String(m.index);
    b.dataset.subset = String(s);
    b.textContent = `Subset ${s}`;
    b.setAttribute("aria-label", `Message ${m.index}, subset ${s}`);
    const current = shownReport?.message === m.index && shownReport.subset === s;
    b.setAttribute("aria-current", current ? "true" : "false");
    b.addEventListener("click", () => askReport(m.index, s));
    list.appendChild(b);
  }
  if (n > SUBSETS_PER_PAGE) {
    const pager = document.createElement("div");
    pager.className = "pager-row";
    const turn = (to: number) => () => {
      subsetPages.set(m.index, to);
      writeSubsets(list, m);
      list.querySelector<HTMLButtonElement>("button.subset")?.focus();
    };
    if (page > 0) pager.appendChild(pagerButton("Previous", `Previous subsets of message ${m.index}`, turn(page - 1)));
    const at = document.createElement("span");
    at.textContent = rangeText("Subsets", from, to - 1, n);
    pager.appendChild(at);
    if (to < n) pager.appendChild(pagerButton("Next", `Next subsets of message ${m.index}`, turn(page + 1)));
    list.appendChild(pager);
  }
}

/** Write message `m`'s entry in the list. Its subset buttons are written
 *  when it is opened. */
function writeMessage(m: BufrPageData["messages"][number]): HTMLDetailsElement {
  const details = document.createElement("details");
  details.className = "message";
  details.dataset.message = String(m.index);
  const head = document.createElement("summary");
  head.textContent = messageLine(m);
  details.appendChild(head);
  const note = tablesNote(m);
  if (note) {
    const p = document.createElement("p");
    p.className = "note";
    p.textContent = note;
    details.appendChild(p);
  }
  if (m.refusal) {
    const { sentence, detail } = refusalLines(m.refusal);
    const p = document.createElement("p");
    p.className = "refusal";
    p.textContent = sentence;
    details.appendChild(p);
    if (detail) {
      const d = document.createElement("p");
      d.className = "refusal-detail";
      d.textContent = detail;
      details.appendChild(d);
    }
    return details;
  }
  const list = document.createElement("div");
  list.className = "subsets";
  list.setAttribute("role", "group");
  list.setAttribute("aria-label", `Subsets of message ${m.index}`);
  details.appendChild(list);
  const fill = () => {
    if (details.open && list.childElementCount === 0) writeSubsets(list, m);
  };
  details.addEventListener("toggle", fill);
  details.open = OPEN_ALL || m.index === (shownReport?.message ?? DATA.messages[0]?.index);
  fill();
  return details;
}

/** Write the page of the message list that `messagePage` names. */
function writeMessages() {
  messageList.textContent = "";
  const n = DATA.messages.length;
  const from = messagePage * MESSAGES_PER_PAGE;
  const to = Math.min(n, from + MESSAGES_PER_PAGE);
  for (let i = from; i < to; i++) messageList.appendChild(writeMessage(DATA.messages[i]));
  messagePager.textContent = "";
  messagePager.hidden = n <= MESSAGES_PER_PAGE;
  if (n > MESSAGES_PER_PAGE) {
    const turn = (to: number) => () => {
      messagePage = to;
      writeMessages();
      messageList.querySelector<HTMLElement>("summary")?.focus();
    };
    if (messagePage > 0) messagePager.appendChild(pagerButton("Previous", "Previous messages", turn(messagePage - 1)));
    const at = document.createElement("span");
    at.textContent = rangeText("Messages", from, to - 1, n);
    messagePager.appendChild(at);
    if (to < n) messagePager.appendChild(pagerButton("Next", "Next messages", turn(messagePage + 1)));
  }
}

function buildList() {
  if (DATA.listError) {
    status.textContent = `This file can't be read: ${DATA.listError}`;
    mapSection.hidden = true;
    return;
  }
  if (DATA.messages.length === 0) {
    status.textContent = noMapText(DATA.messages);
  }
  messagePager.className = "pager-row";
  nav.appendChild(messagePager);
  nav.appendChild(messageList);
  writeMessages();
  if (DATA.elementsSkipped.length > 0) {
    const p = document.createElement("p");
    p.className = "refusal";
    p.textContent = `The element list leaves out ${DATA.elementsSkipped.join("; ")}.`;
    nav.appendChild(p);
  }
  // Up, Down, Home and End walk the subset buttons of the open messages
  // (#2047's list). Only the buttons written are walked: a page at most of
  // each open message.
  nav.addEventListener("keydown", (ev) => {
    const target = ev.target as HTMLElement;
    if (!target.classList.contains("subset")) return;
    const all = Array.from(messageList.querySelectorAll<HTMLButtonElement>("details[open] button.subset"));
    const at = all.indexOf(target as HTMLButtonElement);
    let next = -1;
    if (ev.key === "ArrowDown" || ev.key === "ArrowRight") next = Math.min(all.length - 1, at + 1);
    else if (ev.key === "ArrowUp" || ev.key === "ArrowLeft") next = Math.max(0, at - 1);
    else if (ev.key === "Home") next = 0;
    else if (ev.key === "End") next = all.length - 1;
    if (next < 0) return;
    ev.preventDefault();
    all[next].focus();
  });
}

// ---------------------------------------------------------------------------
// The report table
// ---------------------------------------------------------------------------

/** Show message `message`'s subset `subset` in the list: its page of
 *  messages, the message open, and the subset's page of buttons. Only the
 *  buttons that change are touched. */
function markInList(message: number, subset: number) {
  const place = messageAt.get(message);
  if (place === undefined) return;
  const page = Math.floor(place / MESSAGES_PER_PAGE);
  const subsetPage = Math.floor(subset / SUBSETS_PER_PAGE);
  const samePages = page === messagePage && (subsetPages.get(message) ?? 0) === subsetPage;
  subsetPages.set(message, subsetPage);
  if (page !== messagePage) {
    messagePage = page;
    writeMessages();
  }
  const details = messageList.querySelector<HTMLDetailsElement>(`details[data-message="${message}"]`);
  if (!details) return;
  const list = details.querySelector<HTMLElement>(".subsets");
  if (list && !samePages) writeSubsets(list, DATA.messages[place]);
  details.open = true;
  for (const b of messageList.querySelectorAll('button.subset[aria-current="true"]')) b.setAttribute("aria-current", "false");
  details
    .querySelector(`button.subset[data-subset="${subset}"]`)
    ?.setAttribute("aria-current", "true");
}

function askReport(message: number, subset: number) {
  reportSeq++;
  shownReport = { message, subset };
  save({ report: shownReport });
  markInList(message, subset);
  reportHeading.textContent = `Report: message ${message}, subset ${subset}`;
  reportStatus.textContent = "Reading…";
  post({ type: "report", seq: reportSeq, message, subset });
}

function showReport(m: { seq: number; message: number; subset: number; report?: Report; error?: string }) {
  if (m.seq !== reportSeq) return;
  tbody.textContent = "";
  if (m.error || !m.report) {
    reportStatus.textContent = `This report can't be read: ${m.error ?? "no answer"}`;
    return;
  }
  const rows = reportRows(m.report.entries);
  reportStatus.textContent = `${counted(rows.filter((r) => r.kind === "element").length, "entry", "entries")}.`;
  for (const r of rows) {
    const tr = document.createElement("tr");
    tr.className = r.kind;
    tr.tabIndex = -1;
    const cells = [r.descriptor, r.name, r.value, r.unit, r.meaning];
    const classes = ["descriptor", "name", "value", "unit", "meaning"];
    cells.forEach((text, k) => {
      const td = document.createElement("td");
      td.className = classes[k];
      td.textContent = text;
      if (k === 1) td.style.paddingLeft = `${0.6 + r.depth * 1.2}em`;
      tr.appendChild(td);
    });
    if (r.rank != null) tr.title = `${r.descriptor} #${r.rank}`;
    tbody.appendChild(tr);
  }
}

// Up, Down, Home and End walk the table's rows; Down from the table's box
// goes to its first row.
$<HTMLDivElement>("report-scroll").addEventListener("keydown", (ev) => {
  const rows = Array.from(tbody.rows);
  if (rows.length === 0) return;
  const at = rows.indexOf(ev.target as HTMLTableRowElement);
  let next = -1;
  if (ev.key === "ArrowDown") next = at < 0 ? 0 : Math.min(rows.length - 1, at + 1);
  else if (ev.key === "ArrowUp") next = at < 0 ? 0 : Math.max(0, at - 1);
  else if (ev.key === "Home") next = 0;
  else if (ev.key === "End") next = rows.length - 1;
  if (next < 0) return;
  ev.preventDefault();
  rows[next].focus();
});

// ---------------------------------------------------------------------------
// The station map
// ---------------------------------------------------------------------------

let drawSeq = SEQ_BASE;
let drawn: Drawn | null = null;
/** A drawn station: its point, where it is on the raster, and its place in
 *  the columns the provider sent. */
type Placed = MapPoint & { x: number; y: number; index: number };
/** The drawn stations, for hover and click. */
let placed: Placed[] = [];

function buildPickers() {
  for (const e of DATA.elements) {
    const o = document.createElement("option");
    o.value = `${e.element.descriptor}:${e.element.rank}`;
    o.textContent = elementLabel(e);
    elementPick.appendChild(o);
  }
  const none = document.createElement("option");
  none.value = "";
  none.textContent = DATA.elements.length ? "Pick an element to draw" : "No element can be drawn";
  elementPick.insertBefore(none, elementPick.firstChild);
  const plain = document.createElement("option");
  plain.value = "source";
  plain.textContent = "Plain latitude and longitude";
  projectionPick.appendChild(plain);
  for (const p of MAP_PROJECTIONS) {
    const o = document.createElement("option");
    o.value = p.value;
    o.textContent = p.label;
    projectionPick.appendChild(o);
  }
  for (const c of DATA.colormaps) {
    const o = document.createElement("option");
    o.value = c.name;
    o.textContent = c.label;
    colormapPick.appendChild(o);
  }
  const d = DATA.defaults;
  const element = saved.element !== undefined ? saved.element : d.element;
  elementPick.value = element ? `${element.descriptor}:${element.rank}` : "";
  if (elementPick.selectedIndex < 0) elementPick.value = "";
  projectionPick.value = saved.projection ?? d.projection;
  if (projectionPick.selectedIndex < 0) projectionPick.value = "source";
  colormapPick.value = saved.colormap ?? d.colormap;
  if (colormapPick.selectedIndex < 0) colormapPick.selectedIndex = 0;
  layerBoxes.coastlines.checked = saved.layers?.coastlines ?? d.coastlines;
  layerBoxes.borders.checked = saved.layers?.borders ?? d.borders;
  layerBoxes.graticule.checked = saved.layers?.graticule ?? d.graticule;
  for (const c of [elementPick, projectionPick, colormapPick, ...Object.values(layerBoxes)]) {
    c.addEventListener("change", () => askDraw());
  }
  // A listing that failed keeps its own heading, which `buildList` wrote.
  if (!DATA.pointable && !DATA.listError) {
    mapSection.hidden = true;
    status.textContent = noMapText(DATA.messages);
  }
}

function pickedElement(): ElementKey | null {
  const [d, r] = elementPick.value.split(":").map(Number);
  return Number.isInteger(d) && Number.isInteger(r) && elementPick.value ? { descriptor: d, rank: r } : null;
}

function askDraw() {
  const element = pickedElement();
  const layers = Object.fromEntries(Object.entries(layerBoxes).map(([k, b]) => [k, b.checked]));
  save({ element, projection: projectionPick.value, colormap: colormapPick.value, layers });
  drawSeq++;
  if (!element) {
    drawn = null;
    placed = [];
    clearMap("Map: nothing drawn", "Pick an element to draw the stations.");
    return;
  }
  readout.textContent = "Drawing…";
  post({ type: "draw", seq: drawSeq, element, projection: projectionPick.value, colormap: colormapPick.value, layers });
}

function clearMap(label: string, text: string) {
  canvas.width = 1;
  canvas.height = 1;
  canvas.setAttribute("aria-label", label);
  summary.textContent = text;
  readout.textContent = text;
  leftOut.textContent = "";
  colorbar.hidden = true;
}

/** A theme color, as the page's style has it now. */
function themeColor(name: string, fallback: string): string {
  return getComputedStyle(document.body).getPropertyValue(name).trim() || fallback;
}

/** Radius of a station's dot, in raster pixels. */
const DOT = 5;

function paint() {
  const m = drawn;
  if (!m) return;
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  canvas.width = m.width;
  canvas.height = m.height;
  ctx.clearRect(0, 0, m.width, m.height);
  const fg = themeColor("--vscode-editor-foreground", "#888");
  const strokes: Record<string, { alpha: number; width: number }> = {
    coastlines: { alpha: 0.75, width: 1 },
    borders: { alpha: 0.4, width: 1 },
    graticule: { alpha: 0.25, width: 1 },
  };
  for (const o of m.overlays) {
    const s = strokes[o.layer] ?? { alpha: 0.5, width: 1 };
    ctx.globalAlpha = s.alpha;
    ctx.strokeStyle = fg;
    ctx.lineWidth = s.width;
    let k = 0;
    ctx.beginPath();
    for (const n of o.segLengths) {
      for (let v = 0; v < n; v++) {
        const x = o.xy[(k + v) * 2];
        const y = o.xy[(k + v) * 2 + 1];
        if (v === 0) ctx.moveTo(x, y);
        else ctx.lineTo(x, y);
      }
      k += n;
    }
    ctx.stroke();
  }
  ctx.globalAlpha = 1;
  for (let i = 0; i < placed.length; i++) {
    const p = placed[i];
    const j = p.index;
    ctx.beginPath();
    ctx.arc(p.x, p.y, DOT, 0, Math.PI * 2);
    if (p.value != null) {
      ctx.fillStyle = `rgba(${m.rgba[j * 4]}, ${m.rgba[j * 4 + 1]}, ${m.rgba[j * 4 + 2]}, ${m.rgba[j * 4 + 3] / 255})`;
      ctx.fill();
    }
    ctx.lineWidth = 1;
    ctx.strokeStyle = fg;
    ctx.stroke();
  }
}

function showDrawn(m: Drawn) {
  if (m.seq !== drawSeq) return;
  if (m.error) {
    drawn = null;
    placed = [];
    clearMap("Map: nothing drawn", `The stations can't be drawn: ${m.error}`);
    return;
  }
  drawn = m;
  placed = [];
  for (let i = 0; i < m.x.length; i++) {
    const x = m.x[i];
    const y = m.y[i];
    if (x == null || y == null || !Number.isFinite(x) || !Number.isFinite(y)) continue;
    placed.push({ index: i, x, y, message: m.message[i], subset: m.subset[i], lat: m.lat[i], lon: m.lon[i], value: m.values[i] });
  }
  paint();
  const name = m.name ?? keyText(m.element);
  canvas.setAttribute("aria-label", `Map of ${name}, ${keyText(m.element)}`);
  const all: MapPoint[] = m.x.map((_, i) => ({ message: m.message[i], subset: m.subset[i], lat: m.lat[i], lon: m.lon[i], value: m.values[i] }));
  summary.textContent = pointsSummary(all, m.unit, m.x.length - placed.length);
  readout.textContent = m.x.length > 0 ? "Hover over a station for its value; click it for its report." : summary.textContent;
  leftOut.textContent = leftOutText(m.positionless, m.skipped);
  const ends = rangeEnds(m.range, m.unit);
  colorbar.hidden = !ends;
  if (ends) {
    const c = DATA.colormaps.find((x) => x.name === colormapPick.value);
    const ramp = $<HTMLDivElement>("colorbar-ramp");
    ramp.style.background = c ? `linear-gradient(to right, ${c.stops.join(", ")})` : "";
    ramp.setAttribute("aria-label", `Color bar from ${ends[0]} to ${ends[1]}`);
    $<HTMLSpanElement>("colorbar-min").textContent = ends[0];
    $<HTMLSpanElement>("colorbar-max").textContent = ends[1];
  }
}

/** The drawn station nearest the raster point `(x, y)`, within a dot and a
 *  half, or `undefined`. */
function stationAt(x: number, y: number) {
  let best: Placed | undefined;
  let bestD = (DOT * 1.5) ** 2;
  for (const p of placed) {
    const d = (p.x - x) ** 2 + (p.y - y) ** 2;
    if (d <= bestD) {
      bestD = d;
      best = p;
    }
  }
  return best;
}

/** The raster point under a pointer event. */
function rasterPoint(ev: MouseEvent): [number, number] {
  const r = canvas.getBoundingClientRect();
  return [((ev.clientX - r.left) / r.width) * canvas.width, ((ev.clientY - r.top) / r.height) * canvas.height];
}

canvas.addEventListener("mousemove", (ev) => {
  const p = drawn ? stationAt(...rasterPoint(ev)) : undefined;
  if (!p || !drawn) {
    hover.hidden = true;
    canvas.style.cursor = "";
    return;
  }
  const r = canvas.getBoundingClientRect();
  hover.textContent = pointLine(p, drawn.unit);
  hover.hidden = false;
  hover.style.left = `${(p.x / canvas.width) * r.width + 10}px`;
  hover.style.top = `${(p.y / canvas.height) * r.height + 10}px`;
  canvas.style.cursor = "pointer";
});
canvas.addEventListener("mouseleave", () => {
  hover.hidden = true;
});
canvas.addEventListener("click", (ev) => {
  const p = drawn ? stationAt(...rasterPoint(ev)) : undefined;
  if (!p || !drawn) return;
  readout.textContent = pointLine(p, drawn.unit);
  askReport(p.message, p.subset);
});

// A theme change redraws in the new colors.
new MutationObserver(() => paint()).observe(document.body, { attributes: true, attributeFilter: ["class"] });

// A page hears messages only from VS Code's webview host, which posts them
// from the page's own origin. A message from any other origin is not the
// host's, so the page does nothing with it.
window.addEventListener("message", (ev: MessageEvent) => {
  if (ev.origin !== window.origin) return;
  const m = ev.data as { type?: string } & Record<string, unknown>;
  if (!m || typeof m.type !== "string") return;
  if (m.type === "report") showReport(m as unknown as Parameters<typeof showReport>[0]);
  else if (m.type === "drawn") showDrawn(m as unknown as Drawn);
});

// Where the message list starts on the page, as --messages-start, which
// its height is held under so it fits the window from there (#2673). The
// list is not sticky: it moves with the page, so its place on the page,
// which scrolling does not change, keeps its bottom inside the window
// however far the page is scrolled. Kept
// as the window and the heading and status line above it change. Only
// those are watched: setting the start resizes the list and what holds
// it, which a watch on those would hear again in the same frame as a
// ResizeObserver loop.
function setMessagesStart(): void {
  const start = `${Math.ceil(nav.getBoundingClientRect().top + window.scrollY)}px`;
  if (nav.style.getPropertyValue("--messages-start") !== start) nav.style.setProperty("--messages-start", start);
}
window.addEventListener("resize", setMessagesStart);
if (typeof ResizeObserver === "function") {
  const above = new ResizeObserver(setMessagesStart);
  for (const el of [document.querySelector("h1"), status]) if (el) above.observe(el);
}

// Ctrl+1 and a click on the page's tab give the focus back to what had
// it, with its ring (#2678).
keepFocusAcrossVisits();
buildList();
buildPickers();
setMessagesStart();
post({ type: "ready" });
if (!DATA.listError) {
  const first = firstReadable(DATA.messages);
  const want = saved.report ?? (first ? { message: first.index, subset: 0 } : null);
  if (want) askReport(want.message, want.subset);
  else if (DATA.messages.length > 0) reportStatus.textContent = "No message in this file can be read.";
  if (DATA.pointable) askDraw();
  else clearMap("Map: nothing drawn", "");
}
