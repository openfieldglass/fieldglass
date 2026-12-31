// HTML for the render-panel webview. The pop-out tab users see beside the
// metadata table after clicking "Render": one large canvas, a colorbar on the
// right, and a toolbar with the projection / resampling / flip-y / range
// pickers.
//
// The page's script is a module of its own, `webview/render-panel/main.ts`,
// type-checked with the rest of the extension and bundled into
// `out/webview/render-panel.js` (#1809). The logic both sides run lives in
// `webview/render-panel/shared.ts`, which this module re-exports.

import * as vscode from "vscode";

import { CODICON_FONT_CSS, codiconContent } from "./codicons";
import { codiconStyles, escapeHtml, FOCUS_RING_CSS, nonce, pageScriptTags, THEME_CONTROLS_CSS } from "./html";
import { notYetReason } from "./grid-names";
import { INVENTORY_CSS } from "./inventory";
import { mapDefaults } from "./settings";
import { steppedWidthCss } from "./stepped-width";
import type { PickerColormap } from "./color-tables";
import type { ViewSource } from "./webview/render-panel/view-record";
import type {
  CombineOpInfo,
  Georef,
  GridSupport,
  MessageInfo,
  VariableInfo,
  Placement,
} from "./native";
import {
  axisDecimals,
  composeBreadcrumb,
  composeMapLabel,
  composeSubtitle,
  displayUnits,
  DRAWER_HIDE_TITLE,
  COMPARE_WITH_REASON,
  FIELD_B_LEGEND,
  MAP_PROJECTIONS,
  OPEN_IN_NEW_PANEL_TITLE,
  NO_MESSAGE_HEADING,
  NO_VARIABLE_HEADING,
  type PanelPageData,
  type PageGroup,
  GRID_RELATIVE_NOTE,
  VECTOR_SEARCH_NOTE,
  noteLine,
  projectionOptionsHtml,
  type SliceNotePart,
  type UnavailableGroup,
  type UnavailableKey,
  unavailableItemsHtml,
  unavailableSummary,
} from "./webview/render-panel/shared";

import { COLORBAR_ABOVE_TEXT, COLORBAR_BELOW_TEXT, NO_DATA_LABEL } from "./webview/render-panel/colorbar";

export * from "./webview/render-panel/shared";
export * from "./webview/render-panel/colorbar";

/** What the render panel reads of the field it draws (#574).
 *
 *  A GRIB message's `MessageInfo` is one as it stands. A NetCDF or Zarr slice
 *  builds one from its variable and the handle's `sliceGrid`, so its
 *  `reprojectable`, `placement` and grid label are the slice's own answers rather than
 *  stand-ins. `grid` is `null` for a message that declares no grid, and
 *  `truncation` for anything but a band-limited spectral message (#637), and
 *  `gridTurned` for anything but a HEALPix grid drawn turned (#2103). */
export type PanelField = Pick<
  MessageInfo,
  | "index"
  | "parameter"
  | "units"
  | "level"
  | "levelType"
  | "forecast"
  | "uvRelativeToGrid"
  | "reprojectable"
  | "placement"
  | "supports"
  | "truncation"
  | "ensembleMember"
  | "derivedForecast"
  | "gridTurned"
> & {
  grid: Pick<Georef, "label"> | null;
  /** Every GRIB message states one; a NetCDF or Zarr slice has none. */
  referenceTime: string | null;
  /** A GRIB message's level as its group's slider words it (#2309), such
   *  as `1000 hPa`, which the heading's line shows in place of `level` and
   *  `levelType`, so one level reads one way on the screen. Absent where
   *  the message's group has no level, or the file is not grouped. */
  levelLabel?: string | null;
  /** A NetCDF, HDF5 or Zarr variable stored as integers, with no fractional
   *  scale or offset (`VariableInfo.wholeNumbers`, #1950): its readouts carry
   *  no decimals. Absent for a GRIB message, whose values are decoded floats. */
  wholeNumbers?: boolean;
};

/** Which 2-D plane of an N-D NetCDF variable to draw: the variable, the two
 *  image axes (positions into the variable's dimensions), and the held index
 *  for every dimension (the `yDim` / `xDim` entries are ignored). */
export interface SliceSpec {
  variableIndex: number;
  yDim: number;
  xDim: number;
  sliceIndices: number[];
}

/** Drives the NetCDF two-tier slice picker of the render panel's page: the
 *  renderable variables (each with their dimensions and detected horizontal
 *  axes) and the slice the panel opens on. */
export interface SlicePanelData {
  variables: VariableInfo[];
  initial: SliceSpec;
  /** The file or store's format token, which the picker's words for a
   *  variable it can't draw depend on (`ReasonContext.format`). */
  format?: string;
  /** Set while the variable the panel showed is gone from its changed file
   *  and none is picked yet (#839): the page is written with no variable's
   *  heading, as a GRIB panel is with no message's (#1230). */
  picking?: boolean;
  /** The two variables the Vectors row starts on (#1048): a u/v pair Rust
   *  recognizes among the variables held on the slice the panel opened on,
   *  or nothing when there is none, and the row then starts on the drawn
   *  variable and the first other. */
  vectorPair?: { u: number; v: number } | null;
  /** Set when the search for that pair stopped before it had looked at
   *  every pair (#1048), which the row says. */
  vectorPairCapped?: boolean;
  /** Set on the editor of a file with nothing to draw (#2293): the Variable
   *  picker holds one disabled entry that says so. */
  nothing?: boolean;
}

/** The Vectors row's choices on a slice panel (#1048): every variable with
 *  two dimensions or more, by name, the pair it starts on marked. Each is
 *  held at the slice the map draws when the arrows are asked for. */
export function sliceVectorFields(slice: SlicePanelData): CompareFieldOption[] {
  const maps = slice.variables.filter((v) => v.dims.length >= 2);
  const own = slice.initial.variableIndex;
  const pair = slice.vectorPair ?? {
    u: own,
    v: maps.find((v) => v.index !== own)?.index ?? own,
  };
  return maps.map((v) => ({
    index: v.index,
    label: v.name,
    // By name, so a file read again that numbers its variables otherwise
    // restores U and V by name, or reports them lost (#839).
    key: JSON.stringify({ variable: v.name }),
    ...(pair.u === v.index ? { pairsAsU: true } : {}),
    ...(pair.v === v.index ? { pairsAsV: true } : {}),
  }));
}

/** What a render panel's page is written with beyond its field (#1055). */
export interface PanelExtra {
  /** The editor's own page: the sidebar listing the file's contents
   *  (`inventoryHtml`), written beside the map. Absent for a panel opened
   *  on its own. */
  inventory?: string;
  /** The view a panel opened with "Open in New Panel" starts from: what
   *  the editor's page last saved of its controls. Read only by a page
   *  that has saved nothing of its own yet. */
  seed?: object;
  /** The file or store drawn from, which the page saves in its view so a
   *  window reload opens the panel on it again (#1065). */
  source?: ViewSource;
  /** Set when the search for the pair the Vectors row starts on stopped
   *  before it had looked at every pair (#1048), which the row says. */
  vectorPairCapped?: boolean;
  /** The file's format as the header's badge names it (#1057): `GRIB2`,
   *  `NetCDF`, `Zarr`. No badge when absent. */
  badge?: string;
  /** The editor's GRIB groups (#2293), which its Data section steps
   *  through with a slider per dimension. */
  groups?: PageGroup[];
  /** The editor of a file of many fields, opening on its first (#2293):
   *  the page's saved view names the field to draw instead. */
  opening?: boolean;
  /** The longest note the colormap picker shows while a difference is
   *  drawn in its default palette: the room the note keeps while Compare is
   *  off, so the Compare switch moves nothing in the drawer (#2685). */
  paletteRoom?: string;
}

/** This extension's version, as its manifest states it: the Fieldglass
 *  version a saved view and an exported PNG name (#1528). Empty when VS Code
 *  does not list the extension, which only a test host outside it does. */
export function fieldglassVersion(): string {
  const version: unknown = vscode.extensions.getExtension("fieldglass.fieldglass")?.packageJSON?.version;
  return typeof version === "string" ? version : "";
}

/** Said over a picture left on screen by a render that failed or was refused
 *  (#1509): it is the last one drawn, not the one the controls ask for. */
export const KEPT_PICTURE_NOTE = "Last picture drawn, not what the controls now ask for.";

/** One selectable "field B" for the compare / difference-map picker (#239): a
 *  GRIB message in the same file, with a human label. Field A is the message
 *  the panel opened on. */
export interface CompareFieldOption {
  index: number;
  label: string;
  /** The message's identity (`messageKey`), so a page written again for a
   *  file that changed finds its Field B by it rather than by an index the
   *  new file may give another field (#959). */
  key?: string;
  /** Set on the v of the pair the arrows start on: the other component of
   *  the same vector, on the same grid, at the same level and time (#1843),
   *  as the provider's `defaultVectorPair` finds it. The V component starts
   *  on the first one so marked, and on the first message when none is.
   *  Compare's Field B ignores it. */
  pairsAsV?: boolean;
  /** Set on the u of that pair (#1048), or on the panel's own message when
   *  there is none, so the U component starts where it was before it could
   *  be picked. The U component starts on the first one so marked, and on
   *  the first message when none is. */
  pairsAsU?: boolean;
  /** Set on a message that states its components along the grid's axes
   *  (`MessageInfo.uvRelativeToGrid`). The Vectors row's note follows the
   *  pair's u, not the map (#1048). */
  uvRelativeToGrid?: boolean;
  /** Set on a message that cannot pair with the panel's own: the panel's own
   *  message, and any on another grid (#1856). The Vectors row is offered only
   *  when some message in the file is not so marked, a u/v pair or not. Left
   *  off, a message counts as a candidate. Either component may still be
   *  picked from any message; one on another grid is refused (#1048). */
  notV?: boolean;
}

/** The Colors toolbar row: the colormap dropdown (grouped sequential /
 *  diverging / imported) plus the reverse toggle. Built from the registry, so a colormap
 *  added in Rust shows up here with no edit. With no registry — the native
 *  binding failed to load — the row is omitted entirely rather than offering a
 *  picker the renderer can't honor. */
/** The controls drawer's sections (#1054), in the order the drawer shows
 *  them. The id is what the page saves of a section (`drawer.closed`,
 *  `drawer.last`), so it is kept when a label changes. A section with no
 *  control to show for the panel (Compare in a GRIB file of one message,
 *  Animate in a GRIB panel) is not drawn. */
export const DRAWER_SECTIONS = [
  { id: "data", label: "Data" },
  { id: "color", label: "Color" },
  { id: "projection", label: "Projection" },
  { id: "overlays", label: "Overlays" },
  { id: "compare", label: "Compare" },
  { id: "animate", label: "Animate" },
] as const;

/** A section of the controls drawer, by its saved id. */
export type DrawerSectionId = (typeof DRAWER_SECTIONS)[number]["id"];

/** The start of a drawer section: a disclosure, open as written, whose body
 *  holds the section's rows. The page closes the ones the user closed. */
function drawerSectionOpen(id: DrawerSectionId): string {
  const section = DRAWER_SECTIONS.find((s) => s.id === id);
  return `    <details class="drawer-section" id="section-${id}" data-section="${id}" open>
      <summary id="section-${id}-summary">${section ? section.label : id}</summary>
      <div class="section-body">`;
}

/** The end of a drawer section. */
const DRAWER_SECTION_CLOSE = `      </div>
    </details>`;

function colormapFieldsetHtml(colormaps: PickerColormap[], paletteRoom?: string): string {
  if (colormaps.length === 0) {
    return "";
  }
  const group = (kind: string, label: string): string => {
    const entries = colormaps.filter((c) => c.kind === kind);
    if (entries.length === 0) {
      return "";
    }
    const opts = entries
      .map(
        (c) =>
          // Pre-select the renderer's default (the registry's first entry),
          // wherever it sits among the groups — the picker must agree with what
          // Rust paints when the panel opens untouched.
          `            <option value="${escapeHtml(c.name)}"${
            c.name === colormaps[0].name ? " selected" : ""
          }>${escapeHtml(c.label)}</option>`,
      )
      .join("\n");
    return `          <optgroup label="${escapeHtml(label)}">\n${opts}\n          </optgroup>`;
  };
  const groups = [
    group("sequential", "Sequential"),
    group("diverging", "Diverging"),
    group("cyclic", "Cyclic"),
    // Color tables the user imported (#236), after the built-in maps.
    group("imported", "Imported"),
  ]
    .filter(Boolean)
    .join("\n");
  return `    <fieldset id="colormap-fieldset">
      <legend>Colors:</legend>
      <label>Colormap
        <select id="picker-colormap">
${groups}
        </select>
      </label>
      <label><input type="checkbox" id="reverse-colormap"> Reverse</label>
      <label><input type="checkbox" id="scale-log"> Log₁₀</label>
      <span id="palette-note" class="palette-note"${paletteRoom ? ` data-room="${escapeHtml(paletteRoom)}"` : ""} hidden></span>
    </fieldset>
`;
}

/** The shared operation selector for the Compare row (#239). Field A is the
 *  field the panel opened on; choosing an operation combines it element-wise
 *  with Field B. `(off)` (empty value) is the default — a plain single render. */
function compareOpSelectHtml(combineOps: CombineOpInfo[]): string {
  const options = combineOps
    .map((o) => `          <option value="${escapeHtml(o.value)}">${escapeHtml(o.label)}</option>`)
    .join("\n");
  return `      <label>Operation
        <select id="compare-op">
          <option value="" selected>(off)</option>
${options}
        </select>
      </label>`;
}

/** One `<option>` per message, its value the index and its `data-key` the
 *  message's identity (#959). Both come from a decoded file, so both are
 *  escaped. `selected`, when given, is the index of the option to start on;
 *  otherwise the first is. */
