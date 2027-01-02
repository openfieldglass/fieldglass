// The view a render panel saves (#1065): one versioned record, which the
// page writes with `setState` on every change and reads back when it is
// loaded again, and which the provider reads to open a panel again after a
// window reload. It is plain JSON and touches neither the page nor VS Code,
// so the provider, the page and plain mocha all use this one module.
//
// The record is shaped as the cross-host ViewSpec (#1528, ADR-0023) is:
// `source` and `selection` say which field, and the other groups say how it
// is drawn. What belongs to this one page and would mean nothing to another
// (the drawer, the list's scroll, a picture kept over a refusal) is under
// `page`. Within a version, a key may be added, and a reader ignores keys it
// does not know. A record of a newer version is refused, with its version
// named, rather than read as this one.
//
// This record is version 1, the page's own: it keeps each control's text as
// the control showed it, and which ends the page filled. The ViewSpec is
// version 2, the document a view is shared as, with typed values and no
// page bookkeeping. `viewSpecOf` moves a record to it, which is how every
// record saved since #1065 migrates, and `recordOfView` moves a ViewSpec
// back for the page to restore.
//
// It indexes records by the group names below and by dimension names, into
// objects it builds itself. A map keyed by dimension names is written
// through `setKey`, so a dimension named `__proto__` is an own key like any
// other and never a prototype. So eslint-plugin-security's
// object-injection rule is off for the file.
/* eslint-disable security/detect-object-injection */

import type {
  MessageFingerprint,
  Orientation,
  Projection,
  ProjectionPreset,
  Resampling,
  ViewSelection as SpecSelection,
  ViewSpec,
} from "../../api.generated";
import { boundsWindow, isLatitude, isWorldProjection, type MapDefaults, type MapWindow } from "./shared";

/** The record version this build writes and reads. */
export const VIEW_RECORD_VERSION = 1;

/** Where the field comes from. A tagged union from the start, so that a
 *  source that is not a file (an inline slice or a notebook kernel, #1078)
 *  can be added as a new `kind` without changing these. `uri` is the file's
 *  or the Zarr store directory's URI, as `vscode.Uri.toString()` writes it. */
export type ViewSource = { kind: "file"; uri: string } | { kind: "store"; uri: string };

/** A GRIB message's identity as the record keeps it: the fields of Rust's
 *  `MessageFingerprint`, as an object, never as one string. The fingerprint
 *  may gain a field in a patch (it gained `extensionOctets` in #994), so a
 *  saved one is compared with the file's on the fields both have
 *  ({@link sameFingerprint}): a view saved before a field was added still
 *  finds its message. */
export type SavedFingerprint = Record<string, unknown>;

/** Which field of the source is drawn.
 *
 *  A GRIB message is named by its identity (`key`, its
 *  {@link SavedFingerprint}) and by its index, which settles a tie between
 *  two messages of one identity.
 *  A variable is named by its name, and its slice by dimension name
 *  ({@link dimensionKeys}): the map's two axes (`y`, `x`) and the index on
 *  every dimension, the map's own included. */
export type ViewSelection =
  | { kind: "message"; index: number; key: SavedFingerprint | null; group?: SavedGroup }
  | { kind: "variable"; variable: string; y: string; x: string; indices: Record<string, number> };

/** The GRIB group a message was drawn from in the editor (#2293), and where
 *  its sliders stood: Rust's `MessageGroup.id` and, by dimension kind
 *  (`level`, `forecast`, `member`, `reference_time`), the position along it.
 *  The message is found by its identity (`key`), never by these: a group's
 *  id may differ in another build, and its positions in a changed file. */
export interface SavedGroup {
  id: string;
  at: Record<string, number>;
}

/** A layer's toggle and style. */
export interface SavedLayer {
  on?: boolean;
  color?: string;
  /** Whether the user picked the color, so it does not follow the theme
   *  (#1340). */
  colorUserSet?: boolean;
  width?: string;
}

/** The controls drawer (#1054): open or put away, the sections the user
 *  closed, and the one last used. */
export interface DrawerState {
  open: boolean;
  closed: string[];
  last: string | null;
}

/** The editor's list of the file's contents (#1055): shown or put away, the
 *  sections closed, and how far it is scrolled. */
export interface InventoryState {
  open: boolean;
  closed: string[];
  scroll: number;
}

/** A picture kept on screen over a refusal (#1427): the page that drew it,
 *  the request that drew it, and the refusal said over it. Opaque here; the
 *  page reads it. */
export interface KeptRecord {
  page: number;
  request: unknown;
  refusal?: unknown;
}

/** The control values below are kept as the page's controls hold them,
 *  text included, so a field gets back exactly the text it showed. */
