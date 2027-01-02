// The render panel's logic that does not touch the page (#1809): what its
// controls show, how it words and formats what it says, its axis ticks, its
// export sizes and its map window. The panel's page script imports it, and so
// does the extension host, which writes the page with it and tests it; both
// run the same functions. Nothing here may touch the DOM or Node.

import type { PickerColormap } from "../../color-tables";
import { nothingDrawable, NOTHING_TO_DRAW_ENTRY } from "../../reasons";
import type { AxisValues, CoordinatesWithGaps, FieldSummary, GridSupport, ProbeProvenance, ProbeResult, ProbeSource, SummaryPoint, ValueOrigin, Vertical } from "../../native";
import type { CompareFieldOption, SlicePanelData } from "../../render-panel";
import type { MessageListing } from "../../api.generated";
import type { ViewSource } from "./view-record";

/** What the provider tells the panel's page about the panel it wrote (#1809),
 *  in the page's data block. */
export interface PanelPageData {
  /** The number the page sends back on every message, so the provider can
   *  tell it from a page it has since replaced (#1202). */
  page: number;
  /** Written while a message (#959) or a variable (#1230) is to be picked:
   *  the page draws nothing until one is. */
  picking: boolean;
  /** The colormap registry, for the picker and the legend gradient. */
  colormaps: PickerColormap[];
  /** A slice panel's variables and the slice it opens on; `null` for GRIB. */
  slice: SlicePanelData | null;
  /** The drawn field's units, `""` for none. */
  units: string;
  /** Whether the drawn field's values are whole numbers (#1950). */
  wholeNumbers: boolean;
  /** The heading, the line the PNG export draws under it, and that line
   *  without its notes. */
  titleLine: string;
  subLine: string;
  subBase: string;
  /** The header's breadcrumb (#1057): the format badge, and the trail's
   *  crumbs before the ones the page adds. A GRIB panel's are the file, the
   *  message, its level and its times; a slice panel's the file or store
   *  alone, as the page adds the variable and the slice it draws. */
  badge: string;
  crumbBase: string[];
  /** The file or store's name (#1038). */
  sourceName: string;
  /** The name Export PNG offers. */
  defaultPngName: string;
  /** The Fieldglass version drawing the page, which a view it writes and
   *  a PNG's footer name (#1528). */
  fieldglassVersion: string;
  /** Whether the message's u/v run along the grid's axes (#241). */
  uvRelativeToGrid: boolean;
  /** Whether the field the panel was written for takes the map targets,
   *  is placed on the Earth, and which point operations it takes. */
  reprojectable: boolean;
  placed: boolean;
  supports: GridSupport;
  /** The controls the field's grid can't use, and why (#1036). */
  unavailable: UnavailableGroup[];
  /** The messages a GRIB panel offers while one is to be picked (#959). */
  pickMessages: CompareFieldOption[] | null;
  /** Whether this is the editor's own page, with the file's contents in a
   *  sidebar beside the map (#1055). */
  viewer: boolean;
  /** The view a panel opened with "Open in New Panel" starts from: the
   *  editor page's saved state. `null` for any other page (#1055). */
  seed: object | null;
  /** The GRIB message drawn, `null` for a slice panel and while one is to be
   *  picked. The editor moves between messages in place (#1055), so the page
   *  keeps it from then on. */
  messageIndex: number | null;
  /** That message's identity, Rust's fingerprint, `null` when
   *  `messageIndex` is. The saved view names the message by it (#1065). */
  messageKey: string | null;
  /** The file or store the page draws from, which its saved view names so
   *  that a window reload opens the panel on it again (#1065). `null` for
   *  a page whose source has no address to open again. */
  source: ViewSource | null;
  /** Whether a GRIB message in the file can be the drawn one's V component:
   *  another message on its grid (#1856). */
  vOffered: boolean;
  /** What the page starts from when it has no view of its own: the user's
   *  settings (#1062). */
  defaults: MapDefaults | null;
  /** The editor's GRIB groups (#2293), the rows of its list, which the
   *  page's sliders step through; `null` for any other page, and for a file
   *  the reader could not group. */
  groups: PageGroup[] | null;
  /** Set on the editor's page of a file of many fields that opens drawing
   *  its first (#2293): the page's saved view, after a window reload, names
   *  the field to draw instead. */
  opening: boolean;
}

/** A GRIB group as the editor's page holds it (#2292, #2293): Rust's
 *  `MessageGroup`, with what the sliders need. */
export interface PageGroup {
  id: string;
  label: string;
  /** What varies, in Rust's order (member, reference time, forecast,
   *  level), each with its values in order. */
  dimensions: Array<{ kind: string; values: Array<{ label: string; number: number | null; time: string | null }> }>;
  /** The values every message shares, as `dimensions` states them. */
  fixed: Array<{ kind: string; values: Array<{ label: string; number: number | null; time: string | null }> }>;
  /** The messages, each at its position along every dimension. Only the
   *  cells a message fills. */
  cells: Array<{ message: number; at: number[]; validTime: string | null }>;
}

/** Where a message sits among the editor's groups. */
export interface GroupPlace {
  group: number;
  cell: number;
}

/** Every message's group and cell, by message index. */
export function groupPlaces(groups: readonly PageGroup[]): Map<number, GroupPlace> {
  const out = new Map<number, GroupPlace>();
  groups.forEach((g, group) => g.cells.forEach((c, cell) => out.set(c.message, { group, cell })));
  return out;
}

/** Each group's cells by position, built at the first look into it. The
 *  page reads its groups once and never changes them, so an index holds for
 *  as long as its group does. */
const CELL_INDEXES = new WeakMap<PageGroup, Map<string, PageGroup["cells"][number]>>();

/** `g`'s cells by their positions joined, the first of two at one position. */
function cellIndex(g: PageGroup): Map<string, PageGroup["cells"][number]> {
  let index = CELL_INDEXES.get(g);
  if (!index) {
    index = new Map();
    for (const c of g.cells) {
      const key = c.at.join(",");
      if (!index.has(key)) index.set(key, c);
    }
    CELL_INDEXES.set(g, index);
  }
  return index;
}

/** The cell of `g` at `at`, or `undefined` for one no message fills. */
export function cellAt(g: PageGroup, at: readonly number[]): PageGroup["cells"][number] | undefined {
  return cellIndex(g).get(at.join(","));
}

/** A dimension's name on its slider (#2293). A kind a later release adds is
 *  named as it is. */
export function groupDimensionName(kind: string): string {
  switch (kind) {
    case "level": return "Level";
    case "forecast": return "Forecast";
    case "member": return "Member";
    case "reference_time": return "Run";
    default: return kind;
  }
}

/** A valid time as the slider says it: `2026-12-18 00:00 UTC`. A time that
 *  does not read as one is shown as written. */
export function validTimeText(rfc3339: string): string {
  const t = new Date(rfc3339);
  if (Number.isNaN(t.getTime())) return rfc3339;
  const iso = t.toISOString();
  return `${iso.slice(0, 10)} ${iso.slice(11, 16)} UTC`;
}

/** What a group's slider says at position `pos` along dimension `dim`,
 *  with the other sliders where `at` holds them (#2293): the value as Rust
 *  words it (`850 hPa`, `member 7`); a forecast with the valid time of the
 *  message there, which depends on the run; and `missing` where no message
 *  fills the cell. Never an index. */
export function groupStepText(g: PageGroup, dim: number, pos: number, at: readonly number[]): { text: string; missing: boolean } {
  const d = g.dimensions.find((_, i) => i === dim);
  const value = d?.values.find((_, i) => i === pos);
  if (!d || !value) return { text: "", missing: true };
  return stepText(d.kind, value, cellAt(g, moved(at, dim, pos)));
}

/** {@link groupStepText} of a dimension's `value`, with `cell` the cell
 *  there. */
function stepText(kind: string, value: GroupValueOf, cell: PageGroup["cells"][number] | undefined): { text: string; missing: boolean } {
  const valid = kind === "forecast" && cell?.validTime ? ` · ${validTimeText(cell.validTime)}` : "";
  return cell ? { text: value.label + valid, missing: false } : { text: `${value.label} · missing`, missing: true };
}

/** {@link groupStepText}'s text and the shorter forms a slider may show
 *  when its drawer is too narrow for the text beside its name (#2702; the
 *  owner's decision on #2293 question 2: "long time labels may be
 *  shortened to fit"), each once, in the order to try them: the whole text;
 *  each UTC time without its year, then without " UTC", then without both
 *  ({@link shorterTimeForms}); then the value alone, so a forecast drops its
 *  valid time and keeps its lead. A missing cell keeps its "missing". A way
 *  of shortening is offered only where it leaves every step of the dimension, with the other sliders
 *  where `at` holds them, reading differently: a run's year is dropped only
 *  where its runs stay apart without it, so a shortened value never reads as
 *  another step. */
export function groupStepForms(g: PageGroup, dim: number, pos: number, at: readonly number[]): string[] {
  const d = g.dimensions.find((_, i) => i === dim);
  const steps = d ? d.values.map((v, p) => ({ ...stepText(d.kind, v, cellAt(g, moved(at, dim, p))), label: v.label })) : [];
  const own = steps.find((_, p) => p === pos);
  if (!own) return [groupStepText(g, dim, pos, at).text];
  const forms = [own.text];
  for (const shorten of SHORTENINGS) {
    const all = steps.map(shorten);
    if (new Set(all).size === all.length) forms.push(shorten(own));
  }
  return forms.filter((f, i) => forms.indexOf(f) === i);
}

/** A UTC time as {@link validTimeText} and a run's label write it,
 *  `2026-12-18 00:00 UTC`, its seconds where it has them. */
const UTC_TIME = /\b(\d{4})-(\d\d-\d\d \d\d:\d\d(?::\d\d)?) UTC\b/g;

/** The ways {@link groupStepForms} shortens a step, in the order to try
 *  them, which is not always by length: `12-18 06:00 UTC` comes before the
 *  longer `2026-12-18 06:00`. Each leaves a step it does not apply to as it
 *  is. */
const SHORTENINGS: ReadonlyArray<(step: { text: string; missing: boolean; label: string }) => string> = [
  (s) => s.text.replace(UTC_TIME, "$2 UTC"),
  (s) => s.text.replace(UTC_TIME, "$1-$2"),
  (s) => s.text.replace(UTC_TIME, "$2"),
  (s) => (s.missing ? s.text : s.label),
];

/** `text` with each UTC time in it shortened (#2702): without its year,
 *  `12-18 00:00 UTC`; without " UTC", `2026-12-18 00:00`; and without
 *  both, `12-18 00:00`. Empty for a text with no such time. */
export function shorterTimeForms(text: string): string[] {
  if (text.search(UTC_TIME) < 0) return [];
  return SHORTENINGS.slice(0, 3).map((shorten) => shorten({ text, missing: true, label: text }));
}

/** Which positions along `dim` a message fills, with the other sliders
 *  where `at` holds them: the slider marks the rest as missing (#2293). */
export function groupPresence(g: PageGroup, dim: number, at: readonly number[]): boolean[] {
  const d = g.dimensions.find((_, i) => i === dim);
  if (!d) return [];
  return d.values.map((_, pos) => cellAt(g, moved(at, dim, pos)) !== undefined);
}

/** `at` with position `dim` moved to `pos`. */
function moved(at: readonly number[], dim: number, pos: number): number[] {
  return at.map((v, i) => (i === dim ? pos : v));
}

/** One value of a group's dimension, as two groups can share it: a level,
 *  forecast or member by its number, a run by its time. `null` for a value
 *  with neither, which matches nothing. */
function valueKey(kind: string, v: { number: number | null; time: string | null }): string | null {
  if (v.time !== null) return `${kind}:t:${v.time}`;
  if (v.number !== null) return `${kind}:n:${v.number}`;
  return null;
}

type GroupValueOf = PageGroup["dimensions"][number]["values"][number];

/** Whether two groups' values are one value. By number or time; a level by
 *  its label as well, since a layer's number is only its first surface
 *  (0–1000 m and 0–6000 m above ground are both 0), and Rust words a level
 *  the same in every group of a file. Any other kind by its label as well
 *  only where the number alone is `ambiguous`: a forecast's label words a
 *  statistic ("18–24h average"), which a map at +24h still steps with. */
function sameValue(kind: string, a: GroupValueOf, b: GroupValueOf, ambiguous: boolean): boolean {
  const key = valueKey(kind, a);
  return key !== null && key === valueKey(kind, b) && (!(ambiguous || kind === "level") || a.label === b.label);
}

/** Whether more than one of `values` has `value`'s number or time. */
function sharesKey(kind: string, values: readonly GroupValueOf[], value: GroupValueOf): boolean {
  const key = valueKey(kind, value);
  return values.filter((v) => valueKey(kind, v) === key).length > 1;
}

/** The message a picked u or v component moves to when the map steps from
 *  message `from` to `to` in one group (#2293): the message of the
 *  component's own group at the component's position, with each dimension
 *  the step moved set to the value stepped to. What moved is read from the
 *  map's own positions, never from values, so two layers that share a first
 *  surface are still a step. The value is found in the component's group by
 *  `sameValue`, and must be found exactly once. `undefined` when the
 *  component is in no group, the step moved a value the component's group
 *  does not have, or its group has no message there. Then the caller hides
 *  the arrows and says so, rather than keep a pair at another step. */
export function followStep(
  groups: readonly PageGroup[],
  places: ReadonlyMap<number, GroupPlace>,
  from: number,
  to: number,
  component: number,
): number | undefined {
  const a = places.get(from);
  const b = places.get(to);
  const c = places.get(component);
  if (!a || !b || !c || a.group !== b.group) return undefined;
  const g = groups.find((_, i) => i === a.group);
  const own = groups.find((_, i) => i === c.group);
  const before = g?.cells.find((_, i) => i === a.cell);
  const after = g?.cells.find((_, i) => i === b.cell);
  const mine = own?.cells.find((_, i) => i === c.cell);
  if (!g || !own || !before || !after || !mine) return undefined;
  const at = [...mine.at];
  for (const [i, d] of g.dimensions.entries()) {
    const was = before.at.find((_, j) => j === i);
    const now = after.at.find((_, j) => j === i);
    if (was === now) continue;
    const value = d.values.find((_, j) => j === now);
    if (!value) return undefined;
    const ambiguous = sharesKey(d.kind, d.values, value);
    const dim = own.dimensions.findIndex((o) => o.kind === d.kind);
    const theirs = own.dimensions.find((_, j) => j === dim);
    if (theirs) {
      const either = ambiguous || sharesKey(d.kind, theirs.values, value);
      const hits = theirs.values.flatMap((v, j) => (sameValue(d.kind, v, value, either) ? [j] : []));
      if (hits.length !== 1) return undefined;
      at.splice(dim, 1, hits[0]);
      continue;
    }
    // A value the component's group holds fixed must be the one stepped
    // to: a step to a level its group does not have finds nothing.
    const fixed = own.fixed.find((f) => f.kind === d.kind)?.values[0];
    if (!fixed || !sameValue(d.kind, fixed, value, ambiguous)) return undefined;
  }
  return cellAt(own, at)?.message;
}

/** What a newly opened map starts from, from the user's settings (#1062):
 *  the projection, as the picker's option values are spelled, and which of
 *  the coastlines, borders and graticule are on. The page reads it once,
 *  and only when it has no view of its own. */
export interface MapDefaults {
  projection: string;
  coastlines: boolean;
  borders: boolean;
  graticule: boolean;
}

/** What the Vectors row says of a message whose u/v run along its grid's axes
 *  (#241). */
export const GRID_RELATIVE_NOTE = "This file states its components along the grid's axes; they are rotated to true north.";

/** What the Vectors row says when its search for a u/v pair to start on
 *  stopped before it had looked at every pair on the grid (#1048). */
export const VECTOR_SEARCH_NOTE = "This grid has too many fields to look through for a u/v pair. Pick U and V.";

/** What a GRIB editor's render answer carries of the message it drew when the
 *  page asked for another from its list (#1055): what the page was written
 *  with for its first message, which the page then takes in place. */
export interface PickedMessage {
  index: number;
  /** Its identity, Rust's fingerprint, which the saved view names it by
   *  (#1065). */
  key: string;
  subBase: string;
  /** The breadcrumb's crumbs for it (#1057), as `PanelPageData.crumbBase`. */
  crumbBase: string[];
  /** What the page says under its heading of a HEALPix grid drawn turned
   *  (`MessageInfo.gridTurned`, #2103), `null` for any other message. */
  gridTurned: string | null;
  uvRelativeToGrid: boolean;
  /** The grid's answers, as a slice panel's render carries them. */
  grid: {
    label: string | null;
    reprojectable: boolean;
    placed: boolean;
    supports: GridSupport;
    unavailable: UnavailableGroup[];
  };
  /** The message the V component starts on (#1843), `null` for none. */
  vPartner: number | null;
  /** The message the U component starts on (#1048): the u of the pair the
   *  V component starts on, `null` when there is none. */
  uPartner: number | null;
  /** The messages on its grid, itself included: a U and V picked for the
   *  message before are kept when both are among them (#1048). */
  onGrid: number[];
  /** Whether any message can be its V component (#1856). */
  vOffered: boolean;
  /** Whether the search for the pair U and V start on stopped before it had
   *  looked at every pair on the grid (#1048), which the row says. */
  pairSearchCapped: boolean;
}

/** The tooltip of the editor's list toggle, open and closed (#1055). */
export const INVENTORY_HIDE_TITLE = "Hide the list of fields";
export const INVENTORY_SHOW_TITLE = "Show the list of fields";

/** The tooltip of the editor's "Open in New Panel" (#1055). */
export const OPEN_IN_NEW_PANEL_TITLE =
  "Open this field in a panel of its own, beside the editor, to keep it while you look at another";

/** The status while the editor waits for a field to be picked from its list
 *  (#1055): a file of many fields opens with nothing drawn. */
