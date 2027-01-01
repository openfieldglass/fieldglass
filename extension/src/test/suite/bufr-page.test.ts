// A BUFR file in the editor (#1998): its messages and subsets, a subset's
// report as a table, and an element drawn at the stations. Each test opens a
// committed fixture of `fieldglass-bufr` through VS Code's own Open With, so
// the page's real script runs against the real addon. A small driver
// written into the page reads it back and acts on it as a user would.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import { FieldglassEditorProvider } from "../../provider";
import { extensionPath, interceptHtml, type Msg, provider, waitUntil } from "./real-panel";
import { awayAndBackByCtrl1, inThemesRead, pageHasFocus, waitForRead } from "./themed-panel";

/** The two high-contrast themes, by name and the kind VS Code marks the
 *  page's body with. */
const HIGH_CONTRAST = [
  ["Default High Contrast", "vscode-high-contrast"],
  ["Default High Contrast Light", "vscode-high-contrast-light"],
] as const;

const FIXTURES = () => path.join(extensionPath(), "..", "crates", "fieldglass-bufr", "tests", "fixtures");

/** The page as the driver reads it back. */
interface BufrState {
  status: string;
  messages: string[];
  refusals: string[];
  subsets: number;
  current: string | null;
  reportHeading: string;
  reportStatus: string;
  rows: string[][];
  rowClasses: string[];
  elementOptions: string[];
  element: string;
  mapHidden: boolean;
  mapLabel: string | null;
  mapDescribedBy: string | null;
  summary: string;
  leftOut: string;
  readout: string;
  colorbar: [string, string] | null;
  hover: string | null;
  focused: string;
  canvas: [number, number];
  tabStops: Array<{ what: string; name: string }>;
  /** The theme the page is drawn in, as VS Code marks its body. */
  themeKind: string;
  /** Whether the page has the focus, `document.hasFocus()`. */
  docHasFocus: boolean;
  /** The focused element's ring: whether it matches `:focus-visible`, and
   *  its computed outline. `null` with the focus on the page (#2678). */
  focusRing: { focusVisible: boolean; outlineStyle: string; outlineWidth: string } | null;
  errors: string[];
}

/** The computed look of an element, as a `test:style` request reads it. */
interface Look {
  backgroundColor: string;
  color: string;
  borderTopColor: string;
  borderTopWidth: string;
  boxShadow: string;
  outlineStyle: string;
  outlineColor: string;
  outlineWidth: string;
  outlineOffset: string;
}

/** A client box's top and bottom. */
interface Span {
  top: number;
  bottom: number;
}

/** One stop of a `test:walk` (#2673): the stop, and where things are while
 *  it has the focus. */
interface BufrWalkStop {
  what: string;
  scrollY: number;
  box: Span;
  within: Span;
  /** How far the box walked in is scrolled down. */
  scrolled: number;
  map: Span;
  viewport: number;
  /** The body's bottom padding. */
  pad: number;
}

