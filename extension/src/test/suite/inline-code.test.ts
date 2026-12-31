// The addresses and file names quoted in the file page's note on an ICON grid
// sit inside its sentence (#2679).
//
// The page's one `code` rule was written for the header dump, which wants its
// hex and its text on lines of their own, and made every `code` a block: the
// note's two DWD addresses each took a line, leaving "and" and "." alone on
// theirs. The page is the one the editor writes, for the committed ICON-D2
// field opened on its own, measured in a real webview.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import type { FieldglassDocument } from "../../provider";
import { extensionPath, interceptHtml, provider, waitUntil } from "./real-panel";

const FIXTURES = path.join(extensionPath(), "..", "crates", "fieldglass-grib2", "tests", "fixtures");
const fixture = (name: string): Buffer => fs.readFileSync(path.join(FIXTURES, name));

interface Rect {
  left: number;
  right: number;
  top: number;
  bottom: number;
}

interface Code {
  display: string;
  font: string;
  text: string;
  /** One per line it takes. */
  rects: Rect[];
  /** The word or mark right after it, `null` where no text follows. */
  next: { text: string; rect: Rect } | null;
}

interface Read {
  theme: string;
  note: { right: number; scroll: number; width: number } | null;
  codes: Code[];
  dump: Array<{ display: string; top: number; bottom: number }>;
}

// Reports the page's `code` elements, at the body width asked for.
const READER = `
  const api = acquireVsCodeApi();
  const box = (r) => ({ left: r.left, right: r.right, top: r.top, bottom: r.bottom });
  window.addEventListener('message', (ev) => {
    const m = ev.data;
    if (!m || m.type !== 'test:code') return;
    document.body.style.boxSizing = 'border-box';
    document.body.style.width = m.width + 'px';
    const note = document.querySelector('.grid-needed');
    const codes = Array.from(document.querySelectorAll('.grid-needed code')).map((el) => {
      const after = el.nextSibling;
      const word = after && after.nodeType === 3 ? /\\S+/.exec(after.data) : null;
      let next = null;
      if (word) {
        const range = document.createRange();
        range.setStart(after, word.index);
        range.setEnd(after, word.index + word[0].length);
        next = { text: word[0], rect: box(range.getClientRects()[0]) };
      }
      const style = getComputedStyle(el);
      return {
        display: style.display,
        font: style.fontFamily,
        text: el.textContent,
        rects: Array.from(el.getClientRects()).map(box),
        next,
      };
    });
    api.postMessage({ type: 'test:code', tag: m.tag, read: {
      theme: document.body.getAttribute('data-vscode-theme-kind'),
      note: note && { right: note.getBoundingClientRect().right, scroll: note.scrollWidth, width: note.clientWidth },
      codes,
      dump: Array.from(document.querySelectorAll('.header-dump code')).map((el) => {
        const r = el.getBoundingClientRect();
        return { display: getComputedStyle(el).display, top: r.top, bottom: r.bottom };
      }),
    } });
  });
`;

interface Page {
  read(width: number, ok?: (r: Read) => boolean): Promise<Read>;
  close(): void;
}

/** `file` opened in the real editor, in a real webview with the reader on its
 *  page. */
async function open(file: string): Promise<Page> {
  const p = await provider();
  const doc = (await p.openCustomDocument(
    vscode.Uri.file(file),
    {} as vscode.CustomDocumentOpenContext,
    new vscode.CancellationTokenSource().token,
  )) as FieldglassDocument;
  const panel = vscode.window.createWebviewPanel("fieldglass.test2679", "inline code", vscode.ViewColumn.One, {
    enableScripts: true,
  });
  const replies: Array<{ tag: number; read: Read }> = [];
  panel.webview.onDidReceiveMessage((m) => {
    if (m && m.type === "test:code") replies.push(m);
  });
  interceptHtml(panel.webview, (html) => {
    const nonce = /<script nonce="([^"]+)"/.exec(html)?.[1];
    assert.ok(nonce, "the page has a nonce'd script");
    // The page's script asks for the VS Code API once; hand the reader the
    // same one.
    const memo = `<script nonce="${nonce}">(function(){const a=window.acquireVsCodeApi;let api;window.acquireVsCodeApi=()=>api||(api=a());})();</script>`;
    return html.replace("<head>", `<head>${memo}`).replace("</body>", `<script nonce="${nonce}">${READER}</script></body>`);
  });
  await p.resolveCustomEditor(doc, panel);
  let tag = 0;
  return {
    read: async (width, ok = () => true) => {
      const ask = () => void panel.webview.postMessage({ type: "test:code", tag: ++tag, width });
      ask();
      const again = setInterval(ask, 200);
      try {
        return await waitUntil(() => replies.map((r) => r.read).reverse().find(ok), "the page's code elements");
      } finally {
        clearInterval(again);
        replies.length = 0;
      }
    },
    close: () => panel.dispose(),
  };
}

