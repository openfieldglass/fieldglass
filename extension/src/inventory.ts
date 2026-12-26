// The file's contents, as the editor's sidebar lists them (#1055).
//
// The editor of a file Fieldglass can draw is one page: this list on the
// left, and the map of the field picked from it on the right. The list is
// laid out like xarray's HTML view of a dataset (Dimensions, Coordinates,
// Data variables, Attributes), and for GRIB it is the file's messages.
//
// Nothing here reads a file. The provider turns a handle's listing into an
// `Inventory` of plain rows, and this writes the HTML, so every value from
// the file passes through `escapeHtml` in one place.

import { counted } from "./counted";
import { CODICON_FONT_CSS, codiconContent } from "./codicons";
import { escapeHtml, FOCUS_RING_CSS } from "./html";
import { fallbackReason, issueUrl, NOT_DRAWN } from "./reasons";
import { steppedWidthCss } from "./stepped-width";
import { INVENTORY_HIDE_TITLE } from "./webview/render-panel/shared";

/** The most of one value the page holds, in UTF-16 code units (what
 *  `String.length` counts). Opening a long value shows this much and then a
 *  note of the full size (#1572). NetCDF-4 string attributes can total 16 MiB
 *  a file, and a 9 MiB value in the page made it slow to open and scroll.
 *  16 KiB is far above the 5,600-character `history` of the committed fixture
 *  (#1232) and above any real CF `history` or `comment`, so those still open
 *  whole, and a page full of values this size stays small. */
export const ATTR_FULL_LIMIT = 16_384;

/** `s` cut to at most `limit` UTF-16 code units, never between the two halves
 *  of a surrogate pair. Cut before escaping: a cut after it could land inside
 *  an entity such as `&amp;`. */
export function cutAtCharacter(s: string, limit: number): string {
  if (s.length <= limit) return s;
  let end = limit;
  const last = s.charCodeAt(end - 1);
  if (last >= 0xd800 && last <= 0xdbff) end -= 1; // a high half with its low half cut off
  return s.slice(0, end);
}

