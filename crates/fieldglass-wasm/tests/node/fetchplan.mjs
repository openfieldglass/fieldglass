// The fetch planner in the browser module (#1081).
//
//   crates/fieldglass-wasm/build.sh nodejs --features=fetchplan,zarr,bufr
//   node crates/fieldglass-wasm/tests/node/fetchplan.mjs
//
// One GFS field, planned the way a Worker plans it: parse the committed `.idx`,
// select a record, build the `Range` header, check the envelope of the bytes
// that range fetched (committed in crates/fieldglass/tests/fixtures), and open them. Then every
// other answer the planner gives, compared against what the Rust planner gave
// for the same input.
//
// # Two kinds of expectation
//
// The **headline** is checked against values from outside this project: the
// offset and length come from the sidecar's own lines, the header is the one
// the fixture was fetched from the bucket with, and the decoded field is what
// eccodes reads (NOTICE.md beside each fixture).
//
// The **parity** half reads `crates/fieldglass/tests/fetch_plan_wire.json`,
// which `fieldglass`'s own test records from the Rust planner: the queries, the
// plan items, the headers, the error codes and the run discovery. It replays
// each question through this bundle and compares. That catches the binding
// disagreeing with the API, which is the one thing a Rust test cannot see:
// serde-wasm-bindgen's conversion, `null` for every absent key, the error
// mapping.
//
// A CI gate, like `conformance.mjs`: it needs only committed files and the
// full entry built for Node (`pkg/nodejs-fetchplan-zarr-bufr`, the package's
// `@fieldglass/wasm/full`, #1158), and it fails loudly when either is missing.

import { createRequire } from 'node:module';
import { readFileSync, existsSync } from 'node:fs';
import { isDeepStrictEqual } from 'node:util';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const require = createRequire(import.meta.url);
const here = dirname(fileURLToPath(import.meta.url));
const repoRoot = join(here, '..', '..', '..', '..');

const pkgArg = process.argv.indexOf('--pkg');
const pkgDir = pkgArg === -1 ? 'crates/fieldglass-wasm/pkg/nodejs-fetchplan-zarr-bufr' : process.argv[pkgArg + 1];
const WASM = join(repoRoot, pkgDir, 'fieldglass_wasm.js');
const RECORDING = join(repoRoot, 'crates/fieldglass/tests/fetch_plan_wire.json');

for (const [path, how] of [
  [WASM, 'crates/fieldglass-wasm/build.sh nodejs --features=fetchplan,zarr,bufr'],
  [RECORDING, 'it is committed; check out the repository'],
]) {
  if (!existsSync(path)) {
    console.error(`missing: ${path}\n  ${how}`);
    process.exit(1);
  }
}

const wasm = require(WASM);
const recording = JSON.parse(readFileSync(RECORDING, 'utf8'));
const committed = (path) => readFileSync(join(repoRoot, path));

let failures = 0;
function check(name, condition, detail) {
  if (condition) {
    console.log(`  ok   ${name}`);
  } else {
    console.log(`  FAIL ${name}${detail === undefined ? '' : `: ${detail}`}`);
    failures += 1;
  }
}

/** Structural equality, key order ignored: the bundle and serde_json need not
 *  write an object's keys in the same order, and nothing reads that order. */
function same(name, actual, expected) {
  check(
    name,
    isDeepStrictEqual(actual, expected),
    `got ${JSON.stringify(actual)}, expected ${JSON.stringify(expected)}`,
  );
}

/** The `code` a call throws, or a note that it did not throw. */
function codeOf(f) {
  try {
    f();
    return 'did not throw';
  } catch (e) {
    return e.code ?? `threw without a code: ${e}`;
  }
}

console.log(`fetchplan through ${pkgDir}`);

// ---------------------------------------------------------------------------
// The headline: one GFS field, sidecar to decoded values
// ---------------------------------------------------------------------------

const gfs = recording.wgrib2;
const idx = wasm.parseWgrib2Idx(gfs.key, committed(gfs.path).toString('utf8'));

// The sidecar's own words, and then the meaning: WMO codes through the
// table-backed resolver and a level through the level grammar.
const byWords = idx.select({ abbreviation: 'RH', levelText: '2 mb' });
const byMeaning = idx.select({
  parameter: { discipline: 0, category: 1, number: 1 },
  level: { surface: 'isobaric', value: 2, value2: null },
});
check('one record is RH at 2 mb', byWords.length === 1, `got ${byWords.length}`);
same('the codes select the same record as the words', byMeaning, byWords);