/** What the driver answers, by the `test:` message it was sent. */
const DRIVER = `
(function () {
  const acquire = window.acquireVsCodeApi;
  let api = null;
  window.acquireVsCodeApi = function () { if (!api) api = acquire(); return api; };
  const errors = [];
  window.addEventListener('error', (e) => errors.push(String(e.message)));
  const byId = (id) => document.getElementById(id);
  const text = (el) => (el ? (el.textContent || '').replace(/\\s+/g, ' ').trim() : '');
  const nameOf = (el) => {
    if (el.getAttribute('aria-label')) return el.getAttribute('aria-label');
    if (el.getAttribute('aria-labelledby')) return text(byId(el.getAttribute('aria-labelledby')));
    if (el.labels && el.labels.length) return text(el.labels[0]);
    return text(el);
  };
  const describe = (el) => {
    if (!el || el === document.body) return 'body';
    if (el.id) return '#' + el.id;
    if (el.tagName === 'TR') return 'row ' + Array.from(el.parentNode.rows).indexOf(el);
    if (el.classList.contains('subset')) return 'subset ' + el.dataset.message + '/' + el.dataset.subset;
    return el.tagName.toLowerCase();
  };
  const visible = (el) => el.offsetParent !== null || el === document.body;
  const state = () => {
    const tbody = byId('report-table').tBodies[0];
    const current = document.querySelector('button.subset[aria-current="true"]');
    const stops = Array.from(document.querySelectorAll('button, select, input, [tabindex="0"]'))
      .filter((el) => visible(el) && !el.disabled && el.tabIndex >= 0)
      .map((el) => ({ what: describe(el), name: nameOf(el) }));
    return {
      status: text(byId('status')),
      messages: Array.from(document.querySelectorAll('#messages summary')).map(text),
      refusals: Array.from(document.querySelectorAll('#messages .refusal')).map(text),
      subsets: document.querySelectorAll('button.subset').length,
      current: current ? current.getAttribute('aria-label') : null,
      reportHeading: text(byId('report-heading')),
      reportStatus: text(byId('report-status')),
      rows: Array.from(tbody.rows).map((r) => Array.from(r.cells).map(text)),
      rowClasses: Array.from(tbody.rows).map((r) => r.className),
      elementOptions: Array.from(byId('element').options).map((o) => o.value),
      element: byId('element').value,
      mapHidden: byId('map-section').hidden,
      mapLabel: byId('map').getAttribute('aria-label'),
      mapDescribedBy: byId('map').getAttribute('aria-describedby'),
      summary: text(byId('map-summary')),
      leftOut: text(byId('left-out')),
      readout: text(byId('point-readout')),
      colorbar: byId('colorbar').hidden ? null : [text(byId('colorbar-min')), text(byId('colorbar-max'))],
      hover: byId('hover').hidden ? null : text(byId('hover')),
      focused: describe(document.activeElement),
      canvas: [byId('map').width, byId('map').height],
      tabStops: stops,
      themeKind: document.body.dataset.vscodeThemeKind || '',
      docHasFocus: document.hasFocus(),
      focusRing: (() => {
        const el = document.activeElement;
        if (!el || el === document.body) return null;
        const cs = getComputedStyle(el);
        return { focusVisible: el.matches(':focus-visible'), outlineStyle: cs.outlineStyle, outlineWidth: cs.outlineWidth };
      })(),
      errors: errors.slice(),
    };
  };
  const at = (x, y) => {
    const c = byId('map');
    const r = c.getBoundingClientRect();
    return { clientX: r.left + (x / c.width) * r.width, clientY: r.top + (y / c.height) * r.height, bubbles: true };
  };
  window.addEventListener('message', (ev) => {
    const m = ev.data;
    if (!m || typeof m.type !== 'string' || m.type.indexOf('test:') !== 0) return;
    const reply = { type: 'test:state', tag: m.tag };
    try {
      if (m.type === 'test:click') document.querySelector(m.selector).click();
      if (m.type === 'test:select') {
        const s = byId(m.id);
        s.value = m.value;
        if (s.value !== m.value) throw new Error('no option ' + m.value + ' in #' + m.id);
        s.dispatchEvent(new Event('change', { bubbles: true }));
      }
      if (m.type === 'test:check') {
        byId(m.id).checked = m.checked;
        byId(m.id).dispatchEvent(new Event('change', { bubbles: true }));
      }
      if (m.type === 'test:focus') document.querySelector(m.selector).focus();
      // Focused as a click of the mouse leaves it: with no ring, where the
      // browser reads focusVisible (#2678).
      if (m.type === 'test:pointerFocus') { window.focus(); document.querySelector(m.selector).focus({ focusVisible: false }); }
      // The computed look of each selector's element, and of a probe given
      // each of m.vars, so the test holds no copy of the theme's colors.
      // With m.hover, as each element looks under the pointer: a test can't
      // move it, so every :hover rule is copied in place, just after the
      // original, for a class the element is given while it is read.
      if (m.type === 'test:style') {
        const added = [];
        if (m.hover) {
          for (const sheet of Array.from(document.styleSheets)) {
            for (let i = sheet.cssRules.length - 1; i >= 0; i--) {
              const rule = sheet.cssRules[i];
              if (!rule.selectorText || !rule.selectorText.includes(':hover')) continue;
              // A pseudo-element's rule (VS Code 1.85's scrollbar thumb)
              // can't take a class after it, and is no button's.
              try {
                sheet.insertRule(rule.cssText.split(':hover').join('.test-hover'), i + 1);
                added.push(sheet);
              } catch (e) { /* not a rule an element can match */ }
            }
          }
        }
        reply.looks = (m.selectors || []).map((sel) => {
          const el = document.querySelector(sel);
          if (!el) throw new Error('no ' + sel);
          if (m.hover) el.classList.add('test-hover');
          const cs = getComputedStyle(el);
          const look = { backgroundColor: cs.backgroundColor, color: cs.color, borderTopColor: cs.borderTopColor, borderTopWidth: cs.borderTopWidth,
            boxShadow: cs.boxShadow, outlineStyle: cs.outlineStyle, outlineColor: cs.outlineColor, outlineWidth: cs.outlineWidth, outlineOffset: cs.outlineOffset };
          el.classList.remove('test-hover');
          return look;
        });
        for (const sheet of added) {
          for (let i = sheet.cssRules.length - 1; i >= 0; i--) {
            if (sheet.cssRules[i].selectorText && sheet.cssRules[i].selectorText.includes('.test-hover')) { sheet.deleteRule(i); break; }
          }
        }
        const probe = document.createElement('span');
        document.body.appendChild(probe);
        reply.vars = (m.vars || []).map((v) => { probe.style.color = ''; probe.style.color = 'var(' + v + ')'; return getComputedStyle(probe).color; });
        probe.remove();
      }
      // The status line above the list written as the page writes it once
      // it knows more, such as for reports with no position (#2673).
      if (m.type === 'test:status') byId('status').textContent = m.text;
      // Each Tab stop inside m.within focused in turn, as Tab focuses it, and
      // where the page, the stop, its box and the map are then (#2673).
      if (m.type === 'test:walk') {
        const within = document.querySelector(m.within);
        if (!within) throw new Error('no ' + m.within);
        const box = (el) => { const r = el.getBoundingClientRect(); return { top: r.top, bottom: r.bottom }; };
        reply.walk = Array.from(within.querySelectorAll('button, select, input, summary, [tabindex="0"]'))
          .filter((el) => visible(el) && !el.disabled && el.tabIndex >= 0)
          .map((el) => {
            el.focus();
            return {
              what: describe(el), scrollY: window.scrollY, box: box(el), within: box(within), scrolled: within.scrollTop,
              map: box(byId('map')), viewport: window.innerHeight, pad: parseFloat(getComputedStyle(document.body).paddingBottom),
            };
          });
      }
      // A message as if posted from m.origin, or from the page's own origin
      // for null, as VS Code's webview host posts them.
      if (m.type === 'test:deliver') {
        window.dispatchEvent(new MessageEvent('message', { data: m.message, origin: m.origin === null ? window.origin : m.origin }));
      }
      if (m.type === 'test:key') {
        document.activeElement.dispatchEvent(new KeyboardEvent('keydown', { key: m.key, bubbles: true, cancelable: true }));
      }
      if (m.type === 'test:point') {
        byId('map').dispatchEvent(new MouseEvent('mousemove', at(m.x, m.y)));
        if (m.click) byId('map').dispatchEvent(new MouseEvent('click', at(m.x, m.y)));
      }
      if (m.type === 'test:pixel') {
        const d = byId('map').getContext('2d').getImageData(Math.round(m.x), Math.round(m.y), 1, 1).data;
        reply.pixel = [d[0], d[1], d[2], d[3]];
      }
      reply.state = state();
    } catch (e) {
      reply.error = String(e && e.message ? e.message : e);
    }
    api.postMessage(reply);
  });
})();
`;

