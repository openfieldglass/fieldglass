// The render panel's page script (#1809): it draws the pictures the provider
// sends, runs the controls, and asks the provider for every render, overlay,
// probe and export. It is bundled into `out/webview/render-panel.js`
// (`npm run compile`), which the page written by `renderImagePanelHtml` loads
// under its CSP nonce, and reads that page's own data from the page.
//
// It indexes arrays and records by computed keys throughout (grid indices,
// control ids, layer ids), none of them from outside the page's own data, so
// eslint-plugin-security's object-injection rule is off for the file.
/* eslint-disable security/detect-object-injection */

import { counted } from "../../counted";
import { pickerNote, pickerTooltip } from "../../reasons";
import { readPageData } from "../page-data";
import { Channels, firstId } from "./channels";
import {
  FOCUS_FALLBACK_IDS,
  NO_VARIABLE_ENTRY,
  NOTHING_DRAWABLE,
  cellAt,
  focusFallback,
  followStep,
  groupDimensionName,
  groupPlaces,
  groupPresence,
  groupStepForms,
  groupStepText,
  type PageGroup,
  axisDecimals,
  axisTickIndices,
  composeContourKey,
  composeLineRange,
  composeMapLabel,
  composeMapSummary,
  composeProbeProvenance,
  composeProbeValue,
  composeRangeText,
  composeBreadcrumb,
  composeSliceNote,
  composeSubtitle,
  sliceNoteParts,
  composeVectorMismatchNote,
  composeVectorMapNote,
  composeVectorUnitsNote,
  composeVectorPairingNote,
  composeVectorScale,
  composeVectorScaleNote,
  controlStates,
  coordinateTicks,
  datedAxis,
  defaultAnimationDim,
  nearestMessageB,
  nearestSliceB,
  displayAspect,
  displayUnits,
  DRAWER_HIDE_TITLE,
  DRAWER_SHOW_TITLE,
  GRID_RELATIVE_NOTE,
  VECTOR_SEARCH_NOTE,
  INVENTORY_HIDE_TITLE,
  INVENTORY_SHOW_TITLE,
  EXPORT_FOOTER_H,
  exportCanvasWidth,
  exportFooter,
  exportColumnHeight,
  exportMapScale,
  formatAxisValue,
  gappedAxis,
  gappedCoordinate,
  shownAxis,
  axisCoordinateLabel,
  formatLatLon,
  formatRangeEnd,
  heldSliceParts,
  slicePlace,
  followSliceGrid,
  holdChoice,
  isMapSlice,
  isWorldProjection,
  joinNotes,
  noteLine,
  layoutAxisLabels,
  CANCELING_REASON,
  type LogFloorFrom,
  type MapWindow,
  type PickedMessage,
  MAP_MOST_ASPECT,
  MAP_PROJECTIONS,
  nextFrame,
  NO_FIELD_HEADING,
  NO_MESSAGE_HEADING,
  NO_VARIABLE_HEADING,
  niceTicks,
  panMapWindow,
  type PanelPageData,
  pickedAxes,
  projectionOptionsHtml,
  railTicks,
  rangeEndDecimals,
  readingFigures,
  reasonNodeId,
  singleSliceReason,
  unavailableItemsHtml,
  unavailableSummary,
  VECTOR_KEY_LEFT_OFF,
  VECTOR_KEY_STRETCHED,
  verticalAxisFlips,
  warpsLatLon,
  type UnavailableGroup,
  zoomMapWindow,
  boundsWindow,
  BUTTON_ACTIONS,
  exportBackdrop,
  type ExportBackground,
  type FieldChoice,
  isExportBackground,
  PANEL_ACTIONS,
  type PanelAction,
  heldPairText,
} from "./shared";
import {
  colorbarCaption,
  colorbarExportHeight,
  colorbarLeastHeight,
  colorbarRecord,
  type ColorbarLayout,
  type ColorbarSpec,
  type ColorbarStyle,
  colorbarTicks,
  haloText,
  layoutColorbar,
  paintColorbar,
} from "./colorbar";
import { toHexColor } from "./theme-color";
import type { AxisValues, LineResult, ProbeResult, VariableInfo } from "../../native";
import type {
  AxisResultReply,
  ContourErrorReply,
  ContourReadyReply,
  ExportPngDoneReply,
  ViewDoneReply,
  LineResultReply,
  OverlayErrorReply,
  OverlayReadyReply,
  ProbeResultReply,
  VectorResultReply,
  ZonalResultReply,
} from "../../panel-protocol";
import type { GridErrorMessage, GridReadyMessage, SliceAnswer } from "../../provider";
import type { GridSupport, RangeRefusal, ViewSpec } from "../../api.generated";
import type { CompareFieldOption, SliceSpec } from "../../render-panel";
import {
  type DrawerState,
  type InventoryState,
  defaultsRecord,
  readFingerprint,
  readViewRecord,
  recordOfView,
  sameFingerprint,
  type SavedLayer,
  shareableView,
  sliceFromSelection,
  sliceSelection,
  VIEW_RECORD_VERSION,
  VIEW_SPEC_VERSION,
  type ViewRecord,
  type ViewSelection,
  viewSpecOf,
} from "./view-record";

/** The API VS Code gives a webview's page. */
interface VsCodeApi {
  postMessage(message: unknown): void;
  getState(): unknown;
  setState(state: unknown): void;
}
declare function acquireVsCodeApi(): VsCodeApi;

/** The page's elements that are more than an `HTMLElement`, by id, as
 *  `renderImagePanelHtml` writes them: what `getElementById` returns for
 *  each. */
interface PanelElements {
  "animate-dim": HTMLSelectElement;
  "anim-loop": HTMLInputElement;
  "anim-play": HTMLButtonElement;
  "anim-speed": HTMLSelectElement;
  "cancel-work": HTMLButtonElement;
  "canvas": HTMLCanvasElement;
  "color-contours": HTMLInputElement;
  "color-vectors": HTMLInputElement;
  "compare-field-b": HTMLSelectElement;
  "compare-op": HTMLSelectElement;
  "contour-interval": HTMLInputElement;
  "contours-only": HTMLInputElement;
  "drawer-toggle": HTMLButtonElement;
  "export-csv": HTMLButtonElement;
  "export-png": HTMLButtonElement;
  "copy-view": HTMLButtonElement;
  "save-view": HTMLButtonElement;
  "flip-y": HTMLInputElement;
  "graticule-spacing": HTMLInputElement;
  "line-axis": HTMLSelectElement;
  "line-plot": SVGSVGElement;
  "line-toggle": HTMLInputElement;
  "message-pick": HTMLSelectElement;
  "overlay": HTMLCanvasElement;
  "overlay-contours": HTMLInputElement;
  "overlay-graticule": HTMLInputElement;
  "overlay-vectors": HTMLInputElement;
  "picker-colormap": HTMLSelectElement;
  "picker-preset-polar": HTMLSelectElement;
  "picker-projection": HTMLSelectElement;
  "picker-resampling": HTMLSelectElement;
  "range-max": HTMLInputElement;
  "range-min": HTMLInputElement;
  "reverse-colormap": HTMLInputElement;
  "scale-log": HTMLInputElement;
  "slice-variable": HTMLSelectElement;
  "slice-x": HTMLSelectElement;
  "slice-y": HTMLSelectElement;
  "unavailable": HTMLDetailsElement;
  "vector-fieldset": HTMLFieldSetElement;
  "vector-field-u": HTMLSelectElement;
  "vector-field-v": HTMLSelectElement;
  "vector-spacing": HTMLInputElement;
  "width-contours": HTMLInputElement;
  "width-vectors": HTMLInputElement;
  "zonal-toggle": HTMLInputElement;
  "zoom-in": HTMLButtonElement;
  "zoom-out": HTMLButtonElement;
  "zoom-reset": HTMLButtonElement;
}

declare global {
  interface Document {
    getElementById<K extends keyof PanelElements>(elementId: K): PanelElements[K] | null;
  }
}

/** A control the page enables and disables. */
type FormControl = HTMLInputElement | HTMLButtonElement | HTMLSelectElement;

/** A function that keeps a memo on itself. */
interface Memoized {
  memo?: WeakMap<ReadonlyArray<number>, number>;
}

/** Playback along an axis (#170), while it plays. */
interface Animation {
  /** The range every frame is drawn on, from the frame playback started
   *  on, or `null` for each frame's own (#871, #1155). */
  lock: [number, number] | null;
  /** Whether a frame is asked for and not yet drawn. */
  awaiting: boolean;
  /** The seq of the render playback asked for, set as it is posted. */
  seq: number | null;
  /** Pressed before the first render answered. */
  mount: boolean;
  timer: ReturnType<typeof setTimeout> | 0;
  requestedAt: number;
}

/** The render options a request carries, as the page reads them off its
 *  controls (`RenderRequest`): each picker's value as it stands, and
 *  `null` for a range end its field cannot parse (#1341). The provider
 *  checks them. */
interface PageOptions {
  projection: string;
  resampling: string;
  orientation: 'north_up' | 'flipped';
  colormap?: string;
  reverseColormap?: boolean;
  scaleMode?: string;
  centerLat?: number;
  centerLon?: number;
  projectionPreset?: string;
  rangeMin?: number | null;
  rangeMax?: number | null;
  boundsLatMin?: number;
  boundsLatMax?: number;
  boundsLonMin?: number;
  boundsLonMax?: number;
  /** The output size (#465), which no control sets yet. */
  width?: number;
  height?: number;
}

/** What Compare asks to combine with (#239): the operation, and Field B's
 *  message, or its slice of the same variable. */
interface CompareRider {
  op: string;
  messageIndexB?: number;
  variableIndexB?: number;
  sliceIndicesB?: number[];
}

/** What a request names besides its options: a slice panel's slice, and
 *  Compare's Field B. */
interface Rider {
  slice?: SliceSpec;
  compare?: CompareRider | null;
  /** The GRIB message an editor's page picked from its list (#1055). */
  message?: number;
  /** The field an editor's saved view names, asked for with its ready
   *  while it waits for a pick (#1065). */
  restoring?: ViewSelection;
}

/** A render the page asked for, kept under its seq until its answer
 *  (#1186): the field it named, the picture it asks for (sceneKey), and
 *  the request itself (#1427). */
interface Asked {
  field: string;
  scene: string;
  request: { options: PageOptions; rider: Rider };
}

/** The request that drew the picture on screen, with the field it
 *  named (#1427). */
interface DrawnRequest {
  field: string;
  options: PageOptions;
  rider: Rider;
}

/** A refused color range that stood over a kept picture (#1427), said
 *  again once the picture is drawn. */
interface KeptRefusal {
  field: string | null | undefined;
  refusal: RangeRefusal;
  message: string;
  fields: Array<string | null | undefined>;
}

/** A picture kept over a refusal (#1427), as the page saves it under
 *  `page.kept`. */
interface KeptPicture {
  page: number;
  request: DrawnRequest | null;
  refusal?: KeptRefusal;
}
/** Arrows drawn for a u/v pair (#241): a `vectorResult` that is not a
 *  refusal. */
type VectorArrows = Extract<VectorResultReply, { xy: Float64Array }>;

/** A drag on the map (#245): where it started, the window it moves,
 *  and the window it asks for and its preview once it has moved. */
interface Gesture {
  x: number;
  y: number;
  width: number;
  height: number;
  moved: boolean;
  from: MapWindow;
  flipped: boolean;
  mercator: boolean;
  target: MapWindow | null;
  preview: MapWindow | null;
}

/** A wheel burst still settling (#245): the window it zooms, the point
 *  it zooms about, the factor so far and the window that gives. */
interface PendingZoom {
  from: MapWindow;
  flipped: boolean;
  mercator: boolean;
  factor: number;
  fx: number;
  fy: number;
  timer: ReturnType<typeof setTimeout> | 0;
  target: () => MapWindow;
}

/** How a window's preview is placed (previewWindow): the window, and
 *  the one whose frame its longitudes are kept in. */
interface WindowView {
  t: MapWindow;
  ref: MapWindow | null;
}

/** A cell of the grid, by its column and row. */
interface GridCell {
  gridI: number;
  gridJ: number;
}

const DATA = readPageData<PanelPageData>();

// Every message carries the page's number. A page written again over a
// changed file has a new one, and what the old page sent is dropped,
// its `ready` included, however late it arrives (#1202).
const api = acquireVsCodeApi();
const PAGE = DATA.page;
const vscode = {
  postMessage: (m: object) => {
    api.postMessage(Object.assign({}, m, { page: PAGE }));
    // After the code that posted has counted the request (#1060).
    queueMicrotask(syncBusy);
  },
  // The page's saved view, as a record of this version (#1065): a state an
  // older build saved is read into it, and one a newer build saved, which
  // this page cannot read, is no view at all and is saved over.
  getState: (): ViewRecord | undefined => {
    const read = readViewRecord(api.getState(), DATA.slice ? DATA.slice.variables : undefined);
    return read.status === 'read' ? read.record : undefined;
  },
  // A key left undefined is not saved, as VS Code's JSON drops it: the
  // page reading its state back before a reload sees what it would after.
  setState: (state: ViewRecord) => api.setState(withoutUndefined(state)),
};
function withoutUndefined(state: ViewRecord): ViewRecord {
  const out: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(state)) {
    if (v === undefined) continue;
    if (v && typeof v === 'object' && !Array.isArray(v)) {
      const group: Record<string, unknown> = {};
      for (const [gk, gv] of Object.entries(v)) if (gv !== undefined) group[gk] = gv;
      out[k] = group;
    } else out[k] = v;
  }
  return out as unknown as ViewRecord;
}
// A panel opened from the editor with "Open in New Panel" starts from the
// view the editor saved (#1055), until it saves one of its own. The page
// restores it as it restores its own: each value only where it fits a
// control here.
// A panel opened from a saved view (#1528) starts from that view, a
// ViewSpec, read into a record against this page's own variables, so a
// slice's Field B is held at the indices it names.
if (DATA.seed && !api.getState()) {
  const seed = DATA.seed as { version?: unknown };
  const record = seed.version === VIEW_SPEC_VERSION
    ? withoutUndefined(recordOfView(seed as ViewSpec, DATA.slice ? DATA.slice.variables : undefined))
    : DATA.seed;
  // A view file says nothing of whether Field B was picked (#2686). With
  // Compare on, Field B is part of the picture the view saved, so it is
  // kept, A itself included. With Compare off, the Field B it names is the
  // page's guess, which follows A.
  const compare = seed.version === VIEW_SPEC_VERSION ? (record as ViewRecord).compare : undefined;
  if (compare) compare.picked = !!compare.op;
  api.setState(record);
} else if (!api.getState()) {
  // Any other page with no view of its own starts from the user's
  // settings (#1062), restored as a saved view is.
  const defaults = defaultsRecord(DATA.defaults);
  if (defaults) api.setState(defaults);
}
// Save `patch` into the page's own part of its saved view, beside the
// rest: a key set to undefined is taken out.
function savePage(patch: NonNullable<ViewRecord['page']>) {
  const s = vscode.getState() || { version: VIEW_RECORD_VERSION };
  const page = Object.assign({}, s.page || {}, patch) as Record<string, unknown>;
  for (const k of Object.keys(page)) if (page[k] === undefined) delete page[k];
  vscode.setState(Object.assign({}, s, { page }));
}

// The most-recently-received rendered grid. We only re-render
// when the user changes a picker that affects the Rust output
// (projection / resampling / flip-y / range). The cached payload
// lets us redraw after a tab hide/show without a round-trip.
let lastPayload: GridReadyMessage | null = null;
// Whether the user chose the colormap (#1972). Until they do, none is
// asked for: a difference or a direction is drawn in its own colors, as
// Rust decides, and the picker follows the colormap each answer names.
let colormapChosen = false;
// Why the map is in its colors when the user chose none (#1972), as the
// note beside the picker says it, which the color bar's caption repeats
// (#1064); null while the note is empty.
let paletteNoteShown: string | null = null;
// Whether setDisplayAspect held the image to a shape other than the
// raster's, so its pixels are not square on screen (#1321).
let displayHeld = false;
// Whether the provider has answered the mount's own render, with an
// image or an error. Until it has, a control change waits for that
// answer rather than asking again. After an error there is still no
// payload, and keying on one left a panel whose first render failed
// unable to ask for another (#839).
let mountAnswered = false;
// The map target the user chose, held while the picker is put away and
// offers only the source view: the panel lost its handle (#839), the
// axes are a cross-section (#171), or the slice can't be reprojected
// (#822). The snapshot saves it, the render asks for it once the axes
// are a map again, and the picker shows it again on the first answer
// that offers the map targets (#1099). Like any hidden control, the
// picker keeps the user's choice for the next field that takes it.
let heldProjection: string | null = null;
// Set while the picker waits for a variable to replace one gone from
// the file; a render asked for meanwhile would draw a variable nobody
// chose (#839).
let awaitingPick = false;
// Whether restoreState put the saved view's slice in the pickers (#1065).
let sliceRestored = false;
// Set while the heading says nothing is drawn (headNothingDrawn): a
// pick is awaited, or the file cannot be read. Compare and the arrows
// are put away then too, whatever the pickers hold (#1388): picking a
// variable ends the wait, but not a missing file.
let nothingDrawn = DATA.picking;

// --- NetCDF slice picker (#122) -------------------------------------
// SLICE is null for the GRIB panels; for NetCDF it carries the
// renderable variables and the slice the panel opened on. sliceState is
// the live {variableIndex, yDim, xDim, sliceIndices} the controls drive,
// attached to every rerender / overlay request so the provider knows
// which 2-D plane to draw.
// The colormap registry, straight from the Rust side: [{name, label,
// kind, stops}]. Both the picker and the legend gradient are built from
// it, so the colors in the strip are the colors in the image.
const COLORMAPS = DATA.colormaps;
const SLICE = DATA.slice;
// The field's units, for the point-probe readout (#172). Not const:
// a NetCDF panel switches variables inside one webview, and the units
// move with the variable, so gridReady refreshes this. It used to be
// frozen at the variable the panel opened on, which put that
// variable's unit against another variable's numbers.
let UNITS = DATA.units;
// Whether the drawn field's values are whole numbers (#1950): stored as
// integers and not unpacked. Not const, for the reason UNITS is not.
let WHOLE = DATA.wholeNumbers;
// The thinnest stroke an exported PNG draws, in PNG pixels (#1366).
const EXPORT_MIN_STROKE = 1.5;
// Title / subtitle / default filename for the PNG export (#243).
// TITLE_LINE tracks the drawn field for the same reason as UNITS.
let TITLE_LINE = DATA.titleLine;
// SUB_LINE's band-limit note follows the map on screen: a Compare map
// is labeled by whichever operand is band-limited (#814), so every
// gridReady recomposes it over SUB_BASE.
// A GRIB editor moves between messages in place (#1055), and each
// answer for a message picked from its list brings that message's.
let SUB_BASE = DATA.subBase;
let SUB_LINE = DATA.subLine;
// The header's breadcrumb trail before what the page adds (#1057): a
// GRIB message's file, message, level and times, which a pick from the
// editor's list replaces; a slice panel's file or store.
let CRUMB_BASE = DATA.crumbBase;
// The file or store, which stays on the line under the heading even
// while no message is drawn (#1038).
const SOURCE_NAME = DATA.sourceName;
// Tracks the drawn field too: a slice panel's export was named after the
// variable it opened on (#822).
let DEFAULT_PNG_NAME = DATA.defaultPngName;
// Whether this message's u/v run along the grid's axes (#241). The file
// says so; the panel passes it on rather than asking the user.
// Not const, for the reason SUB_BASE is not.
let UV_GRID_RELATIVE = DATA.uvRelativeToGrid;
// The GRIB message drawn, and whether any message in the file can be its
// V component (#1856): taken from every answer on the editor's page, which
// names the message the host drew (#1055).
let currentMessage: number | null = DATA.messageIndex;
// Its identity, Rust's fingerprint, which the saved view names it by
// (#1065), so a reload finds it again in a file that changed.
let currentKey: string | null = DATA.messageKey;
let vOffered = DATA.vOffered;
// The message last picked from the list while its answer, or a later one,
// has not come yet: the host draws it from then on.
let askedMessage: number | null = null;
// Whether the picker offers the map targets. It starts as the answer
// for the field the panel opened on; a slice panel replaces it with the
// answer for each slice it draws (#822), since the picker can move onto
// a variable or an axis pair with a different one.
let mapsOffered = DATA.reprojectable;
// Whether the field on screen is placed on the Earth, which every
// overlay needs (#840). Like mapsOffered, it starts as the answer for
// the field the panel was written for, and a slice panel takes each
// slice render's.
let mapPlaced = DATA.placed;
// Which point operations the field on screen takes (#945): Rust's
// answer, taken like mapPlaced. Contours, arrows and the zonal average
// are asked for only where it says so.
let fieldSupports = DATA.supports;
// The controls the field on screen can't use, grouped by reason
// (#1036): hidden, and named in the "Not available" line. Taken like
// mapPlaced.
// A reason can carry the file's grid family: `<` is escaped in the page's data block.
let unavailable = DATA.unavailable;
let sliceState: SliceSpec | null = SLICE ? Object.assign({}, SLICE.initial, {
  sliceIndices: SLICE.initial.sliceIndices.slice(),
}) : null;
// Field B's held indices for the compare picker (#239). Starts one step
// from Field A, on another field of the variable (nearestSliceB, #2686),
// and follows A until the user steps it.
let compareIndices: number[] = [];

function sliceVariable(idx: number) {
  return SLICE ? SLICE.variables.find((v) => v.index === idx) : undefined;
}

// Whether the user picked Field B (#2686): a GRIB message from its picker,
// or a step of a slice panel's Field B steppers. Until then Field B is the
// page's own guess, the field nearest A that is not A, and it moves with A.
// A pick is kept: it does not follow A afterwards. A new variable starts
// Field B afresh, as it resets A.
let fieldBChosen = false;

// Field B's indices for Field A's slice as the page now holds it: one step
// from A along its time axis, else its first held axis of more than one
// step (#2686).
function nearestCompareIndices(): number[] {
  if (!sliceState) return [];
  const v = sliceVariable(sliceState.variableIndex);
  if (!v) return sliceState.sliceIndices.slice();
  return nearestSliceB(v.dims.map((d) => d.length), sliceState.yDim, sliceState.xDim, v.detectedTimeDim, sliceState.sliceIndices);
}
compareIndices = nearestCompareIndices();

// Field B moved with Field A while the user has not picked it (#2686):
// a slice panel's to the step nearest A's, its steppers with it. Whether it
// moved.
function followSliceB(): boolean {
  if (!SLICE || fieldBChosen || !sliceState) return false;
  const next = nearestCompareIndices();
  if (next.length === compareIndices.length && next.every((x, i) => x === compareIndices[i])) return false;
  compareIndices = next;
  next.forEach((index, dim) => setStepper('#compare-dims', dim, index));
  return true;
}

// A GRIB panel's Field B, moved to the message nearest A at message `a`
// that is another field (#2686), while the user has not picked it. Each
// option carries its message's parameter and grid group. Whether it moved.
function followMessageB(a: number | null): boolean {
  if (SLICE || fieldBChosen || a === null) return false;
  const b = document.getElementById('compare-field-b');
  if (!b) return false;
  const group = (o: HTMLOptionElement, key: 'parameter' | 'grid') =>
    o.dataset[key] !== undefined ? Number(o.dataset[key]) : undefined;
  const fields = Array.from(b.options).map((o) => ({
    index: Number(o.value),
    parameterGroup: group(o, 'parameter'),
    gridGroup: group(o, 'grid'),
  }));
  const next = nearestMessageB(fields, a);
  if (next === null || b.value === String(next)) return false;
  b.value = String(next);
  return true;
}


// Extra fields merged into a rerender / overlay request: the slice spec
// when this is a NetCDF panel, nothing otherwise.
function sliceFields() {
  return sliceState ? { slice: sliceState } : {};
}

// A difference with another open map (#1070): the operation, the other
// map as the host names it, and the words the status line names it by.
// Set by Compare With…, which the host tells the page of, and kept with
// the page while it is hidden; a choice in the Compare controls ends it.
type CrossRider = { op: string; view: string; caption: string };
let crossCompare: CrossRider | null = null;
{
  const saved = (vscode.getState() || {}).page;
  const c = saved && (saved as { compareWith?: unknown }).compareWith as Partial<CrossRider> | undefined;
  if (c && typeof c.op === 'string' && typeof c.view === 'string' && typeof c.caption === 'string') {
    crossCompare = { op: c.op, view: c.view, caption: c.caption };
  }
}

// The next render asked for draws a camera the map beside this one was
// moved to (#1070).
let linkedRender = false;

// A change the host asked for (#1070), or any render asked for after the
// ready (#2682), while the page waited for its first answer, which drops
// a render asked for then: asked for once that answer is in.
let renderOwed = false;
// Whether the page has posted its ready, which asks for its first render.
let readyPosted = false;
function renderAsTold() {
  if (mountAnswered) requestRender();
  else renderOwed = true;
}

function setCrossCompare(rider: CrossRider | null) {
  crossCompare = rider;
  savePage({ compareWith: rider || undefined });
}

// The difference-map request rider (#239): when an operation is chosen
// and a Field B is selected, combine field A (this message) with B. Off
// (empty operation) or no picker → a plain single-field render. The
// provider validates the op and index and falls back to single render.
function compareRequest() {
  // A difference with another map, which Compare With… chose (#1070).
  if (crossCompare) return { compare: crossCompare };
  const opEl = document.getElementById('compare-op');
  if (!opEl || !opEl.value) return {};
  if (SLICE) {
    // NetCDF: Field B is the same variable at its own slice indices.
    if (!sliceState) return {};
    return { compare: {
      op: opEl.value,
      variableIndexB: sliceState.variableIndex,
      sliceIndicesB: compareIndices.slice(),
    } };
  }
  // GRIB: Field B is another message in the file.
  const bEl = document.getElementById('compare-field-b');
  if (!bEl || bEl.value === '') return {};
  return { compare: { op: opEl.value, messageIndexB: Number(bEl.value) } };
}

// --- Which controls show (#1054) --------------------------------------
// Every control's hidden, disabled and reason come from controlStates,
// a function of the facts below and nothing else, and are put on the
// page by syncControls: hidden by the hidden attribute, the page's one
// way to hide a control. Called whenever one of the facts moves. A
// control hidden keeps its value for when it shows again.

// A GRIB panel is offering the messages of a changed file (#959).
let messagesOffered = false;
// Whether Log₁₀ has a positive floor, as last known. Only an answer, a
// typed minimum (updateLogAvailability) or a refusal for log₁₀ says;
// with no picture (a page loaded again, a pick awaited) nothing has, so
// the box keeps the last verdict. Enabled until something says no: a
// ticked box restored with the page must be asked for as log₁₀.
let logFloor = true;
// What that verdict was judged on, which its reason names (#1058).
let logFloorFrom: LogFloorFrom | undefined;
// Cancel was pressed and the busy line it ends is still up (syncBusy).
let canceling = false;

function controlFacts() {
  const el = ((id: string) => document.getElementById(id)) as Document['getElementById'];
  const on = (id: string) => { const e = el(id) as HTMLInputElement | null; return !!(e && e.checked); };
  const manual = (name: string) => {
    const e = document.querySelector<HTMLInputElement>('input[name="' + name + '"]:checked');
    return !!e && e.value === 'manual';
  };
  const animate = el('animate-dim');
  const keys = [];
  for (const g of unavailable) for (const c of g.controls) keys.push(c.key);
  const nothing = namesNoField() || drawnNoCells;
  return {
    unavailable: keys,
    crossSection: !!SLICE && isCrossSection(),
    noFieldNamed: namesNoField(),
    nothingDrawn: nothing,
    noPicture: !lastPayload && (nothing || mountAnswered),
    // Before the first answer the picture is on its way, and an export
    // pressed then waits for it (#2142), so that is not "nothing drawn".
    nothingToExport: (!lastPayload && (nothing || mountAnswered)) || drawnNoCells,
    awaitingPick: !!SLICE && awaitingPick,
    // The editor picks a message from its list, not from a second picker
    // (#1055).
    messagesOffered: messagesOffered && !DATA.viewer,
    projection: (el('picker-projection') || {} as { value?: string }).value || 'source',
    rangeManual: manual('range-mode'),
    boundsManual: manual('bounds-mode'),
    graticule: on('overlay-graticule'),
    contours: on('overlay-contours'),
    arrows: on('overlay-vectors'),
    noVComponent: !SLICE && !vOffered,
    frameUnsettled: vectorFrameUnsettled(),
    compare: !!(el('compare-op') || {} as { value?: string }).value,
    lineAxes: !!SLICE && lineAxes().length > 0,
    animateAxes: !!animate && animate.options.length > 0,
    logFloor: logFloor,
    logFloorFrom: logFloorFrom,
    wholeNumbers: WHOLE,
  };
}

// Put controlStates' answer on the page. Says whether a control that
// went held the keyboard focus.
function syncControls() {
  const states = controlStates(controlFacts());
  const focused = document.activeElement;
  let focusLost = false;
  for (const id of Object.keys(states)) {
    const el = document.getElementById(id);
    if (!el) continue;
    const s = states[id];
    if (s.hidden && !el.hidden && focused && focused !== document.body && el.contains(focused)) focusLost = true;
    if (el.hidden !== s.hidden) el.hidden = s.hidden;
    if (/^(INPUT|BUTTON|SELECT)$/.test(el.tagName) && (el as FormControl).disabled !== s.disabled) (el as FormControl).disabled = s.disabled;
    showReason(el, s.disabled ? s.reason : null);
  }
  syncMapText();
  return focusLost;
}

// The map's name, and the text a screen reader is given in place of
// the picture (#1059): what the picture on screen is of, its smallest,
// mean and largest value, and where the extremes are. Read from the
// answer that drew it, not from the controls, which a render on its
// way may already have moved, nor from the heading, which a failed
// render names its own field in.
function syncMapText() {
  const canvas = document.getElementById('canvas');
  const text = document.getElementById('map-summary');
  if (!canvas || !text) return;
  const p = lastPayload;
  const label = p
    ? composeMapLabel(p.titleLine, compareOpLabel(p), isCrossSectionOf(p.slice || null))
    : composeMapLabel(null);
  // The provider says which units the figures are in: a combined map's
  // only when its two fields share them (summaryUnits). A page answer
  // from before it, with none, keeps the field's own.
  const units = p ? (typeof p.summaryUnits === 'string' ? p.summaryUnits : p.parameterUnits) : '';
  const summary = p ? composeMapSummary(p.summary ?? null, units, p.wholeNumbers === true) : '';
  if (canvas.getAttribute('aria-label') !== label) canvas.setAttribute('aria-label', label);
  if (text.textContent !== summary) text.textContent = summary;
}

// A control unavailable for now says why (#1058). The reason is the
// tooltip of the control and of its label (a disabled control gets no
// pointer events, so its label shows the tooltip), and the text of a
// node the control's aria-describedby names, read with the control by
// a screen reader. The node is hidden: a description is read from a
// hidden node it names, and the eye gets the tooltip. null takes the
// reason away and puts the control's own tooltip back. A control with
// no id names its node with nodeId. The panel's controls are disabled
// with a reason only through here, so the keyboard path (#1059) can
// read any reason from the node aria-describedby names.
function showReason(el: HTMLElement, reason: string | null, nodeId = reasonNodeId(el.id)) {
  const label = el.closest('label');
  const targets = label ? [el, label] : [el];
  const named = (el.getAttribute('aria-describedby') || '').split(/\s+/).filter((s) => s && s !== nodeId);
  let node = document.getElementById(nodeId);
  if (reason) {
    for (const t of targets) {
      // The own tooltip is kept once, the first time a reason covers it.
      // Code that changes a control's tooltip while it may hold a reason
      // (as Play/Pause would, were Play given one) must write
      // data-own-title too while it is there, or the reason
      // going puts back a stale one.
      if (!t.hasAttribute('data-own-title')) t.setAttribute('data-own-title', t.getAttribute('title') || '');
      if (t.title !== reason) t.title = reason;
    }
    if (!node) {
      // Kept apart from the controls, so no row's layout, text or
      // :last-child rule counts it.
      let home = document.getElementById('control-reasons');
      if (!home) {
        home = document.createElement('div');
        home.id = 'control-reasons';
        home.hidden = true;
        document.body.appendChild(home);
      }
      node = document.createElement('span');
      node.id = nodeId;
      node.hidden = true;
      home.appendChild(node);
    }
    if (node.textContent !== reason) node.textContent = reason;
    named.push(nodeId);
  } else {
    for (const t of targets) {
      const own = t.getAttribute('data-own-title');
      if (own === null) continue;
      t.removeAttribute('data-own-title');
      if (own) t.title = own;
      else t.removeAttribute('title');
    }
    if (node) node.textContent = '';
  }
  const list = named.join(' ');
  if ((el.getAttribute('aria-describedby') || '') !== list) {
    if (list) el.setAttribute('aria-describedby', list);
    else el.removeAttribute('aria-describedby');
  }
}

// Field B's picker (a GRIB message, or a slice panel's steppers) shows
// only while Compare has an operation (#1715): with Compare off it
// changes nothing on the map. Its choice is kept while hidden.
function syncCompareFieldB() {
  syncControls();
}

// The V component, the arrow spacing and the note that the file states
// its components along the grid's axes (#1945) show only while Arrows
// is ticked (#1715). The arrows' color and weight stay, as every
// overlay layer's do.
function syncVectorFields() {
  syncControls();
}

// Everything that follows the controls' values rather than holding one
// (#1065): which controls show and take input (controlStates), and
// whether the color field is drawn under Contours "only". A restored
// view and a user's change both end here, so the two cannot disagree.
function syncDependentControls() {
  syncControls();
  applyContoursOnly();
}

// Rebuild the per-variable axis controls: the X / Y dimension selectors
// and one index slider per non-horizontal dimension. Called on mount and
// whenever the variable changes (its dimensions differ).
function buildSliceAxes() {
  const wrap = document.getElementById('slice-dims');
  const ySel = document.getElementById('slice-y');
  const xSel = document.getElementById('slice-x');
  if (!wrap || !ySel || !xSel || !sliceState) return;
  const v = sliceVariable(sliceState.variableIndex);
  if (!v) return;
  // What the reader could not read of the variable's attributes
  // (#1604): it is drawn without them, which can change what is
  // drawn when one is a units or _FillValue (#1681), and this
  // says what it is shown without. Then which of its coordinates
  // are read as latitude or longitude from their names alone,
  // because the attributes that would say were lost (#1687). Then
  // which of its 1-D coordinates hold values no latitude or
  // longitude can, so the field is not placed (#1727). Then which
  // chunks of its coordinates a Zarr store never wrote, which are
  // placed at their fill value, so a fill of 0 that is no real
  // position is never a silent stripe at 0 degrees (#1305). Last,
  // which coordinates those notes could not be read from, so a note
  // left out is never silent either (#2575).
  const variableNote = document.getElementById('slice-variable-note');
  if (variableNote) {
    variableNote.textContent = joinNotes([
      v.attributesNotRead,
      v.placedByName,
      v.notPlaced,
      v.coordinatesNotWritten,
      v.notesNotRead,
    ]);
  }
  const dimOptions = v.dims
    .map((d, i) => '<option value="' + i + '">' + escapeAttr(d.name) + '</option>')
    .join('');
  ySel.innerHTML = dimOptions;
  xSel.innerHTML = dimOptions;
  ySel.value = String(sliceState.yDim);
  xSel.value = String(sliceState.xDim);
  wrap.innerHTML = dimStepperHtml(v, sliceState.yDim, sliceState.xDim, sliceState.sliceIndices);
  requestStepperAxes();
  fillSliceCoordinates();
  buildAnimationControls();
  explainSingleSteppers(wrap, v);
  fillLineAxes();
  syncCrossSectionMode();
}

// One slider + number per dimension that isn't an image axis, reading
// its value from the indices array. Shared by Field A (#slice-dims) and
// the compare Field B (#compare-dims); a container-delegated listener
// reads data-dim to drive the right index array, so both use data-dim.
//
// Each stepper names the coordinate at its index beside the number
// (#1041), 'level 6 500 millibar (6 of 17)', the number and the place
// counted from 1 (#2422). The coordinate is filled in by
// fillSliceCoordinates once the axis's values are known; an axis with
// none shows the position and place alone. Field B's are named as Field B's, since with the main
// steppers scrolled away they were taken for the panel's own. A
// separator stands between two steppers, which ran together as
// '0–11level'.
function dimStepperHtml(v: VariableInfo, yDim: number, xDim: number, indices: number[], fieldB?: boolean) {
  let html = '';
  for (let i = 0; i < v.dims.length; i++) {
    if (i === yDim || i === xDim) continue;
    const len = v.dims[i].length;
    const max = Math.max(0, len - 1);
    // Escaped like every other value written into the markup: the indices
    // come from the page's data block, which the page reads as text.
    const index = Number(indices[i]) || 0;
    const val = escapeAttr(String(index));
    // The slider, the slice state and everything saved or sent keep the
    // 0-based array index, which the CSV export, the napi slice API and
    // ncdump speak. The number box and the hint count the position from
    // 1, as a GRIB slider's "(n of N)" does (#2422). A dimension with
    // nothing to step says so and disables its controls rather than
    // offering a slider that cannot move.
    const single = len <= 1;
    const off = single ? ' disabled' : '';
    // A label names only the first control in it, the slider, so the
    // number box carries its own name (#1059).
    const named = (fieldB ? 'Field B \u00b7 ' : '') + escapeAttr(v.dims[i].name);
    html += '<label class="slice-index"><span class="slice-name">' + named +
      '</span> <input type="range" class="slice-slider" data-dim="' + i + '" min="0" max="' + max +
      '" value="' + val + '"' + off + '>' +
      '<input type="number" class="slice-number" data-dim="' + i + '" min="1" max="' + (max + 1) +
      '" value="' + escapeAttr(String(index + 1)) + '"' + off + ' aria-label="' + named + ' position"> <span class="slice-coord" data-coord-dim="' + i + '"></span>' +
      ' <span class="slice-note" data-note-dim="' + i + '"></span>' +
      ' <span class="slice-len" data-len-dim="' + i + '">' + escapeAttr(slicePlace(index, len)) + '</span></label>';
  }
  return html;
}

// The coordinate at index along dimension dim of the variable on
// the picker, as formatCoordinate writes it: '' while its values are
// being asked for, null when the axis has none there (no coordinate
// array, one too short, or a value that is not a number).
function coordinateAt(dim: number, index: number) {
  const axis = axisCache[axisKey(dim)];
  if (axis === undefined) return '';
  return coordinateText(axis, index);
}

// An axis's axisDecimals (#1459), found once per coordinate array: a
// stepper and the subtitle ask on every frame of an animation. Kept
// on the function, so it holds whenever the script first calls it.
// Keyed on the array alone: a coordinate array has only one units
// and one calendar.
function cachedAxisDecimals(values: readonly number[], units: string|null, calendar: string|null): number {
  const memo = (cachedAxisDecimals as Memoized).memo || ((cachedAxisDecimals as Memoized).memo = new WeakMap());
  if (!memo.has(values)) memo.set(values, axisDecimals(values, units, calendar));
  return memo.get(values)!;
}

// An axis's coordinate at index as formatCoordinate writes it, or null
// (axisCoordinateLabel). An axis missing some of its coordinates keeps
// the rest, labeled as the axis would be with all of them, and a gap
// reads as a dash (#2535).
function coordinateText(axis: AxisValues | null | undefined, index: number) {
  if (!axis) return null;
  const gaps = !axis.coordinates && axis.coordinatesWithGaps;
  if (gaps) return gappedCoordinate(gaps, index, cachedAxisDecimals);
  return axisCoordinateLabel(axis, index, cachedAxisDecimals);
}

// Why an axis's times are not dates, from the axis or, on an axis with
// gaps, from what it carries (#1604, #2535).
function axisNote(axis: AxisValues | null | undefined) {
  if (!axis) return null;
  const gaps = !axis.coordinates && axis.coordinatesWithGaps;
  return gaps ? gappedAxis(gaps).notDated || null : axis.notDated;
}

// Ask for the values of every axis a stepper holds, so each can be
// named by its coordinate (#1041). Each is asked for once per
// variable and kept, as the cross-section rails' are.
function requestStepperAxes() {
  const v = sliceState && sliceVariable(sliceState.variableIndex);
  if (!v) return;
  for (let i = 0; i < v.dims.length; i++) {
    if (i !== sliceState!.yDim && i !== sliceState!.xDim) requestAxis(i);
  }
}

// Set a coordinate or a note so it wraps only at its spaces: each word
// is its own nowrap span, so a date such as 1870-01-01 is never broken
// after a hyphen when the box is narrow, as Field B's is (#1841). The
// text, as read or copied, is unchanged.
function setWrappable(el: Element, text: string) {
  el.textContent = '';
  if (!text) return;
  text.split(' ').forEach((word: string|null, i: number) => {
    if (i > 0) el.appendChild(document.createTextNode(' '));
    const span = document.createElement('span');
    span.className = 'slice-word';
    span.textContent = word;
    el.appendChild(span);
  });
}

// Write each stepper's coordinate beside it, Field A's and Field B's,
// from the index it holds now: called as an index moves (a slider
// drag included) and as an axis's values arrive.
function fillSliceCoordinates() {
  const v = sliceState && sliceVariable(sliceState.variableIndex);
  const fill = (container: string, indices: number[]) => {
    document.querySelectorAll<HTMLElement>(container + ' [data-len-dim]').forEach((el) => {
      const dim = Number(el.dataset.lenDim);
      if (v && v.dims[dim]) el.textContent = slicePlace(indices[dim] || 0, v.dims[dim].length);
    });
    // A screen reader hears the place, not the 0-based index.
    document.querySelectorAll<HTMLInputElement>(container + ' input.slice-slider[data-dim]').forEach((el) => {
      const dim = Number(el.dataset.dim);
      if (v && v.dims[dim]) el.setAttribute('aria-valuetext', (indices[dim] || 0) + 1 + ' of ' + v.dims[dim].length);
    });
    document.querySelectorAll<HTMLElement>(container + ' .slice-coord').forEach((el) => {
      const dim = Number(el.dataset.coordDim);
      const text = coordinateAt(dim, indices[dim] || 0);
      setWrappable(el, text || '');
    });
    // Why a time reads as a number, when the file's attributes are
    // why (#1604): beside the number, so it is not taken for a fault.
    document.querySelectorAll<HTMLElement>(container + ' .slice-note').forEach((el) => {
      const axis = axisCache[axisKey(Number(el.dataset.noteDim))];
      const note = axisNote(axis);
      setWrappable(el, note ? '(' + note + ')' : '');
    });
  };
  if (!sliceState) return;
  fill('#slice-dims', sliceState.sliceIndices);
  fill('#compare-dims', compareIndices);
}

// Field B's index steppers (the compare picker), same variable + image
// axes as Field A but its own held indices. Rebuilt alongside Field A's
// whenever the variable or axes change.
function buildCompareAxes() {
  const wrap = document.getElementById('compare-dims');
  if (!wrap || !sliceState) return;
  const v = sliceVariable(sliceState.variableIndex);
  if (!v) return;
  // A variable with no dimension to hold still has no steppers, and
  // the row still says which field is B.
  wrap.innerHTML = dimStepperHtml(v, sliceState.yDim, sliceState.xDim, compareIndices, true) || 'Field B';
  explainSingleSteppers(wrap, v);
  fillSliceCoordinates();
}

// A stepper for a dimension of length 1 is disabled, and says why like
// every disabled control (#1058). Its slider and number box share one
// reason node, named for the container and the dimension.
function explainSingleSteppers(wrap: HTMLElement, v: VariableInfo) {
  // The steppers were just rebuilt: no node keeps the old variable's
  // reasons.
  const prefix = wrap.id + '-dim-';
  document.querySelectorAll('#control-reasons > [id^="' + prefix + '"]').forEach((n) => { n.textContent = ''; });
  wrap.querySelectorAll<HTMLInputElement>('input[data-dim]:disabled').forEach((el) => {
    const dim = Number(el.dataset.dim);
    const d = v.dims[dim];
    if (d) showReason(el, singleSliceReason(d.name), reasonNodeId(wrap.id + '-dim-' + dim));
  });
}

// The index a stepper control holds, or null for a number box that is
// empty or half typed, which leaves the index as it was. A slider holds
// the index; the number box holds the position, counted from 1.
function typedIndex(t: HTMLInputElement) {
  if (t.type !== 'number') return Number(t.value);
  return t.value === '' || !Number.isFinite(Number(t.value)) ? null : Math.floor(Number(t.value)) - 1;
}

// Put a dimension's index in its slider and number box.
function setStepper(container: string, dim: number, index: number) {
  document.querySelectorAll<HTMLInputElement>(container + ' [data-dim="' + dim + '"]').forEach((el) => {
    const value = String(el.type === 'number' ? index + 1 : index);
    if (el.value !== value) el.value = value;
  });
}

function syncCompareIndex(dim: number, value: number) {
  const v = sliceState ? sliceVariable(sliceState.variableIndex) : null;
  const max = v ? Math.max(0, v.dims[dim].length - 1) : 0;
  const clamped = Math.min(max, Math.max(0, Math.floor(value || 0)));
  compareIndices[dim] = clamped;
  setStepper('#compare-dims', dim, clamped);
  fillSliceCoordinates();
}

// Minimal attribute escaper for the option/label text we build in JS
// (variable + dimension names come from the decoded file).
function escapeAttr(s: string) {
  return String(s).replace(/[&<>"']/g, (c) => ({
    '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;',
  } as Record<string, string>)[c]);
}

function syncSliceIndex(dim: number, value: number) {
  if (!sliceState) return;
  const v = sliceVariable(sliceState.variableIndex);
  const max = v ? Math.max(0, v.dims[dim].length - 1) : 0;
  const clamped = Math.min(max, Math.max(0, Math.floor(value || 0)));
  sliceState.sliceIndices[dim] = clamped;
  // Keep the paired slider + number input in lockstep. Scoped to Field
  // A's container so it never touches Field B's steppers (which share
  // the same data-dim values).
  setStepper('#slice-dims', dim, clamped);
  // Field B the user has not picked stays one step from A (#2686).
  followSliceB();
  fillSliceCoordinates();
}

// --- Cross-sections (#171) -------------------------------------------
// Any two axes may be the image's. When they are not the file's own
// latitude/longitude pair, the plane is not a map: nothing places it on
// the Earth, so the projection picker and the overlays are put away and
// the axes are labeled from their coordinate arrays instead.
//
// The axis values are asked for per (variable, axis) and kept, because
// they change only when the picker does and reading one must not cost a
// decode.
let axisCache: Record<string, AxisValues | null> = {};
let axisPending: Record<string, boolean> = {};

// Whether the slice the pickers hold is a cross-section: what the
// next render is, and what the controls are set up for. The rails
// ask it of the slice on screen (#1145).
function isCrossSection() {
  return isCrossSectionOf(sliceState);
}

function isCrossSectionOf(spec: SliceSpec|null) {
  if (!spec) return false;
  const v = sliceVariable(spec.variableIndex);
  if (!v) return false;
  return !isMapSlice(spec.yDim, spec.xDim, v.detectedYDim, v.detectedXDim);
}

function axisKey(dim: unknown) {
  return axisKeyOf(sliceState, dim);
}

// An axis of the variable a slice spec is of, as the cache files it.
function axisKeyOf(spec: SliceSpec|null, dim: unknown) {
  return spec ? spec.variableIndex + ':' + dim : '';
}

// Ask the host for an axis's coordinates once, then redraw the rails.
// The axis is of the slice the pickers hold, or of the slice spec
// given: the rails ask for the axes of the slice on screen (#1145).
function requestAxis(dim: number, spec?: SliceSpec | null) {
  const of = spec || sliceState;
  const key = axisKeyOf(of, dim);
  if (!key || axisCache[key] !== undefined || axisPending[key]) return;
  axisPending[key] = true;
  vscode.postMessage({ type: 'axisRequest', dim: dim, slice: of });
}

function handleAxisResult(msg: AxisResultReply) {
  // Kept under the variable it was asked for, which the answer names:
  // the picker can have moved on meanwhile, and an answer filed under
  // the variable on it now would label that one with another's
  // values (#1041).
  const key = typeof msg.variableIndex === 'number' ? msg.variableIndex + ':' + msg.dim : axisKey(msg.dim);
  if (key) {
    axisPending[key] = false;
    // With no handle (the document was read again into bytes that did
    // not open; #839, #1338) nothing is known about the axis, so it is
    // asked for again once the file opens, not kept as none.
    if (msg.handleGone !== true) axisCache[key] = msg.result || null;
  }
  // A render held for the Y axis goes now: on its values, or without
  // them, since a panel with no handle answers the render with why.
  if (awaitingYAxis && (msg.handleGone === true || yAxisKnown())) {
    const send = awaitingYAxis;
    awaitingYAxis = null;
    send();
  }
  drawAxisRails();
  fillSliceCoordinates();
  updateFrameLabel();
  // While a pick is awaited nothing is drawn, and the line names only
  // the file (headNothingDrawn): an axis answering then must not bring
  // back the slice of a variable nobody picked (#1230), nor while the
  // file cannot be read (#1388).
  if (!awaitingPick && !nothingDrawn) updateSubtitle();
}

// A render held until the Y axis's values arrive (#1043): which way up
// a cross-section's rows go depends on them, and a render drawn the
// wrong way up and then redrawn would flash. Only the latest is kept.
let awaitingYAxis: (() => void) | null = null;

function yAxisKnown() {
  return !!sliceState && axisCache[axisKey(sliceState.yDim)] !== undefined;
}

function whenYAxisKnown(send: () => void) {
  if (!isCrossSection() || yAxisKnown()) {
    awaitingYAxis = null;
    send();
    return;
  }
  awaitingYAxis = send;
  requestAxis(sliceState!.yDim);
}

// Whether the next render should draw the rows bottom-up: Flip Y axis,
// turned over once more for a cross-section whose vertical Y axis
// storage order puts the wrong way up (#1043). So the box stays the
// user's override of the default, on either orientation. This is what
// a render asks for, read from the box and the Y axis as they are
// now; the image on screen can be an older render (see drawnFlipY).
function rowsFlipped() {
  const box = !!(document.getElementById('flip-y') && document.getElementById('flip-y')!.checked);
  if (!isCrossSection()) return box;
  return box !== verticalAxisFlips(shownAxis(axisCache[axisKey(sliceState!.yDim)]));
}

// The options the image on screen was drawn with, as its render
// echoes them (#1114), or null before the first render. Between a
// change and the render it asks for, the controls already say the
// new image while the old one is still shown, so what reads the
// image on screen reads these.
function drawnOptions() {
  return (lastPayload && lastPayload.options) || null;
}

// Whether the image on screen has its rows bottom-up (#1114). Between
// a Flip Y toggle or a Y axis answer and the render that follows,
// rowsFlipped() already says the new way while the old image is
// still shown, so the rails, the probe and the overlays read this.
// Before the first render there is no image, and the request is for
// the one to come.
function drawnFlipY() {
  const drawn = drawnOptions();
  return drawn && typeof drawn.orientation === 'string' ? drawn.orientation === 'flipped' : rowsFlipped();
}

// The projection of the image on screen (#1114): the provider's own
// answer, which is the source view when the slice could not take the
// target asked for. The picker's value until the first render.
function drawnProjection() {
  const drawn = drawnOptions();
  if (drawn && typeof drawn.projection === 'string') return drawn.projection;
  return (document.getElementById('picker-projection') || {} as { value?: string }).value || 'source';
}

// The projection the next render asks for: the picker's, or the map
// target held while a slice waits for its axes (#1099). What a render
// request carries (currentOptions(true)), and what a gesture's window
// is written for (#1147).
function requestedProjection() {
  if (heldProjection !== null && !isCrossSection()) return heldProjection;
  return (document.getElementById('picker-projection') || {} as { value?: string }).value || 'source';
}

// The projection a gesture's window is for. The source view held while the
// picker is on the map a field with no source view was moved to (#2134)
// is not what that field is drawn in: the picker's map is.
function gestureProjection() {
  if (heldProjection !== 'source') return requestedProjection();
  return (document.getElementById('picker-projection') || {} as { value?: string }).value || 'source';
}

// Place the tick labels down the left of the image and under it. A label
// sits at the fraction of the image its index does — the center of its
// row or column, or between two centers for a round value that falls
// between two points (#1229) — and reads that value, or the index
// when the file gives the axis no coordinates. Then each rail's labels
// are fitted inside it (#1043): an end label is slid inward rather
// than run into the other rail, the color bar or the note above the
// image, and one that would overlap a neighbor is dropped.
// The labels are placed and bounded by the image, not by the rail: the
// rail's own box can run a few pixels past the image (#1043, seen in
// CI, where a 37 px image sat in a 40 px row), and a label inside the
// rail but past the image's edge runs into the corner or under the
// note above. A label's fraction is of the image too.
function fitRail(rail: HTMLElement, vertical: boolean) {
  const box = rail.getBoundingClientRect();
  const canvas = document.getElementById('canvas');
  const image = canvas ? canvas.getBoundingClientRect() : box;
  const lo = vertical ? image.top - box.top : image.left - box.left;
  const extent = vertical ? image.height : image.width;
  // Not laid out yet: the percentages stand until the ResizeObserver
  // that sees it laid out fits them.
  if (!(extent > 0)) return;
  const spans = Array.from(rail.children) as HTMLElement[];
  const starts = layoutAxisLabels(spans.map((s) => {
    const r = s.getBoundingClientRect();
    return { center: lo + (Number(s.dataset.at) / 100) * extent, size: vertical ? r.height : r.width };
  }), lo, lo + extent, 4);
  const edge = vertical ? visibleLeft(rail) : 0;
  spans.forEach((s, i) => {
    if (starts[i] === null) { s.remove(); return; }
    // A Y label wider than a rail squeezed to its least is dropped
    // like one that does not fit where it would leave the page, so
    // none is cut off (#1529). One that only runs into the page's
    // gutter, left of the rail, is drawn: it can still be read.
    if (vertical && s.getBoundingClientRect().left < edge - 0.5) { s.remove(); return; }
    s.style.transform = 'none';
    if (vertical) s.style.top = starts[i] + 'px'; else s.style.left = starts[i] + 'px';
  });
}

// The leftmost x at which an element's content is still drawn: the
// document's left edge (left of the viewport while the page is
// scrolled right), or the inner edge of an ancestor that clips its
// overflow, whichever is further right (#1529).
function visibleLeft(el: HTMLElement) {
  let edge = -window.scrollX;
  for (let a = el.parentElement; a; a = a.parentElement) {
    if (getComputedStyle(a).overflowX !== 'visible') edge = Math.max(edge, a.getBoundingClientRect().left + a.clientLeft);
  }
  return edge;
}

// A dated axis's earliest and latest coordinate as the rail writes a
// date (railTicks): the span of the axis, not of its ticks, and in
// time order whichever way the axis is stored or drawn (#1529).
// null where the axis has no date at an end or fewer than two
// distinct finite coordinates. An axis with gaps comes as shownAxis
// gives it, and its gaps are no end (#2559).
function datedSpan(axis: ReturnType<typeof shownAxis>) {
  const values = axis && axis.coordinates;
  if (!values || !datedAxis(axis)) return null;
  let low = Infinity;
  let high = -Infinity;
  for (const x of values) {
    if (!Number.isFinite(x)) continue;
    if (x < low) low = x;
    if (x > high) high = x;
  }
  if (!(low < high)) return null;
  const decimals = axisDecimals(values, axis!.units, axis!.calendar);
  const at = (x: number) => formatAxisValue(x, axis!.units, decimals, axis!.calendar);
  return [at(low), at(high)];
}

// An element's laid-out size as "WxH", whole pixels.
function sizeKey(box: DOMRect) {
  return Math.round(box.width) + 'x' + Math.round(box.height);
}

// What the rails are fitted to: the image's size and the Y rail's
// width (#1529).
function railsKey(image: HTMLElement, railY: HTMLElement) {
  return sizeKey(image.getBoundingClientRect()) + '|' + Math.round(railY.getBoundingClientRect().width);
}

function drawAxisRails() {
  const railY = document.getElementById('axis-y');
  const railX = document.getElementById('axis-x');
  const caption = document.getElementById('axis-caption');
  if (!railY || !railX || !caption) return;
  // The rails label the image on screen: its slice (#1145) and its
  // orientation (#1114), not the ones a render on its way will have.
  // The pickers can be on another variable or axis pair meanwhile.
  // With no image on screen (cleared, #1408) there is nothing to label.
  const spec = drawnSpec();
  const cross = !!lastPayload && isCrossSectionOf(spec);
  railY.toggleAttribute('hidden', !cross);
  railX.toggleAttribute('hidden', !cross);
  caption.toggleAttribute('hidden', !cross);
  if (!cross || !spec) {
    railY.innerHTML = '';
    railX.innerHTML = '';
    caption.textContent = '';
    const wrapEl = document.getElementById('plot-wrap');
    if (wrapEl) wrapEl.style.removeProperty('--rail-y');
    return;
  }
  const v = sliceVariable(spec.variableIndex);
  if (!v) return;
  const flip = drawnFlipY();
  const axisY = axisCache[axisKeyOf(spec, spec.yDim)];
  const axisX = axisCache[axisKeyOf(spec, spec.xDim)];
  // What the rails label and the caption names: on an axis with gaps,
  // the values it has (#2559).
  const shownY = shownAxis(axisY);
  const shownX = shownAxis(axisX);
  const rows = lastPayload!.height;
  const cols = lastPayload!.width;

  // A rail's ticks (railTicks), each at the row or column its value
  // falls in, fractional between two, counted from the top or the
  // left and in that order. flipped: the renderer draws row 0 first,
  // and a render drawn flipped turns the plane over.
  const ticksOf = (axis: ReturnType<typeof shownAxis>, length: number, count: number, flipped: boolean) => railTicks(axis, length, count)
    .map((t) => ({ pos: flipped ? length - 1 - t.index : t.index, text: t.text }))
    .sort((a, b) => a.pos - b.pos);
  railY.innerHTML = ticksOf(shownY, rows, 6, flip)
    .map((t) => {
      const at = ((t.pos + 0.5) / rows) * 100;
      return '<span data-at="' + at + '" style="top:' + at + '%">' + escapeAttr(t.text) + '</span>';
    })
    .join('');
  // The Y rail is as wide as its widest label, from 6.5rem up to
  // 12rem, so a label wider than 6.5rem, such as a time with a
  // fraction of a second (#1481), is not dropped at a width that has
  // room for it (#1925). The CSS clamp still gives the room up in a
  // narrow panel, where #1529 drops what does not fit.
  const wrapEl = document.getElementById('plot-wrap');
  if (wrapEl) {
    const rem = parseFloat(getComputedStyle(document.documentElement).fontSize) || 16;
    const pad = 0.35 * rem + 2;
    const widest = Array.from(railY.children)
      .reduce((w, s) => Math.max(w, s.getBoundingClientRect().width), 0);
    const want = Math.min(12 * rem, Math.max(6.5 * rem, Math.ceil(widest + pad)));
    wrapEl.style.setProperty('--rail-y', want + 'px');
  }
  railX.innerHTML = ticksOf(shownX, cols, 5, false)
    .map((t) => {
      const at = ((t.pos + 0.5) / cols) * 100;
      return '<span data-at="' + at + '" style="left:' + at + '%">' + escapeAttr(t.text) + '</span>';
    })
    .join('');
  fitRail(railY, true);
  fitRail(railX, false);
  // The image size the rails were last fitted to, so a reader (the
  // test driver) can tell fitted labels from ones still placed for
  // the size before (#1043).
  const wrap = document.getElementById('plot-wrap');
  const image = document.getElementById('canvas');
  // The Y rail's width is part of the size: a narrower rail drops the
  // labels that no longer fit with the image unchanged (#1529).
  if (wrap && image) wrap.dataset.fitted = railsKey(image, railY);
  // Each axis as its pieces: the name, then its unit if it has one.
  // A time its rail labels with dates needs none; one the rail
  // labels with numbers keeps them: on a calendar with no dates
  // (#1033), or with no date at an end (#1593).
  // A dated axis whose rail kept no labels, such as a Y rail squeezed
  // to its least or an X rail under a narrow image, says its earliest
  // and latest date here instead, so the page never leaves the axis
  // with no time on it (#1529). The span is a piece of runs, each
  // date one, so a line breaks at " to ", never inside a date.
  const xSpan = railX.children.length === 0 ? datedSpan(shownX) : null;
  const ySpan = railY.children.length === 0 ? datedSpan(shownY) : null;
  const pieces = (label: string, axis: AxisValues | null | undefined, dim: number, span: string[]|null) => {
    const base = axis ? axis.dimension : v.dims[dim].name;
    const labeled = shownAxis(axis);
    const shown = labeled ? displayUnits(labeled.units) : '';
    const dated = / since /i.test(shown) && datedAxis(labeled);
    if (dated && span) return [label + base, ['(' + span[0], 'to', span[1] + ')']];
    return shown && !dated ? [label + base, '(' + shown + ')'] : [label + base];
  };
  // Each piece is kept whole where it fits, and the dot between the
  // axes ends the x axis's last piece, held to its last character by
  // a no-break space in an unbreakable span: a narrow panel breaks
  // the caption between pieces, never with the dot on a line of its
  // own, however wide the font (#1429), as the steppers keep theirs
  // (#1393).
  const x = pieces('x: ', axisX, spec.xDim, xSpan);
  const last = x.length - 1;
  caption.replaceChildren();
  x.concat(pieces('y: ', axisY, spec.yDim, ySpan)).forEach((text, i) => {
    if (i > 0) caption.append(' ');
    const span = document.createElement('span');
    span.className = 'axis-caption-piece';
    if (Array.isArray(text)) {
      // The x axis's span ends with the dot, held to its last date.
      text.forEach((run, k) => {
        if (k > 0) span.append(' ');
        const whole = document.createElement('span');
        whole.className = 'axis-caption-run';
        whole.textContent = i === last && k === text.length - 1 ? run + '\u00a0·' : run;
        span.append(whole);
      });
    } else if (i === last) {
      const tail = document.createElement('span');
      tail.className = 'axis-caption-dot';
      tail.textContent = text.slice(-1) + '\u00a0·';
      span.append(text.slice(0, -1), tail);
    } else {
      span.textContent = text;
    }
    caption.append(span);
  });
}

// Take a slice render's own answer to whether it can be reprojected
// (#822); see applyReprojectable. A choice the answer takes off the
// picker is held, and a held one goes back on once the answer offers
// it again (#1099). Returns whether the selection moved.
function applySliceGrid(sliceGrid: SliceAnswer) {
  const next = followSliceGrid(
    document.getElementById('picker-projection'),
    sliceGrid,
    { held: heldProjection, mapsOffered },
    MAP_PROJECTIONS,
    isCrossSection(),
  );
  heldProjection = next.held;
  mapsOffered = next.mapsOffered;
  return next.moved;
}

// Hold the choice the picker is about to stop showing (#1099, #2134). The
// first one held stands: what replaces it is the grid's, which is
// not a choice.
function holdProjection(value: string|null) {
  heldProjection = holdChoice(heldProjection, value);
}

// Whether the overlays, contours and arrows apply to the field on
// screen: it is placed on the Earth (#840), and its axes are a map. An
// overlay that does not apply is not asked for and not drawn, and its
// toggle, hidden meanwhile (#1036), keeps its state for the next field
// that takes it.
function overlaysOffered() {
  return mapPlaced && !isCrossSection();
}

// Contours apply where overlays do and the grid takes them (#945).
function contoursOffered() {
  return overlaysOffered() && fieldSupports.contours === true;
}

// Hide every control the field on screen can't use, show the rest
// (syncControls; a cross-section and a pick awaited put more away,
// and those are not limits of the grid, so not in the line),
// and rewrite the "Not available for this grid" line to match (#1036).
// A hidden control keeps its value for the next field that takes it;
// what it asks for is gated on the field's answers (overlaysOffered,
// contoursOffered, vectorsEnabled, zonalOn), not on the box.
//
// The line keeps its own <summary> node: only the summary's text and
// the list are rewritten, so a line a user opened stays open, and one
// they are on keeps the keyboard focus, while they step through the
// slices. Focus inside a control that goes moves to the summary.
//
// fileClosed: the last answer came while the panel had no handle,
// because its document was read again into bytes that did not open
// (#839, #1338). Nothing is known about the slice then, so the controls
// stay put away but the line makes no claim about the grid; the status
// says the file is gone.
let fileClosed = false;
function applyUnavailable(groups: UnavailableGroup[]) {
  unavailable = Array.isArray(groups) ? groups : [];
  const line = document.getElementById('unavailable');
  const summary = line ? line.querySelector('summary') : null;
  const focusLost = syncControls();
  if (!line || !summary) return;
  const list = line.querySelector('ul');
  const text = unavailableSummary(unavailable);
  if (summary.textContent !== text) summary.textContent = text;
  const items = unavailableItemsHtml(unavailable);
  if (list && list.innerHTML !== items) list.innerHTML = items;
  // Nor does it speak for a grid while a pick is awaited: nothing is
  // drawn, and a slice panel's answer is then for a variable nobody
  // picked (#1237).
  const shown = unavailable.length > 0 && !fileClosed && !namesNoField();
  line.toggleAttribute('hidden', !shown);
  // With nothing drawn, syncNothingDrawn moves it to what leads out.
  if (focusLost && shown && !drawnNoCells) summary.focus();
}

// Take a slice render's answer to whether it is placed (#840), which
// point operations it takes (#945) and which controls it can't use
// (#1036).
function applySlicePlacement(placed: boolean, supports: GridSupport, groups: UnavailableGroup[], handleGone: boolean) {
  mapPlaced = placed === true;
  if (supports) fieldSupports = supports;
  fileClosed = handleGone === true;
  applyUnavailable(groups);
  applyContoursOnly();
}

// Take a slice panel's answers for the slice picked, which come with a
// render and with a render's error alike (#839): the picker follows
// them (#822) and so does the Overlay row (#840). A failed render would
// otherwise leave both on the previous slice's answer. A GRIB panel's
// messages carry none.
//
// handleGone says the answer is about the panel having no handle (its
// file was read again into bytes that did not open), not about the slice. The map targets go, but the one
// selected is held, so a panel restored once the file is open again
// draws on it (heldProjection), as one that moves onto a slice that
// can't be reprojected does (#1099).
function applySliceAnswer(sliceGrid: SliceAnswer|undefined, handleGone: boolean) {
  if (!sliceGrid) return;
  if (applySliceGrid(sliceGrid)) {
    syncProjectionControls();
    snapshotState();
  }
  applySlicePlacement(sliceGrid.placed, sliceGrid.supports, sliceGrid.unavailable, handleGone);
}

// A cross-section has no projection and no coastlines to draw on it.
function syncCrossSectionMode() {
  const cross = isCrossSection();
  const note = document.getElementById('cross-section-note');
  const projection = document.getElementById('picker-projection');
  if (note) {
    note.textContent = cross
      ? 'Cross-section: these axes are not a map, so it is drawn in index space.'
      : '';
  }
  // Held, not lost: the axes going back to a map draw it again (#1099).
  if (projection && cross && projection.value !== 'source') {
    holdProjection(projection.value);
    projection.value = 'source';
  }
  // The picker, Resampling and the Overlay row are hidden, not grayed
  // out, as for any grid that can't use them (#1036), and come back
  // with the map unless the slice's answer says otherwise.
  applyUnavailable(unavailable);
  applyContoursOnly();
  if (cross && sliceState) {
    requestAxis(sliceState.yDim);
    requestAxis(sliceState.xDim);
  }
  // And the axes of the slice on screen, which the rails label
  // (#1145). Asked for here, not as the rails are drawn: an axis
  // answer redraws them, and a closed file's answer caches nothing,
  // so asking from there would ask again on every answer.
  const drawn = drawnSpec();
  if (drawn !== sliceState && isCrossSectionOf(drawn)) {
    requestAxis(drawn!.yDim, drawn);
    requestAxis(drawn!.xDim, drawn);
  }
  syncProjectionControls();
  drawAxisRails();
}

// --- Animation along an axis (#170) ----------------------------------
// Playing steps the chosen axis with the same slice-index change the
// stepper makes, and waits for each frame to arrive before timing the
// next one, so a slow decode lowers the frame rate rather than queueing
// requests behind itself.
let animation: Animation | null = null;
// The animated axis and the line plot's axis the user chose, kept apart
// from their selects: those are rebuilt with each slice, after
// restoreState has run, so a saved choice is applied when they are
// filled rather than when the snapshot is read (#1027).
let preferredAnimateDim: string | null = null;
let preferredLineAxis: string | null = null;
// The range playback held, kept once it stops (#1227): the frame it
// stopped on was drawn on it, and a hide and show or a page written
// again draws that frame on it again rather than on the frame's own.
// Saved with the other selections. The next render asked for (a step,
// or any control that draws again) is on the frame's own range, as
// #1155 has it. Automatic contours over the frame are spaced on it too.
let pausedRange: [number, number] | null = null;

function animationDim() {
  const sel = document.getElementById('animate-dim');
  return sel && sel.value !== '' ? Number(sel.value) : null;
}

function buildAnimationControls() {
  const row = document.getElementById('animate-row');
  const sel = document.getElementById('animate-dim');
  if (!row || !sel || !sliceState) return;
  stopAnimation();
  const v = sliceVariable(sliceState.variableIndex);
  const lengths = v ? v.dims.map((d) => d.length) : [];
  const choice = defaultAnimationDim(lengths, sliceState.yDim, sliceState.xDim, v ? v.detectedTimeDim : null);
  if (!v || choice == null) {
    sel.innerHTML = '';
    syncSliceRows();
    return;
  }
  sel.innerHTML = v.dims
    .map((d, i) => (i === sliceState!.yDim || i === sliceState!.xDim || d.length <= 1)
      ? ''
      : '<option value="' + i + '">' + escapeAttr(d.name) + '</option>')
    .join('');
  sel.value = String(choice);
  if (preferredAnimateDim !== null &&
      Array.from(sel.options).some((o) => o.value === preferredAnimateDim)) {
    sel.value = preferredAnimateDim;
  }
  syncSliceRows();
  updateFrameLabel();
}

function updateFrameLabel() {
  const label = document.getElementById('anim-frame');
  const dim = animationDim();
  const v = sliceState && sliceVariable(sliceState.variableIndex);
  if (!label || dim == null || !v) return;
  const index = sliceState!.sliceIndices[dim];
  const step = 'step ' + (index + 1) + ' of ' + v.dims[dim].length;
  // The coordinate first, the step after it (#1041), counted from 1:
  // '500 millibar (step 6 of 17)'. An axis with no coordinates keeps the
  // step.
  const at = coordinateAt(dim, index);
  label.textContent = at ? at + ' (' + step + ')' : step;
}

// Move the animated axis to the given index and render it.
function showFrame(index: number, forPlayback?: boolean) {
  const dim = animationDim();
  if (dim == null) return;
  syncSliceIndex(dim, index);
  updateFrameLabel();
  snapshotState();
  requestRender(forPlayback);
}

function stepAnimation(step: number) {
  const dim = animationDim();
  const v = sliceState && sliceVariable(sliceState.variableIndex);
  if (dim == null || !v) return null;
  const loop = !!(document.getElementById('anim-loop') || {} as { checked?: boolean }).checked;
  return nextFrame(sliceState!.sliceIndices[dim], v.dims[dim].length, step, loop);
}

// Play is off while the panel waits for a variable to be picked: a frame
// would not be asked for, and playback would wait on it for good.
function setAwaitingPick(on: boolean) {
  const was = awaitingPick;
  awaitingPick = on;
  if (on) stopAnimation();
  // Whatever is picked next is drawn on its own range.
  if (on && pausedRange) {
    pausedRange = null;
    snapshotState();
  }
  // Play is disabled, and Compare, the arrows and the axis rows go
  // while nothing is drawn (syncControls).
  syncNothingDrawn();
  // The picker is the way out of the wait, so the drawer shows it,
  // open on Data, whatever the user left closed; that is not saved
  // as their choice, and the drawer goes back to it once something
  // is drawn. The picker takes the focus as the wait begins.
  // Put away again with the focus in it (on the picker), the drawer
  // hands the focus to its button rather than drop it on the page.
  const drawerBody = document.getElementById('drawer-body');
  const focusIn = !!drawerBody && drawerBody.contains(document.activeElement);
  pickShown = on && !DATA.viewer;
  applyDrawer();
  if (focusIn && drawerBody!.hidden) {
    const toggle = document.getElementById('drawer-toggle');
    if (toggle) toggle.focus();
  }
  if (on && !was && !DATA.viewer) {
    const picker = document.getElementById(SLICE ? 'slice-variable' : 'message-pick');
    if (picker && picker.getClientRects().length > 0) picker.focus();
  }
}

// A slice panel's axis pickers, steppers and Animate row are put away
// while a variable is to be picked (#1388). They are a variable's
// nobody picked: the old file's, when the file has no variable left,
// or the new file's first. The Variable picker stays, to pick from.
// The Animate row also needs an axis to step through.
function syncSliceRows() {
  syncControls();
}

function playAnimation() {
  if (animation || awaitingPick || animationDim() == null) return;
  const mode = document.querySelector<HTMLInputElement>('input[name="range-mode"]:checked');
  const auto = !mode || mode.value !== 'manual';
  animation = {
    // No range to hold when the last frame had no values (#871), or
    // a zero-width one: a constant frame's min == max, which Rust
    // refuses as a manual range (#1155), so each frame then ranges
    // itself.
    lock: auto && lastPayload && lastPayload.usedMin != null
      && lastPayload.usedMax! > lastPayload.usedMin
      ? [lastPayload.usedMin, lastPayload.usedMax!]
      : null,
    awaiting: false,
    // The seq of the render playback asked for, set as it is posted.
    seq: null,
    // Pressed before the first render answers: no step can be asked
    // for yet (nothing is posted), so that first answer starts it.
    mount: !mountAnswered,
    timer: 0,
    requestedAt: 0,
  };
  const play = document.getElementById('anim-play');
  if (play) { play.classList.add('playing'); play.setAttribute('aria-label', 'Pause'); play.title = 'Pause'; }
  if (animation.mount) {
    animation.awaiting = true;
    animation.requestedAt = Date.now();
  } else {
    advanceAnimation();
  }
}

function advanceAnimation() {
  if (!animation) return;
  const next = stepAnimation(1);
  if (next == null) { stopAnimation(); return; }
  animation.awaiting = true;
  animation.seq = null;
  animation.requestedAt = Date.now();
  showFrame(next, true);
}

// Called when a render lands while playing. Only the answer to the
// render playback asked for paces the next step: one asked for by
// another control (a color map, a window) must not release it early.
function animationFrameArrived(msg: GridReadyMessage) {
  if (!animation || !animation.awaiting) return;
  if (animation.mount) {
    animation.mount = false;
  } else if (animation.seq === null || !msg || msg.seq !== animation.seq) {
    return;
  }
  animation.awaiting = false;
  const speed = Number((document.getElementById('anim-speed') || {}).value) || 2;
  const wait = Math.max(0, 1000 / speed - (Date.now() - animation.requestedAt));
  animation.timer = setTimeout(advanceAnimation, wait);
}

function stopAnimation() {
  if (!animation) return;
  clearTimeout(animation.timer);
  const held = animation.lock;
  animation = null;
  // The line playback stopped on, unless a render is still coming.
  clearTimeout(statusSayTimer);
  statusSayTimer = setTimeout(sayStatus, STATUS_SETTLE_MS);
  if (held) {
    pausedRange = held;
    snapshotState();
  }
  const play = document.getElementById('anim-play');
  if (play) { play.classList.remove('playing'); play.setAttribute('aria-label', 'Play'); play.title = 'Play'; }
}

function setupAnimation() {
  const on = (id: string, handler: () => void) => {
    const el = document.getElementById(id);
    if (el) el.addEventListener('click', handler);
  };
  on('anim-play', () => (animation ? stopAnimation() : playAnimation()));
  const jump = (pick: (len: number) => number | null) => () => {
    stopAnimation();
    const dim = animationDim();
    const v = sliceState && sliceVariable(sliceState.variableIndex);
    if (dim == null || !v) return;
    const to = pick(v.dims[dim].length);
    if (to != null && to !== sliceState!.sliceIndices[dim]) showFrame(to);
  };
  on('anim-first', jump(() => 0));
  on('anim-last', jump((len: number) => len - 1));
  on('anim-back', jump(() => stepAnimation(-1)));
  on('anim-forward', jump(() => stepAnimation(1)));
  const sel = document.getElementById('animate-dim');
  if (sel) sel.addEventListener('change', () => {
    preferredAnimateDim = sel.value;
    stopAnimation();
    updateFrameLabel();
  });
}

function setupSlice() {
  if (!sliceState) return;
  const varSel = document.getElementById('slice-variable');
  if (varSel) {
    // A variable this build cannot read is shown, grayed out with why, and
    // cannot be picked (#1136); its full reason is the option's tooltip.
    varSel.innerHTML = SLICE!.variables
      .map((v) => {
        const value = ' value="' + escapeAttr(String(v.index)) + '"';
        if (v.unreadable == null) return '<option' + value + '>' + escapeAttr(v.name) + '</option>';
        // Its plain reason, its tracking issue and the reader's own words
        // are the tooltip, which can hold no link (#2389).
        const why = { format: SLICE!.format, dims: v.dims };
        const tip = pickerTooltip(v.unreadable.cause, v.unreadable.reason, v.unreadable.trackingIssue, why);
        return '<option' + value + ' disabled title="' + escapeAttr(tip) + '">' +
          escapeAttr(v.name + ' (' + pickerNote(v.unreadable.cause, why) + ')') + '</option>';
      })
      .join('');
    varSel.value = String(sliceState.variableIndex);
    // A page written while a pick is awaited opens on a blank picker,
    // with nothing asked for, until the refusal or a render comes
    // (#1237).
    if (SLICE!.nothing === true) {
      // A file with nothing to draw (#2293): the picker says so in a
      // disabled entry, and is itself disabled with why (#1058), rather
      // than showing a blank select. The list says why for each array.
      varSel.insertAdjacentHTML('afterbegin', '<option value="" disabled>' + escapeAttr(NO_VARIABLE_ENTRY) + '</option>');
      varSel.selectedIndex = 0;
      (varSel as HTMLSelectElement).disabled = true;
      showReason(varSel, NOTHING_DRAWABLE);
      setAwaitingPick(true);
    } else if (SLICE!.picking === true) {
      varSel.selectedIndex = -1;
      setAwaitingPick(true);
    }
    varSel.addEventListener('change', () => {
      const v = sliceVariable(Number(varSel.value));
      if (!v) return;
      setAwaitingPick(false);
      // New variable → reset axes to its default (the detected
      // horizontals, else the last two dims; #1397) and zero the held
      // indices.
      sliceState = {
        variableIndex: v.index,
        yDim: v.defaultYDim,
        xDim: v.defaultXDim,
        sliceIndices: v.dims.map(() => 0),
      };
      // Field B follows the new variable's shape, reset alongside A: the
      // step nearest A's again, the user's pick of the old variable's
      // ended (#2686).
      fieldBChosen = false;
      compareIndices = nearestCompareIndices();
      buildSliceAxes();
      buildCompareAxes();
      requestRender();
    });
  }
  const ySel = document.getElementById('slice-y');
  const xSel = document.getElementById('slice-x');
  // Picking the other picker's dimension swaps the two (#1387). The
  // held indices are left as they are: a swap holds the same
  // dimensions, so they all still apply. buildSliceAxes sets both
  // pickers, and rebuilds the steppers and the Animate row.
  const onAxisChange = (ev: Event) => {
    if (!ySel || !xSel) return;
    const which = ev && ev.target === xSel ? 'x' : 'y';
    const picked = pickedAxes(which, Number((which === 'x' ? xSel : ySel).value),
      sliceState!.yDim, sliceState!.xDim);
    if (picked.yDim === sliceState!.yDim && picked.xDim === sliceState!.xDim) return;
    sliceState!.yDim = picked.yDim;
    sliceState!.xDim = picked.xDim;
    // Field B the user has not picked steps along a held axis (#2686),
    // which the swap can change.
    followSliceB();
    buildSliceAxes();
    buildCompareAxes();
    requestRender();
  };
  if (ySel) ySel.addEventListener('change', onAxisChange);
  if (xSel) xSel.addEventListener('change', onAxisChange);
  buildSliceAxes();
  buildCompareAxes();
  setupAnimation();
  // Delegate the dynamically-built index controls.
  // 'change' (slider release / number commit) rather than 'input' so a
  // slider drag doesn't fire a render per tick. 'input' still keeps the
  // paired slider + number box in lockstep for live visual feedback.
  const wrap = document.getElementById('slice-dims');
  if (wrap) {
    wrap.addEventListener('input', (ev) => {
      const t = ev.target as HTMLInputElement | null;
      if (!t || t.dataset == null || t.dataset.dim == null) return;
      const index = typedIndex(t);
      if (index !== null) syncSliceIndex(Number(t.dataset.dim), index);
    });
    wrap.addEventListener('change', (ev) => {
      const t = ev.target as HTMLInputElement | null;
      if (!t || t.dataset == null || t.dataset.dim == null) return;
      // A step taken by hand is the user taking over from playback.
      stopAnimation();
      const dim = Number(t.dataset.dim);
      // A box left empty goes back to the position held.
      syncSliceIndex(dim, typedIndex(t) ?? sliceState!.sliceIndices[dim]);
      updateFrameLabel();
      requestRender();
    });
  }
  // Field B's compare steppers, wired the same way into their own
  // container so they drive compareIndices independently.
  const cwrap = document.getElementById('compare-dims');
  if (cwrap) {
    cwrap.addEventListener('input', (ev) => {
      const t = ev.target as HTMLInputElement | null;
      if (!t || t.dataset == null || t.dataset.dim == null) return;
      const index = typedIndex(t);
      if (index === null) return;
      // The user's Field B, kept as A moves (#2686).
      fieldBChosen = true;
      syncCompareIndex(Number(t.dataset.dim), index);
    });
    cwrap.addEventListener('change', (ev) => {
      const t = ev.target as HTMLInputElement | null;
      if (!t || t.dataset == null || t.dataset.dim == null) return;
      fieldBChosen = true;
      const dim = Number(t.dataset.dim);
      syncCompareIndex(dim, typedIndex(t) ?? compareIndices[dim]);
      requestRender();
    });
  }
}

// A line joined by ' · ' (or a breadcrumb's ' › ', #1057) keeps each
// separator with the text before it: a no-break space ahead of it, so
// a narrow panel never starts a
// line with one (#1429), as the steppers and the axis caption keep
// theirs (#1393). Only for text written to the page: the host's own
// strings also name the tab, the PNG header and the export file.
function keepDot(s: string) { return String(s).replace(/ (·|\u203a) /g, '\u00a0$1 '); }

// A settled line is passed on to #status-said, the line a screen reader
// hears, once nothing has replaced it for STATUS_SETTLE_MS and playback
// is not running (#1059). "Rendering…" and each frame's line are not:
// a burst of wheel zooms, or playback, would otherwise be read out line
// after line, and #anim-frame says each frame already. Playback stopping
// passes on the line it stopped on.
const STATUS_SETTLE_MS = 700;
let statusSayTimer: ReturnType<typeof setTimeout> | undefined;
let statusSettled = false;
function setStatus(text: string, settled = false) {
  const el = document.getElementById('status');
  if (el) el.textContent = keepDot(text);
  statusSettled = settled;
  clearTimeout(statusSayTimer);
  if (settled) statusSayTimer = setTimeout(sayStatus, STATUS_SETTLE_MS);
}
function sayStatus() {
  if (animation || !statusSettled) return;
  const el = document.getElementById('status');
  const said = document.getElementById('status-said');
  if (!el || !said) return;
  const text = el.textContent || '';
  if (said.textContent !== text) said.textContent = text;
}

// Contour projection failures show in their own line, not #status, so a
// "not supported on this grid" message never clobbers the render summary
// (dimensions + range). Empty string hides the line (CSS :empty). #338
function setContourStatus(text: string) { setLine('contour-status', text); }

// Every feature that can fail says so on a line of its own, so one
// feature's success or request never clears another's message (#1051):
// the arrows' refusal (#vector-status), the overlay layers'
// (#overlay-status) and the PNG export's outcome (#export-status). Each
// is cleared by the feature that wrote it, and none touches #status.
//
// A line cleared keeps the room it took (kept-room), so a render
// that clears it, or clears it and says it again when the reply
// lands, does not move the map under a pointer held still (#1255).
// The room is given back by a render of a new picture, when the
// drawn image goes, or when the feature is turned off, since no answer
// is coming to say anything there (releaseLineRoom).
const FEATURE_LINES = ['contour-status', 'vector-status', 'overlay-status', 'export-status'];
function setLine(id: string, text: string|null) {
  const el = document.getElementById(id);
  if (!el) return;
  if (!text && el.textContent) {
    const height = el.getBoundingClientRect().height;
    const kept = parseFloat(el.style.minHeight) || 0;
    if (height > kept) el.style.minHeight = height + 'px';
    if (height > 0 || kept > 0) el.classList.add('kept-room');
  }
  el.textContent = text;
}
function releaseLineRoom(...only: string[]) {
  for (const id of only.length ? only : FEATURE_LINES) {
    const el = document.getElementById(id);
    if (!el) continue;
    el.style.minHeight = '';
    el.classList.remove('kept-room');
  }
}
function setVectorStatus(text: string) { setLine('vector-status', text); }
function setOverlayStatus(text: string) { setLine('overlay-status', text); }
function setExportStatus(text: string) {
  setLine('export-status', text);
  const el = document.getElementById('export-status');
  // Every refusal and failure, Copy View's and Save View's included
  // (#2168). Not "Nothing to export": a field with no cells is a plain
  // status, not an error (#1425).
  if (el) el.classList.toggle('failed', /^(Export failed|Image not copied|View not copied|View not saved|Render the field|Pick a )/.test(text));
}

// What either export says while a pick is awaited: nothing is drawn,
// and the pickers hold a field nobody chose (#1230).
function pickBeforeExport(format: string) {
  return 'Pick a ' + (SLICE ? 'variable' : 'message') + ' to draw before exporting ' + format + '.';
}

// Whether the displayed render uses log10 color scaling: the toggle is
// checked and enabled (disabled means the range has no positive floor).
// Toggling it re-renders, so this always matches the on-screen image.
// One source for the render request and the PNG footer (#331); the color
// bar reads the scale the picture was drawn on (#1064).
function isLog10Active() {
  const logEl = document.getElementById('scale-log');
  return !!(logEl && logEl.checked && !logEl.disabled);
}

// render: the options are for a render request, which asks for a held
// map target (#1099) once the axes are a map again, though the picker
// offers only the source view until the answer comes back. The
// provider draws a slice that can't take it in the source view, and
// says so. Every other request (overlays, a probe) is about the image
// on screen, so its geometry (projection, center, bounds, which way
// up the rows are) is the one that image was drawn with (#1114), not
// what the controls say a render on its way will have.
function currentOptions(render?: boolean): PageOptions {
  const projection = render === true
    ? requestedProjection()
    : (document.getElementById('picker-projection') || {} as { value?: string }).value || 'source';
  const resampling = (document.getElementById('picker-resampling') || {} as { value?: string }).value || 'nearest';
  const orientation = rowsFlipped() ? 'flipped' : 'north_up';
  const mode = document.querySelector<HTMLInputElement>('input[name="range-mode"]:checked');
  const options: PageOptions = { projection, resampling, orientation };
  // What the center and the window are read for: the map the field is drawn
  // on, where the choice held is a source view it has none of (#2134). The
  // request still names the held choice, and the provider draws the map.
  const shape = render === true ? gestureProjection() : projection;
  // Colors. The name is a registry name the Rust side knows; reverse
  // flips the ramp end-for-end.
  const cmapEl = document.getElementById('picker-colormap');
  if (cmapEl && cmapEl.value && colormapChosen) options.colormap = cmapEl.value;
  options.reverseColormap = !!(document.getElementById('reverse-colormap')
    && document.getElementById('reverse-colormap')!.checked);
  // Log₁₀ scaling. Only send it when the toggle is both checked and
  // enabled: it is disabled whenever the current range has no positive
  // floor (log10 needs one), so this never round-trips a request the
  // Rust side would reject. Otherwise the field maps linearly.
  if (isLog10Active()) options.scaleMode = 'log10';
  // The azimuthal targets read a free-form center; the lat/lon-box
  // targets ignore it. Orthographic takes a center lat + lon; polar
  // stereographic takes a hemisphere (its pole) plus a central
  // meridian. A blank/non-numeric field is omitted so the Rust side
  // falls back to its default for that component.
  const num = (id: string) => {
    const v = Number((document.getElementById(id) as HTMLInputElement | null || {} as { value?: string }).value);
    return Number.isFinite(v) ? v : undefined;
  };
  if (shape === 'orthographic') {
    options.centerLat = num('picker-center-lat');
    options.centerLon = num('picker-center-lon');
  } else if (shape === 'polar_stereographic') {
    options.projectionPreset = (document.getElementById('picker-preset-polar') || {} as { value?: string }).value;
    options.centerLon = num('picker-central-meridian');
  } else if (isWorldProjection(shape)) {
    // The world targets have no preset — only a central meridian.
    options.centerLon = num('picker-world-meridian');
  }
  if (mode && mode.value === 'manual') {
    // Each end is sent as typed, and a field left empty is left to the
    // data (#1155). Rust decides whether the pair holds, and a refusal
    // is shown at these fields (showRangeRefusal), not dropped here.
    // Text the field cannot parse (1e999, a lone minus sign) reads as
    // '' but is not empty: it is sent as null, which the host reads as
    // a number Rust refuses as not finite, rather than drawing the
    // data's own end (#1341). A message carries no NaN, so null stands
    // for it. An end the page filled in and nobody changed is sent
    // whole, not as the text it shows (readBound, #1460).
    const end = (id: string) => {
      const el = document.getElementById(id) as HTMLInputElement | null;
      if (!el) return undefined;
      if (el.value === '') return el.validity && el.validity.badInput ? null : undefined;
      const v = Number(readBound(id));
      return Number.isFinite(v) ? v : null;
    };
    options.rangeMin = end('range-min');
    options.rangeMax = end('range-max');
  } else if (animation && animation.lock) {
    // Playing on an auto range: every frame is colored on the range the
    // first one was, so the colors mean the same values throughout
    // rather than each frame stretching to its own extremes (#170).
    options.rangeMin = animation.lock[0];
    options.rangeMax = animation.lock[1];
  } else if (pausedRange) {
    // Stopped there: the frame on screen is the one drawn on it (#1227).
    options.rangeMin = pausedRange[0];
    options.rangeMax = pausedRange[1];
  }
  // Manual extent applies to the warped lat/lon targets
  // (equirectangular + Web Mercator), which both render a lat/lon
  // window. Send all four edges or none. A box across the date line
  // goes as the window it names (#2695); four edges that enclose no
  // area go as typed, so Rust refuses them with a message rather than
  // the grid's own window being drawn.
  const typed = warpsLatLon(shape) ? typedMapWindow() ?? noAreaBounds() : null;
  if (typed) {
    options.boundsLatMin = typed.latMin;
    options.boundsLatMax = typed.latMax;
    options.boundsLonMin = typed.lonMin;
    options.boundsLonMax = typed.lonMax;
  }
  // The options that place the image's pixels on the field, which a
  // request about the image on screen takes from its render.
  const drawn = render === true ? null : drawnOptions();
  if (drawn) {
    for (const key of [
      'projection', 'projectionPreset', 'centerLat', 'centerLon', 'orientation',
      'boundsLatMin', 'boundsLatMax', 'boundsLonMin', 'boundsLonMax',
    ] as const) {
      if (drawn[key] === undefined || drawn[key] === null) delete (options as unknown as Record<string, unknown>)[key];
      else (options as unknown as Record<string, unknown>)[key] = drawn[key];
    }
  }
  return options;
}

// A Bounds field shows three decimals, which the field has room for
// (#1449). A window a gesture or the page writes can need more: at
// its narrowest, 0.01 degrees across, three decimals move an edge by
// up to a twentieth of the window. So the field keeps the whole value
// beside what it shows, and the tooltip says it. A request, and the
// state saved for a re-shown tab, read that value for as long as the
// field still reads what it was given; typing in it ends that.
//
// The color range's min and max fields work the same way (#1460).
// The ends the page fills in are the data's, shown as the readout
// reads them, and two ends closer than that, 101325.12 and 101325.18,
// show alike: sending the text would refuse min not below max, or
// paint the lowest cells as below the range.
function isRangeField(el: HTMLInputElement) {
  return el.id === 'range-min' || el.id === 'range-max';
}

// The text a field shows for the whole value n: three decimals for a
// Bounds field, and for a range field the figures the readout gives
// it, in ASCII and with the whole part in full, for a number field.
function boundText(el: HTMLInputElement, n: number) {
  if (!isRangeField(el)) return n.toFixed(3);
  // Ends the bar writes with decimals to read apart (#1474) are
  // filled in with them, the figures that carry those decimals.
  const places = Number(el.dataset.places) || 0;
  const size = Math.abs(n);
  const apart = places > 0 && size > 0 && size < 1e21 ? Math.floor(Math.log10(size)) + 1 + places : 0;
  const text = n.toPrecision(Math.min(100, Math.max(readingFigures(n, 6), apart)));
  // A whole-number variable's ends carry no padding zeros (#1950).
  return WHOLE && !/e/.test(text) && Number.isFinite(Number(text)) ? String(Number(text)) : text;
}

function putBound(id: string, v: unknown, places?: number) {
  const el = document.getElementById(id) as HTMLInputElement | null;
  if (!el) return;
  const n = Number(v);
  if (places! > 0) el.dataset.places = String(places); else delete el.dataset.places;
  el.value = boundText(el, n);
  el.dataset.exact = String(n);
  tipBound(el);
}

// The tooltip gives the whole value when the text leaves some out: a
// Bounds field's to six decimals, as arithmetic leaves digits like
// 35.099999999999994, and a range field's as the data has it.
function tipBound(el: HTMLInputElement) {
  const n = Number(el.dataset.exact);
  const range = isRangeField(el);
  if (el.dataset.exact !== undefined && Math.abs(n - Number(el.value)) > (range ? 0 : 1e-9)) {
    el.title = range ? String(n) : String(Number(n.toFixed(6)));
  } else {
    el.removeAttribute('title');
  }
}

// A value committed as something else replaces the whole value the
// field was given. Edits that end on the text it showed fire no
// change, and readBound reads the text meanwhile, so a digit typed
// and deleted again changes nothing.
function boundEdited(el: HTMLInputElement) {
  if (el.dataset.exact !== undefined && el.value !== boundText(el, Number(el.dataset.exact))) {
    delete el.dataset.exact;
    el.removeAttribute('title');
  }
}

// Whether a range field holds nothing, or the value putBound gave it
// and the text it showed, as a typed or half-typed end does not.
function refillable(el: HTMLInputElement) {
  if (!el.value) return true;
  return el.dataset.exact !== undefined && el.value === boundText(el, Number(el.dataset.exact));
}

function filledEnd(id: string) {
  const el = document.getElementById(id) as HTMLInputElement | null;
  return !!el && !!el.value && refillable(el);
}

function clearBound(id: string) {
  const el = document.getElementById(id) as HTMLInputElement | null;
  if (!el) return;
  el.value = '';
  delete el.dataset.exact;
  delete el.dataset.places;
  el.removeAttribute('title');
}

// The text a Bounds or range field asks for: the whole value it was
// given, or else what it reads.
function readBound(id: string) {
  const el = document.getElementById(id) as HTMLInputElement | null;
  if (!el) return undefined;
  const exact = el.dataset.exact;
  if (exact !== undefined && el.value === boundText(el, Number(exact))) return exact;
  return el.value;
}

// The window the Bounds fields ask for, as a render request carries
// it: on Manual, all four edges forming a box, one across the date
// line read as `boundsWindow` reads it (#2695). Null on Auto, or for
// edges that enclose no area.
function typedMapWindow() {
  const edges = manualBoundsEdges();
  return edges ? boundsWindow(...edges) : null;
}

// The four Bounds edges on Manual, as numbers. Null on Auto, or while
// a field is empty: that is a box not yet typed, so all four go or
// none does. `Number('')` is 0, so an emptied field used to be sent as
// a 0 edge and drawn (#2695).
function manualBoundsEdges(): [number, number, number, number] | null {
  const bmode = document.querySelector<HTMLInputElement>('input[name="bounds-mode"]:checked');
  if (!bmode || bmode.value !== 'manual') return null;
  const texts = ['bounds-lat-min', 'bounds-lat-max', 'bounds-lon-min', 'bounds-lon-max'].map(readBound);
  if (texts.some((t) => t === undefined || t.trim() === '')) return null;
  const [latMin, latMax, lonMin, lonMax] = texts.map(Number);
  return [latMin, latMax, lonMin, lonMax];
}

// Manual edges, all four filled, that enclose no area: sent as typed
// for Rust to refuse with a message, which the page shows, where they
// used to draw the grid's own window with no word (#2695).
function noAreaBounds(): MapWindow | null {
  const edges = manualBoundsEdges();
  if (!edges) return null;
  const [latMin, latMax, lonMin, lonMax] = edges;
  return { latMin, latMax, lonMin, lonMax };
}

function requestRender(forPlayback?: boolean | Event) {
  // A render asked for is a change made to the picture, which ends a
  // range held from playback (#1227). Playback's own frames go on
  // holding theirs (animation.lock).
  if (pausedRange) {
    pausedRange = null;
    snapshotState();
  }
  if (!mountAnswered) {
    // Before the ready is posted, the ready itself asks for the controls
    // as they are. After it, a change made before the ready's answer
    // (a command run on a page loading again, a quick click) is asked
    // for once that answer is in, rather than dropped: it moved the
    // controls, and the picture has to follow them (#2682).
    if (readyPosted) renderOwed = true;
    return;
  }
  // A render not asked for draws no camera the map beside was moved to
  // (#1070): the user's next move is the user's own.
  if (awaitingPick) {
    linkedRender = false;
    return;
  }
  // A cross-section's rows are oriented by its Y axis (#1043), so its
  // values are read before the first render that needs them.
  whenYAxisKnown(() => {
    // A render held for its Y axis is not sent once a pick is awaited
    // meanwhile: it would draw a variable nobody chose (#1237).
    if (awaitingPick) {
      linkedRender = false;
      return;
    }
    postRerender(forPlayback);
  });
  setStatus('Rendering…');
}

// How the image is drawn for the raster the payload describes. A view
// with no geographic meaning (source, cross-section) is held to eight to
// one when the raster is longer than that (#1226). A lat/lon map keeps
// its own shape, held only past MAP_MOST_ASPECT so a 1 x 720 raster is
// not a hairline (#1251). While arrows are asked for the view is held
// like a map, at MAP_MOST_ASPECT: Rust lays the arrows out in square
// raster pixels, so a stretch would turn them and make the key wrong,
// and up to 48 to 1 there is none. Past it the stretch is real, and
// drawVectorKey leaves the key off and says why. Any image that would be taller than most of the page
// at the panel's width is drawn to that height instead, held or not
// (#1252): the stylesheet caps the wrapper's width at the height times
// --drawn-aspect, so a slightly less thin image is never drawn taller
// than a thinner one. Called again when the arrows are turned on or off.
function setDisplayAspect(payload: GridReadyMessage|null) {
  const canvas = document.getElementById('canvas');
  if (!canvas || !payload) return;
  const held = displayAspect(
    payload.width,
    payload.height,
    vectorsEnabled() || warpsLatLon(drawnProjection()) ? MAP_MOST_ASPECT : undefined,
  );
  canvas.style.aspectRatio = held;
  displayHeld = held !== '';
  const wrap = canvas.closest<HTMLElement>('.canvas-wrap');
  if (wrap) {
    const parts = held ? held.split('/').map(Number) : [payload.width, payload.height];
    const aspect = parts[0] / parts[1];
    if (aspect > 0 && Number.isFinite(aspect)) wrap.style.setProperty('--drawn-aspect', String(aspect));
    else wrap.style.removeProperty('--drawn-aspect');
  }
}

// The color bar is never taller than the image beside it (#1393): it is
// as tall as the image, and drawn again whenever the image changes size.
// Called when an image is drawn and when the image changes size.
function fitColorbar() {
  const bar = document.getElementById('colorbar');
  const img = document.getElementById('canvas');
  if (!bar || !img) return;
  // The layout height: a zoom preview's scale() must not resize the bar.
  const h = img.offsetHeight;
  if (h > 0) bar.style.setProperty('--image-h', h + 'px');
  drawColorbar(h);
  // The column the bar takes beside the plot, which the axis caption
  // may run under (#1529); none while the bar is hidden.
  const area = document.getElementById('render-area');
  if (area) {
    const w = bar.getClientRects().length > 0 ? bar.getBoundingClientRect().width : 0;
    area.style.setProperty('--cb-w', w > 0 ? Math.ceil(w + 12) + 'px' : '0px');
  }
}

// What the color bar shows for the picture on screen (#1064), or null
// when it has no range to show (#871): the range it was painted over and
// its scale, the colormap in the picker (the strip follows a pick at
// once, before the map does), whether cells were painted past either
// end, whether the field has cells with no value, and the caption: the
// field's units, the colormap and why the map is in it (#1972). One
// source for the bar on screen and the bar in Export PNG.
function colorbarSpec(): ColorbarSpec | null {
  const p = lastPayload;
  if (!p || p.usedMin == null || p.usedMax == null) return null;
  const name = (document.getElementById('picker-colormap') || {} as { value?: string }).value;
  const entry = COLORMAPS.find((c) => c.name === name) || COLORMAPS[0];
  const reversed = !!(document.getElementById('reverse-colormap')
    && (document.getElementById('reverse-colormap') as HTMLInputElement).checked);
  const stops = entry ? (reversed ? entry.stops.slice().reverse() : entry.stops) : [];
  // The scale the picture was drawn on, not the toggle, which a render
  // on its way may not have drawn yet.
  const log = !!(p.options && p.options.scaleMode === 'log10');
  const range = p.range || null;
  const caption = colorbarCaption({
    units: displayUnits(UNITS),
    colormap: entry ? entry.label : '',
    note: paletteNoteShown,
    reversed,
    log,
  });
  return {
    kind: 'continuous',
    scale: {
      min: p.usedMin,
      max: p.usedMax,
      log10: log,
      center: range && typeof range.center === 'number' ? range.center : null,
      whole: WHOLE,
    },
    stops,
    above: !!range && range.above > 0,
    below: !!range && range.below > 0,
    noData: typeof p.maskedPixels === 'number' && p.maskedPixels > 0,
    nonPositive: log && typeof p.nonPositivePixels === 'number' && p.nonPositivePixels > 0,
    units: caption.units,
    name: caption.name,
  };
}

// The theme's colors for the bar on screen, read afresh each time it is
// drawn, so a theme change is followed. A no-data cell shows the editor's
// background on the map, which the swatch is filled with.
function screenColorbarStyle(font: string): ColorbarStyle {
  const root = getComputedStyle(document.documentElement);
  const read = (name: string, fallback: string) => (root.getPropertyValue(name) || '').trim() || fallback;
  const text = read('--vscode-foreground', '#cccccc');
  return {
    font: font,
    text: text,
    muted: read('--vscode-descriptionForeground', text),
    noData: themedBackground(),
    hatch: text,
  };
}

// The layout of the bar on screen as last drawn, whose ticks an exported
// PNG keeps (#1064); null while none is drawn.
let shownColorbar: ColorbarLayout | null = null;
// What the bar on screen was last drawn for: its height, the pixel ratio,
// the font, what it shows and the theme's colors. A refit that changes
// none of them leaves the bar as it is (#1064), as the rails do.
let drawnColorbarKey = '';

// Draw the color bar `h` pixels tall, as tall as the image (#1054),
// with the paint Export PNG uses (#1064), and lay its words over it: the
// labels where the canvas writes them, unseen, for a screen reader and a
// copy. The bar may be hidden (no range yet, or Contours "only"); it is
// drawn anyway, so it is right when it is shown. Its width follows its
// labels, never its height, so a resize does not loop.
function drawColorbar(h: number) {
  const bar = document.getElementById('colorbar');
  const canvas = document.getElementById('cb-canvas') as HTMLCanvasElement | null;
  if (!bar || !canvas) return;
  const spec = colorbarSpec();
  const ctx = canvas.getContext('2d');
  const height = h > 0 ? h : bar.offsetHeight;
  if (!spec || !ctx || !(height > 0)) {
    bar.dataset.drawn = '';
    shownColorbar = null;
    drawnColorbarKey = '';
    return;
  }
  const style = getComputedStyle(bar);
  const fontPx = parseFloat(style.fontSize) || 12;
  const font = fontPx + 'px ' + (style.fontFamily || 'sans-serif');
  const ratio = window.devicePixelRatio || 1;
  const colors = screenColorbarStyle(font);
  const key = JSON.stringify([height, ratio, font, spec, colors]);
  if (key === drawnColorbarKey && shownColorbar) return;
  drawnColorbarKey = key;
  ctx.font = font;
  const layout = layoutColorbar(spec, height, fontPx, (t) => ctx.measureText(t).width);
  shownColorbar = layout;
  bar.style.width = layout.width + 'px';
  canvas.width = Math.max(1, Math.round(layout.width * ratio));
  canvas.height = Math.max(1, Math.round(height * ratio));
  canvas.style.width = layout.width + 'px';
  canvas.style.height = height + 'px';
  ctx.setTransform(ratio, 0, 0, ratio, 0, 0);
  ctx.clearRect(0, 0, layout.width, height);
  paintColorbar(ctx, layout, spec, colors, 0, 0);
  layColorbarWords(layout, spec);
  bar.dataset.drawn = JSON.stringify(colorbarRecord(layout));
  // Where the ramp is, for a reader of the page to compare its pixels
  // with an exported PNG's.
  bar.dataset.ramp = JSON.stringify(layout.ramp);
  bar.dataset.barWidth = String(layout.bar.w);
  // How many times the bar was painted, for a reader of the page to tell a
  // repaint from none.
  bar.dataset.paints = String((Number(bar.dataset.paints) || 0) + 1);
}

// The bar's words, laid where the canvas writes them (#1064). The two
// ends keep their ids and their text, which blit writes; a label the bar
// had no room for is kept but unseen (visibility, so its words stay
// readable where they were), and the max label never goes (#1418).
function layColorbarWords(layout: ColorbarLayout, spec: ColorbarSpec) {
  const place = (label: HTMLElement | null, top: number | null, left: number) => {
    if (!label) return;
    label.style.visibility = top === null ? 'hidden' : '';
    label.style.top = (top === null ? 0 : top) + 'px';
    label.style.left = left + 'px';
    label.style.lineHeight = layout.lineH + 'px';
  };
  const max = layout.ticks.find((t) => t.end === 'max');
  const min = layout.ticks.find((t) => t.end === 'min');
  place(document.getElementById('cb-max'), max ? max.top : 0, layout.labelX);
  place(document.getElementById('cb-min'), min ? min.top : null, layout.labelX);
  const between = document.getElementById('cb-ticks');
  if (between) {
    between.textContent = '';
    layout.ticks.filter((t) => !t.end).forEach((t) => {
      const span = document.createElement('span');
      span.className = 'cb-word cb-tick';
      span.textContent = t.text;
      between.appendChild(span);
      place(span, t.top, layout.labelX);
    });
  }
  const caption = document.getElementById('cb-caption');
  if (caption) {
    const cap = layout.caption;
    caption.textContent = cap ? [cap.full.units, cap.full.name].filter((s) => !!s).join(' · ') : '';
    caption.hidden = !cap;
    caption.style.left = (cap ? cap.x : 0) + 'px';
    caption.style.top = '0px';
    caption.style.height = layout.height + 'px';
    caption.style.width = layout.lineH + 'px';
    caption.style.lineHeight = layout.lineH + 'px';
  }
  const above = document.getElementById('cb-above');
  if (above) above.hidden = !layout.above;
  const below = document.getElementById('cb-below');
  if (below) below.hidden = !layout.below;
  const noData = document.getElementById('cb-nodata');
  if (noData) {
    noData.hidden = !layout.swatch;
    if (layout.swatch) {
      noData.textContent = layout.swatch.text;
      place(noData, layout.swatch.top, layout.labelX);
    }
  }
  // A flat range is one value, at the bar's middle: the min's label says
  // it again, so it is kept unseen.
  if (spec && colorbarTicks(spec.scale).length === 1) place(document.getElementById('cb-min'), null, layout.labelX);
}

function blit(payload: GridReadyMessage) {
  takeAskedKey(payload);
  settleGesturePreview(payload);
  const canvas = document.getElementById('canvas');
  if (!canvas) return;
  const ctx = canvas.getContext('2d');
  if (!ctx) return;
  canvas.width = payload.width;
  canvas.height = payload.height;
  setDisplayAspect(payload);
  // payload.rgba arrives as a Uint8Array; view it as a Uint8ClampedArray
  // so ImageData accepts it.
  const rgba = new Uint8ClampedArray(
    (payload.rgba.buffer ? payload.rgba.buffer : payload.rgba) as ArrayBuffer,
    payload.rgba.byteOffset || 0,
    payload.rgba.byteLength || payload.rgba.length
  );
  const img = new ImageData(rgba, payload.width, payload.height);
  ctx.putImageData(img, 0, 0);
  // A field with no values has no range, so the colorbar is hidden
  // rather than labeled with one (#871).
  const hasRange = payload.usedMin != null && payload.usedMax != null;
  const cbMin = document.getElementById('cb-min');
  const cbMax = document.getElementById('cb-max');
  // Ends four figures would read alike take decimals (#1474).
  const endDecimals = hasRange ? rangeEndDecimals(payload.usedMin!, payload.usedMax!) : 0;
  if (cbMin) cbMin.textContent = hasRange ? formatRangeEnd(payload.usedMin!, endDecimals, WHOLE) : '—';
  if (cbMax) cbMax.textContent = hasRange ? formatRangeEnd(payload.usedMax!, endDecimals, WHOLE) : '—';
  // After the labels' text: their width sets the image's, and the labels
  // are fitted to the bar as it now stands.
  syncColorKey();
  const proj = document.getElementById('projection-summary');
  if (proj) proj.textContent = payload.projectionSummary || '';
  // When the image is a computed (e.g. difference) field, name the
  // operation up front. The one the render combined with, which the
  // provider echoes (#1145), not the Operation picker: that can read
  // A − B over a single field when Field B is unchosen (#1230).
  const opLabel = compareOpLabel(payload);
  const opText = opLabel ? opLabel + ' · ' : '';
  setStatus(
    opText + payload.width + '×' + payload.height + ' · ' +
    composeRangeText(payload.usedMin, payload.usedMax, WHOLE),
    true,
  );
  // The last export's outcome was said of the previous image.
  setExportStatus('');
  // The range this image was drawn on held, so no refusal stands.
  showRangeRefusal(null);
  // Pre-fill the manual-range inputs once so the user can switch
  // to Manual mode without typing. Nothing to offer without a range.
  // Only while the range is automatic: in Manual mode a field left
  // blank means "from the data" (#1155), and filling it would turn a
  // one-ended range into a two-ended one behind the user's back.
  const minIn = document.getElementById('range-min');
  const maxIn = document.getElementById('range-max');
  const rangeMode = document.querySelector<HTMLInputElement>('input[name="range-mode"]:checked');
  const autoRange = !rangeMode || rangeMode.value !== 'manual';
  // Each shown as the readout reads it, in ASCII and with the whole
  // part in full (boundText), and kept whole beside the text (#1460):
  // an end of 101325.12 shown as 101325 and sent so would paint the
  // lowest cells as below the range.
  // And again for every picture drawn on Auto, so ticking Manual
  // draws the field now shown, not the first one (#1475): an end
  // refills when it is empty or still holds the value the page gave
  // it, never when it was typed. In Manual mode nothing is touched.
  if (autoRange && hasRange && minIn && refillable(minIn)) putBound('range-min', payload.usedMin, endDecimals);
  if (autoRange && hasRange && maxIn && refillable(maxIn)) putBound('range-max', payload.usedMax, endDecimals);
  // Pre-fill the manual-bounds inputs from the extent Rust actually
  // used (present for the warped lat/lon targets — equirectangular and
  // Web Mercator). The empty guard means we never clobber a value the
  // user has typed. And again for every picture drawn while Bounds is
  // Auto, so ticking Manual starts from the field now shown (#1514):
  // a field refills when it is empty or still holds what the page or
  // a gesture gave it, never when it was typed. On Manual nothing is
  // touched.
  const boundsModeIn = document.querySelector<HTMLInputElement>('input[name="bounds-mode"]:checked');
  const autoBounds = !boundsModeIn || boundsModeIn.value !== 'manual';
  if (payload.usedLatMin !== undefined && payload.usedLatMin !== null) {
    const fillBound = (id: string, v: number | null) => {
      const el = document.getElementById(id) as HTMLInputElement | null;
      if (el && (el.value ? autoBounds && refillable(el) : true)) putBound(id, v);
    };
    fillBound('bounds-lat-min', payload.usedLatMin);
    fillBound('bounds-lat-max', payload.usedLatMax);
    fillBound('bounds-lon-min', payload.usedLonMin);
    fillBound('bounds-lon-max', payload.usedLonMax);
  }
}

// Whether log₁₀ scaling has a positive lower bound to work from. In
// manual mode that's a valid manual box whose minimum is > 0; in auto
// mode it's the last render's data minimum (echoed as usedMin) being
// > 0. Log10 has no logarithm for a non-positive floor, so the toggle
// is only offered when this holds.
// Whether Color Range is Manual with a minimum typed in.
function typedRangeMin() {
  const mode = document.querySelector<HTMLInputElement>('input[name="range-mode"]:checked');
  if (!mode || mode.value !== 'manual') return false;
  const raw = readBound('range-min');
  return raw !== undefined && raw !== '' && Number.isFinite(Number(raw));
}

// The minimum the floor is judged on, which the reason Log₁₀ gives
// while it is off names (#1058).
function logFloorSource(): LogFloorFrom {
  const mode = document.querySelector<HTMLInputElement>('input[name="range-mode"]:checked');
  if (mode && mode.value === 'manual') {
    // A typed minimum is the floor; a blank one comes from the data,
    // like the automatic range's (#1155).
    const raw = readBound('range-min');
    const min = raw === undefined || raw === '' ? NaN : Number(raw);
    if (Number.isFinite(min)) return { kind: 'typed', min: min };
  }
  // A minimum that is not a finite number is no minimum.
  const used = lastPayload ? lastPayload.usedMin : null;
  return { kind: 'data', min: typeof used === 'number' && Number.isFinite(used) ? used : null };
}

function logHasPositiveFloor(from: LogFloorFrom) {
  return from.kind !== 'refused' && from.min !== null && from.min > 0;
}

// Enable/disable the log toggle to match logHasPositiveFloor(), with
// its reason when it's off, and drop the check when it becomes
// unavailable so a stale ✓ can't send a request Rust would reject.
function updateLogAvailability() {
  // No picture and no typed minimum: no new verdict.
  if (lastPayload || typedRangeMin()) {
    logFloorFrom = logFloorSource();
    logFloor = logHasPositiveFloor(logFloorFrom);
  }
  syncControls();
  const logEl = document.getElementById('scale-log');
  if (logEl && logEl.disabled && logEl.checked) logEl.checked = false;
}

// The slice the image on screen was drawn from, as its render named it
// (#1041), and Field B's indices when it is a Compare map; null for a
// GRIB panel. The subtitle states the slice drawn, not the one the
// steppers have moved on to while that render is on its way.
let drawnSlice: SliceSpec | null = null;
let drawnSliceB: number[] | null = null;
let drawnTruncation: string | null = null;

// The slice of the image on screen (#1145): what the rails label, and
// what the probe, the line plot, the zonal average, the overlays and
// the CSV export read. The pickers can have moved on while a render is
// on its way, or after one failed or was refused, and then they
// describe an image not drawn. Before the first render there is no
// image, and a request is about the one to come.
function drawnSpec() {
  return drawnSlice || sliceState;
}

// sliceFields() for the image on screen.
function drawnSliceFields() {
  const spec = drawnSpec();
  return spec ? { slice: spec } : {};
}

// compareRequest() for the image on screen (#1145): the operation and
// Field B its render combined, as the provider took them, or none for
// a single field. The Compare controls' own until the first render.
function drawnCompareRequest() {
  if (!lastPayload || !('compare' in lastPayload)) return compareRequest();
  return lastPayload.compare ? { compare: lastPayload.compare } : {};
}

// The subtitle's slice part: each held dimension of the drawn slice by
// its coordinate. Left out until every one of its axes is known, so
// the line never names a slice by index and then by value. The export
// name is built host-side from the same parts (heldSliceParts).
function drawnSliceNote() {
  const parts = drawnSliceParts();
  return parts ? composeSliceNote(parts.a, parts.b) : '';
}

// drawnSliceNote's held dimensions, for each line that states them, or
// null while they are not all known.
function drawnSliceParts() {
  const v = drawnSlice && sliceVariable(drawnSlice.variableIndex);
  if (!v) return null;
  const axisOf = (i: number) => axisCache[drawnSlice!.variableIndex + ':' + i];
  const parts = (indices: number[]) => heldSliceParts(
    v.dims, { yDim: drawnSlice!.yDim, xDim: drawnSlice!.xDim, sliceIndices: indices }, axisOf, cachedAxisDecimals);
  const a = parts(drawnSlice!.sliceIndices);
  const b = drawnSliceB ? parts(drawnSliceB) : null;
  if (!a || (drawnSliceB && !b)) return null;
  return { a, b };
}

// The header's breadcrumb (#1057): the file or store, the field drawn
// and where it sits, as crumbs, then the notes about the picture. A
// GRIB panel's crumbs come from the host; a slice panel's variable and
// slice are the ones the map on screen was drawn from.
function drawnBreadcrumb() {
  if (!SLICE) return composeBreadcrumb(CRUMB_BASE, [drawnTruncation]);
  const v = drawnSlice && sliceVariable(drawnSlice.variableIndex);
  const parts = drawnSliceParts();
  const note = parts ? sliceNoteParts(parts.a, parts.b) : { held: [], fieldB: null };
  return composeBreadcrumb([...CRUMB_BASE, v ? v.name : '', ...note.held], [note.fieldB, drawnTruncation]);
}

// Write the breadcrumb's trail.
function setCrumbs(text: string) {
  const crumbs = document.getElementById('crumbs');
  if (crumbs) crumbs.textContent = keepDot(text);
}

// The line the PNG export draws under the heading: the source and the
// field's level and times, the slice drawn (#1041), then the band-limit
// note of the map on screen. On screen the breadcrumb says the same.
function updateSubtitle() {
  SUB_LINE = composeSubtitle(composeSubtitle(SUB_BASE, drawnSliceNote()), drawnTruncation);
  setCrumbs(drawnBreadcrumb());
}

// A slice page written while a pick was awaited opens waiting, and is
// shown again from the same HTML after the pick. An answer to its
// ready that is not the refusal (a render of the variable picked, or
// an error such as the file being closed) says the pick was made: the
// wait ends and the picker shows the slice held (#1237). The provider
// answers nothing else while a pick is awaited.
function endStaleWait() {
  // A file with nothing to draw (#2293) waits for good: no pick ends it.
  if (!SLICE || !awaitingPick || SLICE.nothing === true) return;
  setAwaitingPick(false);
  const varSel = document.getElementById('slice-variable');
  if (varSel && sliceState) varSel.value = String(sliceState.variableIndex);
}

// Take what the page was written with for its message, for the one a
// GRIB editor drew from its list (#1055): the line under the heading,
// the grid's answers (as a slice's render carries them), and the
// Vectors row's. A pick awaited ends, and the list marks the row.
// Every answer on the editor's page names its message; only one that moved
// to another message starts V afresh, so a V chosen for this one stays
// through its other renders.
function takePickedMessage(p: PickedMessage) {
  const moved = p.index !== currentMessage;
  const from = currentMessage;
  currentMessage = p.index;
  currentKey = p.key;
  if (askedMessage === p.index) askedMessage = null;
  SUB_BASE = p.subBase;
  CRUMB_BASE = p.crumbBase;
  // The note of a HEALPix grid drawn turned (#2103) is the message's own, so
  // it follows the message the editor moved to, and goes when it has none.
  const turned = document.getElementById('grid-turned-note') as HTMLDetailsElement | null;
  if (turned) {
    const note = noteLine(p.gridTurned);
    const line = document.getElementById('grid-turned-line');
    if (line) line.textContent = line.title = note;
    const full = document.getElementById('grid-turned-full');
    if (full) full.textContent = note;
    turned.hidden = !p.gridTurned;
    // Opened, it was this message's note: another message's opens closed
    // (#2731), whether or not it is a turned grid too.
    if (moved && turned.open) closeDisclosure(turned);
  }
  vOffered = p.vOffered === true;
  if (messagesOffered || awaitingPick) {
    messagesOffered = false;
    setAwaitingPick(false);
  }
  // The arrows' pair is the user's, whatever the map colors (#1048): a U
  // and V the user picked, both on the new message's grid, are kept.
  // Otherwise they start afresh, on the pair the provider found for this
  // message (#1843), else U on it and V on the first message that is not
  // it, so stepping UGRD 850 hPa to UGRD 500 hPa steps the arrows too.
  const u = document.getElementById('vector-field-u');
  const v = document.getElementById('vector-field-v');
  if (u && v && moved) {
    const onGrid = Array.isArray(p.onGrid) ? p.onGrid : [];
    // A step within a group moves a picked pair with it (#2293): U and V
    // each to their own group's message at the level, forecast, member
    // and run stepped to, so the arrows stay at the map's step. A pair
    // held at an earlier step follows from where it was last drawn.
    const base = heldPair ?? (from !== null ? { map: from, u: u.value, v: v.value } : null);
    const inGroup = !!GROUP_PLACES && !!base && GROUP_PLACES.get(base.map) !== undefined &&
      GROUP_PLACES.get(base.map)?.group === GROUP_PLACES.get(p.index)?.group;
    const followed = vectorPairChosen && GROUPS && GROUP_PLACES && base && inGroup
      ? [base.u, base.v].map((m) => (m === '' ? undefined : followStep(GROUPS, GROUP_PLACES, base.map, p.index, Number(m))))
      : null;
    const follows = !!followed && followed.every((m) => m !== undefined && onGrid.includes(m));
    if (follows) {
      u.value = String(followed![0]);
      v.value = String(followed![1]);
      heldPair = null;
    } else if (followed && base) {
      // The pair has no message at this step: it is not swapped for
      // another at a different step (#2293). It is held where it was
      // drawn, its arrows hidden until a step it has, and the row says so.
      heldPair = base;
      u.value = base.u;
      v.value = base.v;
      heldPairNote = heldNote(followed.map((m) => m === undefined || !onGrid.includes(m)));
    } else {
      heldPair = null;
    }
    const kept = follows || !!heldPair || (!inGroup && vectorPairChosen && [u, v].every((s) => s.value !== '' && onGrid.includes(Number(s.value))));
    if (!kept) {
      vectorPairChosen = false;
      u.value = String(p.uPartner !== null ? p.uPartner : p.index);
      const start = p.vPartner !== null
        ? String(p.vPartner)
        : (Array.from(v.options).find((o) => o.value !== String(p.index)) || { value: '' }).value;
      if (start !== '') v.value = start;
      // A pair started afresh starts on its own frame, as one the user
      // picks does (#2199).
      clearFramePick();
      // The note follows the pair, so a pair started afresh takes its u's
      // frame until its arrows say (#1048).
      UV_GRID_RELATIVE = p.uvRelativeToGrid === true;
      setVectorSearchNote(p.pairSearchCapped === true);
    }
  }
  setVectorFrameNote();
  applySliceAnswer(p.grid, false);
  syncInventoryCurrent(p.index);
  if (moved || !groupAt) syncGroupSteppers(p.index);
  // The saved view names the message drawn (#1065), which only now is
  // this one.
  if (moved) snapshotState();
}

function handleGridReady(msg: GridReadyMessage) {
  lastPayload = msg;
  lastRenderFailed = false;
  drawnNoCells = false;
  // Read before blit takes the request's record.
  const scene = askedScene(msg);
  drawnRequest = askedRequest(msg);
  const sameScene = scene !== null && scene === drawnScene;
  drawnScene = scene;
  mountAnswered = true;
  endStaleWait();
  if (msg.picked) takePickedMessage(msg.picked);
  // Re-label for the field actually drawn. A NetCDF panel switches
  // variables inside one webview, and name/units travel with the
  // variable; a GRIB panel sends the same strings every time, so this
  // is a no-op there.
  if (typeof msg.titleLine === 'string') {
    TITLE_LINE = msg.titleLine;
    const h1 = document.getElementById('title-line');
    if (h1) h1.textContent = TITLE_LINE;
  }
  // Something is drawn, so Compare and the arrows are offered again
  // (#1388). Before blit, which asks for the arrows.
  setNothingDrawn(false);
  // Applied when null too: turning Compare off must drop a label that
  // only field B carried.
  drawnTruncation = msg.truncationNote ?? null;
  drawnSlice = msg.slice || null;
  drawnSliceB = Array.isArray(msg.compareSliceIndicesB) ? msg.compareSliceIndicesB : null;
  updateSubtitle();
  // The line plot offers the drawn variable's axes (#1145).
  fillLineAxes();
  if (typeof msg.parameterUnits === 'string') UNITS = msg.parameterUnits;
  WHOLE = msg.wholeNumbers === true;
  if (typeof msg.defaultPngName === 'string') DEFAULT_PNG_NAME = msg.defaultPngName;
  // A slice panel's picker and Overlay row follow the slice on screen.
  // Before the overlay and contour keys below are read, so overlays are
  // asked for in the projection the image was drawn in, and only for a
  // slice that is placed.
  applySliceAnswer(msg.sliceGrid, false);
  followDefaultPalette(msg);
  blit(msg);
  updateLogAvailability();
  animationFrameArrived(msg);
  syncCrossSectionMode();
  // A render that only moved the window or recolored the picture
  // (#1255) leaves the readout, the probed cell and its line (or the
  // zonal average) as they are: they read the same values. Clearing
  // them would also take the plot's room above the map, which would
  // move under a pointer held still for the next wheel tick.
  if (!sameScene) {
    // The old probe readout referred to the previous field; clear it,
    // and drop a reply still on its way for it (#1146), as a line reply.
    channels.invalidate('scene');
    const probeEl = document.getElementById('probe');
    if (probeEl) probeEl.textContent = '';
    // And the line through the probed cell, for the same reason (#172) —
    // unless a zonal mean is on, which describes the new field and is
    // asked for again (#240).
    // The readout's cell goes with the readout either way.
    probedCell = null;
    // A zonal average back on a field that takes it again, after a
    // cell's line drawn where its box was hidden (#1036), replaces that
    // line as a ticked box would (#1234).
    if (zonalOn()) { zonalReplacesLine(); requestZonal(); } else hideLine();
  }
  // Reproject the overlay only when the raster *geometry* changed
  // (projection / preset / flip-y / bounds). A range- or resampling-
  // only render leaves the geometry — and the existing overlay — valid,
  // so we skip the round-trip.
  if (overlayKey() !== lastOverlayKey) {
    // Wipe the stale strokes immediately so the previous projection's
    // lines don't linger over the new raster while the async reproject
    // is in flight. Contours are geometry-bound too, so drop them until
    // their re-fetch lands — before clearOverlay, which repaints and
    // would otherwise re-stroke the stale runs it was called to remove.
    lastContour = null;
    lastVectors = null;
    clearOverlay();
    requestOverlay();
    // The arrows are pixel-space too, so they follow the geometry.
    requestVectors();
  } else if (SLICE !== null && vectorsEnabled() && vectorSliceKey() !== vectorsAskedFor) {
    // A slice panel's arrows are of the slice drawn (#1048): another step
    // along a held axis is other arrows on the same geometry.
    requestVectors();
  }
  // Contours track the field, used range, projection, and interval —
  // re-fetch only when one of those moved. A palette- or resampling-only
  // repaint leaves the projected runs valid, so skip the marching-
  // squares + projection round-trip (#336). contourKey returns null when
  // contours are off, matching lastContourKey so nothing fires.
  if (contourKey() !== lastContourKey) {
    requestContours();
  }
  // A new picture may move the map anyway: the feature lines give
  // back the room they kept. After the requests above, whose clears
  // would keep it again.
  if (!sameScene) releaseLineRoom();
  syncMapText();
}

// Returns whether the answer was a cancel that left the picture on
// screen current: the controls still ask for it (#2143).
function handleGridError(msg: GridErrorMessage): boolean {
  // A frame that fails ends playback rather than retrying it forever.
  stopAnimation();
  // Read before anything below moves a control.
  const canceledOverCurrent = msg.canceled === true && controlsAskForDrawn();
  // As a drawn render: only the answer to the last request ends what
  // a gesture is waiting for.
  const latest = channels.render.accept(msg);
  if (latest) {
    clearGesturePreview();
    // A cancel (#1060) of a request the controls no longer make, such as
    // a message pick, leaves the picture on screen current: Export PNG
    // exports it. Any other cancel leaves an older picture than the
    // controls ask for, as a failure does (#1187).
    if (canceledOverCurrent) lastRenderFailed = false;
    // A refused range has its own export message (rangeRefused), and does
    // not clear an earlier failure: the picture is still the old one.
    // A field with no cells is not a failure either (#1425).
    else if (msg.nothingToDraw === true || msg.choose === true) lastRenderFailed = false;
    else if (!msg.rangeRefusal) lastRenderFailed = true;
    if (!canceledOverCurrent) drawnNoCells = msg.nothingToDraw === true;
  }
  const err = msg.error || 'render failed';
  // A pick refused (a message that can't be drawn) moved nothing.
  if (latest) askedMessage = null;
  if (latest && msg.picked) takePickedMessage(msg.picked);
  // A step refused or canceled moved nothing: the sliders go back to the
  // message on screen (#2293).
  if (latest && !SLICE && GROUPS) syncGroupSteppers(currentMessage);
  const askedKey = takeAskedKey(msg);
  mountAnswered = true;
  // A field with no cells, or no longer one, moves what is shown.
  syncNothingDrawn();
  // A refused color range is said once, at the fields it is about
  // (showRangeRefusal); the status line only points there (#1155). A
  // field with no cells says why in Rust's words, as a status and not
  // an error, as one with no values says "no values" (#871, #1425).
  // A canceled render is not a failure, and the picture before it, if
  // any, stays (#1060).
  setStatus(msg.rangeRefusal
    ? 'Color range not drawn: see the range fields'
    : msg.canceled === true ? (lastPayload ? 'Canceled. The picture is the one drawn before.' : 'Canceled. Nothing is drawn.')
    : msg.nothingToDraw === true || msg.choose === true ? err : 'Error: ' + err, true);
  applySliceAnswer(msg.sliceGrid, msg.handleGone === true);
  // A panel whose file cannot be read names no field either (#1350),
  // and shows none: a picture left on screen would be one the heading
  // no longer names (#1388).
  if (msg.handleGone === true) {
    clearDrawn();
    headNothingDrawn(NO_FIELD_HEADING);
  } else if (latest && typeof msg.titleLine === 'string') {
    headFailedField(msg);
  }
  // Nothing can be drawn of this field, so no picture stands under its
  // heading: not one of another variable, nor this one's before a
  // Compare or an axis swap reached an empty dimension (#1425).
  if (latest && msg.nothingToDraw === true) {
    clearDrawn();
    updateSubtitle();
    const proj = document.getElementById('projection-summary');
    if (proj) proj.textContent = '';
  }
  if (msg.pickVariable !== true && msg.noVariables !== true) endStaleWait();
  // The variable the panel was showing is gone from its file, and the
  // picker is left with nothing chosen: whichever variable is picked
  // then is a change, and draws. Until then nothing is asked for.
  // A file left with no variable at all is the same: the old file's
  // picture and heading go (#1237), and a variable the picker still
  // lists has the panel look at the file again.
  if (msg.pickVariable === true || msg.noVariables === true) {
    const varSel = document.getElementById('slice-variable');
    if (varSel) varSel.selectedIndex = -1;
    setAwaitingPick(true);
    clearDrawn();
    // Nor does the heading name a variable, as a GRIB panel's names no
    // message (#1230).
    headNothingDrawn(NO_VARIABLE_HEADING);
  }
  // The message a GRIB panel was drawing is not exactly once in the
  // file that changed under it (#959).
  if (Array.isArray(msg.pickMessages)) offerMessages(msg.pickMessages);
  // The file holds no variable now, so a range refused of one read from
  // the old file is about nothing (#1194).
  if (msg.noVariables === true) rangeEdited();
  const refusal = msg.rangeRefusal || null;
  const manual = document.querySelector<HTMLInputElement>('input[name="range-mode"]:checked');
  const isManual = !!(manual && manual.value === 'manual');
  // Self-heal the one render error the log toggle can cause on its
  // own: switching to a field with no positive floor while log was on
  // and the range was automatic. Drop log and re-render linearly rather
  // than leaving the panel stuck on an error. Read from the refusal's
  // code, not its wording (#1155).
  const logEl = document.getElementById('scale-log');
  if (logEl && logEl.checked && refusal && refusal.reason === 'log10_not_positive'
    && !isManual) {
    logEl.checked = false;
    logFloor = false;
    // The refusal names no minimum; the linear render's answer will.
    logFloorFrom = { kind: 'refused' };
    syncControls();
    requestRender();
    return canceledOverCurrent;
  }
  // A range the user typed that does not hold is shown at the fields
  // it is about, in Rust's words. An error that is not about the range
  // (a Compare on another grid fails before the range is read) says
  // nothing of it, so a refusal already standing is left up when it
  // does not depend on the data and the field is the same: the fields
  // still hold what was refused. It clears on a drawn image or when the
  // range fields or mode change (#1174), or the field changes under a
  // refusal read off the data (#1186).
  if (refusal) {
    showRangeRefusal(refusal, msg.rangeMessage, askedKey);
  } else if (msg.canceled !== true && rangeRefused && !(rangeRefusalFixed || refusedFieldKey === askedKey)) {
    // A refusal that was read off the data is about the field it was
    // read from. The field has changed and the new render failed before
    // reading any range, so the note would be about a field no longer
    // chosen (#1186). One that names only typed values stands for any
    // field. A cancel read nothing, and leaves the note standing (#2143).
    rangeEdited();
  }
  return canceledOverCurrent;
}

// Whether the controls, as they stand, ask for the picture on screen: a
// render asked for now would name the field (the message, the slice and
// Compare, as fieldKey reads them) and the options of the request that
// drew it. After a canceled render (#1060), the picture is current only
// then; otherwise it is older than the controls (#2143).
function controlsAskForDrawn(): boolean {
  if (!drawnRequest || !lastPayload) return false;
  return drawnRequest.field === fieldKey()
    && canonicalJson(drawnRequest.options) === canonicalJson(currentOptions(true));
}

// `value` as JSON with every object's keys in order, and keys whose value
// is undefined left out, so two requests built in another order compare.
function canonicalJson(value: unknown): string {
  if (Array.isArray(value)) return '[' + value.map(canonicalJson).join(',') + ']';
  if (value !== null && typeof value === 'object') {
    const o = value as Record<string, unknown>;
    return '{' + Object.keys(o).filter((k) => o[k] !== undefined).sort()
      .map((k) => JSON.stringify(k) + ':' + canonicalJson(o[k])).join(',') + '}';
  }
  return value === undefined ? 'null' : JSON.stringify(value);
}

// Every request the page sends carries an id from its kind's channel,
// which the host echoes in the answer (#1810, channels.ts). Each kind
// takes only the answer to its latest request, and invalidate drops
// what was asked about a picture no longer on screen.
//
// A render request keeps the field it asks for under its id until the
// answer comes back. A refusal is said of the field its request named,
// not of whatever is chosen by the time it arrives (#1186). An answer
// with no id the page knows (the host refusing on its own) is taken to
// be about the field chosen now.
//
// The picture it asks for is kept with it too (sceneKey), so a drawn
// answer can tell whether it changed anything but the window or the
// colors.
//
// And the request itself (its options, and the slice and Compare it
// named), so a picture that stays on screen under a later refusal can
// be asked for again when the page is loaded again (#1427).
const channels = new Channels<Asked>(firstId());
function newAsk(options: PageOptions, rider: Rider, field?: string) {
  const asked = field === undefined ? fieldKey() : field;
  return channels.render.ask({
    field: asked,
    scene: sceneKey(options, asked),
    request: { options, rider: JSON.parse(JSON.stringify(rider || {})) },
  });
}
function takeAskedKey(msg: { seq?: number }) {
  const asked = channels.render.take(msg);
  return asked ? asked.field : fieldKey();
}
// The scene asked for by the request msg answers, or null for an
// answer to no request the page knows (the host drawing on its own).
function askedScene(msg: { seq?: number }) {
  const asked = channels.render.record(msg);
  return asked ? asked.scene : null;
}
// The request msg answers, with the field it named, or null for an
// answer to no request the page knows.
function askedRequest(msg: { seq?: number }): DrawnRequest | null {
  const asked = channels.render.record(msg);
  return asked ? Object.assign({ field: asked.field }, asked.request) : null;
}
// Ask for a GRIB message picked from the editor's list (#1055): a render
// request naming it, answered in place, so the page keeps its controls,
// its focus and its scroll as they are. The newest pick wins, as any
// newer render does.
function postPickMessage(index: number) {
  // Field B the user has not picked moves to the field nearest the message
  // asked for (#2686), before the request names it.
  followMessageB(index);
  const options = currentOptions(true);
  const rider: Rider = Object.assign({}, compareRequest(), { message: index });
  const seq = newAsk(options, rider, fieldKey(index));
  askedMessage = index;
  vscode.postMessage(Object.assign({ type: 'rerenderRequest', seq }, options, rider));
  snapshotState();
  setStatus('Rendering…');
}

function postRerender(forPlayback?: boolean | Event) {
  const options = currentOptions(true);
  const rider: Rider = Object.assign({}, sliceFields(), compareRequest());
  const seq = newAsk(options, rider);
  // The camera the map beside this one was moved to (#1070), which the
  // host does not pass back to it.
  const linked = linkedRender;
  linkedRender = false;
  // Any render posted after a step reads the stepped slice, so it answers
  // the step too when the step's own send was replaced (a cross-section
  // holds only the latest send while its Y axis is read).
  if (animation && animation.awaiting && (forPlayback || animation.seq === null)) animation.seq = seq;
  vscode.postMessage(Object.assign({ type: 'rerenderRequest', seq }, options, rider, linked ? { linked: true } : {}));
  // A render is on its way over the picture on screen, so the page
  // saves that picture until it is answered (#1427): hidden before a
  // refusal arrives, it still has a picture to come back to. Not per
  // frame of playback, which saves its own state as it steps.
  if (!animation) snapshotState();
}

// The options a render can change and still draw the picture on
// screen: its window (a wheel, a drag, the Bounds fields, Reset view)
// and how its values are colored (#1255). The values at a cell are
// the same either way, so the readout, the probed cell and the line
// through it stay. Anything else is a new picture: the field (the
// message, the variable, a step of its slice, Compare), the
// projection and its center, Flip Y axis, the resampling.
const VIEW_OPTIONS = [
  'boundsLatMin', 'boundsLatMax', 'boundsLonMin', 'boundsLonMax',
  'colormap', 'reverseColormap', 'scaleMode', 'rangeMin', 'rangeMax',
];
function sceneKey(options: PageOptions, field?: string) {
  const rest = Object.keys(options || {}).filter((k) => !VIEW_OPTIONS.includes(k)).sort();
  return JSON.stringify([
    field === undefined ? fieldKey() : field,
    rest.map((k) => [k, options[k as keyof PageOptions] === undefined ? null : options[k as keyof PageOptions]]),
  ]);
}
// The scene of the image on screen, null before one is drawn or after
// it is cleared.
let drawnScene: string | null = null;

// The field selection a refusal was said of: the message, the variable
// and slice, and the compare operation with its Field B.
function fieldKey(message: number | null = currentMessage) {
  const pick = document.getElementById('message-pick');
  return JSON.stringify([pick ? pick.value : '', sliceFields(), compareRequest(), message]);
}

// A refusal that holds whatever the data is: it names only what was
// typed. The ones that took an end from the data (one end typed and the
// other left to the field; a center mirrored about the field's ends)
// go stale when the field does.
function refusalIsDataFree(refusal: RangeRefusal) {
  switch (refusal.reason) {
    case 'center_with_both_ends':
    case 'center_outside':
      return true;
    case 'not_finite':
      // A typed value that is not a number names no given value. A center
      // that pushes an end past the largest number does, and that
      // reach comes from the data's ends.
      return refusal.given == null;
    case 'inverted':
      return refusal.end === 'both';
    case 'log10_not_positive':
      return refusal.given != null;
    default:
      return false;
  }
}

// The range fields or mode were edited: what was refused was said of
// the old values, and the render this change asks for answers again.
function rangeEdited() {
  if (rangeRefused) {
    setExportStatus('');
    showRangeRefusal(null);
  }
}

// Show a refused color range at the min/max fields (#1155): the
// message under them, and the field (or both) it names marked
// invalid. A null refusal clears it.
function showRangeRefusal(refusal: RangeRefusal | null, message?: string, askedKey?: string) {
  const note = document.getElementById('range-note');
  const ends = { min: ['range-min'], max: ['range-max'], both: ['range-min', 'range-max'] };
  const marked: string[] = refusal ? ends[refusal.end as keyof typeof ends] || [] : [];
  ['range-min', 'range-max'].forEach((id) => {
    const el = document.getElementById(id);
    if (!el) return;
    if (marked.includes(id)) el.setAttribute('aria-invalid', 'true');
    else el.removeAttribute('aria-invalid');
  });
  rangeRefused = !!refusal;
  rangeRefusalFixed = !!refusal && refusalIsDataFree(refusal);
  refusedFieldKey = refusal ? askedKey : null;
  // With the fields as they read when it was said: a page loaded
  // again says it again only over the same values.
  lastRangeRefusal = refusal ? { refusal, message: message || '', fields: rangeFieldValues() } : null;
  // Contours share the range, so they would be refused in the same
  // words: drop them rather than say it a third time. The next drawn
  // image asks for them again (its contour key has moved).
  if (rangeRefused) {
    channels.contour.cancel();
    lastContour = null;
    lastContourKey = null;
    setContourStatus('');
    drawOverlay();
  }
  // The contour key says no contours are drawn while the range is
  // refused, and goes back to describing them once it is not (#1484).
  syncColorKey();
  if (!note) return;
  note.textContent = refusal ? (message || '') : '';
  note.hidden = !refusal;
}

// The heading and the line under it while nothing is drawn: no field's
// name, only the file or store (#959, #1230).
function headNothingDrawn(heading: string) {
  TITLE_LINE = heading;
  SUB_LINE = SOURCE_NAME;
  const h1 = document.getElementById('title-line');
  if (h1) h1.textContent = TITLE_LINE;
  setCrumbs(composeBreadcrumb([SOURCE_NAME]));
  const proj = document.getElementById('projection-summary');
  if (proj) proj.textContent = '';
  setNothingDrawn(true);
}

// Whether the heading says nothing is drawn. What the panel shows
// then is syncNothingDrawn's to say.
function setNothingDrawn(on: boolean) {
  nothingDrawn = on;
  syncGroupRow();
  syncNothingDrawn();
}

// What a panel with nothing drawn shows, decided here and nowhere
// else (#1426). Each state hides what has nothing to act on, and
// keeps what leads out of it:
//
// - No picture on screen, once the panel has had an answer (a render
//   that failed for another variable, or any state below): the empty
//   map frame, and the Line plot and Zonal average boxes, which act
//   on a picture.
// - Nothing to draw: a pick awaited ("No variable drawn", "No
//   message drawn"), a file that cannot be read ("Nothing drawn"),
//   or a field with no cells (#1425). Also the row of the projection,
//   the cross-section note and Flip Y, and the Colors, Color Range,
//   Bounds and Overlay rows. A render that failed
//   keeps them: the range typed may be why, and is put right there.
// - No field named (the heading says nothing is drawn): also Compare
//   and the arrows and the "Not available" line. A field
//   with no cells keeps Compare, which may be what reached its empty
//   axis.
// - A pick awaited: also a slice panel's axis pickers, steppers and
//   Animate row (syncSliceRows). The Variable or Message picker
//   stays, to pick from.
//
// Which controls those are is controlStates' (syncControls); this
// puts them on the page and moves the focus. Called whenever one of
// the states moves, and before a picture is drawn, so the frame is
// laid out when blit sizes it.
//
// Focus on a control that goes moves to what stays to act on: the
// Variable or Message picker, else Export PNG, else Compare, else the
// drawer's own button, as the "Not available" line takes the focus of a
// control the grid rules out (applyUnavailable). A disabled control is
// passed over: Export PNG is disabled while nothing is drawn (#2309), and
// focus() on it would leave the focus on the page.
function syncNothingDrawn() {
  const focused = document.activeElement;
  applyUnavailable(unavailable);
  syncOpenInNewPanel();
  // The browser may already have dropped it to the body; focus that
  // applyUnavailable moved elsewhere stays there.
  const now = document.activeElement;
  if (focused && focused !== document.body && focused.getClientRects().length === 0
    && (!now || now === focused || now === document.body)) {
    const id = focusFallback(FOCUS_FALLBACK_IDS, (key) => {
      const el = document.getElementById(key);
      return el ? { shown: el.getClientRects().length > 0, disabled: (el as HTMLButtonElement).disabled === true } : null;
    });
    if (id) document.getElementById(id)?.focus();
  }
}

// Whether the heading names no field: a pick is awaited, or the file
// cannot be read.
function namesNoField() {
  return awaitingPick || nothingDrawn;
}

// A render failed, and the heading names the field it was asked for
// (#1388), as a render that drew it would. The tab does the same. A
// slice panel's picture of another variable goes, with the slice and
// the projection said of it; a picture of this field stays, as after
// any failed render, under the heading that already names it. A GRIB
// panel draws one message, so its picture is always that one's.
function headFailedField(msg: GridErrorMessage) {
  const other = SLICE
    ? !lastPayload || !drawnSlice || drawnSlice.variableIndex !== msg.messageIndex
    : !lastPayload;
  if (other) {
    clearDrawn();
    updateSubtitle();
    const proj = document.getElementById('projection-summary');
    if (proj) proj.textContent = '';
  }
  TITLE_LINE = msg.titleLine!;
  const h1 = document.getElementById('title-line');
  if (h1) h1.textContent = TITLE_LINE;
  setNothingDrawn(false);
}

// Nothing is drawn under the old heading: the image, its overlays and
// the heading go, and the new file's messages are offered with none
// chosen, so whichever is picked is a change and draws (#959). Until
// then nothing is asked for.
function offerMessages(list: CompareFieldOption[]) {
  const row = document.getElementById('message-pick-row');
  const sel = document.getElementById('message-pick');
  if (!row || !sel) return;
  sel.textContent = '';
  for (const f of list) {
    const option = document.createElement('option');
    option.value = String(f.index);
    option.textContent = f.label;
    sel.appendChild(option);
  }
  sel.selectedIndex = -1;
  messagesOffered = true;
  setAwaitingPick(true);
  clearDrawn();
  headNothingDrawn(NO_MESSAGE_HEADING);
}

// The picture on screen and everything said of it go, for a panel that
// waits for a pick: a GRIB panel's message (#959) or a slice panel's
// variable (#1237) is no longer in the file. The "Not available" line
// goes with setAwaitingPick, which applyUnavailable reads.
function clearDrawn() {
  lastPayload = null;
  syncMapText();
  drawnRequest = null;
  pictureKept = false;
  failedOver = false;
  lastContour = null;
  lastVectors = null;
  vectorRowArmed = false;
  reserveVectorRow();
  // Replies in flight were asked about the picture that goes.
  channels.invalidate('cleared');
  lastContourKey = null;
  // And what each layer was asked for and drawn at, which a cancel reads
  // (#2131, #2142): nothing is on screen or on its way now.
  contourAskedKey = null;
  contourHeldKey = null;
  contoursCanceledAway = false;
  vectorsAskedFor = null;
  vectorsAskedPair = null;
  vectorsHeldPair = null;
  graticuleAskedAt = null;
  graticuleHeldAt = null;
  lineAskedFor = null;
  lineHeldFor = null;
  zonalAskedFor = null;
  zonalHeldFor = null;
  // The overlay on screen went with the picture, so the key it was
  // drawn under is spent: a pick that lands on the same variable
  // number and axes asks for the coastlines, graticule and arrows
  // again (#1342). The arrows are requested under this key too; the
  // contour key is reset above, and the zonal mean keeps none.
  lastOverlayKey = null;
  clearVectorPairNote();
  setVectorStatus('');
  setContourStatus('');
  setOverlayStatus('');
  setExportStatus('');
  releaseLineRoom();
  drawnScene = null;
  // And what the line under the heading said of it: an axis answer
  // that rebuilds the line must not bring back the slice it held
  // (#1388).
  drawnSlice = null;
  drawnSliceB = null;
  drawnTruncation = null;
  // A refused range was said of the image that went; the next render
  // over these fields says it again if it still does not hold (#1155).
  showRangeRefusal(null);
  clearOverlay();
  const canvas = document.getElementById('canvas');
  const ctx = canvas && canvas.getContext('2d');
  if (ctx) ctx.clearRect(0, 0, canvas.width, canvas.height);
  syncColorKey();
  const probeEl = document.getElementById('probe');
  if (probeEl) probeEl.textContent = '';
  hideLine();
  // And a cross-section's rails and axis caption (#1408), which a
  // variable pick redrew for the old image just before its render.
  drawAxisRails();
  // And the frame it was drawn in, with what acts on it (#1426).
  syncNothingDrawn();
  syncKeptPicture();
}

// A picture that a failed or refused render left on screen is marked
// as the last one drawn (#1509): the controls now ask for another (a
// Compare on another grid, a color range refused, a slice that failed
// to draw), and the picture must not be read as that one. Faded, with
// a note over it, until a render draws or the picture is cleared.
// pictureKept is the same fact the page saves for a reload (#1427),
// so a page loaded again marks the picture it brings back.
function syncKeptPicture() {
  const on = (pictureKept || failedOver) && lastPayload !== null;
  const note = document.getElementById('kept-note');
  if (note) note.hidden = !on;
  const wrap = document.querySelector('.canvas-wrap');
  if (wrap) wrap.classList.toggle('kept', on);
}

{
  const sel = document.getElementById('message-pick');
  if (sel) sel.addEventListener('change', () => {
    if (sel.value === '') return;
    // The provider writes the page again for the message picked; the
    // new page puts the focus back where the user is (#1054).
    if (document.activeElement === sel) {
      pickFocusPending = true;
      savePage({ focusAfterPick: true });
    }
    vscode.postMessage({ type: 'pickMessage', messageIndex: Number(sel.value) });
    setStatus('Rendering…');
  });
}

// An overlay projection failed on the provider side. Resolve the
// in-flight request and re-arm the overlay key so the next render
// retries the overlay instead of leaving it permanently blank.
function handleOverlayError(msg: OverlayErrorReply) {
  if (!channels.overlay.accept(msg)) return; // stale: a newer request superseded it
  lastOverlayKey = null;
  // Canceled (#1060): not a failure, and the next render asks again.
  // The lines on screen stay where the controls still ask for them. A
  // new geometry clears them before it asks (handleGridReady), and an
  // unticked layer is not drawn (drawOverlay), so what is left to tell
  // is the graticule's spacing: lines at another one go (#2142).
  if (msg.canceled) {
    if (lastOverlay && graticuleHeldAt !== graticuleAskedAt) {
      lastOverlay = Object.assign({}, lastOverlay, {
        layers: (lastOverlay.layers || []).filter((l) => l.name !== 'graticule'),
      });
      graticuleHeldAt = null;
      drawOverlay();
    }
    return;
  }
  clearOverlay();
  setOverlayStatus('Overlay error: ' + (msg.error || 'projection failed'));
}

// --- Overlay layer (coastlines / graticule) --------------------------
// The most-recently-received projected overlay geometry, kept so we can
// redraw on resize without another round-trip. Cleared when all layers
// are toggled off.
let lastOverlay: OverlayReadyReply | null = null;
// A reply for an older projection is ignored (channels.overlay) so it
// can't be drawn against a newer raster (transient misalignment when
// switching projections quickly).
//
// Contour isolines (#238) are value-derived, so they carry their own
// projected runs and request channel, re-fetched on any render (the
// field, range, projection, or interval can all move them).
let lastContour: ContourReadyReply|null = null;
// The last contour request failed (an interval past the level cap, a
// grid that takes none), so no contour is on screen until one is
// drawn again; the contour key says so rather than describe lines
// that are not there (#1484).
let contourFailed = false;
// A cancel cleared the isolines on screen (#2131): none are drawn and
// none are on their way, so the contour key under Contours "only" says
// nothing, in a box kept at its width so the map does not move (#1255).
// Cleared when isolines are asked for again: only the answer to the latest
// request sets it, so none lands before another is asked for.
let contoursCanceledAway = false;
// The projected arrows of a u/v pair (#241), and the request that is in
// flight, so a stale answer cannot overwrite a newer one.
let lastVectors: VectorArrows | null = null;
// The Vectors row's room (reserveVectorRow): the room for the widest
// speed is made whenever the row is shown (#1926); vectorRowArmed
// holds the tallest height seen once an answer has landed for the
// arrows on screen, kept through a render that asks again (#1309).
let vectorRowWidth = -1;
let vectorRowArmed = false;
// The point probe's answers are dropped on each click and each new
// picture (#1146), and so are the line plot's: a cell's line and a
// zonal mean draw into one plot, so they share one channel.
// Whether the range on the fields now is one Rust refused (#1155):
// contours are not asked for over it.
let rangeRefused = false;
// Whether the latest render failed for a reason other than the range:
// lastPayload then still holds an older picture (#1187). Cleared by a
// gridReady.
let lastRenderFailed = false;
// The last answer was a field with no cells (#1425): nothing is drawn,
// and nothing failed.
let drawnNoCells = false;
const NOTHING_TO_EXPORT = 'Nothing to export: this field has no cells; see the status line.';
// Why the picture on screen is not the one the controls ask for, or null
// when it is. Export PNG, Copy View and Save View all refuse on it (#2142),
// so a PNG and a view never describe a picture that was not drawn: the
// range in the fields was refused (#1174), or the last render failed
// (#1187) or was canceled over an older picture (#2143).
function pictureNotAskedFor(): string | null {
  if (rangeRefused) return 'the color range in the fields was refused; see the range fields.';
  if (lastRenderFailed) return 'the last render failed or was canceled; see the status line.';
  return null;
}
// Whether that refusal is independent of the data, and the field it was
// said of (#1186).
let rangeRefusalFixed = false;
let refusedFieldKey: string | null | undefined = null;
// The request that drew the picture on screen, and whether the latest
// answer refused or failed with that picture left standing (#1427): a
// refused color range (#1155), a Web Mercator window past its
// latitudes (#1278), a Compare on another grid (#1174). The page is
// loaded again whenever its tab is hidden and shown, or the editor
// group is maximized or restored, and the controls it restores ask
// for what was refused, so it asks for this picture first.
let drawnRequest: DrawnRequest | null = null;
let pictureKept = false;
// The latest answer failed or was refused over the picture on screen
// (#1509). A guard only: pictureKept says the same whenever the page
// knows the request that drew the picture, and no render panel today
// draws an answer whose seq it does not know.
let failedOver = false;
// The refusal shown at the range fields, in Rust's words, for the
// saved state.
let lastRangeRefusal: { refusal: RangeRefusal; message: string; fields: Array<string | null | undefined> } | null = null;
// The page was loaded again over a kept picture: the seq of the ready
// that asks for it, and the refusal to say again once it is drawn.
let keptReady: { seq: number; refusal: KeptRefusal | null } | null = null;
// Whether the state last saved holds a kept picture, which a drawn
// answer then saves over.
let keptSaved = false;
// The state the cached contour runs correspond to (geometry + used range
// + interval + field). A palette-only repaint leaves it unchanged, so we
// skip re-running marching squares + projection (#336). null = no runs.
let lastContourKey: string | null = null;
// The contour key the latest isolines were asked under, and the one the
// isolines on screen were drawn under. Unlike lastContourKey, neither is
// cleared by a cancel, which keeps the isolines on screen only when they
// are the ones asked for (#2131).
let contourAskedKey: string | null = null;
let contourHeldKey: string | null = null;
// The geometry-affecting options behind the current overlay. A render
// that changes only range/resampling leaves this unchanged, so we skip
// a redundant reprojection round-trip.
let lastOverlayKey: string | null = null;
// The graticule spacing the latest overlay request asked for, and the one
// the lines on screen were drawn at. Unlike lastOverlayKey, neither is
// cleared by a cancel, which keeps the graticule only when it is the one
// asked for (#2142).
let graticuleAskedAt: number | null = null;
let graticuleHeldAt: number | null = null;
// The overlay layers, in draw order: the vector layers, then the
// graticule on top. `flag` is the field the provider reads on an
// overlayRequest; `name` is what it labels the projected runs with and
// what the stroke styles key off. Each layer's color comes from the
// theme (#1056): `color` is the color the extension contributes for it
// (`contributes.colors`), which a theme or the user's
// workbench.colorCustomizations may set, and which by default is the
// editor's foreground (so the lines read on light and dark alike) or,
// for the water layers, a blue.
const OVERLAY_LAYERS = [
  { id: 'coastline', flag: 'coastlines', color: 'fieldglass.mapCoastlines', alpha: 1 },
  { id: 'borders', flag: 'borders', color: 'fieldglass.mapBorders', alpha: 0.75 },
  { id: 'lakes', flag: 'lakes', color: 'fieldglass.mapLakes', alpha: 1 },
  { id: 'rivers', flag: 'rivers', color: 'fieldglass.mapRivers', alpha: 1 },
  { id: 'graticule', flag: 'graticule', color: 'fieldglass.mapGraticule', alpha: 0.35 },
];
// The contours' and the arrows' colors, contributed the same way.
const CONTOUR_COLOR = 'fieldglass.mapContours';
const ARROW_COLOR = 'fieldglass.mapArrows';

// The themed foreground color, read from CSS once and cached —
// getComputedStyle reflows, and this is consulted on every resize tick.
// (A theme switch mid-session keeps the first-read color; acceptable
// for a thin vector overlay.)
let overlayFg: string | null = null;
function themedForeground() {
  if (!overlayFg) {
    overlayFg = (getComputedStyle(document.documentElement)
      .getPropertyValue('--vscode-foreground') || '#ffffff').trim() || '#ffffff';
  }
  return overlayFg;
}
// A color the extension contributes (#1056), as the page sees it: VS Code
// gives a webview every theme color as a --vscode-* variable, the id's
// dots made dashes. Read and cached as the foreground is. Unset, which only
// a host that did not load the extension's manifest would leave it, the
// line falls back to the foreground, as it was drawn before.
const themeColors = new Map<string, string>();
function contributedColor(id: string) {
  let color = themeColors.get(id);
  if (color === undefined) {
    color = getComputedStyle(document.documentElement)
      .getPropertyValue('--vscode-' + id.replace(/\./g, '-')).trim() || themedForeground();
    themeColors.set(id, color);
  }
  return color;
}
// The editor's background, read and cached the same way: the arrow
// key's backing (#1046).
let overlayBg: string | null = null;
function themedBackground() {
  if (!overlayBg) {
    overlayBg = (getComputedStyle(document.documentElement)
      .getPropertyValue('--vscode-editor-background') || '#000000').trim() || '#000000';
  }
  return overlayBg;
}
// A theme change rewrites the body's class and the --vscode-* colors:
// drop both cached colors and repaint, so the key's backing and label
// follow the new theme. The color inputs the user did not set are
// re-seeded from the new foreground first (#1340); a picked color
// stays. The lines change color, so a PNG exported before no longer
// matches the map (#1532). The page sets classes of its own on the
// body too (syncNothingDrawn), which are no theme change: the export
// line goes only when the theme's own marks move, or an export's
// answer written in the same task would be wiped. VS Code's classes for
// reduced motion and a screen reader are on the body too, and are no
// theme either.
const NOT_THEME = ['vscode-reduce-motion', 'vscode-using-screen-reader'];
const themeMarks = () => (document.body.getAttribute('data-vscode-theme-kind') || '') + '|' +
  Array.from(document.body.classList).filter((c) => c.startsWith('vscode-') && !NOT_THEME.includes(c)).sort().join(' ');
let shownTheme = themeMarks();
// VS Code's workbench.reduceMotion, which a page sees as the body's
// vscode-reduce-motion class (#1056). Playback never starts by itself;
// playing when the setting comes on, it pauses, as a user who asks for
// less motion would expect. Play still plays: that is asked for.
const reducesMotion = () => document.body.classList.contains('vscode-reduce-motion');
let shownReduceMotion = reducesMotion();
if (typeof MutationObserver === 'function') {
  new MutationObserver(() => {
    overlayFg = null;
    overlayBg = null;
    themeColors.clear();
    initLayerColors();
    drawOverlay();
    // The bar is painted in the theme's text colors (#1064).
    fitColorbar();
    const theme = themeMarks();
    if (theme !== shownTheme) {
      shownTheme = theme;
      setExportStatus('');
    }
    const reduce = reducesMotion();
    if (reduce && !shownReduceMotion) stopAnimation();
    shownReduceMotion = reduce;
  }).observe(document.body, { attributes: true, attributeFilter: ['class', 'data-vscode-theme-kind'] });
}

// Seed each layer's color input from the theme's color for it (#1056).
// Only touches an input the user (or restored state) hasn't already set,
// so a saved color survives a remount.
function initLayerColors() {
  const seed = (input: string, color: string) => {
    const el = document.getElementById(input) as HTMLInputElement | null;
    if (el && !el.dataset.userSet) el.value = toHexColor(contributedColor(color));
  };
  for (const layer of OVERLAY_LAYERS) seed('color-' + layer.id, layer.color);
  // The contours (#238) and the arrows (#241).
  seed('color-contours', CONTOUR_COLOR);
  seed('color-vectors', ARROW_COLOR);
}

// Current stroke style per layer, straight from its controls. Read fresh
// on each draw: restyling is a repaint, never a reprojection.
function overlayStrokeStyles() {
  const styles: Record<string, { color: string; width: number; alpha: number }> = {};
  for (const layer of OVERLAY_LAYERS) {
    const color = (document.getElementById('color-' + layer.id) as HTMLInputElement | null || {} as { value?: string }).value;
    const width = Number((document.getElementById('width-' + layer.id) as HTMLInputElement | null || {} as { value?: string }).value);
    styles[layer.id] = {
      color: color || themedForeground(),
      width: Number.isFinite(width) && width > 0 ? width : 1,
      alpha: layer.alpha,
    };
  }
  return styles;
}

// Which layers are switched on, keyed by the provider's request flags.
// None of them for a field that takes no overlays (#840).
function overlayState() {
  const state: Record<string, boolean> = {};
  const offered = overlaysOffered();
  for (const layer of OVERLAY_LAYERS) {
    state[layer.flag] = offered && !!(document.getElementById('overlay-' + layer.flag) as HTMLInputElement | null || {} as { checked?: boolean }).checked;
  }
  return state;
}

// Only projection / preset / flip-y / bounds / output size move the
// overlay's pixel geometry; resampling and range do not. The size (#465)
// is in the list even though currentOptions() does not set one yet: this
// cache fails *open*, so an option that moves the raster and is missing
// here reuses the previous raster's runs over a differently-sized image.
//
// A slice's variable and axes are in it too: a slice panel moves onto
// another grid with the projection unchanged, and the overlay drawn for
// the last one does not fit it. So is whether overlays apply at all
// (#840), so that moving onto a field that takes none drops them.
function overlayKey() {
  const o = currentOptions();
  return JSON.stringify([
    o.projection, o.projectionPreset, o.centerLat, o.centerLon, o.orientation === 'flipped',
    o.boundsLatMin, o.boundsLatMax, o.boundsLonMin, o.boundsLonMax,
    o.width, o.height,
    drawnSpec() ? [drawnSpec()!.variableIndex, drawnSpec()!.yDim, drawnSpec()!.xDim] : null,
    // A GRIB editor's message, which can move onto another grid (#1055).
    SLICE || !lastPayload ? null : lastPayload.messageIndex,
    overlaysOffered(),
  ]);
}

// Everything the projected contour runs depend on: the overlay geometry
// (contours project through the same path), the used range the levels
// track, the manual interval, and the field being sliced. Returns null
// when contours are off or there is no field, so an off-to-off render
// compares equal and skips. A palette/colormap change moves none of
// this, so the cached runs stay valid (#336). It also holds the compare
// rider, since a difference map is a different field (#1149).
function contourKey() {
  if (!contoursEnabled() || !lastPayload) return null;
  const o = currentOptions();
  const iv = Number((document.getElementById('contour-interval') || {}).value);
  return JSON.stringify([
    o.projection, o.projectionPreset, o.centerLat, o.centerLon, o.orientation === 'flipped',
    o.boundsLatMin, o.boundsLatMax, o.boundsLonMin, o.boundsLonMax,
    o.width, o.height,
    lastPayload.usedMin, lastPayload.usedMax,
    Number.isFinite(iv) && iv > 0 ? iv : null,
    drawnSliceFields(),
    SLICE ? null : lastPayload.messageIndex,
    // The rider requestContours sends: contours follow the combined
    // field, and under a manual range nothing above moves when
    // Compare or Field B does (#1149).
    drawnCompareRequest(),
  ]);
}

// Drop the geographic layers and repaint. The overlay canvas is shared
// with the contours, so this must go through drawOverlay rather than
// clearing the bitmap directly: turning off the last geographic layer
// used to wipe still-enabled contours off the screen, and nothing
// repainted them until the next resize or control change.
// drawOverlay clears first and re-strokes whatever survives, so the
// all-layers-off case still ends with an empty canvas when contours
// are off too.
function clearOverlay() {
  lastOverlay = null;
  drawOverlay();
}

// Ask the provider to project the enabled layers for the current
// options. Geometry-only on the Rust side — never re-decodes.
function requestOverlay() {
  if (!lastPayload) return;
  setOverlayStatus('');
  lastOverlayKey = overlayKey();
  const state = overlayState();
  if (!OVERLAY_LAYERS.some((l) => state[l.flag])) {
    // A reply still in flight was asked for the field this one replaced.
    channels.overlay.cancel();
    releaseLineRoom('overlay-status');
    clearOverlay();
    return;
  }
  graticuleAskedAt = graticuleSpacing();
  vscode.postMessage(Object.assign({
    type: 'overlayRequest',
    seq: channels.overlay.ask(),
    options: currentOptions(),
    graticuleSpacing: graticuleAskedAt,
  }, state, drawnSliceFields()));
}

// The graticule's spacing in degrees, as an overlay request sends it.
function graticuleSpacing(): number {
  return Math.min(90, Math.max(5,
    Number((document.getElementById('graticule-spacing') || {}).value) || 30));
}

function handleOverlayReady(msg: OverlayReadyReply) {
  // Drop a stale reply (an earlier projection) so it can't be drawn
  // against the current raster.
  if (!channels.overlay.accept(msg)) return;
  lastOverlay = msg;
  graticuleHeldAt = graticuleAskedAt;
  drawOverlay();
}

// A U or V component left unchosen, as a restore leaves it when its
// message is gone from a file that changed (#1027), draws no arrows: its
// value is '', which Number() would read as message 0.
function vectorsEnabled() {
  const u = document.getElementById('vector-field-u');
  const v = document.getElementById('vector-field-v');
  return overlaysOffered() && fieldSupports.vectors === true && (SLICE !== null || vOffered) &&
    !!(document.getElementById('overlay-vectors') || {}).checked &&
    !!u && u.value !== '' && !!v && v.value !== '';
}

// The Vectors row keeps the height its wordings have needed (#1309).
// What a full-length arrow stands for follows the window: a speed of
// another length, or none when no arrow is in view. The arrow key's
// note does too, when a map is too small for the key. In a narrow
// panel a row that wraps one way for one window and another for the
// next moves the map under a pointer held still (as #1228, #1255).
// So the row is given, as a minimum, the height it has with the
// speed written in its widest form, or the tallest it has been at
// this width, key note included. The measure is of a copy of the row
// kept out of sight, so the live label is not rewritten (it is read
// out as it changes) and nothing is painted. Made again when the
// arrows are asked for or turned off, when their answer or the key's
// note lands, and when the toolbar's width changes. The room for the
// widest speed is held whenever the row is shown, Arrows ticked or
// not, as the hidden V component and spacing keep theirs (#1715):
// held only once the arrows' answer landed, the key wrapping onto a
// second line in a mid-width panel moved the map when Arrows was
// ticked (#1926). The tallest the row has been, key note included,
// is held only while arrows are on screen: a render that asks again
// (a zoom) keeps it; Arrows off, another V component and a cleared
// picture give it back.
// The row is only as wide as what it holds, up to the toolbar's
// width, so a longer label widens it before it wraps it. The copy is
// measured the same way, as wide as it needs and no wider than the
// room the toolbar gives (vectorRowRoom). Measured at the live row's
// own width, every label longer than the one on screen wrapped in the
// copy, and a wide panel held an empty line under the row (#1843).
// The forms toPrecision(3) writes a speed in that are widest in a
// proportional font: fixed notation down to 1e-6, an exponent from
// 1e+3, three-digit exponents at either end of a double's range.
const WIDE_SPEEDS = [8.88e-6, 888, 8.88e3, 8.88e21, Number.MAX_VALUE, 5e-324];
// The widest the Vectors row can be: its toolbar's content width.
function vectorRowRoom(row: HTMLElement) {
  const box = row.parentNode as HTMLElement;
  const cs = getComputedStyle(box);
  const edges = (['borderLeftWidth', 'paddingLeft', 'paddingRight', 'borderRightWidth'] as const)
    .reduce((sum, k) => sum + (parseFloat(cs[k]) || 0), 0);
  return Math.max(0, box.getBoundingClientRect().width - edges);
}
function reserveVectorRow() {
  const row = document.getElementById('vector-fieldset');
  if (!row) return;
  if (row.hidden || row.clientWidth === 0) {
    row.style.minHeight = '';
    row.classList.remove('kept-room');
    vectorRowWidth = -1;
    return;
  }
  const room = vectorRowRoom(row);
  const held = vectorRowArmed && vectorsEnabled() && room === vectorRowWidth
    ? parseFloat(row.style.minHeight) || 0 : 0;
  vectorRowWidth = room;
  const copy = row.cloneNode(true) as HTMLElement;
  // Until the arrows asked for have landed, what is said of the pair
  // and of the key is about arrows no longer on screen: a V change
  // clears those notes only when its answer lands. The room is made
  // without them, so the next answer does not hold their line (#1929).
  if (!vectorRowArmed) {
    for (const id of ['vector-pair-note', 'vector-key-note']) {
      const note = copy.querySelector('#' + id);
      if (note) note.textContent = '';
    }
  }
  for (const el of [copy].concat(Array.from(copy.querySelectorAll<HTMLElement>('[id]')))) el.removeAttribute('id');
  copy.removeAttribute('hidden');
  copy.setAttribute('aria-hidden', 'true');
  copy.classList.remove('kept-room');
  copy.style.cssText = 'position:absolute;left:0;top:0;visibility:hidden;pointer-events:none;min-height:0;' +
    'width:max-content;max-width:' + room + 'px';
  row.parentNode!.insertBefore(copy, row.nextSibling);
  const label = copy.querySelector('.slice-len');
  let widest = 0;
  for (const speed of WIDE_SPEEDS) {
    if (label) label.textContent = composeVectorScaleNote(composeVectorScale(speed, vectorUnits()));
    widest = Math.max(widest, copy.getBoundingClientRect().height);
  }
  copy.remove();
  row.style.minHeight = Math.max(widest, held) + 'px';
  row.classList.add('kept-room');
}

// The Vectors row's note on the pair (#1049) belongs to the arrows it
// was said of, so it goes whenever they do.
function clearVectorPairNote() {
  const pairNote = document.getElementById('vector-pair-note');
  if (pairNote) pairNote.textContent = '';
}

// Ask the provider for the arrows of this message paired with the chosen
// V component, projected onto the current raster. Re-fetched whenever the
// raster geometry moves, like the contours.
function requestVectors() {
  // Arrows asked for, or no longer, change whether the image may be
  // stretched (#1251).
  setDisplayAspect(lastPayload);
  if (!lastPayload || !vectorsEnabled()) {
    lastVectors = null;
    vectorRowArmed = false;
    // A reply still in flight was asked for arrows no longer wanted.
    channels.vector.cancel();
    // No arrows, so no key for them (#871), and nothing to say about
    // their pair (#1049).
    const scale = document.getElementById('vector-scale');
    if (scale) scale.textContent = '';
    const keyNote = document.getElementById('vector-key-note');
    if (keyNote) keyNote.textContent = '';
    clearVectorPairNote();
    setVectorStatus('');
    releaseLineRoom('vector-status');
    reserveVectorRow();
    drawOverlay();
    return;
  }
  if (heldPair) {
    // No arrows at this step for the pair the user picked (#2293).
    lastVectors = null;
    vectorsHeldPair = null;
    vectorRowArmed = false;
    channels.vector.cancel();
    const scale = document.getElementById('vector-scale');
    if (scale) scale.textContent = '';
    const keyNote = document.getElementById('vector-key-note');
    if (keyNote) keyNote.textContent = '';
    const note = document.getElementById('vector-note');
    if (note) note.textContent = '';
    clearVectorPairNote();
    setVectorStatus(heldPairNote);
    drawOverlay();
    return;
  }
  const u = Number((document.getElementById('vector-field-u') || {}).value);
  const v = Number((document.getElementById('vector-field-v') || {}).value);
  if (!Number.isFinite(u) || !Number.isFinite(v)) {
    channels.vector.cancel();
    clearVectorPairNote();
    setVectorStatus('');
    releaseLineRoom('vector-status');
    return;
  }
  reserveVectorRow();
  // A new pair or spacing is a new question: the last answer's refusal
  // is not about it. A refusal is re-reported when the reply lands.
  setVectorStatus('');
  // The pair is the user's, whatever the map colors (#1048). A slice
  // panel's two variables are held at the slice of the image on screen,
  // which the arrows are drawn over, as the contours are (#1145).
  vectorsAskedFor = vectorSliceKey();
  vectorsAskedPair = vectorPairKey();
  vscode.postMessage(Object.assign({
    type: 'vectorRequest',
    seq: channels.vector.ask(),
    messageIndexU: u,
    messageIndexV: v,
    spacing: arrowSpacing(),
    componentFrame: pickedFrame(),
    options: currentOptions(),
  }, drawnSliceFields()));
}

// The slice of the image on screen, which a slice panel's arrows were
// last asked for at (#1048): a render of another step asks again.
let vectorsAskedFor: string | null = null;
function vectorSliceKey(): string {
  return JSON.stringify(drawnSpec() || null);
}

// The slice, the pair and the spacing the latest arrows were asked for,
// and the ones the arrows on screen are of. A canceled answer keeps the
// arrows on screen only when they are of what was asked (#1060); arrows of
// another step or another pair would sit over a map they are not of
// (#2131), and arrows at another spacing are not the ones the controls,
// Copy View and the saved view describe (#2142).
let vectorsAskedPair: string | null = null;
let vectorsHeldPair: string | null = null;
function vectorPairKey(): string {
  const u = (document.getElementById('vector-field-u') || {} as { value?: string }).value;
  const v = (document.getElementById('vector-field-v') || {} as { value?: string }).value;
  return JSON.stringify([drawnSpec() || null, u, v, arrowSpacing() ?? null, pickedFrame() ?? null]);
}

// The frame the user picked for a pair whose file does not plainly state
// one (#2199), or none: the pair's own.
function pickedFrame(): 'earth_relative' | 'grid_relative' | undefined {
  const value = (document.getElementById('vector-frame') as HTMLSelectElement | null)?.value;
  return value === 'earth_relative' || value === 'grid_relative' ? value : undefined;
}

// Put the Components picker back on the frame the file gives, for a pair
// other than the one it was picked for (#2199).
function clearFramePick() {
  const frame = document.getElementById('vector-frame') as HTMLSelectElement | null;
  if (frame) frame.value = '';
}

// Whether the row offers a choice of frame (#2199): the arrows on screen
// are of a pair whose file does not plainly state one, on a grid where that
// changes them (the answer has a note to say), or the user picked one.
function vectorFrameUnsettled(): boolean {
  if (!lastVectors || lastVectors.frameBasis === undefined || lastVectors.frameBasis === 'stated') return false;
  return (lastVectors.frameNote !== null && lastVectors.frameNote !== undefined) || pickedFrame() !== undefined;
}

// The arrow spacing in grid cells, as a vector request sends it: none
// (blank) fits about 24 across.
function arrowSpacing(): number | undefined {
  const spacing = Number((document.getElementById('vector-spacing') || {}).value);
  return Number.isFinite(spacing) && spacing >= 1 ? Math.round(spacing) : undefined;
}

// The units the arrows' speeds are in: their u's (#1048), which on a
// map of another field are not the map's. The map's until an answer
// says, as they were before the pair could be picked.
function vectorUnits(): string {
  // Before an answer the room is held for the map's units; once the arrows
  // are drawn they are u's, or none when u states none.
  if (!lastVectors) return UNITS;
  return typeof lastVectors.units === 'string' ? lastVectors.units : '';
}

// Whether the user picked the arrows' pair (#1048): a pair the page started
// on itself goes with the message, one the user picked stays with them.
let vectorPairChosen = false;

// A picked pair a group step left with no message at the step (#2293): the
// map message it was last drawn at, and its U and V there. Its arrows are
// hidden, and the row says why, until a step it has a message at.
let heldPair: { map: number; u: string; v: string } | null = null;
let heldPairNote = '';

// What the Vectors row says of a held pair, by which component is missing,
// naming each as its picker shows it (#2389).
function heldNote(missing: boolean[]): string {
  const shown = (id: string): string => {
    const sel = document.getElementById(id) as HTMLSelectElement | null;
    const option = sel && sel.selectedIndex >= 0 ? sel.options[sel.selectedIndex] : null;
    return option && option.textContent ? option.textContent.trim() : id === 'vector-field-u' ? 'U' : 'V';
  };
  return heldPairText([!!missing[0], !!missing[1]], [shown('vector-field-u'), shown('vector-field-v')]);
}

// A pair a saved view held at map message `map` (#2293), restored over the
// message this page draws: followed there if it has messages at its step,
// else held, its arrows hidden and the row saying why, as before the
// reload. A later step or move goes on from where it was last drawn.
function restoreHeldPair(map: number) {
  const u = document.getElementById('vector-field-u') as HTMLSelectElement | null;
  const v = document.getElementById('vector-field-v') as HTMLSelectElement | null;
  const at = DATA.messageIndex;
  if (!u || !v || at === null || !GROUPS || !GROUP_PLACES) return;
  const followed = [u.value, v.value].map((m) => (m === '' ? undefined : followStep(GROUPS, GROUP_PLACES, map, at, Number(m))));
  if (followed.every((m) => m !== undefined)) {
    u.value = String(followed[0]);
    v.value = String(followed[1]);
    heldPair = null;
    return;
  }
  heldPair = { map, u: u.value, v: v.value };
  heldPairNote = heldNote(followed.map((m) => m === undefined));
}

// The row's note that the components are rotated to true north, which is
// said of the pair's frame, not the map's (#1048). Where the file does not
// plainly state the frame, the answer's own note says how it was read
// instead (#2199), and a frame the user picked is said by the picker.
function setVectorFrameNote() {
  const note = document.getElementById('vector-note');
  if (!note) return;
  const said = lastVectors && typeof lastVectors.frameNote === 'string' ? lastVectors.frameNote : null;
  const stated = !lastVectors || lastVectors.frameBasis === undefined || lastVectors.frameBasis === 'stated';
  note.textContent = said !== null
    ? said
    : UV_GRID_RELATIVE && stated && (SLICE !== null || vOffered) ? GRID_RELATIVE_NOTE : '';
}

// The row's note that the search for a pair to start on stopped early.
function setVectorSearchNote(capped: boolean) {
  const note = document.getElementById('vector-search-note');
  if (note) note.textContent = capped ? VECTOR_SEARCH_NOTE : '';
}

function handleVectorResult(msg: VectorResultReply & { error?: string; canceled?: true }) {
  // An answer to a request that has since been superseded is dropped.
  if (!channels.vector.accept(msg)) return;
  // Canceled (#1060): not a refusal, and the next render asks again
  // (the arrows are asked with the overlay, when its key moves). The
  // arrows on screen stay when they are of the slice and pair asked
  // for. Arrows of another step or pair go, with what the row says of
  // them, as a refused pair's do but without a refusal (#2131).
  const canceled = msg.canceled === true;
  if (canceled) {
    lastOverlayKey = null;
    if (lastVectors && vectorsHeldPair === vectorsAskedPair) return;
  }
  lastVectors = msg.error || canceled ? null : msg as VectorArrows;
  vectorsHeldPair = lastVectors ? vectorsAskedPair : null;
  // The frame picker shows for a pair whose file does not plainly state
  // its frame (#2199), which only an answer says.
  syncControls();
  // The frame the arrows were drawn in is the pair's own (#1048).
  if (lastVectors && typeof lastVectors.componentFrame === 'string') {
    UV_GRID_RELATIVE = lastVectors.componentFrame === 'grid_relative';
    setVectorFrameNote();
  } else if (msg.error && !canceled) {
    // A refused pair has no arrows to have rotated, so the note for the
    // pair before it goes with them.
    UV_GRID_RELATIVE = false;
    setVectorFrameNote();
  } else if (canceled) {
    // A cancel says nothing of the pair's frame, which the page may have
    // just read for a new message (takePickedMessage), so the frame is
    // kept. But no arrows are drawn now to have been rotated (#2131).
    const note = document.getElementById('vector-note');
    if (note) note.textContent = '';
  }
  // An answer for the arrows on screen starts the room. A refusal
  // leaves it as it was: the row still has the wording it had.
  if (lastVectors && vectorsEnabled()) vectorRowArmed = true;
  // Its own line: a success clears a refusal, and contours can't touch it.
  // A cancel is not a refusal.
  setVectorStatus(msg.error && !canceled ? 'Vectors: ' + msg.error : '');
  // What a full-length arrow stands for, in the field's own units: the
  // reference a reader needs to take a speed off the picture. The key
  // on the map draws it (drawVectorKey); the row says it in words.
  const scale = document.getElementById('vector-scale');
  if (scale) {
    scale.textContent = composeVectorScaleNote(
      composeVectorScale(lastVectors && lastVectors.referenceSpeed, vectorUnits()));
  }
  // Whether the two messages are a u/v pair at all (#1049): the arrows
  // are drawn either way, and the row says when they mean nothing.
  const pairNote = document.getElementById('vector-pair-note');
  if (pairNote) {
    const names = (lastVectors && lastVectors.pairNames) || ['', ''];
    // And whether they are at one level and one time (#1140).
    pairNote.textContent = lastVectors
      ? [composeVectorPairingNote(lastVectors.pairing, names[0], names[1]),
        composeVectorMismatchNote(lastVectors.mismatch),
        // And whether they are at the map's level (#2251), time, run and member (#2198).
        composeVectorMapNote(lastVectors.mapMismatch),
        // And whether they are in one unit (#1048), which two fields that
        // are no pair at all need not be told.
        lastVectors.pairing === 'not_a_pair' ? '' : composeVectorUnitsNote(lastVectors.units, lastVectors.unitsV),
      ].filter(Boolean).join(' ') : '';
  }
  // The key note is about the arrows before these; drawOverlay says
  // it again for these, and makes room for it if it has words. Left
  // in, the old note's line would be held as the row's room (#1929).
  const keyNote = document.getElementById('vector-key-note');
  if (keyNote) keyNote.textContent = '';
  reserveVectorRow();
  drawOverlay();
  // A frame picked for a pair whose file states its own, as a restored view
  // or a pick kept from another pair can leave, is not the user's to keep:
  // the picker is not offered for such a pair, so it goes, and the pair is
  // drawn in its own frame (#2199).
  const frame = document.getElementById('vector-frame') as HTMLSelectElement | null;
  if (lastVectors && lastVectors.frameBasis === 'stated' && frame && frame.value !== '') {
    frame.value = '';
    snapshotState();
    requestVectors();
  }
}

function contoursEnabled() {
  return contoursOffered() && !!(document.getElementById('overlay-contours') || {}).checked;
}

// Ask the provider for the field's contour isolines, projected onto the
// current raster. Re-fetched on every render (the levels track the used
// range) as well as on a contour-control change. Off → drop the runs.
function requestContours() {
  // Clear any prior contour error up front: this covers both turning
  // contours off (below) and issuing a fresh request — a failure gets
  // re-reported by handleContourError when the response comes back.
  setContourStatus('');
  // Isolines asked for again: the key a cancel emptied says them again.
  if (contoursCanceledAway) {
    contoursCanceledAway = false;
    syncColorKey();
  }
  if (!lastPayload || !contoursEnabled() || rangeRefused) {
    // As for the overlay: a reply in flight is for the field replaced.
    channels.contour.cancel();
    lastContour = null;
    lastContourKey = null;
    contourFailed = false;
    releaseLineRoom('contour-status');
    drawOverlay();
    return;
  }
  // Record the state these runs correspond to, so handleGridReady can
  // skip the re-fetch when a later render doesn't move any of it (#336).
  lastContourKey = contourKey();
  contourAskedKey = lastContourKey;
  const iv = Number((document.getElementById('contour-interval') || {}).value);
  vscode.postMessage(Object.assign({
    type: 'contourRequest',
    seq: channels.contour.ask(),
    options: currentOptions(),
    // A positive interval overrides the automatic levels; blank = auto.
    interval: Number.isFinite(iv) && iv > 0 ? iv : undefined,
    // Carry the compare rider so a difference map contours the combined
    // field, not field A (#329). The slice and rider of the image on
    // screen, which the contours are drawn over (#1145).
  }, drawnSliceFields(), drawnCompareRequest()));
}

function handleContourReady(msg: ContourReadyReply) {
  if (!channels.contour.accept(msg)) return; // stale: a newer request superseded it
  lastContour = msg;
  contourHeldKey = contourAskedKey;
  contourFailed = false;
  drawOverlay();
  syncColorKey();
}

// Contours can't be projected for every grid (geostationary scan-angle
// grids aren't wired); surface why and drop them rather than
// dead-ending.
function handleContourError(msg: ContourErrorReply) {
  if (!channels.contour.accept(msg)) return;
  // Canceled (#1060): not a failure, so the key does not say none
  // were drawn, and the next render asks again, whatever it moved. The
  // isolines on screen stay when they are the ones asked for. Those of
  // another step, field, range or interval go: the map and the contour
  // key now say another (#2131).
  if (msg.canceled) {
    lastContourKey = null;
    if (lastContour && contourHeldKey !== contourAskedKey) {
      lastContour = null;
      contoursCanceledAway = true;
      drawOverlay();
      syncColorKey();
    }
    return;
  }
  lastContour = null;
  contourFailed = true;
  drawOverlay();
  syncColorKey();
  // Its own line, so the render summary in #status survives (#338).
  setContourStatus('Contours: ' + (msg.error || 'unavailable for this grid'));
}

// Contours-only mode hides the color raster so the isolines read on a
// blank background; the overlay canvas (contours + coastlines) stays.
// Only while contours are drawn (#840, #945, #1265): on a field that takes
// none, or with Contours unticked, the panel would otherwise show nothing
// at all.
function contoursOnlyOn() {
  return contoursEnabled() && !!(document.getElementById('contours-only') || {}).checked;
}
function applyContoursOnly() {
  const canvas = document.getElementById('canvas');
  if (canvas) canvas.style.visibility = contoursOnlyOn() ? 'hidden' : 'visible';
  syncColorKey();
}

// The contour interval in use, as the Contours row says it: the typed
// value, or null for blank (the automatic levels) and for one that is
// not positive, which the request treats as blank.
function typedContourInterval() {
  const iv = Number((document.getElementById('contour-interval') || {}).value);
  return Number.isFinite(iv) && iv > 0 ? iv : null;
}

// The text of the contour key for the picture on screen, or '' when
// there is none to write (no range, or no interval). With no contour
// drawn, because the range was refused or the request failed, it says
// so: the status line and the range note say why (#1484).
function contourKeyText() {
  if (!lastPayload || lastPayload.usedMin == null || lastPayload.usedMax == null) return '';
  if (rangeRefused || contourFailed) return 'No contours drawn';
  // None on screen, and none on their way: a cancel cleared them (#2131).
  // The key describes no lines that are not drawn. Lines still to come
  // keep the key they will be drawn at, so it does not come and go.
  if (contoursCanceledAway) return '';
  return composeContourKey(typedContourInterval(), lastPayload.usedMin, lastPayload.usedMax, UNITS, WHOLE);
}

// The range text with each end held to its neighbor: 210.4 … and 309.7 K.
function bindRange(part: string) {
  const nb = '\u00a0';
  const ends = part.split(' … ');
  const bind = (t: string) => t.replace(' ', nb);
  return ends.length === 2 ? ends[0] + nb + '… ' + bind(ends[1]) : bind(part);
}

// Beside the image there is the color bar, or under Contours "only"
// the contour key in its place (#1463): with the color field left out
// the bar's gradient matches nothing on the map. Neither when the field
// has no range (#871). One rule, contoursOnlyOn, decides here and in
// Export PNG.
function syncColorKey() {
  const hasRange = !!lastPayload && lastPayload.usedMin != null && lastPayload.usedMax != null;
  const key = document.getElementById('contour-key');
  const text = contoursOnlyOn() ? contourKeyText() : '';
  // Emptied by a cancel, the key keeps its box and its words, unseen: the
  // map beside it keeps its width (#1255, #2131).
  const held = !!key && !key.hidden && contoursOnlyOn() && contoursCanceledAway;
  if (key) key.style.visibility = held ? 'hidden' : '';
  if (key && !held) {
    key.hidden = !text;
    // One block per part, so the key breaks between them first
    // (#1510). In the range part a value is bound to its neighbor with
    // a no-break space (210.4 … and 309.7 K), so a narrow key breaks
    // at the gap between the two ends, or in a long unit at a word;
    // only a token too long for the key splits mid-word. The interval
    // is bound to its unit the same way, so a number never sits apart
    // from its unit. The hidden
    // " · " keeps the key's textContent whole; innerText, a copy and a
    // screen reader get the two lines.
    key.textContent = '';
    text.split(' · ').forEach((part, i) => {
      if (i > 0) {
        const dot = document.createElement('span');
        dot.className = 'contour-key-sep';
        dot.textContent = ' · ';
        key.appendChild(dot);
      }
      const line = document.createElement('span');
      line.className = 'contour-key-line';
      line.textContent = i > 0 ? bindRange(part) : part.replace(/^(Contours every [^ ]+) /, '$1' + '\u00a0');
      key.appendChild(line);
    });
  }
  const colorbar = document.getElementById('colorbar');
  // Under "only" the raster is hidden, so its bar is too, with or without
  // a key (none while no contours are drawn; #2131).
  if (colorbar) colorbar.hidden = !hasRange || contoursOnlyOn();
  fitColorbar();
}

// --- Point probe (#172) ---------------------------------------------

// A click maps to an output-raster pixel; ask the provider for the field
// there. currentOptions() carries the geometry the image was drawn
// with (#1114), so the readout matches exactly what is on screen.
// --- Zoom and pan (#245) ---------------------------------------------
// Only the lat/lon targets render a window a gesture can move. A gesture
// computes the new window with zoomMapWindow / panMapWindow, writes it
// into the manual bounds fields, and re-renders through the same path
// typing those fields takes, so the two cannot disagree. While a gesture
// is under way, and until its render lands, the current image is moved
// with a CSS transform, which costs nothing; the real warp happens once
// it ends.
//
// A gesture starts from the window the last gesture asked for, not the
// one on screen, while that render is on its way: a tick that landed
// in that time used to zoom from the old window and undo the tick
// before it (#1228). The preview puts the drawn image where it sits in
// the window asked for, so the place under the pointer is the place
// the next gesture anchors on.
let gesture: Gesture | null = null;
let suppressNextClick = false;
let pendingZoom: PendingZoom | null = null;
// The window the last gesture asked for, until the render for it (or a
// later one) is drawn, and how its preview is placed: a drag's keeps
// the frame it was dragged in (see previewWindow).
let gestureWindow: MapWindow | null = null;
let gestureView: WindowView | null = null;
// Set while the Bounds ask for a window not known until its render
// lands: Reset view, or Auto. A gesture then waits for that render,
// as over a target with no window (#1147), rather than moving the
// window on screen and undoing the reset (#1259).
let windowAwaited = false;

// The window the image on screen was rendered for, when a gesture can
// move it: Rust echoes it for the lat/lon targets. Read in the
// projection that image was drawn in, not the picker's, which can
// have moved on while its render is on its way (#1114). The render a
// gesture asks for is the picker's, so that must take a window too:
// a wheel over the old map while a Mollweide render is on its way
// would tick Bounds Manual for a target that ignores them (#1147).
function drawnMapWindow() {
  if (!warpsLatLon(drawnProjection()) || !warpsLatLon(gestureProjection())) return null;
  if (!lastPayload || lastPayload.usedLatMin == null) return null;
  return {
    latMin: lastPayload.usedLatMin!,
    latMax: lastPayload.usedLatMax!,
    lonMin: lastPayload.usedLonMin!,
    lonMax: lastPayload.usedLonMax!,
  };
}

// The window a new gesture moves: the one the last gesture or the
// Bounds fields asked for while its render is on its way, else the
// one on screen. None while that render's window is not known yet.
function currentMapWindow() {
  const drawn = drawnMapWindow();
  if (!drawn || windowAwaited) return null;
  return gestureWindow || drawn;
}

function isMercator() {
  return drawnProjection() === 'web_mercator';
}

// A place fy of the way down the image, as zoomMapWindow takes it:
// down from the north edge. With the rows drawn bottom-up (Flip Y
// axis, flipped) the top of the image is its south, so a fraction
// down the image is that much up from the south (#1147). The caller
// passes the drawn flip, read with the window: the pointer is over
// the image on screen.
function northFraction(fy: number, flipped: boolean) {
  return flipped ? 1 - fy : fy;
}

// view: the preview to show until the render lands, as previewWindow
// takes it ({ t, ref }); w itself unless given.
function applyMapWindow(w: MapWindow, view?: WindowView) {
  const manual = document.querySelector<HTMLInputElement>('input[name="bounds-mode"][value="manual"]');
  if (manual) manual.checked = true;
  syncControls();
  putBound('bounds-lat-min', w.latMin);
  putBound('bounds-lat-max', w.latMax);
  putBound('bounds-lon-min', w.lonMin);
  putBound('bounds-lon-max', w.lonMax);
  gestureWindow = w;
  gestureView = view || { t: w, ref: null };
  previewWindow(gestureView.t, gestureView.ref);
  snapshotState();
  requestRender();
}

function resetMapWindow() {
  const auto = document.querySelector<HTMLInputElement>('input[name="bounds-mode"][value="auto"]');
  if (auto) auto.checked = true;
  syncControls();
  // Cleared so the next render pre-fills them with the grid's own extent.
  ['bounds-lat-min', 'bounds-lat-max', 'bounds-lon-min', 'bounds-lon-max'].forEach(clearBound);
  boundsAsked();
  snapshotState();
  requestRender();
}

// The Bounds controls now ask for another window. A window typed in
// the fields is known, so a gesture carries on from it, as from a
// gesture's own, and the image is moved to where it sits in it (#1259).
// Auto's is the grid's, known only once its render lands. Web
// Mercator draws a typed window inside its ±85.0511° band, as Rust
// clamps it; a pole would put the window's edge at infinity.
function boundsAsked() {
  clearGesturePreview();
  const target = gestureProjection();
  let typed = warpsLatLon(target) ? typedMapWindow() : null;
  if (typed && target === 'web_mercator') {
    const band = 85.05112877980659;
    const clamp = (lat: number) => Math.min(band, Math.max(-band, lat));
    typed = Object.assign({}, typed, { latMin: clamp(typed.latMin), latMax: clamp(typed.latMax) });
    if (!(typed.latMax > typed.latMin)) typed = null;
  }
  if (typed) {
    gestureWindow = typed;
    gestureView = { t: typed, ref: null };
    previewWindow(typed);
  } else {
    windowAwaited = true;
  }
}

function previewTransform(css: string, origin: string) {
  ['canvas', 'overlay'].forEach((id) => {
    const el = document.getElementById(id);
    if (!el) return;
    el.style.transformOrigin = origin || '';
    el.style.transform = css;
  });
}

// Move the image on screen to where it sits in window t, as t will be
// drawn into the same box: scaled by the ratio of the spans, and
// shifted by where its edges fall in t. Longitude and the image rows'
// own vertical axis (latitude, or Mercator Y) are linear across the
// image, so this is exact, slides back from a pole included. The
// drawn image is taken by whole turns to the copy whose middle is
// nearest the middle of ref (t unless given): t's west edge is
// written in [-180, 180), so on a world-wide window edges can be a
// turn apart when the places are not (#1228). A drag passes the
// window it started from, with t unwrapped from it, so a drag of
// more than half a turn does not jump to the other copy.
function previewWindow(t: MapWindow, ref?: MapWindow | null) {
  const d = drawnMapWindow();
  if (!d || !t) { previewTransform('', ''); return; }
  const merc = isMercator();
  const toY = (lat: number) => (merc ? Math.log(Math.tan(Math.PI / 4 + (lat * Math.PI) / 360)) : lat);
  const tLon = t.lonMax - t.lonMin;
  const tN = toY(t.latMax);
  const tS = toY(t.latMin);
  const dN = toY(d.latMax);
  const dS = toY(d.latMin);
  if (!(tLon > 0) || !(tN > tS)) { previewTransform('', ''); return; }
  const r = ref || t;
  const turns = Math.round(((r.lonMin + r.lonMax) / 2 - (d.lonMin + d.lonMax) / 2) / 360);
  const dWest = d.lonMin + 360 * turns;
  let sx = (d.lonMax - d.lonMin) / tLon;
  let sy = (dN - dS) / (tN - tS);
  let tx = (dWest - t.lonMin) / tLon;
  // The top of the image is its north, or its south on bottom-up rows.
  let ty = drawnFlipY() ? (dS - tS) / (tN - tS) : (tN - dN) / (tN - tS);
  // Gestures chained over renders still on their way can ask for a
  // scale far past the wheel's own limit; past 64 either way the
  // image is held at that, about the middle of the box.
  const held = (sc: number, tr: number) => {
    const capped = Math.min(64, Math.max(1 / 64, sc));
    return [capped, 0.5 - (capped * (0.5 - tr)) / sc];
  };
  [sx, tx] = held(sx, tx);
  [sy, ty] = held(sy, ty);
  previewTransform(
    'translate(' + tx * 100 + '%, ' + ty * 100 + '%) scale(' + sx + ', ' + sy + ')',
    '0 0',
  );
}

// Preview what is under way: a wheel burst or a drag, else the last
// gesture's window. False when there is nothing to preview.
function refreshPreview() {
  if (pendingZoom) { previewWindow(pendingZoom.target()); return true; }
  if (gesture && gesture.moved && gesture.preview) { previewWindow(gesture.preview, gesture.from); return true; }
  if (gestureWindow && gestureView) { previewWindow(gestureView.t, gestureView.ref); return true; }
  return false;
}

// A wheel burst still settling is asked for now, so a gesture or a
// button that starts meanwhile carries on from it rather than from
// the window before it (#1228).
function flushPendingZoom() {
  const z = pendingZoom;
  if (!z) return;
  clearTimeout(z.timer);
  pendingZoom = null;
  if (currentMapWindow()) applyMapWindow(z.target());
}

// A render was drawn. The answer to the last request ends the wait for
// the gesture's window; an older one, with a gesture's render still on
// its way, is moved to where it sits in that window.
function settleGesturePreview(payload: { seq?: number } | null) {
  const latest = channels.render.accept(payload);
  if (latest) {
    gestureWindow = null;
    gestureView = null;
    windowAwaited = false;
  }
  // An image no gesture can move. Only the latest answer ends what
  // the page waits for: a stale one, such as a Mollweide render
  // landing ahead of a Reset view's, leaves the window asked for, or
  // the wait for one, to the renders still on their way (#1259).
  if (!drawnMapWindow()) {
    if (latest) clearGesturePreview();
    else previewTransform('', '');
    return;
  }
  if (!refreshPreview()) previewTransform('', '');
}

// A wheel burst or a drag ended with no window to write. Only it is
// dropped: the window asked for before it, or the wait for one,
// stays for the latest render to end, as a stale image with no
// window can be on screen meanwhile (#1259).
function dropGesture() {
  if (!refreshPreview()) previewTransform('', '');
}

function clearGesturePreview() {
  if (pendingZoom && pendingZoom.timer) clearTimeout(pendingZoom.timer);
  pendingZoom = null;
  gesture = null;
  gestureWindow = null;
  gestureView = null;
  windowAwaited = false;
  previewTransform('', '');
  const wrap = document.querySelector('.canvas-wrap');
  if (wrap) wrap.classList.remove('dragging');
}

// The image's box as laid out, without the preview's transform: the
// box the window a gesture moves fills (#1228).
function imageBox() {
  const canvas = document.getElementById('canvas');
  if (!canvas) return null;
  const moved = canvas.style.transform;
  canvas.style.transform = 'none';
  const rect = canvas.getBoundingClientRect();
  canvas.style.transform = moved;
  return rect;
}

// Where a client point sits on the image's box, as fractions from its
// left and top edges, or null when there is no box.
function imageFraction(clientX: number, clientY: number) {
  const rect = imageBox();
  if (!rect || rect.width <= 0 || rect.height <= 0) return null;
  return {
    fx: (clientX - rect.left) / rect.width,
    fy: (clientY - rect.top) / rect.height,
    width: rect.width,
    height: rect.height,
  };
}

function onWheel(ev: WheelEvent) {
  // A wheel turned mid-drag is not taken: the drag's window is not
  // asked for yet, so a zoom could only start from the one before
  // it, and the drag would then undo the zoom (#1228).
  if (gesture && gesture.moved) { ev.preventDefault(); return; }
  // Over a map no wheel zooms, the page scrolls: a target with no
  // window drawn, or asked for while a lat/lon image is still up
  // (#1147), as it will once that render lands. A lat/lon map picked
  // and still on its way over one with no window is zoomed once it
  // lands, so the wheel over the image is held meanwhile (#1272). A
  // target held while the picker is put away (#1099) never holds it:
  // no lat/lon map is coming from that.
  const drawn = drawnMapWindow();
  const coming = !drawn && heldProjection === null && channels.render.pending() &&
    warpsLatLon(gestureProjection()) && !warpsLatLon(drawnProjection());
  if (!drawn && !coming) return;
  const at = imageFraction(ev.clientX, ev.clientY);
  if (!at || at.fx < 0 || at.fx > 1 || at.fy < 0 || at.fy > 1) return;
  ev.preventDefault();
  if (!drawn) return;
  // The window asked for is not known until its render lands (Reset
  // view, or Auto): the wheel is held back, not let through to
  // scroll the page out from under the pointer (#1269).
  const w = currentMapWindow();
  if (!w) return;
  if (!pendingZoom) {
    const z = { from: w, flipped: drawnFlipY(), mercator: isMercator(), factor: 1, fx: at.fx, fy: at.fy, timer: 0 } as PendingZoom;
    z.target = () => zoomMapWindow(z.from, z.mercator, z.fx, northFraction(z.fy, z.flipped), z.factor);
    pendingZoom = z;
  }
  // A notch of a mouse wheel is about 100 units: roughly 20% per notch,
  // and trackpads' smaller deltas scale smoothly.
  pendingZoom.factor = Math.min(64, Math.max(1 / 64, pendingZoom.factor * Math.pow(1.002, ev.deltaY)));
  previewWindow(pendingZoom.target());
  clearTimeout(pendingZoom.timer);
  pendingZoom.timer = setTimeout(() => {
    const z = pendingZoom;
    pendingZoom = null;
    if (!z) return;
    // The picker can have left the lat/lon targets while the wheel
    // settled, or a stale image with no window be on screen; then
    // there is no window to write.
    if (!currentMapWindow()) { dropGesture(); return; }
    applyMapWindow(z.target());
  }, 250);
}

// Cancel sits over the image (#2687): a press of it is not a probe or
// the start of a drag of the map under it.
function onCancel(ev: Event): boolean {
  return ev.target instanceof Element && ev.target.closest('#cancel-work') !== null;
}

function onMouseDown(ev: MouseEvent) {
  if (onCancel(ev)) return;
  // A press starts a new click. A drag released outside the image
  // fires no click to use up the suppression its release set, which
  // would otherwise swallow this press's click and its probe.
  suppressNextClick = false;
  if (ev.button !== 0 || !currentMapWindow()) return;
  const at = imageFraction(ev.clientX, ev.clientY);
  if (!at) return;
  flushPendingZoom();
  const w = currentMapWindow();
  if (!w) return;
  gesture = {
    x: ev.clientX, y: ev.clientY, width: at.width, height: at.height, moved: false,
    from: w, flipped: drawnFlipY(), mercator: isMercator(), target: null, preview: null,
  };
}

// The window a drag to the client point (x, y) asks for. A drag down
// moves the map south on a north-up image and north on a flipped one:
// the place grabbed follows the pointer (#1147).
function dragTarget(g: Gesture, x: number, y: number) {
  const dfy = (y - g.y) / g.height;
  return panMapWindow(g.from, g.mercator, (x - g.x) / g.width, g.flipped ? -dfy : dfy);
}

// The same window with its longitudes kept in the frame of the one
// the drag started from, for the preview: panMapWindow writes the
// west edge in [-180, 180).
function dragPreview(g: Gesture, target: MapWindow, x: number) {
  const span = g.from.lonMax - g.from.lonMin;
  const lonMin = g.from.lonMin - ((x - g.x) / g.width) * span;
  return { latMin: target.latMin, latMax: target.latMax, lonMin: lonMin, lonMax: lonMin + span };
}

function onMouseMove(ev: MouseEvent) {
  if (!gesture) return;
  const dx = ev.clientX - gesture.x;
  const dy = ev.clientY - gesture.y;
  // A few pixels of wobble is still a click, which probes.
  if (!gesture.moved && Math.hypot(dx, dy) < 4) return;
  if (!gesture.moved && pendingZoom) {
    // A wheel turned between the press and the drag: the drag
    // carries on from that zoom.
    flushPendingZoom();
    const w = currentMapWindow();
    if (!w) { gesture = null; return; }
    gesture.from = w;
  }
  gesture.moved = true;
  const wrap = document.querySelector('.canvas-wrap');
  if (wrap) wrap.classList.add('dragging');
  gesture.target = dragTarget(gesture, ev.clientX, ev.clientY);
  gesture.preview = dragPreview(gesture, gesture.target, ev.clientX);
  previewWindow(gesture.preview, gesture.from);
}

function onMouseUp(ev: MouseEvent) {
  if (!gesture) return;
  const g = gesture;
  gesture = null;
  const wrap = document.querySelector('.canvas-wrap');
  if (wrap) wrap.classList.remove('dragging');
  if (!g.moved) return;
  suppressNextClick = true;
  if (!currentMapWindow()) { dropGesture(); return; }
  const target = dragTarget(g, ev.clientX, ev.clientY);
  applyMapWindow(target, { t: dragPreview(g, target, ev.clientX), ref: g.from });
}

function zoomButton(factor: number) {
  flushPendingZoom();
  const w = currentMapWindow();
  if (w) applyMapWindow(zoomMapWindow(w, isMercator(), 0.5, 0.5, factor));
}

function requestProbe(clientX: number, clientY: number) {
  if (!lastPayload || !lastPayload.width) return;
  const canvas = document.getElementById('canvas');
  const rect = canvas && canvas.getBoundingClientRect();
  if (!rect || rect.width <= 0 || rect.height <= 0) return;
  probeAt((clientX - rect.left) / rect.width, (clientY - rect.top) / rect.height, false);
}

// Read the value at (fx, fy), the fraction of the image across and
// down. `linked`: asked by the map beside this one (#1070), which is
// not told of it again.
function probeAt(fx: number, fy: number, linked: boolean) {
  if (!lastPayload || !lastPayload.width) return;
  const px = Math.floor(fx * lastPayload.width);
  const py = Math.floor(fy * lastPayload.height);
  if (px < 0 || py < 0 || px >= lastPayload.width || py >= lastPayload.height) return;
  // Carry the compare rider so a click on a difference map reads the
  // combined field, not field A (#329). The slice and the rider are
  // the image's on screen, not the pickers' (#1145). The fractions are
  // where a map side by side with this one reads (#1070).
  vscode.postMessage(Object.assign(
    { type: 'probeRequest', seq: channels.probe.ask(), px: px, py: py, fx: fx, fy: fy, options: currentOptions() },
    linked ? { linked: true } : {},
    drawnSliceFields(), drawnCompareRequest()));
}

// The map beside this one moved its window or changed its projection
// (#1070): this one does the same. A value that is not one is left as
// it is.
function applyLinkedCamera(c: Record<string, unknown>) {
  linkedRender = true;
  const setPick = (id: string, v: unknown) => {
    const el = document.getElementById(id) as HTMLInputElement | HTMLSelectElement | null;
    if (!el || (typeof v !== 'string' && typeof v !== 'number')) return;
    if (el instanceof HTMLSelectElement && !Array.from(el.options).some((o) => o.value === String(v))) return;
    el.value = String(v);
  };
  const projPick = document.getElementById('picker-projection') as HTMLSelectElement | null;
  if (projPick && typeof c.projection === 'string' && projPick.value !== c.projection
      && Array.from(projPick.options).some((o) => o.value === c.projection)) {
    projPick.value = c.projection;
    heldProjection = null;
    syncProjectionControls();
  }
  const shape = projPick ? projPick.value : '';
  if (shape === 'orthographic') {
    setPick('picker-center-lat', c.centerLat);
    setPick('picker-center-lon', c.centerLon);
  } else if (shape === 'polar_stereographic') {
    setPick('picker-preset-polar', c.projectionPreset);
    setPick('picker-central-meridian', c.centerLon);
  } else if (isWorldProjection(shape)) {
    setPick('picker-world-meridian', c.centerLon);
  }
  const edges = [c.boundsLatMin, c.boundsLatMax, c.boundsLonMin, c.boundsLonMax];
  const numbers = edges.every((v) => typeof v === 'number' && Number.isFinite(v));
  // A box with no area, which the other map was refused, is not copied:
  // this map keeps its own window rather than a zero span no gesture can
  // move (#2695). One across the date line comes as the window it names.
  const linked = numbers ? boundsWindow(...(edges as [number, number, number, number])) : null;
  if (linked) {
    applyMapWindow(linked);
  } else if (numbers) {
    snapshotState();
    requestRender();
  } else if (document.querySelector<HTMLInputElement>('input[name="bounds-mode"][value="manual"]:checked')) {
    resetMapWindow();
  } else {
    snapshotState();
    requestRender();
  }
}

function handleProbeResult(msg: ProbeResultReply) {
  if (!channels.probe.accept(msg)) return; // stale: an older click or render
  const el = document.getElementById('probe');
  if (!el) return;
  const r = msg.result;
  if (!r) { el.textContent = ''; probedCell = null; return; }
  // A cell with no point on the Earth (a space view past the limb)
  // says so, rather than leaving the position out (#1676).
  const coord = r.offEarth ? "off the Earth" : formatLatLon(r.lat, r.lon, r.cellStep);
  const value = composeProbeValue(r, UNITS, WHOLE);
  const grid = (r.gridI != null && r.gridJ != null)
    ? ' · grid ' + r.gridI + ',' + r.gridJ : '';
  // Two lines: the reading, and how it was obtained (#1973), which Rust
  // reports with the probe rather than the page working it out.
  const line = (cls: string, text: string) => {
    const span = document.createElement('span');
    span.className = cls;
    span.textContent = keepDot(text);
    return span;
  };
  el.replaceChildren(
    line('probe-value', (coord ? coord + ' · ' : '') + value + grid),
    line('probe-how', composeProbeProvenance(r.provenance)));
  offerLine(r);
}

// --- Line through the probed cell (#172) -----------------------------
// A slice panel only: a GRIB message has no axis to read along. The cell
// a probe resolved is remembered, so picking another axis re-reads the
// same cell rather than asking for a new click.
//
// The plot is drawn only while the Line plot box is ticked (#1037),
// which starts unticked: a click is usually meant to read a value, and
// with the box off it does only that, as in a GRIB panel. probedCell
// is the cell the readout on screen describes, kept while the box is
// off, so ticking it plots that cell without another click.
let lineCell: GridCell | null = null;
let probedCell: GridCell | null = null;
// The line on screen, so a resize can draw it again at the new width.
let lastLine: { line: LineResult | null; markIndex: number | null; emptyText: string; of: string } | null = null;
// What the plot asked for last is of: on a Compare map, the operation,
// as the status line names it (#1208), and nothing for one field.
let lineOf = '';

// The operation a request's compare rider names, as its menu entry
// reads, or '' for one field.
function compareOpLabel(rider: { compare?: { op: string; caption?: string } | null } | null) {
  // A difference with another map names that map too (#1070).
  if (rider && rider.compare && typeof rider.compare.caption === 'string') return rider.compare.caption;
  const op = rider && rider.compare ? rider.compare.op : '';
  const opEl = document.getElementById('compare-op');
  if (!op || !opEl) return '';
  const entry = Array.from(opEl.options).find((o) => o.value === op);
  return entry ? entry.text : '';
}

// Put the plot away. The readout's cell is kept, so the plot can come
// back for it; hideLine forgets that too, for a readout cleared.
function putLineAway() {
  lineCell = null;
  lastLine = null;
  const panel = document.getElementById('line-panel');
  if (panel) panel.hidden = true;
}

function hideLine() {
  putLineAway();
  probedCell = null;
}

// Whether a click draws the line through its cell: the box is ticked
// and the variable has an axis to plot along.
function lineOn() {
  const toggle = document.getElementById('line-toggle');
  const control = document.getElementById('line-control');
  return !!(toggle && toggle.checked && control && !control.hidden);
}

// Every axis with more than one step. A non-horizontal one first — a
// time series or a vertical profile, which is what the plot is for — but
// the horizontal axes too, where a line is a transect through the cell.
// They are the drawn slice's, since the cell plotted is a cell of the
// image on screen (#1145).
function lineAxes() {
  const spec = drawnSpec();
  if (!spec) return [];
  const v = sliceVariable(spec.variableIndex);
  if (!v) return [];
  const axes = v.dims
    .map((d, i) => ({ i: i, name: d.name, length: d.length }))
    .filter((d) => d.length > 1);
  const held = axes.filter((d) => d.i !== spec.yDim && d.i !== spec.xDim);
  const horizontal = axes.filter((d) => d.i === spec.yDim || d.i === spec.xDim);
  return held.concat(horizontal);
}

// Offer the slice's axes in the line plot's picker, keeping the one
// chosen. Filled when the slice is set up as well as on a click, so a
// panel written again shows the saved axis before anything is probed.
// Returns whether there is an axis to plot along.
//
// The Line plot box is hidden for a variable with no such axis, a
// single cell, and only there (#1037): plotting is the user's choice,
// not something a grid rules out, so it is not in the "Not available"
// line, and the box keeps its state for the next variable.
function fillLineAxes() {
  const axes = lineAxes();
  syncControls();
  const sel = document.getElementById('line-axis');
  if (!sel) return false;
  // The picker's label names what is plotted: the variable, through
  // the clicked point, across the axis chosen (#1037).
  const name = document.getElementById('line-variable');
  const spec = drawnSpec();
  const v = spec ? sliceVariable(spec.variableIndex) : null;
  if (name) name.textContent = v && v.name ? v.name : 'Values';
  const previous = sel.value !== '' ? sel.value : preferredLineAxis;
  sel.innerHTML = axes
    .map((d) => '<option value="' + d.i + '">' + escapeAttr(d.name) + '</option>')
    .join('');
  if (axes.some((d) => String(d.i) === previous)) sel.value = previous!;
  return axes.length > 0;
}

function offerLine(r: GridCell | ProbeResult) {
  probedCell = SLICE && r.gridI != null && r.gridJ != null ? { gridI: r.gridI, gridJ: r.gridJ } : null;
  // With the box off a click only reads the value (#1037), and a
  // zonal average on screen stays.
  if (!lineOn()) return;
  // A line replaces a zonal mean whether or not there is a cell to
  // plot (#1389).
  lineReplacesZonal();
  if (!probedCell) { hideLine(); return; }
  if (!fillLineAxes()) { hideLine(); return; }
  lineCell = probedCell;
  setAxisPickerHidden(false);
  requestLine();
}

// A ticked Line plot takes the plot from a zonal average: the Zonal
// average box unticks and its plot goes, as ticking Zonal average
// unticks Line plot (zonalReplacesLine). Each replaces the other, so
// the two boxes are never both ticked (#1234, #1389). The untick is
// outside the toolbar, so it saves itself (#1027). A Zonal average box
// hidden for this grid shows nothing, and keeps its value for the
// next field that takes it (#1036).
function lineReplacesZonal() {
  const toggle = document.getElementById('zonal-toggle');
  if (!toggle || !zonalOn()) return;
  toggle.checked = false;
  snapshotState();
  putLineAway();
}

// The cell, axis and field the latest line was asked for, and the ones the
// line on screen is of. A canceled answer keeps the line only when they are
// the same; a line through another cell, or along another axis, would sit
// under a readout it is not of (#2131).
let lineAskedFor: string | null = null;
let lineHeldFor: string | null = null;

function requestLine() {
  const sel = document.getElementById('line-axis');
  if (!lineCell || !sel || sel.value === '') return;
  // On a Compare map, the line through the map drawn (#1208).
  const rider = drawnCompareRequest();
  lineOf = compareOpLabel(rider);
  lineAskedFor = JSON.stringify([drawnSpec(), lineCell.gridI, lineCell.gridJ, sel.value, rider]);
  vscode.postMessage(Object.assign({
    type: 'lineRequest',
    seq: channels.line.ask(),
    alongDim: Number(sel.value),
    gridI: lineCell.gridI,
    gridJ: lineCell.gridJ,
    // The slice the probed cell is a cell of (#1145).
    slice: drawnSpec(),
  }, rider));
}

{
  const toggle = document.getElementById('line-toggle');
  if (toggle) toggle.addEventListener('change', () => {
    // Outside the toolbar, so it snapshots for itself (#1027).
    snapshotState();
    if (toggle.checked) {
      // The cell the readout describes, if any, is plotted at once.
      if (probedCell) offerLine(probedCell);
      else lineReplacesZonal();
    } else if (lineCell) {
      // The cell's line goes, but not a zonal average.
      putLineAway();
    }
  });
}

{
  const sel = document.getElementById('line-axis');
  if (sel) sel.addEventListener('change', () => {
    preferredLineAxis = sel.value;
    // The line plot sits outside the toolbar, whose listener snapshots
    // every other control.
    snapshotState();
    requestLine();
  });
}

const SVG_NS = 'http://www.w3.org/2000/svg';
function svgEl(tag: string, attrs: Record<string, string | number>) {
  const el = document.createElementNS(SVG_NS, tag) as SVGGraphicsElement;
  for (const k in attrs) el.setAttribute(k, String(attrs[k]));
  return el;
}

function setAxisPickerHidden(hidden: boolean) {
  const label = document.getElementById('line-axis-label');
  if (label) label.hidden = hidden;
}

function handleLineResult(msg: LineResultReply) {
  if (!channels.line.accept(msg)) return;
  if (!lineCell) return;
  // Canceled (#1060): not a cell with no line. The line on screen stays
  // when it is the one asked for; one through another cell or along
  // another axis goes, and the readout's cell stays for the next ask.
  if (msg.canceled) {
    if (lastLine && lineHeldFor !== lineAskedFor) {
      lastLine = null;
      const panel = document.getElementById('line-panel');
      if (panel) panel.hidden = true;
    }
    return;
  }
  const alongDim = Number(document.getElementById('line-axis')!.value);
  const spec = drawnSpec();
  // Where the cell sits along the axis plotted: the index held on a
  // held axis, and the cell's own row or column along one of the
  // image's axes, a transect through it (#1386).
  let here: number | null = null;
  if (spec) {
    if (alongDim === spec.yDim) here = lineCell.gridJ;
    else if (alongDim === spec.xDim) here = lineCell.gridI;
    else here = spec.sliceIndices[alongDim];
  }
  // The plot is a cell's line now, not a zonal average of any field.
  zonalHeldFor = null;
  drawLine(msg.result, here, 'No line through this cell.', lineOf);
  lineHeldFor = lineAskedFor;
}

// --- Zonal average (#240) --------------------------------------------
// Each row's mean over longitude, drawn with the same plot as a cell's
// line. It describes the whole field, so it has no cell and no axis to
// pick, and a re-render asks for it again rather than clearing it.
// Only for a field whose rows are circles of latitude (#945): on any
// other the toggle is hidden, with the reason in the "Not available"
// line (#1036), and keeps its state for the next field that takes it.
function zonalOn() {
  const toggle = document.getElementById('zonal-toggle');
  return fieldSupports.zonalMean === true && !!(toggle && toggle.checked);
}

// The field the latest zonal average was asked of, and the one the plot
// on screen is of. A canceled answer keeps the plot only when they are
// the same field; another step's average would sit beside a map it is
// not of (#2131).
let zonalAskedFor: string | null = null;
let zonalHeldFor: string | null = null;
function zonalKey(): string {
  return JSON.stringify([drawnSliceFields(), SLICE || !lastPayload ? null : lastPayload.messageIndex, drawnCompareRequest()]);
}

function requestZonal() {
  if (awaitingPick) return;
  // Of the field on screen (#1145), a Compare map's combined field
  // included (#1208).
  const rider = drawnCompareRequest();
  lineOf = compareOpLabel(rider);
  zonalAskedFor = zonalKey();
  vscode.postMessage(Object.assign({ type: 'zonalRequest', seq: channels.line.ask() }, drawnSliceFields(), rider));
}

{
  const toggle = document.getElementById('zonal-toggle');
  if (toggle) toggle.addEventListener('change', () => {
    // Outside the toolbar, so it snapshots for itself (#1027).
    snapshotState();
    if (zonalOn()) {
      zonalReplacesLine();
      requestZonal();
    } else {
      putLineAway();
    }
  });
}

// The zonal average takes the plot from a cell's line, so the Line plot
// box unticks, as a click's line unticks Zonal average (offerLine): each
// replaces the other (#1234). The untick is outside the toolbar, so it
// saves itself (#1027). A Line plot box hidden for this variable keeps
// its tick, as a hidden Zonal average box does (#1036). The line need
// not be on screen: a step clears it and leaves the box ticked (#1389).
function zonalReplacesLine() {
  const toggle = document.getElementById('line-toggle')!;
  if (lineOn()) {
    toggle.checked = false;
    snapshotState();
  }
  lineCell = null;
  setAxisPickerHidden(true);
}

function handleZonalResult(msg: ZonalResultReply) {
  if (!channels.line.accept(msg)) return;
  if (!zonalOn()) return;
  // Canceled (#1060): the plot on screen stays, when it is of the field
  // asked for. One of another field goes (#2131).
  if (msg.canceled) {
    if (lastLine && zonalHeldFor !== zonalAskedFor) putLineAway();
    return;
  }
  setAxisPickerHidden(true);
  // A refusal says why — a rotated or projected grid has no latitude
  // circles to average along — rather than leaving an empty plot.
  const reason = msg.error ? 'No zonal average: ' + msg.error : 'No zonal average for this field.';
  drawLine(msg.result, null, reason, lineOf);
  zonalHeldFor = zonalAskedFor;
}

// Draw one line into the panel: a cell's profile or a field's zonal mean.
// markIndex is the point to rule a dashed line through — where the
// slice on screen sits — or null for none. The last argument names
// the operation of a Compare map's line, which the caption leads with.
function drawLine(line: LineResult|null, markIndex: number | null, emptyText: string, of: string) {
  const panel = document.getElementById('line-panel');
  const svg = document.getElementById('line-plot');
  const caption = document.getElementById('line-caption');
  if (!panel || !svg || !caption) return;
  panel.hidden = false;
  while (svg.firstChild) svg.removeChild(svg.firstChild);
  // Kept before anything is drawn, the empty answer included, so a resize
  // redraws what is on screen rather than the line before it.
  lastLine = { line: line, markIndex: markIndex, emptyText: emptyText, of: of };
  const lead = of ? of + ' · ' : '';
  // The size this plot is drawn for, as the rails record theirs, once
  // its class (a profile is taller) has settled that size.
  const fit = () => { svg.dataset.fitted = sizeKey(svg.getBoundingClientRect()); };
  if (!line) { svg.classList.remove('profile'); fit(); caption.textContent = keepDot(emptyText); return; }

  const n = line.values.length;
  // Position each point by its coordinate when the axis has every one,
  // and by its index otherwise, rather than invent a value across a gap.
  const indices = line.values.map((_: number, i: number) => i);
  const hasCoordinates = !!(line.coordinates && line.coordinates.length === n);
  // An axis with gaps keeps its points at their indices, since a gap has
  // no position to plot at, and is labeled at the values it has, as a
  // cross-section's rail labels it (#2559). A vertical one is the
  // exception, drawn as a profile below (#2616).
  const withGaps = !hasCoordinates && line.coordinatesWithGaps;
  const gaps = withGaps && withGaps.values.length === n ? gappedAxis(withGaps) : null;
  // A vertical axis (CF §4.3) is drawn as a profile: the coordinate up
  // the page and the value across it, the way up its positive attribute says
  // (#1043). A pressure is spaced by its logarithm, so the upper
  // levels are not squeezed into the top of the plot.
  const vertical = hasCoordinates ? line.coordinateVertical || null : (gaps && gaps.vertical) || null;
  // A profile places each point by its coordinate. Along a vertical axis
  // with gaps (#2616) the coordinates it has place their points and set
  // the order up the page; a point with none has no place, so it is left
  // out, the line broken there as at missing data, and the caption says
  // how many were.
  const gappedProfile = !!(vertical && gaps);
  const xs = hasCoordinates ? line.coordinates! : gappedProfile ? gaps!.coordinates : indices;
  const placed = (i: number) => Number.isFinite(xs[i]);
  const placedXs = xs.filter((x: number) => Number.isFinite(x));
  const unplaced = n - placedXs.length;
  const withData = [];
  for (let i = 0; i < n; i++) {
    if (line.mask[i] === 1 && Number.isFinite(line.values[i])) withData.push(i);
  }
  const present = withData.filter(placed);
  const lineUnits = displayUnits(line.units);
  const units = lineUnits ? ' ' + lineUnits : '';
  const alongUnits = displayUnits(gaps ? gaps.units : line.coordinateUnits);
  const along = line.dimension + (alongUnits ? ' (' + alongUnits + ')' : '');
  const unplacedNote = unplaced
    ? ' · ' + counted(unplaced, 'point') + ' with no ' + line.dimension + ' value ' +
      (unplaced === 1 ? 'is' : 'are') + ' not drawn'
    : '';
  svg.classList.toggle('profile', !!vertical);
  fit();
  if (!present.length) {
    caption.textContent = keepDot(lead + (line.variable || 'Values') + ' across ' + along + ': ' +
      (withData.length ? 'no data where ' + line.dimension + ' has a value' : 'no data at this cell') +
      unplacedNote + '.');
    return;
  }

  const width = svg.clientWidth || 400;
  const height = svg.clientHeight || 160;
  svg.setAttribute('viewBox', '0 0 ' + width + ' ' + height);
  const logScale = !!(vertical && vertical.logPressure && placedXs.every((x: number) => x > 0));
  const scaled = (x: number) => (logScale ? Math.log(x) : x);
  let cmin = Math.min.apply(null, placedXs.map(scaled)), cmax = Math.max.apply(null, placedXs.map(scaled));
  // A value at a point that is not drawn sets neither the scale nor the
  // range the caption states (#2616).
  let vmin = line.min!, vmax = line.max!;
  if (unplaced > 0 || !(Number.isFinite(vmin) && Number.isFinite(vmax))) {
    vmin = Math.min.apply(null, present.map((i) => line.values[i]));
    vmax = Math.max.apply(null, present.map((i) => line.values[i]));
  }
  // The range the caption states, before any padding below.
  const range = composeLineRange(Number(vmin), Number(vmax));
  // A flat line or a single point still needs a span to draw into.
  if (cmax === cmin) { cmin -= 0.5; cmax += 0.5; }
  if (vmax === vmin) { vmin -= 0.5; vmax += 0.5; }

  // The ticks: round numbers on the value axis, and on the other,
  // round coordinates where it is a run of numbers (#1229) and round
  // dates on a time (#1392), read the way the cross-section's ticks
  // are; a pressure's levels and an axis's indices tick at points of
  // the line instead.
  // Measured before the plot area is fixed, so the left margin fits
  // the widest label down the side. A time with no date at an end
  // reads as numbers end to end, as its round ticks do (#1593).
  const datedLine = hasCoordinates &&
    datedAxis({
      coordinates: xs,
      units: line.coordinateUnits,
      calendar: line.coordinateCalendar,
      notDated: line.coordinateNotDated,
    });
  const labelUnits = datedLine ? line.coordinateUnits : null;
  const coordinateLabel = (x: number, decimals: number) => (hasCoordinates
    ? formatAxisValue(x, labelUnits, decimals, line.coordinateCalendar)
    : String(x));
  const measured = new Map();
  const measure = (text: string) => {
    if (measured.has(text)) return measured.get(text);
    const t = svgEl('text', { class: 'axis-label', x: 0, y: 0 });
    t.textContent = text;
    svg.appendChild(t);
    const box = t.getBBox();
    svg.removeChild(t);
    const size = { w: box.width, h: box.height || 10 };
    measured.set(text, size);
    return size;
  };
  // Each to the step's decimals, so ticks closer than a reading's
  // figures read apart and as themselves (#1459).
  const valueAt = niceTicks(Number(vmin), Number(vmax), 5);
  const valueDecimals = axisDecimals(valueAt, null, null);
  const valueTicks = valueAt.map((v) => ({ at: v, text: formatAxisValue(v, null, valueDecimals, null) }));
  // As many coordinate ticks as fit with room between them; the
  // layout below drops any that still overlap.
  const extent = vertical ? height : width - 40;
  const roomFor = (sizes: { w: number; h: number }[]) => (vertical
    ? Math.max(...sizes.map((s) => s.h)) + 6
    : Math.max(...sizes.map((s) => s.w)) + 24);
  // A profile with gaps takes round ticks from the coordinates it has,
  // as the same axis with every one does.
  const coordinateAxis = hasCoordinates
    ? {
      coordinates: xs,
      units: line.coordinateUnits,
      calendar: line.coordinateCalendar,
      notDated: line.coordinateNotDated,
      vertical: vertical,
    }
    : gappedProfile
      ? { coordinates: placedXs, units: gaps!.units, calendar: gaps!.calendar, notDated: gaps!.notDated, vertical: vertical }
      : null;
  // Round coordinates: the most whose labels fit between their
  // neighbors, judged by the closest two, since months are not all
  // one length. Failing that, the fewest there are.
  let candidates = null;
  let fewest = null;
  for (let want = 12; want >= 2 && candidates === null; want--) {
    const nice = coordinateTicks(coordinateAxis, want);
    if (!nice) break;
    const step = Math.min(...nice.slice(1).map((t, k) => Math.abs(t.value - nice[k].value)));
    if ((extent * step) / (cmax - cmin) >= roomFor(nice.map((t) => measure(t.text)))) candidates = nice;
    fewest = nice;
  }
  candidates = candidates || fewest;
  if (candidates) {
    candidates = candidates.map((t) => ({ at: t.value, text: t.text }));
  } else if (gaps) {
    // The points it has, as many as fit judged by the two at its ends,
    // each at its index (railTicks), or on a profile at its value: a gap
    // is not labeled.
    const room = roomFor(railTicks(gaps, n, 2).map((t) => measure(t.text)));
    candidates = railTicks(gaps, n, Math.max(2, Math.floor(extent / room)))
      .map((t) => ({ at: gappedProfile ? scaled(xs[t.index]) : t.index, text: t.text }));
  } else {
    // Points of the line, judged by the end labels, each to the
    // decimals that keep it apart from the others labeled (#1459);
    // the end labels are measured to the most any choice can need.
    const widest = hasCoordinates ? axisDecimals(xs, labelUnits, line.coordinateCalendar) : 0;
    const room = roomFor([measure(coordinateLabel(xs[0], widest)), measure(coordinateLabel(xs[n - 1], widest))]);
    const picked = axisTickIndices(n, Math.max(2, Math.floor(extent / room)));
    const decimals = !hasCoordinates ? 0
      : datedLine ? widest
      : axisDecimals(picked.map((i) => xs[i]), null, null);
    candidates = picked.map((i) => ({ at: scaled(xs[i]), text: coordinateLabel(xs[i], decimals) }));
  }
  const yTicks = (vertical ? candidates : valueTicks).map((t) => Object.assign(t, measure(t.text)));
  const xTicks = (vertical ? valueTicks : candidates).map((t) => Object.assign(t, measure(t.text)));
  const labelH = Math.max(10, ...yTicks.concat(xTicks).map((t) => t.h));
  const pad = {
    l: Math.ceil(Math.max(0, ...yTicks.map((t) => t.w))) + 9,
    r: 10,
    t: Math.ceil(labelH / 2) + 4,
    b: Math.ceil(labelH) + 8,
  };
  const plotW = Math.max(1, width - pad.l - pad.r);
  const plotH = Math.max(1, height - pad.t - pad.b);
  const bottom = pad.t + plotH;
  // Each axis maps its value to a fraction of the plot, 0 at the left
  // or the bottom. A down axis runs the other way up the page.
  const coordinateFraction = (x: number) => (scaled(x) - cmin) / (cmax - cmin);
  const valueFraction = (v: number) => (v - vmin) / (vmax - vmin);
  // A Z axis nothing orients is drawn the way a plot's own y axis runs.
  const up = !vertical || vertical.positive !== 'down';
  const toY = (f: number) => bottom - f * plotH;
  const toX = (f: number) => pad.l + f * plotW;
  const point = (i: number) => vertical
    ? { x: toX(valueFraction(line.values[i])), y: toY(up ? coordinateFraction(xs[i]) : 1 - coordinateFraction(xs[i])) }
    : { x: toX(coordinateFraction(xs[i])), y: toY(valueFraction(line.values[i])) };
  // A tick's position along its own axis, from the value it labels.
  const xTickAt = (t: { at: number; }) => toX(vertical ? (t.at - vmin) / (vmax - vmin) : (t.at - cmin) / (cmax - cmin));
  const yTickAt = (t: { at: number; }) => {
    const f = vertical ? (t.at - cmin) / (cmax - cmin) : (t.at - vmin) / (vmax - vmin);
    return toY(vertical && !up ? 1 - f : f);
  };

  // The two axis lines, then each axis's ticks and labels, fitted so
  // that none overlaps another or leaves its side of the plot.
  svg.appendChild(svgEl('path', {
    class: 'axis', d: 'M ' + pad.l + ' ' + pad.t + ' V ' + bottom + ' H ' + (pad.l + plotW),
  }));
  const yStarts = layoutAxisLabels(yTicks.map((t) => ({ center: yTickAt(t), size: t.h })), 0, bottom + labelH / 2, 2);
  yTicks.forEach((t, k) => {
    if (yStarts[k] === null) return;
    const y = yTickAt(t);
    svg.appendChild(svgEl('line', { class: 'axis', x1: pad.l - 4, x2: pad.l, y1: y, y2: y }));
    const label = svgEl('text', {
      class: 'axis-label tick-label', 'data-axis': 'y', 'text-anchor': 'end',
      'dominant-baseline': 'central', x: pad.l - 6, y: (yStarts[k] + t.h / 2).toFixed(1),
    });
    label.textContent = t.text;
    svg.appendChild(label);
  });
  const xStarts = layoutAxisLabels(xTicks.map((t) => ({ center: xTickAt(t), size: t.w })), pad.l, width - 2, 8);
  xTicks.forEach((t, k) => {
    if (xStarts[k] === null) return;
    const x = xTickAt(t);
    svg.appendChild(svgEl('line', { class: 'axis', x1: x, x2: x, y1: bottom, y2: bottom + 4 }));
    const label = svgEl('text', {
      class: 'axis-label tick-label', 'data-axis': 'x', 'text-anchor': 'start',
      'dominant-baseline': 'hanging', x: xStarts[k].toFixed(1), y: bottom + 6,
    });
    label.textContent = t.text;
    svg.appendChild(label);
  });

  // The slice on screen, marked where it sits along this axis: across
  // a profile, upright on any other line.
  // A slice at a point with no place on a profile has nowhere to be marked.
  const here = markIndex;
  if (here != null && here < n && placed(here)) {
    if (vertical) {
      const y = point(here).y;
      svg.appendChild(svgEl('line', { class: 'rule', x1: pad.l, x2: pad.l + plotW, y1: y, y2: y }));
    } else {
      const x = toX(coordinateFraction(xs[here]));
      svg.appendChild(svgEl('line', { class: 'rule', x1: x, x2: x, y1: pad.t, y2: bottom }));
    }
  }

  // Broken at a masked point: a gap in the data is a gap in the line,
  // not a straight stroke drawn across it.
  let d = '';
  let open = false;
  for (let i = 0; i < n; i++) {
    if (line.mask[i] !== 1 || !Number.isFinite(line.values[i]) || !placed(i)) { open = false; continue; }
    const p = point(i);
    d += (open ? ' L ' : ' M ') + p.x.toFixed(1) + ' ' + p.y.toFixed(1);
    open = true;
  }
  svg.appendChild(svgEl('path', {
    class: 'trace', d: d.trim(), fill: 'none', stroke: 'currentColor', 'stroke-width': 1.5,
    'vector-effect': 'non-scaling-stroke',
  }));
  // Points too, when there are few enough to see: a two-step axis is
  // otherwise a bare segment with no sign of where the samples are.
  if (present.length <= 60) {
    present.forEach((i) => {
      const p = point(i);
      svg.appendChild(svgEl('circle', {
        cx: p.x.toFixed(1), cy: p.y.toFixed(1), r: 2.5, fill: 'currentColor', 'data-index': i,
      }));
    });
  }

  // A line with no name (#775) is captioned as values, not as nothing.
  // The range is written with "to" and a true minus (#1037), and
  // "across" as the axis picker's label has it.
  caption.textContent = keepDot(lead + (line.variable || 'Values') + ' across ' + along + ' · ' +
    range + units +
    ' · ' + present.length + ' of ' + counted(n, 'point') + unplacedNote);
}

// Stroke the projected runs onto the overlay canvas. The overlay's
// backing store is sized to the image's *displayed* pixels (× DPR) so
// lines stay crisp instead of inheriting the image's pixelated upscale;
// raster-space coordinates from Rust are scaled to that size here.
// The first argument is ignored (a resize event lands there).
// `into` ({ ctx, width, height }) draws the layers, and no key, onto
// that canvas context at the PNG's own size instead (#1366): an export
// scales the panel-sized overlay down onto a small raster, where a
// hairline becomes a faint blend. Line weights there are the panel's
// CSS weights carried over to the PNG, floored at EXPORT_MIN_STROKE so
// a stroke covers a whole pixel somewhere along its length.
function drawOverlay(_event?: unknown, into?: { ctx: CanvasRenderingContext2D; width: number; height: number }) {
  const o = document.getElementById('overlay');
  const ctx = into ? into.ctx : o && o.getContext('2d');
  if (!o || !ctx || !lastPayload) {
    // Nothing is drawn, so no key, and nothing to say about one.
    const keyNote = document.getElementById('vector-key-note');
    if (keyNote) keyNote.textContent = '';
    return;
  }
  const screenDpr = window.devicePixelRatio || 1;
  // Size the backing store to the overlay's *content* box (the canvas
  // bitmap fills the content box, inside its border) so a raster pixel
  // maps exactly onto the same spot as the image's content box — no
  // ~1px border offset. clientWidth/Height exclude the border.
  if (!into) {
    o.width = Math.max(1, Math.round(o.clientWidth * screenDpr));
    o.height = Math.max(1, Math.round(o.clientHeight * screenDpr));
  }
  const cw0 = into ? into.width : o.width;
  const ch0 = into ? into.height : o.height;
  ctx.clearRect(0, 0, cw0, ch0);
  if (!lastPayload.width) return;
  const sx = cw0 / lastPayload.width;
  const sy = ch0 / lastPayload.height;
  // A CSS line weight in this canvas's pixels.
  const px = (w: number) => into
    ? Math.max(EXPORT_MIN_STROKE, o.clientWidth > 0 ? w * into.width / o.clientWidth : w)
    : w * screenDpr;
  // Stroke one run set (flat xy + per-run vertex counts) as a path.
  const strokeRuns = (xy: ArrayLike<number>, segs: ArrayLike<number>) => {
    ctx.beginPath();
    let p = 0;
    for (let s = 0; s < segs.length; s++) {
      const n = segs[s];
      for (let v = 0; v < n; v++) {
        const x = xy[p++] * sx;
        const y = xy[p++] * sy;
        if (v === 0) ctx.moveTo(x, y); else ctx.lineTo(x, y);
      }
    }
    ctx.stroke();
  };
  // Arrows sit with the contours, under the geographic overlays.
  if (lastVectors && lastVectors.xy && vectorsEnabled()) {
    const color = (document.getElementById('color-vectors') || {}).value
      || themedForeground();
    const vw = Number((document.getElementById('width-vectors') || {} as { value?: string }).value);
    ctx.save();
    ctx.strokeStyle = color;
    ctx.lineWidth = px(Number.isFinite(vw) && vw > 0 ? vw : 1);
    ctx.lineJoin = 'round';
    strokeRuns(lastVectors.xy || [], lastVectors.segLengths || []);
    ctx.restore();
  }
  // Contours sit under the geographic overlays so a coastline reads on
  // top of them.
  if (lastContour && lastContour.xy && contoursEnabled()) {
    const color = (document.getElementById('color-contours') || {}).value
      || themedForeground();
    const cw = Number((document.getElementById('width-contours') || {}).value);
    ctx.save();
    ctx.globalAlpha = 0.9;
    ctx.strokeStyle = color;
    ctx.lineWidth = px(Number.isFinite(cw) && cw > 0 ? cw : 0.8);
    strokeRuns(lastContour.xy || [], lastContour.segLengths || []);
    ctx.restore();
  }
  if (lastOverlay && lastOverlay.layers && overlaysOffered()) {
    const styles = overlayStrokeStyles();
    // Only the layers ticked now. A layer unticked while the others are
    // asked for again stays in lastOverlay until they land, and for good
    // when that request is canceled (#2131); it is not drawn meanwhile,
    // as the arrows and contours are not once unticked.
    const on = overlayState();
    for (const layer of lastOverlay.layers) {
      const known = OVERLAY_LAYERS.find((l) => l.id === layer.name);
      if (known && !on[known.flag]) continue;
      // The provider labels each run with the layer id the styles key
      // on; an unknown label falls back to the coastline's style rather
      // than going unstroked.
      const style = styles[layer.name] || styles.coastline;
      ctx.save();
      ctx.globalAlpha = style.alpha || 1;
      ctx.strokeStyle = style.color;
      ctx.lineWidth = px(style.width);
      // Tolerate either typed arrays or plain arrays from the serializer.
      strokeRuns(layer.xy || [], layer.segLengths || []);
      ctx.restore();
    }
  }
  // The arrow key goes on top of every layer, so nothing hides it. An
  // export leaves it off and draws its own at the PNG's resolution.
  if (into) return;
  drawVectorKey(ctx, sx, sy, screenDpr);
}

// The arrow key (#1046): one full-length arrow, in the arrows' color
// and weight, labeled with the speed it stands for, in the map's
// lower-left corner. Its length is not worked out here: Rust draws
// every arrow at one on-screen length per speed and reports a
// full-speed arrow's (`referenceLength`, in raster pixels), and it is
// scaled onto the canvas by the same `sx` the arrows are, so a change
// of spacing, zoom or projection moves both together.
function drawVectorKey(ctx: CanvasRenderingContext2D, sx: number, sy: number, dpr: number) {
  const o = ctx.canvas;
  delete o.dataset.vectorKey;
  const note = document.getElementById('vector-key-note');
  // A map drawn stretched has no one scale for an arrow's length (#1251):
  // the arrows are laid out in square raster pixels, so the key, scaled
  // by sx, is wrong for every arrow not along x. Not drawn, and said so.
  // An image setDisplayAspect held is stretched by definition, however
  // small the measured skew (#1321). One that was not held is judged
  // by the measured ratio, and a canvas not laid out yet has none.
  // Rounding the overlay's two sides to whole pixels can skew the ratio
  // by about one pixel over the shorter side, so that much is allowed.
  const rounding = 2 / Math.max(1, Math.min(o.width, o.height));
  const stretched = displayHeld
    || (o.clientWidth > 0 && Math.abs(sx / sy - 1) > 0.05 + rounding);
  if (lastVectors && vectorsEnabled() && stretched) {
    if (note) note.textContent = VECTOR_KEY_STRETCHED;
    reserveVectorRow();
    return;
  }
  const vw = Number((document.getElementById('width-vectors') || {} as { value?: string }).value);
  const drawn = paintVectorKey(ctx, [0, 0, o.width, o.height], sx,
    (Number.isFinite(vw) && vw > 0 ? vw : 1) * dpr, dpr);
  // A map too small for the key says so, rather than showing none
  // without a word (#1168). A canvas not laid out yet has no size to
  // be too small for, and is drawn again once it has one (the resize
  // observer below redraws the overlay when its size moves, #1178).
  if (note) {
    note.textContent = drawn && drawn.leftOff && o.clientWidth > 0 ? VECTOR_KEY_LEFT_OFF : '';
    if (note.textContent) reserveVectorRow();
  }
  // What was drawn, in canvas pixels, for a test to measure against.
  if (drawn && !drawn.leftOff) o.dataset.vectorKey = JSON.stringify(drawn);
}

// Paint the arrow key into the map at `region` ([x, y, width, height]
// of `ctx`), where one raster pixel is `scale` pixels, with the shaft
// `lineWidth` wide and the label and spacing sized in units of `unit`
// pixels: a CSS pixel on screen, a PNG pixel in an export. Returns what
// it drew, `{ leftOff: true }` when the key does not fit the region,
// or null when there is no key to draw.
function paintVectorKey(ctx: CanvasRenderingContext2D, region: number[], scale: number, lineWidth: number, unit: number) {
  if (!lastVectors || !vectorsEnabled()) return null;
  // No arrow drawn, so no scale: Rust reports neither a speed nor a
  // length, and the map draws no key.
  if (lastVectors.referenceSpeed == null || lastVectors.referenceLength == null) return null;
  const full = Number(lastVectors.referenceLength);
  const speed = Number(lastVectors.referenceSpeed);
  if (!Number.isFinite(speed) || !Number.isFinite(full) || full <= 0) return null;
  const [rx, ry, rw, rh] = region;
  const color = (document.getElementById('color-vectors') || {}).value
    || themedForeground();
  const pad = 6 * unit;
  const inset = 8 * unit;
  const fontPx = 11 * unit;
  ctx.save();
  ctx.font = fontPx + 'px sans-serif';
  // The head is the one Rust gives each arrow: barbs a third of the
  // shaft long (HEAD_FRACTION), turned 155° from it (HEAD_ANGLE_DEG).
  const turn = 155 * Math.PI / 180;
  // Always a full-length arrow, so the label is the reference speed the
  // Vectors row gives. Rust holds a full-length arrow to a quarter of
  // the map's shorter side (#1168), so it fits beside its label on any
  // map but a very small one, which has no key and says so rather
  // than run the key off its edge.
  const label = composeVectorScale(speed, vectorUnits());
  const length = full * scale;
  const barb = 0.32 * length;
  const textW = ctx.measureText(label).width;
  const headH = barb * Math.sin(turn);
  const boxW = pad + length + pad + textW + pad;
  const boxH = Math.max(fontPx, 2 * headH + lineWidth) + 2 * pad;
  if (boxW > rw - 2 * inset || boxH > rh - 2 * inset) {
    ctx.restore();
    return { leftOff: true };
  }
  const boxX = rx + inset;
  const boxY = ry + rh - inset - boxH;
  // A backing in the editor's own background, so the key reads over
  // any field, and the default arrow color (the foreground) on it.
  ctx.globalAlpha = 0.8;
  ctx.fillStyle = themedBackground();
  ctx.fillRect(boxX, boxY, boxW, boxH);
  ctx.globalAlpha = 1;
  const tail = boxX + pad;
  const tip = tail + length;
  const y = boxY + boxH / 2;
  ctx.strokeStyle = color;
  ctx.lineWidth = lineWidth;
  ctx.lineJoin = 'round';
  // Tail, tip, one barb, back to the tip, the other: the arrows' stroke.
  ctx.beginPath();
  ctx.moveTo(tail, y);
  ctx.lineTo(tip, y);
  ctx.lineTo(tip + barb * Math.cos(turn), y - barb * Math.sin(turn));
  ctx.lineTo(tip, y);
  ctx.lineTo(tip + barb * Math.cos(turn), y + barb * Math.sin(turn));
  ctx.stroke();
  const labelColor = themedForeground();
  ctx.fillStyle = labelColor;
  ctx.textBaseline = 'middle';
  ctx.textAlign = 'left';
  ctx.fillText(label, tip + pad, y);
  ctx.restore();
  return {
    tail: tail, tip: tip, y: y, length: length, lineWidth: lineWidth,
    color: color, label: label, labelColor: labelColor, fontPx: fontPx,
    box: [boxX, boxY, boxW, boxH], region: [rx, ry, rw, rh],
  };
}

// Until the user chooses a colormap the picker shows the one the map was
// drawn in (#1972): a difference's or a direction's own, or the
// registry's first. The note says why, beside the picker.
function followDefaultPalette(msg: GridReadyMessage) {
  if (colormapChosen) return;
  const picker = document.getElementById('picker-colormap') as HTMLSelectElement | null;
  const drawn = msg.options && typeof msg.options.colormap === 'string'
    ? msg.options.colormap
    : (COLORMAPS[0] || {} as { name?: string }).name;
  if (picker && drawn && picker.value !== drawn) {
    picker.value = drawn;
    syncColorbar();
  }
  showPaletteNote(msg.paletteNote ?? null);
}

// The note beside the colormap picker: "Balance (diverging, centered on
// 0: difference)". Empty and hidden when the colors are the user's.
function showPaletteNote(note: string | null) {
  const el = document.getElementById('palette-note');
  if (!el) return;
  const name = (document.getElementById('picker-colormap') || {} as { value?: string }).value;
  const entry = COLORMAPS.find((c) => c.name === name);
  el.textContent = note && entry ? entry.label + ' (' + note + ')' : '';
  el.hidden = !el.textContent;
  // The bar's caption says it too (#1064).
  paletteNoteShown = el.textContent ? note : null;
  fitColorbar();
}

// Repaint the color bar in the selected colormap. The stops come from
// the Rust registry — the same lookup table that paints the grid — so
// the bar can't drift from the image the way a hardcoded CSS gradient
// could (and did).
function syncColorbar() {
  if (!COLORMAPS.length) return;
  fitColorbar();
}

// Export the current render as a PNG (#243): composite the raster and
// overlay canvases at the raster's native resolution, then draw the
// colorbar and title/subtitle beside/above it, and hand the data URL to
// the host to save. The map is pixel-exact (canvas drawImage); the
// colorbar and title are redrawn (their on-screen form is DOM/CSS).
// The arrow key the last export drew, in PNG pixels, for a test.
let exportedKey: ReturnType<typeof paintVectorKey> = null;
// Whether the last export's map was too small for the key (#1168),
// which the export's result line then says.
let exportKeyLeftOff = false;
// Clicking Export PNG takes focus from a range field, whose blur or
// change asks for a render just before the click runs. The picture on
// screen is then the one from before the edit, so the export waits for
// the answer to the last request and applies its checks to that
// (#1374). Copy View and Save View wait the same way (#2168): pressed
// during a recolor, they describe the picture once it is drawn, and
// refuse if that render fails or a cancel leaves an older picture
// (pictureNotAskedFor). The wait is bounded: a
// render that is never answered ends it with a line saying so. The
// timers live in the page, which goes with the panel.
const EXPORT_WAIT_MS = 15000;
type PictureUse = 'exportPng' | 'copyImage' | 'copyView' | 'saveView';
// Each use waiting for the picture, with its timer, in the order pressed.
const pictureWaits = new Map<PictureUse, ReturnType<typeof setTimeout>>();
// What each use is called in the export line: the format a pick comes
// before, the wait, and the start of a refusal.
const PICTURE_USES: Record<PictureUse, { format: string; doing: string; refused: string }> = {
  exportPng: { format: 'a PNG', doing: 'exporting a PNG', refused: 'Export failed: ' },
  copyImage: { format: 'an image', doing: 'copying the image', refused: 'Image not copied: ' },
  copyView: { format: 'a view', doing: 'copying the view', refused: 'View not copied: ' },
  saveView: { format: 'a view', doing: 'saving the view', refused: 'View not saved: ' },
};
// A render that moved the scene (projection, slice, bounds, grid) asks
// for its coastlines, contours and arrows only after its picture
// arrives, so the picture is not what the PNG shows until they have
// answered too (#1379). A layer that is off asks nothing, and one that
// fails answers with an error, so neither holds the export
// (channels.drawing).
//
// While the picture or its lines are being drawn, the busy line says so
// and offers Cancel (#1060). The drawing runs off the extension host's
// thread, so the page and every other extension stay responsive, and
// Cancel ends it. Shown a moment after a request goes out (CSS), so a
// quick answer does not flash it.
function syncBusy() {
  const busy = document.getElementById('busy');
  if (!busy) return;
  const drawing = channels.render.pending();
  const on = drawing || channels.linesPending();
  const was = !busy.hidden;
  busy.hidden = !on;
  // The line comes or goes: a Cancel pressed for the last one is over.
  if (on !== was) canceling = false;
  const text = document.getElementById('busy-text');
  // Pressed, Cancel is disabled and the focus leaves it, so the line,
  // a status, says what is happening (#1058).
  if (text) text.textContent = canceling ? 'Canceling…' : drawing ? 'Drawing…' : 'Drawing lines…';
  // Left disabled once pressed, until the line goes.
  const cancel = document.getElementById('cancel-work');
  if (cancel && on !== was) {
    cancel.disabled = !on;
    showReason(cancel, null);
  }
}
function cancelWork() {
  // Each request in flight is answered as canceled, which ends the wait.
  vscode.postMessage({ type: 'cancel' });
  const cancel = document.getElementById('cancel-work');
  if (cancel) {
    cancel.disabled = true;
    // Disabled while the line is up, so it says why (#1058).
    showReason(cancel, CANCELING_REASON);
  }
  canceling = true;
  const text = document.getElementById('busy-text');
  if (text) text.textContent = 'Canceling…';
}
// Every use that waited goes ahead once the last request is answered,
// and checks the picture then.
function exportAnswered() {
  if (pictureWaits.size === 0 || channels.drawing()) return;
  const uses = [...pictureWaits.keys()];
  for (const timer of pictureWaits.values()) clearTimeout(timer);
  pictureWaits.clear();
  for (const use of uses) {
    if (use === 'exportPng' || use === 'copyImage') exportPng(pictureBackgrounds.get(use) || 'theme', use);
    else sendView(use);
  }
}
// Whether `use` may go ahead on the picture on screen. When it may not,
// the export line says why, or that it waits for the picture being
// drawn. Export PNG, Copy View and Save View make the same checks, so a
// PNG and a view never describe a picture that was not drawn (#2142,
// #2168).
function pictureReadyFor(use: PictureUse): boolean {
  const words = PICTURE_USES[use];
  if (awaitingPick) {
    setExportStatus(pickBeforeExport(words.format));
    return false;
  }
  if (channels.drawing()) {
    if (!pictureWaits.has(use)) {
      setExportStatus('Waiting for the picture to finish drawing before ' + words.doing + '…');
      pictureWaits.set(use, setTimeout(() => {
        pictureWaits.delete(use);
        setExportStatus(words.refused + 'the picture is still being drawn; try again.');
      }, EXPORT_WAIT_MS));
    }
    return false;
  }
  // The picture on screen was drawn on a range the fields no longer
  // hold (#1174), or the last render failed or was canceled, so
  // lastPayload is an older picture than the panel's selection (#1187):
  // a PNG or a view of it would not match them, so say so instead.
  const notAsked = pictureNotAskedFor();
  if (notAsked) {
    setExportStatus(words.refused + notAsked);
    return false;
  }
  if (drawnNoCells) {
    setExportStatus(NOTHING_TO_EXPORT);
    return false;
  }
  return true;
}
// The background each PNG use waiting for the picture asked for
// (#1062), which it is drawn on once the picture is.
const pictureBackgrounds = new Map<'exportPng' | 'copyImage', ExportBackground>();
// Export PNG (to a file the host asks for) or Copy Image to Clipboard,
// on `background` (owner decision on #1068): the button exports on the
// theme's, as it always has.
function exportPng(background: ExportBackground = 'theme', use: 'exportPng' | 'copyImage' = 'exportPng') {
  exportKeyLeftOff = false;
  pictureBackgrounds.set(use, background);
  if (!pictureReadyFor(use)) return;
  pictureBackgrounds.delete(use);
  if (!lastPayload || !lastPayload.width) {
    setExportStatus(use === 'copyImage' ? 'Render the field before copying the image.' : 'Render the field before exporting a PNG.');
    return;
  }
  const backdrop = exportBackdrop(background, themedBackground());
  const halo = backdrop.halo || undefined;
  const raster = document.getElementById('canvas');
  const overlay = document.getElementById('overlay');
  if (!raster) { setExportStatus(PICTURE_USES[use].refused + 'no image.'); return; }
  // The map is drawn whole-number times larger when its arrows would
  // be too short to see at one PNG pixel per cell (#1944).
  const scale = lastVectors && vectorsEnabled() && lastVectors.xy && lastVectors.xy.length
    ? exportMapScale(lastVectors.referenceLength, lastPayload.width, lastPayload.height)
    : 1;
  const W = lastPayload.width * scale, H = lastPayload.height * scale;
  const margin = 14, titleH = SUB_LINE ? 46 : 30, gap = 16;
  // No color bar for a field with no range (#871), so no room for one.
  const hasRange = lastPayload.usedMin != null && lastPayload.usedMax != null;
  const measure = document.createElement('canvas').getContext('2d');
  // Under Contours "only" the key stands in for the bar (#1463): same
  // column, same 11px, in two lines.
  const keyText = hasRange && contoursOnlyOn() ? contourKeyText() : '';
  const keyLines = keyText ? keyText.split(' · ') : [];
  let keyW = 0;
  // The color bar, laid out and drawn by what draws it on screen
  // (#1064), at the PNG's 11px. Best-effort, as it always was: on a
  // throw the picture exports with no bar.
  const cbSpec = hasRange && !contoursOnlyOn() ? colorbarSpec() : null;
  // The ticks the bar on screen kept, so the PNG ticks what it does.
  const onScreen = shownColorbar ? shownColorbar.ticks.filter((t) => !t.end).map((t) => t.value) : undefined;
  // The bar's column, at least tall enough for its labels (#1842), and for
  // the field's round values and its whole caption (#2675): from the field
  // alone, so its height does not follow the panel's. The bar then ticks
  // what the screen does, less what does not fit. The contour key's column
  // is sized by the bar the field would have, so the picture's height does
  // not depend on which of the two is drawn.
  const sizedBy = cbSpec || (keyLines.length ? colorbarSpec() : null);
  let least = sizedBy ? colorbarLeastHeight(11, sizedBy.noData) : undefined;
  if (sizedBy && measure) {
    try {
      measure.font = '11px sans-serif';
      least = colorbarExportHeight(sizedBy, 11, (t) => measure.measureText(t).width);
    } catch {
      // Best-effort, as the bar is: the least the labels need.
    }
  }
  const colH = exportColumnHeight(H, !!cbSpec || keyLines.length > 0, least);
  let cbLayout: ColorbarLayout | null = null;
  try {
    if (measure) {
      measure.font = '11px sans-serif';
      if (cbSpec) cbLayout = layoutColorbar(cbSpec, colH, 11, (t) => measure.measureText(t).width, onScreen);
      keyLines.forEach((t) => { keyW = Math.max(keyW, Math.ceil(measure.measureText(t).width) + 7); });
    }
  } catch {
    cbLayout = null;
  }
  const mapBlockW = margin + W + (keyLines.length ? gap + keyW : cbLayout ? gap + cbLayout.width : 0) + margin;
  // The line under the map (#1528): file, field, level and time,
  // colormap and the Fieldglass version that drew it.
  const cmapName = (document.getElementById('picker-colormap') || {} as { value?: string }).value;
  const cmapEntry = COLORMAPS.find((c) => c.name === cmapName);
  const footer = exportFooter({
    source: SOURCE_NAME,
    title: TITLE_LINE,
    subLine: SUB_LINE,
    colormap: cmapEntry ? cmapEntry.label : cmapName || '',
    reversed: !!(document.getElementById('reverse-colormap') && document.getElementById('reverse-colormap')!.checked),
    log: isLog10Active(),
    version: DATA.fieldglassVersion,
  });
  const footerH = EXPORT_FOOTER_H;
  // Measure the header with the exact fonts fillText will use below;
  // the title is bold 18px and the subtitle 12px, the footer 11px.
  let headerW = 0;
  if (measure) {
    measure.font = '11px sans-serif';
    headerW = measure.measureText(footer).width;
    measure.font = '600 18px sans-serif';
    headerW = Math.max(headerW, measure.measureText(TITLE_LINE).width);
    if (SUB_LINE) {
      measure.font = '12px sans-serif';
      headerW = Math.max(headerW, measure.measureText(SUB_LINE).width);
    }
  }
  const outW = Math.ceil(exportCanvasWidth(mapBlockW, headerW, margin));
  const outH = margin + titleH + colH + footerH + margin;
  const out = document.createElement('canvas');
  out.width = outW; out.height = outH;
  const g = out.getContext('2d');
  if (!g) { setExportStatus(PICTURE_USES[use].refused + 'no canvas context.'); return; }
  // White under the title, the bar and the footer, unless the PNG is to
  // be transparent, when the text is ringed in white instead (#1062).
  if (backdrop.page) {
    g.fillStyle = backdrop.page;
    g.fillRect(0, 0, outW, outH);
  }
  // Title + subtitle.
  g.fillStyle = '#111111';
  g.textBaseline = 'alphabetic';
  g.textAlign = 'left';
  g.font = '600 18px sans-serif';
  haloText(g, TITLE_LINE, margin, margin + 18, halo);
  if (SUB_LINE) {
    g.font = '12px sans-serif';
    g.fillStyle = '#555555';
    haloText(g, SUB_LINE, margin, margin + 36, halo);
  }
  // Map: the raster at native resolution, or whole-number times larger when
  // arrows are drawn and would be too short (#1944), the layers drawn on top at the same size.
  const mapY = margin + titleH;
  // The map area gets the editor's background first, as on screen: cells
  // the raster leaves transparent (masked, off the projection's disc,
  // non-positive under log10) show it, and under Contours + only (#1270)
  // the raster is left out and it is all that shows. So the
  // theme-colored isolines, coastlines and arrow key read as they do
  // on screen (#1300). The color bar, or under "only" the contour key (#1463), goes beside it.
  // On a white or transparent background (#1062) the map area is white,
  // or left transparent.
  if (backdrop.map) {
    g.fillStyle = backdrop.map;
    g.fillRect(margin, mapY, W, H);
  }
  if (!contoursOnlyOn()) {
    // A raster scaled up stays blocks, as on screen, not a blur.
    g.imageSmoothingEnabled = scale === 1;
    g.drawImage(raster, margin, mapY, W, H);
    g.imageSmoothingEnabled = true;
  }
  if (overlay) {
    // The layers are drawn straight at the PNG's size (#1366) onto a
    // canvas of their own, not scaled down from the panel-sized
    // overlay, so a stroke keeps its color on a small raster. The
    // arrow key goes on after, also at the PNG's own resolution: the
    // arrows' scale (a raster pixel is scale PNG pixels), their weight
    // as exported, and a label the size of the color bar's (#1046).
    const strokes = document.createElement('canvas');
    strokes.width = W; strokes.height = H;
    const sctx = strokes.getContext('2d');
    if (sctx) {
      drawOverlay(null, { ctx: sctx, width: W, height: H });
      g.drawImage(strokes, margin, mapY);
      strokes.width = 0;
    }
    const vw = Number((document.getElementById('width-vectors') || {} as { value?: string }).value);
    const vwCss = Number.isFinite(vw) && vw > 0 ? vw : 1;
    const weight = Math.max(EXPORT_MIN_STROKE, overlay.clientWidth > 0 ? vwCss * W / overlay.clientWidth : vwCss);
    const key = paintVectorKey(g, [margin, mapY, W, H], scale, weight, 1);
    exportedKey = key && !key.leftOff ? key : null;
    exportKeyLeftOff = !!(key && key.leftOff);
    drawOverlay();
  }
  if (keyLines.length) {
    g.fillStyle = '#111111';
    g.font = '11px sans-serif';
    g.textBaseline = 'top';
    keyLines.forEach((t, i) => haloText(g, t, margin + W + gap, mapY + i * 15, halo));
  }
  // The color bar, beside the map, in dark text on the PNG's white page.
  // Left off when the field had no values to take a range from (#871).
  try {
    if (cbLayout && cbSpec) {
      paintColorbar(g, cbLayout, cbSpec, {
        font: '11px sans-serif',
        text: '#111111',
        muted: '#555555',
        noData: backdrop.noData,
        hatch: themedForeground(),
        halo,
      }, margin + W + gap, mapY);
    }
  } catch {
    // The colorbar is best-effort; the map still exports without it.
    cbLayout = null;
  }
  g.fillStyle = '#555555';
  g.font = '11px sans-serif';
  g.textAlign = 'left';
  g.textBaseline = 'alphabetic';
  haloText(g, footer, margin, mapY + colH + footerH - 4, halo);
  document.body.dataset.exportedFooter = footer;
  // Where the map is in the PNG: the column beside it may be taller (#2675).
  document.body.dataset.exportedMap = JSON.stringify([margin, mapY, W, H]);
  // The two lines over the map, as drawn above.
  document.body.dataset.exportedHeading = TITLE_LINE;
  document.body.dataset.exportedSubLine = SUB_LINE;
  document.body.dataset.exportedBackground = background;
  document.body.dataset.exportedKey = exportedKey ? JSON.stringify(exportedKey) : '';
  // The color bar labels it wrote, top first, which a reader of the
  // page can check against the probe (#1458).
  const drawnBar = cbLayout;
  document.body.dataset.exportedLabels = JSON.stringify(drawnBar ? drawnBar.ticks.map((t) => t.text) : []);
  // Where those labels sit in the PNG, [top, bottom] rows (#1842).
  document.body.dataset.exportedLabelBoxes = JSON.stringify(
    drawnBar ? drawnBar.ticks.map((t) => [mapY + t.top, mapY + t.top + drawnBar.lineH]) : []);
  // What the bar says and where it is in the PNG, which a reader of the
  // page compares with the bar on screen (#1064).
  document.body.dataset.exportedColorbar = drawnBar ? JSON.stringify({
    record: colorbarRecord(drawnBar),
    box: [margin + W + gap, mapY, drawnBar.width, drawnBar.height],
    bar: drawnBar.bar,
    ramp: drawnBar.ramp,
    // The caption as written, cut or not (#2675); the record holds it whole.
    caption: drawnBar.caption
      ? { units: drawnBar.caption.units, name: drawnBar.caption.name, x: margin + W + gap + drawnBar.caption.x }
      : null,
  }) : '';
  // The contour key it wrote in the bar's place under Contours "only"
  // (#1463), empty otherwise.
  document.body.dataset.exportedContourKey = keyText;
  document.body.dataset.exportedContourKeyLines = keyLines.length ? JSON.stringify(keyLines) : '';
  if (use === 'copyImage') {
    copyImage(out);
    return;
  }
  // The view drawn goes with it, for the host to write into the PNG
  // (#1528).
  const dataUrl = out.toDataURL('image/png');
  vscode.postMessage({ type: 'exportPng', dataUrl: dataUrl, defaultName: DEFAULT_PNG_NAME, view: currentViewSpec() });
  setExportStatus('Exporting PNG…');
}

// Copy Image to Clipboard (#1062, owner decision on #1068): the PNG
// Export PNG would write, put on the clipboard by the page, which VS
// Code lets write to it. The export line says how it ended.
function copyImage(out: HTMLCanvasElement) {
  setExportStatus('Copying the image…');
  const failed = (why: string) => setExportStatus(PICTURE_USES.copyImage.refused + why);
  const clipboard = navigator.clipboard;
  if (!clipboard || typeof clipboard.write !== 'function' || typeof ClipboardItem === 'undefined') {
    failed('this window has no clipboard for images.');
    return;
  }
  // The browser writes to the clipboard only for a page with the focus.
  // A command run from the palette or the title bar gives it back to the
  // panel (the host reveals it), which can take a moment to arrive.
  const focused = pageFocus(COPY_FOCUS_WAIT_MS);
  out.toBlob((blob) => {
    if (!blob) {
      failed('the image could not be encoded.');
      return;
    }
    const write = () => clipboard.write([new ClipboardItem({ 'image/png': blob })]);
    void (async () => {
      const hadFocus = await focused;
      try {
        await write();
      } catch (err) {
        // VS Code can take the page's focus away as the reveal lands, after
        // the page had it, and give it back a moment later (#2295). So a
        // write the browser refuses (NotAllowedError, which is what a page
        // without the focus gets) is tried once more when the page has the
        // focus again within the wait. Not after a wait that already ran out.
        const refused = err instanceof DOMException && err.name === 'NotAllowedError';
        if (!hadFocus || !refused || !(await pageFocus(COPY_FOCUS_WAIT_MS))) throw err;
        await write();
      }
    })().then(() => {
      document.body.dataset.copiedImageBytes = String(blob.size);
      setExportStatus('Copied the image.' + (exportKeyLeftOff ? ' ' + VECTOR_KEY_LEFT_OFF : ''));
    }, (err: unknown) => {
      failed(!document.hasFocus()
        ? "the panel didn't have the focus. Click the map, then copy again."
        : err instanceof Error && err.message ? err.message : String(err));
    });
  }, 'image/png');
}
// How long Copy Image waits for the focus to come back to the page.
const COPY_FOCUS_WAIT_MS = 1500;

// Resolves true once the page has the focus: at once when it has it now,
// else when the window gets it within `ms`. False when it doesn't.
function pageFocus(ms: number): Promise<boolean> {
  return new Promise<boolean>((resolve) => {
    if (document.hasFocus()) {
      resolve(true);
      return;
    }
    const arrived = () => {
      clearTimeout(timer);
      resolve(true);
    };
    const timer = setTimeout(() => {
      window.removeEventListener('focus', arrived);
      resolve(false);
    }, ms);
    window.addEventListener('focus', arrived, { once: true });
  });
}

// The host owns the save dialog and the result notification, so the
// panel only learns how the export ended from this reply. Resolve the
// "Exporting PNG…" status either way — a cancel is not an error, but
// leaving it pending reads as one.
// The view on screen as a ViewSpec (#1528): what Copy View, Save View and
// the PNG export carry. The page's own part stays with the page.
function currentViewSpec(): ViewSpec {
  snapshotState();
  const saved = vscode.getState();
  return viewSpecOf(
    saved ? shareableView(saved) : { version: VIEW_RECORD_VERSION },
    DATA.fieldglassVersion || null,
    SLICE ? SLICE.variables : undefined,
  );
}

// Copy View as JSON and Save View… (#1528). The host writes the view and
// answers with `viewDone`.
function sendView(type: 'copyView' | 'saveView') {
  // Refused, or waiting for the picture, as Export PNG is (#2142, #2168).
  if (!pictureReadyFor(type)) return;
  vscode.postMessage({ type, view: currentViewSpec(), defaultName: DEFAULT_PNG_NAME });
  setExportStatus(type === 'copyView' ? 'Copying the view…' : 'Saving the view…');
}

function handleViewDone(msg: ViewDoneReply) {
  const outcome = msg.outcome || {};
  if (outcome.status === 'copied') setExportStatus('Copied the view as JSON.');
  else if (outcome.status === 'saved') setExportStatus('Saved the view to ' + outcome.path);
  else if (outcome.status === 'canceled') setExportStatus('Save View canceled.');
  // Said of the button pressed, as its refusals are (#2168).
  else setExportStatus(PICTURE_USES[msg.request].refused + (outcome.reason || 'unknown error'));
}

function handleExportPngDone(msg: ExportPngDoneReply) {
  const outcome = msg.outcome || {};
  if (outcome.status === 'saved') {
    setExportStatus('Exported PNG to ' + outcome.path
      + (exportKeyLeftOff ? '. ' + VECTOR_KEY_LEFT_OFF : ''));
  } else if (outcome.status === 'canceled') {
    setExportStatus('PNG export canceled.');
  } else {
    setExportStatus('Export failed: ' + (outcome.reason || 'unknown error'));
  }
}

function syncProjectionControls() {
  // The presets, Bounds and Resampling follow the projection.
  syncControls();
}

// --- The controls drawer (#1054) --------------------------------------
// Whether the drawer is open, the sections the user closed, and the
// section last used: opened, or holding the last control changed.
// Saved with the selections under 'drawer', and on its own as it
// changes, so a page loaded again opens the drawer as it was left,
// on the section last used. Sections are written open, so one the
// page does not know of yet stays open.
function readDrawerState(s: ViewRecord | undefined): DrawerState {
  const saved = s && s.page ? s.page.drawer : undefined;
  const d: Partial<DrawerState> = typeof saved === 'object' && saved !== null ? saved : {};
  const ids = Array.from(document.querySelectorAll<HTMLElement>('.drawer-section')).map((el) => el.dataset.section);
  return {
    open: d.open !== false,
    closed: Array.isArray(d.closed) ? d.closed.filter((id: unknown) => typeof id === 'string') : [],
    last: typeof d.last === 'string' && ids.includes(d.last) ? d.last : null,
  };
}
let drawerState = readDrawerState(vscode.getState());
// A GRIB page written again for the message just picked: the picker
// had the focus, and the new page gives it back (setupPickFocus).
const focusAfterPick = !!((vscode.getState() || {}).page || {}).focusAfterPick;
// Set as the picker sends its pick, and saved with every snapshot
// until the page is written again.
let pickFocusPending = false;
// The drawer is shown open on Data while a pick is awaited (setAwaitingPick).
let pickShown = false;

function saveDrawer() {
  savePage({ drawer: drawerState });
}

// --- The editor's list of the file's contents (#1055) ------------------
// The editor's own page has the file's messages, or its dimensions,
// coordinates, variables and attributes, in a list beside the map. A
// row that can be drawn is a button: a GRIB message picked from it is
// asked for by a render request naming it (postPickMessage), and a
// variable is picked as the Variable picker picks it, both in place, so
// the controls, the focus and the scroll stay as they are. Up and
// Down move between the rows, Home and End to the first and last.
let inventoryState: InventoryState | null = DATA.viewer ? readInventoryState(vscode.getState()) : null;

function readInventoryState(s: ViewRecord | undefined): InventoryState {
  const d = (s && s.page && s.page.inventory) || {} as Partial<InventoryState>;
  return {
    open: d.open !== false,
    closed: Array.isArray(d.closed) ? d.closed.filter((id: unknown) => typeof id === 'string') : [],
    scroll: typeof d.scroll === 'number' && Number.isFinite(d.scroll) ? d.scroll : 0,
  };
}

function saveInventory() {
  if (!inventoryState) return;
  savePage({ inventory: inventoryState });
}

// The row buttons a user can reach now: not those in a closed section.
function inventoryRows() {
  return Array.from(document.querySelectorAll<HTMLButtonElement>('#inventory button.inv-draw'))
    .filter((b) => b.getClientRects().length > 0);
}

// The list marks the field drawn after each render: a slice page's
// variable, picked from its own Variable picker as well as from the
// list, or a GRIB page's message.
function syncInventoryCurrent(index: number | null) {
  const key = SLICE ? 'variableIndex' : 'messageIndex';
  // A GRIB row is its group's (#2293): marked while any of its messages
  // is drawn, not only the first, which it draws.
  const place = !SLICE && index !== null && GROUP_PLACES ? GROUP_PLACES.get(index) : undefined;
  document.querySelectorAll<HTMLButtonElement>('#inventory button.inv-draw').forEach((b) => {
    const on = place !== undefined && b.dataset.group !== undefined
      ? b.dataset.group === String(place.group)
      : index !== null && b.dataset[key] === String(index);
    if (on) b.setAttribute('aria-current', 'true'); else b.removeAttribute('aria-current');
    const row = b.closest('.inv-row');
    if (row) row.classList.toggle('inv-current', on);
  });
}

// --- A GRIB group's sliders (#2293) -----------------------------------
// The editor lists a GRIB file by group (#2292), and its Data section
// steps through the group of the message drawn: one slider per dimension
// (member, run, forecast, level), each labeled with its value, never an
// index. A position no message fills is shown as missing, on the slider's
// marks and beside it, and is not drawn: the map keeps the message it has,
// and the note says so. A step that lands on a message asks for it as a
// pick from the list does, so the view is kept (#1524).
//
// The positions are plain data (`groupAt`), set from the message drawn and
// moved by the sliders, so a timeline (#1067) can drive them the same way.
const GROUPS: PageGroup[] | null = DATA.groups;
const GROUP_PLACES = GROUPS ? groupPlaces(GROUPS) : null;
let groupAt: { group: number; at: number[] } | null = null;

// The sliders follow the message drawn, or asked for from the list: its
// group, at its cell.
// Within the group they show, only their values move: the sliders are
// not written again, so one the keyboard is on keeps the focus (#1059).
function syncGroupSteppers(index: number | null) {
  const place = GROUPS && GROUP_PLACES && index !== null ? GROUP_PLACES.get(index) : undefined;
  const same = !!place && !!groupAt && groupAt.group === place.group &&
    document.querySelectorAll('#group-dims input[data-gdim]').length === GROUPS![place.group].dimensions.length;
  groupAt = place ? { group: place.group, at: GROUPS![place.group].cells[place.cell].at.slice() } : null;
  if (same) fillGroupSteppers();
  else buildGroupSteppers();
}

// The sliders show while a group of more than one cell is drawn, and not
// while the heading says nothing is (#2293): a view whose message is gone
// leaves no step to move from.
function syncGroupRow() {
  const row = document.getElementById('group-row');
  if (!row) return;
  const g = groupAt && GROUPS ? GROUPS[groupAt.group] : null;
  row.hidden = nothingDrawn || !g || g.dimensions.length === 0;
}

function buildGroupSteppers() {
  const row = document.getElementById('group-row');
  const wrap = document.getElementById('group-dims');
  const label = document.getElementById('group-label');
  if (!row || !wrap) return;
  const g = groupAt && GROUPS ? GROUPS[groupAt.group] : null;
  syncGroupRow();
  if (label) label.textContent = g && g.dimensions.length > 0 ? g.label : '';
  if (!g || !groupAt) {
    wrap.innerHTML = '';
    setGroupNote('');
    return;
  }
  const at = groupAt.at;
  wrap.innerHTML = g.dimensions.map((d, i) => {
    const max = Math.max(0, d.values.length - 1);
    const name = escapeAttr(groupDimensionName(d.kind));
    return '<label class="slice-index group-index"><span class="slice-name">' + name + '</span> ' +
      '<span class="group-slider"><input type="range" class="slice-slider" data-gdim="' + i + '" min="0" max="' + max +
      '" value="' + escapeAttr(String(at[i] || 0)) + '">' +
      '<span class="group-marks" aria-hidden="true" data-gmarks="' + i + '"></span></span> ' +
      '<span class="slice-coord" data-gcoord="' + i + '"></span> ' +
      '<span class="slice-len" data-glen="' + i + '"></span></label>';
  }).join('');
  fillGroupSteppers();
}

// Each slider's value, its marks and its place, from `groupAt`: as a
// slider is dragged, and after a step lands.
function fillGroupSteppers() {
  const g = groupAt && GROUPS ? GROUPS[groupAt.group] : null;
  if (!g || !groupAt) return;
  const at = groupAt.at;
  g.dimensions.forEach((d, i) => {
    const step = groupStepText(g, i, at[i] || 0, at);
    const slider = document.querySelector<HTMLInputElement>('#group-dims input[data-gdim="' + i + '"]');
    if (slider) {
      if (slider.value !== String(at[i] || 0)) slider.value = String(at[i] || 0);
      // A screen reader hears the value, not the index (#1059).
      slider.setAttribute('aria-valuetext', step.text);
      slider.setAttribute('aria-label', groupDimensionName(d.kind));
    }
    const len = document.querySelector<HTMLElement>('#group-dims [data-glen="' + i + '"]');
    if (len) len.textContent = '(' + ((at[i] || 0) + 1) + ' of ' + d.values.length + ')';
    const coord = document.querySelector<HTMLElement>('#group-dims [data-gcoord="' + i + '"]');
    if (coord) {
      coord.classList.toggle('missing', step.missing);
      stepValueForms.set(coord, groupStepForms(g, i, at[i] || 0, at));
      fitStepValue(coord);
    }
    const marks = document.querySelector<HTMLElement>('#group-dims [data-gmarks="' + i + '"]');
    if (marks) {
      marks.innerHTML = groupPresence(g, i, at)
        .map((here, pos) => '<i class="' + (here ? '' : 'gone') + (pos === (at[i] || 0) ? ' here' : '') + '"></i>')
        .join('');
    }
  });
  markStepValuesFitted();
  const cell = cellAt(g, at);
  setGroupNote(cell ? '' : 'The file has no message here, so nothing new is drawn: the map still shows the last one.');
}

// A slider's first line holds its name, its value and its place (owner
// decision on #2293 question 2, #2309). Where the drawer is too narrow for
// a value in full, the value takes the first of its shorter forms that
// keeps that line whole, as drawn with the page's own fonts, and its
// tooltip has it in full (#2702). With no form that fits, it is shown in
// full and wraps at its spaces, as before.
const stepValueForms = new WeakMap<HTMLElement, string[]>();

function fitStepValue(coord: HTMLElement) {
  const forms = stepValueForms.get(coord);
  const label = coord.closest('label');
  if (!forms || !label) return;
  // Put away (the row or the drawer hidden), nothing is laid out and no
  // form fits: it is shown in full, and fitted by the resize that lays it
  // out.
  const pick = forms.find((form) => {
    setWrappable(coord, form);
    return placeOnNameLine(label);
  }) ?? forms[0];
  if (coord.textContent !== pick) setWrappable(coord, pick);
  if (pick === forms[0]) coord.removeAttribute('title');
  else coord.title = forms[0];
}

// Whether the place, last on the first line, starts on the name's line:
// then the value before it does too, on that line alone.
function placeOnNameLine(label: Element): boolean {
  const name = label.querySelector('.slice-name');
  const place = label.querySelector('.slice-len');
  if (!name || !place) return true;
  return place.getBoundingClientRect().top < name.getBoundingClientRect().bottom;
}

// The width the sliders were last fitted at, which a resize compares with
// its own, so a refit, which keeps the width, never triggers itself.
function stepValuesWidth() {
  const wrap = document.getElementById('group-dims');
  // Unrounded: a drawer between its 18rem and 26rem can be a fraction of
  // a pixel wide where round() is not supported (VS Code 1.85, #2125).
  return wrap ? String(wrap.getBoundingClientRect().width) : '';
}

function markStepValuesFitted() {
  const wrap = document.getElementById('group-dims');
  if (wrap) wrap.dataset.fitted = stepValuesWidth();
}

function refitStepValuesIfStale() {
  const wrap = document.getElementById('group-dims');
  if (!wrap || wrap.dataset.fitted === stepValuesWidth()) return;
  wrap.querySelectorAll<HTMLElement>('.slice-coord').forEach(fitStepValue);
  markStepValuesFitted();
}

function setGroupNote(text: string) {
  const note = document.getElementById('group-note');
  if (note && note.textContent !== text) note.textContent = text;
}

// A slider let go, or stepped from the keyboard: the message there is
// asked for, as a pick from the list is.
function stepGroup() {
  const g = groupAt && GROUPS ? GROUPS[groupAt.group] : null;
  if (!g || !groupAt) return;
  const cell = cellAt(g, groupAt.at);
  if (!cell) return;
  const drawnIndex = lastPayload && !namesNoField() ? currentMessage : null;
  if (cell.message === (askedMessage ?? drawnIndex)) return;
  postPickMessage(cell.message);
}

function setupGroupSteppers() {
  const wrap = document.getElementById('group-dims');
  if (!wrap || !GROUPS) return;
  const moved = (ev: Event) => {
    const t = ev.target as HTMLInputElement | null;
    if (!t || !t.dataset || t.dataset.gdim == null || !groupAt) return false;
    const dim = Number(t.dataset.gdim);
    const g = GROUPS[groupAt.group];
    const max = g && g.dimensions[dim] ? g.dimensions[dim].values.length - 1 : 0;
    groupAt.at[dim] = Math.min(max, Math.max(0, Math.floor(Number(t.value) || 0)));
    fillGroupSteppers();
    return true;
  };
  wrap.addEventListener('input', moved);
  wrap.addEventListener('change', (ev) => {
    if (moved(ev)) stepGroup();
  });
  syncGroupSteppers(currentMessage);
}

function drawFromList(btn: HTMLButtonElement) {
  if (btn.dataset.messageIndex != null) {
    const index = Number(btn.dataset.messageIndex);
    if (!Number.isInteger(index) || index < 0) return;
    // The message drawn already, or the one asked for last: nothing to ask
    // for. The message drawn is the one the host's last answer named.
    const drawnIndex = lastPayload && !namesNoField() ? lastPayload.messageIndex : null;
    if (index === (askedMessage ?? drawnIndex)) return;
    postPickMessage(index);
    return;
  }
  const varSel = document.getElementById('slice-variable');
  const index = btn.dataset.variableIndex;
  if (!varSel || index == null) return;
  if (!awaitingPick && varSel.value === index && lastPayload) return;
  if (!Array.from(varSel.options).some((o) => o.value === index)) return;
  varSel.value = index;
  varSel.dispatchEvent(new Event('change', { bubbles: true }));
}

function setupInventory() {
  const inv = document.getElementById('inventory');
  const body = document.getElementById('inventory-body');
  const toggle = document.getElementById('inventory-toggle');
  if (!inv || !body || !toggle || !inventoryState) return;
  const state = inventoryState;
  const applyOpen = (open: boolean) => {
    body.hidden = !open;
    inv.classList.toggle('closed', !open);
    toggle.setAttribute('aria-expanded', String(open));
    toggle.title = open ? INVENTORY_HIDE_TITLE : INVENTORY_SHOW_TITLE;
  };
  applyOpen(state.open);
  toggle.addEventListener('click', () => {
    state.open = body.hidden === true;
    applyOpen(state.open);
    saveInventory();
  });
  inv.querySelectorAll<HTMLDetailsElement>('details.inv-section').forEach((d) => {
    if (d.dataset.section && state.closed.includes(d.dataset.section)) d.open = false;
    d.addEventListener('toggle', () => {
      const id = d.dataset.section;
      if (!id) return;
      state.closed = state.closed.filter((c) => c !== id).concat(d.open ? [] : [id]);
      saveInventory();
    });
  });
  inv.addEventListener('click', (ev) => {
    // A row whose positions are in other files offers Choose Grid File…,
    // which the editor runs for this file (#2389).
    if (ev.target instanceof Element && ev.target.closest('button.choose-grid')) {
      vscode.postMessage({ type: 'chooseGridFile' });
      return;
    }
    const btn = ev.target instanceof Element ? ev.target.closest<HTMLButtonElement>('button.inv-draw') : null;
    if (btn) drawFromList(btn);
  });
  inv.addEventListener('keydown', (ev) => {
    const at = ev.target instanceof HTMLButtonElement && ev.target.classList.contains('inv-draw') ? ev.target : null;
    if (!at || !['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(ev.key)) return;
    const rows = inventoryRows();
    const k = rows.indexOf(at);
    if (k < 0 || rows.length === 0) return;
    const next = ev.key === 'Home' ? 0 : ev.key === 'End' ? rows.length - 1
      : Math.min(rows.length - 1, Math.max(0, k + (ev.key === 'ArrowDown' ? 1 : -1)));
    ev.preventDefault();
    rows[next].focus();
  });
  // Where the list was scrolled to, for a page written again; then the
  // row drawn, if that left it out of sight.
  inv.scrollTop = state.scroll;
  let saving: ReturnType<typeof setTimeout> | 0 = 0;
  inv.addEventListener('scroll', () => {
    state.scroll = inv.scrollTop;
    if (!saving) saving = setTimeout(() => { saving = 0; saveInventory(); }, 150);
  }, { passive: true });
  const current = inv.querySelector<HTMLElement>('button.inv-draw[aria-current="true"]');
  if (current) current.scrollIntoView({ block: 'nearest' });
  // Open in New Panel: the field drawn, in a panel of its own, starting
  // from this view (#1055). The page's own marks (a kept picture, the
  // list's state, a paused frame) are this page's and stay here.
  const open = document.getElementById('open-new-panel');
  if (open) {
    open.addEventListener('click', () => {
      snapshotState();
      const saved = vscode.getState();
      const seed = saved ? shareableView(saved) : undefined;
      vscode.postMessage({
        type: 'openInNewPanel',
        seed,
        variableIndex: SLICE && sliceState ? sliceState.variableIndex : undefined,
      });
    });
  }
  syncOpenInNewPanel();
}

// Offered while a field is drawn, or asked for: not while the page waits
// for a pick or its file cannot be read.
function syncOpenInNewPanel() {
  const open = document.getElementById('open-new-panel');
  if (open) open.hidden = namesNoField();
}

// The section an element is in, by its saved id, or null.
function sectionOf(el: Element | null) {
  const section = el && el.closest ? el.closest<HTMLElement>('.drawer-section') : null;
  return section ? section.dataset.section : null;
}

// The drawer as drawerState says. The section last used is opened,
// and brought into the drawer's view where the drawer scrolls on its
// own; a drawer under the map is left where it is, as scrolling the
// page would move the map.
function applyDrawer() {
  const drawer = document.getElementById('drawer');
  const body = document.getElementById('drawer-body');
  const toggle = document.getElementById('drawer-toggle');
  if (!drawer || !body || !toggle) return;
  // Open for a pick awaited (pickShown) as well as by the user.
  const open = drawerState.open || pickShown;
  drawer.classList.toggle('closed', !open);
  body.hidden = !open;
  toggle.setAttribute('aria-expanded', open ? 'true' : 'false');
  toggle.title = open ? DRAWER_HIDE_TITLE : DRAWER_SHOW_TITLE;
  // The section last used is opened, so it is no longer a closed one.
  if (drawerState.open && drawerState.last !== null) {
    drawerState.closed = drawerState.closed.filter((id: string) => id !== drawerState.last);
  }
  for (const section of document.querySelectorAll<HTMLDetailsElement>('.drawer-section')) {
    const id = section.dataset.section!;
    section.open = (pickShown && id === 'data') || id === drawerState.last || !drawerState.closed.includes(id);
    // The page's own setting, which the toggle event that follows
    // must not take for the user's.
    section.dataset.applied = section.open ? 'open' : 'closed';
  }
  if (!drawerState.open || drawerState.last === null) return;
  const last = document.getElementById('section-' + drawerState.last);
  if (!last || getComputedStyle(drawer).overflowY !== 'auto') return;
  const top = last.getBoundingClientRect().top - drawer.getBoundingClientRect().top;
  if (top < 0 || top + last.getBoundingClientRect().height > drawer.clientHeight) {
    drawer.scrollTop += top;
  }
}

// Where the drawer's top is in the window, as --drawer-start, which its
// height is held under so it fits the window from there (#2673). Stuck,
// that is the drawer's sticky top; before the page has scrolled that far
// it is lower, under the file's list where the list goes above the map.
// Kept as the page scrolls and as the list above it changes: opened,
// closed or filled, or moving above the map or beside it. A window resize
// that moves it changes the list's size too.
let drawerStuckTop: number | null = null;
function setDrawerStart() {
  const drawer = document.getElementById('drawer');
  const grid = drawer?.parentElement;
  if (!drawer || !grid) return;
  // Where it sticks: the CSS's top, which does not change.
  if (drawerStuckTop === null) drawerStuckTop = Number.parseFloat(getComputedStyle(drawer).top) || 0;
  // The grid's top, not the drawer's: a stuck drawer is moved off it.
  const start = Math.ceil(Math.max(drawerStuckTop, grid.getBoundingClientRect().top)) + 'px';
  if (drawer.style.getPropertyValue('--drawer-start') !== start) drawer.style.setProperty('--drawer-start', start);
}

function fitDrawerStart() {
  setDrawerStart();
  window.addEventListener('scroll', setDrawerStart, { passive: true });
  // The list is all that is above the drawer. Watched alone, as setting
  // the start resizes the drawer and what holds it, which a watch on
  // those would hear again in the same frame as a ResizeObserver loop.
  const list = document.getElementById('inventory');
  if (list && typeof ResizeObserver === 'function') new ResizeObserver(setDrawerStart).observe(list);
}

function setupDrawer() {
  const toggle = document.getElementById('drawer-toggle');
  if (toggle) {
    toggle.addEventListener('click', () => {
      // The toggle acts on the drawer as shown, a pick's included,
      // and the user's choice then stands.
      const shown = drawerState.open || pickShown;
      pickShown = false;
      drawerState.open = !shown;
      applyDrawer();
      saveDrawer();
    });
  }
  for (const section of document.querySelectorAll<HTMLDetailsElement>('.drawer-section')) {
    // A toggle event comes for the page's own changes as well, after
    // them, and for every section written open as the page is
    // parsed. Only one that leaves the section other than the page
    // last set it is the user's.
    section.addEventListener('toggle', () => {
      const now = section.open ? 'open' : 'closed';
      if (section.dataset.applied === now) return;
      section.dataset.applied = now;
      const id = section.dataset.section!;
      const closed = drawerState.closed.filter((c: string) => c !== id);
      if (section.open) drawerState.last = id;
      else {
        closed.push(id);
        // Closed, the section last used is done with: the drawer
        // reopens only on one the user left open.
        if (drawerState.last === id) drawerState.last = null;
      }
      drawerState.closed = closed;
      saveDrawer();
    });
  }
  const body = document.getElementById('drawer-body');
  if (body) {
    const used = (e: Event) => {
      const id = sectionOf(e.target as Element | null);
      if (id === null || id === drawerState.last) return;
      // The picker, shown for a pick awaited, is not a section the
      // user opened.
      // Heard before the picker's own handler (capture), which ends
      // the wait.
      if (pickShown && e.target && ((e.target as Element).id === 'message-pick' || (e.target as Element).id === 'slice-variable')) return;
      drawerState.last = id as string;
      saveDrawer();
    };
    body.addEventListener('change', used, true);
    body.addEventListener('input', used, true);
  }
  fitDrawerStart();
  applyDrawer();
  // The header's lines are cut short where the panel is too narrow
  // for them; each one's whole text is its tooltip, kept as the page
  // rewrites it. The markup gives the heading, the breadcrumb and the
  // turned grid's note line an empty aria-description: Chromium 114
  // (VS Code 1.85) reads a title equal to the text as its description,
  // so a screen reader read the line twice, and gives the breadcrumb,
  // named by its label, its text as a description (#2731). Chromium 150
  // (VS Code 1.151) gives neither. The caption is a plain div, named by
  // its title alone.
  const header = document.getElementById('panel-header');
  if (header) {
    const lines = Array.from(header.querySelectorAll<HTMLElement>(':scope > .breadcrumb, :scope > h1, :scope > .projection'));
    const tip = () => {
      for (const line of lines) {
        const text = line.textContent!.trim();
        if (text === '') line.removeAttribute('title');
        else if (line.title !== text) line.title = text;
      }
    };
    tip();
    if (typeof MutationObserver === 'function') {
      new MutationObserver(tip).observe(header, { childList: true, characterData: true, subtree: true });
    }
  }
}

// The header's two disclosures, "Not available" (#1036) and the turned
// grid's note (#2672), open over the map. Escape closes them, and a press
// anywhere but on an opened one closes it (#2731). A press on the map
// that closes one does only that, as a menu's dismissing click does: the
// text may have hidden the place pressed, so it neither probes nor
// starts a drag.
const HEADER_DISCLOSURES = ['unavailable', 'grid-turned-note'];

function openDisclosures(): HTMLDetailsElement[] {
  return HEADER_DISCLOSURES
    .map((id) => document.getElementById(id) as HTMLDetailsElement | null)
    .filter((d): d is HTMLDetailsElement => d !== null && d.open && !d.hidden);
}

// The turned grid's note says on its line whether it is open. Set here as
// well as on its toggle, which fires a task later.
function syncTurnedExpanded() {
  const turned = document.getElementById('grid-turned-note') as HTMLDetailsElement | null;
  document.getElementById('grid-turned-line')?.setAttribute('aria-expanded', String(!!turned?.open));
}

function closeDisclosure(d: HTMLDetailsElement) {
  d.open = false;
  syncTurnedExpanded();
}

function setupHeaderDisclosures() {
  document.getElementById('grid-turned-note')?.addEventListener('toggle', syncTurnedExpanded);
  document.addEventListener('keydown', (ev) => {
    if (ev.key !== 'Escape' || ev.defaultPrevented) return;
    const open = openDisclosures();
    if (open.length === 0) return;
    // The focus goes back to the line of the one it was in, or from the
    // page itself to a line; a control elsewhere keeps it.
    const active = document.activeElement;
    const within = open.find((d) => d.contains(active));
    const back = within ?? (!active || active === document.body ? open[0] : null);
    for (const d of open) closeDisclosure(d);
    back?.querySelector('summary')?.focus();
    ev.preventDefault();
  });
  // Capture, so the map's own press is not reached when this one only
  // dismisses.
  document.addEventListener('mousedown', (ev) => {
    const target = ev.target instanceof Node ? ev.target : null;
    const open = openDisclosures().filter((d) => !(target && d.contains(target)));
    if (open.length === 0) return;
    for (const d of open) closeDisclosure(d);
    if (target instanceof Element && target.closest('.canvas-wrap')) {
      ev.stopPropagation();
      // And the click the release fires is not a probe.
      suppressNextClick = true;
    }
  }, true);
}

// --- Selection persistence across tab hide/show ----------------------
// The panel is created with retainContextWhenHidden: false (kept off
// deliberately — a retained hidden panel pins its full canvas in
// memory), so VS Code tears this webview down whenever its tab hides
// and re-runs the whole script on re-show. vscode.setState survives
// that teardown: every control change snapshots the selections,
// restoreState() writes them back on remount, and the 'ready' message
// carries the restored options so the provider's first paint honors
// them instead of the baked-in defaults.
function snapshotState() {
  const val = (id: string) => {
    const el = document.getElementById(id) as HTMLInputElement | null;
    return el ? el.value : undefined;
  };
  const chk = (id: string) => {
    const el = document.getElementById(id) as HTMLInputElement | null;
    return !!(el && el.checked);
  };
  const userSet = (id: string) => {
    const el = document.getElementById(id);
    return !!(el && el.dataset.userSet);
  };
  const radio = (name: string) => {
    const el = document.querySelector<HTMLInputElement>('input[name="' + name + '"]:checked');
    return el ? el.value : undefined;
  };
  // While a pick is awaited the slice held is the new file's first
  // variable, which nobody chose: the one saved before stays, so a page
  // written for a file that has it again restores it (#1237). So does
  // the message saved before while a GRIB page draws none.
  const saved = vscode.getState();
  const record: ViewRecord = {
    version: VIEW_RECORD_VERSION,
    // The file or store, which the provider opens a panel on again after
    // a window reload (#1065).
    source: DATA.source || undefined,
    selection: currentSelection(saved),
    colormap: { name: val('picker-colormap'), reverse: chk('reverse-colormap'), chosen: colormapChosen },
    scale: { log: chk('scale-log') },
    range: {
      mode: radio('range-mode'),
      // Whole, and the text shown beside it, as the Bounds below (#1460).
      min: readBound('range-min'),
      max: readBound('range-max'),
      shown: { min: val('range-min'), max: val('range-max') },
      // Which ends the page filled and the user has not changed, so a
      // restored one whose text is its whole value (101325) can still
      // be refilled (#1475).
      filled: { min: filledEnd('range-min'), max: filledEnd('range-max') },
    },
    projection: {
      // A held source view is not recorded: the view says what is drawn, and
      // a field with no source view is drawn on the picker's map (#2134).
      target: heldProjection !== null && heldProjection !== 'source' ? heldProjection : val('picker-projection'),
      centerLon: val('picker-center-lon'),
      centerLat: val('picker-center-lat'),
      polarPreset: val('picker-preset-polar'),
      centralMeridian: val('picker-central-meridian'),
      worldMeridian: val('picker-world-meridian'),
      resampling: val('picker-resampling'),
      flipY: chk('flip-y'),
    },
    camera: {
      mode: radio('bounds-mode'),
      latMin: readBound('bounds-lat-min'),
      latMax: readBound('bounds-lat-max'),
      lonMin: readBound('bounds-lon-min'),
      lonMax: readBound('bounds-lon-max'),
      shown: ['lat-min', 'lat-max', 'lon-min', 'lon-max'].reduce((acc: Record<string, string | undefined>, k) => {
        acc[k] = val('bounds-' + k);
        return acc;
      }, {}),
      // The same for the Bounds fields as for the range's (#1514).
      filled: ['lat-min', 'lat-max', 'lon-min', 'lon-max'].reduce((acc: Record<string, boolean>, k) => {
        acc[k] = filledEnd('bounds-' + k);
        return acc;
      }, {}),
    },
    overlays: {
      layers: OVERLAY_LAYERS.reduce((acc: Record<string, SavedLayer>, l) => {
        acc[l.id] = {
          on: chk('overlay-' + l.flag),
          color: val('color-' + l.id),
          // Only a picked color is kept as the user's; a seeded one
          // follows the theme (#1340).
          colorUserSet: userSet('color-' + l.id),
          width: val('width-' + l.id),
        };
        return acc;
      }, {}),
      graticuleSpacing: val('graticule-spacing'),
      contours: {
        on: chk('overlay-contours'),
        color: val('color-contours'),
        colorUserSet: userSet('color-contours'),
        width: val('width-contours'),
        interval: val('contour-interval'),
        only: chk('contours-only'),
      },
      // This cycle's controls (#1027): arrows, the zonal average, the
      // animation and the line plot's axis.
      vectors: {
        on: chk('overlay-vectors'),
        // The pair, U as V, by index and identity (#1048).
        u: val('vector-field-u'),
        uKey: (() => {
          const u = document.getElementById('vector-field-u');
          const chosen = u && u.selectedOptions[0];
          return chosen ? readFingerprint(chosen.dataset.key) : undefined;
        })(),
        // Whether the user picked the pair, which a step keeps (#1048).
        picked: vectorPairChosen,
        heldAt: heldPair ? heldPair.map : undefined,
        v: val('vector-field-v'),
        vKey: (() => {
          const v = document.getElementById('vector-field-v');
          const chosen = v && v.selectedOptions[0];
          return chosen ? readFingerprint(chosen.dataset.key) : undefined;
        })(),
        spacing: val('vector-spacing'),
        // The frame picked for a pair whose file does not plainly state
        // one (#2199), or '' for the pair's own.
        frame: val('vector-frame'),
        color: val('color-vectors'),
        colorUserSet: userSet('color-vectors'),
        width: val('width-vectors'),
      },
    },
    compare: {
      op: val('compare-op'),
      fieldB: val('compare-field-b'),
      // Field B's identity as well as its index: a GRIB panel written
      // again for a file that changed finds Field B by it (#959).
      keyB: (() => {
        const b = document.getElementById('compare-field-b');
        const chosen = b && b.selectedOptions[0];
        return chosen ? readFingerprint(chosen.dataset.key) : undefined;
      })(),
      indicesB: compareIndices.slice(),
      // Whether Field B is the user's (#2686): one that is not follows A.
      picked: fieldBChosen,
    },
    animation: {
      // Only an axis the user picked: buildAnimationControls applies it
      // wherever it is offered, so the default on screen is not saved,
      // or it would stick to its position for the next variable.
      dim: preferredAnimateDim ?? undefined,
      speed: val('anim-speed'),
      loop: chk('anim-loop'),
    },
    plots: {
      zonal: chk('zonal-toggle'),
      line: chk('line-toggle'),
      // The line plot's axis as shown, or the saved choice while its
      // picker is empty.
      lineAxis: val('line-axis') || preferredLineAxis || undefined,
    },
    page: {
      // The Zarr store's own page, which a reload opens again as one.
      viewer: DATA.viewer || undefined,
      // The controls drawer (#1054), which saveDrawer also keeps.
      drawer: drawerState,
      // The editor's list (#1055), which saveInventory also keeps.
      inventory: inventoryState || undefined,
      // The picture left on screen by a refusal, asked for first when
      // the page is loaded again, and the refusal standing at the range
      // fields, said again over it (#1427). Of this page's file only.
      // Saved too while a render is on its way over a picture: the
      // page can be hidden before its answer, which may be a refusal.
      kept: keptToSave()
        ? {
          page: PAGE,
          request: drawnRequest,
          refusal: rangeRefused && lastRangeRefusal
            ? Object.assign({ field: refusedFieldKey }, lastRangeRefusal)
            : undefined,
        }
        : undefined,
      // The range the frame on screen was drawn on when playback
      // stopped there (#1227), and the page number it was drawn under:
      // the provider numbers a page afresh only when it writes it for a
      // changed file (#839, #1217), whose data the range is not of.
      pausedRange: pausedRange ? pausedRange.slice() : undefined,
      pausedPage: pausedRange ? PAGE : undefined,
      // Only while a pick is on its way, so a page written for any
      // other reason finds no such key.
      focusAfterPick: pickFocusPending ? true : undefined,
      // A difference with another map (#1070), kept while the page is
      // hidden, which loads it again.
      compareWith: crossCompare || undefined,
    },
  };
  keptSaved = keptToSave();
  vscode.setState(record);
}

// The field the page's view names, for its saved record (#1065). A slice
// panel's is the slice its pickers hold, by name. A GRIB page's is the
// message drawn, the one the host's last answer named, not one picked
// from the list and still on its way. While the page draws nothing (a
// pick is awaited) the selection saved before stays.
function currentSelection(saved: ViewRecord | undefined): ViewSelection | undefined {
  const before = saved ? saved.selection : undefined;
  if (SLICE) {
    if (awaitingPick || !sliceState) return before;
    const v = sliceVariable(sliceState.variableIndex);
    return (v && sliceSelection(v, sliceState)) || before;
  }
  if (currentMessage === null) return before;
  // The group the message is in, and its slider positions (#2293), for a
  // timeline to start from; the message is still found by its identity.
  const place = GROUPS && GROUP_PLACES ? GROUP_PLACES.get(currentMessage) : undefined;
  const g = place && GROUPS ? GROUPS[place.group] : undefined;
  const group = g && place
    ? { id: g.id, at: Object.fromEntries(g.dimensions.map((d, i) => [d.kind, g.cells[place.cell].at[i]])) }
    : undefined;
  return { kind: 'message', index: currentMessage, key: readFingerprint(currentKey) ?? null, ...(group ? { group } : {}) };
}

// Field B of a GRIB panel. The page can have been written again for a
// file that changed under it, where the saved index may name another
// field (#959). So the saved message is kept where the option at its
// index is still that message, found by its identity where it moved,
// and otherwise left unchosen, which compares nothing. A snapshot with
// no identity (a NetCDF panel's, or one saved before #959) restores by
// index, as before. True when the saved Field B is not in this file.
function restoreFieldB(index: string | undefined, key: unknown) {
  return restoreMessagePick('compare-field-b', index, key);
}

// A message picker's saved choice, kept where its index still names
// that message and found by identity where it moved. Field B (#959) and
// the V component (#1027) both use it. True when the saved message is
// not in this file, so the picker is left with nothing chosen. The
// identity is compared on the fields the saved one and the file's both
// have (#1065), so one saved before Rust added a field still finds it.
function restoreMessagePick(id: string, index: string | null | undefined, key: unknown) {
  const b = document.getElementById(id) as HTMLSelectElement | null;
  if (!b || index === undefined || index === null) return false;
  const saved = readFingerprint(key);
  if (!saved) {
    if (Array.from(b.options).some((o) => o.value === String(index))) b.value = String(index);
    return false;
  }
  const options = Array.from(b.options);
  // A slice panel's U and V are variables, keyed by name (#1048): the
  // variable of that name, wherever the file now numbers it.
  const named = typeof saved.variable === 'string' && saved.edition === undefined ? saved.variable : null;
  const same = options.filter((o) => named !== null
    ? readFingerprint(o.dataset.key)?.variable === named
    : sameFingerprint(saved, o.dataset.key));
  const kept = same.find((o) => o.value === String(index));
  const chosen = kept || (same.length === 1 ? same[0] : null);
  if (chosen) b.value = chosen.value;
  else b.selectedIndex = -1;
  return !chosen;
}

// The range mode and the min and max fields as they read, which a
// refusal was said of.
function rangeFieldValues() {
  const mode = document.querySelector<HTMLInputElement>('input[name="range-mode"]:checked');
  const val = (id: string) => (document.getElementById(id) as HTMLInputElement | null || {} as { value?: string }).value;
  return [mode ? mode.value : null, val('range-min'), val('range-max')];
}

// Whether the page's saved state is to hold the picture on screen
// (#1427): a refusal left it standing, or a render is on its way over
// it, whose answer the page may be hidden before.
function keptToSave() {
  return drawnRequest !== null
    && (pictureKept || (lastPayload !== null && channels.render.pending()));
}

// The picture a refusal left on screen when the page was last saved
// (#1427), as snapshotState keeps it: only from this page's file (the
// same page number), and not while a pick is awaited, when nothing is
// drawn. Null when there is none.
function keptPicture(): { page: number; request: DrawnRequest; refusal?: KeptRefusal } | null {
  const s = vscode.getState();
  const kept = s && s.page ? (s.page.kept as KeptPicture | undefined) : undefined;
  if (!kept || kept.page !== PAGE || awaitingPick) return null;
  const request = kept.request;
  if (!request || typeof request.options !== 'object' || request.options === null
    || typeof request.rider !== 'object' || request.rider === null) return null;
  return kept as { page: number; request: DrawnRequest; refusal?: KeptRefusal };
}

// The answer to a ready that asked for a kept picture (#1427): the
// refusal that stood over it is said again, and the controls' own
// render follows. That render answers as it did before the page was
// loaded again: refused, with the picture left, or drawn. One that
// fails before it reads the range (a Compare on another grid, #1174)
// leaves the refusal up, as it did.
function afterKeptReady(msg: { seq?: number } | null) {
  if (!keptReady || !msg || msg.seq !== keptReady.seq) return;
  const refusal = keptReady.refusal;
  keptReady = null;
  if (refusal && lastPayload
    && JSON.stringify(refusal.fields) === JSON.stringify(rangeFieldValues())) {
    showRangeRefusal(refusal.refusal, refusal.message, refusal.field as string | undefined);
  }
  // Not requestRender, which ends a range held from playback: a frame
  // paused before it arrived is still to be drawn on it (#1227).
  if (awaitingPick) return;
  whenYAxisKnown(() => {
    if (!awaitingPick) postRerender();
  });
  setStatus('Rendering…');
}

// The field the editor's saved view names, which its ready asks for
// while the page is written waiting for a pick from its list (#1065):
// after a window reload the host opens the editor on its list again, and
// this draws what was drawn. A slice is asked for only where the saved
// variable was found here (restoreState put it in the pickers); a GRIB
// message is found by the host, by its identity. Nothing for any other
// page: a page shown again after a pick is drawn from what the host holds.
function restoringSelection(): ViewSelection | null {
  // Or opening on the first of its fields (#2293), which the saved view's
  // field replaces.
  if (!DATA.viewer || !(DATA.picking || DATA.opening)) return null;
  const s = vscode.getState();
  const sel = s ? s.selection : undefined;
  if (!sel) return null;
  // An editor opening on its first variable sends the view's selection
  // even when the page could not adopt it, so the host asks for a pick
  // rather than draw the first in its place (#1065, #2293).
  if (SLICE) return sel.kind === 'variable' && (sliceRestored || (DATA.opening && !DATA.picking)) ? sel : null;
  return sel.kind === 'message' ? sel : null;
}

// Write a saved snapshot back into the DOM (and sliceState). Runs
// before attachControls so setupSlice builds the restored variable's
// axis controls and syncProjectionControls shows the restored
// projection's preset/bounds groups.
function restoreState() {
  const s = vscode.getState();
  // A state that holds only the drawer (#1054), saved before any
  // control changed, has no selections to restore.
  if (!s || Object.keys(s).every((k) => k === 'version' || k === 'page' || k === 'source')) return false;
  const colormap = s.colormap || {};
  const range = s.range || {};
  const projection = s.projection || {};
  const camera = s.camera || {};
  const overlays = s.overlays || {};
  const contours = overlays.contours || {};
  const vectors = overlays.vectors || {};
  const compare = s.compare || {};
  const animation = s.animation || {};
  const plots = s.plots || {};
  const page = s.page || {};
  // Whether a saved Field B or V component was not in this file, so
  // Compare or the arrows were turned off.
  let dropped = false;
  const setVal = (id: string, v: string|null|undefined) => {
    if (v === undefined || v === null) return;
    const el = document.getElementById(id) as (HTMLInputElement & { options?: HTMLOptionsCollection }) | null;
    if (!el) return;
    // A <select> silently blanks on a value with no matching option
    // (e.g. a projection this grid doesn't offer); keep its default.
    if (el.options && !Array.from(el.options).some((o) => o.value === String(v))) return;
    el.value = String(v);
  };
  // A saved Bounds or range value is the whole one (readBound); the
  // field gets back the text it showed, and the whole value beside it
  // if the text left some out.
  const shownBounds = camera.shown || {};
  // A Bounds field's shown text is in boundsShown; a range field's is
  // passed in.
  const setBound = (id: string, v: string | null | undefined, shown: string | undefined = id.startsWith('bounds-') ? shownBounds[id.slice('bounds-'.length)] : undefined, filled = false) => {
    if (v === undefined || v === null) return;
    setVal(id, shown === undefined ? v : shown);
    const el = document.getElementById(id) as HTMLInputElement | null;
    // A range end shown with decimals to read apart from the other
    // (#1474) gets them back, so boundText writes it as it did.
    if (el && shown !== undefined && isRangeField(el) && /^-?[0-9]+[.][0-9]+$/.test(shown)) {
      el.dataset.places = String(shown.length - shown.indexOf('.') - 1);
    }
    if (el && shown !== undefined && String(v) !== shown && Number.isFinite(Number(v))) {
      el.dataset.exact = String(Number(v));
      tipBound(el);
    } else if (el && filled === true && Number.isFinite(Number(v))) {
      // The page filled this end and the text is its whole value:
      // keep the mark, so a later field refills it (#1475).
      el.dataset.exact = String(Number(v));
      tipBound(el);
    }
  };
  const setChk = (id: string, v: boolean | undefined) => {
    const el = document.getElementById(id) as HTMLInputElement | null;
    if (el) el.checked = !!v;
  };
  const setRadio = (name: string, v: string | undefined) => {
    if (!v) return;
    const el = document.querySelector<HTMLInputElement>('input[name="' + name + '"][value="' + v + '"]');
    if (el) el.checked = true;
  };
  // A slice panel's options are the ones for the slice it was written
  // for, which a hide and show brings back even after the picker moved
  // on (#822). A saved map target is offered again here, and the
  // provider's first render — which draws it, or the source view if the
  // restored slice cannot take it — says which, through applySliceAnswer.
  // So does its error, if that render fails (#839).
  if (SLICE && !mapsOffered && MAP_PROJECTIONS.some((t) => t.value === projection.target)) {
    const projection = document.getElementById('picker-projection');
    if (projection) projection.innerHTML = projectionOptionsHtml(MAP_PROJECTIONS, true);
    mapsOffered = true;
  }
  setVal('picker-projection', projection.target);
  setVal('picker-center-lon', projection.centerLon);
  setVal('picker-center-lat', projection.centerLat);
  setVal('picker-preset-polar', projection.polarPreset);
  setVal('picker-central-meridian', projection.centralMeridian);
  setVal('picker-world-meridian', projection.worldMeridian);
  setVal('picker-resampling', projection.resampling);
  setVal('picker-colormap', colormap.name);
  // A view saved before #1972 says nothing of a choice: a colormap other
  // than the registry's first was one.
  colormapChosen = typeof colormap.chosen === 'boolean'
    ? colormap.chosen
    : typeof colormap.name === 'string' && COLORMAPS.length > 0 && colormap.name !== COLORMAPS[0].name;
  setChk('reverse-colormap', colormap.reverse);
  setChk('scale-log', (s.scale || {}).log);
  setVal('compare-op', compare.op);
  // Field B the user picked comes back as it was. One the page chose
  // (`picked` false), or a view that names none, starts on the field
  // nearest A again (#2686), below for a slice panel once A is restored. A
  // view saved before #2686 says nothing of a pick: its Field B is kept,
  // unless it is Field A itself, where the page used to start it, which
  // counts as the page's choice.
  const savedBeforePick = compare.picked === undefined;
  const savedA = s.selection && s.selection.kind === 'message' ? String(s.selection.index) : String(DATA.messageIndex);
  fieldBChosen = compare.picked !== false && (SLICE
    ? Array.isArray(compare.indicesB)
    : compare.fieldB !== undefined && !(savedBeforePick && compare.fieldB === savedA));
  if (!SLICE && !fieldBChosen) {
    const asked = restoringSelection();
    followMessageB(asked && asked.kind === 'message' ? asked.index : DATA.messageIndex);
  }
  // A Field B the changed file no longer holds once leaves Compare off,
  // with Field B to pick: an operation left on over no Field B named a
  // single field A − B (#1230).
  if (fieldBChosen && restoreFieldB(compare.fieldB, compare.keyB)) {
    setVal('compare-op', '');
    dropped = true;
  }
  // Restore Field B's indices before setupSlice builds its steppers.
  if (fieldBChosen && Array.isArray(compare.indicesB)) compareIndices = compare.indicesB.slice();
  setChk('flip-y', projection.flipY);
  setRadio('range-mode', range.mode);
  const shownRange = range.shown || {};
  const filledRange = range.filled || {};
  setBound('range-min', range.min, shownRange.min, filledRange.min);
  setBound('range-max', range.max, shownRange.max, filledRange.max);
  setRadio('bounds-mode', camera.mode);
  const filledBounds = camera.filled || {};
  setBound('bounds-lat-min', camera.latMin, undefined, filledBounds['lat-min']);
  setBound('bounds-lat-max', camera.latMax, undefined, filledBounds['lat-max']);
  setBound('bounds-lon-min', camera.lonMin, undefined, filledBounds['lon-min']);
  setBound('bounds-lon-max', camera.lonMax, undefined, filledBounds['lon-max']);
  // Per-layer toggle + style. A restored color the user picked is marked
  // user-set so initLayerColors won't overwrite it with the theme
  // default; a seeded one is not saved as theirs and is seeded from the
  // current theme below (#1340). A snapshot from before the flag existed
  // has no say, so its colors stay as picked.
  const savedUserSet = (flag: boolean | undefined) => flag !== false;
  for (const layer of OVERLAY_LAYERS) {
    const saved = (overlays.layers || {})[layer.id];
    if (!saved) continue;
    setChk('overlay-' + layer.flag, saved.on);
    setVal('width-' + layer.id, saved.width);
    const color = document.getElementById('color-' + layer.id) as HTMLInputElement | null;
    if (color && saved.color && savedUserSet(saved.colorUserSet)) {
      color.value = saved.color;
      color.dataset.userSet = '1';
    }
  }
  setVal('graticule-spacing', overlays.graticuleSpacing);
  // Contours (#238): restore the toggle, style, interval, and mode.
  setChk('overlay-contours', contours.on);
  setVal('width-contours', contours.width);
  setVal('contour-interval', contours.interval);
  setChk('contours-only', contours.only);
  const cc = document.getElementById('color-contours');
  if (cc && contours.color && savedUserSet(contours.colorUserSet)) {
    cc.value = contours.color;
    cc.dataset.userSet = '1';
  }
  // Arrows, the zonal average, the animation and the line plot's axis
  // (#1027). Arrows restored on a panel that does not offer them stay
  // unchecked in effect: vectorsEnabled() also asks the field.
  setChk('overlay-vectors', vectors.on);
  // The arrows likewise go off with their U or V component (#1230,
  // #1048). A view saved before U could be picked drew the map's own
  // message as u, so it does again.
  const ownU = DATA.messageIndex !== null ? String(DATA.messageIndex) : undefined;
  const savedU = vectors.u !== undefined ? vectors.u : vectors.v !== undefined ? ownU : undefined;
  const lostU = restoreMessagePick('vector-field-u', savedU, vectors.u !== undefined ? vectors.uKey : undefined);
  const lostPair = restoreMessagePick('vector-field-v', vectors.v, vectors.vKey) || lostU;
  if (lostPair) {
    setChk('overlay-vectors', false);
    dropped = true;
  } else {
    vectorPairChosen = vectors.picked === true;
    heldPair = null;
    const heldAt = vectors.heldAt;
    if (vectorPairChosen && typeof heldAt === 'number' && Number.isInteger(heldAt) && heldAt >= 0) restoreHeldPair(heldAt);
  }
  syncVectorFields();
  setVal('vector-spacing', vectors.spacing);
  // The frame picked for a pair whose file does not plainly state one
  // (#2199). An answer that finds the pair states its frame puts it back,
  // and a pair the restore could not find again takes none: the frame was
  // that pair's.
  if (lostPair) clearFramePick();
  else setVal('vector-frame', vectors.frame);
  setVal('width-vectors', vectors.width);
  const vc = document.getElementById('color-vectors');
  if (vc && vectors.color && savedUserSet(vectors.colorUserSet)) {
    vc.value = vectors.color;
    vc.dataset.userSet = '1';
  }
  // Seed the colors the user did not set from the theme now showing.
  initLayerColors();
  setChk('zonal-toggle', plots.zonal);
  setChk('line-toggle', plots.line);
  setVal('anim-speed', animation.speed);
  // Loop starts on; a snapshot from before #1027 has no say.
  if (typeof animation.loop === 'boolean') setChk('anim-loop', animation.loop);
  // The animated axis comes back, but not playback: a panel shown again
  // is paused on the step it was showing.
  if (typeof animation.dim === 'string' && animation.dim !== '') preferredAnimateDim = animation.dim;
  if (typeof plots.lineAxis === 'string' && plots.lineAxis !== '') preferredLineAxis = plots.lineAxis;
  // The controls that follow the toggles just restored. The snapshot
  // keeps the Graticule toggle under layers, restored to its checkbox
  // above; there is no s.graticule (#1530).
  syncDependentControls();
  // NetCDF slice: adopt the saved selection only if it still names a
  // variable in this panel, by name, with axes it has; indices clamp per
  // dimension. The variable is found by name: a panel rewritten for a
  // file that changed under it numbers its variables afresh, and an
  // index the new file reuses names another variable (#839). One it no
  // longer has leaves the panel's own default.
  const sel = s.selection;
  const v = SLICE && sel && sel.kind === 'variable'
    ? SLICE.variables.find((x) => x.name === sel.variable)
    : undefined;
  const clampTo = (dims: { length: number }[], saved: number[]) => dims.map((d, i) => {
    const raw = Math.floor(Number(saved[i]) || 0);
    return Math.min(Math.max(0, raw), Math.max(0, d.length - 1));
  });
  let adopted = false;
  sliceRestored = false;
  const at = v && sel ? sliceFromSelection(v, sel) : null;
  if (v && at) {
    sliceState = {
      variableIndex: v.index,
      yDim: at.yDim,
      xDim: at.xDim,
      sliceIndices: clampTo(v.dims, at.sliceIndices),
    };
    // A view saved before #2686 with Field B on A's own slice: the page's
    // choice, not the user's.
    if (savedBeforePick && fieldBChosen && compareIndices.length === at.sliceIndices.length &&
        compareIndices.every((x: number, i: number) => x === at.sliceIndices[i])) fieldBChosen = false;
    // Field B's indices are positions on the same dimensions.
    compareIndices = fieldBChosen ? clampTo(v.dims, compareIndices) : nearestCompareIndices();
    adopted = true;
    sliceRestored = true;
  }
  // Field B's saved indices are for a variable this panel did not adopt:
  // it starts afresh with A, on the step nearest A's (#2686).
  if (SLICE && !adopted && sliceState) {
    fieldBChosen = false;
    compareIndices = nearestCompareIndices();
  }
  // The range playback stopped on, for the frame it stopped on: only
  // where that frame is the one restored, from the same file (the
  // same page number), on an automatic range (#1227). Anything else
  // is drawn on its own range.
  const r = page.pausedRange;
  if (adopted && at && page.pausedPage === PAGE && range.mode !== 'manual' &&
      Array.isArray(r) && r.length === 2 &&
      Number.isFinite(r[0]) && Number.isFinite(r[1]) && r[1] > r[0] &&
      at.sliceIndices.length === sliceState!.sliceIndices.length &&
      at.sliceIndices.every((x: number, i: number) => x === sliceState!.sliceIndices[i])) {
    pausedRange = [r[0], r[1]];
  }
  return dropped;
}

function attachControls() {
  setupSlice();
  const projPick = document.getElementById('picker-projection');
  // A choice the user makes replaces one held for them (#1099).
  if (projPick) projPick.addEventListener('change', () => { heldProjection = null; syncProjectionControls(); requestRender(); });
  ['picker-center-lat', 'picker-center-lon', 'picker-preset-polar',
   'picker-central-meridian', 'picker-world-meridian'].forEach((id) => {
    const el = document.getElementById(id);
    if (el) el.addEventListener('change', requestRender);
  });
  syncProjectionControls();
  // Changing the colormap repaints the legend strip locally and asks
  // the Rust side for a re-render of the grid in the new colors.
  ['picker-colormap', 'reverse-colormap'].forEach((id) => {
    const el = document.getElementById(id);
    if (el) el.addEventListener('change', () => {
      if (id === 'picker-colormap') { colormapChosen = true; showPaletteNote(null); }
      syncColorbar();
      requestRender();
    });
  });
  // The log toggle only changes the value→color mapping, not the ramp,
  // so it re-renders without touching the legend gradient.
  const logToggle = document.getElementById('scale-log');
  if (logToggle) logToggle.addEventListener('change', () => { rangeEdited(); requestRender(); });
  // Compare picker (#239): changing the operation or Field B re-renders
  // through the combined path (or back to single render when off).
  // A Field B picked is the user's, kept as A moves (#2686).
  const fieldBPicker = document.getElementById('compare-field-b');
  if (fieldBPicker) fieldBPicker.addEventListener('change', () => { fieldBChosen = true; });
  ['compare-op', 'compare-field-b'].forEach((id) => {
    const el = document.getElementById(id);
    // A choice here is the page's own comparison, which ends one with
    // another map (#1070).
    if (el) el.addEventListener('change', () => { if (crossCompare) setCrossCompare(null); requestRender(); });
  });
  const compareOp = document.getElementById('compare-op');
  if (compareOp) compareOp.addEventListener('change', syncCompareFieldB);
  syncColorbar();
  const sampPick = document.getElementById('picker-resampling');
  if (sampPick) sampPick.addEventListener('change', requestRender);
  const flip = document.getElementById('flip-y');
  if (flip) flip.addEventListener('change', requestRender);
  document.querySelectorAll('input[name="range-mode"]').forEach((el) => {
    el.addEventListener('change', () => {
      // The min/max fields follow (syncControls, through it), and
      // switching auto↔manual changes whether log has a positive floor.
      updateLogAvailability();
      rangeEdited();
      requestRender();
    });
  });
  // A number copied from the panel's own text (a color-bar label, the
  // readout) has a true minus sign, which a number field does not
  // read: it drops the text as not a number. Paste it as '-' in every
  // number field, so the copied value works (#1390).
  document.addEventListener('paste', (ev) => {
    const el = ev.target as HTMLInputElement | null;
    if (!el || el.tagName !== 'INPUT' || el.type !== 'number') return;
    const text = ev.clipboardData ? ev.clipboardData.getData('text') : '';
    if (text.indexOf('−') < 0) return;
    ev.preventDefault();
    document.execCommand('insertText', false, text.replace(/−/g, '-').trim());
  });
  ['range-min', 'range-max'].forEach((id) => {
    const el = document.getElementById(id) as HTMLInputElement | null;
    if (!el) return;
    // An end typed replaces the data's whole one beside the text
    // (boundEdited, #1460).
    const ask = () => { boundEdited(el); updateLogAvailability(); rangeEdited(); requestRender(); };
    // Text the field cannot parse (1e999, a lone minus sign) leaves
    // its value '' unchanged, so the browser fires no change event on
    // leaving it, nor when it is deleted again (#1341). Those are read
    // when the user leaves the field, by Tab, a click away or Enter:
    // not while typing, where -5 passes through a lone minus sign.
    // An entry that is bad asks for a render, and so does a field the
    // refusal marked that is now empty, so the automatic end comes
    // back and the note clears. The state is read at that moment, not
    // kept from the last one, which the data's own prefill rewrites
    // without an event. A duplicate ask costs one more refused render.
    const leave = () => {
      const bad = !!(el.validity && el.validity.badInput);
      const emptied = el.value === '' && el.getAttribute('aria-invalid') === 'true';
      if (bad || emptied) ask();
    };
    el.addEventListener('blur', leave);
    el.addEventListener('keydown', (e) => { if (e.key === 'Enter') leave(); });
    // A manual minimum above 0 is what enables log on a field whose auto
    // range dips to/below zero, so re-check availability as it's typed.
    el.addEventListener('change', ask);
  });
  document.querySelectorAll('input[name="bounds-mode"]').forEach((el) => {
    el.addEventListener('change', () => {
      syncControls();
      // The window asked for now is the user's, not a gesture's.
      boundsAsked();
      requestRender();
    });
  });
  // In a narrow panel the Manual fields are one line of two pages, lat
  // and lon, that scrolls sideways (#1429), with no scroll bar to take
  // a row of its own: Tab scrolls it, and so does the wheel over it
  // while one of its fields has focus, a page a notch. A wheel turned
  // sideways already does, and one over a line that fits scrolls the
  // page. An edge with more beyond it fades.
  const boundsLine = document.getElementById('bounds-manual-fields');
  if (boundsLine) {
    // The least width both pairs need side by side: each field at
    // its min-width (eight characters of its own font), the axis
    // names and dashes as drawn, and the gaps.
    const px = (v: string) => parseFloat(v) || 0;
    const boundsNeed = () => {
      const pairs = Array.from(boundsLine.querySelectorAll('.bounds-pair'));
      let need = px(getComputedStyle(boundsLine).columnGap) * (pairs.length - 1);
      for (const pair of pairs) {
        const kids = Array.from(pair.children);
        need += px(getComputedStyle(pair).columnGap) * (kids.length - 1);
        for (const kid of kids) {
          const cs = getComputedStyle(kid);
          need += kid.tagName === 'INPUT'
            ? px(cs.minWidth) + px(cs.paddingLeft) + px(cs.paddingRight) + px(cs.borderLeftWidth) + px(cs.borderRightWidth)
            : kid.getBoundingClientRect().width;
        }
      }
      return Math.ceil(need) + 1;
    };
    // An edge fades, and its cue shows, while there is more that way.
    const fadeEdges = () => {
      const room = boundsLine.scrollWidth - boundsLine.clientWidth;
      boundsLine.classList.toggle('fade-left', room > 1 && boundsLine.scrollLeft > 1);
      boundsLine.classList.toggle('fade-right', room > 1 && boundsLine.scrollLeft < room - 1);
    };
    const fadeBounds = () => {
      // Hidden (Bounds on Auto), it has nothing to measure; showing
      // it resizes it, which measures it again.
      if (boundsLine.hidden) return;
      const need = boundsNeed();
      (boundsLine.parentElement || boundsLine).style.setProperty('--bounds-need', need + 'px');
      const paged = boundsLine.clientWidth < need;
      if (boundsLine.classList.contains('paged') !== paged) {
        boundsLine.classList.toggle('paged', paged);
        const focused = document.activeElement;
        if (boundsLine.contains(focused)) showPair(focused!.closest('.bounds-pair'));
        else boundsLine.scrollLeft = 0;
      } else if (paged) {
        // Still paged at a new width (the drawer beside the map
        // becoming the sheet under it, #1054): the page in view is
        // laid out again from its start, not left part scrolled.
        const focused = document.activeElement;
        const pairs = Array.from(boundsLine.querySelectorAll('.bounds-pair'));
        const left = boundsLine.getBoundingClientRect().left;
        const inView = boundsLine.contains(focused) ? focused!.closest('.bounds-pair')
          : pairs.reduce((a, b) => (Math.abs(b.getBoundingClientRect().left - left) < Math.abs(a.getBoundingClientRect().left - left) ? b : a), pairs[0]);
        showPair(inView);
      }
      fadeEdges();
    };
    boundsLine.addEventListener('scroll', fadeEdges, { passive: true });
    // A field taking focus shows its own pair from the pair's start,
    // whichever way focus came (Tab, Shift+Tab, a click, the wheel):
    // not left to where scroll snapping would put it.
    const showPair = (pair: Element|null) => {
      const room = boundsLine.scrollWidth - boundsLine.clientWidth;
      if (room <= 0 || !pair) return;
      const at = boundsLine.scrollLeft + pair.getBoundingClientRect().left - boundsLine.getBoundingClientRect().left;
      boundsLine.scrollLeft = Math.max(0, Math.min(room, Math.round(at)));
    };
    boundsLine.addEventListener('focusin', (e) => showPair((e.target as Element).closest('.bounds-pair')));
    // The line's width, and the names' (a font arriving late), both
    // decide whether it pages.
    if (typeof ResizeObserver !== 'undefined') {
      const watch = new ResizeObserver(fadeBounds);
      watch.observe(boundsLine);
      boundsLine.querySelectorAll('.bounds-axis').forEach((el) => watch.observe(el));
    }
    fadeBounds();
    boundsLine.addEventListener('wheel', (e) => {
      // Only while a field of the line has focus, so a wheel scrolling
      // the page past the toolbar is never caught on the way; and
      // never a pinch or Ctrl+wheel zoom.
      const focused = document.activeElement;
      if (!boundsLine.contains(focused) || e.ctrlKey || e.metaKey) return;
      const room = boundsLine.scrollWidth - boundsLine.clientWidth;
      if (room <= 0 || e.deltaX !== 0 || e.deltaY === 0) return;
      // Down a notch is the lon page, up the lat page. Focus moves to
      // the same field there (lat min to lon min, lat max to lon
      // max), so it never stays in a field the page has scrolled
      // away, and focusing it shows its pair.
      const pairs = Array.from(boundsLine.querySelectorAll('.bounds-pair'));
      const from = focused!.closest('.bounds-pair');
      const to = pairs[e.deltaY > 0 ? pairs.length - 1 : 0];
      if (!from || !to || from === to) return;
      e.preventDefault();
      const index = Array.from(from.querySelectorAll('input')).indexOf(focused as HTMLInputElement);
      const field = to.querySelectorAll('input')[Math.max(0, index)];
      if (field) field.focus({ preventScroll: true });
      showPair(to);
    }, { passive: false });
  }
  ['bounds-lat-min', 'bounds-lat-max', 'bounds-lon-min', 'bounds-lon-max'].forEach((id) => {
    const el = document.getElementById(id) as HTMLInputElement | null;
    if (!el) return;
    // A value committed as something else replaces the whole value a
    // gesture left beside the text (boundEdited).
    el.addEventListener('change', () => {
      boundEdited(el);
      boundsAsked();
      requestRender();
    });
  });
  // Overlay toggles never re-render the image — they only reproject the
  // vector layer, so the image paint is untouched when toggling.
  initLayerColors();
  for (const layer of OVERLAY_LAYERS) {
    const toggle = document.getElementById('overlay-' + layer.flag);
    if (toggle) {
      toggle.addEventListener('change', () => {
        // A layer unticked leaves the screen at once, whatever the reply
        // for the others (drawOverlay draws only those ticked; #2131).
        drawOverlay();
        requestOverlay();
      });
    }
    // Restyling is a *repaint*, not a reprojection: the pixel geometry
    // is unchanged, so redraw the cached runs instead of asking Rust to
    // project them again.
    const color = document.getElementById('color-' + layer.id);
    if (color) {
      color.addEventListener('input', () => {
        color.dataset.userSet = '1';
        drawOverlay();
      });
    }
    const width = document.getElementById('width-' + layer.id);
    if (width) width.addEventListener('input', drawOverlay);
  }
  const grat = document.getElementById('overlay-graticule');
  if (grat) {
    grat.addEventListener('change', () => {
      syncControls();
    });
  }
  const spacing = document.getElementById('graticule-spacing');
  if (spacing) spacing.addEventListener('change', requestOverlay);
  // Contours (#238): the toggle reveals the interval field and fetches
  // (or drops) the isolines; the interval refetches; color/width just
  // repaint the cached runs; "only" hides the raster.
  const contourToggle = document.getElementById('overlay-contours');
  if (contourToggle) {
    contourToggle.addEventListener('change', () => {
      syncDependentControls();
      requestContours();
    });
  }
  const vectorToggle = document.getElementById('overlay-vectors');
  if (vectorToggle) {
    vectorToggle.addEventListener('change', () => {
      syncVectorFields();
      requestVectors();
    });
  }
  for (const id of ['vector-field-u', 'vector-field-v'] as const) {
    const vectorField = document.getElementById(id);
    if (!vectorField) continue;
    vectorField.addEventListener('change', () => {
      // The user's pair, kept through a step to another message (#1048).
      vectorPairChosen = true;
      // A pair picked anew is drawn at the map's step, not held (#2293).
      heldPair = null;
      // A frame picked for one pair is not said of another (#2199): the
      // new pair starts on its own, which its answer states or says.
      clearFramePick();
      setVectorSearchNote(false);
      // Another pair is another set of words.
      vectorRowArmed = false;
      reserveVectorRow();
      requestVectors();
    });
  }
  const vectorSpacing = document.getElementById('vector-spacing');
  if (vectorSpacing) vectorSpacing.addEventListener('change', requestVectors);
  const vectorFrame = document.getElementById('vector-frame');
  if (vectorFrame) vectorFrame.addEventListener('change', requestVectors);
  const vectorColor = document.getElementById('color-vectors');
  if (vectorColor) {
    vectorColor.addEventListener('input', () => {
      vectorColor.dataset.userSet = '1';
      drawOverlay();
    });
  }
  const vectorWidth = document.getElementById('width-vectors');
  if (vectorWidth) vectorWidth.addEventListener('input', drawOverlay);
  const contourInterval = document.getElementById('contour-interval');
  if (contourInterval) {
    // The key states the interval the lines are drawn at, so it moves
    // when the field is committed, not on a partial entry like '0.'.
    contourInterval.addEventListener('change', () => { syncColorKey(); requestContours(); });
  }
  const contourColor = document.getElementById('color-contours');
  if (contourColor) {
    contourColor.addEventListener('input', () => {
      contourColor.dataset.userSet = '1';
      drawOverlay();
    });
  }
  const contourWidth = document.getElementById('width-contours');
  if (contourWidth) contourWidth.addEventListener('input', drawOverlay);
  const contoursOnly = document.getElementById('contours-only');
  if (contoursOnly) {
    contoursOnly.addEventListener('change', () => {
      applyContoursOnly();
      // Isolines a cancel left unasked (handleContourError) are asked for
      // again when none are on screen: ticked, "only" would otherwise hide
      // the raster over no lines at all (#2142). A cancel that kept the
      // isolines asked for leaves them, and nothing is asked (#2169).
      if (contourKey() !== lastContourKey && !lastContour) requestContours();
    });
  }
  // The overlay layers, the contours and the arrows redraw the lines
  // without a new render, which is what clears the export line. Any
  // edit to them changes what Export PNG would write, so the line no
  // longer speaks of the map on screen (#1532). An export or a view
  // still waiting for the picture will take the edited one, so its
  // "Waiting…" stays true and is left.
  const exportLineStale = () => { if (pictureWaits.size === 0) setExportStatus(''); };
  for (const id of ['overlay-fieldset', 'vector-fieldset']) {
    const group = document.getElementById(id);
    if (!group) continue;
    group.addEventListener('input', exportLineStale);
    group.addEventListener('change', exportLineStale);
  }
  // Click the image to read the field there (#172). The overlay canvas
  // sits on top, so listen on the wrapper to catch the click regardless.
  const canvasWrap = document.querySelector<HTMLElement>('.canvas-wrap');
  if (canvasWrap) {
    canvasWrap.addEventListener('click', (ev: Event) => {
      if (onCancel(ev)) return;
      // The click that ends a drag is not a probe.
      if (suppressNextClick) { suppressNextClick = false; return; }
      requestProbe((ev as MouseEvent).clientX, (ev as MouseEvent).clientY);
    });
    canvasWrap.addEventListener('wheel', onWheel, { passive: false });
    canvasWrap.addEventListener('mousedown', onMouseDown);
  }
  window.addEventListener('mousemove', onMouseMove);
  window.addEventListener('mouseup', onMouseUp);
  const zoomIn = document.getElementById('zoom-in');
  if (zoomIn) zoomIn.addEventListener('click', () => zoomButton(0.5));
  const zoomOut = document.getElementById('zoom-out');
  if (zoomOut) zoomOut.addEventListener('click', () => zoomButton(2));
  const zoomReset = document.getElementById('zoom-reset');
  if (zoomReset) zoomReset.addEventListener('click', resetMapWindow);
  // Keep the overlay aligned + crisp as the panel (and the displayed
  // image size) resizes.
  window.addEventListener('resize', drawOverlay);
  // The Vectors row's room is measured at the width the toolbar
  // gives it (#1309, #1843), so it is made again when that changes,
  // or when the row is laid out or put away. Not when a longer label
  // widens the row: the room already allows for it.
  const vectorRow = document.getElementById('vector-fieldset');
  if (vectorRow && typeof ResizeObserver === 'function') {
    let seen = '';
    const observer = new ResizeObserver(() => {
      const now = vectorRowRoom(vectorRow) + ':' + (vectorRow.clientWidth > 0);
      if (now === seen) return;
      seen = now;
      // Not in the callback: the room changes the height of what is
      // observed, which the browser reports as a ResizeObserver loop.
      requestAnimationFrame(reserveVectorRow);
    });
    observer.observe(vectorRow);
    observer.observe(vectorRow.parentNode as Element);
  }
  // A GRIB group's slider values are fitted to the width the drawer gives
  // them (#2702), so they are fitted again when it changes, or when the
  // sliders are laid out. Not in the callback, for the reason above.
  const groupDims = document.getElementById('group-dims');
  if (groupDims && typeof ResizeObserver === 'function') {
    new ResizeObserver(() => requestAnimationFrame(refitStepValuesIfStale)).observe(groupDims);
  }
  // The axis labels are fitted to the room they have (#1043), so a
  // narrower panel drops the ones that no longer fit and a wider one
  // brings them back. Each fit records the size it was made for
  // (data-fitted), and anything that may have moved it asks for a
  // refit only where that size is stale, so a refit, which keeps the
  // size, never triggers itself. Watched on the rails, the image and
  // the plot (a rail is laid out or resized when the image arrives or
  // the toolbar wraps, with no window resize), and on the window as
  // well, in case a resize is not observed.
  function refitIfStale() {
    fitColorbar();
    // The overlay is drawn at the size it has when a reply lands, and
    // its backing store keeps that size. A map laid out later (a
    // panel shown, widened or resized with no window resize) is drawn
    // again, the arrow key with it (#1178). Only where the size is
    // stale, so the redraw, which keeps it, never triggers itself.
    const over = document.getElementById('overlay');
    if (over && lastPayload) {
      const ratio = window.devicePixelRatio || 1;
      if (over.width !== Math.max(1, Math.round(over.clientWidth * ratio))
        || over.height !== Math.max(1, Math.round(over.clientHeight * ratio))) {
        drawOverlay();
      }
    }
    const wrap = document.getElementById('plot-wrap');
    const image = document.getElementById('canvas');
    const rail = document.getElementById('axis-y');
    if (wrap && image && rail && !rail.hidden && wrap.dataset.fitted !== railsKey(image, rail)) {
      drawAxisRails();
    }
    const svg = document.getElementById('line-plot');
    const panel = document.getElementById('line-panel');
    if (svg && lastLine && panel && !panel.hidden && svg.dataset.fitted !== sizeKey(svg.getBoundingClientRect())) {
      drawLine(lastLine.line, lastLine.markIndex, lastLine.emptyText, lastLine.of);
    }
  }
  window.addEventListener('resize', refitIfStale);
  if (typeof ResizeObserver === 'function') {
    const refit = new ResizeObserver(refitIfStale);
    for (const id of ['axis-y', 'axis-x', 'canvas', 'overlay', 'line-plot']) {
      const el = document.getElementById(id);
      if (el) refit.observe(el);
    }
  }
  // Snapshot the selections on every control change. One delegated
  // pair on the toolbar covers every control — including the
  // dynamically-built slice inputs — and bubbles fire *after* the
  // per-control target-phase handlers, so sliceState is already
  // synced when the snapshot reads it. 'input' additionally catches
  // slider drags and typed-but-uncommitted numbers.
  const toolbar = document.querySelector('.toolbar');
  if (toolbar) {
    toolbar.addEventListener('change', snapshotState);
    toolbar.addEventListener('input', snapshotState);
  }
  // Export CSV sits beside Export PNG in every panel (#1039). A slice
  // panel exports the slice on screen, as PNG export does (#1145):
  // while a render is on its way, or after one failed or was refused,
  // the pickers name a field not drawn. A GRIB panel exports the
  // message it draws, which the provider knows. With a Compare map on
  // screen, either exports Field A, not the difference, and the layout
  // prompt says so (fieldA).
  const exportCsvBtn = document.getElementById('export-csv');
  if (exportCsvBtn) {
    exportCsvBtn.addEventListener('click', () => {
      // Nothing is drawn while a pick is awaited, and the slice the
      // pickers hold is a variable nobody chose (#1230).
      if (awaitingPick) {
        setExportStatus(pickBeforeExport('CSV'));
        return;
      }
      // Nor while no picture is on screen: a failed render cleared
      // one of another field, or the file cannot be read, and the
      // pickers then name a field that was not drawn (#1145, #1388).
      // Said as Export PNG says it.
      if (!lastPayload) {
        setExportStatus(lastRenderFailed
          ? 'Export failed: the last render failed or was canceled; see the status line.'
          : drawnNoCells ? NOTHING_TO_EXPORT : 'Render the field before exporting a CSV.');
        return;
      }
      const fieldA = !!drawnCompareRequest().compare;
      vscode.postMessage(SLICE
        ? Object.assign({ type: 'exportSliceCsv', fieldA: fieldA }, drawnSliceFields())
        : { type: 'exportCsv', fieldA: fieldA });
    });
  }
  // Copy View as JSON and Save View… (#1528).
  const copyViewBtn = document.getElementById('copy-view');
  if (copyViewBtn) copyViewBtn.addEventListener('click', () => sendView('copyView'));
  const saveViewBtn = document.getElementById('save-view');
  if (saveViewBtn) saveViewBtn.addEventListener('click', () => sendView('saveView'));
  const exportPngBtn = document.getElementById('export-png');
  if (exportPngBtn) {
    exportPngBtn.addEventListener('click', () => exportPng());
  }
  const cancelBtn = document.getElementById('cancel-work');
  if (cancelBtn) cancelBtn.addEventListener('click', cancelWork);
}

// --- Commands (#1062) ---------------------------------------------------
// The provider runs a command on the active panel by asking its page
// (`runCommand`). The page does what the button does, with the same
// checks, and answers once (`commandDone`): with what the command needs
// back, or with why it can't run here, which the provider says in a
// notification. What a button says on the panel, such as an export's
// outcome, it says there as well.

// Whether `el` is hidden on this page other than by the drawer or the
// list being put away: a control the field drawn can't use.
function hiddenControl(el: HTMLElement): boolean {
  for (let at: HTMLElement | null = el; at; at = at.parentElement) {
    if (at.hidden && at.id !== 'drawer-body' && at.id !== 'inventory-body') return true;
  }
  return false;
}

// The words of a control, for a refusal that names it.
function controlName(el: HTMLElement): string {
  return (el.getAttribute('aria-label') || el.textContent || el.id).trim().replace(/…$/, '');
}

// Press the button `action` stands for, or say why not.
function pressButton(action: PanelAction): string | null {
  const spec = BUTTON_ACTIONS[action];
  if (!spec) return 'Fieldglass does not know this command.';
  const el = document.getElementById(spec.button) as HTMLButtonElement | null;
  if (!el || hiddenControl(el)) return spec.missing;
  if (el.disabled) {
    // A disabled control carries its reason as its tooltip (showReason).
    return el.hasAttribute('data-own-title') && el.title
      ? el.title
      : controlName(el) + " isn't available now.";
  }
  el.click();
  return null;
}

// Open the drawer on Compare and put the focus on its first control.
function openCompare(): string | null {
  if (awaitingPick) return 'Pick a ' + (SLICE ? 'variable' : 'message') + ' to draw first. Compare works on the field drawn.';
  const section = document.getElementById('section-compare') as HTMLDetailsElement | null;
  const first = section
    ? Array.from(section.querySelectorAll<HTMLElement>('select, input'))
      .find((el) => !hiddenControl(el) && !(el as HTMLInputElement).disabled)
    : undefined;
  if (!section || !first) return "Compare isn't available for the field drawn.";
  const body = document.getElementById('drawer-body');
  if (body && body.hidden) {
    const toggle = document.getElementById('drawer-toggle');
    if (toggle) toggle.click();
  }
  section.open = true;
  focusForCommand(first);
  return null;
}

// The element last focused in the page, as VS Code's own webview host
// keeps it (lastFocusedElements). VS Code can drop a page's focus to its
// body as it gives the webview the focus, and the reveal a command makes
// to give it (ask, in panel-commands.ts) can land after the page has
// focused something, or while it already has the focus (#2295). So when
// the page gets the focus with nothing in it focused, the focus goes
// back to that element. A press in the page ends it, and so does the
// element going from the page or from the screen.
let lastFocused: HTMLElement | null = null;

// Put the focus on `el` as a command does, and keep it there.
function focusForCommand(el: HTMLElement) {
  lastFocused = el;
  el.focus();
}

// Forget the element last focused once it is gone from the page or
// from the screen (a drawer put away, a control hidden), so it is not
// given the focus when it comes back.
function forgetLastFocusedIfGone() {
  if (lastFocused && (!lastFocused.isConnected || lastFocused.getClientRects().length === 0)) lastFocused = null;
}

window.addEventListener('focus', () => {
  forgetLastFocusedIfGone();
  const now = document.activeElement;
  if (lastFocused && (!now || now === document.body)) lastFocused.focus({ preventScroll: true });
});
document.addEventListener('focusin', (e) => {
  if (e.target instanceof HTMLElement && e.target !== document.body) lastFocused = e.target;
});
document.addEventListener('mousedown', () => {
  lastFocused = null;
}, true);

// The reading under the last click, as the readout's first line shows it.
// Plain spaces, not the no-break ones the readout keeps its dots with
// (keepDot), which would paste as something other than a space.
function probeReading(): string | null {
  const line = document.querySelector('#probe .probe-value');
  const text = line && line.textContent ? line.textContent.replace(/\u00a0/g, ' ').trim() : '';
  return text || null;
}

// The fields Render Variable… offers: the editor's list, else a slice
// panel's variable picker, else the messages a GRIB panel offers while
// one is to be picked.
function fieldChoices(): FieldChoice[] {
  const rows = Array.from(document.querySelectorAll<HTMLButtonElement>('#inventory button.inv-draw'));
  if (rows.length > 0) {
    return rows.map((b) => {
      const name = b.querySelector('.inv-name');
      const meta = b.querySelector('.inv-meta');
      const kind = b.dataset.messageIndex != null ? 'message' : 'variable';
      const index = b.dataset.messageIndex != null ? b.dataset.messageIndex : b.dataset.variableIndex;
      return {
        key: kind + ':' + index,
        label: name && name.textContent ? name.textContent : '',
        description: meta && meta.textContent ? meta.textContent : '',
        current: b.getAttribute('aria-current') === 'true',
      };
    });
  }
  const picker = (SLICE ? document.getElementById('slice-variable') : document.getElementById('message-pick')) as HTMLSelectElement | null;
  if (!picker || hiddenControl(picker)) return [];
  return Array.from(picker.options).filter((o) => !o.disabled).map((o) => ({
    key: 'pick:' + o.value,
    label: o.textContent || o.value,
    description: '',
    current: o.selected,
  }));
}

// Draw the field `key` names, as a click on its row or a pick does.
function drawChoice(key: unknown): string | null {
  const gone = 'That field is no longer offered on this panel. Run Render Variable… again.';
  if (typeof key !== 'string') return gone;
  const at = key.indexOf(':');
  const kind = key.slice(0, at);
  const value = key.slice(at + 1);
  if (at < 0 || !/^[0-9]+$/.test(value)) return gone;
  if (kind === 'message' || kind === 'variable') {
    const row = document.querySelector<HTMLButtonElement>('#inventory button.inv-draw[data-' + kind + '-index="' + value + '"]');
    if (!row) return gone;
    row.click();
    return null;
  }
  if (kind === 'pick') {
    const picker = (SLICE ? document.getElementById('slice-variable') : document.getElementById('message-pick')) as HTMLSelectElement | null;
    const option = picker ? Array.from(picker.options).find((o) => o.value === value && !o.disabled) : undefined;
    if (!picker || !option || hiddenControl(picker)) return gone;
    if (picker.value === value && !awaitingPick) return null;
    picker.value = value;
    picker.dispatchEvent(new Event('change', { bubbles: true }));
    return null;
  }
  return gone;
}

interface RunCommandMessage {
  type: 'runCommand';
  id: number;
  action: PanelAction;
  background?: unknown;
  field?: unknown;
}

function runCommand(msg: RunCommandMessage) {
  // A command run after the element last focused went from the screen
  // does not bring the focus back to it.
  forgetLastFocusedIfGone();
  const done = (answer: { refused?: string; text?: string; fields?: FieldChoice[] }) =>
    vscode.postMessage(Object.assign({ type: 'commandDone', id: msg.id, page: DATA.page }, answer));
  if (!PANEL_ACTIONS.includes(msg.action)) {
    done({ refused: 'Fieldglass does not know this command.' });
    return;
  }
  let refused: string | null = null;
  switch (msg.action) {
    case 'exportImage':
    case 'copyImage':
      if (!document.getElementById('export-png')) refused = 'This panel has no image to export.';
      else exportPng(isExportBackground(msg.background) ? msg.background : 'theme', msg.action === 'copyImage' ? 'copyImage' : 'exportPng');
      break;
    case 'compare':
      refused = openCompare();
      break;
    case 'probeValue': {
      const text = probeReading();
      if (text === null) refused = 'Click a point on the map first. Copy Value at Probe copies the value read there.';
      else {
        done({ text });
        return;
      }
      break;
    }
    case 'listFields': {
      const fields = fieldChoices();
      if (fields.length === 0) {
        refused = DATA.viewer || SLICE
          ? 'This panel has no other field to draw.'
          : "This panel draws one message. Pick another from the file's own editor.";
      } else {
        done({ fields });
        return;
      }
      break;
    }
    case 'drawField':
      refused = drawChoice(msg.field);
      break;
    default:
      refused = pressButton(msg.action);
  }
  done(refused === null ? {} : { refused });
}

// A page hears messages only from VS Code's webview host, which posts them
// from the page's own origin. A message from any other origin is not the
// host's, so the page does nothing with it.
window.addEventListener('message', (event) => {
  if (event.origin !== window.origin) return;
  const msg = event.data;
  if (!msg || typeof msg.type !== 'string') return;
  if (msg.type === 'gridReady') {
    handleGridReady(msg);
    if (msg.slice) syncInventoryCurrent(msg.slice.variableIndex);
    // The controls' render follows a kept picture's (afterKeptReady),
    // and until it answers that picture is still the one to keep.
    const following = keptReady !== null && msg.seq === keptReady.seq;
    if (!following) {
      pictureKept = false;
      failedOver = false;
      // The saved state may hold the picture this one replaces.
      if (keptSaved) snapshotState();
    }
    syncKeptPicture();
    afterKeptReady(msg);
  } else if (msg.type === 'gridError') {
    // A pick answered with a refusal leaves this page in place, so
    // no page written later is owed the picker's focus.
    if (pickFocusPending) {
      pickFocusPending = false;
      savePage({ focusAfterPick: undefined });
    }
    const latest = channels.render.isLatest(msg);
    const current = handleGridError(msg);
    // The answer to the last request refused or failed: the picture
    // still on screen is an earlier request's, which a page loaded
    // again asks for before the controls' own (#1427). Not after a
    // cancel the controls no longer ask for, such as a message pick:
    // the picture is still the one they ask for (#2143).
    if (latest) {
      pictureKept = !current && !!lastPayload && drawnRequest !== null;
      failedOver = !current && !!lastPayload;
      snapshotState();
    }
    syncKeptPicture();
    afterKeptReady(msg);
  }
  else if (msg.type === 'overlayReady') handleOverlayReady(msg);
  else if (msg.type === 'overlayError') handleOverlayError(msg);
  else if (msg.type === 'contourReady') handleContourReady(msg);
  else if (msg.type === 'probeResult') handleProbeResult(msg);
  else if (msg.type === 'lineResult') handleLineResult(msg);
  else if (msg.type === 'axisResult') handleAxisResult(msg);
  else if (msg.type === 'vectorResult') handleVectorResult(msg);
  else if (msg.type === 'zonalResult') handleZonalResult(msg);
  else if (msg.type === 'contourError') handleContourError(msg);
  else if (msg.type === 'exportPngDone') handleExportPngDone(msg);
  else if (msg.type === 'viewDone') handleViewDone(msg);
  else if (msg.type === 'runCommand') runCommand(msg);
  // Compare With… another open map (#1070).
  else if (msg.type === 'compareWith') {
    setCrossCompare(msg.rider);
    renderAsTold();
  } else if (msg.type === 'compareEnded') {
    if (crossCompare) {
      setCrossCompare(null);
      renderAsTold();
    }
  } else if (msg.type === 'compareFollow') {
    if (crossCompare) renderAsTold();
  } else if (msg.type === 'linkedCamera') {
    if (!mountAnswered) renderOwed = true;
    applyLinkedCamera(msg.camera || {});
  } else if (msg.type === 'linkedProbe') probeAt(msg.fx, msg.fy, true);
  if (renderOwed && mountAnswered && (msg.type === 'gridReady' || msg.type === 'gridError')) {
    renderOwed = false;
    requestRender();
  }
  // An export clicked while a render was on its way goes ahead once
  // the last request is answered (#1374), and its lines with it (#1379).
  exportAnswered();
  syncBusy();
});

// A GRIB panel written while it waits for a message to be picked
// (#959) opens on the picker, not on the message that is gone.
const PICK = DATA.pickMessages;
syncNothingDrawn();
if (PICK) offerMessages(PICK);
// The picture a refusal left on screen, read before anything saves
// the page's state again (#1427).
const keptAtLoad = keptPicture();
// A Field B or V component turned off for want of it is saved off at
// once: otherwise a later file that holds it again would restore the
// old choice and turn Compare or the arrows back on, although the user
// last saw them off (#1230).
restoreState();
attachControls();
setupDrawer();
setupHeaderDisclosures();
setupInventory();
setupGroupSteppers();
// Picked from a drawer shown only for the pick, now put away again:
// the focus goes to the drawer's button, not the page. With the
// drawer open it goes back to the picker.
if (focusAfterPick) {
  savePage({ focusAfterPick: undefined });
  const body = document.getElementById('drawer-body');
  const to = document.getElementById(body && body.hidden ? 'drawer-toggle' : 'message-pick');
  if (to) to.focus();
}
// Attach the (possibly restored) selections so the provider's first
// paint honors them; a fresh panel just sends its defaults.
//
// Sent at once, never held: a page written again over a changed or
// reopened file (#839, #959) has every request but its ready dropped
// until the ready arrives, so a held ready would leave it blank. A page
// restored onto a cross-section whose Y axis is not yet known is
// painted in storage order, then asks for the axis, and draws again
// only if the axis turns its rows over (#1043).
const readyOptions = currentOptions(true);
if (keptAtLoad) {
  // The picture a refusal left on screen before the page was loaded
  // again (#1427). It is drawn first, from the request that drew it,
  // and the controls' own render follows, which is refused again and
  // leaves it standing, as it did before.
  const { options, rider, field } = keptAtLoad.request;
  const seq = newAsk(options, rider, field);
  keptReady = { seq, refusal: keptAtLoad.refusal || null };
  // Still the picture to come back to, should the page be hidden
  // again before the controls' render answers.
  drawnRequest = askedRequest({ seq });
  pictureKept = true;
  vscode.postMessage(Object.assign({ type: 'ready', seq }, options, rider));
  readyPosted = true;
} else {
  const restoring = restoringSelection();
  const rider: Rider = Object.assign({}, sliceFields(), compareRequest(), restoring ? { restoring } : {});
  // A GRIB message asked for by its saved view: the answer names the
  // message drawn, which the host found by its identity, and which may
  // sit at another index in a file that changed.
  const asking = restoring && restoring.kind === 'message' ? restoring.index : null;
  const seq = newAsk(readyOptions, rider, asking !== null ? fieldKey(asking) : undefined);
  vscode.postMessage(Object.assign({ type: 'ready', seq }, readyOptions, rider));
  readyPosted = true;
}
// The view is saved as the page loads, with the kept picture the ready
// asks for, so the save keeps it (#1427). A dropped Field B or V
// component is saved off now (see above). And a panel saves its view
// before any control is moved: VS Code hands a panel back after a window
// reload only with the state it saved (#1065).
snapshotState();
//
// Restoring the page asked for its axes already, ahead of the ready,
// and a page written again has those requests dropped. So they are
// forgotten and asked for again after it: a second answer to one that
// did arrive only draws the same rails again.
axisPending = {};
// A kept picture's follow-up render waits for the axis on its own.
if (!keptAtLoad && isCrossSection() && !yAxisKnown()) {
  awaitingYAxis = () => {
    if (awaitingPick || rowsFlipped() === (readyOptions.orientation === 'flipped')) return;
    // Not requestRender: the first paint may not have answered yet,
    // and this one has to follow it either way.
    postRerender();
  };
}
if (isCrossSection()) {
  requestAxis(sliceState!.yDim);
  requestAxis(sliceState!.xDim);
}
// The steppers' axes too (#1041), for their coordinates, the Animate
// label and the subtitle. Field B's steppers hold the same axes.
requestStepperAxes();
