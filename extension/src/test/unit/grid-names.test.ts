// Every grid family token the Rust readers can report has a display name
// (#1057). The panel's caption, its "Not available" line and the CSV layout
// prompt name a grid by `GRID_FAMILY_NAMES`, and a token missing from it would
// reach the copy raw (`space_view`, `lambert`). The tokens are read out of the
// Rust sources that produce them, so a family added there fails here until it
// is named.
//
// What the scrape reads, in every `crates/*/src` file outside `#[cfg(test)]`:
//   - each arm of `GridGeometry::kind` and `label` (an arm that is no literal
//     or const must be in `ARM_DERIVED`);
//   - `MODELED_FAMILIES`, the GRIB2 `template_name` and the GRIB1
//     `grid_type_name`;
//   - the `label:` of every `Unsupported { .. }` a reader builds;
//   - every `.label = ..;` assignment;
//   - the family argument of every `Georef::from_declared` call.
// A family given as a string literal is read as it is. One given as a `&str`
// const (`SOURCE_ONLY`) is resolved through the const's definition, wherever
// in `crates/*/src` that is. Any other expression (a local, a method call)
// can't be evaluated here, so it must be one of the few listed in `DERIVED`,
// each keyed by its file and function, with the scrape that covers its values. A new one fails the test until
// it is listed, rather than slipping past it.

import * as assert from "assert";
import * as fs from "fs";
import * as path from "path";

import {
  displayProjectionSummary,
  GRID_FAMILY_NAMES,
  gridFamilyName,
  gridsOfFamily,
  notYetReason,
} from "../../grid-names";

/** The repository root, from `extension/out/test/unit`. */
const ROOT = path.join(__dirname, "..", "..", "..", "..");

function source(rel: string): string {
  const p = path.join(ROOT, rel);
  assert.ok(fs.existsSync(p), `Rust source missing: ${rel}`);
  return fs.readFileSync(p, "utf8");
}

const RAW_STRING = /b?r(#*)"/y;
const CHAR_LITERAL = /'(?:\\(?:u\{[0-9a-fA-F]+\}|x[0-9a-fA-F]{2}|.)|[^\\'\n])'/y;

/** `src` with comments and the insides of string and char literals blanked to
 *  spaces, at the same length, so braces, commas and names are found only in
 *  code. A string keeps its quotes, so its value can be read back out of
 *  `src` at the same offsets. */
function mask(src: string): string {
  const out = src.split("");
  const blank = (from: number, to: number) => {
    for (let k = from; k < to; k++) if (out[k] !== "\n") out[k] = " ";
  };
  let i = 0;
  while (i < src.length) {
    const c = src[i];
    if (c === "/" && src[i + 1] === "/") {
      const nl = src.indexOf("\n", i);
      const end = nl < 0 ? src.length : nl;
      blank(i, end);
      i = end;
      continue;
    }
    if (c === "/" && src[i + 1] === "*") {
      let depth = 1;
      let j = i + 2;
      while (j < src.length && depth > 0) {
        if (src.startsWith("/*", j)) {
          depth++;
          j += 2;
        } else if (src.startsWith("*/", j)) {
          depth--;
          j += 2;
        } else {
          j++;
        }
      }
      blank(i, j);
      i = j;
      continue;
    }
    if ((c === "r" || c === "b") && !/\w/.test(src[i - 1] ?? "")) {
      RAW_STRING.lastIndex = i;
      const m = RAW_STRING.exec(src);
      if (m) {
        const close = `"${m[1]}`;
        const end = src.indexOf(close, RAW_STRING.lastIndex);
        const e = end < 0 ? src.length : end;
        blank(RAW_STRING.lastIndex, e);
        i = e + close.length;
        continue;
      }
    }
    if (c === '"') {
      let j = i + 1;
      while (j < src.length && src[j] !== '"') j += src[j] === "\\" ? 2 : 1;
      blank(i + 1, j);
      i = j + 1;
      continue;
    }
    if (c === "'") {
      CHAR_LITERAL.lastIndex = i;
      const m = CHAR_LITERAL.exec(src);
      if (m) {
        blank(i + 1, i + m[0].length - 1);
        i += m[0].length;
        continue;
      }
    }
    i++;
  }
  return out.join("");
}