/** An open BUFR page with the driver on it. */
interface BufrPage {
  /** What the provider posted to the page, oldest first. */
  sent: Msg[];
  /** Send the page a `test:` request and wait for its answer. */
  act(m: Record<string, unknown>): Promise<{ state: BufrState; pixel?: number[]; looks?: Look[]; vars?: string[]; walk?: BufrWalkStop[] }>;
  /** The page's state once it has handled everything posted so far. */
  read(): Promise<BufrState>;
  /** Wait for the provider's next reply of `type` from `from` on. */
  next(type: string, from: number): Promise<Msg>;
  /** Wait for the provider's answer to the page's last request of `type`
   *  made after its `from`th message: the reply of that type with the
   *  request's `seq`. The page drops a reply to any request before it. */
  answer(type: string, from?: number): Promise<Msg>;
  /** How many messages the page has posted so far. */
  receivedCount(): number;
  /** Count the calls the page's file handle takes to `method` from now. */
  count(method: string): () => number;
  close(): Promise<void>;
}

/** Write `bytes` as `name` in a fresh folder and open it as VS Code opens a
 *  file the user picked Fieldglass for, with the driver on its page. */
async function openBufr(name: string, bytes: Uint8Array): Promise<BufrPage> {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-1998-"));
  const file = path.join(dir, name);
  fs.writeFileSync(file, bytes);
  const p = await provider();
  const received: Msg[] = [];
  const sent: Msg[] = [];
  let made: vscode.WebviewPanel | undefined;
  const origResolve = p.resolveCustomEditor;
  p.resolveCustomEditor = (document, panel) => {
    if (!made) {
      made = panel;
      interceptHtml(panel.webview, (html) => {
        // The page shown while the file's messages are read off the host's
        // thread (#1085), or when it can't be shown, has no script to drive.
        if (!/<script/.test(html)) return html;
        const nonce = /<script nonce="([^"]+)"/.exec(html);
        assert.ok(nonce, "the page's script carries a nonce");
        return html.replace("</head>", `<script nonce="${nonce[1]}">${DRIVER}</script>\n</head>`);
      });
      const post = panel.webview.postMessage.bind(panel.webview);
      panel.webview.postMessage = (m: Msg) => {
        sent.push(m);
        return post(m);
      };
      panel.webview.onDidReceiveMessage((m) => received.push(m));
    }
    return origResolve.call(p, document, panel);
  };
  try {
    await vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(file), FieldglassEditorProvider.viewType);
    await waitUntil(() => made, "the editor");
  } finally {
    p.resolveCustomEditor = origResolve;
  }
  const panel = made!;
  await waitUntil(() => (received.some((m) => m && m.type === "ready") ? true : undefined), "the page loaded", 30_000);
  let tag = 0;
  const act = async (m: Record<string, unknown>) => {
    const mine = ++tag;
    await panel.webview.postMessage({ ...m, tag: mine });
    const reply = await waitUntil(() => received.find((r) => r && r.type === "test:state" && r.tag === mine), `the page's answer ${mine}`);
    if (reply.error) throw new Error(`the page's answer ${mine} failed: ${reply.error}`);
    return {
      state: reply.state as BufrState,
      pixel: reply.pixel as number[] | undefined,
      looks: reply.looks as Look[] | undefined,
      vars: reply.vars as string[] | undefined,
      walk: reply.walk as BufrWalkStop[] | undefined,
    };
  };
  return {
    sent,
    receivedCount: () => received.length,
    count: (method) => {
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const handle = (p.bufrPages as any).open.get(panel).handle as Record<string, (...a: unknown[]) => unknown>;
      const real = handle[method].bind(handle);
      let calls = 0;
      handle[method] = (...a: unknown[]) => {
        calls++;
        return real(...a);
      };
      return () => calls;
    },
    act,
    read: async () => (await act({ type: "test:read" })).state,
    next: (type, from) =>
      waitUntil(() => sent.slice(from).find((m) => m && m.type === type), `the provider's ${type}`, 30_000),
    answer: async (type, from = 0) => {
      // The page's own request, as the provider received it: a page that
      // has just loaded may not have posted it yet. The reply to it is the
      // provider's of the same type, with the request's `seq`.
      const asked = () => received.slice(from).filter((m) => m && m.type === type).pop();
      await waitUntil(asked, `the page's ${type} request`, 30_000);
      const request = asked()!;
      const reply = (m: Msg) => m && m.type === (type === "draw" ? "drawn" : type) && m.seq === request.seq;
      return waitUntil(() => sent.find(reply), `the provider's answer to ${type} ${request.seq}`, 30_000);
    },
    close: async () => {
      await vscode.commands.executeCommand("workbench.action.closeAllEditors");
      fs.rmSync(dir, { recursive: true, force: true });
    },
  };
}

