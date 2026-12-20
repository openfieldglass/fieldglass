// The browser host, run through the ADR-0006 conformance suite (#573).
//
//   crates/fieldglass-wasm/build.sh nodejs
//   node crates/fieldglass-wasm/tests/node/conformance.mjs
//
// The suite is `crates/fieldglass/conformance/suite.json`: cases and expected
// observations, recorded by `fieldglass`'s own runner. Nothing here is a
// translation of that runner — this file reads the same JSON and drives the
// **built wasm module through its JavaScript surface**, which is the only way
// the browser binding's own work (serde-wasm-bindgen conversion, the typed
// arrays, the error mapping) is under test at all.
//
// Three runners share this one file of expectations:
//
//   fieldglass/tests/conformance.rs        Session, native and wasm32-wasip1
//   fieldglass-napi/src/conformance_host   the napi handles
//   this file                              the browser bundle, from Node
//
// It is a CI gate, not a manual check: it needs no sample
// corpus, only the committed fixtures and a built `pkg/nodejs`. It therefore
// fails loudly when the bundle is missing rather than skipping — a conformance
// runner that quietly compared nothing is worse than none.
//
// # One difference from the Rust comparator, stated
//
// The Rust side compares JSON integers exactly and only real-valued leaves
// within the tolerance (ADR-0009: the discrete decisions agree exactly across
// targets, so comparing them loosely gives away coverage). JavaScript has one
// number type and `JSON.parse` cannot tell `1` from `1.0`, so this runner
// applies the tolerance to every number. The distinction costs nothing here:
// the tolerance is `1e-9 + 1e-9 * |expected|` and no count, length or byte in
// the suite exceeds ~10^5, so the slack on a discrete value stays below 10^-4
// where the smallest real difference is 1.

import { createRequire } from 'node:module';
import { readFileSync, existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';
import { getEventListeners } from 'node:events';
import { isDeepStrictEqual } from 'node:util';

const require = createRequire(import.meta.url);
const here = dirname(fileURLToPath(import.meta.url));
const repoRoot = join(here, '..', '..', '..', '..');

// `--pkg <dir>` picks a different build — the `+simd128` one, say, which is
// where a float result would most plausibly move.
const pkgArg = process.argv.indexOf('--pkg');
const pkgDir = pkgArg === -1 ? 'crates/fieldglass-wasm/pkg/nodejs' : process.argv[pkgArg + 1];
const WASM = join(repoRoot, pkgDir, 'fieldglass_wasm.js');
const SUITE = join(repoRoot, 'crates/fieldglass/conformance/suite.json');

for (const [path, how] of [
  [WASM, 'crates/fieldglass-wasm/build.sh nodejs'],
  [SUITE, 'it is committed; check out the repository'],
]) {
  if (!existsSync(path)) {
    console.error(`missing: ${path}\n  ${how}`);
    process.exit(1);
  }
}

const wasm = require(WASM);
const suite = JSON.parse(readFileSync(SUITE, 'utf8'));

// ---------------------------------------------------------------------------
// The observation
// ---------------------------------------------------------------------------

/** `fieldglass::conformance::sample_indices`, to the integer. */
function sampleIndices(len) {
  if (len === 0) return [];
  const out = [0, Math.floor(len / 4), Math.floor(len / 2), Math.floor(len / 4) * 3, len - 1];
  return [...new Set(out)].sort((a, b) => a - b);
}

/** A real-valued leaf, in the spelling `fieldglass::conformance::real` uses:
 *  `null` for absent, the number when it is finite, and the *name*
 *  `"nonFinite"` otherwise. Deliberately not `"NaN"` / `"Infinity"`: JavaScript
 *  and Rust spell those differently, and which non-finite it was is not
 *  something the hosts have to agree on. */
function real(v) {
  if (v === null || v === undefined) return null;
  return Number.isFinite(v) ? v : 'nonFinite';
}

/** Every place a returned object held `undefined`, by path. */
const undefinedValues = [];

/** The wire contract, checked on everything this host returns (#574): a Rust
 *  `None` crosses as `null` under its own key, never as `undefined` and never
 *  as a missing key. `compare` catches a missing key, because the recording
 *  writes every one; this catches the other half, which a comparison alone
 *  cannot, since `undefined` and `null` both mean "nothing" to a lenient reader
 *  and it was exactly that leniency that let #288 through.
 *
 *  An `undefined` is recorded as a failure and read as `null`, so the case's
 *  own comparison still runs and reports anything else it finds.
 *
 *  Only plain objects and arrays are walked. A `Map` — what serde-wasm-bindgen
 *  gives a Rust map by default — comes back untouched, and `compare` then
 *  reports every key as missing, which is a loud failure rather than a silent
 *  pass. No DTO holds a map today; if one does, this is where to teach it. */
function wire(v, where) {
  if (v === undefined) {
    undefinedValues.push(where);
    return null;
  }
  if (Array.isArray(v)) return v.map((x, i) => wire(x, `${where}[${i}]`));
  if (v && typeof v === 'object' && v.constructor === Object) {
    return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, wire(x, `${where}.${k}`)]));
  }
  return v;
}

/** The case being observed, for the paths `wire` records. */
let current = '';

/** A `Georef` as the suite records one: everything but `geometry`, which is
 *  `core`'s tagged enum and deliberately outside the host contract. */
function georef(grid) {
  const { geometry, ...rest } = wire(grid, `${current}: grid`);
  void geometry;
  return rest;
}

function paletteOptions(args) {
  return {
    colormap: args.colormap ?? null,
    colormapTable: args.colormapTable ?? null,
    reversed: args.reversed ?? false,
    min: args.rangeMin ?? null,
    max: args.rangeMax ?? null,
    scale: args.scale ?? null,
  };
}

function decodeOptions(args) {
  // A case may send the object as it stands, to pin a refusal (#1073).
  return args.decodeOptions ?? { dtype: args.dtype ?? 'auto' };
}

/** What a line contributes to an observation —
 *  `fieldglass::conformance::line_value` (#172). Every point, not a sample: a
 *  line is one axis long. A plain object rather than a class, so its `mask` may
 *  arrive as an array or a typed array; `Array.from` reads either. */
function lineObservation(returned) {
  const line = wire(returned, `${current}: line`);
  const values = Array.from(line.values.data);
  const mask = Array.from(line.mask);
  return {
    dtype: line.values.dtype,
    len: values.length,
    maskLen: mask.length,
    maskOnes: mask.reduce((n, m) => n + (m === 1 ? 1 : 0), 0),
    variable: line.variable,
    units: line.units,
    dimension: line.dimension,
    coordinates: line.coordinates ? Array.from(line.coordinates).map(real) : null,
    coordinateUnits: line.coordinateUnits,
    // Read as keys of their own (#1575): a binding that dropped either one
    // leaves `undefined` here, which `compare` reports against the recording.
    coordinateCalendar: line.coordinateCalendar,
    coordinateVertical: line.coordinateVertical,
    coordinateNotDated: line.coordinateNotDated,
    coordinateCalendarNotDated: line.coordinateCalendarNotDated,
    coordinateDates: line.coordinateDates,
    stats: line.stats,
    points: values.map((v, i) => (mask[i] === 1 ? real(v) : null)),
  };
}

/** What a decoded field contributes to an observation —
 *  `fieldglass::conformance::field_value`. Shared by `decode` and `combine`,
 *  which record the same shape because `combine` answers a `Field` too. */
function fieldObservation(field) {
  const values = field.values();
  const mask = field.mask();
  return {
    dtype: field.dtype(),
    len: values.length,
    maskLen: mask.length,
    maskOnes: mask.reduce((n, m) => n + (m === 1 ? 1 : 0), 0),
    ni: field.ni(),
    nj: field.nj(),
    parameter: field.parameter(),
    units: field.units(),
    stats: wire(field.stats(), `${current}: stats`),
    georef: georef(field.georef()),
    // `null` unless the field is a band-limited spectral one (#637).
    truncation: wire(field.truncation(), `${current}: truncation`),
    samples: sampleIndices(values.length).map((i) => ({
      i,
      // Read the mask first, as the DTO's own doc says: the buffer holds
      // *something* at a masked slot and it is not data.
      v: mask[i] === 1 ? real(values[i]) : null,
      m: mask[i],
    })),
  };
}