/** A byte count as a person reads it: `16.0 KiB`, `9.0 MiB`. */
export function formatByteSize(bytes: number): string {
  if (bytes < 1024) return counted(bytes, "byte");
  // Pick the unit after rounding, so 1,048,575 bytes reads 1.0 MiB, not 1024.0 KiB.
  const kib = (bytes / 1024).toFixed(1);
  if (Number(kib) < 1024) return `${kib} KiB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
}

/** What a row draws when it is picked: a GRIB message, or a NetCDF or Zarr
 *  variable, by the index the panel's requests name it with. */
export interface InventoryTarget {
  kind: "message" | "variable";
  index: number;
}

/** One message, variable or attribute in the list. */
export interface InventoryRow {
  /** What picking the row draws, or `null` for one that cannot be drawn,
   *  which says why in `reason` instead of offering a button. */
  target: InventoryTarget | null;
  /** The row's name: a message's number and short name, a variable's name. */
  name: string;
  /** What tells it from its neighbors: the level and time of a message, the
   *  dimensions and type of a variable, an attribute's value. */
  meta: string;
  /** For an attribute, its strings (#1733): a list of several, which the row
   *  shows one at a time in place of `meta`, their one-line form, or a
   *  `count` below 2, whose `meta` has its invisible characters drawn as a
   *  list's strings do. Absent for any row that is no attribute. */
  strings?: AttributeStrings;
  /** Why the row cannot be drawn, as one plain sentence (#2389); `null` for
   *  a row that can be, and for an attribute, which is not a field. An
   *  empty string for a row that says what it is by its place, as a
   *  coordinate under Coordinates does: it is marked, with no line. */
  reason: string | null;
  /** The reader's own words for why, in full, as Rust gave them: the first
   *  of the row's Details, where a keyboard reaches it (#2057), for a bug
   *  report. Absent for none. */
  fullReason?: string | null;
  /** The variable's type where its reason names only the kind of it
   *  (#2537), for the Details. */
  fullType?: string | null;
  /** The issue that tracks reading or drawing what stops the row, which its
   *  reason links (#2389). Absent for none. */
  issue?: number | null;
  /** Whether the row's reason offers Choose Grid File…, for a field whose
   *  grid positions are in files not open (#2389). */
  chooseGrid?: boolean;
  /** Everything else known of it, shown when its details are opened: every
   *  column of the old message table, a variable's attributes. A third item
   *  says the row is an attribute, with its strings, shown as `strings` is. */
  details: ReadonlyArray<readonly [label: string, value: string, strings?: AttributeStrings]>;
  /** A note under the details, such as the attributes the reader could not
   *  read (#1604); `null` for none. */
  note?: string | null;
  /** For a GRIB row of several messages (#2293), the group's place in the
   *  file's list of groups and the messages it holds. The row draws its
   *  first message (`target`), and is marked as drawn while any of them is. */
  group?: { ordinal: number; messages: readonly number[] };
}

/** One collapsible group of rows. */
export interface InventorySection {
  /** What the page saves of the section while it is closed. */
  id: "messages" | "dimensions" | "coordinates" | "variables" | "not-read" | "attributes";
  title: string;
  rows: InventoryRow[];
  /** A dimension list is a line of `name: length` items, not rows. */
  chips?: string[];
  /** A line under the section's rows. */
  note?: string | null;
}

/** The whole list: a line naming what the file is, then its sections. */
export interface Inventory {
  label: string;
  /** Why the listing is incomplete, when it is (an HDF5 file the reader could
   *  not resolve), `null` otherwise. */
  note: string | null;
  sections: InventorySection[];
}

/** A value past this many characters shows its first this many, and opens to
 *  the whole of it, as the old table's cells did (#1232). */
const PREVIEW_LIMIT = 120;

/** A value as the list shows it: whole when short, else a preview that opens
 *  to the value cut at {@link ATTR_FULL_LIMIT} with a note of its size. An
 *  attribute's text (`marks`) has its invisible characters drawn by
 *  {@link visibleTextHtml}, as a list's strings do, and a newline still
 *  breaks the line where the view wraps. */
function valueHtml(s: string, marks = false): string {
  const html = marks ? (t: string): string => visibleTextHtml(t, true) : escapeHtml;
  if (s.length <= PREVIEW_LIMIT) return html(s);
  const full = s.length <= ATTR_FULL_LIMIT
    ? html(s)
    : html(cutAtCharacter(s, ATTR_FULL_LIMIT))
      + `<span class="long-value-cut">… (${formatByteSize(Buffer.byteLength(s, "utf8"))} in all)</span>`;
  return `<details class="long-value"><summary>`
    + `<span class="long-value-preview">${html(cutAtCharacter(s, PREVIEW_LIMIT))}…</span></summary>`
    + `<div class="long-value-full">${full}</div></details>`;
}

/** The characters that would break a line, vanish or reorder the text around
 *  them, each with the mark drawn in its place and the name a screen reader
 *  and a hover give it (#1733). An ASCII control not named here is drawn as
 *  its Unicode control picture, and a C1 control as its code. */
const INVISIBLE = new Map<number, readonly [mark: string, name: string]>([
  [0x08, ["␈", "backspace"]],
  [0x09, ["→", "tab"]],
  [0x0a, ["⏎", "newline"]],
  [0x0b, ["␋", "vertical tab"]],
  [0x0c, ["␌", "form feed"]],
  [0x0d, ["␍", "carriage return"]],
  [0x1b, ["␛", "escape"]],
  [0x7f, ["␡", "delete"]],
  [0x85, ["NEL", "next line"]],
  [0x200b, ["ZWSP", "zero width space"]],
  [0x2028, ["LS", "line separator"]],
  [0x2029, ["PS", "paragraph separator"]],
  [0x202a, ["LRE", "left-to-right embedding"]],
  [0x202b, ["RLE", "right-to-left embedding"]],
  [0x202c, ["PDF", "pop directional formatting"]],
  [0x202d, ["LRO", "left-to-right override"]],
  [0x202e, ["RLO", "right-to-left override"]],
  [0x2066, ["LRI", "left-to-right isolate"]],
  [0x2067, ["RLI", "right-to-left isolate"]],
  [0x2068, ["FSI", "first strong isolate"]],
  [0x2069, ["PDI", "pop directional isolate"]],
  [0xfeff, ["BOM", "zero width no-break space"]],
]);

/** The mark and name for `code` when it is a character {@link INVISIBLE}
 *  names, another ASCII control or a C1 control; `undefined` for any other. */
function invisible(code: number): readonly [string, string] | undefined {
  const named = INVISIBLE.get(code);
  if (named) return named;
  const hex = `U+${code.toString(16).toUpperCase().padStart(4, "0")}`;
  if (code < 0x20) return [String.fromCharCode(0x2400 + code), `control character ${hex}`];
  if (code >= 0x80 && code <= 0x9f) return [hex, `control character ${hex}`];
  return undefined;
}

/** `s` as HTML, each character that would break a line, vanish or reorder
 *  the text drawn as a mark instead (#1733): a newline as `⏎`, a tab as `→`,
 *  another ASCII control as its Unicode control picture (`␀` to `␟`, `␡`),
 *  and a C1 control, a line or paragraph separator, a bidirectional
 *  embedding, override or isolate, a zero width space or a byte order mark as
 *  a short name in a box, such as `NEL`, `RLO` or `ZWSP`. The mark is set
 *  apart in color and names the character to a screen reader and on hover,
 *  so `line1⏎line2` reads as one string holding a newline.
 *
 *  The joiners (ZWJ, ZWNJ) and the direction marks (LRM, RLM, ALM) are left
 *  as they are: emoji, Persian and Indic spelling and right-to-left text need
 *  them to show as written.
 *
 *  With `breaks`, a newline also breaks the line after its mark, so a value
 *  of several lines, such as a `history`, shows one line each where the view
 *  wraps. A list's strings are drawn without it, one line each. */
export function visibleTextHtml(s: string, breaks = false): string {
  let out = "";
  let plain = "";
  for (const c of s) {
    const mark = invisible(c.codePointAt(0) ?? 0);
    if (!mark) {
      plain += c;
      continue;
    }
    out += escapeHtml(plain);
    plain = "";
    const boxed = mark[0].length > 1 ? " str-abbr" : "";
    out += `<span class="str-ctl${boxed}" role="img" aria-label="${mark[1]}" title="${mark[1]}">${mark[0]}</span>`;
    if (breaks && c === "\n") out += "\n";
  }
  return out + escapeHtml(plain);
}

/** An attribute's strings (#1733): when it holds two or more, the first of
 *  them, as many as the host sent, and how many there are in all. `count` is
 *  below 2 for any other attribute. */
export interface AttributeStrings {
  elements: readonly string[];
  count: number;
}

/** Whether `strings` is a list the page shows one string at a time. */
export function isStringList(strings: AttributeStrings | undefined): strings is AttributeStrings {
  return !!strings && strings.count > 1 && strings.elements.length > 0;
}

/** What each string of a list counts for against a limit besides its own
 *  characters: its box. So a list of empty strings is bounded too. */
const BOX_COST = 8;

/** The most strings of one list the page shows, opened. The Node addon sends
 *  no more than this (`MAX_ELEMENTS_SENT`). */
export const MAX_LIST_SHOWN = 512;

/** A list of strings as the metadata pages show it (#1733): each string in a
 *  box of its own, with no quotes or escapes, its invisible characters drawn
 *  by {@link visibleTextHtml}, and an empty one labeled `empty`. A comma or a
 *  quote inside a string is plainly part of it, where the one-line form
 *  (`"a, b", "c"`, as `ncdump` prints it) needs quotes and escapes to say so.
 *
 *  Each string counts for its characters and {@link BOX_COST} more. As a long
 *  value is, a long list is a preview of the strings that fit in
 *  {@link PREVIEW_LIMIT}, the last cut where the limit falls, and the count
 *  of the rest. It opens to the strings that fit in {@link ATTR_FULL_LIMIT},
 *  at most {@link MAX_LIST_SHOWN}, cut the same way, and past that a note of
 *  how many more there are, with the size of the whole when the host sent
 *  every string. `showLess` adds the file page's "Show less" to an open
 *  list's summary. */
export function stringListHtml(list: AttributeStrings, showLess = false): string {
  const { elements } = list;
  const count = Math.max(list.count, elements.length);
  const item = (s: string, room: number): string => {
    if (s.length === 0) {
      return `<span class="str-item" role="listitem"><span class="str-ctl str-empty" role="img" aria-label="empty string" title="empty string">empty</span></span>`;
    }
    const cut = s.length > room;
    return `<span class="str-item" role="listitem">${visibleTextHtml(cut ? cutAtCharacter(s, Math.max(room, 1)) : s)}`
      + `${cut ? `<span class="long-value-cut">…</span>` : ""}</span>`;
  };
  const html = (items: string[]): string => `<span class="str-list" role="list">${items.join("")}</span>`;
  // The strings that start within `limit`, at most `most` of them, the last
  // cut where the limit falls.
  const fitting = (limit: number, most: number): string[] => {
    const shown: string[] = [];
    let used = 0;
    for (const s of elements) {
      if (used >= limit || shown.length >= most) break;
      shown.push(item(s, limit - used));
      used += s.length + BOX_COST;
    }
    return shown;
  };
  const cost = elements.reduce((n, s) => n + s.length + BOX_COST, 0);
  if (count === elements.length && cost <= PREVIEW_LIMIT) {
    return html(elements.map((s) => item(s, PREVIEW_LIMIT)));
  }
  const preview = fitting(PREVIEW_LIMIT, MAX_LIST_SHOWN);
  const more = count - preview.length;
  const full = fitting(ATTR_FULL_LIMIT, MAX_LIST_SHOWN);
  const notShown = count - full.length;
  const size = count === elements.length
    ? `${formatByteSize(elements.reduce((n, s) => n + Buffer.byteLength(s, "utf8"), 0))} in all`
    : "";
  const cutNote = notShown > 0 || cost > ATTR_FULL_LIMIT
    ? `<span class="long-value-cut">… (${[notShown > 0 ? `${notShown} more` : "", size].filter((p) => p).join(", ")})</span>`
    : "";
  return `<details class="long-value"><summary>`
    + (showLess ? `<span class="long-value-less">Show less</span>` : "")
    + `<span class="long-value-preview">${html(preview)}${more > 0 ? ` <span class="str-more">+${more} more</span>` : ""}</span></summary>`
    + `<div class="long-value-full">${html(full)}${cutNote}</div></details>`;
}

/** The styles of {@link stringListHtml} and {@link visibleTextHtml}, on the
 *  file page and in the editor's list. */
export const STRING_LIST_CSS = `
    .str-list { display: inline-flex; flex-wrap: wrap; gap: 0.2rem; vertical-align: top; max-width: 100%; }
    .str-item {
      white-space: pre-wrap;
      overflow-wrap: anywhere;
      min-width: 0.6rem;
      padding: 0 0.3rem;
      border: 1px solid var(--vscode-panel-border);
      border-radius: 3px;
    }
    .str-ctl, .str-more { color: var(--vscode-descriptionForeground); }
    .str-abbr { font-size: 0.75em; padding: 0 0.15em; margin: 0 0.1em; border: 1px dotted currentColor; border-radius: 2px; }
    .str-empty { font-style: italic; }
`;

/** The sentence a row that can't be drawn shows after its marker: its
 *  reason, or the fallback for a row with none, which points at Details only
 *  when they hold the reader's reason (#2389). */
export function reasonLine(row: InventoryRow): string {
  return row.reason ?? fallbackReason(!!row.fullReason);
}

/** The styles of {@link reasonHtml}, on the file page and in the list: the
 *  marker is a small outlined badge, in the theme's own colors, so it reads
 *  in a high-contrast theme too. */
export const NOT_DRAWN_CSS = `
    .not-drawn {
      display: inline-block;
      padding: 0 0.3rem;
      border: 1px solid var(--vscode-descriptionForeground);
      border-radius: 3px;
      font-size: 0.75rem;
      line-height: 1.3;
      white-space: nowrap;
    }
    .reason-issue { color: var(--vscode-textLink-foreground); white-space: nowrap; }
    .reason-issue:focus-visible { ${FOCUS_RING_CSS} }
`;

/** The HTML of a row's reason, as the list and the file page show it: the
 *  "Not drawn" marker, kept apart from the sentence so it reads as a mark
 *  and a screen reader names it before the reason (#2389), then the
 *  sentence, a link to its tracking issue, and Choose Grid File… for a field
 *  whose positions are in other files. */
export function reasonHtml(row: InventoryRow): string {
  const line = reasonLine(row);
  return `<span class="not-drawn" role="note" aria-label="${NOT_DRAWN}">${NOT_DRAWN}</span>`
    + (line ? ` <span class="reason-text">${escapeHtml(line)}</span>` : "")
    + (row.issue != null
      ? ` <a class="reason-issue" href="${escapeHtml(issueUrl(row.issue))}">Issue #${Math.trunc(row.issue)}</a>`
      : "")
    + (row.chooseGrid ? ` <button type="button" class="choose-grid">Choose Grid File…</button>` : "");
}