export interface ViewRecord {
  version: typeof VIEW_RECORD_VERSION;
  source?: ViewSource;
  selection?: ViewSelection;
  /** `chosen`: whether the user picked the colormap (#1972); a record
   *  without it was saved before a field could have colors of its own. */
  colormap?: { name?: string; reverse?: boolean; chosen?: boolean };
  scale?: { log?: boolean };
  /** The color range: automatic or manual, each end's whole value, the text
   *  each field showed (#1460), and which ends the page filled (#1475). */
  range?: {
    mode?: string;
    min?: string;
    max?: string;
    shown?: { min?: string; max?: string };
    filled?: { min?: boolean; max?: boolean };
  };
  /** The map target and how the image is laid on it. */
  projection?: {
    target?: string;
    centerLon?: string;
    centerLat?: string;
    polarPreset?: string;
    centralMeridian?: string;
    worldMeridian?: string;
    resampling?: string;
    flipY?: boolean;
  };
  /** The window on the map: the Bounds fields, as `range` keeps its ends. */
  camera?: {
    mode?: string;
    latMin?: string;
    latMax?: string;
    lonMin?: string;
    lonMax?: string;
    shown?: Record<string, string | undefined>;
    filled?: Record<string, boolean>;
  };
  overlays?: {
    layers?: Record<string, SavedLayer>;
    graticuleSpacing?: string;
    contours?: {
      on?: boolean;
      color?: string;
      colorUserSet?: boolean;
      width?: string;
      interval?: string;
      only?: boolean;
    };
    vectors?: {
      on?: boolean;
      /** The U component, by index and identity, as `v` (#1048). A view
       *  saved before it could be picked has none, and drew the map's own
       *  message as u. */
      u?: string;
      uKey?: SavedFingerprint;
      /** Whether the user picked the pair, rather than the page starting on
       *  it: a picked pair is kept when the page moves to another message on
       *  its grid (#1048). */
      picked?: boolean;
      /** A picked pair a group step left with no message at the map's step
       *  (#2293): the map message it was last drawn at. Its arrows are
       *  hidden until a step it has a message at, after a reload too. */
      heldAt?: number;
      /** The V component, by index and identity, as `compare.fieldB`. */
      v?: string;
      vKey?: SavedFingerprint;
      spacing?: string;
      /** The frame picked for a pair whose file does not plainly state one,
       *  `earth_relative` or `grid_relative` (#2199); none for the pair's
       *  own. Kept by the panel across a rebuild and a reload, and not yet
       *  part of a shared view. */
      frame?: string;
      color?: string;
      colorUserSet?: boolean;
      width?: string;
    };
  };
  /** A difference map: the operation, Field B by index and identity (#959),
   *  and Field B's held indices on a slice panel. `picked`: whether the user
   *  picked Field B (#2686). One the page chose
   *  (`false`) starts on the field nearest A again when the view is
   *  restored; a record saved before #2686 has none, and keeps its Field B. */
  compare?: { op?: string; fieldB?: string; keyB?: SavedFingerprint; indicesB?: number[]; picked?: boolean };
  /** The axis animated, which only the user's pick sets, and how it plays. */
  animation?: { dim?: string; speed?: string; loop?: boolean };
  /** The zonal average and the line plot, with the line's axis. */
  plots?: { zonal?: boolean; line?: boolean; lineAxis?: string };
  /** This page's own state, which a panel opened from it does not take. */
  page?: {
    /** The Zarr store's own page, with its contents listed beside the map,
     *  rather than a panel opened from it. */
    viewer?: boolean;
    drawer?: DrawerState;
    inventory?: InventoryState;
    kept?: KeptRecord;
    /** The range playback stopped on, and the page number it was drawn
     *  under (#1227). */
    pausedRange?: number[];
    pausedPage?: number;
    focusAfterPick?: boolean;
    /** A difference with another open map that Compare With… chose (#1070):
     *  the operation, the host's name for that map, and the words the page
     *  names it by. Not part of a view: it names a panel, not a file. */
    compareWith?: { op: string; view: string; caption: string };
  };
}

/** What a reader made of a saved state. */
export type ReadRecord =
  | { status: "read"; record: ViewRecord }
  | { status: "none" }
  /** Written by a newer build, whose meaning this one cannot know. */
  | { status: "newer"; version: number }
  /** Not a record: not an object, or a version that is not a whole number. */
  | { status: "malformed"; reason: string };

/** A variable as the readers here need it: its name and its dimensions'
 *  names, in order. */
export interface RecordVariable {
  index: number;
  name: string;
  dims: ReadonlyArray<{ name: string }>;
}

type Obj = Record<string, unknown>;

function isObj(v: unknown): v is Obj {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}
/** `v` when it is an object, else nothing: a group of the wrong type is left
 *  out, as an unknown key is. */
function group<T>(v: unknown): T | undefined {
  return isObj(v) ? (v as T) : undefined;
}
function str(v: unknown): string | undefined {
  return typeof v === "string" ? v : undefined;
}
function bool(v: unknown): boolean | undefined {
  return typeof v === "boolean" ? v : undefined;
}
/** Set `key` on `o` as an own property, whatever the key: assigning
 *  `o["__proto__"]` would set the prototype instead, or do nothing. */
function setKey(o: Record<string, number>, key: string, value: number): void {
  Object.defineProperty(o, key, { value, enumerable: true, writable: true, configurable: true });
}
function isIndex(v: unknown): v is number {
  return typeof v === "number" && Number.isInteger(v) && v >= 0;
}
/** Drop the keys whose value is `undefined`, so a record compares and
 *  serializes the same whichever way it was built. */
function pruned<T extends object>(o: T): T | undefined {
  const out: Obj = {};
  for (const [k, v] of Object.entries(o)) if (v !== undefined) out[k] = v;
  return Object.keys(out).length > 0 ? (out as T) : undefined;
}

/** The identity in `v`: an object of at least one field. A string is
 *  read as the JSON of one, as a state saved before #1065 kept Field B's
 *  and V's and as the page keeps an option's. Anything else is none. */
export function readFingerprint(v: unknown): SavedFingerprint | undefined {
  let o = v;
  if (typeof v === "string") {
    try {
      o = JSON.parse(v);
    } catch {
      return undefined;
    }
  }
  if (!isObj(o) || Object.keys(o).length === 0) return undefined;
  const out: SavedFingerprint = {};
  for (const [k, x] of Object.entries(o)) {
    Object.defineProperty(out, k, { value: x, enumerable: true, writable: true, configurable: true });
  }
  return out;
}

type Grib1Key = keyof Extract<MessageFingerprint, { edition: "grib1" }>;
type Grib2Key = keyof Extract<MessageFingerprint, { edition: "grib2" }>;

