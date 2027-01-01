// What a page draws in the current theme (#1056): computed styles of the
// controls named, beside the theme variables they should take (resolved on
// the page itself, so a test holds no copy of any theme's colors), the
// codicon font and whether it loaded, every CSP violation the page reported,
// and any color written into its CSS by hand.
//
// The page-side half is script text: the render panel's driver runs it
// (`real-panel.ts`), and so does the small driver below, which the file page
// gets instead, as that page has none of the render panel's controls.

/** One element to read: `props` of its computed style, or of its
 *  `pseudo`-element's. */
export interface ThemeRead {
  name: string;
  selector: string;
  pseudo?: string;
  props: string[];
}

export interface ThemeSpec {
  read?: ThemeRead[];
  /** CSS values to resolve on the page, by name: `[property, value]`. */
  want?: Record<string, [string, string]>;
  /** Custom properties of the root to report, by name (`--vscode-foreground`). */
  vars?: string[];
  /** Focus this element first, as the Tab key would. */
  focus?: string;
  /** Focus this element first as a click of the mouse leaves it: with no
   *  ring, where the browser reads `focusVisible` (#2678). */
  pointerFocus?: string;
  /** Read the most opaque pixel of this canvas. */
  pixel?: string;
  /** Elements whose `value` to report, by id. */
  values?: string[];
  /** Report the hover rules that would outline this element were it under
   *  the pointer: a test can't move the pointer, so each rule's selector is
   *  matched with its `:hover` taken out. */
  hoverOutlines?: string;
  /** Walk the page's Tab order (#1059): every stop the Tab key reaches, in
   *  order, each focused as Tab focuses it. With `openAll`, every closed
   *  disclosure is opened first, so the controls inside are on the walk. */
  walk?: boolean;
  openAll?: boolean;
  /** On a walk, only the stops inside this element; the rest of the page
   *  is still read for `pointerOnly`. */
  within?: string;
  /** On a walk, where things are once each stop has the focus: the page's
   *  scroll, the stop's box, and these elements' boxes, by a name for each
   *  (#2673). */
  watch?: Record<string, string>;
  /** Set the page's width first, as a user narrowing the editor does, and
   *  wait two frames for the page to fit itself to it. */
  bodyWidth?: string;
  /** Take the focus off whatever has it, after `bodyWidth` is set. */
  blur?: boolean;
  /** Elements whose attributes and text to report, by a name for each. */
  dom?: Record<string, string>;
}

/** An element's attributes and text, as {@link ThemeSpec.dom} reads them. */
export interface DomRead {
  attrs: Record<string, string>;
  text: string;
}

/** One stop of the page's Tab order (#1059). */
export interface TabStop {
  /** The element, as `tag#id.class`. */
  at: string;
  /** Its accessible name, worked out as a screen reader would from its
   *  `aria-labelledby`, `aria-label`, label, text, `title` or placeholder;
   *  empty for none. */
  name: string;
  /** Whether focusing it put the focus there. */
  landed: boolean;
  /** Its computed outline while focused. */
  ring: { style: string; width: string; offset: string; color: string };
  /** With {@link ThemeSpec.watch}: the page's scroll and the boxes, read
   *  while it has the focus. */
  seen?: WalkSeen;
}

/** A client box, as `getBoundingClientRect` gives it. */
export interface WalkBox {
  top: number;
  bottom: number;
  left: number;
  right: number;
}

/** Where things are while a stop of a walk has the focus (#2673). */
export interface WalkSeen {
  /** `window.scrollY`, and the scroll of the root and the body, which are
   *  each a box the page could scroll in. */
  scrollY: number;
  rootScrollTop: number;
  bodyScrollTop: number;
  /** The stop's own box. */
  box: WalkBox;
  /** Each watched element's box, `null` when the page has none. */
  watched: Record<string, WalkBox | null>;
  /** How far each watched element is scrolled down, `null` for none. */
  scrolled: Record<string, number | null>;
}