function rowHtml(row: InventoryRow, current: InventoryTarget | null, section: InventorySection["id"]): string {
  const t = row.target;
  const isCurrent = !!t && !!current && t.kind === current.kind
    && (t.index === current.index || (current.kind === "message" && !!row.group?.messages.includes(current.index)));
  // A GRIB row names its group, which the page's sliders step through
  // (#2293); a group of one is a group too.
  const group = row.group ? ` data-group="${row.group.ordinal}"` : "";
  const name = `<span class="inv-name">${escapeHtml(row.name)}</span>`;
  // A row that draws is one button, so a click anywhere on it or Enter on
  // it draws the field (#1525). Nothing inside it opens or takes the focus:
  // a long line is cut there, and its Details hold the whole of it. A row
  // that cannot be drawn keeps its long values' disclosure, and says why
  // it can't in its place.
  const cut = !!t && row.meta.length > PREVIEW_LIMIT;
  const head = t
    ? `<button type="button" class="inv-draw" data-${t.kind}-index="${t.index}"${group}${isCurrent ? ` aria-current="true"` : ""}>${name}`
      + (row.meta ? `<span class="inv-meta">${escapeHtml(cut ? `${cutAtCharacter(row.meta, PREVIEW_LIMIT)}…` : row.meta)}</span>` : "")
      + `</button>`
    : (() => {
      const value = isStringList(row.strings)
        ? stringListHtml(row.strings)
        : row.meta ? valueHtml(row.meta, row.strings !== undefined) : "";
      const label = name + (value ? `<span class="inv-meta">${value}</span>` : "");
      return section === "attributes"
        ? `<div class="inv-static">${label}</div>`
        : `<div class="inv-static">${label}</div><div class="inv-reason">${reasonHtml(row)}</div>`;
    })();
  // The full reason is in the Details, not a tooltip, which neither a
  // keyboard nor a screen reader reaches (#2057).
  const rows: InventoryRow["details"] = [
    ...(cut ? [["Summary", row.meta] as const] : []),
    ...(row.fullType ? [["Type", row.fullType] as const] : []),
    ...(row.fullReason ? [["Reason", row.fullReason] as const] : []),
    ...row.details,
  ];
  const details = rows.length > 0 || row.note
    ? `<details class="inv-details"><summary aria-label="Details of ${escapeHtml(row.name)}">Details</summary>`
      + (rows.length > 0
        ? `<dl>${rows.map(([k, v, list]) => `<dt>${escapeHtml(k)}</dt>`
          + `<dd>${isStringList(list) ? stringListHtml(list) : valueHtml(v, list !== undefined)}</dd>`).join("")}</dl>`
        : "")
      + (row.note ? `<div class="inv-note">${escapeHtml(row.note)}</div>` : "")
      + `</details>`
    : "";
  return `<li class="inv-row${isCurrent ? " inv-current" : ""}${t ? "" : " inv-undrawable"}">${head}${details}</li>`;
}