/** The fields a message's identity has to state, by edition, before it is
 *  matched to a message (#1528): which parameter, which level and which
 *  time. They are the Rust `fieldglass::IDENTITY_KEYS`, which a view
 *  document is refused without. Typed against the generated fingerprint,
 *  so a field renamed in Rust fails to compile here rather than loosening
 *  the match. */
export const IDENTITY_KEYS: { grib1: readonly Grib1Key[]; grib2: readonly Grib2Key[] } = {
  grib1: ["tableVersion", "parameter", "levelType", "levelOctets", "referenceTime", "timeUnit", "p1", "p2", "timeRange"],
  grib2: [
    "discipline",
    "parameterCategory",
    "parameterNumber",
    "firstSurface",
    "secondSurface",
    "referenceTime",
    "forecastTimeUnit",
    "forecastTime",
  ],
};

function has(o: Obj, k: string): boolean {
  return Object.prototype.hasOwnProperty.call(o, k);
}

/** Whether `identity`, of `edition`, states every field {@link IDENTITY_KEYS}
 *  names for it, none of them `null`, as Rust's `read_view` requires
 *  (#1528). The one `null` allowed is a GRIB2 message of a product template
 *  the reader does not parse: every field but `discipline` and
 *  `referenceTime` is `null`, all of them, and `productOctets` holds the
 *  template's octets, which say the parameter, level and time. */
function statesIdentity(identity: SavedFingerprint, edition: "grib1" | "grib2"): boolean {
  const keys: readonly string[] = IDENTITY_KEYS[edition];
  if (!keys.every((k) => has(identity, k))) return false;
  if (!statesNested(identity)) return false;
  const nulls = keys.filter((k) => identity[k] === null);
  if (nulls.length === 0) return true;
  const octets = identity.productOctets;
  return (
    edition === "grib2" &&
    keys.every((k) => (k === "discipline" || k === "referenceTime") !== nulls.includes(k)) &&
    typeof octets === "string" &&
    octets !== ""
  );
}

/** The keys a surface states, `null` where the message has none. */
const SURFACE_KEYS = ["surfaceType", "scaleFactor", "scaledValue"] as const;
/** The keys a statistical step states: all but the increment keys, which
 *  0.6.2 added, so a step saved before then leaves them out. */
const STEP_KEYS = ["process", "lengthUnit", "length"] as const;

/** Whether each surface `identity` states is `null` or an object, and each
 *  statistical step an object, stating its keys ({@link SURFACE_KEYS},
 *  {@link STEP_KEYS}), as Rust's `ViewSpec::check` requires (#2153): a
 *  surface of `{}` or of its type alone would match any level, and one
 *  written as a list of its values is not how a view writes it. */
function statesNested(identity: SavedFingerprint): boolean {
  const states = (v: unknown, keys: readonly string[]) => isObj(v) && keys.every((k) => has(v, k));
  const surfaceOk = (f: string) => !has(identity, f) || identity[f] === null || states(identity[f], SURFACE_KEYS);
  if (!["firstSurface", "secondSurface"].every(surfaceOk)) return false;
  const steps = identity.statistics;
  return !Array.isArray(steps) || steps.every((s) => states(s, STEP_KEYS));
}

/** Whether `saved` is the identity of the message whose fingerprint is
 *  `current`: of one edition, both stating every field
 *  {@link IDENTITY_KEYS} names for it, and equal on every field both have.
 *  A field only one side has is not compared, so a fingerprint that gained
 *  a field since the view was saved still matches, and the fields both
 *  have still keep two messages apart. One shared field is not enough
 *  (#1528): an identity that does not say which parameter, level and time
 *  it is names no message. */
export function sameFingerprint(saved: SavedFingerprint, current: unknown): boolean {
  const now = readFingerprint(current);
  if (!now) return false;
  // The edition is compared with the other fields below; a file's of
  // another edition lacks this one's required fields in any case.
  const edition = saved.edition;
  if (edition !== "grib1" && edition !== "grib2") return false;
  if (!statesIdentity(saved, edition)) return false;
  for (const k of IDENTITY_KEYS[edition]) {
    if (!has(now, k)) return false;
  }
  for (const [k, v] of Object.entries(saved)) {
    if (!has(now, k)) continue;
    if (!agrees(v, now[k])) return false;
  }
  return true;
}

/** Whether `saved` agrees with `now` on every key both have, at every
 *  depth (#2153): objects on their shared keys, so a statistical step saved
 *  before it gained its increment keys still matches; lists item by item
 *  when they are as long; anything else when equal. Rust's
 *  `MessageIdentity::matches` compares by the same rule. */
function agrees(saved: unknown, now: unknown): boolean {
  if (Array.isArray(saved) || Array.isArray(now)) {
    return (
      Array.isArray(saved) &&
      Array.isArray(now) &&
      saved.length === now.length &&
      saved.every((v, i) => agrees(v, now[i]))
    );
  }
  if (isObj(saved) && isObj(now)) {
    return Object.entries(saved).every(([k, v]) => !has(now, k) || agrees(v, now[k]));
  }
  return JSON.stringify(saved) === JSON.stringify(now);
}

/** The source in `v`, or nothing when it is not one this build knows. */
export function readSource(v: unknown): ViewSource | undefined {
  if (!isObj(v) || typeof v.uri !== "string" || v.uri === "") return undefined;
  if (v.kind === "file" || v.kind === "store") return { kind: v.kind, uri: v.uri };
  return undefined;
}

