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
import vm from 'node:vm';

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

// The module's linear memory, which the bundle does not export: caught as
// the glue instantiates it, so a test can see memory that a refused call
// kept (#2276).
let moduleMemory = null;
{
  const Instance = WebAssembly.Instance;
  WebAssembly.Instance = function (module, imports) {
    const instance = new Instance(module, imports);
    moduleMemory ??= instance.exports.memory;
    return instance;
  };
  WebAssembly.Instance.prototype = Instance.prototype;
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
    // An axis with gaps (#2559), forwarded whole.
    coordinatesWithGaps: line.coordinatesWithGaps,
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
/** `busy` needs a call that changes a handle while an `*Async` call made on
 *  it has not settled, which no suite case is: a case is one call, run to its
 *  end. The `*Async` block below reaches it through `attachGrid` and checks
 *  its code (#2329). */
const CODES_NEEDING_A_PENDING_CALL = new Set(['busy']);

/** Methods named for an abort that set no cancel flag, each with the reason.
 *
 *  `handle.abortCalls` (#2288) rejects each `*Async` call still waiting with
 *  the abort's reason, as the call's own `signal` would; the work it reaches
 *  never started, so nothing runs under a flag and nothing can give
 *  `canceled`. */
const ABORTS_WITHOUT_A_FLAG = new Map([
  ['handle.abortCalls', 'rejects the waiting calls with the abort reason; no work runs under a flag'],
]);

/** The module's exports and `handle`'s methods whose names say they cancel. */
function cancelPaths(handle) {
  const names = [
    ...Object.keys(wasm),
    ...Object.getOwnPropertyNames(Object.getPrototypeOf(handle)).map((m) => `handle.${m}`),
  ];
  return names.filter((n) => /cancel|abort|signal/i.test(n) && !ABORTS_WITHOUT_A_FLAG.has(n));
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

/** Whether this build reads Zarr (#2338): the full entry, the one with
 *  `openStore`, does, and the default one leaves Zarr out (#1083). A default
 *  build skips the suite's `zarr/` cases, which open zipped stores, and its
 *  rule table holds none of the rules the Zarr reader cites, so the `rules`
 *  case is compared there without them. */
const READS_ZARR = typeof wasm.openStore === 'function';

/** The suite's `zarr/` cases, each compared on a build that reads Zarr. */
const ZARR_CASES = suite.cases.filter((c) => c.id.startsWith('zarr/')).length;

/** Whether a rule is one only the Zarr reader cites: its own, its reader
 *  limit's, and a ZIP archive's, which a build reads only as a zipped
 *  store. */
function isZarrRule(rule) {
  return ['zarr.', 'fieldglass.zarr.', 'zip.'].some((p) => rule.id.startsWith(p));
}

/** The listed ops `handle` has a method for: each one is a skip that should
 *  have become a comparison. */
function listedButBound(handle) {
  return [...OPS_THIS_BINDING_DOES_NOT_BIND.keys()].filter((op) => typeof handle[op] === 'function');
}

/** Whether this binding can pose the question a case asks at all. */
function comparable(caseSpec) {
  if (OPS_THIS_BINDING_DOES_NOT_BIND.has(caseSpec.op)) return false;
  if (!READS_BUFR && caseSpec.id.startsWith('bufr/')) return false;
  if (!READS_ZARR && caseSpec.id.startsWith('zarr/')) return false;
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
    // What the last returns is the observation of an `attachGrid` case
    // (#2282).
    let attached = null;
    for (const more of caseSpec.args.attach ?? []) {
      attached = handle.attachGrid(new Uint8Array(readFileSync(join(repoRoot, 'crates', more))));
    }
    if (caseSpec.op === 'attachGrid') return wire(attached, `${current}: attachGrid`);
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
    for (const name of ABORTS_WITHOUT_A_FLAG.keys()) {
      if (typeof handle[name.replace(/^handle\./, '')] !== 'function') {
        console.error(`the browser module no longer binds ${name}: remove it from ABORTS_WITHOUT_A_FLAG`);
        process.exit(1);
      }
    }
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
  // A build without Zarr cites none of its rules (`READS_ZARR`).
  let expected =
    caseSpec.op === 'decodeDisplay' && !expect.error
      ? Object.fromEntries(DISPLAY_FIELD_KEYS.map((k) => [k, expect[k]]))
      : expect;
  if (caseSpec.op === 'rules' && !READS_ZARR && Array.isArray(expect)) {
    expected = expect.filter((rule) => !isZarrRule(rule));
  }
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

// Every `zarr/` case reached a build that reads Zarr, and none reached one
// that does not; and the suite's rule table names the Zarr reader's rules, so
// filtering them on a default build drops something (#2338).
{
  const zarrReached = suite.cases.filter((c) => c.id.startsWith('zarr/') && comparable(c)).length;
  const want = READS_ZARR ? ZARR_CASES : 0;
  if (zarrReached !== want || ZARR_CASES === 0) {
    failures += 1;
    console.error(`FAIL zarr: ${zarrReached} of the suite's ${ZARR_CASES} zarr/ cases compared, not ${want}`);
  }
  const table = suite.cases.find((c) => c.op === 'rules');
  if (!table || !Array.isArray(table.expect) || !table.expect.some(isZarrRule)) {
    failures += 1;
    console.error("FAIL zarr: the suite's rule table holds none of the Zarr reader's rules");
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
  // Two are `zarr/` cases (#2729), which a build without Zarr skips.
  ['variable', READS_ZARR ? 13 : 11],
  ['messageGroups', MESSAGE_GROUPS_CASES],
  ['attachGrid', 1],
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
    !CODES_NEEDING_A_CANCEL.has(c) &&
    !CODES_NEEDING_A_PENDING_CALL.has(c),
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

    // The module function's twin (#2267): what `validateGrib2` answers, from
    // the bytes as they were when it was called; a refusal of them rejects
    // with what it throws; an aborted signal, or an abort before the work,
    // rejects with the reason.
    {
      const broken = read('crates/fieldglass-grib2/tests/validator_fixtures/resume_after_delimited.grib2');
      const want = wasm.validateGrib2(broken);
      const running = wasm.validateGrib2Async(broken);
      broken.fill(0);
      const { value, err } = await settled(running);
      if (err !== undefined) lines.push(`validateGrib2Async rejected: ${err?.message ?? err}`);
      else if (!isDeepStrictEqual(value, want)) lines.push('validateGrib2Async answered differently from validateGrib2');
      if (!want.some((f) => f.severity === 'fatal')) lines.push('validateGrib2 found nothing fatal in a refused file');
      const bad = { length: -1 };
      const past = thrownBy(() => wasm.validateGrib2(bad));
      let promise;
      const threw = thrownBy(() => (promise = wasm.validateGrib2Async(bad)));
      if (threw !== undefined) lines.push('validateGrib2Async threw rather than rejected');
      else {
        const rejected = await settled(promise);
        if (rejected.err?.code === undefined || rejected.err.code !== past?.code) {
          lines.push(`validateGrib2Async of ${JSON.stringify(bad)} rejected with ${rejected.err?.code}, not ${past?.code}`);
        }
      }
      const gone = await settled(wasm.validateGrib2Async(broken, { signal: AbortSignal.abort('gone') }));
      if (gone.err !== 'gone') lines.push(`validateGrib2Async on an aborted signal: ${gone.err}`);
      const controller = new AbortController();
      const reason = new Error('canceled');
      const waiting = wasm.validateGrib2Async(broken, { signal: controller.signal });
      await null;
      controller.abort(reason);
      const stopped = await settled(waiting);
      if (stopped.err !== reason) lines.push(`validateGrib2Async aborted before the work: ${stopped.err?.code ?? String(stopped.err)}`);
      if (getEventListeners(controller.signal, 'abort').length) lines.push('validateGrib2Async kept its listener');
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
    // runs. Closing the field meanwhile changes nothing (#2288).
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

    // `close()` lets a call already made finish (#2288): a call made before
    // the handle's `close()`, or the field's, settles with its answer, even
    // in the same turn; a call made after it rejects with `closed`, rather
    // than throwing. `free()` lets go of the caller's reference only, as
    // `close()` does.
    {
      const fixture = read('crates/fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2');
      const closing = wasm.open(fixture);
      const waiting = closing.decodeAsync(0);
      closing.close();
      const answered = await settled(waiting);
      if (answered.err !== undefined || answered.value?.ni() !== 16) {
        lines.push(`a call made before close(): ${answered.err?.code ?? answered.err?.message ?? answered.value?.ni()}`);
      }
      answered.value?.free();
      let after;
      const threw = thrownBy(() => (after = closing.decodeAsync(0)));
      if (threw !== undefined) lines.push(`a call after close() threw ${threw?.message}`);
      else if ((await settled(after)).err?.code !== 'closed') lines.push('a call after close() did not reject with closed');
      if (thrownBy(() => closing.decode(0))?.code !== 'closed') lines.push('a closed handle still decodes');
      closing.free();
      const freeing = wasm.open(fixture);
      const running = freeing.decodeAsync(0);
      const freed = thrownBy(() => freeing.free());
      if (freed !== undefined) lines.push(`free() during a call threw ${freed?.message}`);
      const kept = await settled(running);
      if (kept.err !== undefined || kept.value?.ni() !== 16) {
        lines.push(`a call whose handle was freed: ${kept.err?.message ?? kept.value?.ni()}`);
      }
      kept.value?.free();
      const own = grib.decode(0);
      const want = grib.render(own, null, null);
      const rendering = grib.renderAsync(own, null, null);
      own.close();
      const drawn = await settled(rendering);
      if (drawn.err !== undefined || !isDeepStrictEqual(drawn.value, want)) {
        lines.push(`a field closed after the call: ${drawn.err?.code ?? 'answered differently'}`);
      }
      const refused = await settled(grib.renderAsync(own, null, null));
      if (refused.err?.code !== 'closed') lines.push(`a call on a closed field: ${refused.err?.code ?? 'answered'}`);
      own.free();
    }

    // `abortCalls(reason)` (#2288): every call made on the handle that has
    // not settled rejects with the reason, its own signal's listener is
    // removed, and the handle stays usable. With no reason it is the
    // `AbortError` `AbortController.abort()` gives; a signal that aborted
    // first keeps its own reason, and the reverse.
    {
      const fixture = read('crates/fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2');
      const handle = wasm.open(fixture);
      const mine = new AbortController();
      const reason = new Error('stop them all');
      const own = handle.decode(0);
      const calls = [
        handle.decodeAsync(0),
        handle.decodeAsync(0, null, { signal: mine.signal }),
        handle.renderAsync(own, null, null),
        handle.contoursAsync(own, Float64Array.of(280)),
      ];
      const other = grib.decodeAsync(0);
      handle.abortCalls(reason);
      for (const [i, call] of calls.entries()) {
        const { err } = await settled(call);
        if (err !== reason) lines.push(`abortCalls: call ${i} settled with ${err?.code ?? String(err)}, not the reason`);
      }
      if (getEventListeners(mine.signal, 'abort').length) lines.push('abortCalls left a call listening to its own signal');
      const untouched = await settled(other);
      if (untouched.err !== undefined) lines.push(`abortCalls reached another handle's call: ${String(untouched.err)}`);
      untouched.value?.free();
      const again = await settled(handle.decodeAsync(0, null, { signal: mine.signal }));
      if (again.err !== undefined || again.value?.ni() !== 16) lines.push(`a call after abortCalls: ${String(again.err)}`);
      again.value?.free();
      const plain = handle.decodeAsync(0);
      handle.abortCalls();
      const { err: plainErr } = await settled(plain);
      if (!(plainErr instanceof DOMException) || plainErr.name !== 'AbortError') {
        lines.push(`abortCalls() rejected with ${String(plainErr)}, not an AbortError`);
      }
      const nulled = handle.decodeAsync(0);
      handle.abortCalls(null);
      if ((await settled(nulled)).err !== null) lines.push('abortCalls(null) did not reject with null');
      // The first abort wins: the call's own signal, then the handle's, and
      // the reverse.
      const first = new AbortController();
      const signalFirst = handle.decodeAsync(0, null, { signal: first.signal });
      first.abort('mine');
      handle.abortCalls('handle');
      if ((await settled(signalFirst)).err !== 'mine') lines.push('abortCalls overrode a signal that aborted first');
      const second = new AbortController();
      const handleFirst = handle.decodeAsync(0, null, { signal: second.signal });
      handle.abortCalls('handle');
      second.abort('mine');
      if ((await settled(handleFirst)).err !== 'handle') lines.push('a later signal abort overrode abortCalls');
      // A listener of the caller's own on its signal, added before the call,
      // that calls `abortCalls`: the signal's abort came first, so its
      // reason wins, though the handle's listener runs before the call's.
      const nested = new AbortController();
      nested.signal.addEventListener('abort', () => handle.abortCalls('nested'));
      const nestedCall = handle.decodeAsync(0, null, { signal: nested.signal });
      nested.abort('own');
      const nestedErr = (await settled(nestedCall)).err;
      if (nestedErr !== 'own') lines.push(`an abortCalls inside the signal's own listener won: ${String(nestedErr)}`);
      // Nothing waiting: nothing to do, and a settled call is not reached.
      const done = await handle.decodeAsync(0);
      if (thrownBy(() => handle.abortCalls('late')) !== undefined) lines.push('abortCalls with nothing waiting threw');
      if (done.ni() !== 16) lines.push('a settled call changed after abortCalls');
      done.free();
      // A getter of the caller's that runs while `abortCalls` does, and calls
      // back into the handle (#2325): the Node addon hung on each, and the
      // two hosts answer alike. A call made from there is not stopped by the
      // `abortCalls` that ran the getter, and an `abortCalls` made from there
      // does not replace its reason. Each settles within a second.
      {
        const within = (promise, what) =>
          Promise.race([
            settled(promise),
            new Promise((resolve) => setTimeout(() => resolve({ err: `${what} did not settle` }), 1000)),
          ]);
        const duck = (once) => {
          let armed = false;
          const signal = {
            get aborted() {
              if (armed) {
                armed = false;
                once();
              }
              return false;
            },
            addEventListener() {},
            removeEventListener() {},
          };
          return { signal, arm: () => (armed = true) };
        };
        let inner;
        const starts = duck(() => (inner = handle.decodeAsync(0)));
        const outer = handle.decodeAsync(0, null, { signal: starts.signal });
        starts.arm();
        handle.abortCalls('stop');
        const outerErr = (await within(outer, 'the call')).err;
        if (outerErr !== 'stop') lines.push(`a getter that made a call during abortCalls: the call settled with ${String(outerErr)}`);
        const made = inner === undefined ? { err: 'no call made' } : await within(inner, 'the call the getter made');
        if (made.err !== undefined || made.value?.ni() !== 16) lines.push(`the call a getter made during abortCalls: ${String(made.err)}`);
        made.value?.free();
        const aborts = duck(() => handle.abortCalls('inner'));
        const nestedAbort = handle.decodeAsync(0, null, { signal: aborts.signal });
        aborts.arm();
        handle.abortCalls('stop');
        const nestedAbortErr = (await within(nestedAbort, 'the call')).err;
        if (nestedAbortErr !== 'stop') lines.push(`a getter that called abortCalls during abortCalls: the call settled with ${String(nestedAbortErr)}`);
        // Three calls, the first one's getter calling `abortCalls('B')`: the
        // first `abortCalls`'s reason stands on every call, as on Node.
        const threeAborts = duck(() => handle.abortCalls('B'));
        const three = [handle.decodeAsync(0, null, { signal: threeAborts.signal }), handle.decodeAsync(0), handle.decodeAsync(0)];
        threeAborts.arm();
        handle.abortCalls('A');
        const threeErrs = [];
        for (const call of three) threeErrs.push(String((await within(call, 'the call')).err));
        if (threeErrs.join(',') !== 'A,A,A') lines.push(`three calls, a getter calling abortCalls('B') during abortCalls('A'): ${threeErrs.join(',')}`);
        // A getter that throws while `abortCalls` runs: every call is stopped
        // with the reason, then `abortCalls` throws the first such error, as
        // on Node. Two calls whose getters throw, one without a signal.
        const mine = new Error('my getter');
        let throwing = false;
        const thrower = {
          get aborted() {
            if (throwing) throw mine;
            return false;
          },
          addEventListener() {},
          removeEventListener() {},
        };
        const both = [handle.decodeAsync(0, null, { signal: thrower }), handle.decodeAsync(0), handle.decodeAsync(0, null, { signal: thrower })];
        throwing = true;
        const threw = thrownBy(() => handle.abortCalls('A'));
        throwing = false;
        if (threw !== mine) lines.push(`abortCalls with a throwing getter threw ${String(threw)}, not the getter's error`);
        const bothErrs = [];
        for (const call of both) bothErrs.push(String((await within(call, 'the call')).err));
        if (bothErrs.join(',') !== 'A,A,A') lines.push(`a throwing getter during abortCalls('A'): the calls settled with ${bothErrs.join(',')}`);
        if (thrownBy(() => handle.abortCalls('late')) !== undefined) lines.push('an abortCalls after a getter threw threw again');
        // A getter that throws, then a call whose own signal reports aborted
        // with its own reason, though its listener never ran: that call keeps
        // its own reason, as on Node.
        const g0 = new Error('g0');
        let armedOwn = false;
        const throwsG0 = {
          get aborted() {
            if (armedOwn) throw g0;
            return false;
          },
          addEventListener() {},
          removeEventListener() {},
        };
        const ownAborted = {
          get aborted() {
            return armedOwn;
          },
          reason: 'own1',
          addEventListener() {},
          removeEventListener() {},
        };
        const pair = [handle.decodeAsync(0, null, { signal: throwsG0 }), handle.decodeAsync(0, null, { signal: ownAborted })];
        armedOwn = true;
        const threwG0 = thrownBy(() => handle.abortCalls('A'));
        const pairErrs = [];
        for (const call of pair) pairErrs.push(String((await within(call, 'the call')).err));
        armedOwn = false;
        if (threwG0 !== g0) lines.push(`a throwing getter, then an aborted signal: abortCalls threw ${String(threwG0)}, not the getter's error`);
        if (pairErrs.join(',') !== 'A,own1') lines.push(`a throwing getter, then an aborted signal: the calls settled with ${pairErrs.join(',')}`);
        // The handle's own `AbortController`, made by a global of the caller's
        // whose constructor calls `abortCalls` and makes a call on the handle:
        // both calls listen to one controller, which the next `abortCalls`
        // aborts.
        const Real = globalThis.AbortController;
        let made2;
        let once = true;
        globalThis.AbortController = class extends Real {
          constructor() {
            super();
            if (once) {
              once = false;
              handle.abortCalls('in the constructor');
              made2 = handle.decodeAsync(0);
            }
          }
        };
        let first;
        try {
          first = handle.decodeAsync(0);
        } finally {
          globalThis.AbortController = Real;
        }
        handle.abortCalls('both');
        for (const [what, call] of [['the call', first], ['the call the constructor made', made2]]) {
          const { err } = call === undefined ? { err: 'no call made' } : await within(call, what);
          if (err !== 'both') lines.push(`an AbortController whose constructor calls back: ${what} settled with ${String(err)}`);
        }
        const after = await within(handle.decodeAsync(0), 'a call after');
        if (after.err !== undefined || after.value?.ni() !== 16) lines.push(`a call after the re-entries: ${String(after.err)}`);
        after.value?.free();
      }
      // Signals of the caller's own that no real AbortSignal can be, answered
      // as on Node (#2342): `abortCalls` throws the value a getter threw,
      // unchanged; a call whose own signal aborted keeps the reason read then,
      // whatever the signal says later; a `reason` getter that throws rejects
      // its own abort with the value, and during `abortCalls` is thrown while
      // the handle's reason stands.
      {
        const within = (promise, what) =>
          Promise.race([
            settled(promise),
            new Promise((resolve) => setTimeout(() => resolve({ err: `${what} did not settle` }), 1000)),
          ]);
        const unprintable = { toString: () => { throw new Error('no text'); } };
        for (const value of [42, 'text', unprintable]) {
          let armed = false;
          const signal = {
            get aborted() {
              if (armed) throw value;
              return false;
            },
            addEventListener() {},
            removeEventListener() {},
          };
          const calls = [handle.decodeAsync(0, null, { signal }), handle.decodeAsync(0)];
          armed = true;
          const threw = thrownBy(() => handle.abortCalls('A'));
          armed = false;
          if (threw !== value) lines.push(`abortCalls with a getter that threw a ${typeof value} threw ${String(threw)}`);
          const errs = [];
          for (const call of calls) errs.push(String((await within(call, 'the call')).err));
          if (errs.join(',') !== 'A,A') lines.push(`a getter that threw a ${typeof value}: the calls settled with ${errs.join(',')}`);
        }
        let reads = 0;
        let reasons = 0;
        const once = {
          get aborted() {
            reads += 1;
            return reads === 3;
          },
          get reason() {
            reasons += 1;
            return reasons === 1 ? 'own' : 'later';
          },
          addEventListener() {},
          removeEventListener() {},
        };
        const read3 = handle.decodeAsync(0, null, { signal: once });
        handle.abortCalls('handle');
        const onceErr = (await within(read3, 'the call')).err;
        if (onceErr !== 'own') lines.push(`a signal aborted once, read by abortCalls: the call settled with ${String(onceErr)}`);
        let heardListener;
        let heardReason = 'heard';
        const heard = {
          aborted: false,
          get reason() {
            return heardReason;
          },
          addEventListener: (_, l) => (heardListener = l),
          removeEventListener() {},
        };
        const heardCall = handle.decodeAsync(0, null, { signal: heard });
        heard.aborted = true;
        heardListener();
        heard.aborted = false;
        heardReason = 'later';
        const heardErr = (await within(heardCall, 'the call')).err;
        if (heardErr !== 'heard') lines.push(`a signal heard aborting, then not: the call settled with ${String(heardErr)}`);
        let ownListener;
        const ownThrows = {
          aborted: false,
          get reason() {
            throw 13;
          },
          addEventListener: (_, l) => (ownListener = l),
          removeEventListener() {},
        };
        const ownCall = handle.decodeAsync(0, null, { signal: ownThrows });
        ownThrows.aborted = true;
        ownListener();
        const ownErr = (await within(ownCall, 'the call')).err;
        if (ownErr !== 13) lines.push(`a reason getter that throws on its own abort: the call settled with ${String(ownErr)}`);
        let armedReason = false;
        const during = {
          get aborted() {
            return armedReason;
          },
          get reason() {
            throw 21;
          },
          addEventListener() {},
          removeEventListener() {},
        };
        const duringCall = handle.decodeAsync(0, null, { signal: during });
        armedReason = true;
        const threw21 = thrownBy(() => handle.abortCalls('H'));
        armedReason = false;
        if (threw21 !== 21) lines.push(`a reason getter that throws during abortCalls: abortCalls threw ${String(threw21)}`);
        const duringErr = (await within(duringCall, 'the call')).err;
        if (duringErr !== 'H') lines.push(`a reason getter that throws during abortCalls: the call settled with ${String(duringErr)}`);
      }
      // What a signal of the caller's throws as a call starts, once it has
      // passed as one, rejects the call with the value thrown, as on Node
      // (#2356): its `addEventListener`, which is then taken off again with
      // `removeEventListener`, and its `aborted` or `reason` getter read for
      // the already-aborted check. An `addEventListener` that aborts the
      // signal and calls the listener before it returns rejects the call
      // with the reason read at that abort.
      {
        const within = (promise, what) =>
          Promise.race([
            settled(promise),
            new Promise((resolve) => setTimeout(() => resolve({ err: `${what} did not settle` }), 1000)),
          ]);
        /** How a call started under `signal` ended: `threw`, or `err`.
         *  `meanwhile` runs once the call has returned, before it settles. */
        const started = async (signal, meanwhile) => {
          let call;
          try {
            call = handle.decodeAsync(0, null, { signal });
          } catch (e) {
            return { threw: e };
          }
          meanwhile?.();
          const got = await within(call, 'the call');
          got.value?.free();
          return got;
        };
        const unprintable = { toString: () => { throw new Error('no text'); } };
        const error = new Error('mine');
        for (const [kind, value] of [['number', 7], ['string', 'text'], ['Error', error], ['unprintable object', unprintable], ['undefined', undefined], ['null', null]]) {
          const added = [];
          const removed = [];
          const got = await started({
            aborted: false,
            addEventListener(type, l) {
              added.push(l);
              throw value;
            },
            removeEventListener(type, l) {
              removed.push(l);
            },
          });
          if ('threw' in got) lines.push(`an addEventListener that throws a ${kind}: the call threw`);
          else if (!('err' in got) || got.err !== value) lines.push(`an addEventListener that throws a ${kind}: the call settled with ${'err' in got ? 'another error' : 'an answer'}`);
          if (removed.length !== 1 || removed[0] !== added[0]) lines.push(`an addEventListener that throws a ${kind}: its listener was removed ${removed.length} times`);
        }
        let addReads = 0;
        const getterThrows = await started({
          aborted: false,
          get addEventListener() {
            addReads += 1;
            if (addReads > 1) throw 5;
            return () => {};
          },
          removeEventListener() {},
        });
        if (getterThrows.err !== 5) lines.push(`an addEventListener getter that throws on its second read: ${'threw' in getterThrows ? 'threw' : String(getterThrows.err)}`);
        let notReads = 0;
        const notAFunction = await started({
          aborted: false,
          get addEventListener() {
            notReads += 1;
            return notReads > 1 ? 5 : () => {};
          },
          removeEventListener() {},
        });
        if (!(notAFunction.err instanceof TypeError)) lines.push(`an addEventListener that is no longer a function: ${'threw' in notAFunction ? 'threw' : String(notAFunction.err)}`);
        const removeThrows = await started({
          aborted: false,
          addEventListener() {
            throw 8;
          },
          removeEventListener() {
            throw 9;
          },
        });
        if (removeThrows.err !== 8) lines.push(`an addEventListener and a removeEventListener that both throw: ${'threw' in removeThrows ? 'threw' : String(removeThrows.err)}`);
        let reasonReads = 0;
        const reentrant = {
          aborted: false,
          get reason() {
            reasonReads += 1;
            return `f${reasonReads}`;
          },
          addEventListener(type, l) {
            reentrant.aborted = true;
            l();
          },
          removeEventListener() {},
        };
        // The caller reads the reason too, before the call settles: the
        // call keeps the one read at the abort.
        let readMeanwhile;
        const heardAtOnce = await started(reentrant, () => (readMeanwhile = reentrant.reason));
        if (readMeanwhile !== 'f2') lines.push(`an addEventListener that aborts and calls the listener: the reason was read ${reasonReads} times`);
        if (heardAtOnce.err !== 'f1') lines.push(`an addEventListener that aborts and calls the listener: ${'threw' in heardAtOnce ? 'threw' : String(heardAtOnce.err)}`);
        const reentrantThrows = {
          aborted: false,
          reason: 'heard',
          addEventListener(type, l) {
            reentrantThrows.aborted = true;
            l();
            throw 4;
          },
          removeEventListener() {},
        };
        const heardThenThrew = await started(reentrantThrows);
        if (heardThenThrew.err !== 4) lines.push(`an addEventListener that calls the listener, then throws: ${'threw' in heardThenThrew ? 'threw' : String(heardThenThrew.err)}`);
        let abortedReads = 0;
        const abortedThrows = await started({
          get aborted() {
            // Only the second read, the already-aborted check, throws: a
            // host that went on and asked again later would answer.
            abortedReads += 1;
            if (abortedReads === 2) throw 6;
            return false;
          },
          addEventListener() {},
          removeEventListener() {},
        });
        if (abortedThrows.err !== 6) lines.push(`an aborted getter that throws on its second read: ${'threw' in abortedThrows ? 'threw' : String(abortedThrows.err)}`);
        let reasonThrowReads = 0;
        const reasonThrows = await started({
          aborted: true,
          // Only the first read throws: read again later, it says "later".
          get reason() {
            reasonThrowReads += 1;
            if (reasonThrowReads === 1) throw 11;
            return 'later';
          },
          addEventListener() {},
          removeEventListener() {},
        });
        if (reasonThrows.err !== 11) lines.push(`an aborted signal whose reason getter throws: ${'threw' in reasonThrows ? 'threw' : String(reasonThrows.err)}`);
        // Aborted while the options are read, after the already-aborted
        // check: the reason getter's throw still rejects with the value.
        const meanwhileSignal = {
          aborted: false,
          get reason() {
            throw 12;
          },
          addEventListener() {},
          removeEventListener() {},
        };
        const options = new Proxy({}, { ownKeys: () => ((meanwhileSignal.aborted = true), []) });
        let abortedMeanwhile;
        try {
          abortedMeanwhile = await within(handle.decodeAsync(0, options, { signal: meanwhileSignal }), 'the call');
        } catch (threw) {
          abortedMeanwhile = { threw };
        }
        abortedMeanwhile.value?.free();
        if (abortedMeanwhile.err !== 12) lines.push(`a signal aborted while the options are read, whose reason getter throws: ${'threw' in abortedMeanwhile ? 'threw' : String(abortedMeanwhile.err)}`);
        // The same, with the `aborted` getter throwing once the options are
        // read, and one that throws only on its third read: on Node that read
        // comes as the call settles, here before its turn.
        let flagged = false;
        const abortedMeanwhile2 = {
          get aborted() {
            if (flagged) throw 'AM';
            return false;
          },
          addEventListener() {},
          removeEventListener() {},
        };
        const flagging = new Proxy({}, { ownKeys: () => ((flagged = true), []) });
        let amGot;
        try {
          amGot = await within(handle.decodeAsync(0, flagging, { signal: abortedMeanwhile2 }), 'the call');
        } catch (threw) {
          amGot = { threw };
        }
        amGot.value?.free();
        if (amGot.err !== 'AM') lines.push(`a signal whose aborted getter throws once the options are read: ${'threw' in amGot ? 'threw' : String(amGot.err)}`);
        let thirdReads = 0;
        const third = await started({
          get aborted() {
            thirdReads += 1;
            if (thirdReads === 3) throw 'A3';
            return false;
          },
          addEventListener() {},
          removeEventListener() {},
        });
        if (third.err !== 'A3') lines.push(`an aborted getter that throws only on its third read: ${'threw' in third ? 'threw' : String(third.err)}`);
        // A `removeEventListener` that throws as the call settles, through a
        // Proxy's get trap on its second read or as a method: the call
        // answers, as on Node, where it used to end the process.
        let removeReads = 0;
        const trap = new Proxy(
          { aborted: false, addEventListener() {} },
          {
            get(target, key) {
              if (key === 'removeEventListener') {
                removeReads += 1;
                if (removeReads === 2) throw 'RM2';
                return () => {};
              }
              return target[key];
            },
          },
        );
        const trapped = await started(trap);
        if (trapped.value === undefined || removeReads !== 2) lines.push(`a removeEventListener get trap that throws as the call settles: ${'threw' in trapped ? 'threw' : String(trapped.err)}, read ${removeReads} times`);
        const removeMethod = await started({ aborted: false, addEventListener() {}, removeEventListener() { throw 'RM'; } });
        if (removeMethod.value === undefined) lines.push(`a removeEventListener that throws as the call settles: ${'threw' in removeMethod ? 'threw' : String(removeMethod.err)}`);
        const after = await within(handle.decodeAsync(0), 'a call after');
        if (after.err !== undefined || after.value?.ni() !== 16) lines.push(`a call after the signals that threw: ${String(after.err)}`);
        after.value?.free();
      }
      // `attachGrid` changes the session, so it throws `busy` while a call
      // made on the handle has not settled, as on Node, and runs once it has
      // (#2329). A waiting call never sees a grid attached after it was made.
      {
        const icon = wasm.open(read('crates/fieldglass-grib2/tests/fixtures/icon_d2_t_2m.grib2'));
        const clat = read('crates/fieldglass-grib2/tests/fixtures/icon_d2_clat.grib2');
        const pending = icon.decodeAsync(0);
        const busy = thrownBy(() => icon.attachGrid(clat));
        if (busy?.code !== 'busy') lines.push(`attachGrid while a call waits: ${busy === undefined ? 'attached' : busy?.code ?? String(busy)}`);
        if (icon.messageListing(0).placement !== 'grid_unresolved') lines.push('attachGrid while a call waits changed the session');
        const waited = await settled(pending);
        if (waited.err !== undefined) lines.push(`the call attachGrid waited on: ${waited.err?.code ?? String(waited.err)}`);
        waited.value?.free();
        const idle = thrownBy(() => icon.attachGrid(clat));
        if (idle !== undefined) lines.push(`attachGrid once the call settled threw ${idle?.code ?? String(idle)}`);
        const stopped = icon.decodeAsync(0);
        icon.abortCalls('stop');
        if (thrownBy(() => icon.attachGrid(clat))?.code !== 'busy') lines.push('attachGrid after abortCalls, before the call settled, was not busy');
        if ((await settled(stopped)).err !== 'stop') lines.push('the call abortCalls stopped did not reject with its reason');
        if (thrownBy(() => icon.attachGrid(clat)) !== undefined) lines.push('attachGrid once the stopped call settled threw');
        icon.free();
      }
      // Closed and aborted, in either order: the calls made before reject
      // with the reason, and a call made after rejects with `closed`.
      for (const order of ['close, abort', 'abort, close']) {
        const h = wasm.open(fixture);
        const before = h.decodeAsync(0);
        if (order === 'close, abort') {
          h.close();
          h.abortCalls(reason);
        } else {
          h.abortCalls(reason);
          h.close();
        }
        if ((await settled(before)).err !== reason) lines.push(`${order}: a call made before did not reject with the reason`);
        if ((await settled(h.decodeAsync(0))).err?.code !== 'closed') lines.push(`${order}: a later call did not reject with closed`);
        if (thrownBy(() => h.abortCalls()) !== undefined) lines.push(`${order}: abortCalls on a closed handle threw`);
        h.free();
      }
      // Here `[Symbol.dispose]` is `free()`, which frees the handle object
      // itself: `abortCalls` afterwards throws, and a call made before
      // answers. The Node addon's dispose is `close()`, after which it works.
      {
        const h = wasm.open(fixture);
        const before = h.decodeAsync(0);
        h.free();
        if (thrownBy(() => h.abortCalls('late')) === undefined) lines.push('abortCalls after free() did not throw');
        const kept = await settled(before);
        if (kept.err !== undefined || kept.value?.ni() !== 16) lines.push(`a call made before free(): ${String(kept.err)}`);
        kept.value?.free();
        const d = wasm.open(fixture);
        const disposing = d.decodeAsync(0);
        if (typeof d[Symbol.dispose] !== 'function') lines.push('the handle has no [Symbol.dispose] to pin');
        else d[Symbol.dispose]();
        if (thrownBy(() => d.abortCalls('late')) === undefined) lines.push('abortCalls after [Symbol.dispose] did not throw');
        const disposed = await settled(disposing);
        if (disposed.err !== undefined) lines.push(`a call made before [Symbol.dispose]: ${String(disposed.err)}`);
        disposed.value?.free();
      }
      own.free();
      handle.free();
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
    // read is thrown, not turned into a rejection, and the handle is not
    // left borrowed: `free()` afterwards succeeds (#2280).
    {
      const mine = new Error('my getter');
      const own = wasm.open(read('crates/fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2'));
      const threw = thrownBy(() => own.decodeAsync(0, { get dtype() { throw mine; } }));
      if (threw !== mine) lines.push(`a throwing getter: the twin threw ${String(threw)}`);
      const freed = thrownBy(() => own.free());
      if (freed !== undefined) lines.push(`a throwing getter: free() afterwards threw ${freed?.message}`);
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
      // The same for an object that is not a field, and a number argument
      // that can't be converted: the twin throws what its synchronous call
      // throws.
      for (const [name, sync, twin] of [
        ['warp({})', () => grib.warp({}), () => grib.warpAsync({}, null, { signal: AbortSignal.abort('stop') })],
        ['decode(1n)', () => grib.decode(1n), () => grib.decodeAsync(1n, null, { signal: AbortSignal.abort('stop') })],
      ]) {
        const want = thrownBy(sync);
        const got = thrownBy(twin);
        if (want === undefined || got?.message !== want.message) {
          lines.push(`${name}: the twin threw ${got?.message}, the synchronous call ${want?.message}`);
        }
      }
      // `levels` is the twin's own to read (#2276): one it can't read is a
      // refusal, so the twin rejects, with what the synchronous call throws.
      {
        const want = thrownBy(() => grib.contours(field, undefined));
        let promise;
        const threw = thrownBy(() => (promise = grib.contoursAsync(field, undefined)));
        const { err } = threw === undefined ? await settled(promise) : {};
        if (threw !== undefined || want === undefined || err?.message !== want.message) {
          lines.push(
            `contoursAsync(field, undefined): threw ${threw?.message}, rejected with ${err?.message}, not ${want?.message}`,
          );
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

// The numeric array arguments (#2276): `levels` and every `bytes`. Each is
// read by this binding rather than by wasm-bindgen's glue, which allocated
// whatever `length` the value claimed and trapped with `unreachable` on
// `{ length: -1 }` or `{ length: 1e12 }`. A length that is no whole number of
// elements, one linear memory cannot hold, or a value that is no array, is
// refused with `invalid_option`: thrown by the synchronous call, rejected by
// its twin with the same error. So is a BigInt or Symbol element, and, for
// `levels`, more than `MAX_CONTOUR_LEVELS` (2^20). An exception the caller's
// own getter throws while the value is read is thrown unchanged by both
// (#2280). The module answers as before afterwards, and
// every array the glue read (a plain array, another typed array, an
// array-like, a typed array from another realm) still reads the same.
{
  current = 'numeric array arguments (#2276)';
  const lines = [];
  const read = (path) => new Uint8Array(readFileSync(join(repoRoot, path)));
  const gribBytes = read('crates/fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2');
  const grib = wasm.open(gribBytes);
  const thrownBy = (call) => {
    try {
      call();
    } catch (e) {
      return e;
    }
    return undefined;
  };
  const hostile = [
    ['{ length: -1 }', { length: -1 }],
    ['{ length: 1e12 }', { length: 1e12 }],
    ['{ length: 2 ** 31 }', { length: 2 ** 31 }],
    ['{ length: 2 ** 32 }', { length: 2 ** 32 }],
    ['{ length: 2 ** 53 }', { length: 2 ** 53 }],
    ['{ length: 1.5 }', { length: 1.5 }],
    ['{ length: NaN }', { length: NaN }],
    ['{ length: "3" }', { length: '3' }],
    ['a number', 5],
    ['a string', '280'],
    ['null', null],
    ['undefined', undefined],
    ['a Set', new Set([280])],
    ['a DataView', new DataView(new ArrayBuffer(8))],
    ['a BigInt64Array', new BigInt64Array(1)],
    ['an array holding a BigInt', [280, 1n]],
    ['an array holding a Symbol', [Symbol('x')]],
  ];
  const noLength = new Error('no length');
  const noElement = new Error('no element');
  const throwing = [
    ['a length that throws', { get length() { throw noLength; } }, (e) => e === noLength],
    ['an element that throws', { length: 1, get 0() { throw noElement; } }, (e) => e === noElement],
    ['a valueOf that throws', [{ valueOf() { throw noElement; } }], (e) => e === noElement],
  ];
  const refusedLike = (e) => e?.name === 'FieldglassError' && e.code === 'invalid_option';
  try {
    const field = grib.decode(0);
    const levels = Float64Array.of(270, 280, 290);
    const want = {
      contours: JSON.stringify(grib.contours(field, levels)),
      contoursLonLat: JSON.stringify(grib.contoursLonLat(field, levels)),
    };
    for (const [label, bad] of hostile) {
      for (const name of ['contours', 'contoursLonLat']) {
        const sync = thrownBy(() => grib[name](field, bad));
        if (!refusedLike(sync)) {
          lines.push(`${name}(${label}) threw ${sync?.name} ${sync?.code} ${sync?.message}, not invalid_option`);
        }
        let promise;
        const threw = thrownBy(() => (promise = grib[`${name}Async`](field, bad)));
        if (threw !== undefined) {
          lines.push(`${name}Async(${label}) threw ${threw?.name} ${threw?.message} rather than rejected`);
          continue;
        }
        let err;
        try {
          await promise;
        } catch (e) {
          err = e;
        }
        if (!refusedLike(err) || err.message !== sync?.message) {
          lines.push(`${name}Async(${label}) rejected with ${err?.code} ${err?.message}, not what ${name} threw`);
        }
      }
    }
    for (const [label, bad, isIt] of throwing) {
      for (const name of ['contours', 'contoursLonLat', 'contoursAsync', 'contoursLonLatAsync']) {
        const e = thrownBy(() => grib[name](field, bad));
        if (!isIt(e)) lines.push(`${name}(${label}) threw ${e?.name} ${e?.message}, not the exception it raised`);
      }
    }
    // An element whose getter calls back into the module and grows its
    // memory: `set` would then drop the elements after it in silence.
    {
      const growing = {
        length: 3,
        0: 270,
        get 1() {
          thrownBy(() => wasm.open(new Uint8Array(256 << 20)));
          return 280;
        },
        2: 290,
      };
      const e = thrownBy(() => grib.contours(field, growing));
      if (!refusedLike(e)) lines.push(`contours over a getter that grows memory: ${e?.code ?? 'answered'}`);
    }
    // The refusal says what was wrong with the value.
    {
      const big = thrownBy(() => grib.contours(field, new BigInt64Array(1)));
      if (!/holds BigInts/.test(big?.message)) lines.push(`contours(field, a BigInt64Array) said: ${big?.message}`);
      const e = thrownBy(() => grib.contours(field, 5));
      if (!/must be an array or a typed array, not number/.test(e?.message)) lines.push(`contours(field, 5) said: ${e?.message}`);
    }
    // An aborted signal rejects with its reason before `levels` is refused.
    {
      let err;
      try {
        await grib.contoursAsync(field, { length: -1 }, null, { signal: AbortSignal.abort('stop') });
      } catch (e) {
        err = e;
      }
      if (err !== 'stop') lines.push(`contoursAsync({ length: -1 }) on an aborted signal: ${err?.code ?? String(err)}`);
    }
    // More levels than `MAX_CONTOUR_LEVELS` is refused before any memory is
    // reserved for them, a real typed array too, and the field frees after.
    for (const [label, many] of [
      ['{ length: 2 ** 20 + 1 }', { length: 2 ** 20 + 1 }],
      ['{ length: 2 ** 27 }', { length: 2 ** 27 }],
      ['a Float64Array(2 ** 20 + 1)', new Float64Array(2 ** 20 + 1)],
      ['a Float64Array(2 ** 27)', new Float64Array(2 ** 27)],
    ]) {
      const own = grib.decode(0);
      const before = moduleMemory.buffer.byteLength;
      for (const name of ['contours', 'contoursLonLat']) {
        const e = thrownBy(() => grib[name](own, many));
        if (!refusedLike(e) || !/contour levels asked for/.test(e.message)) {
          lines.push(`${name}(${label}) threw ${e?.name} ${e?.message}, not the level cap`);
        }
      }
      let err;
      try {
        await grib.contoursAsync(own, many);
      } catch (e) {
        err = e;
      }
      if (!refusedLike(err)) lines.push(`contoursAsync(${label}) rejected with ${err?.message ?? err}`);
      if (moduleMemory.buffer.byteLength !== before) lines.push(`contours(${label}) grew memory`);
      const freed = thrownBy(() => own.free());
      if (freed !== undefined) lines.push(`free() after contours(${label}): ${freed.message}`);
    }
    // A read that throws partway keeps none of the memory reserved for it:
    // repeated, it grows linear memory at most once. 100 reads of 8 MB each
    // are more than any free space earlier tests left.
    {
      const partway = { length: 1e6, get 0() { throw noElement; } };
      thrownBy(() => grib.contours(field, partway));
      const after = moduleMemory.buffer.byteLength;
      for (let k = 0; k < 100; k++) {
        if (thrownBy(() => grib.contours(field, partway)) !== noElement) lines.push('a throwing element was not thrown');
      }
      if (moduleMemory.buffer.byteLength !== after) {
        lines.push(`100 throwing reads grew memory from ${after} to ${moduleMemory.buffer.byteLength} bytes`);
      }
    }
    // Still answering, and every array the glue took still reads the same.
    const other = vm.runInNewContext('Float64Array.of(270, 280, 290)');
    for (const [label, same] of [
      ['the same Float64Array', levels],
      ['a plain array', [270, 280, 290]],
      ['a Float32Array', Float32Array.of(270, 280, 290)],
      ['an array-like', { 0: 270, 1: 280, 2: 290, length: 3 }],
      ['a Float64Array from another realm', other],
      // `set` copies a typed array's own elements, whatever `length` says.
      ['a Float64Array whose length getter lies', new (class extends Float64Array {
        get length() { return -1; }
      })([270, 280, 290])],
    ]) {
      for (const name of ['contours', 'contoursLonLat']) {
        const got = thrownBy(() => {
          if (JSON.stringify(grib[name](field, same)) !== want[name]) throw new Error('answered differently');
        });
        if (got !== undefined) lines.push(`${name}(${label}) after the refusals: ${got?.message}`);
        const twin = JSON.stringify(await grib[`${name}Async`](field, same));
        if (twin !== want[name]) lines.push(`${name}Async(${label}) after the refusals answered differently`);
      }
    }
    // An empty array still asks for the levels the color range chooses.
    if (grib.contours(field, []).length === 0) lines.push('contours(field, []) chose no levels');
    field.free();

    // Every `bytes`: the same refusals, then the same answers.
    const byteCalls = [
      ['open', (b) => wasm.open(b)],
      ['validateGrib2', (b) => wasm.validateGrib2(b)],
      ['decodeDisplayPrefix', (b) => wasm.decodeDisplayPrefix(b)],
      ['attachGrid', (b) => grib.attachGrid(b)],
    ];
    for (const [label, bad] of hostile) {
      for (const [name, call] of byteCalls) {
        const e = thrownBy(() => call(bad));
        if (!refusedLike(e)) lines.push(`${name}(${label}) threw ${e?.name} ${e?.code} ${e?.message}, not invalid_option`);
      }
    }
    for (const [label, bad, isIt] of throwing) {
      for (const [name, call] of byteCalls) {
        const e = thrownBy(() => call(bad));
        if (!isIt(e)) lines.push(`${name}(${label}) threw ${e?.name} ${e?.message}, not the exception it raised`);
      }
    }
    const fieldOf = (handle) => {
      const f = handle.decode(0);
      const seen = JSON.stringify([f.ni(), f.nj(), Array.from(f.values())]);
      f.free();
      return seen;
    };
    const opened = fieldOf(grib);
    for (const [label, same] of [
      ['a Uint8Array', gribBytes],
      ['a Buffer', readFileSync(join(repoRoot, 'crates/fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2'))],
      ['a plain array', Array.from(gribBytes)],
      ['a Uint8Array from another realm', vm.runInNewContext('(b) => new Uint8Array(b)')(Array.from(gribBytes))],
    ]) {
      const handle = thrownBy(() => {
        const h = wasm.open(same);
        try {
          if (fieldOf(h) !== opened) throw new Error('decoded differently');
        } finally {
          h.free();
        }
      });
      if (handle !== undefined) lines.push(`open(${label}) after the refusals: ${handle?.message}`);
    }
    if (wasm.validateGrib2(Array.from(gribBytes)).length !== wasm.validateGrib2(gribBytes).length) {
      lines.push('validateGrib2(a plain array) found differently');
    }
  } catch (e) {
    lines.push(`threw ${e?.stack ?? e}`);
  } finally {
    grib.free();
  }
  if (lines.length) {
    failures += 1;
    console.error(`FAIL ${current}`);
    for (const line of lines) console.error(`       ${line}`);
  }
}

// A caller's own getter or proxy that throws while a method reads its
// arguments (#2280). Its exception reaches the caller unchanged, from a twin
// too, synchronously; and the handle and the fields the call was handed can
// still be freed afterwards. Unguarded, the exception unwound past the
// method's own frames and left wasm-bindgen's borrow of each in place, so
// `free()` threw "attempted to take ownership of Rust value while it was
// borrowed".
{
  current = "a caller's exception while arguments are read (#2280)";
  const lines = [];
  const read = (path) => new Uint8Array(readFileSync(join(repoRoot, path)));
  const gribBytes = read('crates/fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2');
  const ncBytes = read('crates/fieldglass-netcdf/tests/fixtures/ersst_v5_187001_cdf1.nc');
  const boom = new Error('the caller threw');
  const trap = new Proxy(
    {},
    {
      get() {
        throw boom;
      },
      ownKeys() {
        throw boom;
      },
      getOwnPropertyDescriptor() {
        throw boom;
      },
    },
  );
  // Each argument is tried two ways: a proxy that throws on any access, and
  // a plain object whose getter for one key the argument reads throws, which
  // serde-wasm-bindgen reaches past the checks before it.
  const getterOn = (key) =>
    Object.defineProperty({}, key, {
      enumerable: true,
      get() {
        throw boom;
      },
    });
  const both = (key) => [
    ['a proxy', trap],
    [`a getter for ${key}`, getterOn(key)],
  ];
  const thrownBy = (call) => {
    try {
      call();
    } catch (e) {
      return e;
    }
    return undefined;
  };
  const expectBoom = (name, call) => {
    const e = thrownBy(call);
    if (e !== boom) lines.push(`${name}: threw ${e?.name} ${e?.code} ${e?.message ?? e}, not the caller's exception`);
  };
  const freed = (name, ...objects) => {
    for (const o of objects) {
      const e = thrownBy(() => o.free());
      if (e !== undefined) lines.push(`${name}: free() afterwards threw ${e?.message ?? e}`);
    }
  };
  try {
    const onGrib = [
      ['decode options', 'dtype', (g, f, d, bad) => g.decode(0, bad)],
      ['decodeAsync options', 'dtype', (g, f, d, bad) => g.decodeAsync(0, bad)],
      ['decodeAsync asyncOptions', 'signal', (g, f, d, bad) => g.decodeAsync(0, null, bad)],
      ['decodeDisplay options', 'dtype', (g, f, d, bad) => g.decodeDisplay(0, bad)],
      ['decodeDisplayAsync options', 'dtype', (g, f, d, bad) => g.decodeDisplayAsync(0, bad)],
      ['findMessages', 'abbreviation', (g, f, d, bad) => g.findMessages(bad)],
      ['warp', 'width', (g, f, d, bad) => g.warp(f, bad)],
      ['warpAsync', 'width', (g, f, d, bad) => g.warpAsync(f, bad)],
      ['warpDisplay', 'width', (g, f, d, bad) => g.warpDisplay(d, bad)],
      ['warpDisplayAsync', 'width', (g, f, d, bad) => g.warpDisplayAsync(d, bad)],
      ['palette', 'colormap', (g, f, d, bad) => g.palette(f, bad)],
      ['paletteDisplay fullStats', 'min', (g, f, d, bad) => g.paletteDisplay(d, bad, null)],
      ['paletteDisplay options', 'colormap', (g, f, d, bad) => g.paletteDisplay(d, null, bad)],
      ['render', 'colormap', (g, f, d, bad) => g.render(f, bad, null)],
      ['renderAsync', 'colormap', (g, f, d, bad) => g.renderAsync(f, bad, null)],
      ['renderDisplay fullStats', 'min', (g, f, d, bad) => g.renderDisplay(d, bad, null, null)],
      ['renderDisplayAsync options', 'colormap', (g, f, d, bad) => g.renderDisplayAsync(d, null, bad, null)],
      ['contours levels', 'length', (g, f, d, bad) => g.contours(f, bad)],
      ['contours options', 'min', (g, f, d, bad) => g.contours(f, [], bad)],
      ['contoursAsync levels', 'length', (g, f, d, bad) => g.contoursAsync(f, bad)],
      ['contoursAsync options', 'min', (g, f, d, bad) => g.contoursAsync(f, [], bad)],
      ['contoursLonLat options', 'min', (g, f, d, bad) => g.contoursLonLat(f, [], bad)],
      ['contoursLonLatAsync asyncOptions', 'signal', (g, f, d, bad) => g.contoursLonLatAsync(f, [], null, bad)],
      ['shaderValues', 'colormap', (g, f, d, bad) => g.shaderValues(f, bad)],
      ['shaderMask', 'colormap', (g, f, d, bad) => g.shaderMask(f, bad)],
      ['attachGrid', 'length', (g, f, d, bad) => g.attachGrid(bad)],
      ['vectorsLonLat', 'u', (g, f, d, bad) => g.vectorsLonLat(bad)],
      ['vectorsLonLatAsync', 'u', (g, f, d, bad) => g.vectorsLonLatAsync(bad)],
      ['vectorsLonLatAsync asyncOptions', 'signal', (g, f, d, bad) => g.vectorsLonLatAsync({ u: 0, v: 0 }, bad)],
    ];
    for (const [name, key, call] of onGrib) {
      for (const [how, bad] of both(key)) {
        const g = wasm.open(gribBytes);
        const f = g.decode(0);
        const d = g.decodeDisplay(0);
        expectBoom(`${name} (${how})`, () => call(g, f, d, bad));
        freed(`${name} (${how})`, f, d, g);
      }
    }
    const nc = wasm.open(ncBytes);
    const sst = nc.variables()[0];
    nc.free();
    const held = (skip) =>
      Object.fromEntries(sst.dims.filter((_, i) => !skip.includes(i)).map((dim) => [dim.name, { index: 0 }]));
    const slice = { variable: sst.index, yDim: 2, xDim: 3, selection: held([2, 3]) };
    const line = { variable: sst.index, alongDim: 3, selection: held([3]) };
    for (const [name, key, call] of [
      ['decodeSlice', 'variable', (h, bad) => h.decodeSlice(bad)],
      ['decodeSlice options', 'dtype', (h, bad) => h.decodeSlice(slice, bad)],
      ['decodeSliceAsync', 'variable', (h, bad) => h.decodeSliceAsync(bad)],
      ['decodeLine', 'variable', (h, bad) => h.decodeLine(bad)],
      ['decodeLineAsync asyncOptions', 'signal', (h, bad) => h.decodeLineAsync(line, null, bad)],
    ]) {
      for (const [how, bad] of both(key)) {
        const h = wasm.open(ncBytes);
        expectBoom(`${name} (${how})`, () => call(h, bad));
        freed(`${name} (${how})`, h);
      }
    }
    if (READS_BUFR) {
      const bufrBytes = read('crates/fieldglass-bufr/tests/fixtures/synop_compressed.bufr');
      for (const [name, key, call] of [
        ['points', 'element', (h, bad) => h.points(bad)],
        ['pointsAsync', 'element', (h, bad) => h.pointsAsync(bad)],
        ['reportAsync asyncOptions', 'signal', (h, bad) => h.reportAsync(0, 0, bad)],
      ]) {
        for (const [how, bad] of both(key)) {
          const h = wasm.open(bufrBytes);
          expectBoom(`${name} (${how})`, () => call(h, bad));
          freed(`${name} (${how})`, h);
        }
      }
    }
    // Functions on no handle: nothing is borrowed, but the exception is the
    // caller's all the same.
    for (const [name, key, call] of [
      ['open', 'length', (bad) => wasm.open(bad)],
      ['validateGrib2', 'length', (bad) => wasm.validateGrib2(bad)],
      ['decodeDisplayPrefix bytes', 'length', (bad) => wasm.decodeDisplayPrefix(bad)],
      ['decodeDisplayPrefix options', 'dtype', (bad) => wasm.decodeDisplayPrefix(gribBytes, bad)],
      ['defaultPalette', 'units', (bad) => wasm.defaultPalette(bad)],
    ]) {
      for (const [how, bad] of both(key)) expectBoom(`${name} (${how})`, () => call(bad));
    }
  } catch (e) {
    lines.push(`threw ${e?.stack ?? e}`);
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