/** The keys of a `decodeDisplay` observation this binding answers (#1082).
 *  `DisplayFieldHandle` has no `values()` or `mask()` by design, since its values
 *  are not the file's, so the recorded `dtype`, lengths and samples are not
 *  asked here; `renderDisplay` and `warpDisplay` cover the values. */
const DISPLAY_FIELD_KEYS = ['ni', 'nj', 'reduction', 'parameter', 'units', 'georef', 'truncation'];

/** The three display drawing calls, and the display field itself. */
function displayObservation(handle, display, op, args) {
  if (op === 'decodeDisplay') {
    return {
      ni: display.ni(),
      nj: display.nj(),
      reduction: display.reduction(),
      parameter: display.parameter(),
      units: display.units(),
      georef: georef(display.georef()),
      truncation: wire(display.truncation(), `${current}: truncation`),
    };
  }
  if (op === 'warpDisplay') {
    return warpObservation(
      handle.warpDisplay(display, {
        resampling: args.resampling ?? 'bilinear',
        bounds: args.bounds ?? null,
        width: args.width ?? null,
        height: args.height ?? null,
      }),
    );
  }
  // The stats a page holds from its own full decode of the same message.
  let stats = null;
  if (args.fullStats !== false) {
    const full = handle.decode(args.index, { dtype: 'auto' });
    try {
      stats = full.stats();
    } finally {
      full.free();
    }
  }
  if (op === 'paletteDisplay') {
    return paletteObservation(handle.paletteDisplay(display, stats, paletteOptions(args)));
  }
  return rasterObservation(handle.renderDisplay(display, stats, paletteOptions(args), args.orientation ?? null));
}

function warpObservation(out) {
  return {
    width: out.width,
    height: out.height,
    bounds: Array.from(out.bounds),
    len: out.values.length,
    maskOnes: out.mask.reduce((n, m) => n + (m === 1 ? 1 : 0), 0),
    samples: sampleIndices(out.values.length).map((i) => ({
      i,
      v: out.mask[i] === 1 ? real(out.values[i]) : null,
      m: out.mask[i],
    })),
  };
}

/** The color range a render or a palette reports (#1156), as the suite
 *  records it: the ends and the center through `real`, the rest as given. */
function rangeObservation(range) {
  const r = wire(range, `${current}: range`);
  if (r === null) return null;
  return { ...r, usedMin: real(r.usedMin), usedMax: real(r.usedMax), center: real(r.center) };
}

function paletteObservation(p) {
  return {
    t0: real(p.t0),
    t1: real(p.t1),
    scale: p.scale,
    lutLen: p.lut.length,
    lutSamples: sampleIndices(p.lut.length).map((i) => ({ i, b: p.lut[i] })),
    maskedRgba: Array.from(p.maskedRgba),
    range: rangeObservation(p.range),
  };
}

/** What `render` and `renderDisplay` return: `{ rgba, width, height, range }`,
 *  `Session::render`'s `Raster` with the bytes as a `Uint8Array`. */
function rasterObservation(raster) {
  const { rgba, width, height } = raster;
  let opaque = 0;
  for (let k = 3; k < rgba.length; k += 4) if (rgba[k] === 255) opaque += 1;
  return {
    width,
    height,
    rgbaLen: rgba.length,
    opaque,
    pixels: sampleIndices(rgba.length / 4).map((i) => ({
      i,
      rgba: Array.from(rgba.subarray(i * 4, i * 4 + 4)),
    })),
    range: rangeObservation(raster.range),
  };
}

/** What the browser host answers for one case. A failure becomes the shape
 *  the Rust runner records, the error's whole wire form less its prose
 *  (`thrownObservation`) — and the code is really there, because `throw()`
 *  sets it on the JS `Error`. */
/** Error codes only a *transport* can produce, which this binding does not have.
 *
 *  `wasm.open` takes a `Uint8Array` the page already fetched, so the host holds
 *  every byte before it opens anything. A short read means a source that served
 *  fewer bytes than it was asked for, which is a thing only an incremental
 *  transport can do — the same reason `short_read` was unreachable through
 *  `Session` at all until #709 gave it `open_source`.
 *
 *  So these codes are proved reachable through the *library* and not through
 *  this binding, and the list is named here rather than inferred so it cannot
 *  quietly grow: every other code still has to come out of a real call. When the
 *  browser façade gains a source-taking open (#114's large files, #247's range
 *  requests), the entry goes and the case starts comparing. */
const CODES_NEEDING_A_TRANSPORT = new Set(['short_read']);

/** Error codes only a store whose source holds part of it can produce.
 *
 *  Every suite subject is a file opened from bytes that hold all of it, so no
 *  case can owe a key. `not_fetched` is proved through this binding by
 *  `zarr.mjs`, which opens a store without a chunk, reads the keys off the
 *  thrown error, fetches them and reads again (#1171). */
const CODES_NEEDING_A_STORE = new Set(['not_fetched']);

/** Error codes that only an op this binding does not bind can give, each
 *  with the ops that give it.
 *
 *  `invalid_view` (#1528, ADR-0023 decision 13): a view document or a PNG's
 *  view chunk refused. Only `readView`, `viewInPng` and `pngWithView` refuse
 *  with it, and the browser module builds without the `view` feature, so all
 *  three are in `OPS_THIS_BINDING_DOES_NOT_BIND`. The Node addon's runner
 *  reaches it through the same cases.
 *
 *  Named rather than inferred, and held to two checks after the run: every
 *  suite case that expects the code uses one of the ops named (so no bound op
 *  could have reached it), and no case reached it anyway. When the module
 *  binds views, the ops leave `OPS_THIS_BINDING_DOES_NOT_BIND`, the first
 *  check fails until the entry here goes, and the code is proved again. */
const CODES_ONLY_THROUGH_UNBOUND_OPS = new Map([
  ['invalid_view', ['readView', 'viewInPng', 'pngWithView']],
]);

/** Error codes only a call run under a cancel flag can give.
 *
 *  `canceled` (#1527): the Node addon runs its long calls off its thread under
 *  a cancel flag that an `AbortSignal` sets. The browser module binds no flag
 *  and runs every call to its end on the caller's thread, so nothing through
 *  it can cancel, and no suite case can ask for one: a case is one call, run
 *  to its end. The umbrella's own runner excuses it under the same name
 *  (`CODES_NEEDING_A_CANCEL` in `crates/fieldglass/tests/conformance.rs`), and
 *  `crates/fieldglass/tests/cancel.rs` and the addon's `off_thread.rs` tests
 *  prove it reachable.
 *
 *  Held to three checks after the run, each of which means the entry should
 *  go: a suite case expects the code, a case reached it through this binding,
 *  or the module or its handle has an export or method named for cancel,
 *  abort or signal (see `cancelPaths`). */
const CODES_NEEDING_A_CANCEL = new Set(['canceled']);

/** The module's exports and `handle`'s methods whose names say they cancel. */
function cancelPaths(handle) {
  const names = [
    ...Object.keys(wasm),
    ...Object.getOwnPropertyNames(Object.getPrototypeOf(handle)).map((m) => `handle.${m}`),
  ];
  return names.filter((n) => /cancel|abort|signal/i.test(n));
}

/** Suite ops this binding has no call for, each with the reason.
 *
 *  `axisValues` (#1575): the browser module does not bind
 *  `Session::axis_values`, so a page has no way to ask it for an axis's
 *  coordinates. The calendar and the vertical orientation still cross this
 *  binding on `decodeLine`'s line, which is compared. Named here rather than
 *  inferred, as `CODES_NEEDING_A_TRANSPORT` is: when the module binds it, the
 *  entry goes and the cases start comparing.
 *
 *  The list cannot outlive the binding: before any case runs, the runner opens
 *  a handle and fails if it has a method of the name of a listed op (see
 *  `listedButBound`). Without that, a module that gained `axisValues` would
 *  still skip its cases and pass while comparing nothing. */
const OPS_THIS_BINDING_DOES_NOT_BIND = new Map([
  ['axisValues', 'the browser module has no axisValues call'],
  // #1528: the view document and its PNG chunk are read and written by the
  // Node addon only; the browser module builds without the `view` feature.
  ['readView', 'the browser module does not bind fieldglass::read_view'],
  ['viewInPng', 'the browser module does not bind fieldglass::view_in_png'],
  ['pngWithView', 'the browser module does not bind fieldglass::png_with_view'],
]);