/** The selection in `v`, or nothing when it is not a well-formed one. */
export function readSelection(v: unknown): ViewSelection | undefined {
  if (!isObj(v)) return undefined;
  if (v.kind === "message") {
    if (!isIndex(v.index)) return undefined;
    const group = readGroup(v.group);
    return { kind: "message", index: v.index, key: readFingerprint(v.key) ?? null, ...(group ? { group } : {}) };
  }
  if (v.kind === "variable") {
    if (typeof v.variable !== "string" || typeof v.y !== "string" || typeof v.x !== "string") return undefined;
    if (!isObj(v.indices)) return undefined;
    const indices: Record<string, number> = {};
    for (const [k, n] of Object.entries(v.indices)) {
      if (!isIndex(n)) return undefined;
      setKey(indices, k, n);
    }
    return { kind: "variable", variable: v.variable, y: v.y, x: v.x, indices };
  }
  return undefined;
}

/** A saved group, or nothing when it is not a well-formed one: a position
 *  that is not an index is a group left out, not read as 0. */
function readGroup(v: unknown): SavedGroup | undefined {
  if (!isObj(v) || typeof v.id !== "string" || v.id === "" || !isObj(v.at)) return undefined;
  const at: Record<string, number> = {};
  for (const [k, n] of Object.entries(v.at)) {
    if (!isIndex(n)) return undefined;
    setKey(at, k, n);
  }
  return { id: v.id, at };
}

/** Read a saved state as a record of this version.
 *
 *  A state with no `version` was saved by a build before #1065, with every
 *  control at the top level; it is read into the groups here, so a panel
 *  restored after an upgrade keeps its view. `variables` names the slice of
 *  such a state, which held it by position; without them a slice is left
 *  out. A group of the wrong type is left out, as an unknown key is: the
 *  page then keeps that control's default. */
export function readViewRecord(raw: unknown, variables?: readonly RecordVariable[]): ReadRecord {
  if (raw === undefined || raw === null) return { status: "none" };
  if (!isObj(raw)) return { status: "malformed", reason: "the saved view is not an object" };
  if (!("version" in raw)) return { status: "read", record: fromLegacy(raw, variables) };
  const version = raw.version;
  if (typeof version !== "number" || !Number.isInteger(version) || version < 1) {
    return { status: "malformed", reason: `the saved view's version ${JSON.stringify(version)} is not a version` };
  }
  if (version > VIEW_RECORD_VERSION) return { status: "newer", version };
  const record: ViewRecord = { version: VIEW_RECORD_VERSION };
  const source = readSource(raw.source);
  if (source) record.source = source;
  const selection = readSelection(raw.selection);
  if (selection) record.selection = selection;
  for (const k of ["colormap", "scale", "range", "projection", "camera", "overlays", "compare", "animation", "plots", "page"] as const) {
    const g = group<object>(raw[k]);
    if (g) (record as unknown as Obj)[k] = g;
  }
  return { status: "read", record };
}

/** The names a selection keys `variable`'s dimensions by, in order: each
 *  dimension's own name, and for a dimension a variable uses more than once
 *  (a covariance matrix's `(x, x)`), the first of `name#2`, `name#3`, … for
 *  each later use that is no dimension's own name and no earlier key, so each
 *  position has a name of its own: `d, d, d#2` are keyed `d, d#3, d#2`. The
 *  Rust `Selection` keys them by the same rule (#1075). */
export function dimensionKeys(variable: RecordVariable): string[] {
  const own = new Set(variable.dims.map((d) => d.name));
  const taken = new Set<string>();
  const uses = new Map<string, number>();
  return variable.dims.map((d) => {
    const n = (uses.get(d.name) ?? 0) + 1;
    uses.set(d.name, n);
    let key = d.name;
    for (let k = n; n > 1; k++) {
      key = `${d.name}#${k}`;
      if (!own.has(key) && !taken.has(key)) break;
    }
    taken.add(key);
    return key;
  });
}

/** The selection of slice `spec` of `variable`, by name. `null` when an
 *  axis or the held indices do not fit the variable's dimensions. */
export function sliceSelection(
  variable: RecordVariable,
  spec: { yDim: number; xDim: number; sliceIndices: readonly number[] },
): ViewSelection | null {
  const names = dimensionKeys(variable);
  const y = names[spec.yDim];
  const x = names[spec.xDim];
  if (y === undefined || x === undefined || spec.yDim === spec.xDim) return null;
  if (spec.sliceIndices.length !== names.length || !spec.sliceIndices.every(isIndex)) return null;
  const indices: Record<string, number> = {};
  names.forEach((n, i) => {
    setKey(indices, n, spec.sliceIndices[i]);
  });
  return { kind: "variable", variable: variable.name, y, x, indices };
}

/** The slice of `variable` that `selection` names, by position: the map's
 *  axes found by name, and each held index read by its dimension's name. A
 *  dimension the selection does not name is held at 0. `null` when the
 *  selection is another variable's, names an axis `variable` does not have,
 *  or names one axis twice. Indices are not clamped here; the page clamps
 *  them to each dimension's length. */
export function sliceFromSelection(
  variable: RecordVariable,
  selection: ViewSelection,
): { yDim: number; xDim: number; sliceIndices: number[] } | null {
  if (selection.kind !== "variable" || selection.variable !== variable.name) return null;
  const names = dimensionKeys(variable);
  const yDim = names.indexOf(selection.y);
  const xDim = names.indexOf(selection.x);
  if (yDim < 0 || xDim < 0 || yDim === xDim) return null;
  const sliceIndices = names.map((n) => (Object.prototype.hasOwnProperty.call(selection.indices, n) ? selection.indices[n] : 0));
  return { yDim, xDim, sliceIndices };
}

/** The part of a record another panel may start from (#1055): everything
 *  but `page`, which is this page's own. */