export const PICK_FROM_LIST = "Pick a field from the list to draw it.";

/** The Vectors row's line for a picked pair a group step left with no
 *  message at the step (#2293): its arrows are hidden, not drawn from
 *  another step. `missing` says which of U and V has no message there, and
 *  `names` are the two as the pickers show them (#2389). */
export function heldPairText(missing: readonly [boolean, boolean], names: readonly [string, string]): string {
  const absent = missing[0] && missing[1]
    ? `"${names[0]}" or "${names[1]}"`
    : `"${missing[0] ? names[0] : names[1]}"`;
  return `Arrows hidden: this file has no ${absent} at this step.`;
}

/** What the editor of a file with nothing to draw says (#2293, #2389): only
 *  coordinates, or only variables Fieldglass doesn't read. The list says why
 *  for each. */
export const NOTHING_DRAWABLE = nothingDrawable();

/** The Variable picker's one entry on such a file, disabled (#2293, #1058). */
export const NO_VARIABLE_ENTRY = NOTHING_TO_DRAW_ENTRY;

/** The heading of a GRIB panel whose message is gone from its changed file,
 *  while it waits for one to be picked (#959). */
export const NO_MESSAGE_HEADING = "No message drawn";

/** The heading of a panel whose file can no longer be read, GRIB or slice (#1350). */
export const NO_FIELD_HEADING = "Nothing drawn";

/** The same for a slice panel whose variable is gone (#1230). */
export const NO_VARIABLE_HEADING = "No variable drawn";

/** The drawer toggle's tooltip, open and closed. */
export const DRAWER_HIDE_TITLE = "Hide the controls";
export const DRAWER_SHOW_TITLE = "Show the controls";

/** Whether a target renders a lat/lon window (equirectangular and Web
 *  Mercator): it takes a manual bounds box and shows the Bounds control. The
 *  azimuthal targets frame themselves by preset, and the source view has no
 *  window, so Bounds there would be an inert control. */
export function warpsLatLon(projection: string): boolean {
  return projection === "equirectangular" || projection === "web_mercator";
}

/** Whether a target shows the whole globe (Mollweide, Robinson, Equal
 *  Earth). They share one control, a central meridian, and take no preset
 *  and no bounds. */
export function isWorldProjection(projection: string): boolean {
  return projection === "mollweide" || projection === "robinson" || projection === "equal_earth";
}

/** Everything that decides whether a panel control is shown and usable: the
 *  answers about the field on screen, and the toggles the user set. The page
 *  reads it afresh from its own state each time ({@link controlStates}). */
export interface ControlFacts {
  /** The controls the field's answers rule out (#1036), by key. `compare` is
   *  never one; it is here for {@link ControlFacts.noFieldNamed}. */
  unavailable: readonly string[];
  /** The slice drawn is a cross-section: its axes are not a map (#171). */
  crossSection: boolean;
  /** The heading names no field: a pick is awaited, or the file can't be
   *  read (#1237, #1388). */
  noFieldNamed: boolean;
  /** Nothing to draw: no field named, or a field with no cells (#1425). */
  nothingDrawn: boolean;
  /** No picture on screen, once the panel has had an answer (#1426). */
  noPicture: boolean;
  /** No field is drawn to export (#2309): no picture is on screen once the
   *  panel has had an answer, or the field drawn has no cells. A picture
   *  drawn earlier, shown while another is on its way, still counts as
   *  drawn, and so does the first picture on its way, which an export
   *  waits for (#2142). */
  nothingToExport: boolean;
  /** A slice panel is waiting for a variable to be picked (#1388). */
  awaitingPick: boolean;
  /** A GRIB panel offers the messages of a changed file to pick from (#959). */
  messagesOffered: boolean;
  /** The projection picked: `source`, or a target's name. */
  projection: string;
  /** Color Range is Manual. */
  rangeManual: boolean;
  /** Bounds is Manual. */
  boundsManual: boolean;
  /** The Graticule, Contours and Arrows boxes are ticked. */
  graticule: boolean;
  contours: boolean;
  arrows: boolean;
  /** The GRIB message drawn has no other message on its grid to be its V
   *  component (#1856), which an editor moving between messages meets (#1055). */
  noVComponent?: boolean;
  /** The arrows on screen are of a pair whose file does not plainly state
   *  which way u and v run, on a grid where that changes the arrows, or the
   *  user has picked a frame for them (#2199): the row offers the choice. */
  frameUnsettled?: boolean;
  /** Compare has an operation picked. */
  compare: boolean;
  /** The variable drawn has an axis to plot a line along (#1037). */
  lineAxes: boolean;
  /** The Animate picker lists an axis to step through. */
  animateAxes: boolean;
  /** Log₁₀ has a positive floor to work from: a manual minimum above 0, or
   *  the last render's own minimum above 0. */
  logFloor: boolean;
  /** What {@link ControlFacts.logFloor} was judged on, for the reason Log₁₀
   *  gives while it is disabled (#1058). Left out, the reason names no value. */
  logFloorFrom?: LogFloorFrom;
  /** The field is stored as whole numbers (`VariableInfo.wholeNumbers`,
   *  #1950), so its minimum is written as the color bar writes it. */
  wholeNumbers?: boolean;
}

/** What decided whether Log₁₀ has a positive floor (#1058): the drawn field's
 *  minimum (`null` when it has no values), the minimum typed under a Manual
 *  range, or a refusal of log₁₀ that came with no minimum. */
export type LogFloorFrom =
  | { kind: "data"; min: number | null }
  | { kind: "typed"; min: number }
  | { kind: "refused" };

/** Why Log₁₀ is disabled (#1058), with the value that rules it out where one
 *  is known: `Log scale needs all values > 0; current min −1.800`. The field's
 *  minimum is written as the color bar writes it, a typed one as typed. */
export function logScaleReason(from: LogFloorFrom | undefined, whole?: boolean): string {
  if (from && from.kind === "typed") return "Log scale needs a minimum > 0; manual min " + typesetMinus(String(from.min));
  const needs = "Log scale needs all values > 0";
  if (!from || from.kind === "refused") return needs + "; this field has values ≤ 0";
  if (from.min === null) return needs + "; this field has no values";
  return needs + "; current min " + formatReading(from.min, 4, whole);
}

/** The id of the node that holds a disabled control's reason (#1058), which
 *  the control's `aria-describedby` names. The keyboard path (#1059) can read
 *  a control's reason from the same node. */
export function reasonNodeId(controlId: string): string {
  return controlId + "-reason";
}

/** Why a slice panel's stepper for a dimension of length 1 is disabled
 *  (#1058): there is nothing to step to. */
export function singleSliceReason(dimName: string): string {
  return "Nothing to step: " + dimName + " has only one slice";
}

/** Why Export PNG… and Export CSV… are disabled while no field is drawn
 *  (#2309, owner decision on #2293 question 5). */
export const NOTHING_DRAWN_TO_EXPORT = "Nothing is drawn to export";

/** Why Copy View as JSON and Save View… are disabled while no field is
 *  drawn (#2309). */
export const NOTHING_DRAWN_FOR_VIEW = "Nothing is drawn to make a view of";

/** Where the focus goes when the control holding it is put away because
 *  nothing is drawn (#1426): the first of `ids` that is on screen and
 *  enabled, `null` for none. A disabled control can't take the focus, and
 *  Export PNG is disabled while nothing is drawn (#2309), so it is passed
 *  over rather than leave the focus on the page. */
export function focusFallback(
  ids: readonly string[],
  byId: (id: string) => { shown: boolean; disabled: boolean } | null,
): string | null {
  return ids.find((id) => {
    const el = byId(id);
    return !!el && el.shown && !el.disabled;
  }) ?? null;
}

/** What takes the focus of a control put away while nothing is drawn, in
 *  order: the Variable or Message picker, Export PNG, Compare, and the
 *  drawer's own button, which is always there. */
export const FOCUS_FALLBACK_IDS = ["slice-variable", "message-pick", "export-png", "compare-op", "drawer-toggle"] as const;

/** Why Cancel is disabled once pressed, while the busy line is still up
 *  (#1058). */
export const CANCELING_REASON = "Canceling: waiting for the drawing to stop";

/** What the page does with one control: `hidden` puts it away (the `hidden`
 *  attribute, the page's one way to hide a control), `disabled` leaves it on
 *  screen but not usable, and `reason` says why while that is so (#1058): the
 *  page makes it the control's tooltip and its accessible description.
 *  `reason` is `null` while the control is usable, and for one disabled only
 *  while it is hidden (Play, whose row goes with it); its own tooltip, if
 *  any, is then left as it is or put back. */
export interface ControlState {
  hidden: boolean;
  disabled: boolean;
  reason: string | null;
}

/** Every panel control's state, by element id, as a function of
 *  {@link ControlFacts} alone (#1054): the one place that decides what is
 *  shown, hidden or disabled, so two rules can't trip each other. An id the
 *  page does not have (Animate in a GRIB panel) is skipped there.
 *
 *  A control is hidden when the field can never use it (#1036), when nothing
 *  is drawn for it to act on (#1426), or while the toggle it belongs to is
 *  off (the graticule spacing with Graticule). Hidden, a control keeps its
 *  value. One that is only unavailable for now stays on screen, disabled,
 *  with its reason (Log₁₀, #1058). */
export function controlStates(f: ControlFacts): Record<string, ControlState> {
  const out: Array<[string, ControlState]> = [];
  const put = (id: string, hidden: boolean, disabled = false, reason: string | null = null) => {
    out.push([id, { hidden: hidden, disabled: disabled, reason: reason }]);
  };
  // What a cross-section puts away whatever its answer says (#171): its axes
  // are not a map, so there is nothing to project or overlay.
  const crossHides = ["projection", "resampling", "overlay"];
  // What is put away while the heading names no field (#1237, #1388): a
  // Compare row or Arrows would describe a picture not on screen, from
  // pickers that list the old file's fields.
  const pickHides = ["compare", "arrows"];
  const ruledOut = (key: string) =>
    f.unavailable.includes(key) || (f.crossSection && crossHides.includes(key)) || (f.noFieldNamed && pickHides.includes(key));
  // Rows that act on a field, and go while there is none (#1426).
  const field = (id: string, hidden: boolean) => put(id, hidden || f.nothingDrawn);
  // What acts on a picture, and goes while none is on screen (#1426).
  const picture = (id: string, hidden: boolean) => put(id, hidden || f.noPicture);

  // The exports and views act on the field drawn, and are disabled while
  // none is (#2309). They stay on screen, saying why: the map page is kept
  // for a file with nothing drawable, and the buttons are where the user
  // looks for them once a field is drawn.
  put("export-png", false, f.nothingToExport, f.nothingToExport ? NOTHING_DRAWN_TO_EXPORT : null);
  put("export-csv", false, f.nothingToExport, f.nothingToExport ? NOTHING_DRAWN_TO_EXPORT : null);
  put("copy-view", false, f.nothingToExport, f.nothingToExport ? NOTHING_DRAWN_FOR_VIEW : null);
  put("save-view", false, f.nothingToExport, f.nothingToExport ? NOTHING_DRAWN_FOR_VIEW : null);

  picture("render-area", false);
  picture("zonal-control", ruledOut("zonal"));
  picture("line-control", !f.lineAxes);

  // Data: a slice panel's axis pickers, steppers and Animate row are a
  // variable's nobody picked while a pick is awaited (#1388). The Variable
  // picker stays, to pick from.
  put("slice-y-control", f.awaitingPick);
  put("slice-x-control", f.awaitingPick);
  put("slice-dims", f.awaitingPick);
  put("animate-row", f.awaitingPick || !f.animateAxes);
  put("anim-play", false, f.awaitingPick);
  put("message-pick-row", !f.messagesOffered);

  // Color.
  field("colormap-fieldset", false);
  field("range-fieldset", false);
  put("range-manual-fields", !f.rangeManual);
  put("scale-log", false, !f.logFloor, f.logFloor ? null : logScaleReason(f.logFloorFrom, f.wholeNumbers));

  // Projection. Resampling acts only on a warp: Source paints the array as
  // stored (#1091).
  field("view-row", false);
  put("cross-section-note", !f.crossSection);
  put("projection-control", ruledOut("projection"));
  put("resampling-control", ruledOut("resampling") || f.projection === "source");
  put("preset-ortho", f.projection !== "orthographic");
  put("preset-polar", f.projection !== "polar_stereographic");
  put("preset-world", !isWorldProjection(f.projection));
  field("bounds-fieldset", !warpsLatLon(f.projection));
  put("bounds-manual-fields", !f.boundsManual);

  // Overlays: each field that belongs to a toggle shows while it is on.
  field("overlay-fieldset", ruledOut("overlay"));
  put("graticule-spacing-label", !f.graticule);
  put("contour-layer", ruledOut("contours"));
  put("contour-interval-label", !f.contours);
  put("contours-only-label", !f.contours);
  put("vector-fieldset", ruledOut("arrows") || f.noVComponent === true);
  put("vector-field-u-label", !f.arrows);
  put("vector-field-v-label", !f.arrows);
  put("vector-spacing-label", !f.arrows);
  put("vector-frame-label", !f.arrows || f.frameUnsettled !== true);
  put("vector-note", !f.arrows);
  put("vector-search-note", !f.arrows);

  // Compare: Field B only while an operation is picked (#1715).
  put("compare-fieldset", ruledOut("compare"));
  put("compare-field-b-label", !f.compare);
  put("compare-dims", !f.compare);
  return Object.fromEntries(out);
}

/** Width of the exported PNG (#243).
 *
 *  The image has two things to fit: the map block (raster + colorbar + its
 *  labels) and the title/subtitle header, which is drawn as one unwrapped
 *  line. Sizing on the map block alone clipped the header on any field whose
 *  raster is narrower than its own title — a synthesized spectral grid is
 *  256 px wide, so its reference time ran off the right edge, while a
 *  1440-wide GFS raster hid the defect entirely.
 *
 *  The page script imports it, so the webview runs this exact function
 *  rather than a copy of the rule. */
export function exportCanvasWidth(
  mapBlockW: number,
  headerW: number,
  margin: number,
): number {
  return Math.max(mapBlockW, margin + headerW + margin);
}

/** The height of the footer line under an exported PNG's map (#1528), in
 *  PNG pixels: the map's column ends this far above the bottom margin. */
export const EXPORT_FOOTER_H = 20;

/** The line under an exported PNG's map (#1528): the file, the field (the
 *  heading), the rest of the line under the heading, which holds its level
 *  and time or its slice, the colormap, and the Fieldglass version that
 *  drew it, so a picture passed on says where it came from. `subLine`
 *  opens with the file's name, which is said once. */
export function exportFooter(parts: {
  source: string;
  title: string;
  subLine: string;
  colormap: string;
  reversed: boolean;
  log: boolean;
  version: string;
}): string {
  const lead = parts.source + " · ";
  const rest = parts.source && parts.subLine.startsWith(lead)
    ? parts.subLine.slice(lead.length)
    : parts.subLine === parts.source ? "" : parts.subLine;
  const scale = [parts.reversed ? "reversed" : "", parts.log ? "log₁₀" : ""].filter((s) => !!s).join(", ");
  const colormap = parts.colormap ? `Colormap ${parts.colormap}${scale ? ` (${scale})` : ""}` : "";
  const version = parts.version ? `Fieldglass ${parts.version}` : "Fieldglass";
  return [parts.source, parts.title, rest, colormap, version].filter((s) => !!s).join(" · ");
}

/** How many PNG pixels one raster pixel is drawn as in an export (#1944).
 *
 *  An export draws the raster at one PNG pixel per cell, and the arrows are
 *  laid out in raster pixels, one every few cells and about that far long
 *  (`referenceLength`, the length of a full-speed arrow). On a grid a few
 *  dozen cells across that is an arrow a pixel or two long, drawn with a
 *  stroke at least a pixel and a half wide, so the arrows covered the whole
 *  map and left a gray box. On screen the same raster is drawn larger, so the
 *  arrows have room. An export with arrows now draws the map large enough that
 *  a full-length arrow is at least 12 pixels long, by a whole number so each
 *  cell stays a square block of the raster's own color, and by no more than 16
 *  times or to more than 4096 pixels on a side. When that limit leaves a
 *  full-length arrow under 6 pixels (a big grid with arrows every cell), the
 *  scale stays 1: a larger picture would not make the arrows readable.
 *
 *  Exactly 1 with no arrows (`referenceLength` is `null`) and when the arrows
 *  are long enough already, so every other export is unchanged. */
export function exportMapScale(
  referenceLength: number | null | undefined,
  width: number,
  height: number,
): number {
  if (referenceLength == null || !(referenceLength > 0) || !Number.isFinite(referenceLength)) return 1;
  const wanted = Math.ceil(12 / referenceLength);
  const room = Math.floor(4096 / Math.max(1, width, height));
  const scale = Math.max(1, Math.min(wanted, 16, room));
  return referenceLength * scale < 6 ? 1 : scale;
}

/** Height of the exported PNG's color bar column, which holds the bar and its
 *  labels, or under Contours "only" the contour key (#1842). The column sits
 *  beside the raster and is as tall as it, but three 11px labels need 13px
 *  each, so a raster under 39px tall (a 73 x 12 time cross-section) printed
 *  its labels over each other. A column is laid out at least `least` tall
 *  (39 px, or what the bar asks for, `colorbarExportHeight`: room for a
 *  no-data swatch, #1064, and for the field's round values and its whole
 *  caption, #2675) and the image grows to hold it; one
 *  with neither a bar nor a key, and a raster at least that tall, are
 *  unchanged. Laying the column out larger was chosen over scaling the raster
 *  up: it leaves the field at one PNG pixel per cell, as an export without
 *  arrows draws it (one with arrows may scale it, #1944). The bar and the key
 *  share the rule, so the picture's height does not depend on which of them
 *  is drawn. */