/** The index of the bracket that closes the one at `open`, in masked code. */
function closeOf(code: string, open: number): number {
  const o = code[open];
  const c = o === "{" ? "}" : o === "[" ? "]" : ")";
  let depth = 0;
  for (let i = open; i < code.length; i++) {
    if (code[i] === o) depth++;
    else if (code[i] === c && --depth === 0) return i;
  }
  assert.fail(`unclosed ${o} at ${open}`);
}

/** A Rust source with its test items blanked: `text` to read values from,
 *  `code` (masked) to find things in. */
interface RustFile {
  rel: string;
  text: string;
  code: string;
}

const blankRange = (s: string, from: number, to: number) =>
  s.slice(0, from) + s.slice(from, to).replace(/[^\n]/g, " ") + s.slice(to);

/** `#[cfg(test)]`, or `#[cfg(all(test, ..))]`: an item only tests build. */
const TEST_CFG = /#\[cfg\((?:test|all\(\s*test\b[^\]]*)\)\]/;

/** Every `.rs` file under `crates/*\/src`, with each test-only item
 *  blanked and each out-of-line `#[cfg(test)] mod x;` file left out. */
function rustSources(): RustFile[] {
  const files: string[] = [];
  const walk = (dir: string) => {
    for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
      const p = path.join(dir, e.name);
      if (e.isDirectory()) walk(p);
      else if (e.name.endsWith(".rs")) files.push(p);
    }
  };
  const crates = path.join(ROOT, "crates");
  for (const c of fs.readdirSync(crates)) {
    const src = path.join(crates, c, "src");
    if (fs.existsSync(src)) walk(src);
  }
  const testModules: string[] = [];
  const parsed = files.map((abs) => {
    let text = fs.readFileSync(abs, "utf8");
    let code = mask(text);
    for (let m = TEST_CFG.exec(code); m; m = TEST_CFG.exec(code)) {
      const at = m.index;
      let j = at + m[0].length;
      // Any further attributes on the same item.
      for (;;) {
        while (/\s/.test(code[j] ?? "")) j++;
        if (code[j] !== "#") break;
        j = closeOf(code, code.indexOf("[", j)) + 1;
      }
      const outOfLine = /^(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;/.exec(code.slice(j, j + 200));
      if (outOfLine) {
        const base = path.basename(abs);
        const dir = ["lib.rs", "main.rs", "mod.rs"].includes(base) ? path.dirname(abs) : abs.slice(0, -3);
        testModules.push(path.join(dir, outOfLine[1]));
      }
      const brace = code.indexOf("{", j);
      const semi = code.indexOf(";", j);
      const end = brace >= 0 && (semi < 0 || brace < semi) ? closeOf(code, brace) + 1 : semi + 1;
      text = blankRange(text, at, end);
      code = blankRange(code, at, end);
    }
    return { abs, rel: path.relative(ROOT, abs), text, code };
  });
  return parsed.filter(
    ({ abs }) => !testModules.some((m) => abs === `${m}.rs` || abs.startsWith(m + path.sep)),
  );
}

/** The string literal values in `[from, to)` of a file. */
function literals(f: RustFile, from: number, to: number): string[] {
  const values: string[] = [];
  for (let q = f.code.indexOf('"', from); q >= 0 && q < to; ) {
    const close = f.code.indexOf('"', q + 1);
    values.push(f.text.slice(q + 1, close));
    q = f.code.indexOf('"', close + 1);
  }
  return values;
}

const isToken = (s: string) => /^[a-z][a-z0-9_]*$/.test(s);