export function shareableView(record: ViewRecord): ViewRecord {
  const out = { ...record };
  delete out.page;
  return out;
}

/** The view a page with none of its own starts from (#1062): the user's
 *  default projection and overlays, restored as a saved view is, so a
 *  setting reaches every control a saved choice would. `null` when every
 *  setting is the page's own default, so nothing changes. */
export function defaultsRecord(d: MapDefaults | null): ViewRecord | null {
  if (!d) return null;
  const record: ViewRecord = { version: VIEW_RECORD_VERSION };
  if (d.projection !== "source") record.projection = { target: d.projection };
  const layers: Record<string, SavedLayer> = {};
  if (d.coastlines) layers.coastline = { on: true };
  if (d.borders) layers.borders = { on: true };
  if (d.graticule) layers.graticule = { on: true };
  if (Object.keys(layers).length > 0) record.overlays = { layers };
  return record.projection || record.overlays ? record : null;
}

/** The ViewSpec version this build writes (ADR-0023): Rust's
 *  `fieldglass::VIEW_VERSION`. */
export const VIEW_SPEC_VERSION = 2;

/** The characters of a decimal number, sign and exponent included. What
 *  `Number` then reads of them is a decimal number or nothing. */
const DECIMAL = /^[\d.eE+-]+$/;

/** A control's text as the number it says, or `null` for an empty field or
 *  text that is not a finite decimal number. */
function numberOf(text: string | undefined): number | null {
  // Decimal only: `Number` also reads `0x10`, `0b1` and `0o7`, which no
  // control means.
  if (text === undefined || !DECIMAL.test(text.trim())) return null;
  const n = Number(text);
  return Number.isFinite(n) ? n : null;
}

/** A number as a control shows it, or nothing for none. */
function textOf(n: number | null | undefined): string | undefined {
  return typeof n === "number" && Number.isFinite(n) ? String(n) : undefined;
}

/** Whether `identity` states its edition and every field {@link IDENTITY_KEYS}
 *  names for it, `null` only as {@link statesIdentity} allows, as a ViewSpec
 *  reader requires. */
export function namesAMessage(identity: SavedFingerprint): boolean {
  const edition = identity.edition;
  if (edition !== "grib1" && edition !== "grib2") return false;
  return statesIdentity(identity, edition);
}

/** A message by index and identity, as a ViewSpec names one; `null` when the
 *  index is not a whole number or there is no identity that names it. */
function messageSelection(index: string | number | undefined, identity: SavedFingerprint | null | undefined): SpecSelection | null {
  const n = typeof index === "string" ? numberOf(index) : index;
  if (n === null || n === undefined || !isIndex(n) || !identity || !namesAMessage(identity)) return null;
  return { kind: "message", index: n, identity: { ...identity } };
}

/** A record's selection as a ViewSpec states it. A message the record kept
 *  no identity for is left out: a shared view has to say which one it is. */
function specSelection(selection: ViewSelection): SpecSelection | null {
  if (selection.kind === "message") return messageSelection(selection.index, selection.key);
  return { ...selection, indices: { ...selection.indices } };
}

/** An arrow component as a ViewSpec names it (#1048). On a GRIB panel it is
 *  a message, by index and identity. On a slice panel the page keys it by
 *  its variable's name, and it is held at the map's slice, so it is that
 *  variable with the map's axes and held indices, whole: a reader refuses
 *  any other. `null` when neither names it. */
function componentSelection(
  index: string | undefined,
  key: SavedFingerprint | undefined,
  map: ViewSelection | undefined,
): SpecSelection | null {
  const name = key?.variable;
  if (typeof name !== "string" || key?.edition !== undefined) return messageSelection(index, key);
  if (map?.kind !== "variable") return null;
  const indices: Record<string, number> = {};
  for (const [n, at] of Object.entries(map.indices)) setKey(indices, n, at);
  return { kind: "variable", variable: name, y: map.y, x: map.x, indices };
}

/** A ViewSpec's arrow component as the record keeps it, the way back from
 *  {@link componentSelection}: a message's index and identity, or a
 *  variable's index in `variables` (none when it is not there, and the page
 *  then finds it by name) and its name as the key. */
function recordComponent(
  selection: SpecSelection | null | undefined,
  variables?: readonly RecordVariable[],
): { index?: string; key?: SavedFingerprint } {
  if (!selection) return {};
  if (selection.kind === "message") return { index: String(selection.index), key: readFingerprint(selection.identity) };
  const own = variables?.find((x) => x.name === selection.variable);
  return { index: own ? String(own.index) : "", key: { variable: selection.variable } };
}

/** The map layers a ViewSpec names otherwise than this page does (#2149):
 *  the view names each as the theme color that draws it
 *  (`fieldglass.mapCoastlines`), and the page by the id its controls carry
 *  (`color-coastline`). The page's record keeps its own ids, so a panel
 *  saved by any earlier version restores its layers as it saved them. */
const SPEC_LAYER_OF_PAGE: Readonly<Record<string, string>> = { coastline: "coastlines" };

/** The ViewSpec's name for the page's layer `id`. */
function specLayerName(id: string): string {
  return has(SPEC_LAYER_OF_PAGE, id) ? SPEC_LAYER_OF_PAGE[id] : id;
}

/** The page's id for the ViewSpec's layer `name`, or nothing for a page id
 *  the view names otherwise, which is no name of this view format: a view
 *  that says `coastline` asks for no layer of this page's. */
function pageLayerId(name: string): string | undefined {
  for (const [id, spec] of Object.entries(SPEC_LAYER_OF_PAGE)) {
    if (spec === name) return id;
    if (id === name) return undefined;
  }
  return name;
}