/** A fixture's bytes. */
function fixture(name: string): Buffer {
  const file = path.join(FIXTURES(), name);
  assert.ok(fs.existsSync(file), `fixture missing: ${file}`);
  return fs.readFileSync(file);
}

/** Draw `element` (`"12101:1"`) and wait until the page has shown it. */
async function draw(page: BufrPage, element: string): Promise<{ drawn: Msg; state: BufrState }> {
  const asked = page.receivedCount();
  await page.act({ type: "test:select", id: "element", value: element });
  // The page asks for its first draw as it loads, and that answer can come
  // after the pick: the page drops it, so take the answer to the pick's own
  // request, posted before the page answered the act (#2359).
  const drawn = await page.answer("draw", asked);
  assert.ok(!drawn.error, `drawn: ${drawn.error}`);
  return { drawn, state: await page.read() };
}

/** The table's row for `descriptor` (`"0 12 101"`), the first with it. */
function rowOf(state: BufrState, descriptor: string): string[] {
  const row = state.rows.find((r) => r[0] === descriptor);
  assert.ok(row, `the table has a ${descriptor} row: ${JSON.stringify(state.rows.slice(0, 5))}`);
  return row;
}

suite("A BUFR file in the editor (#1998)", function () {
  this.timeout(120_000);

  test("DWD SYNOP: the messages and subsets, a subset's values, temperature at the stations", async () => {
    // As committed: WMO bulletin headings, four of them NIL bulletins, come
    // before the first `BUFR` at byte 233 (#1998).
    const bytes = fixture("dwd_synop.bufr");
    assert.strictEqual(bytes.indexOf("BUFR"), 233);
    const page = await openBufr("dwd_synop.bufr", bytes);
    try {
      const report = await page.next("report", 0);
      assert.ok(report.report, `the first report: ${report.error}`);
      let s = await page.read();
      assert.strictEqual(s.messages.length, 7, s.messages.join(" | "));
      assert.match(s.messages[0], /^Message 0 · category 0, surface data, land · 1 subset/);
      assert.strictEqual(s.subsets, 1 + 1 + 3 + 3 + 3 + 4 + 1);
      assert.deepStrictEqual(s.refusals, []);
      assert.strictEqual(s.current, "Message 0, subset 0");
      // A subset's report: descriptor, name, value, unit.
      await page.act({ type: "test:click", selector: 'button.subset[data-message="1"][data-subset="0"]' });
      await page.next("report", page.sent.indexOf(report) + 1);
      s = await page.read();
      assert.strictEqual(s.reportHeading, "Report: message 1, subset 0");
      const t = rowOf(s, "0 12 101");
      assert.deepStrictEqual(t.slice(2, 4), ["279.55", "K"], t.join(" | "));
      assert.match(t[1], /temperature/i);

      // Temperature, 0 12 101 #1, is in two of the file's reports.
      const { drawn, state } = await draw(page, "12101:1");
      assert.strictEqual(drawn.x.length, 2);
      assert.match(state.summary, /^2 stations\. Minimum 275\.75 K at .*\(message 6, subset 0\)\. Maximum 279\.55 K at .*\(message 1, subset 0\)\.$/, state.summary);
      assert.strictEqual(state.mapLabel, `Map of ${drawn.name}, 0 12 101 #1`);
      assert.strictEqual(state.mapDescribedBy, "map-summary");
      assert.deepStrictEqual(state.colorbar, ["275.75 K", "279.55 K"]);
      assert.deepStrictEqual(state.canvas, [drawn.width, drawn.height]);
      // The station is painted in the color the addon gave it.
      const i = drawn.message.findIndex((m: number, k: number) => m === 1 && drawn.subset[k] === 0);
      const { pixel } = await page.act({ type: "test:pixel", x: drawn.x[i], y: drawn.y[i] });
      assert.deepStrictEqual(pixel, drawn.rgba.slice(i * 4, i * 4 + 4), "the dot's color");
      // Hovered, it names its message and subset and its value; clicked, it
      // opens that report.
      const hovered = (await page.act({ type: "test:point", x: drawn.x[i], y: drawn.y[i] })).state;
      assert.match(hovered.hover ?? "", /^Message 1, subset 0: 279\.55 K at /, String(hovered.hover));
      const j = 1 - i;
      const from = page.sent.length;
      await page.act({ type: "test:point", x: drawn.x[j], y: drawn.y[j], click: true });
      await page.next("report", from);
      s = await page.read();
      assert.strictEqual(s.reportHeading, "Report: message 6, subset 0");
      assert.strictEqual(s.current, "Message 6, subset 0");
      assert.deepStrictEqual(s.errors, []);
    } finally {
      await page.close();
    }
  });

  test("compressed SYNOP: every subset is a station, colored over their range", async () => {
    const page = await openBufr("synop_compressed.bufr", fixture("synop_compressed.bufr"));
    try {
      // The table below is the report the page asks for as it loads.
      await page.answer("report");
      const { drawn, state } = await draw(page, "12101:1");
      assert.strictEqual(drawn.x.length, 13);
      assert.ok(drawn.x.every((x: number | null) => x != null && Number.isFinite(x)), "every station on the map");
      assert.match(state.summary, /^13 stations\. Minimum 269\.85 K .* Maximum 282\.65 K /, state.summary);
      assert.deepStrictEqual(state.colorbar, ["269.85 K", "282.65 K"]);
      assert.strictEqual(state.leftOut, "");
      // The table shows a code figure's meaning from the bundled tables.
      const station = state.rows.find((r) => r[0] === "0 02 001");
      assert.ok(station, "the station type row");
      assert.notStrictEqual(station[4], "", "a code figure has its meaning");
    } finally {
      await page.close();
    }
  });

  test("TEMP: a sounding's replication shows as nested rows; one station is drawn", async () => {
    const page = await openBufr("dwd_temp.bufr", fixture("dwd_temp.bufr"));
    try {
      await page.next("report", 0);
      const s = await page.read();
      assert.ok(s.rowClasses.includes("replication"), "a replication row");
      assert.ok(s.rowClasses.includes("repetition"), "its repetitions");
      const rep = s.rows[s.rowClasses.indexOf("replication")];
      assert.match(rep[1], /^Replication, \d+ times? \(/, rep[1]);
      // 0 08 042 is a flag table; a 0 is every flag clear, not a figure the
      // table leaves out (#2677).
      const clear = s.rows.filter((r) => r[0] === "0 08 042" && r[2] === "0");
      assert.ok(clear.length > 0, "a 0 08 042 of 0");
      assert.deepStrictEqual([...new Set(clear.map((r) => r[4]))], ["(no flag set)"]);
      assert.ok(!s.rows.some((r) => /flag table/i.test(r[3]) && r[4] === "(not in the table)"), "no flag figure reads as unlisted");
      const { drawn, state } = await draw(page, "12101:1");
      assert.match(state.summary, /^1 station\. Its one station with a value is 203\.85 K, at /, state.summary);
      // One station, Idar-Oberstein: the map reaches far enough around it
      // that the coastlines are drawn (#2677).
      const coast = drawn.overlays.find((o: { layer: string }) => o.layer === "coastlines");
      assert.ok(coast && coast.segLengths.length > 0, `coastlines drawn around one station: ${JSON.stringify(drawn.overlays.map((o: { layer: string; segLengths: number[] }) => [o.layer, o.segLengths.length]))}`);
    } finally {
      await page.close();
    }
  });

  test("TC tracks: the first position, reports with none counted, and a Common Code figure", async () => {
    const page = await openBufr("ecmwf_tc_tracks.bufr", fixture("ecmwf_tc_tracks.bufr"));
    try {
      await page.next("report", 0);
      let s = await page.read();
      assert.strictEqual(s.messages.length, 11);
      // The WMO Common Code tables aren't bundled: the figure is shown, and
      // says so, rather than an empty cell.
      const common = s.rows.find((r) => /Common Code table/.test(r[3]));
      assert.ok(common, "a Common Code table row");
      assert.strictEqual(common[4], "(no table bundled)");
      const { drawn, state } = await draw(page, "10051:1");
      assert.strictEqual(drawn.x.length, 2);
      assert.strictEqual(drawn.positionless, 9);
      assert.strictEqual(state.leftOut, "9 reports with this element have no position, so they aren't drawn.");
      assert.match(state.summary, /^2 stations\./, state.summary);
      s = state;
      assert.deepStrictEqual(s.errors, []);
    } finally {
      await page.close();
    }
  });

  test("a truncated file lists its damaged message with the reason", async () => {
    const page = await openBufr("cut.bufr", fixture("dwd_temp.bufr").subarray(0, 1000));
    try {
      const s = await page.read();
      assert.strictEqual(s.messages.length, 1);
      assert.strictEqual(s.refusals.length >= 1, true, JSON.stringify(s));
      // One plain sentence naming the damage, without the reader's
      // "parse error:" prefix (#2389).
      assert.match(s.refusals[0], /^This message is damaged: section 0 says it is 4525 bytes long, but only \d+ bytes of it are in the file\.$/, s.refusals[0]);
      assert.strictEqual(s.subsets, 0);
      assert.strictEqual(s.reportStatus, "No message in this file can be read.");
      // The heading says what the list and table say (#2677).
      assert.strictEqual(s.status, "No message in this file can be read, so there is no map.");
    } finally {
      await page.close();
    }
  });

  test("a file whose listing fails says why, and the heading keeps it (#2677)", async () => {
    // The addon opens nothing: the page is written with the listing's error.
    const p = await provider();
    const real = p.loadReader;
    p.loadReader = () => {
      const native = real();
      if (!native) return native;
      return new Proxy(native, {
        get(target, name, receiver) {
          if (name === "open") {
            return () => {
              throw new Error("the stand-in refuses this file");
            };
          }
          return Reflect.get(target, name, receiver);
        },
      });
    };
    let page: BufrPage;
    try {
      page = await openBufr("refused.bufr", fixture("dwd_temp.bufr"));
    } finally {
      p.loadReader = real;
    }
    try {
      const s = await page.read();
      assert.match(s.status, /^This file can't be read: .*the stand-in refuses this file/, s.status);
      assert.strictEqual(s.mapHidden, true);
      assert.deepStrictEqual(s.messages, []);
      assert.deepStrictEqual(s.errors, []);
    } finally {
      await page.close();
    }
  });

  test("EUMETSAT altimetry under local tables: the heading agrees that no report can be read (#2677)", async () => {
    const file = path.join(extensionPath(), "..", "crates", "fieldglass", "tests", "fixtures", "srals3_eumetsat.bufr");
    const page = await openBufr("srals3_eumetsat.bufr", fs.readFileSync(file));
    try {
      const s = await page.read();
      assert.strictEqual(s.messages.length, 1, s.messages.join(" | "));
      assert.strictEqual(s.refusals.length >= 1, true, JSON.stringify(s.refusals));
      assert.strictEqual(s.subsets, 0);
      assert.strictEqual(s.reportStatus, "No message in this file can be read.");
      assert.strictEqual(s.status, "No message in this file can be read, so there is no map.");
      assert.strictEqual(s.mapHidden, true);
      assert.deepStrictEqual(s.errors, []);
    } finally {
      await page.close();
    }
  });

  test("an element is read once: another projection or layer draws it again from the host's copy", async () => {
    const page = await openBufr("synop_compressed.bufr", fixture("synop_compressed.bufr"));
    try {
      await page.next("drawn", 0);
      const reads = page.count("pointsAsync");
      const { drawn: first } = await draw(page, "12101:1");
      let from = page.sent.length;
      await page.act({ type: "test:check", id: "layer-graticule", checked: true });
      const again = await page.next("drawn", from);
      from = page.sent.length;
      await page.act({ type: "test:select", id: "projection", value: "orthographic" });
      const globe = await page.next("drawn", from);
      assert.strictEqual(reads(), 1, "0 12 101 #1 is read once for three drawings");
      assert.deepStrictEqual(again.values, first.values);
      assert.ok(globe.x.some((x: number | null) => x != null), "drawn on the globe");
    } finally {
      await page.close();
    }
  });

  test("a file of many messages lists them a page at a time, and a station on another page turns to it", async () => {
    const one = fixture("synop_compressed.bufr");
    const page = await openBufr("many.bufr", Buffer.concat(Array.from({ length: 300 }, () => one)));
    try {
      const drawn = await page.next("drawn", 0);
      let s = await page.read();
      assert.strictEqual(s.messages.length, 200, "the first 200 messages");
      assert.match(s.messages[0], /^Message 0 /);
      assert.strictEqual(s.subsets, 13, "only the open message's subsets are written");
      assert.ok(s.tabStops.some((t) => t.name === "Next messages"), "a named pager");
      // The 300 copies are the same stations; the last drawn, message 299's,
      // is the one under the pointer.
      // The page's first report, asked as it loaded, may still be on its
      // way: take the answer to the click's (#2359).
      const asked = page.receivedCount();
      await page.act({ type: "test:point", x: drawn.x[0], y: drawn.y[0], click: true });
      await page.answer("report", asked);
      s = await page.read();
      assert.strictEqual(s.reportHeading, "Report: message 299, subset 0");
      assert.match(s.messages[0], /^Message 200 /, "the list turned to the page holding it");
      assert.strictEqual(s.messages.length, 100);
      assert.strictEqual(s.current, "Message 299, subset 0");
      await page.act({ type: "test:click", selector: 'button.pager[aria-label="Previous messages"]' });
      s = await page.read();
      assert.match(s.messages[0], /^Message 0 /);
    } finally {
      await page.close();
    }
  });

  test("a reply to an earlier load of the page is not taken for this one's (#1085)", async () => {
    // A webview reloaded runs its script afresh. Each load numbers its
    // requests from its own start, so a late reply to the load before can't
    // match a request of this one.
    const bytes = fixture("synop_compressed.bufr");
    const before = await openBufr("synop_compressed.bufr", bytes);
    let earlier: Msg;
    try {
      earlier = await before.next("report", 0);
    } finally {
      await before.close();
    }
    const page = await openBufr("synop_compressed.bufr", bytes);
    try {
      const report = await page.next("report", 0);
      assert.notStrictEqual(report.seq, earlier.seq, "each load numbers its requests afresh");
      const stale = { type: "report", seq: earlier.seq, message: 0, subset: 0, error: "from the load before" };
      const s = (await page.act({ type: "test:deliver", origin: null, message: stale })).state;
      assert.ok(!s.reportStatus.includes("from the load before"), s.reportStatus);
      assert.ok(s.rows.length > 0, "this load's report is still shown");
    } finally {
      await page.close();
    }
  });

  test("a message from another origin is ignored", async () => {
    const page = await openBufr("synop_compressed.bufr", fixture("synop_compressed.bufr"));
    try {
      const report = await page.next("report", 0);
      const forged = { type: "report", seq: report.seq, message: 0, subset: 0, error: "forged" };
      let s = (await page.act({ type: "test:deliver", origin: "https://example.com", message: forged })).state;
      assert.ok(!s.reportStatus.includes("forged"), s.reportStatus);
      assert.ok(s.rows.length > 0, "the report's table is still there");
      // The same message from the page's own origin is heard: the channel
      // the check guards is the one the host uses.
      s = (await page.act({ type: "test:deliver", origin: null, message: forged })).state;
      assert.strictEqual(s.reportStatus, "This report can't be read: forged");
    } finally {
      await page.close();
    }
  });

  test("the keyboard: named Tab stops, the subset list and the table's rows by arrow keys", async () => {
    const page = await openBufr("synop_compressed.bufr", fixture("synop_compressed.bufr"));
    try {
      await page.next("report", 0);
      await page.next("drawn", 0);
      let s = await page.read();
      // Every control is a Tab stop with a name.
      for (const stop of s.tabStops) assert.ok(stop.name.trim(), `${stop.what} has a name`);
      const stops = s.tabStops.map((t) => t.what);
      for (const id of ["#element", "#projection", "#colormap", "#layer-coastlines", "#layer-borders", "#layer-graticule", "#report-scroll", "subset 0/0"]) {
        assert.ok(stops.includes(id), `${id} is a Tab stop: ${stops.join(", ")}`);
      }
      // The map has its text summary, in the field summary's voice.
      assert.match(s.summary, /^13 stations\. Minimum /);
      // The subset list walks by arrow keys, and a subset opens by its button.
      await page.act({ type: "test:focus", selector: 'button.subset[data-subset="0"]' });
      s = (await page.act({ type: "test:key", key: "ArrowDown" })).state;
      assert.strictEqual(s.focused, "subset 0/1");
      s = (await page.act({ type: "test:key", key: "End" })).state;
      assert.strictEqual(s.focused, "subset 0/12");
      const from = page.sent.length;
      await page.act({ type: "test:click", selector: 'button.subset[data-subset="12"]' });
      await page.next("report", from);
      s = await page.read();
      assert.strictEqual(s.reportHeading, "Report: message 0, subset 12");
      // The table's rows are reached from its box by the arrow keys.
      await page.act({ type: "test:focus", selector: "#report-scroll" });
      s = (await page.act({ type: "test:key", key: "ArrowDown" })).state;
      assert.strictEqual(s.focused, "row 0");
      s = (await page.act({ type: "test:key", key: "ArrowDown" })).state;
      assert.strictEqual(s.focused, "row 1");
      s = (await page.act({ type: "test:key", key: "End" })).state;
      assert.strictEqual(s.focused, `row ${s.rows.length - 1}`);
    } finally {
      await page.close();
    }
  });

  test("high contrast: the subset shown is marked with the theme's contrast line (#2678)", async () => {
    const page = await openBufr("synop_compressed.bufr", fixture("synop_compressed.bufr"));
    try {
      await page.next("report", 0);
      const shownSel = 'button.subset[data-subset="0"]';
      const otherSel = 'button.subset[data-subset="1"]';
      assert.strictEqual((await page.read()).current, "Message 0, subset 0");
      await inThemesRead(() => page.read(), () => {}, HIGH_CONTRAST, async (_state, theme) => {
        const { looks, vars } = await page.act({ type: "test:style", selectors: [shownSel, otherSel], vars: ["--vscode-contrastActiveBorder"] });
        const [shown, other] = looks!;
        const [active] = vars!;
        const at = `in ${theme}: shown ${JSON.stringify(shown)}, other ${JSON.stringify(other)}`;
        // The line is the theme's own contrast color, on the shown subset alone.
        assert.strictEqual(shown.borderTopColor, active, `the shown subset's border is the contrast active border ${at}`);
        assert.notStrictEqual(other.borderTopColor, shown.borderTopColor, `another subset's border is not ${at}`);
        // Doubled inside the border, so the mark is 2px and needs no outline,
        // which the focus ring keeps.
        assert.match(shown.boxShadow, /inset/, `the line is doubled inside the border ${at}`);
        assert.strictEqual(other.boxShadow, "none", `another subset has no second line ${at}`);
        assert.strictEqual(shown.outlineStyle, "none", `the mark is not an outline ${at}`);
        // Under the pointer, the shown subset takes the theme's dashed line,
        // clear of the 2px mark (border and inset line), so it shows.
        const [hovered] = (await page.act({ type: "test:style", selectors: [shownSel], hover: true })).looks!;
        const where = `in ${theme}: hovered ${JSON.stringify(hovered)}`;
        assert.strictEqual(hovered.outlineStyle, "dashed", `the hovered shown subset has the dashed line ${where}`);
        assert.notStrictEqual(hovered.outlineStyle, shown.outlineStyle, `which it has not unhovered ${where}`);
        const offset = Number.parseFloat(hovered.outlineOffset);
        const width = Number.parseFloat(hovered.outlineWidth);
        assert.ok(offset >= 0 || offset + width <= -2, `the line is not drawn on the mark ${where}`);
      });
    } finally {
      await page.close();
    }
  });

  test("Ctrl+1 gives the subset shown the focus back with its ring (#2678)", async () => {
    const page = await openBufr("synop_compressed.bufr", fixture("synop_compressed.bufr"));
    try {
      await page.next("report", 0);
      const subset = 'button.subset[data-subset="3"]';
      const from = page.sent.length;
      await page.act({ type: "test:click", selector: subset });
      await page.next("report", from);
      const has = async () => (await page.read()).docHasFocus;
      await pageHasFocus(has, () => void vscode.commands.executeCommand("workbench.action.focusActiveEditorGroup"), "the BUFR page");
      let s = (await page.act({ type: "test:pointerFocus", selector: subset })).state;
      assert.strictEqual(s.focused, "subset 0/3");
      assert.strictEqual(s.current, "Message 0, subset 3");
      await awayAndBackByCtrl1(has, "the BUFR page");
      s = await waitForRead(() => page.read(), (x) => x.focused === "subset 0/3", "the focus back on subset 3");
      const ring = s.focusRing;
      assert.ok(ring && ring.focusVisible, `the subset's focus is keyboard-visible: ${JSON.stringify(ring)}`);
      assert.notStrictEqual(ring.outlineStyle, "none", `its ring is drawn: ${JSON.stringify(ring)}`);
      assert.notStrictEqual(ring.outlineWidth, "0px", `its ring has a width: ${JSON.stringify(ring)}`);
    } finally {
      await page.close();
    }
  });

  test("Tab through the message list in a short editor scrolls only the list (#2673)", async () => {
    const page = await openBufr("synop_compressed.bufr", fixture("synop_compressed.bufr"));
    try {
      await page.next("report", 0);
      await page.next("drawn", 0);
      // The editor's group a short strip at the top of the window.
      await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 1, groups: [{ size: 0.3 }, { size: 0.7 }] });
      await new Promise((r) => setTimeout(r, 1000));
      await assertListWalk(page, "the list");
      // A status line written above the list later starts it lower.
      await page.act({ type: "test:status", text: "These reports carry no position, so there is no map; their reports are listed. ".repeat(3) });
      await new Promise((r) => setTimeout(r, 300));
      await assertListWalk(page, "the list under a longer status line");
    } finally {
      await vscode.commands.executeCommand("vscode.setEditorLayout", { orientation: 0, groups: [{}] });
      await page.close();
    }
  });
});

