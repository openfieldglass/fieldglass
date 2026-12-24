// A long attribute value can be read in full on the file page (#1232).
//
// The page shows the first 120 characters of a long value. The rest used to be
// only in the cell's `title`, and the native tooltip stops near 1,900
// characters, so a 5,600-character `history` could not be read anywhere. A
// variable's attributes past the first three were not on the page at all. Now
// a long value is a `<details>` disclosure: its summary is the preview, and
// opening it (click, or Enter or Space on the focused summary) shows the whole
// value as page text. The test reads the page the real editor writes for the
// committed fixture and finds each whole value in the text of an element.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";

import { escapeHtml } from "../../html";
import { loadNative } from "../../native";
import { renderHtml } from "../../provider";
import { classicNetcdf, extensionPath, openEditor, provider } from "./real-panel";
import { fakeWebview } from "./fake-webview";

const HUGE = path.join(
  extensionPath(), "..", "crates", "fieldglass-netcdf", "tests", "fixtures", "netcdf4_huge_attributes.nc",
);

/** The text a reader sees for an HTML fragment: tags dropped, entities
 *  decoded. Only the entities `escapeHtml` writes. */
function textOf(html: string): string {
  return tagsAndText(html).filter((part) => !part.tag).map((part) => part.text).join("");
}

const ENTITIES: Record<string, string> = { "&lt;": "<", "&gt;": ">", "&quot;": '"', "&#39;": "'", "&amp;": "&" };

/** `html` split, in one pass, into its tags (`<…>`, as written) and the text
 *  between them, entities decoded. The page escapes every `<` in file data, so
 *  each raw `<` opens a tag. */
function tagsAndText(html: string): Array<{ tag: boolean; text: string }> {
  const parts: Array<{ tag: boolean; text: string }> = [];
  let i = 0;
  while (i < html.length) {
    if (html[i] === "<") {
      const end = html.indexOf(">", i);
      assert.ok(end >= 0, "every tag is closed");
      parts.push({ tag: true, text: html.slice(i, end + 1) });
      i = end + 1;
      continue;
    }
    let text = "";
    while (i < html.length && html[i] !== "<") {
      const entity = html[i] === "&" ? Object.keys(ENTITIES).find((e) => html.startsWith(e, i)) : undefined;
      text += entity ? ENTITIES[entity] : html[i];
      i += entity ? entity.length : 1;
    }
    parts.push({ tag: false, text });
  }
  return parts;
}

/** The rows of the table under the `<h2>` titled `title`, each as its cells'
 *  inner HTML. */
function tableRows(html: string, title: string): string[][] {
  const at = html.indexOf(`<h2>${title}</h2>`);
  assert.ok(at >= 0, `the page has a ${title} table`);
  const body = /<tbody>([\s\S]*?)<\/tbody>/.exec(html.slice(at));
  assert.ok(body, `the ${title} table has a body`);
  return [...body[1].matchAll(/<tr>([\s\S]*?)<\/tr>/g)].map((row) =>
    [...row[1].matchAll(/<td[^>]*>([\s\S]*?)<\/td>/g)].map((cell) => cell[1].trim()),
  );
}

/** The opening `<td …>` tag of the cell whose content is `inner`. */
function cellTag(html: string, inner: string): string {
  const at = html.indexOf(`>${inner}</td>`);
  assert.ok(at >= 0, "the cell is on the page");
  return html.slice(html.lastIndexOf("<td", at), at + 1);
}

/** Every long-value disclosure in `html`: its summary's text and its body's
 *  text. The summary must be the first child, which is what makes it the
 *  native toggle. A long value's body is text, so it holds no nested
 *  `<details>` and the first `</details>` is its own. */
function longValues(html: string): Array<{ summary: string; body: string }> {
  return [...html.matchAll(
    /<details class="long-value">\s*<summary\b[^>]*>([\s\S]*?)<\/summary>([\s\S]*?)<\/details>/g,
  )].map((m) => ({ summary: textOf(m[1]), body: textOf(m[2]) }));
}

/** The summary text of the "+N more" disclosure in `html`, and the HTML after
 *  that summary, which holds the attributes it opens to. */
function moreAttrs(html: string): { summary: string; rest: string } | undefined {
  const m = /<details class="more-attrs">\s*<summary\b[^>]*>([\s\S]*?)<\/summary>([\s\S]*)$/.exec(html);
  return m ? { summary: textOf(m[1]), rest: m[2] } : undefined;
}