/** Whether this build reads BUFR (#1997): the full entry,
 *  `@fieldglass/wasm/full`, does, and the default one leaves it out (owner
 *  decision, 2026-12-15). A default build skips the suite's `bufr/` cases,
 *  which ask its calls or open its files; the full build compares every one,
 *  counted below. */
const READS_BUFR = typeof wasm.Handle.prototype.reportMessages === 'function';

/** The suite's `bufr/` cases, each compared on a build that reads BUFR. */
const BUFR_CASES = suite.cases.filter((c) => c.id.startsWith('bufr/')).length;

/** The listed ops `handle` has a method for: each one is a skip that should
 *  have become a comparison. */
function listedButBound(handle) {
  return [...OPS_THIS_BINDING_DOES_NOT_BIND.keys()].filter((op) => typeof handle[op] === 'function');
}

/** Whether this binding can pose the question a case asks at all. */
function comparable(caseSpec) {
  if (OPS_THIS_BINDING_DOES_NOT_BIND.has(caseSpec.op)) return false;
  if (!READS_BUFR && caseSpec.id.startsWith('bufr/')) return false;
  return caseSpec.args.shortRead === null || caseSpec.args.shortRead === undefined;
}

function observe(caseSpec) {
  const path = join(repoRoot, 'crates', caseSpec.fixture);
  let bytes = readFileSync(path);
  if (caseSpec.args.truncate !== null && caseSpec.args.truncate !== undefined) {
    bytes = bytes.subarray(0, Math.min(caseSpec.args.truncate, bytes.length));
  }
  try {
    return run(caseSpec, new Uint8Array(bytes));
  } catch (e) {
    lastThrown = e;
    return { error: thrownObservation(e) };
  }
}

/** The error a case threw, for the `wrong_addressing` check below. */
let lastThrown = null;

/** The properties `throw()` set on an error, prose aside (#2144).
 *
 *  Every own property but `name`, `stack` and `cause`, which a JS `Error`
 *  has of its own, with the prose reduced as the suite records it: `detail`
 *  dropped, and `hasMessage` and `hasHelp` for `message` and `help`. So the
 *  whole wire form is compared, and a field this binding drops, adds or
 *  renders differently is a disagreement. */
function thrownObservation(e) {
  if (!(e instanceof Error) || typeof e.code !== 'string') {
    return { code: null, hasMessage: Boolean(e && e.message) };
  }
  const error = {};
  for (const key of Object.keys(e)) {
    if (['name', 'stack', 'cause', 'message', 'detail', 'help'].includes(key)) continue;
    error[key] = e[key];
  }
  error.hasMessage = Boolean(e.message);
  error.hasHelp = e.help !== null && e.help !== undefined;
  return error;
}

/** The calls a `wrong_addressing` error names: its `called` and `instead`,
 *  and every name in backticks in its message. */