export function exportColumnHeight(rasterH: number, hasColumn: boolean, least = 39): number {
  return hasColumn ? Math.max(rasterH, least) : rasterH;
}

/** How much longer one side of a lat/lon map's raster may be than the other
 *  before it is held (#1251). A map keeps its own shape, so this is far past
 *  the eight a view with no geographic meaning is held to; it only stops a
 *  1 × 720 raster being drawn under a pixel wide. At 48 the tall image is
 *  still a column the page's height over 48 wide, about a dozen pixels. */
export const MAP_MOST_ASPECT = 48;

/** The CSS `aspect-ratio` the image is drawn at for a raster `width × height`
 *  (#1226): empty, which keeps the raster's own aspect, unless one side is
 *  more than `most` (default eight) times the other; then `most` to one,
 *  the long way.
 *
 *  The image fills the panel's width, so a raster 2 wide and 366 tall was
 *  drawn about 775 × 141,000 px, past what the page will paint, and one 366
 *  wide and 2 tall was a strip of rows a pixel or two high. Held to eight to
 *  one, each cell across the short side is a band, and the cells stretch
 *  along it instead of being square. The click maps by fractions of the
 *  image's box, and the overlay scales each axis on its own, so both still
 *  land on the cell drawn. Export PNG writes the raster at its own size.
 *
 *  The panel does not apply the default eight to a lat/lon map
 *  (Equirectangular, Web Mercator), whose raster has its grid's or its Bounds
 *  window's shape, on Web Mercator the window's shape on that map (#2664),
 *  so the image is drawn at the raster's own aspect: it passes {@link MAP_MOST_ASPECT} (48) as `most` instead,
 *  so only an extreme raster (about 1 × 720) is held, to a width a pixel can
 *  show (#1251). So does a view with arrows drawn: they are laid out in
 *  square raster pixels, which a stretch would bend, and up to that limit
 *  there is none (#1251). Whether the
 *  image is then drawn to the page's height rather than across the panel's
 *  width follows from the aspect drawn and the page, not from this (#1252). */
export function displayAspect(width: number, height: number, most = 8): string {
  if (!(width > 0) || !(height > 0)) return "";
  if (height > most * width) return "1 / " + most;
  if (width > most * height) return most + " / 1";
  return "";
}

/** Whether the slice on axes `(yDim, xDim)` is a map — the file's own
 *  horizontal pair — as opposed to a cross-section through any two other axes
 *  (#171).
 *
 *  A file whose horizontal axes are projected (WRF, a satellite swath) detects
 *  neither, and its axes are whatever the picker opened on; those stay maps,
 *  because only the Rust side can say where such a grid sits. A file that names
 *  its latitude and longitude is a map on exactly that pair, in that order: the
 *  transposed pick draws latitude across the columns, which is a plot, not a
 *  map. */
export function isMapSlice(
  yDim: number,
  xDim: number,
  detectedYDim: number | null | undefined,
  detectedXDim: number | null | undefined,
): boolean {
  if (detectedYDim == null || detectedXDim == null) return true;
  return yDim === detectedYDim && xDim === detectedXDim;
}

/** The image axes after the Y (`which` `"y"`) or X axis picker is set to
 *  dimension `dim`, from axes `(yDim, xDim)`.
 *
 *  Picking the dimension the other picker holds swaps the two, so the
 *  transpose draws (#1387). It used to be refused, which left a 2-D variable
 *  no way to swap its axes and a 3-D or 4-D one a detour through a third
 *  dimension. Any other pick moves that axis alone. */
export function pickedAxes(
  which: "y" | "x",
  dim: number,
  yDim: number,
  xDim: number,
): { yDim: number; xDim: number } {
  if (which === "y") return { yDim: dim, xDim: dim === xDim ? yDim : xDim };
  return { yDim: dim === yDim ? xDim : yDim, xDim: dim };
}

/** The map targets the projection picker offers beside the source view, in
 *  picker order. The provider's `PROJECTIONS` must list every one. */
export const MAP_PROJECTIONS: ReadonlyArray<{ value: string; label: string }> = [
  { value: "equirectangular", label: "Equirectangular" },
  { value: "web_mercator", label: "Web Mercator" },
  { value: "orthographic", label: "Orthographic" },
  { value: "polar_stereographic", label: "Polar stereographic" },
  { value: "mollweide", label: "Mollweide" },
  { value: "robinson", label: "Robinson" },
  { value: "equal_earth", label: "Equal Earth" },
];

/** The projection picker's options: the source view, and the map targets
 *  only for a field that can be reprojected.
 *
 *  The source view is left out for a field whose cells as stored are no
 *  picture of it (`supports.sourceView` is `false`), such as an ICON field
 *  placed by its CLAT and CLON, which is a list of cells (#2083). Such a
 *  field reprojects, so the maps are offered in its place. A field that can't
 *  be reprojected keeps the source view whatever it says, so the picker is
 *  never empty.
 *
 *  Built here for the panel's first HTML and again by the panel script each
 *  time a slice render says the answer changed (#822), so the two cannot offer
 *  different lists. `targets` is {@link MAP_PROJECTIONS}, whose labels are
 *  constants. */
export function projectionOptionsHtml(
  targets: ReadonlyArray<{ value: string; label: string }>,
  reprojectable: boolean,
  sourceView: boolean | null | undefined = true,
): string {
  let html = offersSourceView(reprojectable, sourceView) ? '<option value="source">Source projection</option>' : "";
  if (reprojectable) {
    for (const t of targets) html += '<option value="' + t.value + '">' + t.label + "</option>";
  }
  return html;
}

/** Whether the picker offers the source view: every field but one that
 *  reprojects and whose cells as stored are no picture of it (#2083). A
 *  `sourceView` that is not stated is taken as offered. */
export function offersSourceView(reprojectable: boolean, sourceView: boolean | null | undefined): boolean {
  return sourceView !== false || !reprojectable;
}

/** The projection `<select>`, moved to a slice render's answer to whether it
 *  can be reprojected (#822). `offered` is whether the select currently lists
 *  the map targets; the options are rebuilt only when that changes, keeping the
 *  selection where it is still offered and going back to `source` where it is
 *  not — which is what the provider drew it in. Where it is not, the panel
 *  hides the picker and gives the reason in its "Not available for this grid"
 *  line (#1036), and holds the target it moved off for the next slice that
 *  takes it (#1099).
 *
 *  They are rebuilt too when the source view comes or goes: a field whose
 *  cells as stored are a list (`supports.sourceView` is `false`, #2083) offers
 *  the maps alone, and a selection on the source view moves to the first map,
 *  which is what the provider drew it in.
 *
 *  Returns the new `offered`, and whether the selection moved. Takes its
 *  element as an argument, so a test can run it against a stand-in. */
export function applyReprojectable(
  projection: { value: string; innerHTML: string; options: ArrayLike<{ value: string }> } | null,
  sliceGrid: { reprojectable: boolean; supports?: { sourceView?: boolean | null } | null },
  offered: boolean,
  targets: ReadonlyArray<{ value: string; label: string }>,
): { offered: boolean; moved: boolean } {
  const reprojectable = sliceGrid.reprojectable === true;
  const sourceView = sliceGrid.supports?.sourceView;
  let moved = false;
  // The source view comes and goes with a field that is a list of cells
  // (#2083), which the select says by holding it or not.
  const sourceOffered = projection !== null && Array.from(projection.options).some((o) => o.value === "source");
  if (projection && (reprojectable !== offered || offersSourceView(reprojectable, sourceView) !== sourceOffered)) {
    const keep = projection.value;
    projection.innerHTML = projectionOptionsHtml(targets, reprojectable, sourceView);
    const options = Array.from(projection.options);
    const still = options.some((o) => o.value === keep);
    // What the provider drew it in: the source view where it is offered,
    // otherwise the first map.
    projection.value = still ? keep : options.some((o) => o.value === "source") ? "source" : options[0]?.value ?? "source";
    moved = !still;
  }
  return { offered: reprojectable, moved };
}

/** What the picker's choice is held as, when the picker is about to stop
 *  showing it (#1099, #2134). The first one held stands: it is the user's, and
 *  what replaces it is not. `source` is held like a map is: a field that has
 *  no source view (#2083) moves the picker onto a map, and the next field that
 *  takes the source view goes back to it. */
export function holdChoice(held: string | null, value: string | null | undefined): string | null {
  return held === null && typeof value === "string" && value !== "" ? value : held;
}

/** The held choice to put back on the picker, or `null` to leave it. It goes
 *  back where the axes are a map and the picker offers it: a map target also
 *  needs the map targets on offer, the source view only itself (#2134). */
export function releasedChoice(
  held: string | null,
  offers: ReadonlyArray<string>,
  mapsOffered: boolean,
  crossSection: boolean,
): string | null {
  if (held === null || crossSection || !offers.includes(held)) return null;
  return held === "source" || mapsOffered ? held : null;
}

/** The picker and the choice held for it, moved to a slice render's answer
 *  (#822, #1099, #2134): what the answer takes off the picker is held, and a
 *  held choice goes back on once the answer offers it. Returns the new state
 *  and whether the selection moved. Takes its element as an argument, as
 *  {@link applyReprojectable} does. */
export function followSliceGrid(
  picker: { value: string; innerHTML: string; options: ArrayLike<{ value: string }> } | null,
  sliceGrid: { reprojectable: boolean; supports?: { sourceView?: boolean | null } | null },
  state: { held: string | null; mapsOffered: boolean },
  targets: ReadonlyArray<{ value: string; label: string }>,
  crossSection: boolean,
): { held: string | null; mapsOffered: boolean; moved: boolean } {
  const before = picker ? picker.value : "source";
  const next = applyReprojectable(picker, sliceGrid, state.mapsOffered, targets);
  let held = next.moved ? holdChoice(state.held, before) : state.held;
  let moved = next.moved;
  if (picker) {
    const back = releasedChoice(held, Array.from(picker.options, (o) => o.value), next.offered, crossSection);
    if (back !== null) {
      picker.value = back;
      held = null;
      moved = true;
    }
  }
  return { held, mapsOffered: next.offered, moved };
}

/** A panel control a grid can't use (#1036). The panel hides it, rather than
 *  disabling it, and names it in the "Not available for this grid" line under
 *  the grid caption. `longCsv` is the long layout of a slice panel's CSV
 *  export, which the layout prompt leaves out; the rest are on the page.
 *  Resampling goes with the projection: the source view paints one pixel per
 *  cell and never resamples (`TargetKind::Source` in the `fieldglass` crate's
 *  `render.rs`), so a field shown only in it has nothing to resample. It also
 *  goes on a grid whose warp draws nearest whatever is asked (#1225). */
export type UnavailableKey = "projection" | "resampling" | "overlay" | "contours" | "arrows" | "zonal" | "longCsv";

/** Controls a grid can't use for one reason (#1036).
 *
 *  `structural` says the grid itself rules them out. `notYet` says Fieldglass
 *  does not support them for this kind of grid yet. The two tell a user
 *  different things, so the line keeps them apart, structural reasons first. */
export interface UnavailableGroup {
  kind: "structural" | "notYet";
  reason: string;
  controls: Array<{ key: UnavailableKey; label: string }>;
}

/** The "Not available for this grid" line's summary (#1036): every hidden
 *  control by its label, as plain text. Empty when nothing is hidden. */
export function unavailableSummary(groups: ReadonlyArray<UnavailableGroup> | null | undefined): string {
  if (!groups || groups.length === 0) return "";
  const labels: string[] = [];
  for (const g of groups) for (const c of g.controls) labels.push(c.label);
  return "Not available for this grid: " + labels.join(", ");
}

/** The line's list (#1036): one `<li>` per reason, naming the controls that
 *  share it, `data-kind` saying which kind of reason it is.
 *
 *  A reason can carry the file's grid family, so every string is escaped. */
export function unavailableItemsHtml(groups: ReadonlyArray<UnavailableGroup> | null | undefined): string {
  if (!groups) return "";
  const esc = (s: string) =>
    String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
  let items = "";
  for (const g of groups) {
    const names = g.controls.map((c) => esc(c.label));
    items += '<li data-kind="' + esc(g.kind) + '">' + names.join(", ") + ": " + esc(g.reason) + "</li>";
  }
  return items;
}

/** Up to `count` evenly spaced indices along an axis of `length` points, always
 *  including the first and last. Where a cross-section puts its tick labels. */
export function axisTickIndices(length: number, count: number): number[] {
  if (length <= 0) return [];
  if (length === 1) return [0];
  const wanted = Math.max(2, Math.min(count, length));
  const ticks: number[] = [];
  for (let i = 0; i < wanted; i++) {
    ticks.push(Math.round((i * (length - 1)) / (wanted - 1)));
  }
  // Rounding can land two ticks on one index on a short axis.
  return ticks.filter((v, i) => i === 0 || v !== ticks[i - 1]);
}

/** The calendar a CF time is counted on, as {@link cfTimeOrigin} reads it
 *  from the axis's `calendar` (#1033), for {@link cfDayStart} and
 *  {@link cfDateTime}. An instant is milliseconds since 1970-01-01 on that
 *  calendar.
 *
 *  `yearDays` is 0 on the real calendars, where `julianBefore` is the instant
 *  dates turn from Julian to Gregorian: 1582-10-15 on `standard`,
 *  `-Infinity` on `proleptic_gregorian` (every date Gregorian) and
 *  `Infinity` on `julian` (every date Julian). Instants on all three are UTC
 *  milliseconds since the Gregorian 1970-01-01, as a `Date` counts them.
 *
 *  `yearDays` is the length of every year on the calendars that have one
 *  length: 365 on `noleap`, 366 on `all_leap` (with a 29 February) and 360
 *  on `360_day` (twelve months of 30 days). Instants on those count their
 *  own days from their own 1970-01-01, and `julianBefore` is unused. */
export interface CfCalendar {
  julianBefore: number;
  yearDays: number;
}

/** A CF time's origin, read from `units` of the form `<unit> since
 *  <reference>`: `epoch`, the reference as milliseconds since 1970 on its
 *  calendar, `unit`, the milliseconds in one of its units, and the calendar
 *  itself ({@link CfCalendar}). `null` for units that are not a time, a
 *  reference it cannot read, or a calendar it does not count.
 *
 *  The reference is read in UDUNITS' spelling here rather than by Date.parse,
 *  which refuses most of it (#1028): one-digit fields (`1900-1-1`),
 *  fractional or one-digit seconds (`00:00:0.0`, which every NCEP/NCAR
 *  reanalysis file writes), a space or `T` before the time, no time at all,
 *  a signed year (`-100-01-01`), and a zone as `Z`, `UTC`, `GMT` or an
 *  offset in CF 1.12 §4.4.1's four forms, each optionally signed (`-6`,
 *  `5:30`, `0530`, `530`; one with no sign only after a time and a space). A
 *  field out of range (month 13, hour 24, minute 60, second 60) is refused
 *  rather than rolled over, as is an offset past 14:00; both bounds are
 *  UDUNITS-2's, where CF is silent.
 *
 *  `calendar` is the axis's CF `calendar` attribute, `null` for none, which
 *  CF reads as `standard`. The calendars counted are CF 1.12 §4.4.2's, in
 *  any case (#1033): `standard` (or `gregorian`), `proleptic_gregorian`,
 *  `julian`, `noleap` (or `365_day`), `all_leap` (or `366_day`) and
 *  `360_day`. Every other calendar answers `null`, and its times read as
 *  numbers: `none` (no annual cycle), `utc` (which counts leap seconds),
 *  `tai`, and a name a file gives a calendar it defines itself. The engine
 *  counts the same calendars (`fieldglass_core::cf::time`), and hands the
 *  host an axis's dates as `AxisValues.dates`; both are checked against
 *  cftime.
 *
 *  `standard` and `gregorian` are CF 4.4.1's mixed calendar (#1574): Julian
 *  before 1582-10-15, Gregorian from it. A reference before the switch is a
 *  Julian date, and the time from it is counted across the switch as it
 *  elapsed, as cftime counts it; so `hours since 1-1-1` (NCEP/NCAR) starts
 *  two days before the proleptic 0001-01-01. A reference that is no date of
 *  its calendar answers `null`: 1582-10-05 to 1582-10-14 on the mixed
 *  calendar, year 0 or a negative year on it or on `julian` (negative years
 *  are invalid there, and year 0 marks a deprecated climatology, so it is
 *  not dated), 29 February 2001 on `noleap`, 31 February on any calendar. A
 *  negative year is read on the calendars that have one. */