function messageOptionsHtml(fields: CompareFieldOption[], selected?: number): string {
  return fields
    .map((f) => {
      const key = f.key ? ` data-key="${escapeHtml(f.key)}"` : "";
      const chosen = f.index === selected ? " selected" : "";
      return `          <option value="${f.index}"${key}${chosen}>${escapeHtml(f.label)}</option>`;
    })
    .join("\n");
}

/** The GRIB Compare row: the operation selector plus a Field B message picker.
 *  Omitted (empty string) when there is nothing to compare — fewer than two
 *  messages — so a single-message file shows no Compare row. `hidden` while
 *  the page is written waiting for a pick (#1237). Field B is a group dimmed
 *  in place while the operation is `(off)`, as it starts (#2685), named by
 *  its legend, which is also the picker's name: a legend names the group,
 *  not the control in it. */
function gribCompareFieldsetHtml(
  fields: CompareFieldOption[],
  combineOps: CombineOpInfo[],
  hidden = false,
): string {
  if (fields.length < 2) {
    return "";
  }
  const options = messageOptionsHtml(fields);
  return `    <fieldset id="compare-fieldset"${hidden ? " hidden" : ""}>
      <legend>Compare:</legend>
${compareOpSelectHtml(combineOps)}
      <fieldset class="dep" id="compare-field-b-group" disabled>
        <legend id="compare-field-b-legend">${escapeHtml(FIELD_B_LEGEND)}</legend>
        <select id="compare-field-b" aria-labelledby="compare-field-b-legend">
${options}
        </select>
      </fieldset>
${compareWithNoteHtml()}
    </fieldset>
`;
}

/** The Vectors row (#241): the two components of a u/v pair, the arrow
 *  spacing, and the usual color and weight.
 *
 *  GRIB carries wind as two messages, so the pair is picked the way Compare
 *  picks its second field: both of them, whatever the map colors (#1048). A
 *  slice panel picks two variables, held at the slice the map draws. The row
 *  only appears when the file holds another message on the drawn grid, which
 *  is what a pair needs (#1856). `gridRelative` says whether the pair the row
 *  starts on states its components along the grid's axes, which its note
 *  says; it comes from the pair's u rather than from the user, because the
 *  file states it, and the page updates it from each answer (#1048). */
function vectorFieldsetHtml(
  fields: CompareFieldOption[],
  gridRelative: boolean,
  hidden: boolean,
  // The editor's page (#1055), which moves between messages in place: the row
  // is written for any file of two messages or more, and hidden while the
  // message drawn has none on its grid to pair with.
  viewer = false,
  // The search for the pair the row starts on stopped early (#1048).
  capped = false,
): string {
  // Nothing to pair with: fewer than two messages, or none that shares the
  // drawn grid (#1856).
  const noV = fields.every((f) => f.notV);
  if (fields.length < 2 || (noV && !viewer)) {
    return "";
  }
  hidden = hidden || noV;
  // V starts on the message that pairs with this one, where the file has one
  // (#1843). The first message, where it started before, is often this one,
  // and arrows of u against itself mean nothing.
  const options = messageOptionsHtml(fields, fields.find((f) => f.pairsAsV)?.index);
  // U starts on that pair's u (#1048), which is this message when it is a u
  // with a partner, as U was before it could be picked.
  const optionsU = messageOptionsHtml(fields, fields.find((f) => f.pairsAsU)?.index);
  // Arrows are drawn along the grid's own geometry, so a message nothing
  // places takes none (#840), and neither does a placed one the library
  // cannot yet map to the Earth point by point (#945, #979). The row is then
  // `hidden` and the "Not available" line says why (#1036). A GRIB panel
  // draws one message, so this is settled when the panel is written. The
  // two components, the arrow spacing and the frame picker are a group
  // dimmed in place while Arrows is unticked, as it starts (#2685). The box
  // is the group's first legend, so it stays usable while the rest is
  // disabled, and it names the group. The color and weight follow, usable,
  // as every overlay layer's are.
  return `    <fieldset id="vector-fieldset"${hidden ? " hidden" : ""}>
      <legend>Vectors:</legend>
      <fieldset class="dep" id="vector-dep" disabled>
      <legend class="dep-trigger"><label><input type="checkbox" id="overlay-vectors"> Arrows</label></legend>
      <label id="vector-field-u-label">U component
        <select id="vector-field-u">
${optionsU}
        </select>
      </label>
      <label id="vector-field-v-label">V component
        <select id="vector-field-v">
${options}
        </select>
      </label>
      <label id="vector-spacing-label">every
        <input type="number" id="vector-spacing" class="layer-width" min="1" max="64" step="1" placeholder="auto" title="Draw an arrow every N grid cells; blank fits about 24 across">
        cells</label>
      <label id="vector-frame-label" hidden title="The file does not plainly say which way u and v run">Components
        <select id="vector-frame">
          <option value="">as read</option>
          <option value="earth_relative">earth-relative</option>
          <option value="grid_relative">grid-relative</option>
        </select>
      </label>
      </fieldset>
      <input type="color" id="color-vectors" class="layer-color" aria-label="Arrow color">
      <input type="number" id="width-vectors" class="layer-width" value="1" min="0.2" max="5" step="0.1" aria-label="Arrow line weight">
      <span class="slice-len vector-scale" id="vector-scale" aria-live="polite"></span>
      <span class="slice-len key-placeholder" id="vector-key-placeholder" aria-hidden="true">key \u2014</span>
      <span class="picker-note" id="vector-note" hidden>${
        // Said only of arrows that can be drawn, and shown only while they
        // are (#1945).
        gridRelative && !hidden ? GRID_RELATIVE_NOTE : ""
      }</span>
      <span class="picker-note" id="vector-search-note" hidden>${capped ? VECTOR_SEARCH_NOTE : ""}</span>
      <span class="picker-note" id="vector-pair-note" aria-live="polite"></span>
      <span class="picker-note" id="vector-key-note" aria-live="polite"></span>
    </fieldset>
`;
}

/** The NetCDF Compare row: the operation selector plus a second set of index
 *  steppers for Field B, which is the same variable at a different slice (the
 *  "difference of two time steps / levels" case). The steppers are built
 *  dynamically into `#compare-dims` by the panel script, mirroring Field A's,
 *  each named as Field B's and set apart from Field A's (#1041). `hidden`
 *  while the page is written waiting for a pick (#1237). The steppers are a
 *  group dimmed in place while the operation is `(off)`, as it starts
 *  (#2685), under the same legend as GRIB's Field B. */
function netcdfCompareFieldsetHtml(combineOps: CombineOpInfo[], hidden = false): string {
  return `    <fieldset id="compare-fieldset"${hidden ? " hidden" : ""}>
      <legend>Compare:</legend>
${compareOpSelectHtml(combineOps)}
      <fieldset class="dep compare-b slice-steppers" id="compare-dims" disabled>
        <legend id="compare-dims-legend">${escapeHtml(FIELD_B_LEGEND)}</legend>
      </fieldset>
${compareWithNoteHtml()}
    </fieldset>
`;
}

/** Why the page's own Compare controls are dimmed while a Compare With…
 *  difference with another map is drawn (#2685). Shown only then. */
function compareWithNoteHtml(): string {
  return `      <span class="picker-note" id="compare-with-note" hidden>${escapeHtml(COMPARE_WITH_REASON)}</span>`;
}

/** Longest stem an export's file name has, before its extension. Comfortably
 *  inside every filesystem's 255-byte component limit, and short enough that
 *  the save dialog shows the whole name. */
const MAX_EXPORT_NAME_STEM = 96;

/** Export CSV's tooltip (#1039). The CSV holds one field's values; with
 *  Compare on, the PNG shows the combined map but the CSV is Field A's. */
export const EXPORT_CSV_TITLE = "Export the values as CSV. With Compare on, this exports Field A, not the difference.";

/** What the CSV layout prompt adds with Compare on (#1039). */
export const CSV_FIELD_A_NOTE = "Compare is on: the CSV holds Field A, not the difference.";

/** The file types the render panel exports. */
export type ExportExtension = "png" | "csv" | "fgview.json";

/** Reduce an export filename to a safe basename ending in `.<ext>`: strip any
 *  path, keep only `[A-Za-z0-9._-]`, and fall back to `render` when nothing
 *  usable remains. Shared by the panel (default name) and the provider (final
 *  name before writing), so a hostile webview string can't steer the write.
 *  No `:` or `/` survives, so the name is valid on Windows, macOS and Linux. */
export function sanitizeExportName(name: string, ext: ExportExtension): string {
  const last = name.split(/[\\/]/).pop() ?? "";
  const base = last.toLowerCase().endsWith(`.${ext}`) ? last.slice(0, -(ext.length + 1)) : last;
  const cleaned = base
    .replace(/[^A-Za-z0-9._-]+/g, "-")
    .replace(/^[-.]+|[-._]+$/g, "")
    // A last resort: `composeExportName` already fits its name under the cap
    // by shortening the parameter, the stem and the slice parts' units and
    // names, so this cut lands only on a name from elsewhere or one whose
    // values alone pass the cap. Trim any separator it leaves dangling.
    .slice(0, MAX_EXPORT_NAME_STEM)
    .replace(/[-._]+$/g, "")
    .toLowerCase()
    // Windows reserves its device names as a file's name, with any extension
    // or none (`aux.csv` is the AUX device), so one gets a `-` after it.
    .replace(/^(con|prn|aux|nul|com[1-9]|lpt[1-9])(?=\.|$)/, "$1-");
  return `${cleaned || "render"}.${ext}`;
}

/** {@link sanitizeExportName} for a PNG. */
export function sanitizePngName(name: string): string {
  return sanitizeExportName(name, "png");
}

/** Whether the render panel offers its overlays for a field: the map layers,
 *  the graticule, contours and arrows all project through the field's
 *  geometry, so a field that is not placed on the Earth takes none of them
 *  (#840). The source view of an unplaceable field still draws; it is only
 *  the map that is missing. */
export function offersOverlays(placement: Placement | null | undefined): boolean {
  return placement === "placed";
}

/** What a field takes when nothing answered for it: none of the point
 *  operations. A slice the handle could not place, or a message with no grid. */
export const NO_SUPPORT: GridSupport = { contours: false, vectors: false, longCsv: false, zonalMean: false, bilinear: false };

/** Said in the CSV layout prompt when a placed field's grid does not take the
 *  long layout (#945), in the words the panel's "Not available" line uses for
 *  the same control (#1057): `The long layout is not yet supported for
 *  satellite view grids.` `label` is the grid's family token. */
export function noLongCsvNote(label: string | null | undefined): string {
  return `The long layout is ${notYetReason(label)}`;
}

/** {@link noLongCsvNote} for a field nothing places on the Earth, where no
 *  point has a position. */
export const UNPLACED_LONG_CSV_NOTE = "The long layout needs a grid placed on the Earth, and this one isn't.";

/** Each control's label as the panel shows it, which is how the line names it. */
export const UNAVAILABLE_LABELS: Readonly<Record<UnavailableKey, string>> = {
  projection: "Projection",
  resampling: "Resampling",
  overlay: "Overlay",
  contours: "Contours",
  arrows: "Vectors",
  zonal: "Zonal average",
  longCsv: "Export CSV (long layout)",
};

/** Why a control needs a grid on the Earth and this one has none (#840,
 *  #960): overlays, arrows, the zonal average, the long CSV and reprojection
 *  all give it for a grid Rust does not place. */
export const UNPLACED_REASON = "this grid has no known position on the Earth.";

/** Why a placed grid takes no zonal average: a rotated or projected grid (#945). */
export const NO_ZONAL_REASON = "this grid's rows aren't circles of latitude.";

/** Why a grid that reprojects takes no Resampling choice (#1225): it is a list
 *  of cell centers, such as a satellite swath or a tripolar ocean grid, and the
 *  warp draws the nearest cell whatever is asked, since two cells side by side
 *  in the file can be far apart on the Earth. Which grids those are is Rust's
 *  answer (`GridSupport.bilinear`), not a list kept here. */
export const NO_BILINEAR_REASON = "this grid places each cell by its own coordinates, so the map always shows the nearest cell.";

/** Why a placed grid takes no contours, arrows or long CSV (#945), for a
 *  satellite view: {@link notYetReason} of its family. Which grids those are
 *  is Rust's answer (`GridSupport`), not a list kept here, and the line names
 *  the grid's own family. Today the only such family is the satellite view (a
 *  geostationary grid), whatever its extent: the library has no map from such
 *  a grid to the Earth yet (#979). */
export const SATELLITE_NOT_YET_REASON = notYetReason("space_view");

/** Why a placed grid takes no contours or arrows although it takes the long CSV
 *  (#1986): it has a single row or column, so each cell has a position and
 *  there is nothing to join. The long CSV needs only positions, so a grid that
 *  has those and still lacks contours is this one. Rust pins the pair in
 *  `grid_support_is_whether_the_operation_gives_something_for_every_family`; no flag is kept beside
 *  `GridSupport` for it. */
export const NO_NEIGHBORS_REASON = "this grid has a single row or column, so there is nothing to join.";

/** Why a field has no map projection but the source view, or `null` for one
 *  that can be reprojected (#960).
 *
 *  Keyed on the placement Rust reports, never on the family: a grid of a
 *  family this build reprojects can still be declined because its own numbers
 *  place nothing (a Lambert grid on an Earth of radius zero is `unplaceable`
 *  under the label `lambert`). Only an `unsupported` template is a family this
 *  build does not support yet. A placed grid that does not reproject (a
 *  lat/lon grid scanned east to west) is that one grid's layout, not its
 *  family, and a limit of this build rather than of the grid: Rust's answer
 *  gives no reason beyond `reprojectable`, so the line says only that.
 *  Everything else is not placed on the Earth.
 *
 *  `label` is the grid's family token, `null` when there is no grid. The
 *  reason names it by its display name ({@link notYetReason}, #1057); a
 *  token the table does not know is the file's text, which
 *  {@link unavailableHtml} escapes. */