function namedCalls(e) {
  const names = [...String(e.message).matchAll(/`([^`]+)`/g)].map((m) => m[1]);
  if (typeof e.called === 'string') names.push(e.called);
  if (typeof e.instead === 'string') names.push(e.instead);
  return [...new Set(names)];
}

function run(caseSpec, bytes) {
  // A file validated, and the rule table (#2004): the module's own
  // functions, with no handle opened.
  if (caseSpec.op === 'validateGrib2') {
    return wire(wasm.validateGrib2(bytes), `${current}: validateGrib2`);
  }
  if (caseSpec.op === 'rules') return wire(wasm.rules(), `${current}: rules`);
  // The start of a message streaming in (#1785): there is no handle to open
  // on it, so the field comes from the module's prefix decode.
  const { args } = caseSpec;
  if (caseSpec.op === 'decodeDisplay' && args.truncate !== null && args.truncate !== undefined) {
    const display = wasm.decodeDisplayPrefix(bytes, {
      reduction: args.reduction ?? 0,
      dtype: args.dtype ?? 'auto',
    });
    try {
      return displayObservation(null, display, caseSpec.op, args);
    } finally {
      display.free();
    }
  }
  const handle = wasm.open(bytes);
  // The host's own memory contract: linear memory never shrinks, so both the
  // field and the handle are released as soon as the observation is built.
  // 149 leaked sessions over the committed corpus is not much, but a runner
  // that ignores the contract it is checking is not a good example of it.
  try {
    // The files the case attaches, in order, as a page hands over a grid's
    // CLAT and CLON (#420).
    for (const more of caseSpec.args.attach ?? []) {
      handle.attachGrid(new Uint8Array(readFileSync(join(repoRoot, 'crates', more))));
    }
    // A call on a handle the caller closed (#1203).
    if (caseSpec.args.closed === true) handle.close();
    return withHandle(caseSpec, handle);
  } finally {
    handle.free();
  }
}

function withHandle(caseSpec, handle) {
  const { op, args } = caseSpec;

  if (op === 'open') {
    return { format: handle.format(), count: handle.count(), addressing: handle.addressing() };
  }
  if (op === 'message') {
    const info = wire(handle.message(args.index), `${current}: message`);
    if (info.grid) info.grid = georef(info.grid);
    return info;
  }
  // The variable addressing mode (#679): a listing, and a slice of a variable
  // rather than a message decoded by index.
  if (op === 'variables') return wire(handle.variables(), `${current}: variables`);
  if (op === 'dimensions') return wire(handle.dimensions(), `${current}: dimensions`);
  // Whether two fields are a u/v pair (#1205): the wire string.
  if (op === 'vectorPairing') {
    return wire(handle.vectorPairing(args.index, args.indexV), `${current}: vectorPairing`);
  }
  // A message as a list shows it (#811): `message(index)` without the grid's
  // per-row point counts and engine geometry. Compared whole: the listing
  // carries no `geometry` to drop.
  if (op === 'messageListing') {
    return wire(handle.messageListing(args.index), `${current}: messageListing`);
  }
  // Whether the arrows' u and v are at one level and one time (#1140).
  if (op === 'vectorMismatch') {
    return wire(handle.vectorMismatch(args.index, args.indexV), `${current}: vectorMismatch`);
  }
  // Messages and variables found by name (#1071): the indices a filter keeps,
  // and the variable a name finds, each compared whole.
  if (op === 'findMessages') {
    return wire(handle.findMessages(args.filter), `${current}: findMessages`);
  }
  if (op === 'variable') return wire(handle.variable(args.name), `${current}: variable`);
  // A GRIB file's messages grouped into hypercubes (#2292), compared whole.
  if (op === 'messageGroups') return wire(handle.messageGroups(), `${current}: messageGroups`);
  // A BUFR file's reports and points (#1997), on the full entry, each
  // compared whole.
  if (op === 'reportMessages') return wire(handle.reportMessages(), `${current}: reportMessages`);
  if (op === 'report') return wire(handle.report(args.index, args.subset), `${current}: report`);
  if (op === 'reportElements') return wire(handle.reportElements(), `${current}: reportElements`);
  if (op === 'featureTypes') return wire(handle.featureTypes(), `${current}: featureTypes`);
  if (op === 'points') return wire(handle.points(args.points), `${current}: points`);
  // Arrows from two fields over an optional third (#2201): the pair as the
  // suite records it, `null` for what it leaves out, compared whole.
  if (op === 'vectors') {
    return wire(handle.vectorsLonLat(args.vectorPair), `${current}: vectorsLonLat`);
  }
  // What the listing leaves out and why (#1073): the same two lists the Node
  // addon's `leftOut()` and `undrawable()` return, held to one recording.
  if (op === 'leftOut') return wire(handle.leftOut(), `${current}: leftOut`);
  // What the reader read past (ADR-0022, #2004), compared whole.
  if (op === 'findings') return wire(handle.findings(), `${current}: findings`);
  if (op === 'undrawable') return wire(handle.undrawable(), `${current}: undrawable`);
  if (op === 'decodeSlice') {
    const slice = handle.decodeSlice(
      {
        variable: args.variable,
        yDim: args.yDim,
        xDim: args.xDim,
        selection: args.selection ?? {},
      },
      decodeOptions(args),
    );
    try {
      return fieldObservation(slice);
    } finally {
      slice.free();
    }
  }
  if (op === 'decodeLine') {
    return lineObservation(
      handle.decodeLine(
        { variable: args.variable, alongDim: args.alongDim, selection: args.selection ?? {} },
        decodeOptions(args),
      ),
    );
  }

  // A point by message index (#637): the value the decoded field shows, and
  // for a band-limited spectral message the full-detail value beside it.
  if (op === 'probeMessage') {
    const p = handle.probeMessage(args.index, args.lat ?? 0, args.lon ?? 0);
    return wire(p, `${current}: probeMessage`);
  }

  // The full-detail value alone (#818): `Handle.probeFullDetail(index, lat, lon)`,
  // which nothing else drives. `wire` refuses an `undefined` where the suite
  // records `null`, and the recorded points are not symmetric under a swap.
  if (op === 'fullDetail') {
    const d = handle.probeFullDetail(args.index, args.lat ?? 0, args.lon ?? 0);
    return wire(d, `${current}: fullDetail`);
  }

  // A field decoded to draw (#1082), and the three calls that draw one. The
  // drawing calls take the full field's stats from a decode of the same
  // message, as a page holds them, unless the case says to pass none.
  if (['decodeDisplay', 'renderDisplay', 'warpDisplay', 'paletteDisplay'].includes(op)) {
    const display = handle.decodeDisplay(args.index, {
      reduction: args.reduction ?? 0,
      dtype: args.dtype ?? 'auto',
    });
    try {
      return displayObservation(handle, display, op, args);
    } finally {
      display.free();
    }
  }

  // Everything else decodes first. The field is owned by this side, so it is
  // freed as soon as the observation is built.
  const field = handle.decode(args.index, decodeOptions(args));
  try {
    switch (op) {
      case 'decode':
        return fieldObservation(field);
      case 'combine': {
        // Field B is a second decode of the same message: `combine` takes two
        // fields, and every GRIB fixture in the corpus holds one message, so
        // the suite has no second index to point at. Freed here rather than in
        // the `finally` below, which owns field A.
        const b = handle.decode(args.index, decodeOptions(args));
        try {
          const out = handle.combine(field, b, args.combineOp);
          try {
            return fieldObservation(out);
          } finally {
            out.free();
          }
        } finally {
          b.free();
        }
      }
      case 'warp': {
        // The caller's own output raster (#465), passed through as `null`
        // rather than omitted when the case does not name one, so this
        // adapter states the whole option set the façade takes.
        return warpObservation(
          handle.warp(field, {
            resampling: args.resampling ?? 'bilinear',
            bounds: args.bounds ?? null,
            width: args.width ?? null,
            height: args.height ?? null,
          }),
        );
      }
      case 'palette':
        return paletteObservation(handle.palette(field, paletteOptions(args)));
      case 'render':
        return rasterObservation(handle.render(field, paletteOptions(args), args.orientation ?? null));
      case 'probe': {
        const p = handle.probe(field, args.lat ?? 0, args.lon ?? 0);
        // `null` off the grid, like every absent value here: an `undefined`
        // is recorded as a failure by `wire`.
        return wire(p, `${current}: probe`);
      }
      case 'contours': {
        const levels = new Float64Array(args.levels ?? []);
        const options = {
          min: args.rangeMin ?? null,
          max: args.rangeMax ?? null,
          scale: args.scale ?? null,
        };
        const lines = handle.contours(field, levels, options);
        // The same levels in longitude and latitude (#1750), or null where
        // the grid has no position on a map.
        let lonLatSegmentCounts = null;
        let lonLatFirstSegment = null;
        try {
          const placed = handle.contoursLonLat(field, levels, options);
          lonLatSegmentCounts = placed.map((l) => l.segments.length);
          const first = placed.find((l) => l.segments.length > 0);
          lonLatFirstSegment = first ? Array.from(first.segments[0], real) : null;
        } catch (e) {
          if (e?.code !== 'unsupported') throw e;
        }
        return {
          levelCount: lines.length,
          levels: lines.map((l) => real(l.value)),
          segmentCounts: lines.map((l) => l.segments.length),
          lonLatSegmentCounts,
          lonLatFirstSegment,
        };
      }
      default:
        throw new Error(`the suite names an operation this runner does not know: ${op}`);
    }
  } finally {
    field.free();
  }
}

// ---------------------------------------------------------------------------
// The comparison — `fieldglass::conformance::compare`, in JavaScript
// ---------------------------------------------------------------------------

function compare(expected, observed, tol, path = '$', out = []) {
  const kind = (v) => (v === null ? 'null' : Array.isArray(v) ? 'array' : typeof v);
  const ke = kind(expected);
  const ko = kind(observed);
  if (ke !== ko) {
    out.push(`${path}: expected ${ke} ${JSON.stringify(expected)}, got ${ko} ${JSON.stringify(observed)}`);
    return out;
  }
  if (ke === 'object') {
    const a = Object.keys(expected).sort();
    const b = Object.keys(observed).sort();
    const missing = a.filter((k) => !b.includes(k));
    const extra = b.filter((k) => !a.includes(k));
    if (missing.length) out.push(`${path}: missing keys ${JSON.stringify(missing)}`);
    if (extra.length) out.push(`${path}: unexpected keys ${JSON.stringify(extra)}`);
    for (const k of a) if (b.includes(k)) compare(expected[k], observed[k], tol, `${path}.${k}`, out);
    return out;
  }
  if (ke === 'array') {
    if (expected.length !== observed.length) {
      out.push(`${path}: length ${expected.length} != ${observed.length}`);
      return out;
    }
    expected.forEach((v, i) => compare(v, observed[i], tol, `${path}[${i}]`, out));
    return out;
  }
  if (ke === 'number') {
    // Written as a negated `<=`, not as `>`, for one reason: `NaN > x` is
    // false and `NaN <= x` is false, so the `>` spelling accepts a NaN
    // observation against any expectation. The recording can never hold one
    // (`real()` on the Rust side names a non-finite rather than writing it),
    // so a NaN here is always a browser-host result the reference does not
    // share — exactly what this runner exists to catch. The Rust comparator
    // is the same way round.
    if (!(Math.abs(expected - observed) <= tol.absolute + tol.relative * Math.abs(expected))) {
      out.push(`${path}: ${expected} != ${observed}`);
    }
    return out;
  }
  if (expected !== observed) out.push(`${path}: ${JSON.stringify(expected)} != ${JSON.stringify(observed)}`);
  return out;
}

// ---------------------------------------------------------------------------
// The run
// ---------------------------------------------------------------------------

// A listed op the module now binds is a stale skip, not a pass (#1575). Asked
// of a real handle over a variable-addressed fixture, where `axisValues` would
// live, before any case runs. The same handle is asked for a cancel path.
let boundCancelPaths = [];
{
  const handle = wasm.open(
    new Uint8Array(readFileSync(join(repoRoot, 'crates/fieldglass-netcdf/tests/fixtures/ersst_v5_187001_cdf1.nc'))),
  );
  try {
    boundCancelPaths = cancelPaths(handle);
    const stale = listedButBound(handle);
    if (stale.length) {
      console.error(
        `the browser module now binds ${stale.join(', ')}: remove it from OPS_THIS_BINDING_DOES_NOT_BIND so its cases are compared`,
      );
      process.exit(1);
    }
  } finally {
    handle.free();
  }
}

if (!Array.isArray(suite.cases) || suite.cases.length === 0) {
  console.error('the conformance suite holds no cases — it would pass while checking nothing');
  process.exit(1);
}

let failures = 0;
let wrongAddressingCases = 0;
const codesSeen = new Set();
let notComparable = 0;
const reached = new Map();
for (const entry of suite.cases) {
  const { expect, ...caseSpec } = entry;
  if (!comparable(caseSpec)) {
    // Not a divergence: a question this binding cannot pose. See
    // `CODES_NEEDING_A_TRANSPORT`.
    notComparable += 1;
    continue;
  }
  current = caseSpec.id;
  reached.set(caseSpec.op, (reached.get(caseSpec.op) ?? 0) + 1);
  lastThrown = null;
  const observed = observe(caseSpec);
  if (observed && observed.error && typeof observed.error.code === 'string') {
    codesSeen.add(observed.error.code);
  }
  // Every call a `wrong_addressing` error names is a method on this binding's
  // `Handle` (#2144): the call made, the call to make, and each name its
  // message quotes. Before #2144 they were `Session`'s Rust names, such as
  // `decode_slice`, which no `Handle` has.
  if (expect && expect.error && expect.error.code === 'wrong_addressing') {
    wrongAddressingCases += 1;
    const handle = wasm.open(new Uint8Array(readFileSync(join(repoRoot, 'crates', caseSpec.fixture))));
    try {
      const names = lastThrown ? namedCalls(lastThrown) : [];
      const missing = names.filter((n) => typeof handle[n] !== 'function');
      if (!lastThrown || typeof lastThrown.called !== 'string' || missing.length) {
        failures += 1;
        console.error(
          `FAIL ${caseSpec.id}: the refusal names calls this Handle does not have: ` +
            `${missing.join(', ') || '(none named)'} in ${lastThrown && lastThrown.message}`,
        );
      }
    } finally {
      handle.free();
    }
  }
  // A display field answers only the keys `DISPLAY_FIELD_KEYS` names.
  const expected =
    caseSpec.op === 'decodeDisplay' && !expect.error
      ? Object.fromEntries(DISPLAY_FIELD_KEYS.map((k) => [k, expect[k]]))
      : expect;
  const lines = compare(expected, observed, suite.tolerance);
  if (lines.length) {
    failures += 1;
    console.error(`FAIL ${caseSpec.id}`);
    for (const line of lines.slice(0, 8)) console.error(`       ${line}`);
    if (lines.length > 8) console.error(`       … and ${lines.length - 8} more`);
  }
}

// Each of the suite's `wrong_addressing` cases was checked for its names: four
// more on a build that reads BUFR, whose message and decode calls refuse a file
// of reports, and whose report and points calls refuse a message stream. One
// is `messageGroups` on a NetCDF file (#2292).
const wantWrongAddressing = READS_BUFR ? 13 : 9;
if (wrongAddressingCases !== wantWrongAddressing) {
  failures += 1;
  console.error(
    `FAIL wrong_addressing: ${wrongAddressingCases} cases checked for the calls they name, not ${wantWrongAddressing}`,
  );
}

// Every `bufr/` case reached a build that reads BUFR, and none reached one that
// does not. The full entry, the one build with `openStore`, has to read it, so a
// full build that lost BUFR fails here rather than skipping all 45.
if (typeof wasm.openStore === 'function' && !READS_BUFR) {
  failures += 1;
  console.error('FAIL bufr: this is the full entry (it has openStore), and it reads no BUFR');
}
{
  const bufrReached = suite.cases.filter((c) => c.id.startsWith('bufr/') && comparable(c)).length;
  const want = READS_BUFR ? BUFR_CASES : 0;
  if (bufrReached !== want || (READS_BUFR && BUFR_CASES === 0)) {
    failures += 1;
    console.error(`FAIL bufr: ${bufrReached} of the suite's ${BUFR_CASES} bufr/ cases compared, not ${want}`);
  }
}