/** A layer's color as a ViewSpec keeps it: the color the user picked, or
 *  `null` to follow the theme (the record's `colorUserSet`, #1340). */
function pickedColor(color: string | undefined, userSet: boolean | undefined): string | null {
  return userSet === true && color !== undefined ? color : null;
}

/** The dimension names, in order, that a variable selection holds indices
 *  for: the variable's own when `variables` has it, else the selection's
 *  keys in the order they were written. */
function namesOf(selection: Extract<ViewSelection, { kind: "variable" }>, variables?: readonly RecordVariable[]): string[] {
  const v = variables?.find((x) => x.name === selection.variable);
  return v ? dimensionKeys(v) : Object.keys(selection.indices);
}

/** A Bounds latitude field's text as a view holds it: its number, or `null`
 *  when empty, not one, or past a pole. A view refuses a latitude past a
 *  pole even on Auto, so one typed in the fields, which drew nothing, is
 *  left out rather than make the view of what was drawn one no reader takes
 *  (#2810). */
function latitudeOf(text: string | undefined): number | null {
  const lat = numberOf(text);
  return lat !== null && isLatitude(lat) ? lat : null;
}

/** The window the Bounds fields of `camera` name, as `typedMapWindow` in
 *  main.ts reads them with `boundsWindow`: all four edges enclosing an area,
 *  a box across the date line (`179` to `-179.5`) as the window east from
 *  its west edge (`179` to `180.5`, #2695). Null for any other box, which the
 *  page does not draw as a window. */
function drawnWindow(camera: NonNullable<ViewRecord["camera"]>): MapWindow | null {
  const [latMin, latMax, lonMin, lonMax] = [camera.latMin, camera.latMax, camera.lonMin, camera.lonMax].map(numberOf);
  if (latMin === null || latMax === null || lonMin === null || lonMax === null) return null;
  return boundsWindow(latMin, latMax, lonMin, lonMax);
}

/** `record` as the ViewSpec a view is shared as (#1528): the same groups,
 *  values typed, page bookkeeping left out, and each field named by
 *  identity or by name rather than by position. This is how a record saved
 *  since #1065, or before it through {@link readViewRecord}, migrates.
 *
 *  - `scale.log` is `scaleMode` `log10` or `linear`; `projection.flipY` is
 *    `orientation` `flipped` or `north_up`.
 *  - A control's text is its number, and `null` when empty or not one.
 *  - The projection keeps the center the target uses: the orthographic
 *    target's latitude and longitude, the polar target's hemisphere and
 *    central meridian, a world target's central meridian.
 *  - A color is kept only when the user picked it; otherwise `null`, which
 *    follows the theme.
 *  - The page's `coastline` layer is `coastlines` and its `vectors` are
 *    `arrows`, as the theme colors name them (#2149).
 *  - A manual window whose Bounds fields form no box the renderer draws
 *    ({@link drawnWindow}) is `auto`, as the page draws no window for it,
 *    so the view is one a reader takes (#2153). One across the date line
 *    is written with its east edge past 180 (#2695). A latitude past a pole
 *    is `null` (#2810).
 *  - Field B and the arrows' U and V are named by index and identity; on
 *    a slice panel, Field B is the same variable at its held indices, and
 *    U and V are their variables at the map's, by dimension name.
 *
 *  `fieldglass` is the version of the build that writes it. */
export function viewSpecOf(record: ViewRecord, fieldglass: string | null, variables?: readonly RecordVariable[]): ViewSpec {
  const spec: ViewSpec = { version: VIEW_SPEC_VERSION, fieldglass };
  if (record.source) spec.source = { ...record.source };
  const selection = record.selection ? specSelection(record.selection) : null;
  if (selection) spec.selection = selection;
  const { colormap, scale, range, projection, camera, overlays, compare, animation, plots } = record;
  if (colormap) spec.colormap = { name: colormap.name ?? null, reverse: colormap.reverse === true };
  if (scale && scale.log !== undefined) spec.scaleMode = scale.log ? "log10" : "linear";
  if (range) spec.range = { mode: range.mode === "manual" ? "manual" : "auto", min: numberOf(range.min), max: numberOf(range.max) };
  if (projection) {
    const target = projection.target ?? null;
    const out: NonNullable<ViewSpec["projection"]> = {
      target: target as Projection | null,
      preset: null,
      centerLat: null,
      centerLon: null,
      resampling: (projection.resampling ?? null) as Resampling | null,
      orientation: projection.flipY === undefined ? null : projection.flipY ? "flipped" : "north_up",
    };
    if (target === "orthographic") {
      out.centerLat = numberOf(projection.centerLat);
      out.centerLon = numberOf(projection.centerLon);
    } else if (target === "polar_stereographic") {
      out.preset = (projection.polarPreset ?? null) as ProjectionPreset | null;
      out.centerLon = numberOf(projection.centralMeridian);
    } else if (target !== null && isWorldProjection(target)) {
      out.centerLon = numberOf(projection.worldMeridian);
    }
    spec.projection = out;
  }
  if (camera) {
    // A manual window is written as the box drawn, so one typed across the
    // date line keeps its east edge past 180, which is how a view states it.
    const drawn = camera.mode === "manual" ? drawnWindow(camera) : null;
    spec.camera = {
      mode: drawn ? "manual" : "auto",
      latMin: latitudeOf(camera.latMin),
      latMax: latitudeOf(camera.latMax),
      lonMin: numberOf(camera.lonMin),
      lonMax: drawn ? drawn.lonMax : numberOf(camera.lonMax),
    };
  }
  if (overlays) {
    const layers: NonNullable<NonNullable<ViewSpec["overlays"]>["layers"]> = {};
    for (const [id, l] of Object.entries(overlays.layers ?? {})) {
      Object.defineProperty(layers, specLayerName(id), {
        value: { on: l.on === true, color: pickedColor(l.color, l.colorUserSet), width: numberOf(l.width) },
        enumerable: true,
        writable: true,
        configurable: true,
      });
    }
    const c = overlays.contours;
    const v = overlays.vectors;
    spec.overlays = {
      layers,
      graticuleSpacing: numberOf(overlays.graticuleSpacing),
      contours: c
        ? { on: c.on === true, color: pickedColor(c.color, c.colorUserSet), width: numberOf(c.width), interval: numberOf(c.interval), only: c.only === true }
        : null,
      arrows: v
        ? {
            // A held pair draws no arrows (#2293), so a shared view has none.
            on: v.on === true && v.heldAt === undefined,
            u: componentSelection(v.u, v.uKey, record.selection),
            v: componentSelection(v.v, v.vKey, record.selection),
            picked: v.picked === true,
            spacing: numberOf(v.spacing),
            color: pickedColor(v.color, v.colorUserSet),
            width: numberOf(v.width),
          }
        : null,
    };
  }
  if (compare) {
    let fieldB: SpecSelection | null = messageSelection(compare.fieldB, compare.keyB);
    const a = record.selection;
    if (!fieldB && compare.indicesB && a?.kind === "variable") {
      const names = namesOf(a, variables);
      if (names.length === compare.indicesB.length) {
        const indices: Record<string, number> = {};
        names.forEach((n, i) => setKey(indices, n, compare.indicesB![i]));
        fieldB = { kind: "variable", variable: a.variable, y: a.y, x: a.x, indices };
      }
    }
    spec.compare = { op: compare.op ? compare.op : null, fieldB };
  }
  if (animation) spec.animation = { dim: animation.dim ?? null, speed: numberOf(animation.speed), loop: animation.loop === true };
  if (plots) spec.plots = { zonal: plots.zonal === true, line: plots.line === true, lineAxis: plots.lineAxis ?? null };
  return spec;
}