export function cfTimeOrigin(
  units: string | null,
  calendar: string | null,
): { epoch: number; unit: number; julianBefore: number; yearDays: number } | null {
  const named = (calendar || "").trim().toLowerCase() || "standard";
  const rules: [string[], number, number][] = [
    [["standard", "gregorian"], -12219292800000, 0],
    [["proleptic_gregorian"], -Infinity, 0],
    [["julian"], Infinity, 0],
    [["noleap", "365_day"], -Infinity, 365],
    [["all_leap", "366_day"], -Infinity, 366],
    [["360_day"], -Infinity, 360],
  ];
  const rule = rules.find((r) => r[0].indexOf(named) >= 0);
  if (!rule) return null;
  const counted = { julianBefore: rule[1], yearDays: rule[2] };
  // `(.+)` and a trim after, not `(.+?)\s*$`: the lazy form backtracks over
  // trailing whitespace, quadratic in a units attribute a file controls.
  const since = /^\s*(\w+)\s+since\s+(.+)$/i.exec(units || "");
  const perUnit: Record<string, number> = {
    second: 1000, seconds: 1000, sec: 1000, secs: 1000, s: 1000,
    minute: 60000, minutes: 60000, min: 60000, mins: 60000,
    hour: 3600000, hours: 3600000, hr: 3600000, hrs: 3600000, h: 3600000,
    day: 86400000, days: 86400000, d: 86400000,
    week: 604800000, weeks: 604800000,
  };
  const unit = since ? perUnit[since[1].toLowerCase()] : undefined;
  if (!since || !unit) return null;
  let rest = since[2].trim();
  const take = (re: RegExp) => {
    const m = re.exec(rest);
    if (m) rest = rest.slice(m[0].length);
    return m;
  };
  const day = take(/^([+-]?\d{1,4})-(\d{1,2})-(\d{1,2})/);
  const clock = day ? take(/^[T ]+(\d{1,2}):(\d{1,2})/) : null;
  const seconds = clock ? take(/^:(\d{1,2}\.?\d*)/) : null;
  // A zone offset in CF 1.12 §4.4.1's four forms, each optionally signed:
  // the hour alone (`-6`, `+11`), hour and minute (`5:30`, `-06:00`), four
  // digits (`0530`) or three (`530`). One with no sign must follow a time and
  // a space, so a date's stray digits are never a zone.
  const unsigned = !!clock && /^\s/.test(rest);
  rest = rest.trim();
  const zone = /^([+-]?)(?:(\d{1,2}):(\d{1,2})|(\d{1,2})|(\d)(\d\d)|(\d\d)(\d\d))$/.exec(rest);
  const offset = zone && (zone[1] || unsigned)
    ? {
        sign: zone[1] === "-" ? -1 : 1,
        hours: Number(zone[2] || zone[4] || zone[5] || zone[7]),
        minutes: Number(zone[3] || zone[6] || zone[8] || 0),
      }
    : null;
  // Nothing rolls over into the next minute, hour or day: an hour is 0 to
  // 23, as UDUNITS-2 reads one, so 24:00:00 is refused. A second of 60 is
  // refused: CF 1.13 §4.4.3 allows one only on `utc`, which is not counted.
  // An offset is at most 14:00 either way, as UDUNITS-2 allows.
  const hourOf = clock ? Number(clock[1]) : 0;
  const secondsOf = seconds ? Number(seconds[1]) : 0;
  const inRange = !!day && Number(day[2]) >= 1 && Number(day[2]) <= 12 &&
    Number(day[3]) >= 1 && Number(day[3]) <= 31 &&
    (!clock || (hourOf <= 23 && Number(clock[2]) <= 59)) &&
    secondsOf < 60 &&
    (!offset || (offset.minutes <= 59 && offset.hours * 60 + offset.minutes <= 14 * 60));
  if (!day || !inRange || !(rest === "" || /^(Z|UTC|GMT)$/i.test(rest) || offset)) return null;
  const year = Number(day[1]);
  const month = Number(day[2]);
  // A date of its calendar reads back as itself. One that is not, such as
  // 1582-10-10 on the mixed calendar, 2001-02-29 on noleap or a 31 February,
  // comes back as another day; one in a year no date has, such as year 0 or
  // a negative year on julian or standard, comes back as none.
  const pad = (n: number, width: number) => String(n).padStart(width, "0");
  const start = cfDayStart(year, month, Number(day[3]), counted);
  const read = cfDateTime(start, counted);
  const written = (year < 0 ? "-" : "") + pad(Math.abs(year), 4) + "-" + pad(month, 2) + "-" + pad(Number(day[3]), 2);
  if (!read || read.slice(0, written.length) !== written) return null;
  // The seconds to the millisecond, as the engine reads them.
  let epoch = start + (clock ? hourOf * 3600000 + Number(clock[2]) * 60000 : 0) + Math.round(secondsOf * 1000);
  if (offset) {
    // `+05:30` is 5 h 30 min ahead of UTC, so its midnight is earlier.
    epoch -= offset.sign * (offset.hours * 60 + offset.minutes) * 60000;
  }
  return { epoch: epoch, unit: unit, julianBefore: counted.julianBefore, yearDays: counted.yearDays };
}

/** The instant (milliseconds since 1970 on the calendar,
 *  {@link CfCalendar}) that the day `year-month-date` (`month` from 1)
 *  begins, on a CF time's `calendar` ({@link cfTimeOrigin}).
 *
 *  On a calendar of fixed-length years (`yearDays`), the days of the years
 *  and months before it. On the real calendars, the Julian date of that name
 *  where it falls before `julianBefore`, the Gregorian one otherwise. So
 *  1582-10-04 is the Julian day, and 1582-10-15 the Gregorian day after it,
 *  on the mixed calendar; `-Infinity` makes every date Gregorian, and
 *  `Infinity` every date Julian. A date the calendar does not have is
 *  another day: one the mixed calendar skips (1582-10-05 to 1582-10-14) is
 *  its Gregorian day, before the switch, and 2001-02-29 on `noleap` is 1
 *  March. Callers refuse or never ask for those. The inverse of
 *  {@link cfDateTime}, for a whole day. */
export function cfDayStart(year: number, month: number, date: number, calendar: CfCalendar): number {
  const dayLength = 86400000;
  if (calendar.yearDays > 0) {
    // Days in month `m` (from 1): all 30 on 360_day, and February's 28 or 29
    // the year's length less the other eleven months' 337.
    const monthDays = (m: number) =>
      calendar.yearDays === 360 ? 30 : m === 2 ? calendar.yearDays - 337 : m === 4 || m === 6 || m === 9 || m === 11 ? 30 : 31;
    let days = (year - 1970) * calendar.yearDays + date - 1;
    for (let m = 1; m < month; m++) days += monthDays(m);
    return days * dayLength;
  }
  const julianBefore = calendar.julianBefore;
  const at = new Date(0);
  // setUTCFullYear, since Date.UTC reads a year below 100 as 19xx.
  at.setUTCFullYear(year, month - 1, date);
  // A Julian date is the Gregorian date of the same name moved by the days
  // the two calendars differ by then: two earlier in year 1, ten later by
  // 1582. That is the difference of their day numbers, the year counted
  // from March so a leap day ends it.
  const y = year + 4800 - (month < 3 ? 1 : 0);
  const julian = at.getTime() + (Math.floor(y / 100) - Math.floor(y / 400) - 38) * dayLength;
  return julian < julianBefore ? julian : at.getTime();
}

/** The date and time of the instant `t` (milliseconds since 1970 on the
 *  calendar, {@link CfCalendar}) as `YYYY-MM-DDTHH:MM:SS`, on a CF time's
 *  `calendar` as {@link cfTimeOrigin} gives it (#1033). On the real
 *  calendars that is the Julian calendar before `julianBefore` and the
 *  Gregorian one from it (#1574). A year before 0 is written with a `-`,
 *  `-0001-12-31T00:00:00`, as the engine writes `AxisValues.dates`. `null`
 *  for an instant outside the Date range, a year with no four-digit form
 *  (past 9999 or before -9999), or a year before 1 on the Julian calendar,
 *  where CF makes negative years invalid and year 0 marks a deprecated
 *  climatology, so it is not dated. */
export function cfDateTime(t: number, calendar: CfCalendar): string | null {
  const at = new Date(t);
  if (!Number.isFinite(at.getTime())) return null;
  const dayLength = 86400000;
  const pad = (n: number, width: number) => String(n).padStart(width, "0");
  if (calendar.yearDays > 0) {
    // As cfDayStart counts them: all 30 on 360_day, and February the rest.
    const monthDays = (m: number) =>
      calendar.yearDays === 360 ? 30 : m === 2 ? calendar.yearDays - 337 : m === 4 || m === 6 || m === 9 || m === 11 ? 30 : 31;
    const days = Math.floor(t / dayLength);
    const year = 1970 + Math.floor(days / calendar.yearDays);
    let left = days - (year - 1970) * calendar.yearDays;
    let month = 1;
    while (month < 12 && left >= monthDays(month)) {
      left -= monthDays(month);
      month++;
    }
    if (year < -9999 || year > 9999) return null;
    const time = new Date(t - days * dayLength).toISOString().slice(10, 19);
    return (year < 0 ? "-" : "") + pad(Math.abs(year), 4) + "-" + pad(month, 2) + "-" + pad(left + 1, 2) + time;
  }
  const julianBefore = calendar.julianBefore;
  if (!(t < julianBefore)) {
    // Gregorian, so year 0 and the years before it are dates (only on
    // proleptic_gregorian: the mixed calendar is Gregorian only from 1582).
    // toISOString writes those as `-000001`, so the date is put together.
    const year = at.getUTCFullYear();
    if (year < -9999 || year > 9999) return null;
    return (year < 0 ? "-" : "") + pad(Math.abs(year), 4) + "-" + pad(at.getUTCMonth() + 1, 2) + "-" +
      pad(at.getUTCDate(), 2) + at.toISOString().slice(-14, -5);
  }
  const days = Math.floor(t / dayLength);
  // The Julian calendar date of the day's Julian day number (1970-01-01 is
  // 2440588), by the Julian half of Richards' algorithm.
  const c = days + 2440588 + 32082;
  const d = Math.floor((4 * c + 3) / 1461);
  const e = c - Math.floor((1461 * d) / 4);
  const m = Math.floor((5 * e + 2) / 153);
  const date = e - Math.floor((153 * m + 2) / 5) + 1;
  const month = m + 3 - 12 * Math.floor(m / 10);
  const year = d - 4800 + Math.floor(m / 10);
  if (year < 1 || year > 9999) return null;
  const clock = new Date(t - days * dayLength).toISOString().slice(10, 19);
  return pad(year, 4) + "-" + pad(month, 2) + "-" + pad(date, 2) + clock;
}

/** One axis value as a tick label. A CF time (`units` of the form
 *  `<unit> since <reference>`, read by {@link cfTimeOrigin}) becomes a date,
 *  since `481140 minutes` is not a label anyone can read; everything else,
 *  and a time whose reference cannot be read, is the number, trimmed. A time
 *  is counted on its `calendar`, the axis's CF `calendar` attribute (#1033,
 *  see {@link cfTimeOrigin}): `360 days since 2000-01-01` is `2001-01-01` on
 *  `360_day`. One on a calendar that is not counted, such as `none`, is the
 *  number. A time on `standard` or `gregorian` before 1582-10-15 is its
 *  Julian date (#1574, see {@link cfDateTime}).
 *
 *  `decimals` is the least a number is written to beside its neighbors, as
 *  {@link axisDecimals} finds it for a set of ticks or an axis's points
 *  (#1459): ticks a step of `0.05` apart read `101325.05`, not `101325`. It
 *  only ever adds figures, so a label that already reads its value is
 *  unchanged. On a CF time `decimals` is 1 when the axis steps by under a
 *  minute, and the label then carries its seconds, `2023-11-14 22:13:20`
 *  (#1462); a time off a whole minute carries them whatever `decimals` is.
 *  When the axis steps by under a second, `decimals` is 1 plus the digits
 *  of a second its steps need, up to three (a Date has milliseconds and no
 *  finer), and every label carries that many: `00:00:00.5`, `00:00:01.0`
 *  (#1481). Without them, nothing is written finer than a second. */
export function formatAxisValue(
  value: number,
  units: string | null,
  decimals: number,
  calendar: string | null,
): string {
  if (!Number.isFinite(value)) return "";
  const origin = cfTimeOrigin(units, calendar);
  if (origin) {
    // To the nearest second, or to the fraction of one the axis needs
    // (`decimals` of 2 or more, see axisDecimals): a value a rounding error
    // short of a minute reads as that minute. An instant past the Date range,
    // or outside the years with a YYYY-MM-DD form, has no date to show.
    const fraction = Math.min(3, decimals - 1);
    const step = fraction > 0 ? Math.pow(10, 3 - fraction) : 1000;
    const rounded = Math.round((origin.epoch + value * origin.unit) / step) * step;
    const whole = Math.floor(rounded / 1000) * 1000;
    const signed = cfDateTime(whole, origin);
    if (signed) {
      // A year before 0 keeps its `-` (ASCII, where a number's is U+2212).
      const iso = signed.charAt(0) === "-" ? signed.slice(1) : signed;
      const date = signed.slice(0, signed.length - iso.length) + iso.slice(0, 10);
      // Seconds when the axis steps by under a minute (`decimals` is 1 or
      // more, see axisDecimals), or the time falls off a whole minute
      // (#1462). Then every label on the axis has them, a midnight too.
      if (decimals > 0 || iso.slice(17, 19) !== "00") {
        const tenths = fraction > 0 ? "." + String(rounded - whole).padStart(3, "0").slice(0, fraction) : "";
        return date + " " + iso.slice(11, 19) + tenths;
      }
      const time = iso.slice(11, 16);
      return time === "00:00" ? date : date + " " + time;
    }
  }
  // Six significant digits, then back through `Number` to drop the padding
  // `toPrecision` adds: a coordinate array carries float noise
  // (`0.30000000004`), and a tick label should show neither that, nor `0.000`
  // for zero, nor `1013` for a pressure level of `1013.25`. A whole part of
  // more than six digits is kept in full (#1432): a tick at `1963535` must not
  // read `1963540`. Signed the way the line plot's caption is (#1043).
  // `decimals` raise the figures to what the neighbors need (#1459), within
  // `toPrecision`'s 100.
  const size = Math.abs(value);
  const apart = decimals > 0 && size > 0 && size < 1e21 ? Math.floor(Math.log10(size)) + 1 + decimals : 0;
  const figures = Math.min(100, Math.max(readingFigures(value, 6), apart));
  return typesetMinus(String(Number(value.toPrecision(figures))));
}

/** The decimals that write each of `values` apart from the others (#1459):
 *  enough that the closest two round to different text, and, where up to
 *  two more write every value exactly, those. So ticks a step of `0.05`
 *  apart take two decimals, and so do ticks a step of `0.25` apart, which
 *  one decimal would keep apart but not read as themselves (`1700000000.25`
 *  is not `1700000000.3`). Points off a round step, such as float32
 *  coordinates, take only the decimals that keep them apart. `0` for fewer
 *  than two distinct finite values, or for values a whole number or more
 *  apart.
 *
 *  Given the axis's `units` and `calendar`, a CF time labeled with dates
 *  ({@link datedAxis}) instead answers `1` when its closest two values are
 *  under a minute apart, or any value is off a whole minute, `0` otherwise
 *  (#1462): the flag {@link formatAxisValue} reads to write seconds. When the
 *  closest two are under a second apart it answers `1` plus the digits of a
 *  second that write them apart, and exactly where up to two more do, at
 *  most `4` for milliseconds (#1481): `[0, 0.5, 1]` answers `2`, `[0, 0.25]`
 *  `3`. Gaps that round to 0 ms, under half a millisecond, are float noise. The
 *  number-axis search does not otherwise apply to a date. A time with no date at an end is labeled with numbers, and takes
 *  the number search like any other (#1593). */
export function axisDecimals(
  values: ReadonlyArray<number>,
  units: string | null,
  calendar: string | null,
): number {
  const sorted = values.filter((v) => Number.isFinite(v)).sort((a, b) => a - b);
  let gap = Infinity;
  sorted.reduce((previous, v) => {
    if (v - previous > 0 && v - previous < gap) gap = v - previous;
    return v;
  }, Infinity);
  const origin = cfTimeOrigin(units, calendar);
  const ends = sorted.slice(0, 1).concat(sorted.slice(-1));
  if (origin && datedAxis({ coordinates: ends, units: units, calendar: calendar })) {
    // Measured as the formatter rounds, to the second: a minute apart in
    // `days since 1850` is 59.9999996 s of float noise, not a fine axis. Any
    // value off a whole minute turns seconds on for the whole axis, so one
    // axis never mixes `00:03` with `00:01:30` (#1392's one form).
    const offMinute = sorted.some((v) => Math.round((origin.epoch + v * origin.unit) / 1000) % 60 !== 0);
    // Under a second, the fraction the closest two need to read apart,
    // and up to two more digits where those write every value exactly.
    // A gap that rounds to 0 ms (under half a millisecond) is float noise, such as 1e-12 days.
    const instants = sorted.map((v) => origin.epoch + v * origin.unit);
    let closest = Infinity;
    instants.reduce((previous, t) => {
      // Whole milliseconds: a second in `days since` units measures 999.999.
      const apart = Math.round(t - previous);
      if (apart >= 1 && apart < closest) closest = apart;
      return t;
    }, -Infinity);
    if (closest < 1000) {
      const needed = Math.min(3, Math.ceil(-Math.log10(closest / 1000) - 1e-9));
      const exactTo = (d: number) => {
        const step = Math.pow(10, 3 - d);
        return instants.every((t) => Math.abs(t - Math.round(t / step) * step) < 0.01);
      };
      for (let d = needed; d <= Math.min(3, needed + 2); d++) if (exactTo(d)) return 1 + d;
      return 1 + needed;
    }
    return Math.round((gap * origin.unit) / 1000) < 60 || offMinute ? 1 : 0;
  }
  if (!(gap < 1)) return 0;
  // Two values `gap` apart round apart at a resolution of `gap` or finer.
  // Capped so the two tried past it stay inside `toFixed`'s 100.
  const apart = Math.min(98, Math.ceil(-Math.log10(gap) - 1e-9));
  const exact = (d: number) => sorted.every((v) => Math.abs(v) >= 1e21 || Number(v.toFixed(d)) === v);
  for (let d = apart; d <= apart + 2; d++) if (exact(d)) return d;
  return apart;
}

/** The probe's position, written with the decimals the grid needs (#1466):
 *  at least two, and more when `step` (the degrees between the cell and its
 *  neighbors, {@link ProbeResult.cellStep}) is finer than a hundredth. A probed
 *  point is a pixel, not the cell's center, so two points a cell apart can lie a
 *  little under one step apart; the last digit is kept to half a step or less
 *  so they still read apart. That is three decimals for a 0.01 degree grid
 *  (MRMS) and four for 0.001, and two for 0.1, 0.125, 0.0625, 0.25 and 0.05.
 *  The step is a spacing, not a value to be written exactly, so a step of 0.125
 *  does not ask for three decimals the way a tick would. Local to the probed
 *  cell, so a lookup or projected grid whose spacing varies gives each cell its
 *  own. No step (off-grid, or a grid with no forward map) reads two decimals,
 *  as before. Stops at eight, about a millimetre. */