/** Walk the message list's Tab stops and fail if the page scrolled, the map
 *  moved, or a stop is outside the list's box on screen; and unless the
 *  list is held to the window, no shorter, and scrolled to reach its stops. */
async function assertListWalk(page: BufrPage, what: string): Promise<void> {
  const walk = (await page.act({ type: "test:walk", within: "#messages" })).walk!;
  assert.ok(walk.length > 5, `${what}: the walk reached the list's stops: ${walk.length}`);
  const first = walk[0];
  assert.strictEqual(first.scrollY, 0, `${what}: the page is at its top`);
  for (const stop of walk) {
    const at = `${what}: Tab to ${stop.what}`;
    assert.strictEqual(stop.scrollY, first.scrollY, `${at} scrolled the page`);
    assert.ok(Math.abs(stop.map.top - first.map.top) < 0.5, `${at} moved the map from ${first.map.top} to ${stop.map.top}`);
    assert.ok(stop.within.top >= -0.5 && stop.within.bottom <= stop.viewport + 0.5,
      `${at}: the list [${stop.within.top}, ${stop.within.bottom}] runs out of the window [0, ${stop.viewport}]`);
    assert.ok(stop.box.top >= stop.within.top - 0.5 && stop.box.bottom <= stop.within.bottom + 0.5,
      `${at}: [${stop.box.top}, ${stop.box.bottom}] is outside the list [${stop.within.top}, ${stop.within.bottom}]`);
  }
  assert.ok(Math.max(...walk.map((s) => s.scrolled)) > 0, `${what}: the list scrolled to reach its stops, so it is shorter than they are`);
  // And no shorter than it need be: down to the body's padding.
  assert.ok(Math.abs(first.within.bottom - (first.viewport - first.pad)) <= 1.5,
    `${what}: the list's bottom ${first.within.bottom} is not at the window's ${first.viewport} less the body's padding ${first.pad}`);
}