/** A ViewSpec as the record the page restores, the way back from
 *  {@link viewSpecOf}: numbers as the text a control shows, `orientation`
 *  as `flipY`, `scaleMode` as `scale.log`, a picked color with
 *  `colorUserSet`, and the center on the field the target reads. A variable
 *  Field B becomes its held indices in the dimension order of `variables`'
 *  entry for it, or of its own keys. It has no `page`: a view opened from a
 *  document starts with this page's own defaults. */
export function recordOfView(spec: ViewSpec, variables?: readonly RecordVariable[]): ViewRecord {
  const record: ViewRecord = { version: VIEW_RECORD_VERSION };
  if (spec.source) record.source = { ...spec.source };
  const sel = spec.selection;
  if (sel) {
    record.selection =
      sel.kind === "message"
        ? { kind: "message", index: sel.index, key: readFingerprint(sel.identity) ?? null }
        : { kind: "variable", variable: sel.variable, y: sel.y, x: sel.x, indices: { ...sel.indices } };
  }
  const color = (c: string | null | undefined) => (c ? { color: c, colorUserSet: true } : { colorUserSet: false });
  if (spec.colormap) record.colormap = pruned({ name: spec.colormap.name ?? undefined, reverse: spec.colormap.reverse === true });
  if (spec.scaleMode) record.scale = { log: spec.scaleMode === "log10" };
  if (spec.range) record.range = pruned({ mode: spec.range.mode ?? "auto", min: textOf(spec.range.min), max: textOf(spec.range.max) });
  const p = spec.projection;
  if (p) {
    const target = p.target ?? undefined;
    const center = textOf(p.centerLon);
    const orientation: Orientation | null | undefined = p.orientation;
    record.projection = pruned({
      target,
      centerLat: target === "orthographic" ? textOf(p.centerLat) : undefined,
      centerLon: target === "orthographic" ? center : undefined,
      polarPreset: target === "polar_stereographic" ? (p.preset ?? undefined) : undefined,
      centralMeridian: target === "polar_stereographic" ? center : undefined,
      worldMeridian: target !== undefined && isWorldProjection(target) ? center : undefined,
      resampling: p.resampling ?? undefined,
      flipY: orientation ? orientation === "flipped" : undefined,
    });
  }
  if (spec.camera) {
    const c = spec.camera;
    record.camera = pruned({ mode: c.mode ?? "auto", latMin: textOf(c.latMin), latMax: textOf(c.latMax), lonMin: textOf(c.lonMin), lonMax: textOf(c.lonMax) });
  }
  const o = spec.overlays;
  if (o) {
    const layers: Record<string, SavedLayer> = {};
    for (const [name, l] of Object.entries(o.layers ?? {})) {
      const id = pageLayerId(name);
      if (id === undefined) continue;
      Object.defineProperty(layers, id, {
        value: pruned({ on: l.on === true, ...color(l.color), width: textOf(l.width) }),
        enumerable: true,
        writable: true,
        configurable: true,
      });
    }
    const c = o.contours;
    const v = o.arrows;
    const u = recordComponent(v?.u, variables);
    const vv = recordComponent(v?.v, variables);
    record.overlays = pruned({
      layers: Object.keys(layers).length > 0 ? layers : undefined,
      graticuleSpacing: textOf(o.graticuleSpacing),
      contours: c ? pruned({ on: c.on === true, ...color(c.color), width: textOf(c.width), interval: textOf(c.interval), only: c.only === true }) : undefined,
      vectors: v
        ? pruned({
            on: v.on === true,
            u: u.index,
            uKey: u.key,
            picked: v.picked === true ? true : undefined,
            v: vv.index,
            vKey: vv.key,
            spacing: textOf(v.spacing),
            ...color(v.color),
            width: textOf(v.width),
          })
        : undefined,
    });
  }
  const cmp = spec.compare;
  if (cmp) {
    const b = cmp.fieldB;
    let indicesB: number[] | undefined;
    if (b?.kind === "variable") indicesB = namesOf(b, variables).map((n) => (has(b.indices, n) ? b.indices[n] : 0));
    record.compare = pruned({
      op: cmp.op ?? undefined,
      fieldB: b?.kind === "message" ? String(b.index) : undefined,
      keyB: b?.kind === "message" ? readFingerprint(b.identity) : undefined,
      indicesB,
    });
  }
  if (spec.animation) {
    const a = spec.animation;
    record.animation = pruned({ dim: a.dim ?? undefined, speed: textOf(a.speed), loop: a.loop === true });
  }
  if (spec.plots) {
    const pl = spec.plots;
    record.plots = pruned({ zonal: pl.zonal === true, line: pl.line === true, lineAxis: pl.lineAxis ?? undefined });
  }
  return record;
}