export function formatLatLon(lat: number | null, lon: number | null, step: number | null = null): string {
  if (lat == null || lon == null) return "";
  const decimals =
    step != null && step > 0 ? Math.min(8, Math.max(2, Math.ceil(-Math.log10(step / 2) - 1e-9))) : 2;
  return (
    Math.abs(lat).toFixed(decimals) + "°" + (lat >= 0 ? "N" : "S") + ", " +
    Math.abs(lon).toFixed(decimals) + "°" + (lon >= 0 ? "E" : "W")
  );
}

/** The notes that are set, each by {@link noteLine}, as one line: a sentence
 *  after another, with the full stop a note ends in taken off before the
 *  `. ` that joins it, so two never run together as `fine.. `. A line with
 *  any note ends with exactly one full stop, whichever note is last (#1677). */
export function joinNotes(notes: (string | null | undefined)[]): string {
  const lines = notes.filter((note) => note).map(noteLine);
  const joined = lines.map((line) => (line.endsWith(".") ? line.slice(0, -1) : line)).join(". ");
  return lines.length > 0 ? joined + "." : joined;
}

/** A reader's note as a line of its own (#1604): trimmed, its first letter a
 *  capital, and empty for none. A reason Rust writes starts in lower case,
 *  `attribute "long_name" not read: ...`, so it can follow other text; shown
 *  alone, it starts a sentence.
 *
 *  A note names attributes, and a name can run to 64 KiB, so a note past
 *  16,384 UTF-16 code units (the metadata page's `ATTR_FULL_LIMIT`, which a
 *  test holds it to) keeps its start and its last 256 code units, which hold
 *  the reason, with `…` between. Neither cut splits a surrogate pair. */
export function noteLine(note: string | null | undefined): string {
  const limit = 16_384;
  const tail = 256;
  let text = (note || "").trim();
  if (text.length > limit) {
    let end = limit - tail - 3;
    const last = text.charCodeAt(end - 1);
    if (last >= 0xd800 && last <= 0xdbff) end -= 1;
    let start = text.length - tail;
    const first = text.charCodeAt(start);
    if (first >= 0xdc00 && first <= 0xdfff) start += 1;
    text = text.slice(0, end) + " … " + text.slice(start);
  }
  return text.charAt(0).toUpperCase() + text.slice(1);
}

/** Units as a reader sees them after a value: trimmed, and empty for none. CF's
 *  dimensionless unit `"1"` (sigma and s coordinates, ratios) reads as none,
 *  since `0.995 1` is a number and a stray digit. Only exactly `1` after
 *  trimming is dropped; `1e-3` and `100 1` are real units and stay. */
export function displayUnits(units: string | null | undefined): string {
  const text = (units || "").trim();
  return text === "1" ? "" : text;
}

/** The mark a slice stepper shows at an index whose coordinate is missing
 *  (#2535). */
export const COORDINATE_GAP = "\u2013";

/** The axis a label is read from: its coordinates, `units` and `calendar`,
 *  why its times are not dates, and whether it is vertical. */
export interface LabeledAxis {
  coordinates: ReadonlyArray<number> | null;
  units: string | null;
  calendar: string | null;
  notDated?: string | null;
  vertical?: Vertical | null;
}

/** An axis with gaps as {@link gappedAxis} gives it. */
export type GappedAxis = LabeledAxis & { coordinates: number[]; vertical: Vertical | null };

/** An axis's coordinate at `index` as {@link formatCoordinate} writes it,
 *  or `null`, to the decimals `decimalsOf` gives the whole axis (the slice
 *  stepper's own path, #1041). A CF time takes the flag that writes its
 *  seconds when its steps are under a minute (#1462), and reads as numbers
 *  when its axis has no date at an end (#1593). A value that is not finite
 *  counts toward neither the decimals nor the ends, and has no label. */
export function axisCoordinateLabel(
  axis: LabeledAxis,
  index: number,
  decimalsOf: (values: ReadonlyArray<number>, units: string | null, calendar: string | null) => number = axisDecimals,
): string | null {
  const values = axis.coordinates;
  if (!values || !(index >= 0 && index < values.length)) return null;
  const dated = datedAxis(axis);
  const decimals = decimalsOf(values, dated ? axis.units : null, axis.calendar);
  // `index` is checked against `values` above.
  // eslint-disable-next-line security/detect-object-injection
  return formatCoordinate(values[index], axis.units, decimals, axis.calendar, dated) || null;
}

const gappedAxes = new WeakMap<CoordinatesWithGaps, GappedAxis>();

/** An axis with gaps (`AxisValues.coordinatesWithGaps`, #2535) as the
 *  axis {@link axisCoordinateLabel} reads: `NaN` at each gap, so a gap
 *  counts toward neither the decimals nor the ends, and the labeling
 *  attributes it carries. A `calendarNotDated` stands in for `notDated`, as
 *  the host's `axisNotDated` does it on a whole axis (#1645), and its
 *  `vertical` comes with it (#2559). The same object for the same axis, so
 *  a memo keyed on its coordinates holds. */
export function gappedAxis(gaps: CoordinatesWithGaps): GappedAxis {
  const kept = gappedAxes.get(gaps);
  if (kept) return kept;
  const axis = {
    // `i` indexes `mask`, which is one entry per index, as `values` is.
    // eslint-disable-next-line security/detect-object-injection
    coordinates: gaps.values.map((v, i) => (gaps.mask[i] === 1 ? v : NaN)),
    units: gaps.units,
    calendar: gaps.calendar,
    notDated: gaps.calendarNotDated || gaps.notDated,
    vertical: gaps.vertical ?? null,
  };
  gappedAxes.set(gaps, axis);
  return axis;
}

/** One coordinate of an axis with gaps as the slice stepper states it: the
 *  label the same axis would have with every coordinate
 *  ({@link axisCoordinateLabel} over {@link gappedAxis}), {@link
 *  COORDINATE_GAP} at a gap, and `null` past the axis. */
export function gappedCoordinate(
  gaps: CoordinatesWithGaps,
  index: number,
  decimalsOf: (values: ReadonlyArray<number>, units: string | null, calendar: string | null) => number = axisDecimals,
): string | null {
  const axis = gappedAxis(gaps);
  if (!(index >= 0 && index < axis.coordinates.length)) return null;
  // eslint-disable-next-line security/detect-object-injection
  if (!Number.isFinite(axis.coordinates[index])) return COORDINATE_GAP;
  return axisCoordinateLabel(axis, index, decimalsOf);
}

/** The axis a cross-section's rails, their caption and the section's
 *  orientation read (#2559): an axis with every coordinate as it is, one
 *  with gaps as {@link gappedAxis} gives it, `NaN` at each gap, and one
 *  with neither as it is. `null` or `undefined` as given. */
export function shownAxis(
  axis: AxisValues | null | undefined,
): (AxisValues | GappedAxis) | null | undefined {
  const gaps = axis && !axis.coordinates && axis.coordinatesWithGaps;
  return gaps ? gappedAxis(gaps) : axis;
}

/** One coordinate value as the slice controls and the subtitle state it
 *  (#1041): the axis label {@link formatAxisValue} writes, with the axis's
 *  units after it, `500 millibar`. A CF time reads as its date alone,
 *  `2024-01-15`; a time whose reference cannot be read stays a number and
 *  keeps its units, `1963872 hours since …`, so it is never a bare count, and
 *  so does a time on a calendar that is not counted (#1033), `360 days since
 *  2000-01-01` on `none`. `decimals` is the axis's {@link axisDecimals}, so
 *  two steps of the axis never read alike (#1459); for a CF time it is the
 *  flag that writes seconds (#1462), and the digits of a second an axis
 *  stepping by under one needs (#1481). `dated` is `false` for a time whose
 *  axis is labeled with numbers ({@link datedAxis}, #1593): every value of
 *  it then reads as a number with its units, a value that has a date too,
 *  as the axis's ticks do. */
export function formatCoordinate(
  value: number,
  units: string | null,
  decimals: number,
  calendar: string | null,
  dated = true,
): string {
  const text = formatAxisValue(value, dated ? units : null, decimals, calendar);
  const shown = displayUnits(units);
  // A date starts `YYYY-MM-DD`, or `-YYYY-MM-DD` before year 0; a number's
  // minus signs are U+2212, so no number reads that way.
  const date = /^-?\d{4}-\d\d-\d\d/.test(text);
  return text !== "" && !date && shown ? text + " " + shown : text;
}

/** One dimension a slice holds still, as {@link composeSliceNote} takes it:
 *  its name, the index held, how many the dimension has, and the coordinate
 *  there as {@link formatCoordinate} writes it, `null` for an axis with no
 *  coordinates. */
export interface SliceNotePart {
  name: string;
  index: number;
  length: number;
  coordinate: string | null;
}

/** Where `index` stands along a dimension of length `len`, counted from 1 as
 *  a GRIB slider says it, `(2 of 5)` (#2422). The hint beside a stepper, and
 *  the slice note for an axis with no coordinates. */
export function slicePlace(index: number, len: number): string {
  return len <= 1 ? "(only slice)" : "(" + (index + 1) + " of " + len + ")";
}

/** The slice a map shows, for the panel subtitle and so the exported PNG
 *  (#1041): each held dimension by name and coordinate, `time 2024-01-15 ·
 *  level 500 millibar`, or by its {@link slicePlace} where the file gives the
 *  axis no coordinates, `phony_dim_0 (4 of 5)`. A Compare map adds where Field B
 *  differs from it, `Field B at level 850 millibar`. Empty when nothing is
 *  held. */
export function composeSliceNote(
  parts: ReadonlyArray<SliceNotePart>,
  partsB: ReadonlyArray<SliceNotePart> | null,
): string {
  const { held, fieldB } = sliceNoteParts(parts, partsB);
  return [...held, fieldB].filter((s) => !!s).join(" · ");
}

/** {@link composeSliceNote}'s pieces apart: each held dimension's phrase,
 *  which the breadcrumb (#1057) makes a crumb each, and the Field B note,
 *  `null` when there is none, which is no place in the file and so follows
 *  the trail. */
export function sliceNoteParts(
  parts: ReadonlyArray<SliceNotePart>,
  partsB: ReadonlyArray<SliceNotePart> | null,
): { held: string[]; fieldB: string | null } {
  const one = (p: SliceNotePart) => p.name + " " + (p.coordinate !== null ? p.coordinate : slicePlace(p.index, p.length));
  let fieldB: string | null = null;
  if (partsB) {
    const differ = partsB.filter((b, i) => {
      const [a] = parts.slice(i, i + 1);
      return !a || a.index !== b.index;
    });
    if (differ.length > 0) fieldB = "Field B at " + differ.map(one).join(", ");
  }
  return { held: parts.map(one), fieldB };
}

/** The separator between two crumbs of the header's breadcrumb (#1057), a
 *  single right-pointing angle quotation mark between spaces. */
export const CRUMB_SEPARATOR = " › ";

/** The header's breadcrumb (#1057): where the field on screen is, from the
 *  file or store down, `ERA5.nc › air › level 850 millibar › time
 *  2024-01-01`, then the notes about the picture that are no place in the
 *  file (a Compare map's Field B, a band limit) after a dot. Empty crumbs and
 *  notes are left out. */
export function composeBreadcrumb(
  crumbs: ReadonlyArray<string | null | undefined>,
  notes: ReadonlyArray<string | null | undefined> = [],
): string {
  const trail = crumbs.filter((s) => !!s).join(CRUMB_SEPARATOR);
  return [trail, ...notes].filter((s) => !!s).join(" · ");
}

/** The dimensions a slice holds still, as {@link composeSliceNote} and the
 *  export name ({@link composeExportName}) state them: every dimension but
 *  the two image axes, by its name in `dims`, at its index in `sliceIndices`, with
 *  the coordinate there as {@link formatCoordinate} writes it, or `null` where
 *  the axis has none. `axisOf(dim)` gives an axis's values, `null` for none,
 *  or `undefined` while they are not yet known, which makes the answer `null`
 *  so a slice is never named by index and then by value.
 *
 *  Each coordinate takes its axis's {@link axisDecimals} (#1459), through
 *  `decimalsOf`, which the page passes a cache of so an animation does not
 *  sort the axis every frame. A CF time takes the flag that writes its
 *  seconds when the axis steps by under a minute (#1462). A time with no
 *  date at an end reads as numbers, as its ticks do ({@link datedAxis},
 *  #1593).
 *
 *  An axis with gaps (`coordinatesWithGaps`) names a written index as the
 *  slice stepper does ({@link gappedCoordinate}), and a gap by its place,
 *  as an axis with no coordinates, so no name holds the stepper's dash
 *  (#2559). */
export function heldSliceParts(
  dims: ReadonlyArray<{ name: string; length: number }>,
  slice: { yDim: number; xDim: number; sliceIndices: ReadonlyArray<number> },
  axisOf: (
    dim: number,
  ) =>
    | (Pick<AxisValues, "coordinates" | "units" | "calendar"> & {
        notDated?: string | null;
        coordinatesWithGaps?: CoordinatesWithGaps | null;
      })
    | null
    | undefined,
  decimalsOf: (values: ReadonlyArray<number>, units: string | null, calendar: string | null) => number = axisDecimals,
): SliceNotePart[] | null {
  const out: SliceNotePart[] = [];
  let known = true;
  dims.forEach(({ name, length }, i) => {
    if (i === slice.yDim || i === slice.xDim) return;
    const axis = axisOf(i);
    if (axis === undefined) known = false;
    const [held] = slice.sliceIndices.slice(i, i + 1);
    const index = held || 0;
    const gaps = axis && !axis.coordinates && axis.coordinatesWithGaps;
    if (gaps) {
      const text = gappedCoordinate(gaps, index, decimalsOf);
      out.push({ name: name, index: index, length: length, coordinate: text !== COORDINATE_GAP ? text : null });
      return;
    }
    const [value] = axis && axis.coordinates ? axis.coordinates.slice(index, index + 1) : [];
    // A time that is not dated takes the number search (#1687).
    const dated = datedAxis(axis);
    const decimals = axis && axis.coordinates ? decimalsOf(axis.coordinates, dated ? axis.units : null, axis.calendar) : 0;
    const text = axis && value !== undefined ? formatCoordinate(value, axis.units, decimals, axis.calendar, dated) : "";
    out.push({ name: name, index: index, length: length, coordinate: text || null });
  });
  return known ? out : null;
}

/** A number's text with a true minus sign (U+2212) for each hyphen, as a tick
 *  label and the line plot's caption write it (#1037, #1043): `−90`, not
 *  `-90`, and `1.5e−7`. A value that reads as zero is not negative, so `-0`
 *  and `-0.0` lose the sign. For a number's text only: a date's hyphens are
 *  not minus signs. */
export function typesetMinus(text: string): string {
  return (Number(text) === 0 ? text.replace(/^-/, "") : text).replace(/-/g, "−");
}

/** The significant figures a field value is read to (#1432): at least
 *  `least`, and its whole part in full below 2^53, so no digit of it is lost
 *  to rounding or to an exponent. With five figures alone, `1963512` and
 *  `1963536`, two time bounds a day apart in hours, both read `1.9635e+6`.
 *  A time in seconds or milliseconds since 1970, `1700003600` or
 *  `1700000000000`, reads as itself. A fraction of a billion or more keeps
 *  its whole part and one decimal, so times half a second apart read apart:
 *  `1700000000.5` and `1700000001` read `1700000000.5` and `1700000001`,
 *  not both `1.7000e+9` (#1450). Past 2^53 not every whole number is a
 *  double, so the exponent form stays. A value that rounds below
 *  10^`least` is read to `least` figures exactly as before, so a
 *  temperature or a wind reads as it did.
 *
 *  The probe readout, the color bar's labels, the status line's range, the
 *  manual range's pre-filled ends and the axes' tick labels all start from
 *  these figures (the range's ends and the axes' ticks add decimals when
 *  close values would otherwise read alike, #1459, #1474); the refusal text Rust writes for a range end keeps the
 *  same rule (`color_bar_figures` in `crates/fieldglass/src/color_range.rs`). */
export function readingFigures(value: number, least: number): number {
  const size = Math.abs(value);
  // Rounded first, so 99999.7 counts the six digits of the 100000 it rounds
  // to and is not pushed into exponent form. 9007199254740992 is 2^53; every
  // double from 2^52 up is a whole number, so a fraction is always below it.
  if (!(size < 9007199254740992)) return least;
  const figures = Math.max(least, String(Math.round(size)).length);
  // A fraction of a billion or more takes one decimal (#1450). Below a
  // billion nothing changes.
  return size >= 1e9 && !Number.isInteger(size) ? figures + 1 : figures;
}

/** A field value as the panel shows it: {@link readingFigures} figures, with
 *  a true minus sign. `1963536`, `287.45` at five figures, `−1.5000e−7`.
 *
 *  `whole` is set for a variable stored as integers, with no fractional
 *  scale or offset (`VariableInfo.wholeNumbers`, #1950): its values carry no
 *  precision beyond the units digit, so the padding zeros the figures add are
 *  left off, `799` and not `799.00`, and a value between two of them (the
 *  color bar's middle) reads as `9.5`, not `9.500`. A float field, and an
 *  integer with a fractional scale or offset, are read exactly as before. */
export function formatReading(value: number, least: number, whole?: boolean): string {
  const text = Number(value).toPrecision(readingFigures(Number(value), least));
  // Exponent form is left as written: a value past 2^53 is not all digits.
  return typesetMinus(whole && !/e/.test(text) && Number.isFinite(Number(text)) ? String(Number(text)) : text);
}

/** Round numbers to label a value axis from `min` to `max` with about `count`
 *  ticks: steps of 1, 2, 2.5 or 5 times a power of ten, every tick inside the
 *  range (#1043). Empty for a range with no span.
 *
 *  An axis in `degrees` (a latitude or longitude) steps the way a map's
 *  graticule does once a step is a degree or more: 1, 2, 5, 10, 15, 30, 45, 90
 *  or 180, so a globe is ticked `−60, −30, 0, 30, 60` rather than every 50
 *  (#1229). */
