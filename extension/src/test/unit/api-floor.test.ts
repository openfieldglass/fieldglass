// The extension's scripts have to run on the oldest VS Code it supports, 1.85:
// the host on its Node, 18.15, and the pages on its Chromium, 114. PR CI
// runs only the latest VS Code, so a newer call passes there and fails only
// in the release run's 1.85 leg (#2682: `AbortSignal.any`, Node 20.3, left
// every BUFR request unanswered).
//
// The compiler already refuses the language's newer built-ins, since
// tsconfig's `lib` is ES2020 (`toSorted`, `Object.groupBy`,
// `Promise.withResolvers`, `Set.prototype.union` and the like do not
// type-check). What it lets through is the DOM library, which describes the
// newest Chromium and is in scope for the host too, and `@types/node`, which
// describes a newer Node than 1.85's. So this lists the calls from those two
// that 1.85 lacks and fails on any of them in the sources, the tests among
// them, which run in the same host. `Symbol.dispose` (Node 18.18) is left
// out: the tests that use it check that it is there first.

import * as assert from "assert";
import * as fs from "fs";
import * as path from "path";

/** Calls newer than VS Code 1.85's Node 18.15 or Chromium 114, with where
 *  each first shipped. */
const NEWER: ReadonlyArray<readonly [RegExp, string]> = [
  [/\bAbortSignal\.any\s*\(/, "AbortSignal.any (Node 20.3, Chromium 116)"],
  [/\bAbortSignal\[\s*["']any["']\s*\]/, "AbortSignal.any (Node 20.3, Chromium 116)"],
  [/\bURL\.canParse\s*\(/, "URL.canParse (Node 19.9, Chromium 120)"],
  [/\bURL\.parse\s*\(/, "URL.parse (Node 22.1, Chromium 126)"],
  [/\.moveBefore\s*\(/, "Element.moveBefore (Chromium 133)"],
  [/\bcaretPositionFromPoint\s*\(/, "caretPositionFromPoint (Chromium 128)"],
  [/\.requestClose\s*\(/, "HTMLDialogElement.requestClose (Chromium 134)"],
  [/\b(setHTMLUnsafe|parseHTMLUnsafe)\s*\(/, "setHTMLUnsafe and parseHTMLUnsafe (Chromium 124)"],
  [/\bscheduler\.yield\s*\(/, "scheduler.yield (Chromium 129)"],
  [/\bfs(\.promises)?\.glob(Sync)?\s*\(/, "fs.glob (Node 22)"],
  [/\bmatchesGlob\s*\(/, "path.matchesGlob (Node 22.5)"],
  [/\bstyleText\s*\(/, "util.styleText (Node 20.12)"],
  [/\bgetBuiltinModule\s*\(/, "process.getBuiltinModule (Node 22.3)"],
  [/\bcrypto\.hash\s*\(/, "crypto.hash (Node 21.7)"],
  [/\breaddir(Sync)?\s*\([^)]*\brecursive\s*:/, "readdir with recursive (Node 20.1)"],
];

/** `text` with its comments blanked, newlines kept, so a comment that names
 *  a call is not read as one. */
function uncommented(text: string): string {
  const blank = (s: string) => s.replace(/[^\n]/g, " ");
  return text.replace(/\/\*[\s\S]*?\*\//g, blank).replace(/(^|[^:])\/\/[^\n]*/g, (m, before: string) => before + blank(m.slice(before.length)));
}

/** Each call in `text` newer than the floor, as `line: what`. */
function newerCalls(text: string): string[] {
  return uncommented(text)
    .split("\n")
    .flatMap((line, i) => NEWER.filter(([re]) => re.test(line)).map(([, what]) => `${i + 1}: ${what}`));
}

/** The extension's own sources, the tests among them. */
const SRC = path.resolve(__dirname, "..", "..", "..", "src");
const SELF = path.join(SRC, "test", "unit", "api-floor.test.ts");

function sources(dir: string): string[] {
  return fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) return e.name === "fixtures" ? [] : sources(p);
    return e.name.endsWith(".ts") && p !== SELF ? [p] : [];
  });
}

suite("The scripts on VS Code 1.85's Node and Chromium (#2682)", () => {
  test("no source calls an API newer than Node 18.15 or Chromium 114", () => {
    const files = sources(SRC);
    assert.ok(files.some((f) => f.endsWith("bufr-page.ts")), `no sources under ${SRC}`);
    assert.ok(files.some((f) => f.endsWith("real-panel.ts")), "the tests are read too");
    const found = files.flatMap((file) => newerCalls(fs.readFileSync(file, "utf8")).map((m) => `${path.relative(SRC, file)}:${m}`));
    assert.deepStrictEqual(found, []);
  });

  test("the check finds each call, and none in a comment", () => {
    const calls = [
      "AbortSignal.any([a, b])",
      'AbortSignal["any"]([a])',
      "URL.canParse(s)",
      "URL.parse(s)",
      "list.moveBefore(a, b)",
      "document.caretPositionFromPoint(x, y)",
      "dialog.requestClose()",
      "el.setHTMLUnsafe(h)",
      "Document.parseHTMLUnsafe(h)",
      "await scheduler.yield()",
      "fs.glob(p)",
      "fs.promises.glob(p)",
      "fs.globSync(p)",
      "path.matchesGlob(p, g)",
      "util.styleText('red', s)",
      "process.getBuiltinModule('fs')",
      "crypto.hash('sha1', s)",
      "fs.readdirSync(d, { recursive: true })",
    ];
    for (const call of calls) {
      assert.strictEqual(newerCalls(`const x = ${call};`).length, 1, call);
      assert.deepStrictEqual(newerCalls(`// ${call}\n/* ${call} */\nconst u = "https://x"; // ${call}`), [], `${call} in a comment`);
    }
    // What 1.85 has is not flagged.
    for (const ok of ["AbortSignal.timeout(5)", "new URL(s)", "fs.mkdirSync(d, { recursive: true })", "fs.readdirSync(d, { withFileTypes: true })", "anySignal([a, b])"]) {
      assert.deepStrictEqual(newerCalls(`const x = ${ok};`), [], ok);
    }
    // A call after a URL on the same line is still read.
    assert.strictEqual(newerCalls('const u = "https://x"; URL.canParse(u);').length, 1);
  });
});