/** The sidebar's HTML: the list, with `current` marked as the field drawn. */
export function inventoryHtml(inv: Inventory, current: InventoryTarget | null): string {
  const sections = inv.sections.map((s) => {
    const body = s.chips
      ? `<ul class="inv-chips">${s.chips.map((c) => `<li>${escapeHtml(c)}</li>`).join("")}</ul>`
      : `<ul class="inv-list">${s.rows.map((r) => rowHtml(r, current, s.id)).join("")}</ul>`;
    const count = s.chips ? s.chips.length : s.rows.length;
    const note = s.note ? `<div class="inv-note">${escapeHtml(s.note)}</div>` : "";
    return `<details class="inv-section" data-section="${s.id}" open>`
      + `<summary><span class="inv-title">${escapeHtml(s.title)}</span> <span class="inv-count">${count}</span></summary>`
      + body + note + `</details>`;
  }).join("\n");
  return `<nav class="inventory" id="inventory" aria-label="Contents of the file">
  <div class="inv-head">
    <button type="button" id="inventory-toggle" aria-expanded="true" aria-controls="inventory-body" title="${escapeHtml(INVENTORY_HIDE_TITLE)}">Contents</button>
  </div>
  <div class="inv-body" id="inventory-body">
    <div class="inv-label">${escapeHtml(inv.label)}</div>
    ${inv.note ? `<div class="inv-note">${escapeHtml(inv.note)}</div>` : ""}
    ${sections}
  </div>
</nav>`;
}