/** Every `const NAME: &str = "value";` outside tests, by name. */
function strConsts(files: RustFile[]): Map<string, string[]> {
  const consts = new Map<string, string[]>();
  for (const f of files) {
    for (const m of f.code.matchAll(/\bconst\s+([A-Z][A-Z0-9_]*)\s*:\s*&(?:'static\s+)?str\s*=\s*"/g)) {
      const q = m.index + m[0].length - 1;
      const value = f.text.slice(q + 1, f.code.indexOf('"', q + 1));
      consts.set(m[1], [...(consts.get(m[1]) ?? []), value]);
    }
  }
  return consts;
}

/** The family tokens in `[from, to)`: its lowercase string literals, and the
 *  value of every `&str` const it names. */
function tokensIn(f: RustFile, from: number, to: number, consts: Map<string, string[]>): string[] {
  const named = Array.from(f.code.slice(from, to).matchAll(/\b[A-Z][A-Z0-9_]+\b/g), (m) => consts.get(m[0]) ?? []);
  return [...literals(f, from, to), ...named.flat()].filter(isToken);
}

/** The `{ .. }` or `[ .. ]` that follows `signature` in a file. */
function bodyOf(f: RustFile, signature: string): [number, number] {
  const at = f.code.indexOf(signature);
  assert.ok(at >= 0, `not found in ${f.rel}: ${signature}`);
  const from = at + signature.length;
  const open = f.code.slice(from).search(/[{[]/) + from;
  return [open, closeOf(f.code, open) + 1];
}

/** A family expression this can't read as a literal or a const, waived in one
 *  function of one file, with the scrape that covers the values it can take.
 *  It is keyed by all three, so the same text built in another function, or
 *  another file, is not waived (#2157). */
interface Waiver {
  file: string;
  fn: string;
  expr: string;
  reason: string;
}

const GRIB1_GEOMETRY = "crates/fieldglass-grib1/src/geometry.rs";
const GRIB2_GEOMETRY = "crates/fieldglass-grib2/src/geometry.rs";
const PROJECTION = "crates/fieldglass-core/src/projection.rs";

/** Expressions a family is built from that can't be read as a literal or a
 *  const. */
const DERIVED: Waiver[] = [
  // `family` is `gds.grid_type_name()` in both.
  { file: GRIB1_GEOMETRY, fn: "partial_circle", expr: "family.to_string()", reason: "GRIB1 grid_type_name" },
  { file: GRIB1_GEOMETRY, fn: "gaussian_or_declined", expr: "family.to_string()", reason: "GRIB1 grid_type_name" },
  {
    file: GRIB1_GEOMETRY,
    fn: "from",
    expr: "other.grid_type_name().to_string()",
    reason: "GRIB1 grid_type_name",
  },
  { file: GRIB2_GEOMETRY, fn: "declined", expr: "gds.template_name()", reason: "GRIB2 template_name" },
  { file: GRIB2_GEOMETRY, fn: "from", expr: "gds.template_name()", reason: "GRIB2 template_name" },
  // A georef that names its geometry's own label.
  {
    file: "crates/fieldglass/src/api.rs",
    fn: "from_geometry",
    expr: "geom.label()",
    reason: "GridGeometry::label",
  },
  {
    file: "crates/fieldglass/src/session.rs",
    fn: "synthesized_georef",
    expr: "&declared",
    reason: "GridGeometry::label",
  },
];

/** Arms of `GridGeometry::kind` and `label` that are no literal or const,
 *  and what covers them. */
const ARM_DERIVED: Waiver[] = [
  // `Self::Unsupported { label, .. } => label`: every Unsupported label built,
  // read below.
  { file: PROJECTION, fn: "label", expr: "label", reason: "the Unsupported labels" },
  // `label`'s fallback to the kind.
  { file: PROJECTION, fn: "label", expr: "other.kind()", reason: "GridGeometry::kind" },
];

/** The name of the innermost `fn` of `f` whose body holds `at`, or `null`
 *  outside any (a const or static). */
function enclosingFn(f: RustFile, at: number): string | null {
  let found: string | null = null;
  let end = -1;
  for (const m of f.code.matchAll(/\bfn\s+(\w+)/g)) {
    if (m.index >= at) break;
    // The body opens at the first `{` outside the parameters and any array
    // type (`[f64; 4]`); a `;` there instead is a declaration with no body.
    let open = m.index + m[0].length;
    for (let depth = 0; open < f.code.length; open++) {
      const ch = f.code[open];
      if ("([".includes(ch)) depth++;
      else if (")]".includes(ch)) depth--;
      else if (depth === 0 && (ch === "{" || ch === ";")) break;
    }
    if (f.code[open] !== "{") continue;
    const close = closeOf(f.code, open);
    // Later matches start later, so a body that holds `at` and ends no
    // later than the last one is nested in it.
    if (close > at && (found === null || close <= end)) {
      found = m[1];
      end = close;
    }
  }
  return found;
}

const waiverKey = (file: string, fn: string | null, expr: string) => `${file}::${fn}::${expr}`;

/** A family expression read as tokens, or as `null` when it is none of the
 *  shapes this can read. */
function readFamily(expr: string, text: string, consts: Map<string, string[]>): string[] | null {
  const lit = /^(?:"\s*"(?:\.(?:to_string|to_owned|into)\(\))?|String::from\("\s*"\))$/.exec(expr);
  if (lit) return [/"([^"]*)"/.exec(text)![1]];
  const named = /^(?:([A-Z][A-Z0-9_]*)(?:\.(?:to_string|to_owned|into)\(\))?|String::from\(([A-Z][A-Z0-9_]*)\))$/.exec(
    expr,
  );
  if (named) return consts.get(named[1] ?? named[2]) ?? null;
  return null;
}

interface Scrape {
  /** Every family token, with where it was first found. */
  produced: Map<string, string>;
  /** Family expressions this could not read, with where they are. */
  unread: string[];
  /** How many sites each waiver (by `waiverKey`) matched. */
  waived: Map<string, number>;
}

let scraped: Scrape | undefined;

function scrape(): Scrape {
  if (scraped) return scraped;
  const files = rustSources();
  const consts = strConsts(files);
  const file = (rel: string) => {
    const f = files.find((x) => x.rel === path.normalize(rel));
    assert.ok(f, `Rust source missing: ${rel}`);
    return f;
  };
  const produced = new Map<string, string>();
  const unread: string[] = [];
  const waived = new Map<string, number>();
  const add = (where: string, list: string[]) => {
    for (const t of list) if (!produced.has(t)) produced.set(t, where);
  };
  const addBody = (where: string, rel: string, signature: string) => {
    const f = file(rel);
    const list = tokensIn(f, ...bodyOf(f, signature), consts);
    assert.ok(list.length > 0, `no tokens read from ${where}: the scrape no longer matches the source`);
    add(where, list);
  };
  const readOrNote = (f: RustFile, from: number, to: number, derived = DERIVED, name?: string) => {
    const expr = f.code.slice(from, to).trim();
    const line = f.code.slice(0, from).split("\n").length;
    const where = `${f.rel}:${line}`;
    const key = waiverKey(f.rel, enclosingFn(f, from), expr);
    if (derived.some((w) => waiverKey(w.file, w.fn, w.expr) === key)) {
      waived.set(key, (waived.get(key) ?? 0) + 1);
      return;
    }
    const tokens = readFamily(expr.replace(/\s+/g, ""), f.text.slice(from, to), consts);
    if (tokens) add(name ?? where, tokens);
    else unread.push(`${where}: ${f.text.slice(from, to).trim()}`);
  };

  // `kind` and `label` arm by arm: each arm is a literal, a `&str` const or
  // one of `ARM_DERIVED`. An arm that calls a function, or a block, can't be
  // read here and is reported like any other expression.
  const projection = "crates/fieldglass-core/src/projection.rs";
  for (const [name, signature] of [
    ["GridGeometry::kind", "pub fn kind(&self) -> &str"],
    ["GridGeometry::label", "pub fn label(&self) -> &str"],
  ]) {
    const f = file(projection);
    const [open, close] = bodyOf(f, signature);
    const at = f.code.slice(open, close).search(/\bmatch\s+self\s*\{/);
    assert.ok(at >= 0, `${name} is no longer one match on self: the scrape no longer matches the source`);
    const matchOpen = f.code.indexOf("{", open + at);
    const matchClose = closeOf(f.code, matchOpen);
    let arms = 0;
    for (let i = matchOpen + 1, depth = 0; i < matchClose; i++) {
      const ch = f.code[i];
      if ("([{".includes(ch)) depth++;
      else if (")]}".includes(ch)) depth--;
      else if (depth === 0 && f.code.startsWith("=>", i)) {
        const from = i + 2;
        let to = from;
        for (let d = 0; to < matchClose; to++) {
          const c = f.code[to];
          if ("([{".includes(c)) d++;
          else if (")]}".includes(c)) d--;
          else if (c === "," && d === 0) break;
        }
        readOrNote(f, from, to, ARM_DERIVED, name);
        arms++;
        i = to;
      }
    }
    assert.ok(arms > 0, `no arms read from ${name}: the scrape no longer matches the source`);
  }
  addBody("MODELED_FAMILIES", projection, "const MODELED_FAMILIES: &[&str] =");
  addBody("GRIB2 template_name", "crates/fieldglass-grib2/src/gds.rs", "pub fn template_name(&self) -> String");
  addBody("GRIB1 grid_type_name", "crates/fieldglass-grib1/src/gds.rs", "pub fn grid_type_name(&self)");
  for (const f of files) {
    // The family of every `Unsupported { label: .. }` a reader builds.
    // (`::` keeps out the variant's own definition.)
    for (const m of f.code.matchAll(/::Unsupported\s*\{/g)) {
      const open = m.index + m[0].length - 1;
      const close = closeOf(f.code, open);
      const label = /\blabel\s*:/.exec(f.code.slice(open, close));
      if (!label) continue; // a pattern (`{ label, .. }`) or GRIB1's `{ grid_type }`
      const from = open + label.index + label[0].length;
      let to = from;
      for (let depth = 0; to < close; to++) {
        const ch = f.code[to];
        if ("([{".includes(ch)) depth++;
        else if (")]}".includes(ch)) depth--;
        else if (ch === "," && depth === 0) break;
      }
      readOrNote(f, from, to);
    }
    // A family set after the fact: `georef.label = ..;`. Today only a test
    // does this. Any `.label` assigned outside a test must read as a family,
    // or be listed in DERIVED.
    for (const m of f.code.matchAll(/\.label\s*=(?!=)/g)) {
      const from = m.index + m[0].length;
      readOrNote(f, from, f.code.indexOf(";", from));
    }
    // The family argument of every `Georef::from_declared` call.
    for (const m of f.code.matchAll(/\bfrom_declared\s*\(/g)) {
      if (/\bfn\s+$/.test(f.code.slice(Math.max(0, m.index - 10), m.index))) continue;
      const open = m.index + m[0].length - 1;
      const close = closeOf(f.code, open);
      let last = open + 1;
      for (let i = open + 1, depth = 0; i < close; i++) {
        const ch = f.code[i];
        if ("([{".includes(ch)) depth++;
        else if (")]}".includes(ch)) depth--;
        else if (ch === "," && depth === 0) last = i + 1;
      }
      readOrNote(f, last, close);
    }
  }
  scraped = { produced, unread, waived };
  return scraped;
}

function producedTokens(): Map<string, string> {
  return scrape().produced;
}

suite("Grid family display names (#1057)", () => {
  test("every family a reader builds is one the scrape can read", () => {
    assert.deepStrictEqual(
      scrape().unread,
      [],
      "a family built from an expression this test can't evaluate: make it a literal or a &str const, " +
        "or add it to DERIVED, by file and function, with the scrape that covers its values",
    );
  });

  test("every waiver matches exactly one site", () => {
    const { waived } = scrape();
    const counts = [...DERIVED, ...ARM_DERIVED].map((w) => {
      const key = waiverKey(w.file, w.fn, w.expr);
      return [key, waived.get(key) ?? 0] as const;
    });
    assert.deepStrictEqual(
      counts.filter(([, n]) => n !== 1),
      [],
      "a waiver that matches no site is stale, one that matches two covers more than it names",
    );
  });

  test("every family token the Rust readers produce has a display name", () => {
    const produced = producedTokens();
    // The scrape reaches the families it should: a guard against a source
    // move that leaves it reading nothing useful.
    for (const t of ["latlon", "lambert", "space_view", "curvilinear", "source", "healpix", "spherical_harmonic"]) {
      assert.ok(produced.has(t), `the scrape did not find ${t}: ${[...produced.keys()].join(", ")}`);
    }
    const missing = [...produced].filter(([t]) => !Object.prototype.hasOwnProperty.call(GRID_FAMILY_NAMES, t));
    assert.deepStrictEqual(missing, [], "tokens with no display name, and where they come from");
  });

  test("the table names only families the readers produce", () => {
    const produced = producedTokens();
    const stale = Object.keys(GRID_FAMILY_NAMES).filter((t) => !produced.has(t));
    assert.deepStrictEqual(stale, [], "display names for tokens nothing produces");
  });

  test("no display name is a raw token", () => {
    for (const [token, name] of Object.entries(GRID_FAMILY_NAMES)) {
      assert.doesNotMatch(name, /_/, `${token} reads "${name}"`);
    }
    assert.strictEqual(gridFamilyName("space_view"), "satellite view");
    assert.strictEqual(gridFamilyName("latlon"), "lat/lon");
    assert.strictEqual(gridFamilyName("lambert"), "Lambert conformal");
    assert.strictEqual(gridFamilyName("curvilinear"), "2-D coordinate");
    assert.strictEqual(gridFamilyName("source"), "unplaced");
  });

  test("a template the readers do not model is named by its number", () => {
    assert.strictEqual(gridFamilyName("unsupported(3.4)"), "grid template 3.4");
    assert.strictEqual(gridFamilyName("unsupported(90)"), "grid type 90");
    assert.strictEqual(gridsOfFamily("unsupported(3.4)"), "grid template 3.4");
    assert.strictEqual(notYetReason("unsupported(90)"), "not yet supported for grid type 90.");
    // The format strings that make them, so a change of shape fails here.
    assert.match(source("crates/fieldglass-grib2/src/gds.rs"), /format!\("unsupported\(3\.\{n\}\)"\)/);
    assert.match(source("crates/fieldglass-grib1/src/gds.rs"), /format!\("unsupported\(\{grid_type\}\)"\)/);
  });

  test("a token the table does not know is shown as it is, never dropped", () => {
    assert.strictEqual(gridFamilyName("some_new_family"), "some_new_family");
    assert.strictEqual(gridFamilyName("toString"), "toString", "an Object.prototype key is no family");
    assert.strictEqual(gridsOfFamily(null), "this grid");
    assert.strictEqual(gridsOfFamily(""), "this grid");
  });

  test("the reasons read in display words", () => {
    assert.strictEqual(notYetReason("space_view"), "not yet supported for satellite view grids.");
    assert.strictEqual(notYetReason("lambert"), "not yet supported for Lambert conformal grids.");
    assert.strictEqual(notYetReason(null), "not yet supported for this grid.");
  });

  test("Rust's projection caption names the family in display words", () => {
    assert.strictEqual(
      displayProjectionSummary("source: space_view 3712×3712 → web mercator (nearest)"),
      "satellite view 3712×3712 → web mercator (nearest)",
    );
    assert.strictEqual(
      displayProjectionSummary("source: lambert 1799×1059 → lambert (no reprojection)"),
      "Lambert conformal 1799×1059 → Lambert conformal (no reprojection)",
    );
    assert.strictEqual(
      displayProjectionSummary("source: curvilinear 10×4 → equirectangular (nearest)"),
      "2-D coordinate 10×4 → equirectangular (nearest)",
    );
    // A target that merely starts with the family's token is not the family.
    assert.strictEqual(
      displayProjectionSummary("source: latlon 2×2 → latlonx (nearest)"),
      "lat/lon 2×2 → latlonx (nearest)",
    );
    // Any other shape is Rust's own wording.
    assert.strictEqual(displayProjectionSummary("nothing to say"), "nothing to say");
    assert.strictEqual(displayProjectionSummary(""), "");
    // The caption's shape is Rust's: the test fails if it changes.
    const render = source("crates/fieldglass/src/render.rs");
    assert.match(render, /format!\("source: \{\} \{\}×\{\}", source\.family, source\.ni, source\.nj\)/);
    // The two captions built on it: the source view names the family again
    // after the arrow, and a warp names its target and method.
    assert.match(
      render,
      /format!\(\s*"\{\} → \{\} \(no reprojection\)",\s*source_projection_summary\(source\),\s*source\.family,?\s*\)/,
    );
    assert.match(
      render,
      /format!\(\s*"\{\} → \{\} \(\{\}\)",\s*source_projection_summary\(source\),\s*target_kind\.label\(\),\s*method\.as_str\(\),?\s*\)/,
    );
  });
});