const item = byWords[0];
same('its range is the sidecar line\'s, to the next line\'s offset', item.range, {
  kind: 'exact',
  offset: 76032983,
  length: 210,
});
same('it is message 107 of the sidecar', item.address, {
  kind: 'message',
  index: 106,
  subIndex: null,
});
check('it names the object it was planned for', item.key === gfs.key, item.key);
check(
  'the Range header is the one the fixture was fetched with',
  wasm.httpRangeHeader(item.range) === 'bytes=76032983-76033192',
  wasm.httpRangeHeader(item.range),
);

const bytes = new Uint8Array(committed(recording.envelope.path));
check('the envelope holds, and states the length', wasm.verifyEnvelope(item, bytes) === 210);

// `bytes` whose length no memory can hold, or that are no array, are refused
// with `invalid_option` rather than trapping the module (#2276), and the
// module answers as before afterwards.
for (const [label, bad] of [
  ['{ length: -1 }', { length: -1 }],
  ['{ length: 1e12 }', { length: 1e12 }],
  ['a number', 5],
]) {
  check(`verifyEnvelope(item, ${label}) is invalid_option`, codeOf(() => wasm.verifyEnvelope(item, bad)) === 'invalid_option');
}
check('the envelope still holds after them', wasm.verifyEnvelope(item, bytes) === 210);

// A caller's own getter or proxy that throws while an argument is read: its
// exception reaches the caller unchanged, and a sidecar handle whose `select`
// threw can still be freed (#2280).
{
  const boom = new Error('the caller threw');
  const trap = new Proxy({}, { get() { throw boom; }, ownKeys() { throw boom; } });
  const thrown = (f) => {
    try {
      f();
    } catch (e) {
      return e;
    }
    return undefined;
  };
  const again = wasm.parseWgrib2Idx(gfs.key, committed(gfs.path).toString('utf8'));
  check('select throws the caller\'s exception', thrown(() => again.select(trap)) === boom);
  const getter = Object.defineProperty({}, 'abbreviation', { enumerable: true, get() { throw boom; } });
  check('select throws a getter\'s exception', thrown(() => again.select(getter)) === boom);
  check('and the sidecar handle frees after it', thrown(() => again.free()) === undefined);
  check('verifyEnvelope throws the caller\'s exception', thrown(() => wasm.verifyEnvelope(trap, bytes)) === boom);
  check('verifyEnvelope throws it from bytes too', thrown(() => wasm.verifyEnvelope(item, trap)) === boom);
}

// The bytes the plan promised, opened: RH, zero everywhere (eccodes 2.34.1).
const handle = wasm.open(bytes);
const info = handle.message(0);
check('the message is the promised parameter', info.abbreviation === item.expectation.abbreviation, info.abbreviation);
// The parameter check, on the info as the handle returned it. The line says
// `2 mb` and the message codes 200 Pa: one level, compared by value (#1093).
check(
  'verifyMessage accepts the message the line promised',
  codeOf(() => wasm.verifyMessage(item, info)) === 'did not throw',
  codeOf(() => wasm.verifyMessage(item, info)),
);
const [rh3mb] = idx.select({ abbreviation: 'RH', levelText: '3 mb' });
check(
  'the record for another level is decode, a stale sidecar',
  codeOf(() => wasm.verifyMessage(rh3mb, info)) === 'decode',
);
const [tmp2mb] = idx.select({ abbreviation: 'TMP', levelText: '2 mb' });
check(
  'and so is the record for another parameter',
  codeOf(() => wasm.verifyMessage(tmp2mb, info)) === 'decode',
);
check(
  'a missing message info is invalid_option',
  codeOf(() => wasm.verifyMessage(item, null)) === 'invalid_option',
);
// A listing is not a `MessageInfo` (#811): its grid has no `geometry`, so
// `verifyMessage` refuses it rather than checking a message it was not given.
check(
  'a message listing is refused as invalid_option',
  codeOf(() => wasm.verifyMessage(item, handle.messageListing(0))) === 'invalid_option',
  codeOf(() => wasm.verifyMessage(item, handle.messageListing(0))),
);
const field = handle.decode(0, {});
const stats = field.stats();
check('it is the 0.25° global grid', field.ni() === 1440 && field.nj() === 721, `${field.ni()} x ${field.nj()}`);
check('its values are eccodes\' (min 0, max 0)', stats.min === 0 && stats.max === 0, JSON.stringify(stats));
field.free();
handle.free();