export interface ThemeState {
  themeKind: string;
  bodyClasses: string[];
  /** The root's computed `color-scheme`. */
  colorScheme: string;
  /** Each read element's values, `null` when the page has no such element. */
  read: Record<string, Record<string, string> | null>;
  want: Record<string, string>;
  vars: Record<string, string>;
  /** The focused element, as `tag#id`. */
  focused: string | null;
  docHasFocus: boolean;
  /** The focused element's ring: whether it matches `:focus-visible`, and
   *  its computed outline. `null` with the focus on the page (#2678). */
  focusRing: { focusVisible: boolean; outlineStyle: string; outlineWidth: string } | null;
  codicons: {
    /** Whether the page loads no style sheet from a file, which would hold
     *  back its script until it loaded (codicons.ts). */
    sheet: boolean;
    /** The codicon font faces the page knows, and how many have loaded. */
    faces: number;
    loaded: number;
  };
  /** Every CSP violation the page reported, as `directive blocked-uri`. */
  cspViolations: string[];
  /** Declarations in the page's own `<style>` that write a color as a
   *  literal (`#rrggbb`, `rgb()`, `hsl()`), outside a mask, which draws
   *  nothing in its own color. */
  styleColors: string[];
  /** The canvas's most opaque pixel `[r, g, b, a]`, `null` for none. */
  pixel: number[] | null;
  /** Each asked-for element's value, `null` for no such element. */
  values: Record<string, string | null>;
  /** The selectors of the hover rules that would set the asked-for
   *  element's outline, `null` when none was asked for. */
  hoverOutlines: string[] | null;
  /** The Tab order, `null` when no walk was asked for. */
  walk: TabStop[] | null;
  /** On a walk: what is on screen with a pointer cursor and no stop for the
   *  keyboard, neither a stop nor inside one or a label, as `tag#id.class`;
   *  something only a mouse can use. */
  pointerOnly: string[] | null;
  /** On a walk: the page's resolved `--vscode-focusBorder`. */
  focusBorder: string | null;
  /** Each element asked for by `dom`, `null` where the page has none. */
  dom: Record<string, DomRead | null>;
}

/** The page-side probe: `themeProbe(spec)`, and the CSP violations it
 *  reports, collected from the moment this script runs. */