export function projectionReason(
  reprojectable: boolean,
  placement: Placement | null | undefined,
  label: string | null,
): { kind: UnavailableGroup["kind"]; reason: string } | null {
  if (reprojectable) return null;
  if (placement === "unsupported") {
    return { kind: "notYet", reason: notYetReason(label) };
  }
  if (placement === "placed") {
    return { kind: "notYet", reason: "not yet supported for this grid's layout." };
  }
  return { kind: "structural", reason: UNPLACED_REASON };
}

/** The controls a field's grid can't use, grouped by reason, structural
 *  reasons first (#1036). Rust decides what each grid takes (`placement`,
 *  `reprojectable`, `supports`, Resampling included through
 *  `supports.bilinear`); this only names the controls and the reason.
 *
 *  `offers` says which of these the panel has at all: the Vectors row is
 *  written only for a GRIB file of two or more messages, and only a slice
 *  panel exports a CSV. A control the panel never had is not listed. Contours
 *  sit in the Overlay row, so a grid that takes no overlay lists the row, not
 *  its contours. */
export function unavailableControls(
  field: {
    reprojectable: boolean;
    placement: Placement | null | undefined;
    label: string | null;
    supports: GridSupport;
  },
  offers: { arrows: boolean; csv: boolean },
): UnavailableGroup[] {
  const placed = offersOverlays(field.placement);
  const notPlaced = { kind: "structural", reason: UNPLACED_REASON } as const;
  // Named by the grid's own family (#1057), not assumed to be a satellite view.
  const notYet = { kind: "notYet", reason: notYetReason(field.label) } as const;
  const found: Array<{ key: UnavailableKey; kind: UnavailableGroup["kind"]; reason: string }> = [];
  const projection = projectionReason(field.reprojectable, field.placement, field.label);
  if (projection) {
    found.push({ key: "projection", ...projection });
    // Only the source view is left, which never resamples.
    found.push({ key: "resampling", ...projection });
  } else if (!field.supports.bilinear) {
    // The warp draws nearest whatever is asked, so Bilinear would change
    // nothing (#1225).
    found.push({ key: "resampling", kind: "structural", reason: NO_BILINEAR_REASON });
  }
  // Positions without neighbors: contours and arrows are what a grid with a
  // single row or column lacks and the long CSV, which needs positions alone,
  // still has (#1986).
  const singleRowOrColumn = { kind: "structural", reason: NO_NEIGHBORS_REASON } as const;
  const lacks = placed && field.supports.longCsv ? singleRowOrColumn : notYet;
  if (!placed) found.push({ key: "overlay", ...notPlaced });
  else if (!field.supports.contours) found.push({ key: "contours", ...lacks });
  if (offers.arrows && !(placed && field.supports.vectors)) {
    found.push({ key: "arrows", ...(placed ? lacks : notPlaced) });
  }
  if (!field.supports.zonalMean) {
    found.push({ key: "zonal", ...(placed ? ({ kind: "structural", reason: NO_ZONAL_REASON } as const) : notPlaced) });
  }
  if (offers.csv && !(placed && field.supports.longCsv)) {
    found.push({ key: "longCsv", ...(placed ? notYet : notPlaced) });
  }
  const groups: UnavailableGroup[] = [];
  for (const kind of ["structural", "notYet"] as const) {
    for (const f of found) {
      if (f.kind !== kind) continue;
      let group = groups.find((g) => g.kind === kind && g.reason === f.reason);
      if (!group) {
        group = { kind, reason: f.reason, controls: [] };
        groups.push(group);
      }
      group.controls.push({ key: f.key, label: UNAVAILABLE_LABELS[f.key] });
    }
  }
  return groups;
}

/** The inside of the "Not available for this grid" disclosure (#1036), as the
 *  panel's first HTML writes it. The summary and the list are always there,
 *  empty when nothing is hidden (the panel then hides the disclosure), so the
 *  script can rewrite each in place and keep the summary node a user may be
 *  focused on. */
export function unavailableHtml(groups: ReadonlyArray<UnavailableGroup> | null | undefined): string {
  return "<summary>" + escapeHtml(unavailableSummary(groups)) + "</summary><ul>" + unavailableItemsHtml(groups) + "</ul>";
}

const axisDecimalsMemo = new WeakMap<ReadonlyArray<number>, number>();

/** {@link axisDecimals}, found once per coordinate array, for the host,
 *  which names the held slice on every animation frame. Not serialized: the
 *  page keeps its own cache. Keyed on the array alone, since a coordinate
 *  array has only one units and one calendar. */
export function memoAxisDecimals(
  values: ReadonlyArray<number>,
  units: string | null,
  calendar: string | null,
): number {
  let found = axisDecimalsMemo.get(values);
  if (found === undefined) axisDecimalsMemo.set(values, (found = axisDecimals(values, units, calendar)));
  return found;
}

/** The Animate row's transport icons (#1042), drawn on one 16 × 16 grid so
 *  they come out the same size and centered whatever font the panel has. Every
 *  shape spans y 3 to 13 and each icon is centered on x = 8; forward and last
 *  are back and first mirrored about the middle. One `d` per shape. */
export const TRANSPORT_ICONS = {
  first: ["M1.5 3h2v10h-2z", "M9.5 3 4.5 8 9.5 13z", "M14.5 3 9.5 8 14.5 13z"],
  back: ["M3 3h2v10H3z", "M13 3 6 8 13 13z"],
  play: ["M4 3 12 8 4 13z"],
  pause: ["M4 3h3v10H4z", "M9 3h3v10H9z"],
  forward: ["M3 3 10 8 3 13z", "M11 3h2v10h-2z"],
  last: ["M1.5 3 6.5 8 1.5 13z", "M6.5 3 11.5 8 6.5 13z", "M12.5 3h2v10h-2z"],
} as const;

/** The name of one transport icon. */
export type TransportIcon = keyof typeof TRANSPORT_ICONS;

/** One transport icon as inline SVG, in the button's text color. It is
 *  decoration: the button's `aria-label` and `title` name it. */
export function transportIconSvg(name: TransportIcon): string {
  // `name` is one of the record's own keys, checked by its type.
  // eslint-disable-next-line security/detect-object-injection
  const shapes = TRANSPORT_ICONS[name].map((d) => `<path d="${d}"/>`).join("");
  return (
    `<svg class="transport-icon icon-${name}" viewBox="0 0 16 16" fill="currentColor" ` +
    `aria-hidden="true" focusable="false">${shapes}</svg>`
  );
}

/** What a panel draws: a GRIB message, or a variable of a NetCDF file or Zarr
 *  store. "Message" is a GRIB word, so only a GRIB panel uses it (#1038). */
export type FieldKind = "message" | "variable";

/** The file or store a panel draws from (#1038): its kind of field, and its
 *  name as the user sees it in the explorer (`gfs.grib2`, `air_v2.zarr`). */
export interface PanelSource {
  kind: FieldKind;
  name: string;
}

/** The file extensions Fieldglass opens by, which a default export name drops
 *  from the source's name. Anything else stays: a GRIB file named
 *  `gfs.t00z.pgrb2.0p25.f000` keeps its forecast hour. */
const SOURCE_EXTENSIONS = /\.(grb|grib|grib1|grb1|grb2|grib2|nc|nc4|netcdf|zarr)$/i;

/** A source's name without the extension Fieldglass opened it by. */
export function sourceStem(name: string): string {
  return name.replace(SOURCE_EXTENSIONS, "");
}

/** One part of an export name: anything outside `[A-Za-z0-9._-]` becomes `-`,
 *  so a space, a `/` or a `:` inside a name stays inside its part, then the
 *  part is trimmed and lowercased. A `/` used to cut the name at it, the
 *  source's stem with it ("Covariance of geopotential/temperature"). */
function exportNamePart(s: string | null | undefined): string {
  return (s ?? "")
    .replace(/[^A-Za-z0-9._-]+/g, "-")
    .replace(/^[-._]+|[-._]+$/g, "")
    .toLowerCase();
}

/** Longest a slice part of an export name gets, its units and then its
 *  dimension's name shortened to fit; its value is never cut. A time whose
 *  reference cannot be read keeps its units (`1963872 hours since …`). */
const MAX_SLICE_NAME_PART = 40;

/** The parameter, then the stem, is shortened to fit the cap, but neither
 *  below this. */
const MIN_CUT_NAME_PART = 16;

/** A slice part's dimension name is shortened, but not below this. */
const MIN_CUT_DIM_NAME = 3;

/** One held dimension of an export name, in three pieces: the dimension's
 *  name and the coordinate's units, which may be shortened, and the value or
 *  `index-N` between them, which tells two slices apart and is never cut. */
interface SliceNamePieces {
  name: string;
  value: string;
  units: string;
}

/** One held dimension as an export name states it (#1112): the subtitle's
 *  words for it (see {@link composeSliceNote}) as filename pieces,
 *  `time-2024-01-15`, `level-500-millibar`. An axis with no coordinates is
 *  named by its index, `phony_dim_0-index-3`, counted from 0 as saved views
 *  and the API count it, not by the note's place from 1. A time of
 *  day loses its colons, `2020-01-01-0600`, or `2020-01-01-060020` with seconds and `2020-01-01-060020.5` with their fraction (#1481), and a minus sign reads `minus`
 *  rather than becoming a separator and losing the sign. */
function sliceNamePieces(p: SliceNotePart): SliceNamePieces {
  if (p.coordinate === null) return { name: exportNamePart(p.name), value: `index-${p.index}`, units: "" };
  const text = p.coordinate
    .replace(/(\d{4}-\d\d-\d\d) (\d\d):(\d\d)(?::(\d\d))?/, "$1-$2$3$4")
    // formatCoordinate writes a number's minus as U+2212; a date's hyphens
    // are ASCII.
    .replace(/−/g, "minus")
    .trim();
  // formatCoordinate writes the value, then a space and its units.
  const space = text.search(/\s/);
  return {
    name: exportNamePart(p.name),
    value: exportNamePart(space < 0 ? text : text.slice(0, space)),
    units: space < 0 ? "" : exportNamePart(text.slice(space)),
  };
}

const slicePieceText = (q: SliceNamePieces) => [q.name, q.value, q.units].filter((s) => !!s).join("-");

/** `s` shortened by `over` characters, but not below `floor`, with no
 *  separator left dangling. */
function cutNamePart(s: string, over: number, floor: number): string {
  if (over <= 0 || s.length <= floor) return s;
  return s.slice(0, Math.max(floor, s.length - over)).replace(/[-._]+$/, "");
}

/** Shorten `pieces` until `length()` is at most `limit`: every units first,
 *  then every name, never a value. */
function fitSlicePieces(pieces: SliceNamePieces[], length: () => number, limit: number): void {
  for (const q of pieces) q.units = cutNamePart(q.units, length() - limit, 0);
  for (const q of pieces) q.name = cutNamePart(q.name, length() - limit, MIN_CUT_DIM_NAME);
}

/** An export's default filename, one rule for the PNG and the CSV (#243,
 *  #1038, #1039, #1112): the source's stem, the parameter, then what tells two
 *  exports of one source apart, joined by `_`:
 *
 *  - a GRIB message's index, `gfs_temperature_message-4.png`;
 *  - each dimension a slice holds, by its coordinate,
 *    `ncep_air_daily_2024_air_time-2024-01-15.csv`, or by its index where the
 *    axis has no coordinates, `k_k_phony_dim_0-index-3.png`;
 *  - a variable's index, when its name keeps no letter or digit.
 *
 *  Inside a part a space or a symbol becomes `-`. The name is capped at
 *  `MAX_EXPORT_NAME_STEM` characters by shortening the parameter, then the
 *  stem, then each slice part's units and dimension name. The message index
 *  and the slice values are not cut, so two messages with one long name, or
 *  two ensemble members of a 5-D variable, still get two names; only a name
 *  whose values alone pass the cap reaches `sanitizeExportName`'s last-resort
 *  cut. The provider sanitizes it again before writing. */
export function composeExportName(
  meta: Pick<PanelField, "index" | "parameter">,
  source: PanelSource,
  ext: ExportExtension,
  slice: ReadonlyArray<SliceNotePart> = [],
): string {
  // A name with no ASCII letter or digit leaves nothing once cleaned, and two
  // such variables would share one name; the variable's index tells them
  // apart. A GRIB name already carries its message index.
  const cleaned = exportNamePart(meta.parameter);
  const named = /[a-z0-9]/.test(cleaned);
  let parameter = named ? cleaned : "";
  let stem = exportNamePart(sourceStem(source.name));
  const index = source.kind === "message" ? `message-${meta.index}` : named ? "" : String(meta.index);
  const pieces = slice.map(sliceNamePieces);
  // Each slice part fits its own cap first, by its units and then its name.
  for (const q of pieces) fitSlicePieces([q], () => slicePieceText(q).length, MAX_SLICE_NAME_PART);
  const join = () => [stem, parameter, index, ...pieces.map(slicePieceText)].filter((s) => !!s).join("_");
  const over = () => join().length - MAX_EXPORT_NAME_STEM;
  // Then the whole name fits the cap: the parameter, the stem, then the slice
  // parts' units and names. The message index and every value are kept, so
  // what tells two exports apart is never what is cut.
  parameter = cutNamePart(parameter, over(), MIN_CUT_NAME_PART);
  stem = cutNamePart(stem, over(), MIN_CUT_NAME_PART);
  fitSlicePieces(pieces, () => join().length, MAX_EXPORT_NAME_STEM);
  return sanitizeExportName(`${join()}.${ext}`, ext);
}

/** {@link composeExportName} for a PNG, which every render sends for the
 *  reason {@link composeTitleLine} is. */
export function composeDefaultPngName(
  meta: Pick<PanelField, "index" | "parameter">,
  source: PanelSource,
  slice: ReadonlyArray<SliceNotePart> = [],
): string {
  return composeExportName(meta, source, "png", slice);
}