// The suite's `messageGroups` cases (#2292).
const MESSAGE_GROUPS_CASES = 4;

// The ops that moved into the suite from files of their own (#1683), each with
// its exact count, so a case that stops reaching this binding is noticed.
for (const [op, want] of [
  ['messageListing', 24],
  ['vectorMismatch', 41],
  ['findMessages', 29],
  ['variable', 10],
  ['messageGroups', MESSAGE_GROUPS_CASES],
]) {
  if ((reached.get(op) ?? 0) !== want) {
    failures += 1;
    console.error(`FAIL ${op}: ${reached.get(op) ?? 0} cases compared, not ${want}`);
  }
}

// `Error::code()` is the stable half of the contract and this host is the one
// that actually exposes it (`throw()` sets `e.code`). So the browser runner is
// where "the codes are reachable through a binding" is really proved.
const missingCodes = suite.errorCodes.filter(
  (c) =>
    !codesSeen.has(c) &&
    !CODES_NEEDING_A_TRANSPORT.has(c) &&
    !CODES_NEEDING_A_STORE.has(c) &&
    !CODES_ONLY_THROUGH_UNBOUND_OPS.has(c) &&
    !CODES_NEEDING_A_CANCEL.has(c),
);
if (missingCodes.length) {
  failures += 1;
  console.error(`FAIL error codes never reached through this binding: ${missingCodes.join(', ')}`);
}
// A code excused as reachable only through unbound ops has to be just that.
for (const [code, ops] of CODES_ONLY_THROUGH_UNBOUND_OPS) {
  const unbound = ops.filter((op) => !OPS_THIS_BINDING_DOES_NOT_BIND.has(op));
  const elsewhere = suite.cases
    .filter((c) => c.expect && c.expect.error && c.expect.error.code === code && !ops.includes(c.op))
    .map((c) => c.id);
  if (unbound.length || elsewhere.length || codesSeen.has(code)) {
    failures += 1;
    console.error(
      `FAIL ${code} is excused as reachable only through ${ops.join(', ')}, but ` +
        (unbound.length
          ? `this binding now binds ${unbound.join(', ')}`
          : elsewhere.length
            ? `these cases expect it through another op: ${elsewhere.join(', ')}`
            : 'a case reached it through this binding') +
        `: remove it from CODES_ONLY_THROUGH_UNBOUND_OPS`,
    );
  }
  if (!suite.cases.some((c) => c.expect && c.expect.error && c.expect.error.code === code)) {
    failures += 1;
    console.error(`FAIL ${code} is excused, but no suite case expects it: remove the entry`);
  }
}

// A code excused as needing a cancel has to be unreachable through this binding.
for (const code of CODES_NEEDING_A_CANCEL) {
  const expecting = suite.cases
    .filter((c) => c.expect && c.expect.error && c.expect.error.code === code)
    .map((c) => c.id);
  if (expecting.length || codesSeen.has(code) || boundCancelPaths.length) {
    failures += 1;
    console.error(
      `FAIL ${code} is excused as needing a cancel this binding cannot ask for, but ` +
        (expecting.length
          ? `these cases expect it: ${expecting.join(', ')}`
          : codesSeen.has(code)
            ? 'a case reached it through this binding'
            : `the module now has ${boundCancelPaths.join(', ')}`) +
        `: remove it from CODES_NEEDING_A_CANCEL`,
    );
  }
}

// The message that crashed the editor in #288, through this host: GRIB1
// spectral coefficients on a declared grid nothing places a point on, with none
// of GRIB2's identification. It is not a suite subject, so it is asked here by
// name — the fields that are `None` for it are the ones a `!== null` guard
// once let through as `undefined`.
{
  const bytes = readFileSync(
    join(repoRoot, 'crates/fieldglass-grib1/tests/fixtures/spectral_simple_t63.grib1'),
  );
  const handle = wasm.open(new Uint8Array(bytes));
  try {
    const info = handle.message(0);
    const wanted = [
      [info.grid, 'boundsLonlat'],
      [info.grid, 'corners'],
      [info.grid, 'affine'],
    ];
    for (const [object, key] of wanted) {
      if (!(key in object) || object[key] !== null) {
        failures += 1;
        console.error(
          `FAIL spectral_simple_t63.grib1: ${key} is ${key in object ? String(object[key]) : 'missing'}, not a present null (#574)`,
        );
      }
    }
  } finally {
    handle.free();
  }
}

// The `MessageFilter` keys 0.7.0 renamed (#2053) are refused naming their
// replacement, as the Node addon refuses them. The suite's filters are typed,
// so a key the type no longer has is asked here.
{
  const handle = wasm.open(
    new Uint8Array(readFileSync(join(repoRoot, 'crates/fieldglass/tests/fixtures/message_filter.grib2'))),
  );
  try {
    for (const [old, now] of [
      ['shortName', 'abbreviation'],
      ['levelType', 'typeOfLevel'],
    ]) {
      let thrown;
      try {
        handle.findMessages({ [old]: { oneOf: ['TMP'] } });
      } catch (e) {
        thrown = e;
      }
      const want = `the option "${old}" was replaced by "${now}" and is no longer read`;
      if (thrown?.code !== 'invalid_option' || !String(thrown?.message).includes(want)) {
        failures += 1;
        console.error(`FAIL findMessages({ ${old} }): ${thrown?.code} ${thrown?.message}`);
      }
    }
  } finally {
    handle.free();
  }
}