export const THEME_PROBE_SCRIPT = `
    const cspViolations = [];
    document.addEventListener('securitypolicyviolation', (e) => {
      cspViolations.push(e.violatedDirective + ' ' + e.blockedURI);
    });
    async function themeProbe(spec) {
      const probe = document.createElement('span');
      probe.style.display = 'none';
      document.body.appendChild(probe);
      const resolve = (prop, value) => {
        probe.style[prop] = '';
        probe.style[prop] = value;
        return getComputedStyle(probe)[prop];
      };
      if (spec.bodyWidth !== undefined) {
        document.body.style.width = spec.bodyWidth;
        await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
      }
      if (spec.blur && document.activeElement instanceof HTMLElement) document.activeElement.blur();
      if (spec.focus) {
        const el = document.querySelector(spec.focus);
        if (!el) throw new Error('no ' + spec.focus);
        window.focus();
        el.focus({ focusVisible: true });
      }
      if (spec.pointerFocus) {
        const el = document.querySelector(spec.pointerFocus);
        if (!el) throw new Error('no ' + spec.pointerFocus);
        window.focus();
        el.focus({ focusVisible: false });
      }
      const read = {};
      for (const r of spec.read || []) {
        const el = document.querySelector(r.selector);
        if (!el) { read[r.name] = null; continue; }
        const s = getComputedStyle(el, r.pseudo || null);
        const out = {};
        for (const p of r.props) out[p] = s[p];
        read[r.name] = out;
      }
      const want = {};
      for (const [name, pv] of Object.entries(spec.want || {})) want[name] = resolve(pv[0], pv[1]);
      probe.remove();
      const root = getComputedStyle(document.documentElement);
      const vars = {};
      for (const v of spec.vars || []) vars[v] = root.getPropertyValue(v).trim();
      // The codicon font loads when a glyph needs it; ask for one, so a font
      // the page could not load says so here rather than drawing nothing.
      try { await document.fonts.load('16px codicon', '\\ueab6'); } catch (e) { /* reported below */ }
      const faces = Array.from(document.fonts).filter((f) => f.family.replace(/["']/g, '') === 'codicon');
      // No stylesheet is loaded from outside the page: one in the head would
      // hold back the page's script (codicons.ts).
      const sheet = !Array.from(document.styleSheets).some((s) => s.href);
      const styleColors = [];
      for (const style of Array.from(document.querySelectorAll('style'))) {
        const text = style.textContent.replace(/\\/\\*[\\s\\S]*?\\*\\//g, '');
        for (const decl of text.split(/[;{}]/)) {
          const at = decl.indexOf(':');
          if (at < 0) continue;
          const prop = decl.slice(0, at).trim();
          if (/mask-image$/.test(prop)) continue;
          if (/#[0-9a-fA-F]{3,8}\\b|\\b(?:rgba?|hsla?)\\(/.test(decl.slice(at + 1))) styleColors.push(decl.trim());
        }
      }
      let pixel = null;
      if (spec.pixel) {
        const c = document.querySelector(spec.pixel);
        const ctx = c && c.width > 0 && c.height > 0 ? c.getContext('2d') : null;
        if (ctx) {
          const d = ctx.getImageData(0, 0, c.width, c.height).data;
          let best = -1;
          for (let i = 0; i < d.length; i += 4) if (d[i + 3] > (best < 0 ? 0 : d[best + 3])) best = i;
          if (best >= 0) pixel = [d[best], d[best + 1], d[best + 2], d[best + 3]];
        }
      }
      const values = {};
      for (const id of spec.values || []) {
        const el = document.getElementById(id);
        values[id] = el ? el.value : null;
      }
      let hoverOutlines = null;
      if (spec.hoverOutlines) {
        const el = document.querySelector(spec.hoverOutlines);
        if (!el) throw new Error('no ' + spec.hoverOutlines);
        hoverOutlines = [];
        const visit = (rules) => {
          for (const rule of Array.from(rules)) {
            if (rule.cssRules && !rule.selectorText) { visit(rule.cssRules); continue; }
            // The rule's text, not its outline-style: a shorthand holding a
            // var() leaves its longhands empty until it is applied.
            if (!rule.selectorText || !rule.style || !/(^|[;\\s])outline(-style)?\\s*:/.test(rule.style.cssText)) continue;
            for (const sel of rule.selectorText.split(',')) {
              if (!sel.includes(':hover')) continue;
              let hit = false;
              try { hit = el.matches(sel.replace(/:hover/g, '')); } catch (e) { hit = false; }
              if (hit) hoverOutlines.push(sel.trim());
            }
          }
        };
        for (const sheet of Array.from(document.styleSheets)) visit(sheet.cssRules);
      }
      let walk = null;
      let pointerOnly = null;
      let focusBorder = null;
      if (spec.walk) {
        if (spec.openAll) {
          for (const d of Array.from(document.querySelectorAll('details:not([open])'))) {
            if (d.getClientRects().length > 0) d.querySelector(':scope > summary').click();
          }
        }
        const p2 = document.createElement('span');
        p2.style.display = 'none';
        document.body.appendChild(p2);
        p2.style.color = 'var(--vscode-focusBorder)';
        focusBorder = getComputedStyle(p2).color;
        p2.remove();
        const describe = (el) => el.tagName.toLowerCase() + (el.id ? '#' + el.id : '')
          + Array.from(el.classList).map((c) => '.' + c).join('');
        const shown = (el) => el.getClientRects().length > 0 && getComputedStyle(el).visibility === 'visible';
        const all = Array.from(document.querySelectorAll(
          'a[href], button, input, select, textarea, summary, [tabindex], [contenteditable="true"]'));
        const stop = (el) => {
          if (el.disabled || el.tabIndex < 0 || el.closest('[inert]') || !shown(el)) return false;
          if (el.tagName === 'INPUT' && el.type === 'hidden') return false;
          // A summary is a stop only as its details' own.
          if (el.tagName === 'SUMMARY' && (!el.parentElement || el.parentElement.tagName !== 'DETAILS'
            || el.parentElement.querySelector(':scope > summary') !== el)) return false;
          // A radio group is one stop: its checked button, or its first.
          if (el.tagName === 'INPUT' && el.type === 'radio' && el.name) {
            const group = all.filter((o) => o.tagName === 'INPUT' && o.type === 'radio' && o.name === el.name && stop0(o));
            return (group.find((o) => o.checked) || group[0]) === el;
          }
          return true;
        };
        const stop0 = (el) => !el.disabled && el.tabIndex >= 0 && !el.closest('[inert]') && shown(el);
        const within = spec.within ? document.querySelector(spec.within) : null;
        if (spec.within && !within) throw new Error('no ' + spec.within);
        const stops = all.filter(stop);
        // Positive tabindex first, in its order; then the rest in the page's.
        const order = stops.map((el, k) => [el, k]).sort((x, y) => {
          const a = x[0].tabIndex > 0 ? x[0].tabIndex : Infinity;
          const b = y[0].tabIndex > 0 ? y[0].tabIndex : Infinity;
          return a === b ? x[1] - y[1] : a - b;
        }).map((x) => x[0]).filter((el) => !within || within.contains(el));
        const text = (node) => {
          if (node.nodeType === 3) return node.textContent;
          if (node.nodeType !== 1) return '';
          if (node.getAttribute('aria-hidden') === 'true') return '';
          if (/^(SELECT|INPUT|TEXTAREA|SCRIPT|STYLE)$/.test(node.tagName)) return '';
          if (node.hidden || getComputedStyle(node).display === 'none') return '';
          return Array.from(node.childNodes).map(text).join(' ');
        };
        const clean = (t) => (t || '').replace(/\\s+/g, ' ').trim();
        const nameOf = (el) => {
          const by = el.getAttribute('aria-labelledby');
          if (by) return clean(by.split(/\\s+/).map((id) => { const n = document.getElementById(id); return n ? n.textContent : ''; }).join(' '));
          if (el.getAttribute('aria-label')) return clean(el.getAttribute('aria-label'));
          if (el.labels && el.labels.length > 0) {
            const l = clean(Array.from(el.labels).map(text).join(' '));
            if (l) return l;
          }
          if (/^(BUTTON|SUMMARY|A)$/.test(el.tagName)) {
            const t = clean(text(el));
            if (t) return t;
          }
          return clean(el.getAttribute('title') || el.getAttribute('placeholder') || '');
        };
        walk = order.map((el) => {
          window.focus();
          el.focus({ focusVisible: true });
          const st = getComputedStyle(el);
          const at = {
            at: describe(el),
            name: nameOf(el),
            landed: document.activeElement === el,
            ring: { style: st.outlineStyle, width: st.outlineWidth, offset: st.outlineOffset, color: st.outlineColor },
          };
          if (spec.watch) {
            const boxOf = (e) => {
              const r = e.getBoundingClientRect();
              return { top: r.top, bottom: r.bottom, left: r.left, right: r.right };
            };
            const watched = {};
            const scrolled = {};
            for (const [name, sel] of Object.entries(spec.watch)) {
              const w = document.querySelector(sel);
              watched[name] = w ? boxOf(w) : null;
              scrolled[name] = w ? w.scrollTop : null;
            }
            at.seen = {
              scrollY: window.scrollY,
              rootScrollTop: document.documentElement.scrollTop,
              bodyScrollTop: document.body.scrollTop,
              box: boxOf(el),
              watched,
              scrolled,
            };
          }
          el.blur();
          return at;
        });
        pointerOnly = [];
        for (const el of Array.from(document.body.querySelectorAll('*'))) {
          if (!shown(el) || getComputedStyle(el).cursor !== 'pointer') continue;
          if (stops.includes(el) || el.closest('label')) continue;
          if (stops.some((s) => s.contains(el))) continue;
          // A control whose stop it is not (a radio not checked, a disabled
          // one): the keyboard reaches its group or nothing is to be done.
          if (/^(INPUT|SELECT|BUTTON|TEXTAREA|OPTION)$/.test(el.tagName)) continue;
          pointerOnly.push(describe(el));
        }
      }
      const dom = {};
      for (const [name, sel] of Object.entries(spec.dom || {})) {
        const el = document.querySelector(sel);
        if (!el) { dom[name] = null; continue; }
        const attrs = {};
        for (const at of Array.from(el.attributes)) attrs[at.name] = at.value;
        dom[name] = { attrs, text: (el.textContent || '').replace(/\\s+/g, ' ').trim() };
      }
      const a = document.activeElement;
      return {
        themeKind: document.body.getAttribute('data-vscode-theme-kind') || document.body.className,
        bodyClasses: Array.from(document.body.classList),
        colorScheme: root.colorScheme,
        read,
        want,
        vars,
        focused: a && a !== document.body ? a.tagName.toLowerCase() + (a.id ? '#' + a.id : '') : null,
        docHasFocus: document.hasFocus(),
        focusRing: a && a !== document.body
          ? { focusVisible: a.matches(':focus-visible'), outlineStyle: getComputedStyle(a).outlineStyle, outlineWidth: getComputedStyle(a).outlineWidth }
          : null,
        codicons: { sheet, faces: faces.length, loaded: faces.filter((f) => f.status === 'loaded').length },
        cspViolations: cspViolations.slice(),
        styleColors,
        pixel,
        values,
        hoverOutlines,
        walk,
        pointerOnly,
        focusBorder,
        dom,
      };
    }
`;

/** The answer to a `test:theme` message, for a driver whose VS Code API is
 *  `api`. */
export const THEME_PROBE_HANDLER = `
      if (m && m.type === 'test:theme') {
        themeProbe(m.spec || {}).then(
          (state) => api.postMessage({ type: 'test:theme', tag: m.tag, state }),
          (e) => api.postMessage({ type: 'test:theme', tag: m.tag, error: String((e && e.stack) || e) }),
        );
        return;
      }
`;

/** A driver for a page with nothing else to drive (the file page): it keeps
 *  the VS Code API the page acquires, and answers `test:theme`. */
export const THEME_ONLY_DRIVER = `
  (function () {
    const acquire = window.acquireVsCodeApi;
    let api = null;
    window.acquireVsCodeApi = function () {
      if (!api) api = acquire();
      return api;
    };
    ${THEME_PROBE_SCRIPT}
    window.addEventListener('message', (ev) => {
      const m = ev.data;
      if (!api) window.acquireVsCodeApi();
      ${THEME_PROBE_HANDLER}
    });
  })();
`;