/** The panel's heading: which field is drawn, and in what units. A GRIB
 *  panel reads as the list row does, `Temperature · 1000 hPa (K)`, with the
 *  message number left to Details (#2422); a message that states no
 *  parameter is named by its number, `Message 0`. A NetCDF or Zarr panel
 *  names its variable alone, `air (degK)`, since "message" is a GRIB word
 *  (#1038). Wherever a GRIB level's words end in a parenthesis, the units
 *  follow the name instead, so two parentheses never stand together: a
 *  message with no group (`Temperature (K) · 1000 Isobaric surface (hPa)`),
 *  and in a group a level type with no compact words (`Temperature (K) ·
 *  0.03 Ocean level defined by water density (rho) difference from
 *  near-surface to level (m)`, GRIB2 type 172) or a surface whose name ends
 *  in one
 *  (`CAPE (J kg-1) · Level of free convection (LFC)`). A soil layer or a
 *  potential vorticity surface reads compactly in a group
 *  (`Soil temperature · 0–0.1 m below ground (K)`, `Temperature · 2 PVU (K)`,
 *  #2427), so its units stand at the end. The file or store is named on the
 *  line under it.
 *
 *  Exported because the heading has to be rebuilt whenever the drawn field
 *  changes — a NetCDF panel keeps one webview and switches variables inside it
 *  — so `buildGridReadyMessage` sends a fresh one with every render. Composing
 *  it in one place keeps the live update from drifting out of step with the
 *  HTML the panel was first built with. */
export function composeTitleLine(
  meta: Pick<PanelField, "index" | "parameter" | "units"> & Partial<Pick<PanelField, "level" | "levelType" | "levelLabel">>,
  kind: FieldKind,
): string {
  const shownUnits = displayUnits(meta.units);
  const units = shownUnits ? ` (${shownUnits})` : "";
  if (kind === "variable") return (meta.parameter || `Variable ${meta.index}`) + units;
  const name = meta.parameter || `Message ${meta.index}`;
  const level = levelDescription(meta);
  if (!level) return name + units;
  return level.endsWith(")") ? `${name}${units} · ${level}` : `${name} · ${level}${units}`;
}

/** The ensemble member a GRIB message is, as a message list and the panel's
 *  heading name it (`member 7`), or `null` for a message that is no member.
 *  Two members of one field can differ in nothing else (#1395). The number is
 *  Rust's (`MessageInfo.ensembleMember`); the check is nullish, as napi sends
 *  `None` as `undefined`. */
export function memberLabel(m: Pick<MessageInfo, "ensembleMember">): string | null {
  return m.ensembleMember != null ? `member ${m.ensembleMember}` : null;
}

/** The product of a whole ensemble a GRIB2 message is, as a message list and
 *  the panel's heading name it (`Spread of all members`), or `null` for a
 *  message that is no derived forecast. An ensemble's mean and spread of one
 *  field can differ in nothing else (#1850). The words are Rust's
 *  (`MessageInfo.derivedForecast`, from Code Table 4.7); the check is
 *  nullish, as napi sends `None` as `undefined` and an older `MessageInfo` has
 *  no such key. */
export function derivedLabel(m: Pick<MessageInfo, "derivedForecast">): string | null {
  return m.derivedForecast != null ? m.derivedForecast : null;
}

/** Longest a part of a tab title may run, in code points, so a hostile name
 *  can't fill it. */
const MAX_TAB_PART = 64;

/** What a tab title drops from a name, as code point ranges: control
 *  characters, the line and paragraph separators, and the bidi embeddings,
 *  overrides and isolates, which could make `a · b.nc` read backwards. Kept
 *  as numbers so the source holds none of the characters it names. */
const TAB_TITLE_STRIP: ReadonlyArray<readonly [number, number]> = [
  [0x0000, 0x001f],
  [0x007f, 0x007f],
  [0x2028, 0x2029],
  [0x202a, 0x202e],
  [0x2066, 0x2069],
];

/** One name from the file made safe for a tab title: the `TAB_TITLE_STRIP`
 *  characters dropped, then capped at `MAX_TAB_PART` code points. */
export function cleanTitlePart(s: string | null | undefined): string {
  return Array.from(s ?? "")
    .filter((ch) => {
      const c = ch.codePointAt(0) ?? 0;
      return !TAB_TITLE_STRIP.some(([lo, hi]) => c >= lo && c <= hi);
    })
    .slice(0, MAX_TAB_PART)
    .join("");
}

/** A render panel's tab title (#1038): the field, then the file or store it
 *  comes from, `msg 0 TMP · gfs.grib2` or `air · air_v2.zarr`. The field goes
 *  first because VS Code cuts a narrow tab's title at its end. Both parts come
 *  from the file (a decoded name, a file name), so each goes through
 *  {@link cleanTitlePart}, which caps by code point so a character outside
 *  the BMP is never cut in half. VS Code shows a title as plain text, so there is
 *  nothing to escape. */
export function composeTabTitle(field: string, sourceName: string): string {
  return [cleanTitlePart(field), cleanTitlePart(sourceName)].filter((s) => !!s).join(" · ");
}

/** The band-limit note for a spectral map drawn below the truncation its
 *  message declares (#637): `"shown at T359 of T7999"`, or `null` when the map
 *  carries every wavenumber the file holds. Goes in the subtitle, which the PNG
 *  export also draws, so the note travels with the picture. The numbers are
 *  Rust's: `MessageInfo.truncation` for the panel a field opens on, and the
 *  rendered map's own `RenderedGrid.truncation` for every render after. */
export function composeTruncationNote(meta: Pick<PanelField, "truncation">): string | null {
  const t = meta.truncation;
  return t != null ? `shown at T${t.truncatedTo} of T${t.declared}` : null;
}

/** A line of the header escaped for HTML, each separator kept with the text
 *  before it by a no-break space ahead of it, as the page's script writes the
 *  line again (#1429). */
function keepSeparatorsHtml(line: string): string {
  return escapeHtml(line).replace(/ (·|›) /g, "&nbsp;$1 ");
}

/** Returns the full HTML for the render-panel webview. The DOM mounts,
 *  the script posts `ready`, the provider responds with `gridReady`
 *  carrying paint-ready RGBA, and the canvas blits it. Picker changes
 *  flow back as `rerenderRequest`.
 *
 *  When `slice` is supplied (NetCDF, #122) the panel also shows the two-tier
 *  slice picker — a variable selector, X / Y axis selectors, and one index
 *  control per non-horizontal dimension — and every `rerenderRequest` /
 *  `overlayRequest` carries the chosen {@link SliceSpec}. */
/** The line under a panel's heading before its notes: the file or store,
 *  then the field's times and ensemble member or derived forecast. Not its
 *  level, which the heading states (#2422) and the exported PNG draws right
 *  above this line. A GRIB editor sends it with each message picked from its
 *  list (#1055). The source comes first, in every format and while a message is
 *  being picked: with several panels open on twins of the same data, it is
 *  what tells them apart (#1038). */
export function composeSubBase(meta: PanelField, sourceName: string): string {
  return [sourceName, ...fieldTimeParts(meta)].filter((s) => !!s).join(" · ");
}

/** A message's level and level type in words, or the level type alone where
 *  the value says nothing more. `level` is the bare value ("300",
 *  "100 – 85") and `levelType` carries the unit and surface name ("(hPa)
 *  Isobaric level", "Cloud base level"). A surface whose value is
 *  meaningless has `level` `null` (#775), and one the decoder names in both
 *  fields (a spectral message's "Ground or water surface") is said once. */
export function levelPhrase(m: { level?: string | null; levelType?: string | null }): string | null {
  return m.level && m.level !== m.levelType
    ? [m.level, m.levelType].filter((s) => !!s).join(" ")
    : m.levelType ?? null;
}

/** A message's level as the heading and the line under it word it: its
 *  group's words where it has them, else {@link levelPhrase}. */
function levelDescription(meta: Partial<Pick<PanelField, "level" | "levelType" | "levelLabel">>): string | null {
  return meta.levelLabel || levelPhrase(meta);
}

/** A field's times and member, the ones it has: the reference time, the
 *  forecast, and the ensemble member or derived forecast. */
function fieldTimeParts(meta: PanelField): string[] {
  return [meta.referenceTime, meta.forecast, memberLabel(meta), derivedLabel(meta)]
    .filter((s): s is string => !!s);
}

/** A GRIB message's crumbs in the header's breadcrumb (#1057): the file, the
 *  message, then where it sits, `gfs.grib2 › message 0 › 500 hPa ›
 *  2024-01-01 00:00`. The page joins them ({@link composeBreadcrumb}). */
export function gribCrumbBase(meta: PanelField, sourceName: string): string[] {
  const level = levelDescription(meta) ?? "";
  return [sourceName, `message ${meta.index}`, level, ...fieldTimeParts(meta)].filter((s) => !!s);
}