/** The sidebar's styles, added to the render panel's own when it has one. */
export const INVENTORY_CSS = `
    /* The editor (#1055): the file's contents on the left, the map and its
       controls on the right. Narrow, the list goes above the map. */
    /* The frame is the container the width is measured on: a container
       query styles what is inside it, never the container itself. */
    .viewer-frame { container: viewer / inline-size; }
    .viewer { display: grid; grid-template-columns: auto minmax(0, 1fr); gap: 1rem; align-items: start; }
    .inventory {
      position: sticky;
      top: 1.5rem;
      /* Whole pixels wide, as the drawer is. The clamp() is for Chromium
         before 125 (VS Code down to the 1.85 floor), which drops the round()
         line; the steps after this rule keep it whole there (#2125). */
      width: clamp(13rem, 24cqi, 22rem);
      width: round(down, clamp(13rem, 24cqi, 22rem), 1px);
      max-height: calc(100vh - 3rem);
      overflow-y: auto;
      overscroll-behavior: contain;
      scrollbar-gutter: stable;
      box-sizing: border-box;
      font-size: 0.85rem;
    }
    /* The steps start at a frame about 54.2rem wide, above the 44rem where the
       list goes above the map with no width of its own. */
${steppedWidthCss(".inventory", "viewer", 13, 0.24, 22)}
    .inventory.closed { width: auto; }
    .inv-head { display: flex; margin-bottom: 0.3rem; }
    /* The way the list goes: a codicon chevron (#1056). */
    #inventory-toggle::before { content: ${codiconContent("chevron-left")}; ${CODICON_FONT_CSS} margin-right: 0.25em; }
    #inventory-toggle[aria-expanded="false"]::before { content: ${codiconContent("chevron-right")}; }
    @container viewer (max-width: 44rem) {
      .viewer { grid-template-columns: minmax(0, 1fr); }
      .inventory, .inventory.closed { position: static; width: auto; max-height: 40vh; }
      #inventory-toggle::before { content: ${codiconContent("chevron-down")}; }
      #inventory-toggle[aria-expanded="false"]::before { content: ${codiconContent("chevron-right")}; }
    }
    .inv-label { font-weight: 600; margin-bottom: 0.2rem; overflow-wrap: anywhere; }
    .inv-note { color: var(--vscode-descriptionForeground); font-size: 0.8rem; margin: 0 0 0.3rem; }
    .inv-section { border-top: 1px solid var(--vscode-panel-border); padding: 0.2rem 0; }
    .inv-section > summary { cursor: pointer; font-weight: 600; color: var(--vscode-descriptionForeground); padding: 0.1rem 0; }
    .inv-section > summary:focus-visible, .inv-details > summary:focus-visible, .long-value > summary:focus-visible { ${FOCUS_RING_CSS} }
    .inv-count { font-weight: normal; }
    .inv-list, .inv-chips { list-style: none; margin: 0; padding: 0; }
    .inv-chips { display: flex; flex-wrap: wrap; gap: 0.2rem 0.8rem; padding: 0.1rem 0 0.2rem; }
    .inv-row { display: grid; grid-template-columns: minmax(0, 1fr) auto; align-items: start; column-gap: 0.3rem; padding: 1px 0; }
    .inv-row > .inv-details { grid-column: 2; grid-row: 1; }
    .inv-row > .inv-details[open] { grid-column: 1 / -1; grid-row: auto; }
    .inv-row > .inv-reason { grid-column: 1 / -1; }
    /* A row that draws looks like what it is: a whole-width button, which
       the list's own colors show as picked while its field is drawn. */
    button.inv-draw {
      display: block;
      width: 100%;
      text-align: left;
      background: transparent;
      color: var(--vscode-foreground);
      border: 1px solid transparent;
      border-radius: 2px;
      padding: 0.15rem 0.3rem;
      cursor: pointer;
      font: inherit;
    }
    button.inv-draw:hover { background: var(--vscode-list-hoverBackground); }
    button.inv-draw:focus-visible { ${FOCUS_RING_CSS} }
    button.inv-draw[aria-current="true"] {
      background: var(--vscode-list-activeSelectionBackground, var(--vscode-list-inactiveSelectionBackground));
      color: var(--vscode-list-activeSelectionForeground, var(--vscode-foreground));
    }
    /* A high-contrast theme marks the picked row with a line in the contrast
       color, as VS Code's own lists do, rather than with a fill (#1056). */
    body.vscode-high-contrast button.inv-draw[aria-current="true"]:not(:focus-visible) {
      outline: 1px solid var(--vscode-contrastActiveBorder);
      outline-offset: -1px;
    }
    .inv-static { padding: 0.15rem 0.3rem; color: var(--vscode-descriptionForeground); }
    .inv-name { display: block; overflow-wrap: anywhere; }
    .inv-meta { display: block; color: var(--vscode-descriptionForeground); font-size: 0.8rem; overflow-wrap: anywhere; }
    button.inv-draw[aria-current="true"] .inv-meta { color: inherit; }
    .inv-reason { color: var(--vscode-descriptionForeground); font-size: 0.8rem; padding: 0 0.3rem 0.15rem; }
    ${NOT_DRAWN_CSS}
    .inv-details > summary { cursor: pointer; color: var(--vscode-textLink-foreground); font-size: 0.8rem; padding: 0.15rem 0.2rem; list-style: none; }
    .inv-details > summary::-webkit-details-marker { display: none; }
    .inv-details > dl { display: grid; grid-template-columns: auto minmax(0, 1fr); gap: 0.05rem 0.6rem; margin: 0.1rem 0 0.3rem 0.3rem; font-size: 0.8rem; }
    .inv-details dt { color: var(--vscode-descriptionForeground); }
    .inv-details dd { margin: 0; overflow-wrap: anywhere; }
    .long-value > summary { cursor: pointer; }
    .long-value[open] .long-value-preview { display: none; }
    .long-value-full { white-space: pre-wrap; overflow-wrap: anywhere; }
    .long-value-cut { color: var(--vscode-descriptionForeground); }
${STRING_LIST_CSS}`;