// The edition tag (#773), through this host, on a real message of each
// edition: the tag is present, and the other edition's fields are not there
// at all, rather than null.
for (const [file, edition, keys] of [
  ['crates/fieldglass-grib1/tests/fixtures/spectral_simple_t63.grib1', 'grib1', ['edition', 'p1Octet']],
  [
    'crates/fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2',
    'grib2',
    ['dataType', 'discipline', 'edition', 'productionStatus'],
  ],
]) {
  const handle = wasm.open(new Uint8Array(readFileSync(join(repoRoot, file))));
  try {
    const info = handle.message(0);
    const id = info.identification;
    const got = id ? Object.keys(id).sort() : [];
    const stray = ['edition', 'p1Octet', 'discipline', 'productionStatus', 'dataType'].filter(
      (key) => key in info,
    );
    if (id?.edition !== edition || got.join() !== keys.join() || stray.length) {
      failures += 1;
      console.error(
        `FAIL ${file}: identification ${JSON.stringify(id)}, top-level ${stray.join(', ') || 'none'} (#773)`,
      );
    }
  } finally {
    handle.free();
  }
}

// The combined probe (#815): `Handle.probeCombined(indexA, indexB, op, lat,
// lon)`. Its cases are recorded beside the suite, in
// `conformance/probe_combined.json`, and stay there until a follow-up moves them
// into the Rust `Op` enum, because their arguments need a design choice: the
// suite's `Case` and `Args` have no field for the two below. A case has the suite's shape
// plus `indexB`, the second message, and `appended`, a second fixture opened
// after the first in one handle: every GRIB fixture holds one message, so two
// different messages are two files read as one. An op this runner has no
// adapter for is a failure, so a case added to the file is never passed unrun.
const COMBINED = join(repoRoot, 'crates/fieldglass/conformance/probe_combined.json');
let combinedCount = 0;
{
  if (!existsSync(COMBINED)) {
    console.error(`missing: ${COMBINED}\n  it is committed; check out the repository`);
    process.exit(1);
  }
  const combined = JSON.parse(readFileSync(COMBINED, 'utf8'));
  if (!Array.isArray(combined.cases) || combined.cases.length === 0) {
    console.error('the combined probe cases are empty — they would pass while checking nothing');
    process.exit(1);
  }
  for (const entry of combined.cases) {
    const { expect, ...caseSpec } = entry;
    const { args } = caseSpec;
    current = caseSpec.id;
    combinedCount += 1;
    if (caseSpec.op !== 'probeCombined') {
      failures += 1;
      console.error(`FAIL ${current}: no adapter for op ${caseSpec.op}`);
      continue;
    }
    const parts = [readFileSync(join(repoRoot, 'crates', caseSpec.fixture))];
    if (caseSpec.appended !== null && caseSpec.appended !== undefined) {
      parts.push(readFileSync(join(repoRoot, 'crates', caseSpec.appended)));
    }
    let observed;
    try {
      const handle = wasm.open(new Uint8Array(Buffer.concat(parts)));
      try {
        observed = wire(
          handle.probeCombined(args.index, caseSpec.indexB, args.combineOp, args.lat ?? 0, args.lon ?? 0),
          `${current}: probeCombined`,
        );
      } finally {
        handle.free();
      }
    } catch (e) {
      observed = { error: thrownObservation(e) };
    }
    const lines = compare(expect, observed, suite.tolerance);
    if (lines.length) {
      failures += 1;
      console.error(`FAIL ${current}`);
      for (const line of lines.slice(0, 8)) console.error(`       ${line}`);
      if (lines.length > 8) console.error(`       … and ${lines.length - 8} more`);
    }
  }
}

// A reader's failure crosses this binding as a structured error (#1072): the
// stable `code`, where in the file as `location`, and the reader's own error as
// `cause`, which the message carries once with the place after it. Two copies
// of a simple-packing message, the second stating 32 bits per value (octet 20
// of its §5), so its §7 is too short for its field.
{
  current = 'structured decode error (#1072)';
  const one = new Uint8Array(
    readFileSync(join(repoRoot, 'crates/fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2')),
  );
  const two = new Uint8Array(one.length * 2);
  two.set(one, 0);
  two.set(one, one.length);
  const view = new DataView(two.buffer);
  const end = one.length + Number(view.getBigUint64(one.length + 8)) - 4;
  const at = {};
  for (let s = one.length + 16; s < end; s += view.getUint32(s)) at[two[s + 4]] = s;
  two[at[5] + 19] = 32;
  const handle = wasm.open(two);
  let thrown;
  try {
    handle.decode(1, null);
  } catch (e) {
    thrown = e;
  }
  const lines = [];
  const expectSame = (what, got, want) => {
    if (!isDeepStrictEqual(got, want)) lines.push(`${what}: got ${JSON.stringify(got)}, expected ${JSON.stringify(want)}`);
  };
  if (!(thrown instanceof Error)) lines.push(`decode(1) threw ${thrown}, not an Error`);
  expectSame('name', thrown?.name, 'FieldglassError');
  expectSame('code', thrown?.code, 'decode');
  expectSame('location', thrown?.location, {
    messageIndex: 1,
    // A message of one field: `null`, not 1 (#1840).
    fieldInMessage: null,
    byteOffset: at[7],
    section: 7,
    template: '5.0',
    variable: null,
  });
  expectSame('help', thrown?.help, null);
  expectSame('rangeRefusal', thrown?.rangeRefusal, null);
  if (!(thrown?.cause instanceof Error)) lines.push(`cause is ${thrown?.cause}, not an Error`);
  expectSame('detail is the cause', thrown?.detail, thrown?.cause?.message);
  const message = String(thrown?.message);
  if (!message.startsWith(thrown?.cause?.message) || !message.includes('(at message 1, section 7')) {
    lines.push(`message: ${message}`);
  }
  handle.free();
  if (lines.length) {
    failures += 1;
    console.error(`FAIL ${current}`);
    for (const line of lines) console.error(`       ${line}`);
  }
}

// `message` on an ICON field placed by an attached CLAT and CLON (#420). The
// suite strips `grid.geometry`, so it cannot see that the message list once
// carried the grid's 2 x 542,040 coordinates: about 20 MB and 650 ms a call
// here, and a refusal past napi's million-value JSON limit. The list carries
// the grid's identity instead.
{
  current = 'message() on a placed ICON field (#420)';
  const fixture = (name) =>
    new Uint8Array(readFileSync(join(repoRoot, 'crates/fieldglass-grib2/tests/fixtures', name)));
  const handle = wasm.open(fixture('icon_d2_t_2m.grib2'));
  const lines = [];
  try {
    handle.attachGrid(fixture('icon_d2_clat.grib2'));
    handle.attachGrid(fixture('icon_d2_clon.grib2'));
    const info = handle.message(0);
    if (info.placement !== 'placed') lines.push(`placement ${info.placement}`);
    if (info.grid?.kind !== 'lookup') lines.push(`grid.kind ${info.grid?.kind}`);
    if (info.grid?.geometry?.kind !== 'unstructured') {
      lines.push(`grid.geometry.kind ${info.grid?.geometry?.kind}`);
    }
    const size = JSON.stringify(info).length;
    if (size > 10_000) lines.push(`the info is ${size} bytes of JSON`);
  } catch (e) {
    lines.push(`threw ${e}`);
  } finally {
    handle.free();
  }
  if (lines.length) {
    failures += 1;
    console.error(`FAIL ${current}`);
    for (const line of lines) console.error(`       ${line}`);
  }
}