export function niceTicks(min: number, max: number, count: number, degrees = false): number[] {
  if (!(Number.isFinite(min) && Number.isFinite(max)) || !(max > min) || !(count >= 1)) return [];
  const raw = (max - min) / count;
  const magnitude = Math.pow(10, Math.floor(Math.log10(raw)));
  const angular = degrees && raw >= 1 ? [1, 2, 5, 10, 15, 30, 45, 90, 180].find((s) => s >= raw) : undefined;
  const step = angular || [1, 2, 2.5, 5, 10].map((f) => f * magnitude).find((s) => s >= raw) || 10 * magnitude;
  const first = Math.ceil(min / step - 1e-9);
  // The step's decimals, the fewest that write it as a whole number of
  // units: 2 for 0.05 and for 0.25.
  let decimals = 0;
  const units = (d: number) => step * 10 ** d;
  while (decimals < 100 && !(units(decimals) >= 0.5 && Math.abs(Math.round(units(decimals)) - units(decimals)) <= 1e-6 * units(decimals))) {
    decimals++;
  }
  const ticks: number[] = [];
  for (let k = first; k * step <= max + step * 1e-9 && ticks.length < 100; k++) {
    // Rounded to the step's decimals, so 0.1 + 0.2 steps print as 0.3, and a
    // tick past a billion keeps its fraction (#1459), which twelve figures
    // cut: 1700000000.001 read 1700000000.00. `toFixed` writes an exponent
    // from 1e21 and stops at 100 decimals; past either, twelve figures trim
    // the noise as before.
    const tick = k * step;
    ticks.push(Number(Math.abs(tick) < 1e21 && decimals < 100 ? tick.toFixed(decimals) : tick.toPrecision(12)));
  }
  return ticks;
}

/** Round dates to label a CF time axis from `min` to `max` (values in its
 *  `units`, `<unit> since <reference>`) with about `count` ticks (#1392):
 *  each tick's `value` in those units and its label. The step is the first of
 *  these that gives no more than `count`: 1, 2, 5, 10, 15 or 30 minutes; 1,
 *  3, 6 or 12 hours; 1 or 2 days; a week, on Mondays; half a month, on the
 *  1st and 16th; 1, 2, 3 or 6 months, on the 1st; or 1, 2 or 5 times a power
 *  of ten years, on 1 January. Minutes, hours and days count from midnight.
 *  The step is never finer than `spacing`, the closest two points in the same
 *  units, so a daily axis is not labeled at noon.
 *
 *  One format for every label on the axis: `YYYY-MM-DD HH:MM` for a step under
 *  a day, `YYYY-MM-DD` otherwise. All in UTC.
 *
 *  Dates are counted on the calendar {@link formatAxisValue} writes them on,
 *  the axis's CF `calendar` (#1033): on `360_day` a month is 30 days and
 *  every month has a 16th, and on `noleap` a year is 365 days. A time on a
 *  calendar that is not counted has none to give. On the mixed calendar of
 *  `standard` and
 *  `gregorian` that is the Julian calendar before 1582-10-15 and the
 *  Gregorian one from it (#1574): a month or a year starts on its Julian 1st
 *  before the switch and its Gregorian 1st after it (#1593), as
 *  {@link cfDayStart} places them.
 *
 *  `null` for units that are not a readable time, a calendar with no dates,
 *  an end with no date ({@link cfDateTime}), or a span too short for two
 *  ticks a minute or more apart. */
export function calendarTicks(
  min: number,
  max: number,
  units: string | null,
  count: number,
  spacing: number,
  calendar: string | null,
): { value: number; text: string }[] | null {
  const origin = cfTimeOrigin(units, calendar);
  if (!origin || !(Number.isFinite(min) && Number.isFinite(max)) || !(max > min) || !(count >= 1)) return null;
  const from = origin.epoch + min * origin.unit;
  const to = origin.epoch + max * origin.unit;
  const first = cfDateTime(from, origin);
  if (!first || !cfDateTime(to, origin)) return null;
  const minute = 60000;
  const hour = 60 * minute;
  const day = 24 * hour;
  // Each step as [milliseconds, months]: a fixed length, or whole months,
  // where 0.5 is the 1st and 16th.
  const steps: [number, number][] = [
    [minute, 0], [2 * minute, 0], [5 * minute, 0], [10 * minute, 0], [15 * minute, 0], [30 * minute, 0],
    [hour, 0], [3 * hour, 0], [6 * hour, 0], [12 * hour, 0], [day, 0], [2 * day, 0], [7 * day, 0],
    [0, 0.5], [0, 1], [0, 2], [0, 3], [0, 6],
  ];
  for (let years = 1; years <= 10000; years *= 10) {
    steps.push([0, 12 * years], [0, 24 * years], [0, 60 * years]);
  }
  // A step's rough length, to choose by: a month is 1/12 of 365.2425 days.
  const length = (s: [number, number]) => s[0] || (s[1] * 365.2425 * day) / 12;
  const finest = Math.max(0, spacing) * origin.unit * (1 - 1e-9);
  const usable = steps.filter((s) => length(s) >= finest);
  // A month's day on the axis's calendar, `month` from 0.
  const at = (year: number, month: number, date: number) => cfDayStart(year, month + 1, date, origin);
  const instants = (s: [number, number]) => {
    const out: number[] = [];
    if (s[0]) {
      // A week starts on Monday; 1970-01-05 was one.
      const anchor = s[0] === 7 * day ? 4 * day : 0;
      for (let k = Math.ceil((from - anchor) / s[0] - 1e-9); anchor + k * s[0] <= to && out.length < 1000; k++) {
        out.push(anchor + k * s[0]);
      }
      return out;
    }
    // The month the span starts in, on its own calendar.
    const ym = /^(-?\d+)-(\d\d)/.exec(first) || ["", "0", "1"];
    const start = Number(ym[1]) * 12 + Number(ym[2]) - 1;
    const months = Math.max(1, s[1]);
    // Months counted from January of year 0, so a step of months or years
    // lands on the same months every year.
    let index = s[1] < 1 ? start : Math.ceil(start / months) * months;
    for (; out.length < 1000; index += months) {
      const year = Math.floor(index / 12);
      const days = s[1] < 1 ? [1, 16] : [1];
      const next = days.map((d) => at(year, index - year * 12, d));
      for (const t of next) if (t >= from && t <= to) out.push(t);
      if (next[0] > to) break;
    }
    return out;
  };
  const fits = usable.findIndex((s) => (to - from) / length(s) <= count);
  // A coarse step can miss all but one round date in the span; the steps
  // below it have more.
  let found: number[] = [];
  let step: [number, number] = [0, 0];
  for (let k = fits < 0 ? usable.length - 1 : fits; k >= 0 && found.length < 2; k--) {
    [step] = usable.slice(k, k + 1);
    found = instants(step);
  }
  if (found.length < 2) return null;
  const withTime = step[0] > 0 && step[0] < day;
  return found.map((t) => {
    const signed = cfDateTime(t, origin) || "";
    const iso = signed.charAt(0) === "-" ? signed.slice(1) : signed;
    const date = signed.slice(0, signed.length - iso.length) + iso.slice(0, 10);
    return { value: (t - origin.epoch) / origin.unit, text: withTime ? date + " " + iso.slice(11, 16) : date };
  });
}

/** Whether an axis is labeled with dates: a CF time ({@link cfTimeOrigin})
 *  whose lowest and highest finite coordinates have one, as
 *  {@link formatAxisValue} writes it. A standard-calendar axis that starts in year 0 or earlier has no date
 *  there (CF makes negative years invalid on the mixed calendar, and year 0
 *  marks a deprecated climatology; {@link cfDateTime}), so it is
 *  labeled with numbers from end to end, and its caption keeps the units
 *  (#1593), rather than numbers on one side of year 1 and dates on the
 *  other. `false` for an axis with no finite coordinates. Dates run on with
 *  time, so it is enough that the lowest and highest have one.
 *
 *  `false` too for an axis whose `notDated` is set, the reason the engine
 *  gives for not dating it (#1687): a `units` or `calendar` it could not
 *  read, read only in part, or holding several values. The units and
 *  calendar it hands over beside the reason may still read as a date, such
 *  as the first of a calendar read in part, or none for a calendar that
 *  was lost, so the reason decides. */
export function datedAxis(
  axis:
    | {
        coordinates: ReadonlyArray<number> | null;
        units: string | null;
        calendar: string | null;
        notDated?: string | null;
      }
    | null
    | undefined,
): boolean {
  const values = axis && axis.coordinates;
  if (!axis || !values || axis.notDated) return false;
  let low = Infinity;
  let high = -Infinity;
  for (const v of values) {
    // A missing value (`null`, NaN) or an infinite one is no end.
    if (!Number.isFinite(v)) continue;
    if (v < low) low = v;
    if (v > high) high = v;
  }
  // A date starts `YYYY-MM-DD`, or `-YYYY-MM-DD` before year 0; a number's
  // minus signs are U+2212, so no number reads that way.
  const dated = (v: number) => /^-?\d{4}-\d\d-\d\d/.test(formatAxisValue(v, axis.units, 0, axis.calendar));
  return low <= high && dated(low) && dated(high);
}

/** One tick on a coordinate axis (#1229): the round `value` it labels, the
 *  `index` along the axis where that value falls, fractional between two
 *  points, and its label. */
export interface CoordinateTick {
  value: number;
  index: number;
  text: string;
}

/** Round-number ticks for a numeric coordinate axis, about `count` of them
 *  (#1229): {@link niceTicks} over the span of the axis's values, each placed
 *  at the index where its value falls, read off the coordinates between the
 *  two points either side of it. So an uneven axis, such as Gaussian
 *  latitudes, or one stored north first, is ticked at `60, 30, 0, −30, −60`
 *  in the right places, not at the values its points happen to have. An axis
 *  in degrees takes {@link niceTicks}'s graticule steps.
 *
 *  Evenly spaced in value, these suit a line plot, which is drawn linear in
 *  value. A cross-section rail draws one row per point, so it takes them
 *  only where the points are about evenly spaced, and keeps its own points on
 *  an uneven axis such as ocean depth ({@link railTicks}, #1258).
 *
 *  A CF time is ticked at round dates instead, by {@link calendarTicks}
 *  (#1392), no finer than the axis's own points are spaced. One on a
 *  calendar with no dates is a run of numbers (#1033), and so is one with
 *  no date at either end ({@link datedAxis}, #1593).
 *
 *  `null` where the axis keeps its own values as ticks: one with no
 *  coordinates or fewer than two, any of them not finite, values that do not
 *  run one way (nothing to interpolate along), an atmospheric pressure (its
 *  ticks are the levels themselves, drawn on log pressure, #1043), or a span
 *  too short for two round values or two round dates. */
export function coordinateTicks(
  axis:
    | {
        coordinates: number[] | null;
        units: string | null;
        calendar: string | null;
        notDated?: string | null;
        vertical?: { logPressure: boolean } | null;
      }
    | null
    | undefined,
  count: number,
): CoordinateTick[] | null {
  const values = axis && axis.coordinates;
  if (!axis || !values || values.length < 2 || !values.every((v) => Number.isFinite(v))) return null;
  if (axis.vertical && axis.vertical.logPressure) return null;
  const rising = values[1] > values[0];
  // Every step the same way, so each value falls between one pair of points.
  // The closest two points, for a time's finest step.
  let previous: number | null = null;
  let closest = Infinity;
  for (const v of values) {
    if (previous !== null && (rising ? !(v > previous) : !(v < previous))) return null;
    if (previous !== null) closest = Math.min(closest, Math.abs(v - previous));
    previous = v;
  }
  const first = values[0];
  const last = values[values.length - 1];
  const low = Math.min(first, last);
  const high = Math.max(first, last);
  // CF's latitude and longitude units (§4.1, §4.2), and plain degrees.
  const units = (axis.units || "").trim().toLowerCase().replace(/_/g, "");
  const degrees = /^(degrees?|deg)(north|east|south|west|n|e|s|w)?$/.test(units);
  const nice = datedAxis(axis) ? null : niceTicks(low, high, count, degrees);
  // Each round value to its step's decimals, so ticks closer than a
  // reading's figures read apart and as themselves (#1459). A number, even
  // on a time axis that has a date for some of them.
  const decimals = nice ? axisDecimals(nice, null, null) : 0;
  const marks = nice
    ? nice.map((v) => ({ value: v, text: formatAxisValue(v, null, decimals, null) }))
    : calendarTicks(low, high, axis.units, count, closest, axis.calendar);
  if (!marks) return null;
  const ticks: CoordinateTick[] = [];
  for (const { value: v, text } of marks) {
    // The pair either side of the value: the first point at or past it, and
    // the one before. A round value a rounding error past the last point
    // takes the last pair.
    const past = values.findIndex((c) => (rising ? c >= v : c <= v));
    const i = past < 0 ? values.length - 2 : Math.max(0, past - 1);
    const [a, b] = values.slice(i, i + 2);
    const index = Math.min(values.length - 1, Math.max(0, i + (v - a) / (b - a)));
    ticks.push({ value: v, index: index, text: text });
  }
  return ticks.length >= 2 ? ticks : null;
}

/** About `count` ticks for a cross-section rail of `length` rows or columns,
 *  each at the `index` its label falls at, fractional between two, in order
 *  of index (#1258).
 *
 *  A rail draws one row per point, evenly spaced by index whatever the
 *  values. So it takes {@link coordinateTicks}'s round values only where they
 *  land about evenly along it: no stretch between two of them, or from an end
 *  of the rail to the nearest, more than twice the shortest stretch between
 *  two. That holds on an evenly spaced axis, where the stretches between
 *  round values are equal and an end's is shorter, and on Gaussian
 *  latitudes, which are nearly even. On an uneven axis, such as ocean depths
 *  close together near the surface and far apart at depth, round values
 *  evenly spaced in depth crowd the deep end and leave the rest bare, so the
 *  rail labels evenly spaced points with their own values instead, as it does
 *  for a time's dates, a pressure's levels, and the index of an axis whose
 *  coordinates are missing or do not match the rail. A time with no date at
 *  either end labels its points as numbers ({@link datedAxis}, #1593).
 *
 *  An axis with gaps, `NaN` at each ({@link shownAxis}), labels evenly spaced
 *  points among those it has and leaves the gaps unticked (#2559). */
export function railTicks(
  axis:
    | {
        coordinates: number[] | null;
        units: string | null;
        calendar: string | null;
        notDated?: string | null;
        vertical?: { logPressure: boolean } | null;
      }
    | null
    | undefined,
  length: number,
  count: number,
): { index: number; text: string }[] {
  const values = axis && axis.coordinates;
  const nice = axis && values && values.length === length ? coordinateTicks(axis, count) : null;
  if (nice) {
    const ticks = nice.map((t) => ({ index: t.index, text: t.text })).sort((a, b) => a.index - b.index);
    const between: number[] = [];
    ticks.reduce((previous, t) => {
      between.push(t.index - previous.index);
      return t;
    });
    const ends = [ticks[0].index, length - 1 - ticks[ticks.length - 1].index];
    if (Math.max(...between, ...ends) <= 2 * Math.min(...between)) return ticks;
  }
  const written = values && values.length === length && !values.every((v) => Number.isFinite(v))
    ? values.flatMap((v, i) => (Number.isFinite(v) ? [i] : []))
    : null;
  const indices = written
    ? axisTickIndices(written.length, count).flatMap((k) => written.slice(k, k + 1))
    : axisTickIndices(length, count);
  // The points labeled, each to the decimals that keep it apart from the
  // others (#1459).
  const labeled = values ? indices.flatMap((i) => values.slice(i, i + 1)) : [];
  // A time takes the whole axis's, so a seam between two of its points a
  // minute apart does not drop the seconds from the labels (#1462).
  const dated = datedAxis(axis);
  const decimals = values && dated ? axisDecimals(values, axis.units, axis.calendar) : axisDecimals(labeled, null, null);
  return indices.map((i) => ({
    index: i,
    // `i` is an index axisTickIndices made, below `length`.
    // eslint-disable-next-line security/detect-object-injection
    text: axis && values && i < values.length ? formatAxisValue(values[i], dated ? axis.units : null, decimals, axis.calendar) : String(i),
  }));
}

/** Where an axis's tick labels go so that none overlaps another or leaves the
 *  axis's own label area (#1043). One rule for the line plot's two axes and
 *  the cross-section's two rails.
 *
 *  Each label has a `center`, where it belongs along the axis, and a `size`,
 *  its length the same way; the area runs from `lo` to `hi`. Each is centered
 *  on its tick, then slid inward as far as it must be to stay inside the area,
 *  which is what keeps an end label off the corner, the color bar and the
 *  note above the image. The first and last are placed first, then the rest
 *  in order, and a label that would come within `gap` of one already placed
 *  is dropped rather than drawn over it. Returns each label's start, in the
 *  order given, or `null` for one dropped. */
export function layoutAxisLabels(
  labels: ReadonlyArray<{ center: number; size: number }>,
  lo: number,
  hi: number,
  gap: number,
): Array<number | null> {
  const placed = labels.map((l) => ({ center: l.center, size: l.size, start: null as number | null }));
  // The ends first, then the rest in order.
  const order = placed.length > 1 ? [placed[0], placed[placed.length - 1]].concat(placed.slice(1, -1)) : placed.slice();
  const kept: Array<[number, number]> = [];
  for (const label of order) {
    const { center, size } = label;
    if (!(size >= 0) || !Number.isFinite(center) || size > hi - lo) continue;
    const start = Math.min(Math.max(center - size / 2, lo), hi - size);
    const end = start + size;
    if (kept.some(([a, b]) => start < b + gap && end > a - gap)) continue;
    kept.push([start, end]);
    label.start = start;
  }
  return placed.map((label) => label.start);
}

