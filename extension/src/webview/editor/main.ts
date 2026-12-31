// The file page's script (#1809): the headers that stay at the top as the
// page scrolls, and the dormant P1 edit boxes. The page is the editor's only
// for a file with nothing to draw (#1055), so it has no Render buttons. Its
// buttons are Choose Grid File…, for an ICON field whose grid isn't open, and
// Open With…, for a file Fieldglass can't show (#1069). It is
// bundled into `out/webview/editor.js` (`npm run compile`), which the page
// written by `renderHtml` in provider.ts loads under its CSP nonce, and reads
// that page's own data from the page.
//
// It indexes the tables' columns by position, so eslint-plugin-security's
// object-injection rule is off for the file.
/* eslint-disable security/detect-object-injection */

import { keepFocusAcrossVisits } from "../focus-return";
import { readPageData } from "../page-data";
import { type EditorPageData, refreshedP1Value } from "./shared";

/** The API VS Code gives a webview's page. */
interface VsCodeApi {
  postMessage(message: unknown): void;
}
declare function acquireVsCodeApi(): VsCodeApi;

const DATA = readPageData<EditorPageData>();
const vscode = acquireVsCodeApi();
// Every message carries the page's number. A revert writes the page
// again, and what the old page sent names rows of the old file, so the
// provider drops it (#1217).
const PAGE = DATA.page;
function post(m: { type: string } & Record<string, unknown>) { vscode.postMessage(Object.assign({}, m, { page: PAGE })); }
const editable = DATA.editable;

// What stays at the top as the page scrolls: each table's column headers
// while that table passes under them (#1716).
//
// A table sits in a box that scrolls sideways, and position: sticky
// sticks to the nearest box that scrolls, so a header row inside it
// would still scroll away with the page. The headers that stay are a
// copy instead, fixed to the window outside that box. It follows the
// table: the same column widths, the same sideways scroll, and it
// slides up and away with the table's last row. Screen readers read
// the table's own headers, so the copy is hidden from them.
(function stickToTop() {
  const tables: { wrap: HTMLElement; table: HTMLTableElement & { tHead: HTMLTableSectionElement }; box: HTMLDivElement; copy: HTMLTableElement & { tHead: HTMLTableSectionElement } }[] = [];
  document.querySelectorAll<HTMLElement>('.table-scroll').forEach((wrap) => {
    const table = wrap.querySelector<HTMLTableElement>(':scope > table');
    if (!table || !table.tHead) return;
    const box = document.createElement('div');
    box.className = 'stuck-cols';
    box.setAttribute('aria-hidden', 'true');
    box.hidden = true;
    const copy = document.createElement('table') as HTMLTableElement & { tHead: HTMLTableSectionElement };
    copy.appendChild(table.tHead.cloneNode(true));
    box.appendChild(copy);
    document.body.appendChild(box);
    tables.push({ wrap, table: table as HTMLTableElement & { tHead: HTMLTableSectionElement }, box, copy });
  });
  if (tables.length === 0) return;

  function place() {
    // Where what stays at the top ends: the window's top.
    const line = 0;
    // Every measurement first, then every move, so a page of several
    // tables lays out once per scroll rather than once per table.
    const at = tables.map((t) => ({
      cols: t.table.tHead.getBoundingClientRect(),
      all: t.table.getBoundingClientRect(),
      wrap: t.wrap.getBoundingClientRect(),
      width: t.wrap.clientWidth,
      scrolled: t.wrap.scrollLeft,
    }));
    tables.forEach((t, k) => {
      const m = at[k];
      const under = m.cols.top < line && m.all.bottom > line;
      t.box.hidden = !under;
      if (!under) return;
      t.box.style.top = Math.min(line, m.all.bottom - m.cols.height) + 'px';
      t.box.style.left = m.wrap.left + 'px';
      t.box.style.width = m.width + 'px';
      t.copy.style.transform = 'translateX(' + (-m.scrolled) + 'px)';
    });
  }

  function size() {
    let tallest = 0;
    for (const t of tables) {
      const real = t.table.tHead.rows[0].cells;
      const mine = t.copy.tHead.rows[0].cells;
      t.copy.style.width = t.table.getBoundingClientRect().width + 'px';
      for (let k = 0; k < real.length && k < mine.length; k++) {
        mine[k].style.width = real[k].getBoundingClientRect().width + 'px';
      }
      tallest = Math.max(tallest, t.table.tHead.getBoundingClientRect().height);
    }
    // A control Tab moves to must not land under what stays at the
    // top (WCAG 2.4.11), so the page's scroll padding is its height:
    // the tallest header row. 4px more: the focus ring is a 2px
    // outline offset 1px (FOCUS_RING_CSS), so it reaches 3px above
    // the control, and without the extra its top line would be drawn
    // under the headers.
    const pad = tallest + 4;
    document.documentElement.style.scrollPaddingTop = pad + 'px';
    place();
  }

  size();
  window.addEventListener('scroll', place, { passive: true });
  for (const t of tables) t.wrap.addEventListener('scroll', place, { passive: true });
  if (typeof ResizeObserver === 'function') {
    const watch = new ResizeObserver(size);
    for (const t of tables) {
      watch.observe(t.wrap);
      watch.observe(t.table);
    }
  }
  window.addEventListener('resize', size);
  // The codicon font (#1056) arrives after the first layout. Its glyphs can
  // move the columns about while the table keeps its width, which the
  // observer above does not see, so the copy is sized again once it is in.
  if (document.fonts) document.fonts.ready.then(size);
})();