// The `*Async` twins (#1085). Not suite cases: the suite records what one
// synchronous `Session` call observes, and a promise, a signal and the turn of
// the event loop between them are this binding's own. So each twin is held to
// its synchronous call here, on the same fixtures, and to the contract
// `AsyncOptions` states, which the Node addon's twins keep too: a signal
// already aborted rejects at once with `signal.reason`; an abort after the
// call returns, before it settles, rejects with the reason and work not yet
// started never runs; a refusal rejects rather than throws, with what the
// synchronous call throws. When the promise settles is not part of it.
{
  current = 'the *Async twins (#1085)';
  const lines = [];
  const read = (path) => new Uint8Array(readFileSync(join(repoRoot, path)));
  const grib = wasm.open(read('crates/fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2'));
  const netcdf = wasm.open(read('crates/fieldglass-netcdf/tests/fixtures/ersst_v5_187001_cdf1.nc'));
  // A wind pair and a message on another grid (#2201).
  const winds = wasm.open(read('crates/fieldglass/tests/fixtures/uv_frames.grib2'));
  const thrownBy = (call) => {
    try {
      call();
    } catch (e) {
      return e;
    }
    return undefined;
  };
  const settled = async (promise) => {
    try {
      return { value: await promise };
    } catch (err) {
      return { err };
    }
  };
  /** A field handle, as the conformance observation reads it. */
  const fieldOf = (f) =>
    f && typeof f.ni === 'function' ? { seen: fieldObservation(f), values: f.values(), mask: f.mask() } : f;
  try {
    const sst = netcdf.variables()[0];
    const held = (skip) =>
      Object.fromEntries(sst.dims.filter((_, i) => !skip.includes(i)).map((d) => [d.name, { index: 0 }]));
    const slice = { variable: sst.index, yDim: 2, xDim: 3, selection: held([2, 3]) };
    const line = { variable: sst.index, alongDim: 3, selection: held([3]) };
    const field = grib.decode(0);
    const display = grib.decodeDisplay(0);
    const levels = Float64Array.of(270, 280, 290);
    const pair = { u: 0, v: 1, spacing: 16 };
    const twins = [
      ['decode', () => grib.decode(0, { dtype: 'f64' }), () => grib.decodeAsync(0, { dtype: 'f64' })],
      ['decodeSlice', () => netcdf.decodeSlice(slice), () => netcdf.decodeSliceAsync(slice)],
      ['decodeLine', () => netcdf.decodeLine(line), () => netcdf.decodeLineAsync(line)],
      ['warp', () => grib.warp(field), () => grib.warpAsync(field)],
      ['warpDisplay', () => grib.warpDisplay(display), () => grib.warpDisplayAsync(display)],
      ['render', () => grib.render(field, null, 'north_up'), () => grib.renderAsync(field, null, 'north_up')],
      [
        'renderDisplay',
        () => grib.renderDisplay(display, field.stats(), null, null),
        () => grib.renderDisplayAsync(display, field.stats(), null, null),
      ],
      ['contours', () => grib.contours(field, levels), () => grib.contoursAsync(field, levels)],
      ['contoursLonLat', () => grib.contoursLonLat(field, levels), () => grib.contoursLonLatAsync(field, levels)],
      ['vectorsLonLat', () => winds.vectorsLonLat(pair), () => winds.vectorsLonLatAsync(pair)],
    ];
    for (const [name, sync, twin] of twins) {
      const want = fieldOf(sync());
      const { value, err } = await settled(twin());
      if (err !== undefined) lines.push(`${name}Async rejected: ${err?.message ?? err}`);
      else if (!isDeepStrictEqual(fieldOf(value), want)) lines.push(`${name}Async answered differently from ${name}`);
    }
    // A BUFR file's reads, on a build that reads BUFR.
    if (READS_BUFR) {
      const bufr = wasm.open(read('crates/fieldglass-bufr/tests/fixtures/synop_compressed.bufr'));
      try {
        const element = { descriptor: 12101, rank: 1 };
        for (const [name, sync, twin] of [
          ['reportMessages', () => bufr.reportMessages(), () => bufr.reportMessagesAsync()],
          ['report', () => bufr.report(0, 2), () => bufr.reportAsync(0, 2)],
          ['reportElements', () => bufr.reportElements(), () => bufr.reportElementsAsync()],
          ['featureTypes', () => bufr.featureTypes(), () => bufr.featureTypesAsync()],
          ['points', () => bufr.points({ element }), () => bufr.pointsAsync({ element })],
        ]) {
          const want = sync();
          const { value, err } = await settled(twin());
          if (err !== undefined) lines.push(`${name}Async rejected: ${err?.message ?? err}`);
          else if (!isDeepStrictEqual(value, want)) lines.push(`${name}Async answered differently from ${name}`);
        }
        const past = thrownBy(() => bufr.report(99, 0));
        const { err } = await settled(bufr.reportAsync(99, 0));
        if (err?.code === undefined || err.code !== past?.code) lines.push(`reportAsync(99, 0) rejected with ${err?.code}, not ${past?.code}`);
        const gone = await settled(bufr.pointsAsync({ element }, { signal: AbortSignal.abort('gone') }));
        if (gone.err !== 'gone') lines.push(`pointsAsync on an aborted signal: ${gone.err}`);
      } finally {
        bufr.free();
      }
    }
    {
      const want = grib.decodeDisplay(0);
      const got = await grib.decodeDisplayAsync(0);
      const say = (d) => DISPLAY_FIELD_KEYS.map((k) => JSON.stringify(d[k]()));
      if (!isDeepStrictEqual(say(got), say(want))) lines.push('decodeDisplayAsync answered differently from decodeDisplay');
      want.free();
      got.free();
    }

    // A refusal rejects, rather than throws, with the same error.
    for (const [name, sync, twin] of [
      ['decode(99)', () => grib.decode(99), () => grib.decodeAsync(99)],
      ['decode({ dType })', () => grib.decode(0, { dType: 'f32' }), () => grib.decodeAsync(0, { dType: 'f32' })],
      ['decodeSlice on a message stream', () => grib.decodeSlice(slice), () => grib.decodeSliceAsync(slice)],
      ['render({ nope })', () => grib.render(field, { nope: 1 }, null), () => grib.renderAsync(field, { nope: 1 }, null)],
      [
        'vectorsLonLat over another grid',
        () => winds.vectorsLonLat({ ...pair, over: 3 }),
        () => winds.vectorsLonLatAsync({ ...pair, over: 3 }),
      ],
    ]) {
      const want = thrownBy(sync);
      let promise;
      const threw = thrownBy(() => (promise = twin()));
      if (threw !== undefined) {
        lines.push(`${name}: the twin threw rather than rejected`);
        continue;
      }
      const { err } = await settled(promise);
      if (!isDeepStrictEqual([thrownObservation(err), err?.message], [thrownObservation(want), want?.message])) {
        lines.push(`${name}: rejected with ${err?.code} ${err?.message}, not ${want?.code} ${want?.message}`);
      }
    }
    // The pair as JavaScript spells it (#2201): a key it doesn't know, a
    // missing `v`, a fractional index or spacing, a frame it has no name for,
    // and a slice on a message stream are each refused with the code that
    // says which.
    for (const [bad, code] of [
      [{ ...pair, nope: 1 }, 'invalid_option'],
      [{ u: 0 }, 'invalid_option'],
      [{ u: 0.5, v: 1 }, 'invalid_option'],
      [{ ...pair, spacing: 2.5 }, 'invalid_option'],
      [{ ...pair, componentFrame: 'grid' }, 'invalid_option'],
      [{ ...pair, over: { variable: 0, yDim: 0, xDim: 1, selection: {} } }, 'wrong_addressing'],
    ]) {
      const e = thrownBy(() => winds.vectorsLonLat(bad));
      if (e?.code !== code) lines.push(`vectorsLonLat(${JSON.stringify(bad)}) threw ${e?.code}, not ${code}`);
      if (code === 'wrong_addressing' && e?.called !== 'vectorsLonLat') {
        lines.push(`vectorsLonLat's wrong_addressing names ${e?.called}, not vectorsLonLat`);
      }
    }
    // A pair whose file states its frame in another way than a CF
    // standard_name (#2199): WRF's U10 and V10 run along the model grid by
    // WRF's convention, and cfgrib's u10 and v10 by the GRIB flag it copies
    // beside a standard_name of eastward_wind. Both come out grid-relative,
    // with a note that says how the frame was read.
    for (const [fixture, u, v, yDim, xDim, basis, said] of [
      ['wrf_lambert_winds.nc', 3, 4, 1, 2, 'convention', 'WRF writes its winds along the model grid'],
      ['cfgrib_lambert_winds.nc', 0, 4, 0, 1, 'repaired', 'the GRIB flag is followed'],
    ]) {
      const file = wasm.open(read(`crates/fieldglass-netcdf/tests/fixtures/${fixture}`));
      try {
        const at = (variable) => ({ variable, yDim, xDim, selection: {} });
        const got = file.vectorsLonLat({ u: at(u), v: at(v), spacing: 1 });
        if (got.componentFrame !== 'grid_relative') lines.push(`${fixture}: read ${got.componentFrame}, not grid_relative`);
        if (got.frameBasis !== basis) lines.push(`${fixture}: its frame rests on ${got.frameBasis}, not ${basis}`);
        if (!String(got.frameNote).includes(said)) lines.push(`${fixture}: its note is ${JSON.stringify(got.frameNote)}`);
      } finally {
        file.free();
      }
    }
    for (const bad of [7, { signal: 3 }, { signal: {} }, { sinal: new AbortController().signal }]) {
      const { err } = await settled(grib.decodeAsync(0, null, bad));
      if (err?.code !== 'invalid_option') lines.push(`asyncOptions ${JSON.stringify(bad)}: ${err?.code ?? 'answered'}`);
    }
    for (const fine of [undefined, null, {}, { signal: undefined }, { signal: null }]) {
      const { err } = await settled(grib.decodeAsync(0, null, fine));
      if (err !== undefined) lines.push(`asyncOptions ${String(fine)}: rejected ${err?.message}`);
    }

    // A signal already aborted rejects with its reason before a timer could
    // fire, so no turn of the event loop, and no work, comes first. Before
    // the arguments are read, too: a bad option does not win.
    for (const reason of [new Error('stop'), 'a string reason', undefined]) {
      const signal = AbortSignal.abort(reason);
      let timerFired = false;
      setTimeout(() => (timerFired = true), 0);
      const { err } = await settled(grib.decodeAsync(0, { nope: 1 }, { signal }));
      if (err !== signal.reason) lines.push(`an aborted signal rejected with ${String(err)}, not its reason`);
      if (timerFired) lines.push('an aborted signal waited a turn before rejecting');
      if (getEventListeners(signal, 'abort').length) lines.push('an aborted signal kept a listener');
    }
    // An abort after the call, before the work: the reason, and the work never
    // runs. A field closed meanwhile would have refused it with `closed`.
    {
      const controller = new AbortController();
      const reason = new Error('canceled');
      const own = grib.decode(0);
      const running = grib.warpAsync(own, null, { signal: controller.signal });
      // The work is queued a microtask later, and listens from then on.
      await null;
      if (getEventListeners(controller.signal, 'abort').length !== 1) lines.push('a waiting call does not listen');
      controller.abort(reason);
      own.close();
      const { err } = await settled(running);
      if (err !== reason) lines.push(`an abort before the work rejected with ${err?.code ?? String(err)}, not its reason`);
      if (getEventListeners(controller.signal, 'abort').length) lines.push('an aborted call kept its listener');
    }
    // An abort in the same turn as the call, before any microtask: the call
    // has returned but does not listen yet, so it asks the signal before it
    // waits, and rejects with the reason without running the work.
    {
      const controller = new AbortController();
      const reason = new Error('canceled at once');
      const own = grib.decode(0);
      const running = grib.warpAsync(own, null, { signal: controller.signal });
      controller.abort(reason);
      own.close();
      const { err } = await settled(running);
      if (err !== reason) lines.push(`an abort right after the call rejected with ${err?.code ?? String(err)}, not its reason`);
      if (getEventListeners(controller.signal, 'abort').length) lines.push('a call aborted at once kept a listener');
      own.free();
    }
    // One signal over many calls, then aborted: no call left a listener, and
    // the caller's `onabort` is its own.
    {
      const controller = new AbortController();
      const onabort = () => {};
      controller.signal.onabort = onabort;
      const before = getEventListeners(controller.signal, 'abort').length;
      for (let i = 0; i < 3; i++) await grib.decodeAsync(0, null, { signal: controller.signal });
      if (getEventListeners(controller.signal, 'abort').length !== before) lines.push('a settled call kept its listener');
      controller.abort();
      if (controller.signal.onabort !== onabort) lines.push("a call replaced the signal's onabort");
    }

    // Closed while a call waits: the handle's `close()`, or the field's,
    // refuses the call with `closed`. `free()` meanwhile lets go of the
    // caller's reference only, and the call settles with its answer.
    {
      const fixture = read('crates/fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2');
      const closing = wasm.open(fixture);
      const waiting = closing.decodeAsync(0);
      closing.close();
      const { err } = await settled(waiting);
      if (err?.code !== 'closed') lines.push(`close() during a call: ${err?.code ?? 'answered'}`);
      closing.free();
      const freeing = wasm.open(fixture);
      const running = freeing.decodeAsync(0);
      const freed = thrownBy(() => freeing.free());
      if (freed !== undefined) lines.push(`free() during a call threw ${freed?.message}`);
      const answered = await settled(running);
      if (answered.err !== undefined || answered.value?.ni() !== 16) {
        lines.push(`a call whose handle was freed: ${answered.err?.message ?? answered.value?.ni()}`);
      }
      answered.value?.free();
      const own = grib.decode(0);
      const warping = grib.renderAsync(own, null, null);
      own.close();
      const refused = await settled(warping);
      if (refused.err?.code !== 'closed') lines.push(`a field closed during a call: ${refused.err?.code ?? 'answered'}`);
      own.free();
    }

    // Everything a twin reads is read when it is called: an option or
    // `asyncOptions` object changed right after the call is not seen.
    {
      const options = {};
      const later = grib.decodeAsync(0, options);
      options.bogus = 1;
      const asyncOptions = {};
      const later2 = grib.decodeAsync(0, null, asyncOptions);
      asyncOptions.bogus = 1;
      for (const [name, call] of [['options', later], ['asyncOptions', later2]]) {
        const { value, err } = await settled(call);
        if (err !== undefined) lines.push(`${name} changed after the call was seen: ${err?.code ?? String(err)}`);
        value?.free();
      }
    }
    // An exception the caller's own getter throws while the arguments are
    // read is thrown, not turned into a rejection.
    // On a handle of its own, never freed: the throw unwinds through wasm
    // with the handle still borrowed, and `free()` then refuses it, as it
    // does after the synchronous call (a separate defect).
    {
      const mine = new Error('my getter');
      const own = wasm.open(read('crates/fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2'));
      const threw = thrownBy(() => own.decodeAsync(0, { get dtype() { throw mine; } }));
      if (threw !== mine) lines.push(`a throwing getter: the twin threw ${String(threw)}`);
      own.close();
    }
    // A parameter wasm-bindgen converts itself comes before the signal: a
    // freed field throws, synchronously, even with an aborted signal. The
    // contract allows a throw here; that it throws today is what this pins.
    {
      const gone = grib.decode(0);
      gone.free();
      let promise;
      const threw = thrownBy(() => (promise = grib.warpAsync(gone, null, { signal: AbortSignal.abort('stop') })));
      if (threw === undefined) {
        const { err } = await settled(promise);
        lines.push(`warpAsync on a freed field did not throw; it settled with ${String(err)}`);
      }
      // The same for an object that is not a field, and a `levels` that
      // cannot be copied: the twin throws what its synchronous call throws.
      for (const [name, sync, twin] of [
        ['warp({})', () => grib.warp({}), () => grib.warpAsync({}, null, { signal: AbortSignal.abort('stop') })],
        ['contours(field, undefined)', () => grib.contours(field, undefined), () => grib.contoursAsync(field, undefined)],
        ['decode(1n)', () => grib.decode(1n), () => grib.decodeAsync(1n, null, { signal: AbortSignal.abort('stop') })],
      ]) {
        const want = thrownBy(sync);
        const got = thrownBy(twin);
        if (want === undefined || got?.message !== want.message) {
          lines.push(`${name}: the twin threw ${got?.message}, the synchronous call ${want?.message}`);
        }
      }
    }
    field.free();
    display.free();
  } catch (e) {
    lines.push(`threw ${e?.stack ?? e}`);
  } finally {
    grib.free();
    netcdf.free();
    winds.free();
  }
  if (lines.length) {
    failures += 1;
    console.error(`FAIL ${current}`);
    for (const line of lines) console.error(`       ${line}`);
  }
}

if (undefinedValues.length) {
  failures += 1;
  console.error(
    `FAIL ${undefinedValues.length} value(s) crossed as undefined where the wire contract says null (#574):`,
  );
  for (const where of undefinedValues.slice(0, 12)) console.error(`       ${where}`);
  if (undefinedValues.length > 12) console.error(`       … and ${undefinedValues.length - 12} more`);
}

const label =
  `${suite.cases.length} cases (${reached.get('messageListing') ?? 0} listing, ${reached.get('vectorMismatch') ?? 0} vector mismatch), ` +
  `${combinedCount} combined probe cases, ` +
  `${suite.errorCodes.length} error codes` +
  (notComparable ? `, ${notComparable} asking for a transport or a call this binding has not` : '');
if (failures) {
  console.error(`\nbrowser host (${pkgDir}): ${failures} conformance failure(s) over ${label}`);
  process.exit(1);
}
console.log(`browser host (${pkgDir}): conformance OK (${label})`);