/** Whether a cross-section draws its rows bottom-up to put a vertical Y axis
 *  the right way up (#1043): the panel's default, which Flip Y axis then
 *  inverts.
 *
 *  Rows are drawn in storage order, first at the top. CF's `positive` (§4.3)
 *  says which way the axis's values increase: `down` for a pressure or a depth,
 *  so the values should grow down the page, which puts 1000 hPa at the bottom
 *  and a depth of 0 m at the top; `up` for a height, so they should grow up
 *  it. The rows are turned over when storage order says otherwise. An axis
 *  that is not vertical, a Z axis nothing orients (`positive` null), or one
 *  with no coordinates to read the order from, stays in storage order. An
 *  axis with gaps, `NaN` at each ({@link shownAxis}), reads the order from
 *  the first and last values it has (#2559). */
export function verticalAxisFlips(
  axis: { coordinates: number[] | null; vertical: { positive: string | null } | null } | null | undefined,
): boolean {
  const values = axis && axis.coordinates && axis.coordinates.filter((v) => Number.isFinite(v));
  if (!axis || !axis.vertical || !values || values.length < 2) return false;
  if (axis.vertical.positive !== "up" && axis.vertical.positive !== "down") return false;
  const growsDownThePage = values[values.length - 1] > values[0];
  return growsDownThePage !== (axis.vertical.positive === "down");
}

/** The value range in a line plot's caption, `"−72.769 to 31.484"` (#1037).
 *
 *  Written with "to" and a true minus sign (U+2212): an en dash between two
 *  signed numbers, `-72.769–31.484`, reads as a range from −72.769 to
 *  −31.484. Each end is written to at least the figures the probe reads it
 *  to ({@link readingFigures} at five), so the caption and the probe never
 *  disagree about the same value (#1461): a line from `1700000000.25` to
 *  `1700003600.75` reads `1700000000.3 to 1700003600.8`, as the probe does, not
 *  `1700000000 to 1700003601`. Both ends take the same number of decimals:
 *  the most either end's reading has, less its padding zeros (`0.0000` has
 *  none, so `0` and `31.4839` read `0.000 to 31.484`), or enough for four significant
 *  figures of the span if that is more, and more again where two different
 *  ends would print alike, less any trailing zeros both share. A flat line
 *  is its one value, to seven significant figures or its whole part if
 *  longer, so `101325` and `1700003600` read as themselves (#1440). A value
 *  from 2^53 up, below 0.0001, or one the probe reads in exponent form, is
 *  written to significant figures instead, with the same rule for keeping
 *  the ends apart. */
export function composeLineRange(min: number, max: number): string {
  // A value that rounds to zero is not negative, as on the axes' ticks.
  const signed = typesetMinus;
  if (min === max) {
    // Padding trimmed by `Number` when written in full, by hand when in exponent
    // form, which `Number` would turn back into a long whole number (#1440).
    const text = min.toPrecision(readingFigures(min, 7));
    return signed(/e/.test(text) ? text.replace(/\.?0+e/, "e") : String(Number(text)));
  }
  // Each end as the probe reads it (`formatReading` at five figures), and
  // the decimals that reading has.
  const reading = (v: number) => v.toPrecision(readingFigures(v, 5));
  // Its padding zeros left out: `0.0000` has none to keep, and `100.00` none.
  const readDecimals = (v: number) => {
    const text = reading(v).replace(/(\.\d*?)0+$/, "$1");
    const dot = text.indexOf(".");
    return dot < 0 ? 0 : text.length - dot - 1;
  };
  const largest = Math.max(Math.abs(min), Math.abs(max));
  // Values up to 2^53 are read in full as the other readouts read them
  // (#1440, #1450). 9007199254740992 is 2^53.
  if (!(largest < 9007199254740992) || largest < 1e-4 || /e/.test(reading(min) + reading(max))) {
    let digits = 5;
    const figures = (v: number) => signed(v.toPrecision(Math.max(digits, readingFigures(v, 5))));
    while (digits < 17 && figures(min) === figures(max)) digits++;
    return figures(min) + " to " + figures(max);
  }
  const span = Math.abs(max - min);
  const spanDecimals = Math.max(0, 3 - Math.floor(Math.log10(span)));
  let decimals = Math.min(15, Math.max(spanDecimals, readDecimals(min), readDecimals(max)));
  const write = (v: number) => signed(v.toFixed(decimals));
  while (decimals < 15 && write(min) === write(max)) decimals++;
  // Zeros both ends close on say nothing: `101325 to 101330`, not
  // `101325.000 to 101330.000`.
  while (decimals > 0 && /0$/.test(min.toFixed(decimals)) && /0$/.test(max.toFixed(decimals))) decimals--;
  return write(min) + " to " + write(max);
}

/** The frame an animation steps to from `index` along an axis of `length`
 *  steps, moving by `step` (±1): the next index, wrapped to the other end when
 *  `loop` is set, or `null` when an unlooped animation has run off the end. */
export function nextFrame(index: number, length: number, step: number, loop: boolean): number | null {
  if (length <= 1) return null;
  const next = index + step;
  if (next >= 0 && next < length) return next;
  if (!loop) return null;
  return ((next % length) + length) % length;
}

/** Which axis a slice panel offers to animate along first: the variable's
 *  detected time axis when it can be stepped, otherwise the first other axis
 *  that can, or `null` when none can. `dims` are the variable's axis lengths;
 *  the two image axes are never offered (#170). */
export function defaultAnimationDim(
  dims: number[],
  yDim: number,
  xDim: number,
  timeDim: number | null | undefined,
): number | null {
  const steppable = dims.map((len, i) => i !== yDim && i !== xDim && len > 1);
  if (steppable.some((ok, i) => ok && i === timeDim)) return timeDim ?? null;
  const first = steppable.indexOf(true);
  return first < 0 ? null : first;
}

/** Where a slice panel's Compare Field B starts (#2686): Field A's held
 *  indices `a`, one step along the axis {@link defaultAnimationDim} picks
 *  (the time axis when it can be stepped, else the first held axis of more
 *  than one step), so a first A − B is not a field minus itself. The
 *  previous step where A is on the last one. Where no held axis has more than
 *  one step, Field A's indices: there is no other field of the variable. */
export function nearestSliceB(
  dims: number[],
  yDim: number,
  xDim: number,
  timeDim: number | null | undefined,
  a: readonly number[],
): number[] {
  const dim = defaultAnimationDim(dims, yDim, xDim, timeDim);
  return dims.map((length, i) => {
    const held = a.find((_, k) => k === i) ?? 0;
    if (i !== dim) return held;
    const at = Math.min(Math.max(0, held), length - 1);
    return at + 1 < length ? at + 1 : at - 1;
  });
}

/** A GRIB message's parameter as one string (#2686): the fields of its
 *  identity (`MessageInfo.fingerprint`) that say what is measured, and not
 *  where, when, or which member. Two messages with the same key are one
 *  parameter at another level, time or member, where Compare's Field B starts.
 *
 *  For GRIB2: the discipline, category and number, the center that defines a
 *  local one, the derived forecast (an ensemble's mean and its spread are two
 *  parameters), each statistical process over time without its length (a
 *  maximum is not the field at an instant, and a 6 h accumulation is the same
 *  parameter as a 12 h one), and the template octets the identity holds whole
 *  (a probability's or percentile's threshold, or every octet of a template
 *  the reader does not parse, which can hold the time too, so such a message
 *  matches only one written alike). For GRIB1: the table version, the
 *  parameter and the center that defines it. A GRIB1 center's ensemble mean
 *  and spread, written in its PDS extension, share the key. */
export function parameterKey(m: Pick<MessageListing, "fingerprint">): string {
  const fp = m.fingerprint;
  return fp.edition === "grib2"
    ? JSON.stringify([
      fp.edition,
      fp.discipline,
      fp.parameterCategory,
      fp.parameterNumber,
      fp.localCentre,
      fp.derivedForecast,
      fp.statistics.map((s) => s.process),
      fp.productOctets,
    ])
    : JSON.stringify([fp.edition, fp.tableVersion, fp.parameter, fp.localCentre]);
}

/** A GRIB message as {@link nearestMessageB} reads it: its index, and which
 *  parameter and grid it is on, as numbers that are equal for two messages
 *  of one parameter or one grid. Either left out matches no other. */
export interface MessageNeighbor {
  index: number;
  parameterGroup?: number;
  gridGroup?: number;
}

/** Where a GRIB panel's Compare Field B starts for Field A at message `a`
 *  (#2686), among `fields` in the order the picker lists them: the next one
 *  after A of A's parameter on A's grid, so another time, level or member;
 *  else the next on A's grid; else the first other message. Each time the
 *  next after A, or where none follows, the nearest before it. `null` when
 *  `fields` has no message but A. */
export function nearestMessageB(fields: readonly MessageNeighbor[], a: number): number | null {
  const at = fields.findIndex((f) => f.index === a);
  const own = fields.find((f) => f.index === a);
  const same = (x: number | undefined, y: number | undefined) => x !== undefined && x === y;
  const nearest = (keep: (f: MessageNeighbor) => boolean): number | null => {
    const after = fields.slice(at + 1).find((f) => f.index !== a && keep(f));
    if (after) return after.index;
    const before = fields.slice(0, Math.max(0, at)).filter((f) => f.index !== a && keep(f)).pop();
    return before ? before.index : null;
  };
  if (own) {
    const onGrid = (f: MessageNeighbor) => same(f.gridGroup, own.gridGroup);
    const found = nearest((f) => onGrid(f) && same(f.parameterGroup, own.parameterGroup)) ?? nearest(onGrid);
    if (found !== null) return found;
  }
  const first = fields.find((f) => f.index !== a);
  return first ? first.index : null;
}

/** A geographic window in degrees: what the lat/lon targets render (#245). */
export interface MapWindow {
  latMin: number;
  latMax: number;
  lonMin: number;
  lonMax: number;
}

/** The window four Bounds edges name, read as Rust's `asked_window` reads
 *  them, or null for edges it refuses.
 *
 *  Longitude runs east from `lonMin`, so a `lonMax` below it names a box
 *  across the antimeridian and moves a turn east: `179` to `-179.5` is `179`
 *  to `180.5` (#2695). Null when an edge is not finite, a latitude is past a
 *  pole (#2810), the south edge is not below the north one, or the two
 *  longitudes are equal or a turn or more apart the wrong way, which Rust
 *  refuses. */
export function boundsWindow(latMin: number, latMax: number, lonMin: number, lonMax: number): MapWindow | null {
  if (![latMin, latMax, lonMin, lonMax].every(Number.isFinite)) return null;
  if (!isLatitude(latMin) || !isLatitude(latMax)) return null;
  const east = lonMax < lonMin ? lonMax + 360 : lonMax;
  if (!(latMax > latMin && east > lonMin)) return null;
  return { latMin, latMax, lonMin, lonMax: east };
}

/** Whether `lat` is a latitude a window or a view may hold: a number from
 *  -90 to 90. Rust refuses any other in a Bounds box, and a view refuses it
 *  wherever it stands (#2810). */
export function isLatitude(lat: number): boolean {
  return Number.isFinite(lat) && lat >= -90 && lat <= 90;
}

/** Zoom `window` by `factor` about the point `(fx, fy)` of the image, so the
 *  place under the pointer stays under it.
 *
 *  `fx` and `fy` run 0 → 1 from the west and north edges. `factor` scales the
 *  spans: below 1 zooms in, above 1 out. On Web Mercator (`mercator`) the
 *  vertical axis is linear in Mercator Y, as the image rows are, so the anchor
 *  holds there too; on the equirectangular target it is linear in latitude.
 *
 *  The spans stay between a hundredth of a degree and the whole world (360° of
 *  longitude; 180° of latitude, or Mercator's ±85.0511° band), and a window that
 *  would run past a pole is slid back rather than squashed. Longitude is not
 *  clamped: a window may cross the antimeridian, which the renderer accepts. */
export function zoomMapWindow(
  window: MapWindow,
  mercator: boolean,
  fx: number,
  fy: number,
  factor: number,
): MapWindow {
  const MIN_SPAN = 0.01;
  const MERCATOR_MAX_LAT = 85.05112877980659;
  const toY = (lat: number) =>
    mercator ? Math.log(Math.tan(Math.PI / 4 + (lat * Math.PI) / 360)) : lat;
  const toLat = (y: number) =>
    mercator ? ((2 * Math.atan(Math.exp(y)) - Math.PI / 2) * 180) / Math.PI : y;
  const limit = mercator ? MERCATOR_MAX_LAT : 90;

  const lonSpan = Math.min(360, Math.max(MIN_SPAN, (window.lonMax - window.lonMin) * factor));
  const lonAnchor = window.lonMin + fx * (window.lonMax - window.lonMin);
  let lonMin = lonAnchor - fx * lonSpan;
  lonMin = ((((lonMin + 180) % 360) + 360) % 360) - 180;

  const yTop = toY(window.latMax);
  const yBottom = toY(window.latMin);
  const yLimit = toY(limit);
  const minYSpan = toY(Math.min(limit, MIN_SPAN / 2)) - toY(-Math.min(limit, MIN_SPAN / 2));
  const ySpan = Math.min(2 * yLimit, Math.max(minYSpan, (yTop - yBottom) * factor));
  const yAnchor = yTop - fy * (yTop - yBottom);
  let top = yAnchor + fy * ySpan;
  top = Math.min(yLimit, Math.max(-yLimit + ySpan, top));

  return {
    latMin: toLat(top - ySpan),
    latMax: toLat(top),
    lonMin,
    lonMax: lonMin + lonSpan,
  };
}

/** Pan `window` by a drag of `(dfx, dfy)`, as fractions of the image's width
 *  and height, positive right and down: the map follows the pointer, so the
 *  window moves the other way.
 *
 *  The spans are kept. Latitude is slid back inside the world (Mercator's band
 *  on `mercator`) rather than past a pole; longitude runs freely across the
 *  antimeridian, and the west edge is kept within [-180, 180) so repeated laps
 *  do not grow the numbers. */
export function panMapWindow(
  window: MapWindow,
  mercator: boolean,
  dfx: number,
  dfy: number,
): MapWindow {
  const MERCATOR_MAX_LAT = 85.05112877980659;
  const toY = (lat: number) =>
    mercator ? Math.log(Math.tan(Math.PI / 4 + (lat * Math.PI) / 360)) : lat;
  const toLat = (y: number) =>
    mercator ? ((2 * Math.atan(Math.exp(y)) - Math.PI / 2) * 180) / Math.PI : y;
  const yLimit = toY(mercator ? MERCATOR_MAX_LAT : 90);

  const lonSpan = window.lonMax - window.lonMin;
  let lonMin = window.lonMin - dfx * lonSpan;
  lonMin = ((((lonMin + 180) % 360) + 360) % 360) - 180;

  const yTop = toY(window.latMax);
  const ySpan = yTop - toY(window.latMin);
  let top = yTop + dfy * ySpan;
  top = Math.min(yLimit, Math.max(-yLimit + ySpan, top));

  return {
    latMin: toLat(top - ySpan),
    latMax: toLat(top),
    lonMin,
    lonMax: lonMin + lonSpan,
  };
}

/** The panel subtitle: the field's level, times and forecast (`base`), then
 *  the band-limit note of the map on screen. The note moves with every render,
 *  since a Compare map takes the label of whichever operand is band-limited
 *  (#814), while the base stays field A's. The PNG export draws the same line. */
export function composeSubtitle(base: string, truncationNote: string | null): string {
  return [base, truncationNote].filter((s) => !!s).join(" · ");
}

/** The value part of the point-probe readout (#172): the value under the
 *  cursor, and for a band-limited spectral map the full-detail value at the
 *  same cell beside it (#637), `"325.60 K shown · 318.40 K at full detail
 *  (T7999)"`. Both numbers are Rust's (`ProbeResult.value`,
 *  `fullDetailValue`), written by {@link formatReading} to five significant
 *  figures, or the whole part in full where that has more (#1432), with a
 *  true minus sign (#1390). */
export function composeProbeValue(
  r: Pick<ProbeResult, "value" | "fullDetailValue" | "fullDetailTruncation">,
  units: string,
  whole?: boolean,
): string {
  const shownUnits = displayUnits(units);
  const format = (v: number) => formatReading(v, 5, whole) + (shownUnits ? " " + shownUnits : "");
  const shown = r.value == null ? "no data" : format(r.value);
  if (r.fullDetailValue == null) return shown;
  const truncation = r.fullDetailTruncation != null ? " (T" + r.fullDetailTruncation + ")" : "";
  return shown + " shown · " + format(r.fullDetailValue) + " at full detail" + truncation;
}

/** The map's accessible name (#1059): what the picture is of, as its
 *  heading names it, with the Compare operation it was drawn under, if any.
 *  `null` names nothing drawn. */
export function composeMapLabel(title: string | null, compare = "", crossSection = false): string {
  if (title == null) return "Map: nothing drawn";
  const what = title.trim() + (compare ? ", " + compare : "");
  return (crossSection ? "Cross-section of " : "Map of ") + what;
}

/** Where a field summary's extreme is, in words: its latitude and longitude,
 *  or its grid cell where the grid places none. */
function summaryPlace(p: SummaryPoint): string {
  const at = formatLatLon(p.lat, p.lon);
  return at || "grid cell " + p.gridI + ", " + p.gridJ;
}

/** The text a screen reader is given for the map, in place of the picture
 *  (#1059): the field's smallest, mean and largest value with its units, and
 *  where the two extremes are, from {@link FieldSummary}, which Rust works
 *  out over the whole field rather than the window shown. An extreme that
 *  several grid points share says how many, and names the first. The mean is
 *  said to weight each grid point alike, since on a lat/lon grid it is not
 *  an area mean. `null` is a field with no value anywhere: the summary is
 *  also `null` for a display grid, which no panel draws. Numbers read as
 *  the probe reads them ({@link formatReading}, five figures). `units` is
 *  empty for a field with none, and for a combined map whose two fields'
 *  units differ or are unstated, since a combine converts none. */