export function renderImagePanelHtml(
  webview: vscode.Webview,
  meta: PanelField,
  projectionSummary: string,
  colormaps: PickerColormap[],
  combineOps: CombineOpInfo[],
  slice?: SlicePanelData,
  compareFields?: CompareFieldOption[],
  pickMessages?: CompareFieldOption[],
  // The file or store's name, which the line under the heading opens with
  // (#1038). A slice panel draws a variable; any other draws a GRIB message.
  sourceName = "",
  // The number the page sends back on every message, so the provider can tell
  // it from a page it has since replaced (#1202). See `PanelHandleGate`.
  page = 0,
  // The editor's own page (#1055): the file's contents beside the map; or
  // the view a panel opened from it starts from.
  extra: PanelExtra = {},
): string {
  const source: PanelSource = { kind: slice ? "variable" : "message", name: sourceName };
  const cspNonce = nonce();
  const csp = [
    `default-src 'none'`,
    `script-src 'nonce-${cspNonce}'`,
    `style-src ${webview.cspSource} 'unsafe-inline'`,
    `img-src ${webview.cspSource} blob: data:`,
    // The codicon font (#1056), from the folder the page's script comes from.
    `font-src ${webview.cspSource}`,
  ].join("; ");
  // A panel written while it waits for a message (#959) or a variable (#1230)
  // to be picked names none, in the heading and in what the PNG export would
  // draw.
  const picking = !!pickMessages || slice?.picking === true;
  const titleLine = pickMessages
    ? NO_MESSAGE_HEADING
    : slice?.picking === true
      ? NO_VARIABLE_HEADING
      : composeTitleLine(meta, source.kind);
  const subBase = composeSubBase(meta, source.name);
  const subLine = picking ? source.name : composeSubtitle(subBase, composeTruncationNote(meta));
  // The header's breadcrumb (#1057). A GRIB panel's trail is the file, the
  // message and where it sits; a slice panel's starts at the file or store,
  // and the page adds the variable and the slice each render draws. While a
  // pick is awaited it names the source alone.
  const crumbBase = slice ? [source.name] : gribCrumbBase(meta, source.name);
  const crumbs = picking
    ? composeBreadcrumb([source.name])
    : composeBreadcrumb(slice ? [source.name, meta.parameter] : crumbBase, [composeTruncationNote(meta)]);
  const badge = extra.badge ?? "";
  // A HEALPix grid drawn turned from the standard one says so under the
  // heading, beside the map (#2103), in Rust's words. The editor's page
  // follows each message it moves to (`PickedMessage.gridTurned`).
  const turnedNote = picking ? "" : noteLine(meta.gridTurned);
  const defaultPngName = composeDefaultPngName(meta, source);
  // Whether the overlays are offered for the field the panel is written for.
  // A slice panel then follows each slice it draws (#840).
  const placed = offersOverlays(meta.placement);
  // Which point operations the field takes, Rust's answer (#945). A slice
  // panel follows each slice it draws for these too.
  const supports: GridSupport = meta.supports ?? NO_SUPPORT;
  // The controls the field's grid can't use, which are hidden, and why
  // (#1036). A slice panel follows each slice it draws for these too. A GRIB
  // panel waiting for a message to be picked has no grid to speak for.
  const unavailable: UnavailableGroup[] = picking
    ? []
    : unavailableControls(
      {
        reprojectable: meta.reprojectable,
        placement: meta.placement,
        label: meta.grid ? meta.grid.label : null,
        supports,
      },
      // Every panel has Export CSV (#1039), so every panel can list its long
      // layout as unavailable.
      // A slice panel picks its pair from the variables (#1048).
      { arrows: (slice ? sliceVectorFields(slice) : compareFields ?? []).length >= 2, csv: true },
    );
  const hides = (key: UnavailableKey) => unavailable.some((g) => g.controls.some((c) => c.key === key));
  // The frame the Vectors row's note speaks of: the u the row starts on's,
  // which is not always the map's own (#1048). A slice panel's is known only
  // once its arrows are drawn.
  const startU = slice ? undefined : (compareFields ?? []).find((f) => f.pairsAsU);
  const pairGridRelative = slice ? false : (startU ? startU.uvRelativeToGrid : meta.uvRelativeToGrid) === true;

  // The page's script is `out/webview/render-panel.js`, built from
  // `src/webview/render-panel/` (#1809). What it needs of this panel goes in
  // a JSON block ahead of it.
  const data: PanelPageData = {
    page,
    picking,
    colormaps,
    slice: slice ?? null,
    units: meta.units || "",
    wholeNumbers: meta.wholeNumbers === true,
    titleLine,
    subBase,
    badge,
    crumbBase,
    subLine,
    sourceName: source.name,
    fieldglassVersion: fieldglassVersion(),
    defaultPngName,
    uvRelativeToGrid: pairGridRelative,
    reprojectable: meta.reprojectable,
    placed,
    supports,
    unavailable,
    pickMessages: pickMessages ?? null,
    viewer: extra.inventory !== undefined,
    seed: extra.seed ?? null,
    messageIndex: slice || picking ? null : meta.index,
    messageKey: slice || picking ? null : compareFields?.find((f) => f.index === meta.index)?.key ?? null,
    source: extra.source ?? null,
    vOffered: !slice && (compareFields ?? []).length >= 2 && !(compareFields ?? []).every((f) => f.notV),
    defaults: mapDefaults(),
    groups: extra.groups ?? null,
    opening: extra.opening === true,
  };
  const script = pageScriptTags(webview, cspNonce, "render-panel", data);
  const viewer = extra.inventory !== undefined;

  return `<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8" />
  <meta http-equiv="Content-Security-Policy" content="${csp}" />
  <title>Fieldglass render</title>
  <style>
    /* An author display rule beats the user-agent [hidden] rule, so any element
       given a display and toggled with hidden showed anyway (#1035). One rule
       here means no element needs its own override. */
    [hidden] { display: none !important; }
    body {
      font-family: var(--vscode-font-family);
      color: var(--vscode-foreground);
      background: var(--vscode-editor-background);
      padding: 1.5rem;
      margin: 0;
    }
${THEME_CONTROLS_CSS}
${codiconStyles(webview)}
    /* The map-first layout (#1054): the map and its color bar under a
       header of fixed height, the status lines and the plots under the map,
       and the controls in a drawer on the right. A panel too narrow for the
       map beside the drawer stacks the drawer under everything else, as a
       sheet at the bottom of the page. The width is the page's own, read
       as a container, so a panel dragged narrower takes it like a resize. */
    .panel-layout { container: panel / inline-size; }
    .panel-grid {
      display: grid;
      grid-template-columns: minmax(0, 1fr) auto;
      align-items: start;
      gap: 1rem;
    }
    .map-pane { min-width: 0; }
    .drawer {
      /* Inside the body's 1.5rem padding at both ends, so the drawer fits
         the window and scrolling to its last control does not scroll the
         page, and a wheel at either end of it stops there rather than
         scroll the page and the map. */
      position: sticky;
      top: 1.5rem;
      /* Whole pixels wide, so the Bounds fields, which scroll a page at a
         time, end on the drawer's edge and not a fraction past it. Wide
         enough at its narrowest for the Animate buttons on one line.
         Chromium before 125, which VS Code down to the 1.85 floor runs,
         has no round() and drops that line; the clamp() before it stands
         there, and the steps after this rule keep it whole (#2125). */
      width: clamp(18rem, 34cqi, 26rem);
      width: round(down, clamp(18rem, 34cqi, 26rem), 1px);
      max-height: calc(100vh - 3rem);
      overflow-y: auto;
      overscroll-behavior: contain;
      /* Room for the scroll bar whether or not it shows. Without it, a row
         that makes the drawer just taller than the window brings the bar
         in, the bar narrows the drawer, the narrower rows wrap onto one
         more line, and the drawer stays too tall for the bar to go when
         the row goes: ticking Arrows on and off left the Overlays row a
         line taller (vector-arrows-toggle, 1200 px). */
      scrollbar-gutter: stable;
      box-sizing: border-box;
      display: flex;
      flex-direction: column;
      gap: 0.4rem;
    }
    /* The steps start at a panel about 52.9rem wide, above the 40rem where the
       drawer goes under the map with no width of its own. */
${steppedWidthCss(".drawer", "panel", 18, 0.34, 26)}
    /* Closed, the drawer is its button, and the map takes the room. */
    .drawer.closed { width: auto; }
    .drawer-head { display: flex; justify-content: flex-end; }
    /* The way the drawer goes: a codicon chevron (#1056). */
    #drawer-toggle::after { content: ${codiconContent("chevron-right")}; ${CODICON_FONT_CSS} margin-left: 0.25em; }
    #drawer-toggle[aria-expanded="false"]::after { content: ${codiconContent("chevron-left")}; }
    @container panel (max-width: 40rem) {
      .panel-grid { grid-template-columns: minmax(0, 1fr); }
      .drawer, .drawer.closed { position: static; width: auto; max-height: none; overflow: visible; }
      .drawer-head { justify-content: flex-start; }
      #drawer-toggle::after { content: ${codiconContent("chevron-down")}; }
      #drawer-toggle[aria-expanded="false"]::after { content: ${codiconContent("chevron-right")}; }
    }
    /* One disclosure per group of controls. A section with nothing to show
       for this panel is not drawn: every row in it hidden, or, with nothing
       drawn, every row that acts on a drawn field put away (#1426). */
    .drawer-section { border-top: 1px solid var(--vscode-panel-border); padding-top: 0.3rem; width: 100%; }
    .drawer-section:first-of-type { border-top: none; padding-top: 0; }
    .drawer-section > summary {
      cursor: pointer;
      font-weight: 600;
      color: var(--vscode-foreground);
      padding: 0.1rem 0;
    }
    .drawer-section > summary:focus-visible { ${FOCUS_RING_CSS} }
    .section-body {
      display: flex;
      flex-direction: column;
      align-items: flex-start;
      gap: 0.5rem;
      padding: 0.35rem 0 0.2rem;
    }
    .drawer-section:not(:has(> .section-body > :not([hidden]))) { display: none; }
    /* The header above the map holds the same height whatever it says, so
       nothing in it moves the map (#1054): each line is one line high, cut
       short with an ellipsis where the panel is too narrow (its whole text
       is its tooltip), and the "Not available" line keeps its room while it
       is not shown. */
    .panel-header { height: calc(1.35 * (1.1rem + 0.85rem + 0.8rem + 0.8rem) + 3 * 0.2rem); margin-bottom: 0.6rem; }
    .panel-header > * { line-height: 1.35; height: 1lh; margin: 0 0 0.2rem 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
    h1 { font-size: 1.1rem; }
    /* The breadcrumb (#1057) stands where the line under the heading stood,
       one line high: the format badge, then the trail. */
    .breadcrumb { color: var(--vscode-descriptionForeground); font-size: 0.85rem; }
    .format-badge {
      display: inline-block;
      padding: 0 0.35em;
      margin-right: 0.2em;
      border-radius: 2px;
      font-size: 0.75rem;
      line-height: 1.3;
      vertical-align: 0.05em;
      color: var(--vscode-badge-foreground);
      background: var(--vscode-badge-background);
    }
    .grid-note { color: var(--vscode-descriptionForeground); font-size: 0.85rem; font-style: italic; }
    .projection { color: var(--vscode-descriptionForeground); font-size: 0.8rem; }
    /* The controls this grid can't use (#1036), right under the caption it
       qualifies: collapsed to one line, opened for the reasons, which open
       over the map rather than push it down. */
    .panel-header > .unavailable { color: var(--vscode-descriptionForeground); font-size: 0.8rem; margin-bottom: 0; position: relative; overflow: visible; }
    .unavailable summary { cursor: pointer; overflow: hidden; text-overflow: ellipsis; }
    .unavailable summary:focus-visible { ${FOCUS_RING_CSS} }
    .unavailable ul {
      position: absolute;
      z-index: 3;
      left: 0;
      top: 100%;
      max-width: min(40rem, 100%);
      margin: 0.25rem 0 0;
      padding: 0.35rem 0.6rem 0.35rem 1.6rem;
      white-space: normal;
      line-height: normal;
      background: var(--vscode-editorWidget-background, var(--vscode-editor-background));
      border: 1px solid var(--vscode-editorWidget-border, var(--vscode-panel-border));
    }
    .picker-note { display: block; color: var(--vscode-descriptionForeground); font-size: 0.8rem; margin-top: 0.25rem; }
    /* A color range Rust refused (#1155): the field it names, and why. */
    input[aria-invalid="true"] { outline: 1px solid var(--vscode-inputValidation-errorBorder); outline-offset: -1px; }
    #range-note { color: var(--vscode-errorForeground); }
    /* The status line and the probe readout hold one line's height (1lh)
       empty or full, so neither moves the map when a render clears or
       writes it (#1228): 1.1em was shorter than the line. */
    .status-strip { margin-top: 0.5rem; }
    #status { font-size: 0.85rem; margin-bottom: 0.75rem; min-height: 1lh; }
    .contour-status {
      font-size: 0.85rem;
      color: var(--vscode-editorWarning-foreground);
      margin-top: -0.5rem;
      margin-bottom: 0.5rem;
    }
    .contour-status:empty { display: none; }
    #export-status { font-size: 0.85rem; margin-bottom: 0.5rem; overflow-wrap: anywhere; }
    #export-status:empty { display: none; }
    /* A line cleared by a render keeps its room (#1255). */
    .contour-status.kept-room:empty, #export-status.kept-room:empty { display: block; }
    /* Under 40rem the lines sit between the map and the drawer, so a line
       that came and went would move the drawer, switch and all (#2685).
       There each holds a line while its feature is available, empty when
       it has nothing to say; a feature ruled out for the field hides its
       line (controlStates). After the rules above: a container query adds
       no specificity, so it must come later to win. */
    @container panel (max-width: 40rem) {
      .contour-status:empty, #export-status:empty { display: block; }
      .contour-status, #export-status { min-height: 1lh; }
    }
    /* The Vectors row holds the height of its longest wording, so the arrow
       label and key note changing with a zoom never move the map (#1309). */
    #vector-fieldset.kept-room { align-content: flex-start; }
    /* An empty note in a toolbar row takes no room. In the flow it is a
       zero-width item that still wraps to a line of its own when the row is
       full, and that line, its gap and its margin were an empty line under
       the Vectors row (#1843). Out of the flow rather than display: none, so
       the live notes stay where a screen reader listens for them. */
    .toolbar fieldset > .picker-note:empty { position: absolute; margin: 0; }
    #export-status.failed { color: var(--vscode-editorWarning-foreground); }
    /* Room for both lines, the reading and how it was obtained (#1973), so
       the first click does not push the plots down. */
    .probe-readout {
      font-size: 0.85rem;
      font-variant-numeric: tabular-nums;
      min-height: 2lh;
      margin-top: -0.5rem;
      margin-bottom: 0.5rem;
      color: var(--vscode-descriptionForeground, inherit);
    }
    .probe-readout > span { display: block; }
    .plot-toggle { display: inline-block; font-size: 0.85rem; margin: 0 0.75rem 0.35rem 0; color: var(--vscode-descriptionForeground, inherit); }
    .line-panel { margin: 0 0 0.75rem; }
    .line-axis { font-size: 0.85rem; color: var(--vscode-descriptionForeground, inherit); }
    .line-plot {
      display: block;
      width: 100%;
      height: 160px;
      margin-top: 0.35rem;
      border: 1px solid var(--vscode-panel-border);
      color: var(--vscode-charts-blue, var(--vscode-foreground));
    }
    .line-plot .rule { stroke: var(--vscode-descriptionForeground, currentColor); stroke-dasharray: 3 3; opacity: 0.7; }
    .line-plot .axis-label { fill: var(--vscode-descriptionForeground, currentColor); font-size: 10px; font-variant-numeric: tabular-nums; }
    .line-plot .axis { stroke: var(--vscode-descriptionForeground, currentColor); fill: none; opacity: 0.6; }
    /* A vertical profile (#1043) stands upright, so it is given the height. */
    .line-plot.profile { height: 280px; max-width: 420px; }
    .line-caption {
      font-size: 0.8rem;
      font-variant-numeric: tabular-nums;
      color: var(--vscode-descriptionForeground, inherit);
      margin-top: 0.2rem;
    }
    .canvas-wrap { cursor: crosshair; }
    .render-area {
      display: flex;
      align-items: flex-start;
      gap: 0.75rem;
    }
    /* The image canvas and the vector overlay share one positioned box so the
       overlay sits exactly on top. The image is pixel-upscaled; the overlay is
       a crisp vector layer drawn at display resolution (see drawOverlay). */
    .canvas-wrap { position: relative; flex: 1 1 auto; display: flex; overflow: hidden; }
    .canvas-wrap.dragging { cursor: grabbing; }
    /* An image that would be taller than most of the page at the panel's
       width (#1226, #1252) is drawn as tall as that, its width following its
       aspect, rather than across the panel's width, which would make it
       several screens tall. blit() sets --drawn-aspect, the image's width
       over its height as drawn. The wrapper is capped, not the canvas, so it
       shrinks with the image and the overlay still covers only the image.
       The 2px is the canvas's border, so every capped image is the same
       height whatever its aspect. Unset, before the first image, the cap is
       dropped. */
    .canvas-wrap { max-width: calc(80vh * var(--drawn-aspect) + 2px); }
    /* The three buttons wrap among themselves where the row is too narrow for
       them side by side, rather than run past the toolbar's edge (#1841). */
    .zoom-buttons { display: inline-flex; flex-wrap: wrap; gap: 0.25rem; max-width: 100%; margin-left: 0.5rem; white-space: nowrap; }
    /* A button that is a codicon (#1056): the icon in the middle of it, the
       button the width of the transport buttons. */
    .icon-button { display: inline-flex; align-items: center; justify-content: center; min-width: 2rem; vertical-align: middle; }
    /* Bounds' Manual fields show on Manual. A wheel or a drag ticks Manual
       and shows them in the middle of the gesture (#1228); they are in the
       drawer, beside or under the map, so the map stays where it is when
       they do (#1054). They follow the zoom buttons.
       They stay on one line however narrow the panel (#1429): lat [min] –
       [max] and lon [min] – [max],
       side by side where both pairs fit (beside the zoom buttons if there is
       room, else on a line of their own), and one pair to a page where they
       do not. The line then scrolls a page at a time (Tab, or the wheel
       over a focused field), and fades at an edge with more beyond it.
       Whether both pairs fit is measured, not assumed (the page's font sets
       it): the script sets --bounds-need to their least width and the
       paged class when the line is narrower. The line sits in a wrapper
       that takes its place in the row and draws a chevron in the clear end
       of a page while there is more that way: on the line itself the mask
       would erase it and it would scroll away. */
    .bounds-wrap {
      position: relative;
      display: flex;
      flex: 1 1 auto;
      min-width: min(100%, var(--bounds-need, 23rem));
      max-width: 100%;
    }
    .bounds-wrap::before, .bounds-wrap::after {
      content: none;
      position: absolute;
      top: 50%;
      transform: translateY(-50%);
      color: var(--vscode-descriptionForeground);
      pointer-events: none;
      line-height: 1;
    }
    .bounds-wrap::before { left: 0.3rem; }
    .bounds-wrap::after { right: 0.3rem; }
    .bounds-wrap::before, .bounds-wrap::after { ${CODICON_FONT_CSS} }
    .bounds-wrap:has(> #bounds-manual-fields.fade-left:not([hidden]))::before { content: ${codiconContent("chevron-left")}; }
    .bounds-wrap:has(> #bounds-manual-fields.fade-right:not([hidden]))::after { content: ${codiconContent("chevron-right")}; }
    #bounds-manual-fields {
      display: flex;
      flex: 1 1 auto;
      min-width: 0;
      max-width: 100%;
      align-items: center;
      gap: 0.5rem;
      overflow-x: auto;
      overflow-y: hidden;
      scrollbar-width: none;
      scroll-snap-type: x mandatory;
      --fade-l: 0px;
      --fade-r: 0px;
      -webkit-mask-image: linear-gradient(to right, transparent, #000 var(--fade-l), #000 calc(100% - var(--fade-r)), transparent);
      mask-image: linear-gradient(to right, transparent, #000 var(--fade-l), #000 calc(100% - var(--fade-r)), transparent);
    }
    #bounds-manual-fields.fade-left { --fade-l: 1.5rem; }
    #bounds-manual-fields.fade-right { --fade-r: 1.5rem; }
    .bounds-pair { display: inline-flex; align-items: center; gap: 0.2rem; flex: 1 1 auto; min-width: 0; scroll-snap-align: start; box-sizing: border-box; }
    .bounds-axis, .bounds-dash { white-space: nowrap; }
    /* Wide enough for eight characters and the caret, so a value as the
       page fills it in (-180.000) or as one is typed (-179.999) shows whole
       (#1429). The step arrows are dropped: they kept their width while
       hidden, and the arrow keys still step. */
    .toolbar .bounds-pair input[type="number"] { width: calc(8ch + 2px); min-width: calc(8ch + 2px); max-width: 6rem; flex: 1 1 auto; padding-inline: 0.2rem; }
    .bounds-pair input[type="number"]::-webkit-inner-spin-button,
    .bounds-pair input[type="number"]::-webkit-outer-spin-button { -webkit-appearance: none; margin: 0; }
    /* Too narrow for both pairs: a pair to a page, its fields sharing it,
       and the page's end left clear for the fade, so the fade never dims a
       field. */
    #bounds-manual-fields.paged .bounds-pair { flex: 0 0 100%; }
    #bounds-manual-fields.paged .bounds-pair:not(:last-child) { padding-inline-end: 1.5rem; }
    #bounds-manual-fields.paged .bounds-pair:not(:first-child) { padding-inline-start: 1.5rem; }
    .toolbar #bounds-manual-fields.paged .bounds-pair input[type="number"] { max-width: none; }
    /* The same for the older Chromium of an older VS Code, which has no
       scrollbar-width: there the webview's own scroll bar would add its
       height to the line. */
    #bounds-manual-fields::-webkit-scrollbar { display: none; }
    canvas#canvas {
      max-width: 100%;
      height: auto;
      image-rendering: pixelated;
      background: var(--vscode-editor-background);
      border: 1px solid var(--vscode-panel-border);
      flex: 1 1 auto;
    }
    /* A picture a failed or refused render left on screen (#1509) is faded,
       and says over itself that it is the last one drawn. Over the image, not
       above it, so the map does not move when it shows (#1228). */
    .canvas-wrap.kept canvas { opacity: 0.4; }
    .kept-note {
      position: absolute;
      left: 0;
      right: 0;
      top: 0;
      padding: 0.3rem 0.5rem;
      font-size: 0.85rem;
      color: var(--vscode-editorWarning-foreground);
      background: var(--vscode-editor-background);
      border: 1px solid var(--vscode-editorWarning-foreground);
      pointer-events: none;
    }
    canvas#overlay {
      position: absolute;
      left: 0;
      top: 0;
      width: 100%;
      height: 100%;
      box-sizing: border-box;
      border: 1px solid transparent;
      pointer-events: none;
    }
    .colorbar-wrap {
      position: relative;
      /* As tall as the image beside it (#1054), never taller (#1393):
         fitColorbar sets --image-h to the image's height, and the width
         the bar's layout needs. */
      height: var(--image-h, 320px);
      flex: 0 0 auto;
      font-size: 0.75rem;
    }
    /* The bar is drawn onto this canvas by paintColorbar, the paint Export
       PNG draws it with too (#1064), in the colors of the Rust colormap
       registry, so it cannot drift from the colors the grid is painted
       with. */
    #cb-canvas { position: absolute; left: 0; top: 0; }
    /* The bar's words, laid over the canvas where it draws them and
       unseen: a screen reader reads them, and a selection copies them
       (#1390). Forced colors (Windows high contrast) would paint them
       over the canvas's own words, so they keep their transparency. */
    .cb-word {
      position: absolute;
      color: transparent;
      white-space: nowrap;
      forced-color-adjust: none;
    }
    .cb-word::selection { color: transparent; background: var(--vscode-editor-selectionBackground, Highlight); }
    /* The caption runs up the bar, as the canvas draws it. */
    .cb-caption { writing-mode: vertical-rl; transform: rotate(180deg); text-align: center; overflow: hidden; }
    /* Said to a screen reader only: the triangles past the ramp's ends. */
    .cb-marker {
      position: absolute;
      width: 1px; height: 1px;
      overflow: hidden;
      clip-path: inset(50%);
      white-space: nowrap;
    }
    .contour-key-line {
      display: block;
      overflow-wrap: anywhere;
    }
    .contour-key-sep {
      display: none;
    }
    .contour-key {
      flex: 0 1 auto;
      /* Wide enough for "Contours", the longest word the key always has, so
         a narrow panel breaks the key between words and not inside one
         (#1677). A longer token (a long number, a long unit) still splits. */
      min-width: 5.5em;
      max-width: 40%;
      align-self: flex-start;
      font-size: 0.75rem;
      color: var(--vscode-descriptionForeground);
    }
    .palette-note {
      font-size: 0.75rem;
      color: var(--vscode-descriptionForeground);
    }
    /* With no note to show, the note keeps the room a difference's note
       takes, unseen and unread, so Compare's switch moves nothing (#2685). */
    .palette-note:empty::after { content: attr(data-room); visibility: hidden; }
    /* The toolbar stacks its control groups vertically: the projection pickers
       on the first row, then one row each for Color Range, Bounds, and Overlay.
       Giving every group its own row is what keeps the layout stable — a group's
       Manual inputs (the Bounds row alone has four lat/lon fields) expand into
       that row's own free width and at worst wrap within it, so they never
       reshuffle the other groups the way a single shared wrap-row did. */
    .toolbar {
      display: flex;
      flex-direction: column;
      align-items: flex-start;
      gap: 0.5rem;
      padding: 0.5rem 0.75rem;
      border: 1px solid var(--vscode-panel-border);
      border-radius: 3px;
      background: var(--vscode-editorWidget-background, transparent);
      font-size: 0.85rem;
    }
    /* One row of the toolbar: lay its controls out horizontally, wrapping
       within the row only when the window is too narrow to hold them. */
    .toolbar-row {
      display: flex; align-items: center; flex-wrap: wrap;
      gap: 0.5rem 1.25rem;
      max-width: 100%;
    }
    /* A row is never wider than the toolbar (#1429). A fieldset is at least
       as wide as its widest piece unless told otherwise, so the Overlay row
       ran past the toolbar's edge in a narrow panel and took Lakes with it. */
    .toolbar fieldset {
      display: flex; align-items: center; flex-wrap: wrap; gap: 0.5rem;
      border: none; padding: 0; margin: 0;
      min-width: 0; max-width: 100%;
    }
    .toolbar legend {
      padding: 0;
      font-size: 0.8rem;
      color: var(--vscode-descriptionForeground);
    }
    /* A label's text and its control stay together: nowrap keeps a name such
       as "Y axis (rows)" from breaking word by word beside its select in a
       narrow panel (#1393). The row itself wraps between labels. */
    .toolbar label { display: inline-flex; align-items: center; gap: 0.25rem; white-space: nowrap; max-width: 100%; }
    /* A picker whose choices are long (a GRIB message's name) is no wider
       than the row it is in: it shrinks, cutting its shown choice short,
       rather than pushing past the toolbar's edge (#1429). Its list still
       shows every choice whole. */
    .toolbar select { max-width: 100%; min-width: 0; }
    /* The azimuthal center groups (orthographic center lon/lat, polar
       hemisphere + central meridian) bundle their fields in a span so
       controlStates can hide the whole group; inline-flex spaces the
       fields like the other groups. */
    .toolbar-row > span { display: inline-flex; align-items: center; flex-wrap: wrap; gap: 0.5rem 1rem; }
    /* A setting that only matters while its switch is on (the graticule
       spacing, the contour interval and "only", the arrows' components and
       spacing, Field B, the Manual range and bounds) stays where it is,
       dimmed and keeping its value, while the switch is off (controlStates,
       #2685), so no switch changes the drawer's height. Only what can never
       apply to the field is hidden (#1036). Each group is a fieldset with no
       box of its own; a legend in it (the Arrows box, Field B's name) is
       floated, so it is not drawn as the fieldset's caption but laid out
       with the group's items, the first of them, and it is still the
       fieldset's first legend, which keeps the Arrows box usable while the
       rest is disabled. */
    .toolbar fieldset.dep { margin: 0; min-width: 0; gap: 0.25rem 0.5rem; }
    /* No box of its own, but Field B's steppers keep their rule and tint
       (.compare-b). */
    .toolbar fieldset.dep:not(.compare-b) { border: none; padding: 0; }
    .toolbar .dep > legend {
      float: left;
      display: flex;
      align-items: center;
      padding: 0;
      margin: 0;
      font-size: inherit;
      color: inherit;
    }
    /* Dimmed in the theme's disabled color, not by opacity, so the kept
       values stay readable. That color alone reads about 2:1 on Light
       Modern's drawer, so a third of the text color is mixed in, which
       brings each of the four default themes to at least 3:1
       (dimmed-contrast.test.ts). The Arrows box in the group's legend is
       not dimmed: it is live. */
    .toolbar, .key-placeholder {
      --dimmed-foreground: color-mix(in srgb, var(--vscode-disabledForeground), var(--vscode-foreground) 35%);
    }
    .toolbar .dep:disabled > :not(.dep-trigger),
    .toolbar .dep:disabled > :not(.dep-trigger) *,
    .toolbar [role="group"][aria-disabled="true"],
    .toolbar [role="group"][aria-disabled="true"] *,
    .key-placeholder {
      color: var(--dimmed-foreground);
    }
    .toolbar .dep:disabled > select, .toolbar .dep:disabled > input,
    .toolbar .dep:disabled > :not(.dep-trigger) select, .toolbar .dep:disabled > :not(.dep-trigger) input,
    .toolbar [role="group"][aria-disabled="true"] input {
      opacity: 1;
      color: var(--dimmed-foreground);
      border-color: var(--dimmed-foreground);
      cursor: default;
    }
    .toolbar .dep:disabled input[type="range"]::-webkit-slider-thumb {
      background-color: var(--dimmed-foreground);
      border-color: var(--dimmed-foreground);
    }
    .toolbar .dep:disabled input[type="range"]::-webkit-slider-runnable-track { border-color: var(--dimmed-foreground); }
    /* A note kept in its place while its switch is off, showing nothing. */
    .toolbar [data-blank] { visibility: hidden; }
    /* One overlay layer per group: its toggle, then its color and line weight.
       Keeping the three together stops the row from reading as a loose pile of
       inputs when five layers sit side by side. */
    .overlay-layer {
      display: inline-flex;
      align-items: center;
      flex-wrap: wrap;
      gap: 0.25rem;
      margin-right: 0.6rem;
      max-width: 100%;
    }
    /* As specific as the number-field rule below, which would otherwise make
       every line weight 7rem wide (#1429). */
    .toolbar input[type="number"].layer-width { width: 3.5rem; }
    /* Framed and filled as every color well is (THEME_CONTROLS_CSS). */
    .toolbar .layer-color {
      width: 1.6rem;
      height: 1.3rem;
    }
    /* A number box gives up width before it runs past its row: at VS Code's
       narrowest editor width the contour interval box ended 15 px past the
       toolbar's edge (#1841). The max-width takes the box's own padding and
       border (0.3rem and 1px a side) off its row. */
    .toolbar input[type="number"] {
      width: 7rem;
      min-width: 2.5rem;
      max-width: calc(100% - 0.6rem - 2px);
      background: var(--vscode-input-background);
      color: var(--vscode-input-foreground);
      border: 1px solid var(--vscode-input-border, transparent);
      padding: 0.1rem 0.3rem;
      font-family: inherit;
      font-size: inherit;
    }
    /* The Manual color range's min and max boxes wrap with the row and shrink
       to it, as the contour interval does (#1841). */
    /* Read by a screen reader, not drawn (#1059). */
    .visually-hidden {
      position: absolute; width: 1px; height: 1px; padding: 0; margin: -1px;
      overflow: hidden; clip: rect(0, 0, 0, 0); white-space: nowrap; border: 0;
    }
    #range-manual-fields { display: inline-flex; flex-wrap: wrap; align-items: center; gap: 0.5rem; max-width: 100%; min-width: 0; }
    /* The ring every control shows (#1059), rather than the 1px line inside
       the box, which the box's own border could hide. */
    .toolbar input[type="number"]:focus-visible {
      ${FOCUS_RING_CSS}
    }
    /* The steppers of a slice (NetCDF, Zarr) and a GRIB group's sliders
       (#2293) are one compact control each (owner decision on #2293,
       question 2, #2309): two lines, its name, value and place on the first
       and the slider across the second, so three take about half the height
       they did. Each is a line of its own, so no separator joins them. */
    /* max-width: a stepper row (Field A, Field B and a section's) never
       grows past the toolbar row it sits in (#1729). */
    .toolbar .slice-steppers { display: flex; flex-direction: column; align-items: stretch; flex: 1 1 100%; gap: 0.35rem; min-width: 0; max-width: 100%; box-sizing: border-box; }
    .toolbar .slice-steppers:empty { display: none; }
    /* As specific as the label rule above. The slider stays the label's
       first control, which the label names (#1059); its order draws it on a
       line of its own under the name. The first line wraps rather than
       overflow: in a narrow panel the number box and the range go under
       the name and coordinate, never past the toolbar (#1729). */
    .toolbar label.slice-index {
      display: flex;
      flex-wrap: wrap;
      align-items: baseline;
      column-gap: 0.4rem;
      row-gap: 1px;
      white-space: normal;
      width: 100%;
      max-width: 100%;
      box-sizing: border-box;
    }
    .slice-index > .slice-name { order: 0; }
    .slice-index > .slice-coord { order: 1; flex: 1 1 auto; min-width: 0; }
    .slice-index > input[type="number"] { order: 2; }
    .slice-index > .slice-len { order: 3; }
    .slice-index > input[type="range"], .slice-index > .group-slider { order: 4; flex: 1 0 100%; align-self: center; }
    .slice-index > .slice-note { order: 5; flex: 1 0 100%; }
    /* A stepper's name and its range are each kept whole, so in a narrow
       panel the line breaks in the coordinate, never inside one of them
       (#1393). */
    .slice-index .slice-name, .slice-index .slice-len { white-space: nowrap; }
    /* A coordinate, or a note beside it, stays whole as long as the row has
       the room for it on a line of its own. A long one, such as "0 minutes
       since 1870-01-01 00:00" in a 200 px panel, breaks at its spaces rather
       than run off the page (#1729). */
    .slice-index .slice-coord, .slice-index .slice-note { max-width: 100%; white-space: normal; }
    /* A word of a coordinate or note is kept whole (#1841). */
    .slice-word { white-space: nowrap; }
    .slice-coord { font-variant-numeric: tabular-nums; }
    .slice-coord:empty { display: none; }
    /* What a variable or an axis is shown without, or why a time is a number
       (#1604): quieter than the controls, and gone when there is nothing to
       say. */
    .slice-note { color: var(--vscode-descriptionForeground); }
    .slice-note:empty { display: none; }
    /* Field B's steppers (#1041): set apart from Field A's by a rule and a
       tint, so with the main steppers scrolled away they are not taken for
       the panel's own slice. The tint is the rule's own orange over whatever
       the toolbar is (the toolbar is already the editor-widget color, so that
       token shows nothing here, #1390). High Contrast also draws a
       border: --vscode-contrastBorder is defined only there. As specific
       as the toolbar's fieldset rule, which it must beat now that the
       steppers are a fieldset (#2685). */
    .toolbar .compare-b {
      padding: 0.15rem 0.5rem;
      border: 1px solid var(--vscode-contrastBorder, transparent);
      border-left: 3px solid var(--vscode-charts-orange);
      background: color-mix(in srgb, var(--vscode-charts-orange) 16%, transparent);
    }
    /* A range input is ~129 px wide of its own accord, which in a panel under
       about 330 px pushed the number box and everything after it off the
       page (#1729). It takes its line's whole width instead. */
    .slice-index input[type="range"] { width: 100%; min-width: 3rem; margin: 0; }
    .slice-index input[type="number"] { width: 4.5rem; }
    .slice-len { color: var(--vscode-descriptionForeground); font-size: 0.8rem; }
    /* A GRIB group's sliders (#2293): the NetCDF steppers' look, with a
       mark per value drawn on the track, hollow where the group has no
       message, so a gap is seen before it is stepped onto. The marks are
       the track, laid between the thumb's two end places (6 px in from each
       end): each runs halfway to its neighbors, so it sits under the
       thumb's place for its value, and the two end ones are half as long. */
    .group-label { font-weight: 600; overflow-wrap: anywhere; flex-basis: 100%; }
    .group-label:empty { display: none; }
    .group-slider { position: relative; display: block; min-width: 3rem; }
    .group-slider input[type="range"] { position: relative; z-index: 1; display: block; width: 100%; margin: 0; }
    .group-slider input[type="range"]::-webkit-slider-runnable-track { background-color: transparent; border-color: transparent; }
    .group-marks {
      position: absolute; z-index: 0; top: 50%; left: 6px; right: 6px; height: 4px; margin-top: -2px;
      display: flex; gap: 1px; pointer-events: none;
    }
    .group-marks > i:first-child, .group-marks > i:last-child { flex-grow: 0.5; }
    .group-marks > i { flex: 1 1 0; background: var(--vscode-descriptionForeground); opacity: 0.6; border-radius: 1px; }
    .group-marks > i.gone { background: transparent; box-shadow: inset 0 0 0 1px var(--vscode-descriptionForeground); opacity: 0.6; }
    .group-marks > i.here { opacity: 1; background: var(--vscode-focusBorder, var(--vscode-foreground)); }
    .slice-coord.missing { color: var(--vscode-errorForeground); }
    /* Cross-section axes (#171): two rails of absolutely-placed labels, one
       down the left of the image and one under it, so a label sits at the
       fraction of the image its index does. */
    .plot-wrap { display: flex; flex-direction: column; flex: 1 1 auto; min-width: 0; }
    .plot-row { display: flex; align-items: stretch; min-width: 0; }
    .axis-rail {
      position: relative;
      color: var(--vscode-descriptionForeground);
      font-size: 0.75rem;
      font-variant-numeric: tabular-nums;
    }
    /* The Y rail gives up room before the image does (#1529): 6.5rem where
       the row has it, or as wide as its widest label up to 12rem (--rail-y,
       #1925), down to 2rem, keeping the image 4rem of the row.
       The percentage is of the row's width, the same for the X rail's
       indent below. */
    .axis-y { width: clamp(2rem, 100% - 4rem, var(--rail-y, 6.5rem)); flex: 0 0 auto; }
    .axis-y span { position: absolute; right: 0.35rem; transform: translateY(-50%); white-space: nowrap; }
    .axis-x { height: 1.1rem; margin-left: clamp(2rem, 100% - 4rem, var(--rail-y, 6.5rem)); }
    .axis-x span { position: absolute; transform: translateX(-50%); white-space: nowrap; }
    /* Under the image, in line with it, while that leaves the caption 14rem;
       narrower, it moves left under the Y rail's labels, down to none of the
       rail's indent, so a narrow panel has room for its pieces (#1429). */
    .axis-caption {
      margin-left: min(var(--rail-y, 6.5rem), max(0px, 100% - 14rem));
      /* The room under the color bar is the caption's too (#1529): fitColorbar
         sets --cb-w to the bar's column, which the caption runs under, so a
         narrow panel does not break a unit such as (degrees_north). */
      margin-right: calc(-1 * var(--cb-w, 0px));
      color: var(--vscode-descriptionForeground);
      font-size: 0.78rem;
    }
    /* A piece (an axis's name, or its unit) breaks only if it is wider than
       the whole caption, and then anywhere, rather than running past the
       edge. */
    .axis-caption-piece { display: inline-block; max-width: 100%; overflow-wrap: break-word; }
    .axis-caption-dot { white-space: nowrap; }
    /* A date in the caption's span is kept whole (#1529). */
    .axis-caption-run { white-space: nowrap; }
    /* Every button on the panel takes the theme's secondary button colors
       (#1118): Export, the transport row and the zoom buttons. Without this
       a dark theme draws the browser's light-gray default. In a
       high-contrast theme the border is the theme's contrast border. */
    button {
      background: var(--vscode-button-secondaryBackground, var(--vscode-button-background));
      color: var(--vscode-button-secondaryForeground, var(--vscode-button-foreground));
      border: 1px solid var(--vscode-button-border, var(--vscode-contrastBorder, transparent));
      padding: 0.15rem 0.6rem;
      cursor: pointer;
      font-family: inherit;
      font-size: inherit;
      border-radius: 2px;
    }
    button:hover:not(:disabled) {
      background: var(--vscode-button-secondaryHoverBackground, var(--vscode-button-hoverBackground));
    }
    button:focus-visible {
      ${FOCUS_RING_CSS}
    }
    button:disabled { opacity: 0.4; cursor: default; }
    /* What the panel is drawing, with Cancel (#1060). Fixed in the corner so
       it moves nothing on the page, and shown 80 ms after it is asked for, so
       a quick answer does not flash it (under 100 ms reads as instant). The
       bar runs without end: a native call reports no progress. */
    .busy {
      position: fixed;
      top: 0.4rem;
      right: 0.4rem;
      z-index: 10;
      display: flex;
      align-items: center;
      gap: 0.5rem;
      padding: 0.25rem 0.5rem;
      background: var(--vscode-editorWidget-background, var(--vscode-editor-background));
      color: var(--vscode-editorWidget-foreground, var(--vscode-foreground));
      border: 1px solid var(--vscode-editorWidget-border, var(--vscode-contrastBorder, transparent));
      border-radius: 2px;
      font-size: 0.85rem;
      animation: busy-in 0s 80ms both;
    }
    @keyframes busy-in { from { visibility: hidden; } to { visibility: visible; } }
    .busy-bar {
      position: relative;
      width: 4rem;
      height: 2px;
      overflow: hidden;
      background: var(--vscode-editorWidget-border, var(--vscode-widget-border, transparent));
    }
    .busy-bar::after {
      content: "";
      position: absolute;
      inset: 0;
      width: 40%;
      background: var(--vscode-progressBar-background, var(--vscode-focusBorder));
      animation: busy-run 1.2s linear infinite;
    }
    @keyframes busy-run { from { transform: translateX(-100%); } to { transform: translateX(250%); } }
    /* Still, as a full bar, where motion is to be kept down: the system's
       setting, or VS Code's own (workbench.reduceMotion), which a page sees
       as the body's vscode-reduce-motion class (#1056). */
    @media (prefers-reduced-motion: reduce) { .busy-bar::after { animation: none; width: 100%; } }
    body.vscode-reduce-motion .busy-bar::after { animation: none; width: 100%; }
    /* The transport buttons hold drawn icons (#1042), not font glyphs, so
       every icon is the same size and sits in the middle of its button. Play
       holds both play and pause and shows one, so it keeps its size as they
       swap. */
    /* The five buttons sit close, as one control, so they stay on one line
       in the drawer's narrower column (#1054). */
    .toolbar-row > span.animate-transport { column-gap: 0.4rem; }
    .animate-transport button {
      min-width: 2rem;
      display: inline-flex;
      align-items: center;
      justify-content: center;
      vertical-align: middle;
    }
    .transport-icon { display: block; flex: 0 0 auto; width: 1.2em; height: 1.2em; }
    #anim-play .icon-pause, #anim-play.playing .icon-play { display: none; }
    #anim-play.playing .icon-pause { display: block; }
${viewer ? INVENTORY_CSS : ""}
  </style>
</head>
<body>
${viewer ? `<div class="viewer-frame"><div class="viewer" id="viewer">\n${extra.inventory}\n` : ""}<div class="panel-layout" id="panel-layout">
<div class="panel-grid">
<main class="map-pane" id="map-pane">
  <header class="panel-header" id="panel-header">
    <div class="breadcrumb" id="breadcrumb" role="group" aria-label="Where the field comes from"><span class="format-badge" id="format-badge"${badge ? "" : " hidden"}>${escapeHtml(badge)}</span> <span class="crumbs" id="crumbs">${keepSeparatorsHtml(crumbs)}</span></div>
    <h1 id="title-line">${escapeHtml(titleLine)}</h1>
    <div class="grid-note" id="grid-turned-note" role="note"${turnedNote ? "" : " hidden"}>${escapeHtml(turnedNote)}</div>
    <div class="projection" id="projection-summary">${pickMessages ? "" : escapeHtml(projectionSummary)}</div>
    <details class="unavailable" id="unavailable"${unavailable.length === 0 ? " hidden" : ""}>${unavailableHtml(unavailable)}</details>
  </header>
  <!-- The map comes first, under the header, and nothing is ever put above
       it (#1054): the status lines, the plots and the controls are all after
       it, so whatever they do the map stays where it is. -->
  <div class="render-area" id="render-area">
    <div class="plot-wrap" id="plot-wrap">
      <div class="plot-row">
        <div class="axis-rail axis-y" id="axis-y" hidden></div>
        <div class="canvas-wrap">
          <!-- The picture is the map's; a screen reader is given its name
               and a summary of the field (#1059). The summary is a hidden
               sibling, not the canvas's content, which a role="img" makes
               presentational. The overlay draws on the same picture, so it
               says nothing of its own. -->
          <canvas id="canvas" width="320" height="320" role="img" aria-label="${escapeHtml(composeMapLabel(null))}" aria-describedby="map-summary"></canvas>
          <canvas id="overlay" aria-hidden="true"></canvas>
          <p id="map-summary" class="visually-hidden"></p>
          <div class="kept-note" id="kept-note" role="status" hidden>${escapeHtml(KEPT_PICTURE_NOTE)}</div>
        </div>
      </div>
      <div class="axis-rail axis-x" id="axis-x" hidden></div>
      <div class="axis-caption" id="axis-caption" hidden></div>
    </div>
    <!-- Under Contours "only" this stands in for the color bar (#1463). -->
    <div class="contour-key" id="contour-key" hidden></div>
    <!-- Hidden until an image with a range is drawn: a page whose first
         render fails has no range to show (#1053), as a field with no values
         has none (#871). -->
    <!-- The bar is drawn on the canvas; the words after it are the bar's
         own, laid over it, for a screen reader and a copy (#1064). -->
    <div class="colorbar-wrap" id="colorbar" role="group" aria-label="Color bar" hidden>
      <canvas id="cb-canvas" width="0" height="0" aria-hidden="true"></canvas>
      <span class="cb-word cb-caption" id="cb-caption"></span>
      <span class="cb-marker" id="cb-above" hidden>${escapeHtml(COLORBAR_ABOVE_TEXT)}</span>
      <span class="cb-word" id="cb-max">—</span>
      <span id="cb-ticks"></span>
      <span class="cb-word" id="cb-min">—</span>
      <span class="cb-marker" id="cb-below" hidden>${escapeHtml(COLORBAR_BELOW_TEXT)}</span>
      <span class="cb-word" id="cb-nodata" hidden>${escapeHtml(NO_DATA_LABEL)}</span>
    </div>
  </div>
  <div class="status-strip" id="status-strip">
    <div id="busy" class="busy" role="status" hidden><span class="busy-bar" aria-hidden="true"></span><span id="busy-text">Drawing…</span><button type="button" id="cancel-work" disabled>Cancel</button></div>
    <div id="status">Rendering…</div>
    <!-- The status line as a screen reader hears it (#1059): only a line
         that has settled, never "Rendering…" or each frame of playback,
         which #anim-frame says already. -->
    <div id="status-said" class="visually-hidden" aria-live="polite"></div>
    <div id="contour-status" class="contour-status" aria-live="polite"></div>
    <div id="vector-status" class="contour-status" aria-live="polite"></div>
    <div id="overlay-status" class="contour-status" aria-live="polite"></div>
    <div id="export-status" aria-live="polite"></div>
    <div id="probe" class="probe-readout" aria-live="polite"></div>
  </div>
  <!-- The plots open under the map, never above it (#1054). -->
  <div class="plots" id="plots">
    <label class="plot-toggle" id="zonal-control"${hides("zonal") ? " hidden" : ""}><input type="checkbox" id="zonal-toggle"> Zonal average</label>
${slice ? `    <label class="plot-toggle" id="line-control"><input type="checkbox" id="line-toggle"> Line plot</label>\n` : ""}    <div id="line-panel" class="line-panel" hidden>
      <label class="line-axis" id="line-axis-label"><span id="line-variable">Values</span> at this point, across <select id="line-axis"></select></label>
      <svg id="line-plot" class="line-plot" role="img" aria-label="The variable through the probed cell"></svg>
      <div id="line-caption" class="line-caption"></div>
    </div>
  </div>
</main>
<aside class="drawer" id="drawer" aria-label="Controls">
  <div class="drawer-head">
${viewer ? `    <button type="button" id="open-new-panel" title="${escapeHtml(OPEN_IN_NEW_PANEL_TITLE)}">Open in New Panel</button>\n` : ""}    <button type="button" id="drawer-toggle" aria-expanded="true" aria-controls="drawer-body" title="${DRAWER_HIDE_TITLE}">Controls</button>
  </div>
  <!-- Not a toolbar (#1059): the drawer holds fields and pickers, each a
       stop of its own for Tab, which a toolbar's one stop and arrow keys
       would hide. The drawer is labeled "Controls" already. -->
  <div class="toolbar" id="drawer-body">
    <div class="toolbar-row" id="export-row">
      <button type="button" id="export-png">Export PNG…</button>
      <button type="button" id="export-csv" title="${escapeHtml(EXPORT_CSV_TITLE)}">Export CSV…</button>
      <button type="button" id="copy-view" title="Copy this view to the clipboard as JSON, to share or reopen">Copy View as JSON</button>
      <button type="button" id="save-view" title="Save this view as a .fgview.json file, which Fieldglass: Open View reopens">Save View…</button>
    </div>
${drawerSectionOpen("data")}
${slice
    ? `    <div class="toolbar-row" id="slice-row">
      <label>Variable <select id="slice-variable"></select></label>
      <span id="slice-variable-note" class="slice-note" role="note"></span>
      <label id="slice-y-control">Y axis (rows) <select id="slice-y"></select></label>
      <label id="slice-x-control">X axis (cols) <select id="slice-x"></select></label>
      <span id="slice-dims" class="slice-steppers"></span>
    </div>
${DRAWER_SECTION_CLOSE}`
    // A GRIB panel's message can be gone from a file that changed under it, or
    // be there more than once; the panel then offers the new file's messages
    // here, with none chosen (#959).
    : `    <div class="toolbar-row" id="message-pick-row" hidden>
      <label>Message <select id="message-pick"></select></label>
    </div>
${extra.groups ? `    <div class="toolbar-row" id="group-row" hidden>
      <span id="group-label" class="group-label"></span>
      <span id="group-dims" class="slice-steppers"></span>
      <span id="group-note" class="slice-note" role="status"></span>
    </div>
` : ""}${DRAWER_SECTION_CLOSE}`}
${drawerSectionOpen("color")}
${colormapFieldsetHtml(colormaps, extra.paletteRoom)}
    <fieldset id="range-fieldset">
      <legend>Color Range:</legend>
      <label><input type="radio" name="range-mode" value="auto" id="range-mode-auto" checked> Auto</label>
      <label id="range-mode-manual-label"><input type="radio" name="range-mode" value="manual" id="range-mode-manual"> Manual</label>
      <span id="range-manual-fields" role="group" aria-labelledby="range-mode-manual-label">
        <label>min <input type="number" id="range-min" step="any" aria-describedby="range-note"></label>
        <label>max <input type="number" id="range-max" step="any" aria-describedby="range-note"></label>
      </span>
      <span class="picker-note" id="range-note" role="alert" hidden></span>
    </fieldset>
${DRAWER_SECTION_CLOSE}
${drawerSectionOpen("projection")}
    <div class="toolbar-row" id="view-row">
      <span id="cross-section-note" class="picker-note" hidden></span>
      <label id="projection-control"${hides("projection") ? " hidden" : ""}>Projection
        <select id="picker-projection">${projectionOptionsHtml(MAP_PROJECTIONS, meta.reprojectable, supports.sourceView)}</select>
      </label>
      <span id="preset-ortho" hidden>
        <label>Center lon
          <input type="number" id="picker-center-lon" value="0" min="-360" max="360" step="any"></label>
        <label>Center lat
          <input type="number" id="picker-center-lat" value="0" min="-90" max="90" step="any"></label>
      </span>
      <span id="preset-polar" hidden>
        <label>Hemisphere
          <select id="picker-preset-polar">
            <option value="north" selected>North</option>
            <option value="south">South</option>
          </select>
        </label>
        <label>Central meridian
          <input type="number" id="picker-central-meridian" value="0" min="-360" max="360" step="any"></label>
      </span>
      <span id="preset-world" hidden>
        <label>Central meridian
          <input type="number" id="picker-world-meridian" value="0" min="-360" max="360" step="any"></label>
      </span>
      <label id="resampling-control" hidden>Resampling
        <select id="picker-resampling">
          <option value="nearest" selected>Nearest</option>
          <option value="bilinear">Bilinear</option>
        </select>
      </label>
      <label><input type="checkbox" id="flip-y"> Flip Y axis</label>
    </div>
    <fieldset id="bounds-fieldset" hidden>
      <legend>Bounds:</legend>
      <label><input type="radio" name="bounds-mode" value="auto" id="bounds-mode-auto" checked> Auto</label>
      <label id="bounds-mode-manual-label"><input type="radio" name="bounds-mode" value="manual" id="bounds-mode-manual"> Manual</label>
      <span class="zoom-buttons" title="Scroll over the map to zoom, drag it to pan">
        <button type="button" id="zoom-in" class="icon-button" aria-label="Zoom in"><span class="codicon codicon-zoom-in" aria-hidden="true"></span></button>
        <button type="button" id="zoom-out" class="icon-button" aria-label="Zoom out"><span class="codicon codicon-zoom-out" aria-hidden="true"></span></button>
        <button type="button" id="zoom-reset">Reset view</button>
      </span>
      <span class="bounds-wrap" id="bounds-wrap"><span id="bounds-manual-fields" role="group" aria-labelledby="bounds-mode-manual-label">
        <span class="bounds-pair"><label class="bounds-axis" for="bounds-lat-min">lat</label>
          <input type="number" id="bounds-lat-min" step="any" aria-label="lat min">
          <span class="bounds-dash" aria-hidden="true">–</span>
          <input type="number" id="bounds-lat-max" step="any" aria-label="lat max"></span>
        <span class="bounds-pair"><label class="bounds-axis" for="bounds-lon-min">lon</label>
          <input type="number" id="bounds-lon-min" step="any" aria-label="lon min">
          <span class="bounds-dash" aria-hidden="true">–</span>
          <input type="number" id="bounds-lon-max" step="any" aria-label="lon max"></span>
      </span></span>
    </fieldset>
${DRAWER_SECTION_CLOSE}
${drawerSectionOpen("overlays")}
    <fieldset id="overlay-fieldset"${hides("overlay") ? " hidden" : ""}>
      <legend>Overlay:</legend>
      <div class="overlay-layer">
        <label><input type="checkbox" id="overlay-coastlines"> Coastlines</label>
        <input type="color" id="color-coastline" class="layer-color" aria-label="Coastline color">
        <input type="number" id="width-coastline" class="layer-width" value="1.1" min="0.2" max="5" step="0.1" aria-label="Coastline line weight">
      </div>
      <div class="overlay-layer">
        <label><input type="checkbox" id="overlay-borders"> Borders</label>
        <input type="color" id="color-borders" class="layer-color" aria-label="Border color">
        <input type="number" id="width-borders" class="layer-width" value="0.8" min="0.2" max="5" step="0.1" aria-label="Border line weight">
      </div>
      <div class="overlay-layer">
        <label><input type="checkbox" id="overlay-lakes"> Lakes</label>
        <input type="color" id="color-lakes" class="layer-color" value="#4f9fd8" aria-label="Lake color">
        <input type="number" id="width-lakes" class="layer-width" value="0.9" min="0.2" max="5" step="0.1" aria-label="Lake line weight">
      </div>
      <div class="overlay-layer">
        <label><input type="checkbox" id="overlay-rivers"> Rivers</label>
        <input type="color" id="color-rivers" class="layer-color" value="#4f9fd8" aria-label="River color">
        <input type="number" id="width-rivers" class="layer-width" value="0.7" min="0.2" max="5" step="0.1" aria-label="River line weight">
      </div>
      <div class="overlay-layer">
        <label id="overlay-graticule-label"><input type="checkbox" id="overlay-graticule"> Graticule</label>
        <input type="color" id="color-graticule" class="layer-color" aria-label="Graticule color">
        <input type="number" id="width-graticule" class="layer-width" value="0.6" min="0.2" max="5" step="0.1" aria-label="Graticule line weight">
        <fieldset class="dep" id="graticule-dep" aria-labelledby="overlay-graticule-label" disabled>
          <label id="graticule-spacing-label">spacing
            <input type="number" id="graticule-spacing" value="30" min="5" max="90" step="5"></label>
        </fieldset>
      </div>
      <div class="overlay-layer" id="contour-layer"${hides("contours") ? " hidden" : ""}>
        <label id="overlay-contours-label"><input type="checkbox" id="overlay-contours"> Contours</label>
        <input type="color" id="color-contours" class="layer-color" aria-label="Contour color">
        <input type="number" id="width-contours" class="layer-width" value="0.8" min="0.2" max="5" step="0.1" aria-label="Contour line weight">
        <fieldset class="dep" id="contour-dep" aria-labelledby="overlay-contours-label" disabled>
          <label id="contour-interval-label">interval
            <input type="number" id="contour-interval" min="0" step="any" placeholder="auto" title="Level spacing; blank picks ~8 nice levels"></label>
          <label id="contours-only-label"><input type="checkbox" id="contours-only"> only</label>
        </fieldset>
      </div>
    </fieldset>
${slice
    ? vectorFieldsetHtml(sliceVectorFields(slice), false, hides("arrows") || slice.picking === true, false, slice.vectorPairCapped === true)
    : vectorFieldsetHtml(compareFields ?? [], pairGridRelative, hides("arrows") || picking, viewer, extra.vectorPairCapped === true)}
${DRAWER_SECTION_CLOSE}
${drawerSectionOpen("compare")}
${slice ? netcdfCompareFieldsetHtml(combineOps, picking) : gribCompareFieldsetHtml(compareFields ?? [], combineOps, picking)}
${DRAWER_SECTION_CLOSE}
${slice ? `${drawerSectionOpen("animate")}
    <div class="toolbar-row" id="animate-row" hidden>
      <label>Animate <select id="animate-dim"></select></label>
      <span class="animate-transport">
        <button type="button" id="anim-first" aria-label="First step" title="First step">${transportIconSvg("first")}</button>
        <button type="button" id="anim-back" aria-label="Step back" title="Step back">${transportIconSvg("back")}</button>
        <button type="button" id="anim-play" aria-label="Play" title="Play">${transportIconSvg("play")}${transportIconSvg("pause")}</button>
        <button type="button" id="anim-forward" aria-label="Step forward" title="Step forward">${transportIconSvg("forward")}</button>
        <button type="button" id="anim-last" aria-label="Last step" title="Last step">${transportIconSvg("last")}</button>
      </span>
      <label>Speed <select id="anim-speed">
        <option value="0.5">0.5 / s</option>
        <option value="1">1 / s</option>
        <option value="2" selected>2 / s</option>
        <option value="5">5 / s</option>
        <option value="10">10 / s</option>
      </select></label>
      <label><input type="checkbox" id="anim-loop" checked> Loop</label>
      <span id="anim-frame" class="slice-len" aria-live="polite"></span>
    </div>
${DRAWER_SECTION_CLOSE}` : ""}
  </div>
</aside>
</div>
</div>
${viewer ? "</div></div>" : ""}
  ${script}
</body>
</html>`;
}