// A table too wide for the page scrolls sideways in its box (#1059).
// A pointer drags or wheels it; a keyboard scrolls only the box that
// has the focus, and a table of text has nothing in it to focus. So a
// box that overflows takes a place in the Tab order, as a region named
// for its heading, and gives it up when the page is wide enough again.
(function scrollByKeyboard() {
  const wraps = Array.from(document.querySelectorAll<HTMLElement>('.table-scroll'));
  if (wraps.length === 0) return;
  // The heading the table sits under: the nearest h2 before its box.
  function heading(wrap: HTMLElement): string {
    for (let at = wrap.previousElementSibling; at; at = at.previousElementSibling) {
      if (at.tagName === 'H2') return (at.textContent || '').trim();
    }
    return '';
  }
  function fit() {
    for (const wrap of wraps) {
      const wide = wrap.scrollWidth > wrap.clientWidth;
      if (wide === wrap.hasAttribute('tabindex')) continue;
      // A box holding the focus keeps its stop until the focus leaves,
      // so a widened editor does not drop the focus onto the page.
      if (!wide && document.activeElement === wrap) continue;
      if (wide) {
        wrap.tabIndex = 0;
        wrap.setAttribute('role', 'region');
        wrap.setAttribute('aria-label', (heading(wrap) || 'Table') + ', scrolls sideways');
      } else {
        wrap.removeAttribute('tabindex');
        wrap.removeAttribute('role');
        wrap.removeAttribute('aria-label');
      }
    }
  }
  fit();
  if (typeof ResizeObserver === 'function') {
    const watch = new ResizeObserver(fit);
    for (const wrap of wraps) watch.observe(wrap);
  }
  for (const wrap of wraps) wrap.addEventListener('blur', fit);
  window.addEventListener('resize', fit);
  if (document.fonts) document.fonts.ready.then(fit);
})();

function attach() {
  // An ICON field whose grid isn't open (#1987): the provider asks which
  // files hold it.
  document.querySelectorAll<HTMLButtonElement>('button.choose-grid').forEach((el) => {
    el.addEventListener('click', () => post({ type: 'chooseGridFile' }));
  });
  // A file Fieldglass can't show (#1069): the provider opens VS Code's
  // Reopen Editor With… on this editor.
  document.querySelectorAll<HTMLButtonElement>('button.open-with').forEach((el) => {
    el.addEventListener('click', () => post({ type: 'openWith' }));
  });
  if (editable) {
    // Forecast-period inputs send an edit on commit (Enter / blur).
    document.querySelectorAll<HTMLInputElement>('input.p1-input').forEach((el) => {
      el.addEventListener('change', () => {
        const idx = Number(el.getAttribute('data-message-index'));
        const v = Number(el.value);
        if (!Number.isFinite(v) || v < 0 || v > 255 || !Number.isInteger(v)) {
          return;
        }
        post({ type: 'edit-p1', messageIndex: idx, value: v });
      });
    });
  }
}

// A page hears messages only from VS Code's webview host, which posts them
// from the page's own origin. A message from any other origin is not the
// host's, so the page does nothing with it.
window.addEventListener('message', (event) => {
  if (event.origin !== window.origin) return;
  const msg = event.data;
  if (!msg || typeof msg.type !== 'string') return;
  // An answer to a request an earlier page sent (#1219): its row
  // numbers are the old file's.
  if (msg.page !== PAGE) return;
  if (editable && msg.type === 'update' && Array.isArray(msg.messages)) {
    for (const m of msg.messages) {
      const el = document.querySelector<HTMLInputElement>('input.p1-input[data-message-index="' + m.index + '"]');
      const p1 = refreshedP1Value(m);
      if (el && document.activeElement !== el && p1 != null) {
        el.value = p1;
      }
    }
  }
});

// Ctrl+1 and a click on the page's tab give the focus back to what had
// it, with its ring (#2678).
keepFocusAcrossVisits();
attach();
post({ type: 'ready' });
