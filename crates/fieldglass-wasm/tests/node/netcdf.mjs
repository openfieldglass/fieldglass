// The browser host opens a NetCDF file (#662).
//
//   crates/fieldglass-wasm/build.sh nodejs
//   node crates/fieldglass-wasm/tests/node/netcdf.mjs
//
// Until #662 the same file rendered in the VS Code editor and was refused in a
// browser: `fieldglass-wasm` took the umbrella with `grib1, grib2` only, so
// `open` on a NetCDF file threw `unsupported_format`. This is the check that
// the divergence is closed, driven through the **built module's JavaScript
// surface** — the only place the binding's own work (serde-wasm-bindgen
// conversion, the typed arrays, the error mapping) is under test.
//
// # Why this is its own file as well as a conformance subject
//
// Since #679 the ADR-0006 suite has NetCDF subjects, and `conformance.mjs`
// replays their `variables`, `dimensions` and `decodeSlice` cases through this
// same bundle. Those expectations are what this project's own `Session`
// answered when the suite was recorded, so they catch a host that disagrees
// with the API and cannot catch the API being wrong. This file's expectations
// come from netCDF4-python, outside the project, which is the one thing the
// suite does not give.
//
// # The oracle
//
// `cf_packed_data.nc` is 640 bytes and deliberately awkward: `temp` is `int16`
// with `scale_factor` 0.0625, `add_offset` 250, `_FillValue` -9999 and a
// `valid_range` of [0, 10000]. The expected values below come from
// **netCDF4-python** reading the same file with `set_auto_maskandscale(True)`,
// not from this project's decoder, so a shared bug cannot make both agree.
//
// It is the right fixture for this and not just a small one: a caller that
// reached the values but not the CF conventions would get integer codes about
// two orders of magnitude out, and one that ignored `valid_range` would report
// three garbage numbers as data.