// What a Worker does when the plan and the bytes disagree.
check(
  'a short fetch is short_read, worth a retry',
  codeOf(() => wasm.verifyEnvelope(item, bytes.subarray(0, 100))) === 'short_read',
);
const stale = bytes.slice();
stale[0] = 0x58; // 'X': a mid-message offset lands in packed data.
check(
  'bytes that are not the message are decode, a stale sidecar',
  codeOf(() => wasm.verifyEnvelope(item, stale)) === 'decode',
);

// An HTTP error page is not a message either, and verifyEnvelope cannot tell
// it from one: it reads as decode or short_read by its length alone. That is
// why the README checks the status before calling it (#1081's review).
const errorPage = (length) => {
  const text = '<?xml version="1.0" encoding="UTF-8"?><Error><Code>AccessDenied</Code>';
  return new TextEncoder().encode(text.padEnd(length, ' '));
};
check(
  'a 403 body as long as the range reads as decode, the stale-sidecar code',
  codeOf(() => wasm.verifyEnvelope(item, errorPage(item.range.length))) === 'decode',
  codeOf(() => wasm.verifyEnvelope(item, errorPage(item.range.length))),
);
check(
  'a shorter one reads as short_read, the retry code',
  codeOf(() => wasm.verifyEnvelope(item, errorPage(100))) === 'short_read',
  codeOf(() => wasm.verifyEnvelope(item, errorPage(100))),
);

// The whole object is one fetch with no header.
check('a whole range sends no header', wasm.httpRangeHeader({ kind: 'whole' }) === null);
check(
  'an open range runs to the end of the object',
  wasm.httpRangeHeader({ kind: 'openEnded', offset: 490148925 }) === 'bytes=490148925-',
);

// An exact range with no header form throws: `null` would have the host fetch
// the whole object (#1344).
for (const [what, range] of [
  ['a zero-length exact range', { kind: 'exact', offset: 1000, length: 0 }],
]) {
  let outcome = 'did not throw';
  try {
    outcome = `returned ${wasm.httpRangeHeader(range)}`;
  } catch (e) {
    outcome = e.code === 'invalid_option' && /no HTTP Range header/.test(String(e.message)) ? 'threw' : `threw ${e.code}: ${e.message}`;
  }
  check(`${what} throws instead of sending no header`, outcome === 'threw');
}

// Misuse is refused, not guessed at.
check(
  'a misspelt query key throws rather than widening the query',
  /levelTxt/.test(String((() => { try { idx.select({ levelTxt: '2 mb' }); } catch (e) { return e.message ?? e; } return 'did not throw'; })())),
);
check(
  'and it is invalid_option',
  codeOf(() => idx.select({ levelTxt: '2 mb' })) === 'invalid_option',
);
// Inside the structs a query nests, too: a misspelt `valeu` would otherwise
// read as "no value", which is every isobaric level.
check(
  'a misspelt key inside level throws invalid_option',
  codeOf(() => idx.select({ level: { surface: 'isobaric', valeu: 2, value2: null } })) === 'invalid_option',
);
check(
  'a misspelt key inside parameter throws invalid_option',
  codeOf(() => idx.select({ parameter: { discipline: 0, category: 1, numbr: 1 } })) === 'invalid_option',
);
// serde reads a struct from an array by position, so each of these used to be
// accepted (#1221): `[]` as an empty query that selects every record.
check('an empty array is not an empty query', codeOf(() => idx.select([])) === 'invalid_option');
check('an array is not a query read by position', codeOf(() => idx.select(['TMP'])) === 'invalid_option');
check('a typed array is not a query', codeOf(() => idx.select(new Uint8Array(1))) === 'invalid_option');
// Refused by the object guard itself, as the Node addon refuses one (#1239),
// rather than by the JSON read after it.
{
  let refusal = 'did not throw';
  try {
    idx.select(new ArrayBuffer(1));
  } catch (e) {
    refusal = `${e.code}: ${e.message}`;
  }
  check('an ArrayBuffer is not a query', refusal.startsWith('invalid_option') && refusal.includes('it is not an object'), refusal);
}
check('a string is not a query', codeOf(() => idx.select('TMP')) === 'invalid_option');
check('a number is not a query', codeOf(() => idx.select(3)) === 'invalid_option');
check(
  'an array is not candidate options',
  codeOf(() => wasm.candidates(recording.sources.source, [0])) === 'invalid_option',
);
check(
  'an array is not a source',
  codeOf(() => wasm.candidates([], { nowUnixSecs: 1788500000 })) === 'invalid_option',
);
check(
  'a fractional clock is refused, not truncated',
  codeOf(() => wasm.candidates(recording.sources.source, { nowUnixSecs: 1788500000.5 })) === 'invalid_option',
);
check(
  'a misspelt candidate option is refused',
  codeOf(() => wasm.candidates(recording.sources.source, { nowUnixSecs: 1788500000, stepHour: 6 })) === 'invalid_option',
);
check(
  'text that is not a .idx is decode, naming the line',
  codeOf(() => wasm.parseWgrib2Idx('k', '1:notanumber:d=2026090400:TMP:surface:anl:')) === 'decode',
);
same('an empty query selects every record', idx.select({}).length, gfs.plan.itemCount);
same('so does none at all', idx.select().length, gfs.plan.itemCount);