suite("A long attribute value can be read in full on the file page (#1232)", function () {
  this.timeout(60_000);

  test("netcdf4_huge_attributes.nc: all of `history` and all of `t`'s `comment`", async () => {
    const native = loadNative();
    assert.ok(native, "native binding required");
    const meta = native.open(fs.readFileSync(HUGE)).metadata();
    const history = meta.globalAttributes.find((a) => a.name === "history")?.value;
    assert.ok(history, "the fixture has a global history");
    assert.strictEqual(history.length, 5600, "the fixture's history is 5,600 characters");
    const t = meta.variables.find((v) => v.name === "t");
    assert.ok(t, "the fixture has a variable t");
    const comment = t.attributes.find((a) => a.name === "comment")?.value;
    assert.ok(comment && comment.length > 4000, "t's comment is long");
    assert.ok(
      t.attributes.findIndex((a) => a.name === "comment") >= 3,
      "comment is past the three attributes the table previews",
    );

    const p = await provider();
    const editor = await openEditor(p, HUGE);
    try {
      const html = editor.html();

      // The global `history`: a disclosure whose summary is the preview and
      // whose body is the whole value, as page text rather than a tooltip.
      const globals = tableRows(html, "Global attributes");
      const row = globals.find((cells) => textOf(cells[0]) === "history");
      assert.ok(row, "history is in the Global attributes table");
      const [shown] = longValues(row[2]);
      assert.ok(shown, "the history cell opens to show more");
      assert.strictEqual(shown.summary, "Show less" + history.slice(0, 120) + "…",
        "closed, the cell shows the first 120 characters, as before");
      assert.strictEqual(shown.body, history, "open, it shows all 5,600 characters");

      // A short value is drawn as before: plain text, its title the value.
      const short = globals.find((cells) => textOf(cells[0]) === "global_0");
      assert.ok(short, "global_0 is in the table");
      assert.strictEqual(short[2], "value 0", "a short value is plain text");
      assert.strictEqual(cellTag(html, "value 0"), `<td title="value 0">`, "and keeps its title");

      // `t`'s attributes past the first three are on the page too, and its
      // long comment opens to its whole value.
      const variables = tableRows(html, "Variables");
      const tRow = variables.find((cells) => textOf(cells[0]) === "t");
      assert.ok(tRow, "t is in the Variables table");
      const attrs = tRow[4];
      assert.ok(textOf(attrs).startsWith("attr_0=value 0; attr_1=value 1; attr_2=value 2; "),
        "the first three attributes read as before");
      const more = moreAttrs(attrs);
      assert.ok(more, "the rest of t's attributes are behind a disclosure");
      assert.strictEqual(more.summary, `+${t.attributes.length - 3} more`, "labeled as before");
      for (const a of t.attributes.slice(3).filter((a) => a.value.length <= 120)) {
        assert.ok(textOf(more.rest).includes(`${a.name}=${a.value}`), `${a.name} can be read`);
      }
      assert.ok(textOf(more.rest).includes("comment="), "comment is among them");
      assert.ok(longValues(more.rest).some((d) => d.body === comment), "t's whole comment can be read");
    } finally {
      editor.close();
    }
  });

  // A reader's reason for leaving a variable out goes through the same
  // preview, so a long one opens the same way. No committed file has a reason
  // that long, so this lengthens a real one.
  test("a long reason in Variables not decoded opens to its whole text", () => {
    const native = loadNative();
    assert.ok(native, "native binding required");
    const file = path.join(
      extensionPath(), "..", "crates", "fieldglass-netcdf", "tests", "fixtures", "netcdf4_unsupported_type.nc",
    );
    const meta = native.open(fs.readFileSync(file)).metadata();
    const [first, ...others] = meta.unsupportedVariables;
    assert.ok(first, "the fixture has a variable left out");
    const reason = (first.reason + " ").repeat(20);
    const html = renderHtml(
      fakeWebview(),
      "netcdf", file, undefined,
      { ...meta, unsupportedVariables: [{ ...first, reason }, ...others] },
      undefined, false,
    );
    const row = tableRows(html, "Variables not decoded").find((cells) => textOf(cells[0]) === first.name);
    assert.ok(row, "the variable is listed");
    assert.ok(longValues(row[1]).some((d) => d.body === reason), "its whole reason can be read");
    const short = others[0];
    assert.ok(short && short.reason.length <= 120, "the other reason is short");
    // Under its "Not drawn" mark and plain reason (#2389), the reader's
    // words are drawn as before, the whole of them in the cell's tooltip.
    const shortAt = html.indexOf(`<div class="render-legend unreadable-reason">${escapeHtml(short.reason)}</div></td>`);
    assert.ok(shortAt >= 0, "the short reason is on the page");
    const td = html.lastIndexOf("<td", shortAt);
    assert.strictEqual(html.slice(td, html.indexOf(">", td) + 1), `<td title="${escapeHtml(short.reason)}">`,
      "and is drawn as before");
    assert.ok(html.slice(td, shortAt).includes('<span class="not-drawn" role="note" aria-label="Not drawn">Not drawn</span>'), "marked");
  });

  test("a long value is escaped, not markup, and needs no script to open", async () => {
    const hostile = "</summary></details><script>alert(1)</script><img src=x onerror=alert(2)> & \"'"
      .padEnd(400, "x");
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-long-"));
    const file = path.join(dir, "hostile.nc");
    fs.writeFileSync(file, classicNetcdf([["x", 2], ["y", 2]], [
      { name: "v", dims: ["y", "x"], attrs: { a: "1", b: "2", c: "3", note: hostile }, values: [1, 2, 3, 4] },
    ]));
    const p = await provider();
    const editor = await openEditor(p, file);
    try {
      // The file can be drawn, so its variables are in the list beside the
      // map, each attribute in the row's details (#1055).
      const html = editor.html();
      const at = html.indexOf(`<span class="inv-name">v</span>`);
      assert.ok(at >= 0, "v is in the list");
      const row = html.slice(at, html.indexOf("</li>", at));
      assert.ok(!/<script|<img/i.test(row), "the value is text, not markup");
      assert.ok(longValues(row).some((d) => d.body === hostile), "and reads back whole");
      // The only script on the page is the nonce'd one; the disclosure is
      // native, so no inline handler was added to make it work. The page's
      // data block beside it is JSON, which does not run (#1809).
      const page = html.replace(/<script type="application\/json" id="fieldglass-page-data">[^<]*<\/script>/, "");
      const scriptAt = page.indexOf("<script");
      const scriptEnd = page.indexOf("</script>", scriptAt);
      assert.ok(scriptAt >= 0 && scriptEnd > scriptAt, "the page has its script");
      assert.strictEqual(page.indexOf("<script", scriptEnd), -1, "and only the one");
      const outside = page.slice(0, scriptAt) + page.slice(scriptEnd + "</script>".length);
      const handlers = tagsAndText(outside).filter((part) => part.tag && /\son[a-z]+=/i.test(part.text));
      assert.deepStrictEqual(handlers, [], "no inline event handlers");
    } finally {
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