import { createRequire } from 'node:module';
import { readFileSync, existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const require = createRequire(import.meta.url);
const here = dirname(fileURLToPath(import.meta.url));
const repoRoot = join(here, '..', '..', '..', '..');

const pkgArg = process.argv.indexOf('--pkg');
const pkgDir = pkgArg === -1 ? 'crates/fieldglass-wasm/pkg/nodejs' : process.argv[pkgArg + 1];
const WASM = join(repoRoot, pkgDir, 'fieldglass_wasm.js');
const FIXTURE = join(
  repoRoot,
  'crates/fieldglass-netcdf/tests/fixtures/cf_packed_data.nc',
);
// Two datasets the reader declines beside two it reads (#550, #1129).
const MIXED = join(
  repoRoot,
  'crates/fieldglass-netcdf/tests/fixtures/netcdf4_unsupported_type.nc',
);

// Two datasets under HDF5's scale-offset filter, which no read here
// undoes, one of them the coordinate `x` that `field` lies on (#1855).
const SCALE_OFFSET = join(
  repoRoot,
  'crates/fieldglass-netcdf/tests/fixtures/hdf5_scale_offset_listing.h5',
);

// An unlimited `time` with no records: every variable is a plane with no
// cells (#1425).
const EMPTY = join(
  repoRoot,
  'crates/fieldglass-netcdf/tests/fixtures/netcdf_classic_dummy.nc',
);

for (const [path, how] of [
  [WASM, 'crates/fieldglass-wasm/build.sh nodejs'],
  [FIXTURE, 'it is committed; check out the repository'],
  [MIXED, 'it is committed; check out the repository'],
  [EMPTY, 'it is committed; check out the repository'],
  [SCALE_OFFSET, 'it is committed; check out the repository'],
]) {
  if (!existsSync(path)) {
    console.error(`missing: ${path}\n  ${how}`);
    process.exit(1);
  }
}

const wasm = require(WASM);

let failures = 0;
function check(name, condition, detail) {
  if (condition) {
    console.log(`  ok   ${name}`);
  } else {
    console.log(`  FAIL ${name}${detail === undefined ? '' : `: ${detail}`}`);
    failures += 1;
  }
}

function equal(name, actual, expected) {
  const a = JSON.stringify(actual);
  const e = JSON.stringify(expected);
  check(name, a === e, `got ${a}, expected ${e}`);
}

// ---------------------------------------------------------------------------

console.log(`netcdf through ${pkgDir}`);

const handle = wasm.open(new Uint8Array(readFileSync(FIXTURE)));

equal('format is netcdf', handle.format(), 'netcdf');

// The first question a host asks. A GRIB file answers "messages"; this is the
// other mode, and without it the bundle would open the file and have no way to
// reach a variable.
equal('addressing is variables', handle.addressing(), 'variables');

// A variable container holds no messages, and says so rather than throwing.
equal('count is zero', handle.count(), 0);

equal('dimensions', handle.dimensions(), [
  { name: 'lat', length: 3 },
  { name: 'lon', length: 4 },
]);

const variables = handle.variables();
// `lat` and `lon` are coordinate variables of one dimension each: axes, not
// fields, so a renderable list must not offer them.
equal('one renderable variable', variables.length, 1);
equal('its name', variables[0].name, 'temp');
equal('its dtype', variables[0].dtype, 'short');
equal('its units', variables[0].units, 'kelvin');
equal(
  'its dims',
  variables[0].dims,
  [{ name: 'lat', length: 3 }, { name: 'lon', length: 4 }],
);

// Two dimensions, both drawn, so the selection names none: it holds the axes
// the slice does not draw, by name (#1075).
const field = handle.decodeSlice(
  { variable: variables[0].index, yDim: 0, xDim: 1, selection: {} },
  {},
);

equal('raster width', field.ni(), 4);
equal('raster height', field.nj(), 3);
equal('parameter', field.parameter(), 'temp');
equal('units', field.units(), 'kelvin');

// netCDF4-python, `set_auto_maskandscale(True)`, flattened row-major. `null`
// where it returns a masked element.
const ORACLE = [
  null, 250, 406.25, 875,
  null, null, 562.5, 874.9375,
  250.0625, 718.75, 265.625, 875,
];

const values = Array.from(field.values());
const mask = Array.from(field.mask());
check('twelve values', values.length === 12, `got ${values.length}`);
check('twelve mask entries', mask.length === 12, `got ${mask.length}`);

// The mask is the presence plane: a masked element's value is not meaningful,
// so it is the mask and not the number that has to agree there.
const present = ORACLE.map((v) => (v === null ? 0 : 1));
equal('mask matches netCDF4-python', mask, present);

let worst = 0;
for (let i = 0; i < ORACLE.length; i += 1) {
  if (ORACLE[i] === null) continue;
  worst = Math.max(worst, Math.abs(values[i] - ORACLE[i]));
}
// Exact would also pass today — every expected value is a multiple of 1/16 and
// so exact in binary — but the tolerance is what the claim actually needs, and
// pinning bit equality across a target boundary is what ADR-0009 argues against.
check(
  'values match netCDF4-python within 1e-9',
  worst <= 1e-9,
  `worst absolute difference ${worst}`,
);

// CF is the point of this fixture: the raw codes are around 0..10000 and the
// physical values are around 250..875. A decoder that skipped the unpacking
// would still produce twelve finite numbers.
const unpacked = values.every((v, i) => present[i] === 0 || (v >= 250 && v <= 875));
check('values are physical units, not stored codes', unpacked);

// The held axes are named (#1075): `{ lon: { index: 1 } }`, or the step whose
// coordinate is a value. The 0.6 list of one index per axis is refused naming
// what replaced it, as a plain array, a typed array, and the index-keyed object
// the Node addon receives one as.
{
  const variable = variables[0].index;
  const line = (selection) => ({ variable, alongDim: 0, selection });
  const across = handle.decodeLine({ variable, alongDim: 1, selection: { lat: { index: 0 } } }, {});
  const lon1 = across.coordinates[1];
  equal(
    'a line held at a coordinate value is the line held at its index',
    JSON.stringify(handle.decodeLine(line({ lon: { value: lon1 } }), {})),
    JSON.stringify(handle.decodeLine(line({ lon: { index: 1 } }), {})),
  );
  const replaced = 'the option "sliceIndices" was replaced by "selection" and is no longer read';
  for (const [name, indices] of [
    ['an array', [0, 0]],
    ['a Uint32Array', new Uint32Array([0, 0])],
    ['an index-keyed object', { 0: 0, 1: 0 }],
  ]) {
    let thrown = null;
    try {
      handle.decodeSlice({ variable, yDim: 0, xDim: 1, sliceIndices: indices }, {});
    } catch (e) {
      thrown = e;
    }
    equal(`sliceIndices as ${name} is invalid_option`, thrown?.code ?? null, 'invalid_option');
    equal(`sliceIndices as ${name} names selection`, thrown?.message ?? null, replaced);
  }
  for (const [what, selection, words] of [
    ['a held axis left out', {}, 'no step chosen for "lon"'],
    ['a name the variable lacks', { ln: { index: 0 } }, 'did you mean "lon"?'],
    ['the axis read along', { lat: { index: 0 }, lon: { index: 0 } }, 'is read whole by this line'],
    ['a value no step has', { lon: { value: lon1 + 0.25 } }, 'the nearest is'],
    ['a bare number', { lon: 0 }, null],
    ['two picks at once', { lon: { index: 0, value: lon1 } }, null],
    ['a negative index', { lon: { index: -1 } }, null],
  ]) {
    let thrown = null;
    try {
      handle.decodeLine(line(selection), {});
    } catch (e) {
      thrown = e;
    }
    equal(`${what} is invalid_option`, thrown?.code ?? null, 'invalid_option');
    if (words !== null) {
      check(`${what} says why`, String(thrown?.message).includes(words), String(thrown?.message));
    }
  }
}

// Asking the message question of a variable container names the call to make
// instead of failing on the index.
try {
  handle.decode(0, {});
  check('decode() on a variable container throws', false, 'it returned');
} catch (e) {
  check('decode() on a variable container throws wrong_addressing', e.code === 'wrong_addressing', `code was ${e.code}`);
  // By this module's name for it, as a field and in the text (#2144).
  check('and names the call to make', e.instead === 'decodeSlice' && e.called === 'decode', `${e.called} -> ${e.instead}`);
  check(
    'in the text too, by this module\'s names',
    String(e.message).includes('`decodeSlice`') && typeof handle.decodeSlice === 'function',
    String(e.message ?? e),
  );
}

// A held axis left out is refused rather than defaulted: silently taking zero
// is how a viewer shows the first time step and labels it the last.
// The slice is one object (#1073), and a key the request does not take is
// refused rather than ignored: a misspelt `selecton` dropped silently would
// draw the first time step.
for (const [what, slice] of [
  ['a misspelt key', { variable: variables[0].index, yDim: 0, xDim: 1, selecton: {} }],
  ['a missing key', { variable: variables[0].index, yDim: 0, xDim: 1 }],
  ['four positional arguments', variables[0].index],
]) {
  try {
    handle.decodeSlice(slice);
    check(`${what} is refused`, false, 'it returned');
  } catch (e) {
    check(`${what} is refused as invalid_option`, e.code === 'invalid_option', `code was ${e.code}`);
  }
}
try {
  handle.decodeLine({ variable: variables[0].index, alongDim: 0, selection: { lon: { index: 0 } }, extra: 1 });
  check('a line with an extra key is refused', false, 'it returned');
} catch (e) {
  check('a line with an extra key is refused as invalid_option', e.code === 'invalid_option', `code was ${e.code}`);
}
// Binary data is not a request, nor its options: an `ArrayBuffer` read as an
// object with no fields, and as options it was the defaults. The guard refuses
// it, as the Node addon does (#1239).
for (const [what, make] of [
  ['a Uint32Array', () => new Uint32Array([0, 0])],
  ['an ArrayBuffer', () => new ArrayBuffer(8)],
]) {
  const good = { variable: variables[0].index, yDim: 0, xDim: 1, selection: {} };
  for (const [call, read] of [
    ['decodeSlice', () => handle.decodeSlice(make())],
    ['decodeLine', () => handle.decodeLine(make())],
    ['decodeSlice options', () => handle.decodeSlice(good, make())],
  ]) {
    try {
      read();
      check(`${call} refuses ${what}`, false, 'it returned');
    } catch (e) {
      check(
        `${call} refuses ${what} as not an object`,
        e.code === 'invalid_option' && String(e.message).includes('it is not an object'),
        `${e.code}: ${e.message}`,
      );
    }
  }
}

try {
  handle.decodeLine({ variable: variables[0].index, alongDim: 0, selection: {} }, {});
  check('a line with its held axis left out throws', false, 'it returned');
} catch (e) {
  check('a line with its held axis left out throws invalid_option', e.code === 'invalid_option', `code was ${e.code}`);
}

// What the picker does not offer, and why (#1129). Nothing in this file is
// left out, and `lat` and `lon` are coordinates. The code is the wire's tag,
// so a page words it from `cause.code` rather than from the prose.
equal('nothing left out', handle.leftOut(), []);
equal(
  'the coordinates are named as such',
  handle.undrawable().map((l) => [l.name, l.cause]),
  [
    ['lat', { code: 'coordinate' }],
    ['lon', { code: 'coordinate' }],
  ],
);

// A file with datasets the reader declines: each left out with its HDF5 class
// as the code's dtype, and the two it reads named for why they are no map.
const mixed = wasm.open(new Uint8Array(readFileSync(MIXED)));
equal(
  'declined datasets carry their class',
  mixed.leftOut().map((l) => [l.name, l.cause]),
  [
    ['station_info', { code: 'unsupported_dtype', dtype: 'compound' }],
    ['visits', { code: 'unsupported_dtype', dtype: 'variable-length' }],
  ],
);
check(
  'and the prose beside the code',
  mixed.leftOut().every((l) => typeof l.reason === 'string' && l.reason.length > 0),
);
equal(
  'readable but no map',
  mixed.undrawable().map((l) => [l.name, l.cause]),
  [
    ['temperature', { code: 'too_few_dimensions', rank: 1 }],
    ['time', { code: 'coordinate' }],
  ],
);
mixed.free();
equal('a file read whole has nothing undecodable', handle.undecodable(), []);

// What a read cannot decode is named beside the lists that still hold it,
// with the read's own refusal, and a field on the undecodable `x` decodes,
// placed source-only (#1855).
const filtered = wasm.open(new Uint8Array(readFileSync(SCALE_OFFSET)));
equal(
  'the undecodable datasets are named',
  filtered.undecodable().map((l) => [l.name, l.cause]),
  [
    ['packed', { code: 'unsupported_codec', codec: 'scaleoffset' }],
    ['x', { code: 'unsupported_codec', codec: 'scaleoffset' }],
  ],
);
check(
  'with the reason a read gives',
  filtered.undecodable().every((l) => l.reason.includes('HDF5 filter id 6')),
);
const filteredVariables = filtered.variables();
check(
  'and are still listed',
  filteredVariables.some((v) => v.name === 'packed') &&
    filtered.undrawable().some((l) => l.name === 'x'),
);
// Each listed variable says whether a read of it fails in this build, and
// why, as data (#1136): `packed` with the filter's name and the read's own
// refusal, `field` not at all.
const packed = filteredVariables.find((v) => v.name === 'packed');
equal('the unreadable variable is marked with its filter', packed.unreadable.cause, {
  code: 'unsupported_codec',
  codec: 'scaleoffset',
});
check(
  'and the reason a read gives',
  packed.unreadable.reason.includes('HDF5 filter id 6'),
  packed.unreadable.reason,
);
let packedRead = null;
try {
  filtered.decodeSlice(
    { variable: packed.index, yDim: packed.defaultYDim, xDim: packed.defaultXDim, selection: {} },
    {},
  );
} catch (e) {
  packedRead = String(e.message ?? e);
}
check('and a read of it still fails with that reason', packedRead?.includes(packed.unreadable.reason), String(packedRead));
equal(
  'a variable a read decodes is not marked',
  filteredVariables.find((v) => v.name === 'field').unreadable,
  null,
);
const onX = filteredVariables.find((v) => v.name === 'field');
const placedSourceOnly = filtered.decodeSlice(
  { variable: onX.index, yDim: onX.defaultYDim, xDim: onX.defaultXDim, selection: {} },
  {},
);
equal('a field on the undecodable axis decodes', [placedSourceOnly.ni(), placedSourceOnly.nj()], [6, 4]);
check(
  'and says why it is not placed',
  onX.notPlaced.includes('"x" cannot be decoded'),
  String(onX.notPlaced),
);
placedSourceOnly.free();
filtered.free();

// `close()` is harmless twice, every other call on a closed object throws, and
// `Symbol.dispose` still releases one that was closed (#1073).
const closing = wasm.open(new Uint8Array(readFileSync(MIXED)));
const own = closing.variables();
closing.close();
closing.close();
const closedThrows = (name, call) => {
  try {
    call();
    check(`${name} after close throws`, false, 'it returned');
  } catch (e) {
    check(`${name} after close throws`, /closed/.test(e.message), e.message);
    check(`${name} after close has the code \`closed\``, e.code === 'closed', String(e.code));
  }
};
closedThrows('handle.variables', () => closing.variables());
closedThrows('handle.count', () => closing.count());
closing[Symbol.dispose]();
check('the closed handle had variables to list before', Array.isArray(own));
const once = handle.decodeSlice({ variable: variables[0].index, yDim: 0, xDim: 1, selection: {} });
once.close();
once.close();
closedThrows('field.values', () => once.values());
closedThrows('field.ni', () => once.ni());
closedThrows('a closed field handed to render', () => handle.render(once, {}, 'north_up'));
once[Symbol.dispose]();

// A slice across an axis of length 0 is refused, naming the axis, rather than
// decoding to an 8 by 0 field whose render a page's `new ImageData(rgba, 8, 0)`
// throws on (#1425). `AGC_1202(time, z)`, drawn either way round.
const empty = wasm.open(new Uint8Array(readFileSync(EMPTY)));
const agc = empty.variables().find((v) => v.name === 'AGC_1202');
check('AGC_1202 is offered', agc !== undefined);
for (const [yDim, xDim] of [[0, 1], [1, 0]]) {
  try {
    empty.decodeSlice({ variable: agc.index, yDim, xDim, selection: {} });
    check(`an empty plane (${yDim}, ${xDim}) is refused`, false, 'it decoded');
  } catch (e) {
    check(`an empty plane (${yDim}, ${xDim}) is refused as unsupported`, e.code === 'unsupported', `code was ${e.code}`);
    check(
      `and names the empty axis (${yDim}, ${xDim})`,
      e.message === 'the "time" dimension is empty, so there is nothing to draw (dimension 0 of "AGC_1202")',
      e.message,
    );
  }
}
empty.free();

field.free();
handle.free();

console.log(failures === 0 ? '\nall checks passed' : `\n${failures} check(s) failed`);
process.exit(failures === 0 ? 0 : 1);