/** A difference with another map as a page saved it (#1070), or
 *  `undefined` for anything else. */
function crossRider(v: unknown): { op: string; view: string; caption: string } | undefined {
  const c = v as { op?: unknown; view?: unknown; caption?: unknown } | null | undefined;
  return c && typeof c.op === "string" && typeof c.view === "string" && typeof c.caption === "string"
    ? { op: c.op, view: c.view, caption: c.caption }
    : undefined;
}

/** A state saved before #1065, read into this version's groups. Its keys
 *  were the controls' own, at the top level. */
function fromLegacy(s: Obj, variables?: readonly RecordVariable[]): ViewRecord {
  const rec = group<Obj>;
  const layers = group<Record<string, SavedLayer>>(s.layers);
  const shown = rec(s.rangeShown);
  const filled = rec(s.rangeFilled);
  const record: ViewRecord = {
    version: VIEW_RECORD_VERSION,
    colormap: pruned({ name: str(s.colormap), reverse: bool(s.reverseColormap) }),
    scale: pruned({ log: bool(s.scaleLog) }),
    range: pruned({
      mode: str(s.rangeMode),
      min: str(s.rangeMin),
      max: str(s.rangeMax),
      shown: shown ? pruned({ min: str(shown.min), max: str(shown.max) }) : undefined,
      filled: filled ? pruned({ min: bool(filled.min), max: bool(filled.max) }) : undefined,
    }),
    projection: pruned({
      target: str(s.projection),
      centerLon: str(s.centerLon),
      centerLat: str(s.centerLat),
      polarPreset: str(s.polarPreset),
      centralMeridian: str(s.centralMeridian),
      worldMeridian: str(s.worldMeridian),
      resampling: str(s.resampling),
      flipY: bool(s.flipY),
    }),
    camera: pruned({
      mode: str(s.boundsMode),
      latMin: str(s.boundsLatMin),
      latMax: str(s.boundsLatMax),
      lonMin: str(s.boundsLonMin),
      lonMax: str(s.boundsLonMax),
      shown: group<Record<string, string | undefined>>(s.boundsShown),
      filled: group<Record<string, boolean>>(s.boundsFilled),
    }),
    overlays: pruned({
      layers,
      graticuleSpacing: str(s.graticuleSpacing),
      contours: pruned({
        on: bool(s.contours),
        color: str(s.contourColor),
        colorUserSet: bool(s.contourColorUserSet),
        width: str(s.contourWidth),
        interval: str(s.contourInterval),
        only: bool(s.contoursOnly),
      }),
      vectors: pruned({
        on: bool(s.vectors),
        v: str(s.vectorFieldV),
        vKey: readFingerprint(s.vectorKeyV),
        spacing: str(s.vectorSpacing),
        color: str(s.vectorColor),
        colorUserSet: bool(s.vectorColorUserSet),
        width: str(s.vectorWidth),
      }),
    }),
    compare: pruned({
      op: str(s.compareOp),
      fieldB: str(s.compareFieldB),
      keyB: readFingerprint(s.compareKeyB),
      indicesB: Array.isArray(s.compareIndices) && s.compareIndices.every(isIndex) ? (s.compareIndices as number[]) : undefined,
    }),
    animation: pruned({ dim: str(s.animateDim), speed: str(s.animSpeed), loop: bool(s.animLoop) }),
    plots: pruned({ zonal: bool(s.zonal), line: bool(s.linePlot), lineAxis: str(s.lineAxis) }),
    page: pruned({
      drawer: group<DrawerState>(s.drawer),
      inventory: group<InventoryState>(s.inventory),
      kept: group<KeptRecord>(s.kept),
      pausedRange: Array.isArray(s.pausedRange) ? (s.pausedRange as number[]) : undefined,
      pausedPage: typeof s.pausedPage === "number" ? s.pausedPage : undefined,
      focusAfterPick: bool(s.focusAfterPick),
      compareWith: crossRider(s.compareWith),
    }),
  };
  // The slice was held by position, with the variable's name beside it
  // (#839); a name is read by name, as the page read it.
  const slice = rec(s.slice);
  if (slice && variables) {
    const v = typeof s.sliceName === "string"
      ? variables.find((x) => x.name === s.sliceName)
      : variables.find((x) => x.index === slice.variableIndex);
    const indices = slice.sliceIndices;
    if (v && isIndex(slice.yDim) && isIndex(slice.xDim) && Array.isArray(indices) && indices.every(isIndex)) {
      const sel = sliceSelection(v, { yDim: slice.yDim, xDim: slice.xDim, sliceIndices: indices as number[] });
      if (sel) record.selection = sel;
    }
  }
  return pruned(record) as ViewRecord;
}