export function composeMapSummary(s: FieldSummary | null, units: string, whole?: boolean): string {
  if (!s) return "No grid point has a value.";
  const shownUnits = displayUnits(units);
  const value = (v: number) => formatReading(v, 5, whole) + (shownUnits ? " " + shownUnits : "");
  const count = (n: number) => n.toLocaleString("en-US") + (n === 1 ? " grid point" : " grid points");
  const where = (p: SummaryPoint, n: number) =>
    n > 1 ? "at " + count(n) + ", the first at " + summaryPlace(p) : "at " + summaryPlace(p);
  if (s.min === s.max) {
    return s.count === 1
      ? "Its one grid point with a value is " + value(s.min) + "."
      : "All " + count(s.count) + " with a value are " + value(s.min) + ".";
  }
  return "Minimum " + value(s.min) + " " + where(s.minAt, s.minCount) + ". "
    + "Mean " + value(s.mean) + ", over " + count(s.count) + " weighted alike. "
    + "Maximum " + value(s.max) + " " + where(s.maxAt, s.maxCount) + ".";
}

/** The point-probe readout's second line (#1973): how the value above it was
 *  obtained, written from `ProbeResult.provenance` alone, which Rust fills
 *  from the probe it made. The cell and how it was chosen, then how each
 *  field read there came from the file, or that it had no value there:
 *  `"nearest cell (i=212, j=88) · decoded"`. A combined map names its two
 *  fields A and B. A point outside the grid read no field. A method or origin
 *  a later release adds reads by its tag until it is worded here. */
export function composeProbeProvenance(p: ProbeProvenance): string {
  if (!p.cell) return "outside the grid (no data)";
  const [i, j] = p.cell;
  const at = "(i=" + i + ", j=" + j + ")";
  const method = p.method === "nearest" ? "nearest cell " + at : String(p.method) + " " + at;
  const origin = (o: ValueOrigin): string => {
    switch (o.kind) {
      case "decoded": return "decoded";
      case "synthesized":
        return o.truncation === o.declared
          ? "synthesized at full detail (T" + o.declared + ")"
          : "synthesized at T" + o.truncation + " of T" + o.declared;
      case "resampled": return "resampled from HEALPix pixels";
      case "combined": return "combined from two fields";
      default: return String((o as { kind: unknown }).kind);
    }
  };
  const source = (s: ProbeSource) => (s.masked ? "masked (no data)" : origin(s.origin));
  const sides = p.sources.length === 2
    ? ["A " + source(p.sources[0]), "B " + source(p.sources[1])]
    : p.sources.map(source);
  return [method].concat(sides).join(" · ");
}

/** The decimals a range's two ends are written with when the color bar's four
 *  figures would read them alike (#1474): `101325.12` and `101325.18` Pa both
 *  read `101325`. Then the decimals that keep close values apart, as
 *  {@link axisDecimals} finds them for ticks (#1459) and the line plot's
 *  caption takes them (#1461). `0` for ends that already read apart, so an
 *  ordinary temperature or wind is written as before, and for a flat or
 *  non-finite range. Pass the result to {@link formatRangeEnd}. */
export function rangeEndDecimals(min: number, max: number): number {
  if (!Number.isFinite(min) || !Number.isFinite(max) || min === max) return 0;
  return formatReading(min, 4) === formatReading(max, 4) ? axisDecimals([min, max], null, null) : 0;
}

/** One end of the color range as the bar writes it: {@link formatReading} to
 *  four figures, or with `decimals` from {@link rangeEndDecimals} when the
 *  ends need them to read apart. */
export function formatRangeEnd(value: number, decimals: number, whole?: boolean): string {
  return decimals > 0 ? formatAxisValue(value, null, decimals, null) : formatReading(value, 4, whole);
}

/** The status line's range part: the range the field was painted over, or
 *  `"no values"` when Rust reported none (`RenderedGrid.usedMin` is `null`
 *  when every cell is masked, #871), each end as the color bar writes it:
 *  {@link formatReading} to four figures, with a true minus sign (#1390), and
 *  the decimals that keep the ends apart when four figures would read them
 *  alike (#1474, {@link rangeEndDecimals}). */
export function composeRangeText(usedMin: number | null, usedMax: number | null, whole?: boolean): string {
  if (usedMin == null || usedMax == null) return "no values";
  const decimals = rangeEndDecimals(usedMin, usedMax);
  return "range " + formatRangeEnd(usedMin, decimals, whole) + " … " + formatRangeEnd(usedMax, decimals, whole);
}

/** The key that stands in for the color bar under Contours "only" (#1463):
 *  what the lines are, `Contours every 10 K · 210.4 … 309.7 K`. The color
 *  field is not drawn then, so a gradient would suggest color carries meaning.
 *
 *  `typed` is the interval field's value, or `null` for blank and for a value
 *  that is not positive; blank picks the nice spacing the contour levels are
 *  drawn at, `nice_levels` in `fieldglass-core` (about 8 levels over the used
 *  range, 1, 2, 5 or 10 times a power of ten), and this must follow it. The
 *  range is the used range the levels span. Its ends are written as the color
 *  bar writes them (four figures), with figures added until they read apart
 *  (`1.0001 … 1.0002` is not `1.000 … 1.000`) and at least the interval's
 *  decimals, so `0.25` over `1000.1 … 1999.9` reads `1000.10 … 1999.90`
 *  (#1459). One value for both ends when the field is flat. */
export function composeContourKey(typed: number | null, min: number, max: number, units: string, whole?: boolean): string {
  const shownUnits = displayUnits(units);
  const withUnits = (text: string) => (shownUnits ? text + " " + shownUnits : text);
  const niceNum = (x: number) => {
    const exp = Math.floor(Math.log10(x));
    const frac = x / Math.pow(10, exp);
    return (frac < 1.5 ? 1 : frac < 3 ? 2 : frac < 7 ? 5 : 10) * Math.pow(10, exp);
  };
  // 8 is AUTO_CONTOUR_LEVELS, the count the automatic levels aim for.
  // A flat field has no levels, whatever interval is typed (Rust draws none):
  // the key says so, and the bar does not stand in for it.
  if (!(max > min)) return "No contours · " + withUnits(formatReading(min, 4, whole));
  const interval = typed != null && typed > 0 ? typed : niceNum((max - min) / 8);
  if (!(interval > 0) || !Number.isFinite(interval)) return "";
  const intervalText = typesetMinus(String(Number(interval.toPrecision(6))));
  const dot = /e/.test(intervalText) ? -1 : intervalText.indexOf(".");
  const floor = dot < 0 ? 0 : intervalText.length - dot - 1;
  // Ends four figures would read alike take the decimals that keep them apart
  // (#1474), as the color bar writes them; past that, figures are added below.
  const decimals = rangeEndDecimals(min, max);
  const write = (v: number, digits: number) => {
    const text = decimals > 0 ? formatRangeEnd(v, decimals) : formatReading(v, digits, whole);
    const at = /e/.test(text) ? -1 : text.indexOf(".");
    const have = at < 0 ? 0 : text.length - at - 1;
    return have < floor && Math.abs(v) < 1e21 && floor <= 100 ? typesetMinus(v.toFixed(floor)) : text;
  };
  // The figure-growing loop below only applies when `decimals` is 0: with
  // decimals, the ends already read apart.
  let range: string;
  if (min === max) {
    range = write(min, 4);
  } else {
    let digits = 4;
    while (digits < 17 && write(min, digits) === write(max, digits)) digits++;
    range = write(min, digits) + " … " + write(max, digits);
  }
  return "Contours every " + withUnits(intervalText) + " · " + withUnits(range);
}

/** The arrow key's label: the speed a full-length arrow stands for, with its
 *  units, or nothing when no arrow was drawn (`ProjectedVectors.referenceSpeed`
 *  is `null`, #871). The key itself is an arrow drawn on the map at that
 *  length (#1046); the Vectors row repeats the label in words. */
export function composeVectorScale(referenceSpeed: number | null | undefined, units: string): string {
  if (referenceSpeed == null) return "";
  const shown = displayUnits(units);
  return Number(referenceSpeed).toPrecision(3) + (shown ? " " + shown : "");
}

/** The Vectors row's text for the key: the label, said in words, for a reader
 *  who does not see the map. */
export function composeVectorScaleNote(label: string): string {
  return label ? "Full-length arrow: " + label : "";
}

/** What the panel says when the map is too small for the arrow key and its
 *  label (#1168): in the Vectors row for the map on screen, and after the
 *  export result for a PNG. */
export const VECTOR_KEY_LEFT_OFF = "No arrow key: the map is too small to fit one.";

/** What the panel says instead of the arrow key when the map is drawn
 *  stretched, so one raster pixel is not square on screen (#1251): the key is
 *  scaled by the horizontal axis only, so its length would be wrong for every
 *  arrow not pointing east or west. */
export const VECTOR_KEY_STRETCHED = "No arrow key: the map is stretched, so an arrow's length does not stand for one speed.";

/** The Vectors row's note when the arrows' two fields are not a u/v pair,
 *  or are one in the wrong order (#1049). `pairing` is the addon's
 *  `ProjectedVectors.pairing`, which Rust reads from the parameter tables;
 *  `u` is this panel's field and `v` the V component pick. The arrows are
 *  drawn either way. `"unknown"`, a pair whose parameters no table names, gets
 *  no note: there is nothing to say either way (#1142). */
export function composeVectorPairingNote(pairing: string | null | undefined, u: string, v: string): string {
  if (pairing === "not_a_pair") {
    return "These fields aren't a u/v pair (" + u + ", " + v + "). The arrows treat them as the u and v components.";
  }
  if (pairing === "swapped") {
    return (
      "These fields are a u/v pair the wrong way round: " + u + " is the v component and " + v +
      " the u. For arrows that point the right way, open " + v + " and pick " + u + " as V."
    );
  }
  return "";
}

/** The Vectors row's note when the arrows' u and v state different units
 *  (#1048), or one states none: the arrows' speeds, and the key, are u's. */
export function composeVectorUnitsNote(u: string | null | undefined, v: string | null | undefined): string {
  const [a, b] = [displayUnits(u), displayUnits(v)];
  if (a === b) return "";
  const said = (x: string) => (x ? "in " + x : "states no units");
  return "U " + (a ? "is " : "") + said(a) + " and V " + (b ? "is " : "") + said(b)
    + ". The key's speed is in U's units.";
}

/** The Vectors row's note when the arrows' u and v are at different levels
 *  or times, from two runs or from two ensemble members (#1140), or one is an
 *  ensemble mean or spread and the other a member or another such product
 *  (#1794). `mismatch` is the addon's `vectorMismatch` answer: two labels,
 *  u's first, for each that differs. The arrows are drawn either way. */
export function composeVectorMismatchNote(
  mismatch:
    | {
        level?: [string, string] | null;
        time?: [string, string] | null;
        run?: [string, string] | null;
        ensemble?: [string, string] | null;
        derivedForecast?: [string, string] | null;
      }
    | null
    | undefined,
): string {
  if (!mismatch) return "";
  const parts: string[] = [];
  if (mismatch.level) parts.push("U is at " + mismatch.level[0] + " and V at " + mismatch.level[1] + ".");
  if (mismatch.time) {
    const runs = mismatch.run ? "U and V are from two runs: " : "";
    parts.push(runs + "U is for " + mismatch.time[0] + " and V for " + mismatch.time[1] + ".");
  }
  if (mismatch.ensemble) {
    parts.push("U is member " + mismatch.ensemble[0] + " and V member " + mismatch.ensemble[1] + ".");
  }
  if (mismatch.derivedForecast) {
    parts.push("U is " + mismatch.derivedForecast[0] + " and V " + mismatch.derivedForecast[1] + ".");
  }
  return parts.join(" ");
}

/** The Vectors row's note when the arrows are not at the map's level (#2251)
 *  or time, from its run, or its ensemble member (#2198). `mismatch` is
 *  `vectorMismatch` of the arrows' u and the map: the arrows' label first,
 *  then the map's. */
export function composeVectorMapNote(
  mismatch:
    | {
        level?: [string, string] | null;
        time?: [string, string] | null;
        run?: [string, string] | null;
        ensemble?: [string, string] | null;
        derivedForecast?: [string, string] | null;
      }
    | null
    | undefined,
): string {
  if (!mismatch) return "";
  const parts: string[] = [];
  if (mismatch.level) parts.push("The arrows are at " + mismatch.level[0] + " and the map at " + mismatch.level[1] + ".");
  if (mismatch.time) {
    const runs = mismatch.run ? "The arrows and the map are from two runs. " : "";
    parts.push(runs + "The arrows are for " + mismatch.time[0] + " and the map for " + mismatch.time[1] + ".");
  }
  if (mismatch.ensemble) {
    parts.push("The arrows are member " + mismatch.ensemble[0] + " and the map member " + mismatch.ensemble[1] + ".");
  }
  if (mismatch.derivedForecast) {
    parts.push("The arrows are " + mismatch.derivedForecast[0] + " and the map " + mismatch.derivedForecast[1] + ".");
  }
  return parts.join(" ");
}

// --- Commands (#1062) -------------------------------------------------
// Every action the panel offers as a button is also a command, so the
// palette, a keybinding or a walkthrough can run it. The provider asks the
// active panel's page to run one (`runCommand`), and the page runs it as
// the button would, refusals and all.

/** What a command asks of the page. */
export type PanelAction =
  | "exportImage"
  | "exportCsv"
  | "copyImage"
  | "copyView"
  | "saveView"
  | "compare"
  | "probeValue"
  | "resetView"
  | "zoomIn"
  | "zoomOut"
  | "toggleControls"
  | "toggleContents"
  | "openInNewPanel"
  | "cancel"
  | "animationPlayPause"
  | "animationFirst"
  | "animationBack"
  | "animationForward"
  | "animationLast"
  | "listFields"
  | "drawField";

/** Every {@link PanelAction}, for a check of a message's action. */
export const PANEL_ACTIONS: readonly PanelAction[] = [
  "exportImage",
  "exportCsv",
  "copyImage",
  "copyView",
  "saveView",
  "compare",
  "probeValue",
  "resetView",
  "zoomIn",
  "zoomOut",
  "toggleControls",
  "toggleContents",
  "openInNewPanel",
  "cancel",
  "animationPlayPause",
  "animationFirst",
  "animationBack",
  "animationForward",
  "animationLast",
  "listFields",
  "drawField",
];

/** What the animation commands say on a panel with no animation. */
export const NO_ANIMATION =
  "This panel has no animation. A NetCDF or Zarr variable animates along a dimension with more than one step.";

/** The actions the page runs by pressing one of its own buttons, by the
 *  button's id, and what to say when the panel has no such button. */
export const BUTTON_ACTIONS: Readonly<Partial<Record<PanelAction, { button: string; missing: string }>>> = {
  exportCsv: { button: "export-csv", missing: "This panel has no Export CSV." },
  copyView: { button: "copy-view", missing: "This panel has no Copy View as JSON." },
  saveView: { button: "save-view", missing: "This panel has no Save View." },
  resetView: { button: "zoom-reset", missing: "This panel has no view to reset." },
  zoomIn: { button: "zoom-in", missing: "This panel has no zoom." },
  zoomOut: { button: "zoom-out", missing: "This panel has no zoom." },
  toggleControls: { button: "drawer-toggle", missing: "This panel has no controls to show or hide." },
  toggleContents: {
    button: "inventory-toggle",
    missing: "This panel has no list of the file's contents. The file's own editor has one.",
  },
  openInNewPanel: {
    button: "open-new-panel",
    missing: "This panel is already a panel of its own. Open in New Panel is on a file's editor.",
  },
  cancel: { button: "cancel-work", missing: "Nothing is being drawn now." },
  animationPlayPause: { button: "anim-play", missing: NO_ANIMATION },
  animationFirst: { button: "anim-first", missing: NO_ANIMATION },
  animationBack: { button: "anim-back", missing: NO_ANIMATION },
  animationForward: { button: "anim-forward", missing: NO_ANIMATION },
  animationLast: { button: "anim-last", missing: NO_ANIMATION },
};

/** A PNG's background (owner decision on #1068): the theme's, as on
 *  screen, where the map area takes the editor's background and the rest
 *  is white; white throughout; or transparent throughout. */
export type ExportBackground = "theme" | "white" | "transparent";

export const EXPORT_BACKGROUNDS: readonly ExportBackground[] = ["theme", "white", "transparent"];

/** Whether `v` is one of {@link EXPORT_BACKGROUNDS}. */
export function isExportBackground(v: unknown): v is ExportBackground {
  return typeof v === "string" && (EXPORT_BACKGROUNDS as readonly string[]).includes(v);
}

/** How a PNG on `background` is filled: the page around the map and the
 *  map area itself (`null` leaves them transparent), the ring drawn round
 *  its text so dark text reads on whatever the PNG is laid over (`null`
 *  for none), and what the color bar's no-data swatch is filled with,
 *  which is what a cell with no value shows in the PNG. `themed` is the
 *  editor's background. */
export function exportBackdrop(
  background: ExportBackground,
  themed: string,
): { page: string | null; map: string | null; halo: string | null; noData: string } {
  if (background === "white") return { page: "#ffffff", map: "#ffffff", halo: null, noData: "#ffffff" };
  if (background === "transparent") return { page: null, map: null, halo: "#ffffff", noData: "rgba(0, 0, 0, 0)" };
  return { page: "#ffffff", map: themed, halo: null, noData: themed };
}

/** A field the page can draw, as Render Variable… offers it: `key` names
 *  it back to the page, `label` and `description` are the list row's name
 *  and summary (units, shape), and `current` marks the one drawn. */
export interface FieldChoice {
  key: string;
  label: string;
  description: string;
  current: boolean;
}