idx.free();

// ---------------------------------------------------------------------------
// The parameter check on an ECMWF record
// ---------------------------------------------------------------------------

// ECMWF `r` on `pl` `50` and the 81,768 bytes at its `_offset`, committed
// in crates/fieldglass/tests/fixtures. The line names the MARS `r` and the message decodes to
// WMO `RH`: the MARS name is checked against eccodes' definition of it (#1116),
// and the level by value, `pl 50` being 5000 Pa.
{
  const index = wasm.parseEcmwfIndex(
    recording.ecmwf.key,
    committed(recording.ecmwf.path).toString('utf8'),
  );
  const [r50] = index.select({ abbreviation: 'r', levelText: 'pl 50' });
  const [r10] = index.select({ abbreviation: 'r', levelText: 'pl 10' });
  const [t50] = index.select({ abbreviation: 't', levelText: 'pl 50' });
  const r50bytes = new Uint8Array(
    committed('crates/fieldglass/tests/fixtures/ecmwf_ifs_0p25_r_50hpa.grib2'),
  );
  check('the ECMWF envelope holds', wasm.verifyEnvelope(r50, r50bytes) === 81768);
  const h = wasm.open(r50bytes);
  const r50info = h.message(0);
  check(
    'verifyMessage accepts the ECMWF record for these bytes',
    codeOf(() => wasm.verifyMessage(r50, r50info)) === 'did not throw',
    codeOf(() => wasm.verifyMessage(r50, r50info)),
  );
  check(
    'and refuses the record for 10 hPa as decode',
    codeOf(() => wasm.verifyMessage(r10, r50info)) === 'decode',
  );
  check(
    'and the record for temperature on the same level as decode',
    codeOf(() => wasm.verifyMessage(t50, r50info)) === 'decode',
  );
  h.free();

  // `mx2t3` and `mn2t3` share their codes, surface and step; the statistical
  // process is what tells them apart.
  const [mx2t3] = index.select({ abbreviation: 'mx2t3' });
  const minimum = wasm.open(
    new Uint8Array(committed('crates/fieldglass/tests/fixtures/ecmwf_ifs_0p25_mn2t3.grib2')),
  );
  check(
    'verifyMessage refuses the maximum record for the minimum bytes as decode',
    codeOf(() => wasm.verifyMessage(mx2t3, minimum.message(0))) === 'decode',
  );
  minimum.free();
  index.free();
}

// ---------------------------------------------------------------------------
// Which center wrote a message (#1552)
// ---------------------------------------------------------------------------