/** Whether `a` and `b` are on one line. */
const sameLine = (a: Rect, b: Rect) => Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top) > 0;

/** Each quoted span is inline, and the word after it shares a line with its
 *  end, or with the start of the span that follows. */
function assertInSentence(read: Read, words: string[]): void {
  assert.deepStrictEqual(read.codes.map((c) => c.display), read.codes.map(() => "inline"));
  assert.deepStrictEqual(read.codes.map((c) => c.next?.text), words);
  read.codes.forEach((code, i) => {
    assert.ok(code.next);
    const near = [code.rects[code.rects.length - 1], read.codes[i + 1]?.rects[0]].filter(Boolean);
    assert.ok(
      near.some((r) => sameLine(r, code.next!.rect)),
      `"${code.next.text}" is on a line with what it follows: ${JSON.stringify({ near, word: code.next.rect })}`,
    );
  });
}

/** Nothing in the note runs past its box. */
function assertWithin(read: Read): void {
  assert.ok(read.note, "the page has the note");
  assert.ok(read.note.scroll <= read.note.width, `the note does not scroll sideways: ${JSON.stringify(read.note)}`);
  for (const code of read.codes) {
    for (const r of code.rects) assert.ok(r.right <= read.note.right + 0.5, `${code.text} stays in the note`);
  }
}

const THEMES: Array<[string, string]> = [
  ["Default Dark Modern", "vscode-dark"],
  ["Default High Contrast", "vscode-high-contrast"],
];

suite("Inline code on the file page stays in its sentence (#2679)", function () {
  this.timeout(90_000);
  const config = () => vscode.workspace.getConfiguration("workbench");
  let original: string | undefined;
  let dir: string;
  let page: Page | undefined;

  suiteSetup(() => {
    original = config().inspect<string>("colorTheme")?.globalValue;
  });
  suiteTeardown(async () => {
    await config().update("colorTheme", original, vscode.ConfigurationTarget.Global);
  });
  setup(async () => {
    // Nothing remembered from another test.
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    ((await provider()) as any)._gridStore?.clear();
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-2679-"));
  });
  teardown(() => {
    page?.close();
    page = undefined;
    fs.rmSync(dir, { recursive: true, force: true });
  });

  const write = (name: string, bytes: Buffer): string => {
    const file = path.join(dir, name);
    fs.writeFileSync(file, bytes);
    return file;
  };

  for (const [theme, kind] of THEMES) {
    test(`DWD's two addresses are inline, and wrap in a narrow page (${theme})`, async () => {
      await config().update("colorTheme", theme, vscode.ConfigurationTarget.Global);
      page = await open(write("t_2m.grib2", fixture("icon_d2_t_2m.grib2")));

      const wide = await page.read(900, (r) => r.theme === kind);
      assert.strictEqual(wide.codes.length, 2, "both addresses are quoted");
      assertInSentence(wide, ["and", "."]);
      assertWithin(wide);
      for (const code of wide.codes) assert.match(code.font, /mono|Courier|Consolas|Menlo/i);

      const narrow = await page.read(260, (r) => !!r.note && r.note.width < 260);
      assert.ok(narrow.codes.every((c) => c.rects.length > 1), "each address takes more than one line");
      assertWithin(narrow);
    });
  }

  test("long names of files that disagree wrap within the note", async () => {
    const lat = fixture("icon_d2_clat.grib2");
    // The same grid with every latitude a tenth of a degree further north.
    const other = Buffer.from(lat);
    let at = 16;
    while (other[at + 4] !== 5) at += other.readUInt32BE(at);
    other.writeFloatBE(other.readFloatBE(at + 11) + 0.1, at + 11);
    const long = (stem: string) => `${stem}_${"x".repeat(180)}.grib2`;
    write(long("clat_a"), lat);
    write(long("clat_b"), other);
    write("clon.grib2", fixture("icon_d2_clon.grib2"));
    page = await open(write("t_2m.grib2", fixture("icon_d2_t_2m.grib2")));

    const read = await page.read(400, (r) => !!r.note && r.note.width < 400);
    const names = read.codes.filter((c) => c.text.includes("xxx"));
    assert.strictEqual(names.length, 2, `both long names are quoted: ${read.codes.map((c) => c.text)}`);
    assert.ok(names.every((c) => c.display === "inline" && c.rects.length > 1), "each is inline and wraps");
    assertWithin(read);
  });

  test("the header dump keeps its hex and its text on lines of their own", async () => {
    page = await open(write("unknown.grib", Buffer.from("not a file of any format this reads ".repeat(4))));
    const read = await page.read(900);
    assert.deepStrictEqual(read.dump.map((c) => c.display), ["block", "block"]);
    assert.ok(read.dump[1].top >= read.dump[0].bottom, "the text is under the hex");
  });
});