// The IFS `asn` member 40, written with the Code Table 4.6 type missing (255),
// under a wgrib2 `ENS=+40`: wgrib2 prints a missing type that way only for
// ECMWF, so the check needs to know the center. It reads the number, which the
// handle states; a `MessageInfo` kept from an earlier version has no such key,
// and is recognized by the center's name, as that version did.
{
  const bytes = new Uint8Array(
    committed('crates/fieldglass/tests/fixtures/ecmwf_ifs_0p25_pf_asn_40.grib2'),
  );
  const h = wasm.open(bytes);
  const info = h.message(0);
  h.free();
  const line = (q) => {
    const manifest = wasm.parseWgrib2Idx('o', `1:0:d=2026090400:asn:surface:6 hour fcst:${q}`);
    const [item] = manifest.items();
    manifest.free();
    return item;
  };
  check('the handle states the center number', info.originatingCentreCode === 98, info.originatingCentreCode);
  check(
    'an ECMWF member with the type missing passes ENS=+40',
    codeOf(() => wasm.verifyMessage(line('ENS=+40'), info)) === 'did not throw',
    codeOf(() => wasm.verifyMessage(line('ENS=+40'), info)),
  );
  check(
    'under another name, by its number',
    codeOf(() => wasm.verifyMessage(line('ENS=+40'), { ...info, originatingCentre: 'ECMWF' })) === 'did not throw',
  );
  check(
    'and as center 7 under ECMWF\'s name it is refused as decode',
    codeOf(() => wasm.verifyMessage(line('ENS=+40'), { ...info, originatingCentreCode: 7 })) === 'decode',
  );
  const old = { ...info };
  delete old.originatingCentreCode;
  check(
    'a MessageInfo without the number passes, by the name',
    codeOf(() => wasm.verifyMessage(line('ENS=+40'), old)) === 'did not throw',
    codeOf(() => wasm.verifyMessage(line('ENS=+40'), old)),
  );
  check(
    'and is still refused for another member',
    codeOf(() => wasm.verifyMessage(line('ENS=+39'), old)) === 'decode',
  );
  // The refusal says "promised" once, of the manifest, and names the member's
  // ensemble type in words rather than as its code-table number (#1714).
  let said = 'did not throw';
  try {
    wasm.verifyMessage(line('ENS=+39'), info);
  } catch (e) {
    said = e.message;
  }
  check(
    'and the refusal reads as one sentence about the manifest',
    said === 'the message does not match its plan item: the manifest promised ensemble '
      + '"ENS=+39" but the message has "member 40, ensemble type missing"',
    said,
  );
  check(
    'and refused under another name, as before',
    codeOf(() => wasm.verifyMessage(line('ENS=+40'), { ...old, originatingCentre: 'ECMWF' })) === 'decode',
  );
}

// ---------------------------------------------------------------------------
// Parity: the recording, replayed
// ---------------------------------------------------------------------------

function replay(label, parse, side) {
  const manifest = parse(side.key, committed(side.path).toString('utf8'));
  const items = manifest.items();
  same(`${label}: item count`, items.length, side.plan.itemCount);
  same(`${label}: message count`, manifest.messages().length, side.plan.messageCount);
  same(`${label}: first item`, items[0], side.plan.first);
  same(`${label}: last item`, items[items.length - 1], side.plan.last);
  for (const selection of side.plan.selections) {
    const got = manifest.select(selection.query);
    same(`${label}: select ${JSON.stringify(selection.query)}`, got, selection.items);
    same(
      `${label}: its Range headers`,
      got.map((i) => wasm.httpRangeHeader(i.range)),
      selection.rangeHeaders,
    );
  }
  manifest.free();
}

replay('wgrib2', wasm.parseWgrib2Idx, recording.wgrib2);
replay('ecmwf', wasm.parseEcmwfIndex, recording.ecmwf);

const env = recording.envelope;
same('envelope: the recorded item is the one selected', item, env.item);
same('envelope: declared length', wasm.verifyEnvelope(env.item, bytes), env.declaredLength);
same(
  'envelope: truncated code',
  codeOf(() => wasm.verifyEnvelope(env.item, bytes.subarray(0, env.truncatedTo))),
  env.truncatedCode,
);
same('envelope: stale code', codeOf(() => wasm.verifyEnvelope(env.item, stale)), env.staleCode);

const src = recording.sources;
same('sources: candidates', wasm.candidates(src.source, src.options), src.candidates);
check('sources: a valid source validates', codeOf(() => wasm.validateSource(src.source)) === 'did not throw');
for (const name of ['noCycleHours', 'tooManyCandidates', 'unknownPlaceholder']) {
  same(`sources: ${name} from validateSource`, codeOf(() => wasm.validateSource(src[name].source)), src[name].code);
  same(
    `sources: ${name} from candidates`,
    codeOf(() => wasm.candidates(src[name].source, src.options)),
    src[name].code,
  );
}

console.log(failures === 0 ? '\nall checks passed' : `\n${failures} check(s) failed`);
process.exit(failures === 0 ? 0 : 1);
