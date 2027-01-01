// A render panel driven in a real webview, for the tests that need the panel's
// own script to run (#840, #839, #841).
//
// The panel is opened the way a user opens it, through the editor's message
// handler, and a small driver script added to its page flips the controls a
// user would and reports what the page shows. A test then reads what crossed
// the boundary in both directions: the requests the panel sent, and the
// provider's answers.

import * as assert from "assert";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as zlib from "zlib";
import * as vscode from "vscode";

import type { FieldglassApi } from "../../extension";
import type { FieldglassDocument, FieldglassEditorProvider } from "../../provider";
import { NOTHING_DRAWN_FOR_VIEW, NOTHING_DRAWN_TO_EXPORT } from "../../render-panel";
import { asWebviewUri, pageData } from "./fake-webview";
import { THEME_PROBE_HANDLER, THEME_PROBE_SCRIPT, type ThemeSpec, type ThemeState } from "./theme-probe";

const EXT_ID = "fieldglass.fieldglass";

export function extensionPath(): string {
  const ext = vscode.extensions.getExtension(EXT_ID);
  assert.ok(ext, "extension is installed");
  return ext.extensionPath;
}

export async function provider(): Promise<FieldglassEditorProvider> {
  const ext = vscode.extensions.getExtension<FieldglassApi>(EXT_ID);
  assert.ok(ext, "extension is installed");
  return (await ext.activate()).provider;
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
export type Msg = any;

/** The controls a grid can't use, which the panel hides (#1036), by the key
 *  `UnavailableGroup` names them with. The long CSV layout is not on the page. */
export const PAGE_CONTROLS = ["projection", "resampling", "overlay", "contours", "arrows", "zonal"] as const;
export type PageControl = (typeof PAGE_CONTROLS)[number];

/** What acts on a drawn field, which a panel with nothing drawn puts away
 *  (#1426): the image's frame, the Line plot and Zonal average boxes, the
 *  cross-section note, Flip Y, the projection picker, and the Colors, Color
 *  Range and Overlay rows. */
export const DRAWN_CONTROLS = [
  "frame",
  "linePlot",
  "zonal",
  "crossSectionNote",
  "flipY",
  "projection",
  "colormap",
  "range",
  "overlay",
] as const;
export type DrawnControl = (typeof DRAWN_CONTROLS)[number];

/** A panel with nothing drawn shows nothing that acts on a drawn field: no
 *  frame, no Line plot or Zonal average box, no cross-section note, no Flip Y,
 *  projection, Colors, Color Range or Overlay row (#1426). */
export function assertNothingActs(state: PageState, what: string): void {
  const shown = DRAWN_CONTROLS.filter((key) => state.drawnControlsShown[key] === true);
  assert.deepStrictEqual(shown, [], `${what}: still on screen`);
}

/** The exports and views, and why each is disabled while nothing is drawn
 *  (#2309). */
export const EXPORTS_DISABLED: ReadonlyArray<readonly [string, string]> = [
  ["export-png", NOTHING_DRAWN_TO_EXPORT],
  ["export-csv", NOTHING_DRAWN_TO_EXPORT],
  ["copy-view", NOTHING_DRAWN_FOR_VIEW],
  ["save-view", NOTHING_DRAWN_FOR_VIEW],
];

/** Asserts the exports and views are on screen and disabled, each saying
 *  why, while nothing is drawn (#2309, owner decision on #2293 question 5),
 *  or all usable when `drawn`. */
export function assertExports(state: PageState, drawn: boolean, what: string): void {
  const found = EXPORTS_DISABLED.map(([id]) => state.disabledControls.find((c) => c.id === id));
  if (drawn) {
    assert.deepStrictEqual(found.filter((c) => c).map((c) => c!.id), [], `${what}: the exports are usable`);
    return;
  }
  assert.deepStrictEqual(
    found.map((c) => c && [c.id, c.shown, c.title]),
    EXPORTS_DISABLED.map(([id, why]) => [id, true, why]),
    `${what}: the exports are disabled, saying why`,
  );
}

/** The panel's "Not available for this grid" disclosure (#1036). */
export interface UnavailableLine {
  /** Its computed `display`. */
  display: string;
  open: boolean;
  summary: string;
  /** One per reason, in order: `data-kind` and the text. */
  items: Array<{ kind: string | null; text: string }>;
  /** Whether it, or anything in it, announces changes (`aria-live`). */
  live: boolean;
  /** The element right before it, as `tag#id`. */
  after: string | null;
  /** Whether its summary is in the tab order. */
  summaryFocusable: boolean;
  /** The summary's computed focus ring while it has the focus, `null`
   *  otherwise (#1717). */
  summaryRing: { style: string; width: string; offset: string } | null;
}

/** The reason the "Not available for this grid" line gives for the control
 *  labeled `label` (#1036), `null` when the line is not shown or does not
 *  name it. */
export function reasonFor(state: PageState, label: string): string | null {
  const line = state.unavailable;
  if (!line || line.display === "none") return null;
  for (const item of line.items) {
    const at = item.text.indexOf(": ");
    if (at >= 0 && item.text.slice(0, at).split(", ").includes(label)) return item.text.slice(at + 2);
  }
  return null;
}

/** What the driver reports of the page. */
export interface TurnedDisclosure {
  /** Whether the whole note is open, and what the line says of it. */
  open: boolean;
  expanded: string | null;
  /** The line's element and place in the Tab order, and whether it has focus. */
  tag: string;
  tabIndex: number;
  focused: boolean;
  title: string;
  /** The whole note, `null` while it is closed: its text, its box, whether
   *  the text overflows that box, and whether something else is drawn over
   *  or in place of its last line (`null` when that is off the window). */
  full: { text: string; box: Box; overflows: boolean; covered: boolean | null } | null;
}

export interface PageState {
  /** The Resampling picker's value, hidden or not; `null` if the panel has none. */
  resampling: string | null;
  /** Whether the Overlay row carries `hidden`. */
  overlayHidden: boolean;
  /** The Vectors row's note, `null` for a panel with no Vectors row. */
  vectorNote: string | null;
  /** Whether the Vectors row's note is shown, not just written (#1945), `null`
   *  for a panel with no Vectors row. */
  vectorNoteShown: boolean | null;
  /** The Vectors row's note on whether the pair is a u/v pair (#1049), `null`
   *  for a panel with no Vectors row. */
  vectorPairNote: string | null;
  /** The Vectors row's note that its search for a pair to start on stopped
   *  early (#1048), and whether it is shown; `null` for a panel with no
   *  Vectors row. */
  vectorSearchNote: string | null;
  vectorSearchNoteShown: boolean | null;
  /** Whether the Vectors row's frame picker is on screen (#2199). */
  vectorFrameShown: boolean | null;
  /** The note beside the colormap picker on why the map has its colors
   *  (#1972), `null` while it is hidden. */
  paletteNote: string | null;
  /** The Vectors row's drawn height and the height of one control in it
   *  (#1309), `null` for a panel with no Vectors row on screen. */
  vectorRow: { height: number; control: number } | null;
  /** Every error the window has reported since the page loaded. */
  pageErrors: string[];
  coastlines: boolean;
  graticule: boolean;
  contours: boolean;
  /** Each control's own computed `display`, `null` where the panel has no
   *  such control (a GRIB file of one message has no Vectors row). Found by
   *  the ids every panel has had, not by any one build's wrapper ids. */
  controlDisplay: Record<PageControl, string | null>;
  /** Whether each control takes up room on screen: false inside a hidden
   *  ancestor as well (contours in a hidden Overlay row). */
  controlShown: Record<PageControl, boolean | null>;
  /** The "Not available for this grid" line, `null` when the page has none. */
  unavailable: UnavailableLine | null;
  /** The focused element as `tag#id.class`, suffixed ` in #unavailable` when
   *  it is inside the line. */
  focused: string | null;
  /** `document.hasFocus()`: false when the window behind the page is not focused. */
  docHasFocus: boolean;
  /** The focused element's ring as drawn: whether it matches
   *  `:focus-visible`, and its computed outline. `null` with the focus on
   *  the page itself (#2678). */
  focusRing: { focusVisible: boolean; outlineStyle: string; outlineWidth: string; outlineColor: string } | null;
  /** Every `focus()` made in the page, oldest first: the list row it was
   *  made on, as its message index (`null` for anything else), the
   *  element's id (`null` for none), and whether
   *  it asked for the ring (#2678). */
  focusCalls: Array<{ id: string | null; inventoryRow: string | null; focusVisible: boolean }>;
  /** The size of the PNG Copy Image last put on the clipboard, `null` before one. */
  copiedImageBytes: number | null;
  projection: string;
  /** Whether the projection `<select>` itself is disabled. */
  projectionDisabled: boolean;
  /** Every target the projection picker offers, in order. */
  projectionOffers: string[];
  /** The point-probe readout's first line: the position and the value. */
  probe: string;
  /** Its second line: how the value was obtained (#1973). */
  probeHow: string;
  /** A slice panel's variable picker: the name selected and every name
   *  offered, `null` for a GRIB panel. */
  sliceVariable: string | null;
  sliceVariables: string[] | null;
  /** The options the variable picker shows but will not let be picked, each
   *  as `text | tooltip`: a variable this build cannot read (#1136). */
  sliceVariablesDisabled: string[] | null;
  /** The panel heading. */
  title: string;
  /** The header's breadcrumb trail (#1057): `file › field › where`. */
  breadcrumb: string;
  /** The breadcrumb's format badge (#1057), `null` while it is hidden. */
  badge: string | null;
  /** The note under it of a HEALPix grid drawn turned (#2103), `null` while
   *  it is hidden. */
  turnedNote: string | null;
  /** That note's line and the whole note it opens (#2672), `null` while the
   *  note is hidden. */
  turnedDisclosure: TurnedDisclosure | null;
  /** The projection caption under the image's heading. */
  caption: string;
  /** Whether a slice panel's Y and X axis pickers and its index steppers each
   *  take up room on screen (#1388), `null` for a GRIB panel. */
  sliceAxesShown: { y: boolean; x: boolean; steppers: boolean } | null;
  /** Whether each control in `DRAWN_CONTROLS` takes up room on screen, `null`
   *  where the page has none (a GRIB panel has no Line plot box). */
  drawnControlsShown: Record<DrawnControl, boolean | null>;
  /** Everything the page shows a user: its rendered text, and every tooltip
   *  and accessible label on it (#1038). */
  text: string;
  /** The status line under the image. */
  status: string;
  /** The contour, arrow, overlay and export lines (#1051), each its own. */
  contourStatus: string;
  /** Whether each field the panel shows or hides as its toggle changes
   *  (#1260) is on screen, `visible` or `hidden`, by element id. */
  fieldVisibility: Record<"graticule-spacing-label" | "contour-interval-label" | "contours-only-label" | "bounds-manual-fields", string | null>;
  vectorStatus: string;
  /** The text of the option each of the U and V pickers shows, `null` for
   *  one with none picked: the names the Vectors note quotes (#2389). */
  vectorPicked: [string | null, string | null];
  /** The Vectors row's words for the arrow key's speed, `null` for a panel
   *  with no Vectors row. */
  vectorScale: string | null;
  overlayStatus: string;
  exportStatus: string;
  /** Whether any of the export line's text is drawn past its box or the page (#1529). */
  exportStatusClipped: boolean;
  /** Whether the export line is styled as a refusal or failure (#2168). */
  exportStatusFailed: boolean;
  /** The refused color range shown under the min/max fields (#1155), `null`
   *  while none is on screen. */
  rangeNote: string | null;
  /** The Log₁₀ box: ticked, disabled, its tooltip and its label's, and the
   *  ids its `aria-describedby` names (`null` for none), and the text of its
   *  reason node (`null` before it was ever disabled with one, #1058). */
  logBox: {
    checked: boolean;
    disabled: boolean;
    title: string;
    labelTitle: string;
    describedBy: string | null;
    reasonNode: string | null;
  } | null;
  /** Every disabled input, button and select on the page (#1058), with what
   *  says why. */
  disabledControls: DisabledControl[];
  /** The keyboard focus's id, '' when it has none. */
  focusedId: string;
  /** The note over a picture a failed or refused render left on screen
   *  (#1509), `null` while none is shown. */
  keptNote: string | null;
  /** The note beside a slice panel's variable picker: what its attributes
   *  lost and how its coordinates are placed (#1677), `''` for none, `null`
   *  for a panel with no such note. */
  variableNote: string | null;
  /** The image's computed opacity: below 1 while it is marked as the last
   *  picture drawn (#1509). */
  canvasOpacity: string | null;
  /** The min/max fields marked invalid, by id. */
  rangeInvalid: string[];
  /** The manual min and max fields' text, `null` for a field the page lacks. */
  rangeFields: Array<string | null>;
  /** Field B's stepper box and the toolbar around it: computed background and
   *  border colors, `null` for a panel with no Field B (#1390). */
  compareBox: { background: string; toolbarBackground: string; border: string; borderWidth: string } | null;
  /** Whether the Animate row's Play button is disabled. */
  playDisabled: boolean;
  /** The line that says the panel is drawing, with its Cancel (#1060): whether
   *  it is up (it shows 80 ms later, by CSS), what it says, and whether Cancel
   *  can be pressed. `visibility` is its computed visibility; `showDelayMs`
   *  the delay its show animation waits from the moment it is put up, and
   *  `showDone` whether that delay has passed (`null` and `false` while it
   *  is hidden). `null` for a page without one. */
  busy: {
    shown: boolean;
    text: string;
    cancelEnabled: boolean;
    visibility: string;
    showDelayMs: number | null;
    showDone: boolean;
  } | null;
  /** Where the busy box sits (#2687), `null` for a page without one: its box
   *  (`null` while it is not laid out) and its Cancel's, the map image's,
   *  and the kept note's and the color bar's (`null` while hidden). `hits` says, for each button
   *  on screen, whether the topmost element at its center is the button or
   *  inside it (`null` for one not on screen); a visibility-hidden box is
   *  not hit. `others` is the box of every other element with an id on
   *  screen, outside the busy box. */
  busyPlace: {
    box: Box | null;
    /** Its Cancel's box, `null` while not laid out. */
    cancel: Box | null;
    image: Box;
    /** The window, cut by every ancestor of the box that clips (#2765). */
    seen: Box;
    /** The id of what is on top at the middle of the map image. */
    mapMiddle: string;
    /** Where the picture or its lines show just past the map's box. */
    pictureOutside: string[];
    /** The box's corners and middle at which something else is on top. */
    covered: string[];
    /** The box's computed background and top border colors. */
    paint: { background: string; border: string };
    keptNote: Box | null;
    colorbar: Box | null;
    hits: Record<"drawer-toggle" | "open-new-panel" | "cancel-work", boolean | null>;
    /** The box's computed `user-select`. */
    userSelect: string;
    /** The box's computed `cursor`. */
    cursor: string;
    others: Record<string, Box>;
  } | null;
  /** A GRIB panel's message picker, offered when its message is gone from a
   *  file that changed (#959): every message offered, `null` while hidden,
   *  and the one chosen (`""` for none). */
  messageOffers: string[] | null;
  messagePicked: string;
  /** The computed `display` of the Message and Animate rows, `null` when the
   *  panel has no such row (#1035). The rows' `hidden` attribute is not
   *  enough: an author `display` rule beats it. */
  messageRowDisplay: string | null;
  animateRowDisplay: string | null;
  /** Every element carrying `hidden` whose computed `display` is not `none`,
   *  as `tag#id.class`: what a user sees although the page put it away. */
  shownWhileHidden: string[];
  /** The Compare row's Field B, `null` when the panel has no such row. */
  compareFieldB: string | null;
  /** Whether the Compare row is on screen, `null` when the panel has none. */
  compareShown: boolean | null;
  /** Field B's picker in the Compare row (#1715): a GRIB panel's message
   *  picker with its label, or a slice panel's Field B steppers. Whether it
   *  is on screen (`visible` or `hidden`), the same of every control in it,
   *  and its box (empty while hidden). `rowHeight` is one control row of it: its tallest control or
   *  piece of text plus its own padding and border. `steppers` counts a slice
   *  panel's Field B steppers, and `cut` those not wholly inside its box.
   *  `null` when the panel has no Compare row. */
  compareFieldBControl: { visibility: string; controls: string[]; box: Box; rowHeight: number; steppers: number; cut: number } | null;
  /** Whether the Vectors row's V component and arrow spacing (#1715) are on
   *  screen, `visible` or `hidden`, by element id, `null` where the panel
   *  has none. */
  vectorFieldVisibility: Record<"vector-field-v-label" | "vector-spacing-label", string | null>;
  /** Whether any pixel of the image is painted, and whether its color bar
   *  is on screen: false for both once a picture is cleared (#1237). */
  canvasPainted: boolean;
  colorbarShown: boolean;
  /** The color bar's two labels, low end first. */
  colorbarLabels: [string, string];
  /** The color bar as the page drew it (#1064), `null` while it is hidden. */
  colorbar: ColorbarState | null;
  canvasVisibility: string;
  /** The image's border box on the page, and the page's own height
   *  (`innerHeight`), which a tall image is held inside (#1226). */
  image: Box;
  viewportHeight: number;
  /** The map-first layout (#1054). */
  layout: PanelLayout;
  /** The row the image sits in, beside its Y rail: the width an image that
   *  is not fitted to the page's height fills (#1252). */
  plotRow: Box;
  /** The toolbar's layout (#1429). */
  toolbar: ToolbarLayout;
  /** The ` · `-joined lines as drawn, one string per line (#1429). */
  drawnLines: { status: string[]; probe: string[]; breadcrumb: string[]; lineCaption: string[] };
  /** The line plot (#172, #1037), `null` for a panel with none. A GRIB panel
   *  has one, for its zonal average, but no Line plot box (`boxShown` false). */
  linePlot: LinePlotState | null;
  /** A slice panel's axis rails (#171, #1043), `null` for a GRIB panel. */
  rails: RailsState | null;
  /** A slice panel's index steppers (#1041), `null` for a GRIB panel. */
  steppers: SteppersState | null;
  /** The Animate row's label, `null` for a panel with no Animate row. */
  animateLabel: string | null;
  /** The Animate row's transport buttons (#1042), `null` for a panel with no
   *  Animate row. */
  transport: TransportButton[] | null;
  /** Every `<button>` on the page as drawn (#1118), with the theme's own
   *  colors resolved beside what the button computed. */
  panelButtons: PanelButton[];
  /** Every toolbar button whose label starts `Export` (#1039): its id, its
   *  label, the toolbar row it sits in counted from the top (-1 for none),
   *  whether it is shown, and its tooltip. */
  exports: Array<{ id: string; text: string; row: number; shown: boolean; title: string | null }>;
  /** The theme the page is drawn in, as VS Code tells it: `vscode-light`,
   *  `vscode-dark`, `vscode-high-contrast`… */
  themeKind: string;
  /** The Contours color input's value, and the theme's `--vscode-foreground`
   *  as the page reads it: the input is seeded from the second at load. */
  contoursColor: string | null;
  foreground: string;
  /** The Coastlines and Vectors color inputs' values (#1340), `null` when
   *  absent. */
  coastlineColor: string | null;
  vectorsColor: string | null;
  /** The arrow key on the map (#1046), `null` when none is drawn. */
  vectorKey: VectorKeyState | null;
  /** The arrow key the last Export PNG drew, in PNG pixels (#1046), `null`
   *  when it drew none or nothing was exported. */
  exportedKey: ExportedKey | null;
  /** The color bar labels the last Export PNG wrote, top first (#1458),
   *  `null` when nothing was exported. */
  exportedColorbarLabels: string[] | null;
  /** The `[top, bottom]` rows of those labels in the PNG (#1842), `null`
   *  when nothing was exported. */
  exportedLabelBoxes: Array<[number, number]> | null;
  /** The color bar the last Export PNG drew (#1064): what it says, and where
   *  it is in the PNG; `null` when it drew none or nothing was exported. */
  exportedColorbar: ExportedColorbar | null;
  /** The map's box `[x, y, width, height]` in the last exported PNG
   *  (#2675), `null` when nothing was exported. */
  exportedMap: [number, number, number, number] | null;
  /** The contour key the last Export PNG wrote in the color bar's place
   *  under Contours "only" (#1463), `""` when it wrote none. */
  exportedContourKey: string;
  /** The line the last Export PNG wrote under the map (#1528), `""` when
   *  nothing was exported. */
  exportedFooter: string;
  /** The heading and the line under it that the last Export PNG drew over
   *  the map, `""` when nothing was exported. */
  exportedHeading: string;
  exportedSubLine: string;
  /** The lines of that key as the PNG wrote them, top first (#1510). */
  exportedContourKeyLines: string[];
  /** Whether the color bar is on screen. */
  colorBar: boolean;
  /** The contour key's text when it is on screen, `null` when it is not. */
  contourKey: string | null;
  /** The contour key as the browser lays it out: one string per visual line,
   *  top first, `null` when it is not on screen (#1510). */
  contourKeyLines: string[] | null;
  /** The drawn map's width on screen, and whether a line of the contour key
   *  runs past the key's own box (#1510). */
  canvasWidth: number;
  renderAreaWidth: number;
  renderAreaRight: number;
  contourKeyRight: number;
  contourKeyOverflows: boolean;
  /** Overlay pixels near the Contours color: 0 when no isoline is on screen
   *  (or Contours is off). */
  contourInk: number;
  /** As `contourInk`, for the coastline's color, whether or not the layer
   *  is ticked: 0 when no coastline is on screen (#2131). */
  coastlineInk: number;
  /** As `coastlineInk`, for the graticule's color (#2142). */
  graticuleInk: number;
  /** The editor's list of the file's contents (#1055), `null` on a page
   *  without one. */
  inventory: InventoryState | null;
  /** A GRIB group's sliders in the editor (#2293), `null` on a page without
   *  them. `marks` holds one per value, `gone` where the group has no
   *  message with the other sliders where they are. */
  groupSteppers: {
    shown: boolean;
    label: string;
    note: string;
    /** The sliders' box, all of them (#2309). */
    box: Box;
    /** Whether the values were last fitted at the sliders' width (#2702). */
    fitted: boolean;
    sliders: Array<{
      /** Its name's box, and its slider's, marks and all (#2309). */
      nameBox: Box;
      sliderBox: Box;
      /** Its value's box. */
      textBox: Box;
      /** Its place's box, "(2 of 5)" (#2702). */
      placeBox: Box;
      /** The lines its value is drawn on, as drawn (#2702). */
      textLines: string[];
      /** The value's whole text when the slider shows it shortened to fit
       *  its name's line, from its tooltip; `null` when it is shown whole
       *  (#2702). */
      fullText: string | null;
      name: string;
      value: number | null;
      max: number | null;
      valueText: string | null;
      label: string | null;
      text: string;
      missing: boolean;
      place: string;
      /** The `::after` content of its position: "none" for no separator. */
      placeAfter: string;
      marks: Array<"here" | "gone">;
      focused: boolean;
    }>;
  } | null;
}

/** A disabled control as a user and a screen reader meet it (#1058). */
export interface DisabledControl {
  /** Its id, or `<container id>[data-dim=<n>]` for a slice stepper. */
  id: string;
  /** Whether it is drawn: it and every ancestor shown. */
  shown: boolean;
  /** Its tooltip and its label's, `""` for none and `null` for no label. */
  title: string;
  labelTitle: string | null;
  /** The text of the nodes its `aria-describedby` names, in order, joined
   *  by a space: what a screen reader reads after its name. `null` when
   *  it names none, and `"<missing id>"` for an id with no node. */
  description: string | null;
}

/** The editor's list as the page shows it (#1055). */
export interface InventoryState {
  /** Whether the list's body is on screen (it can be put away). */
  shown: boolean;
  /** The line naming what the file is. */
  label: string;
  box: Box;
  sections: Array<{ id: string; title: string; open: boolean; chips: string[] }>;
  rows: Array<{
    section: string | null;
    name: string;
    meta: string;
    /** The row's button, `null` for a row that can't be drawn. `message` and
     *  `variable` are the index it draws. */
    button: { tag: string; type: string; message: string | null; variable: string | null; group?: string | null } | null;
    /** Marked as the field drawn (`aria-current`). */
    current: boolean;
    /** Why it can't be drawn, the sentence after its marker: `null` for a
     *  row that can be, and empty for one marked with no line (#2389). */
    reason: string | null;
    /** The row's "Not drawn" marker (#2389): its text, its accessible name,
     *  and whether it takes room on the page. `null` for a row with none. */
    notDrawn: { text: string; label: string | null; shown: boolean } | null;
    /** The link to the issue that tracks the row's cause, or `null`. */
    issue: { href: string | null; text: string } | null;
    /** Whether the reason offers Choose Grid File…. */
    chooseGrid: boolean;
    /** Its details, as label and value pairs. */
    details: Array<[string, string]>;
  }>;
  /** The row with the keyboard focus, as its message index or `v` and its
   *  variable index, `null` when the focus is elsewhere. */
  focusedRow: string | null;
  /** The editor's Open in New Panel button. */
  openNewPanel: { shown: boolean; text: string; title: string } | null;
  /** A drawable row's computed cursor. */
  cursor: string | null;
}

/** The arrow key as an export drew it, in the PNG's own pixels. */
export interface ExportedKey {
  tail: number;
  tip: number;
  y: number;
  length: number;
  lineWidth: number;
  label: string;
  labelColor: string;
  fontPx: number;
  box: [number, number, number, number];
  /** `[x, y, width, height]` of the map in the PNG. */
  region: [number, number, number, number];
}

/** The arrow key as the page drew it (#1046), in overlay canvas pixels. */
export interface VectorKeyState {
  /** What the page says it drew. */
  drawn: {
    tail: number;
    tip: number;
    y: number;
    length: number;
    lineWidth: number;
    color: string;
    label: string;
    /** `[x, y, width, height]` of the key's backing. */
    box: [number, number, number, number];
    /** `[x, y, width, height]` of the map the key was fitted into. */
    region: [number, number, number, number];
  };
  /** The shaft read off the canvas's own pixels, along the row through its
   *  middle: the first pixel at least half the arrow's color, and one past
   *  the last. `null` when no pixel on that row is. */
  measured: { from: number; to: number } | null;
  /** The overlay canvas's backing size. */
  canvas: { width: number; height: number };
  /** The page's device pixel ratio, which the canvas is drawn at. */
  dpr: number;
}

/** One panel button as drawn (#1118). `want*` are the theme variables the
 *  button should take, resolved by a probe element on the same page. */
export interface PanelButton {
  id: string;
  text: string;
  shown: boolean;
  background: string;
  color: string;
  borderColor: string;
  borderWidth: string;
  wantBackground: string;
  wantColor: string;
  wantBorder: string;
  /** Computed opacity of a disabled copy of it. */
  disabledOpacity: string;
  /** Computed opacity of an enabled copy of it. */
  opacity: string;
  /** Whether it is the page's focused element, and its computed outline. */
  focused: boolean;
  focusOutlineColor: string;
  focusOutlineStyle: string;
  /** The focused ring's computed `outline-width` and `outline-offset`
   *  (#1717). */
  focusOutlineWidth: string;
  focusOutlineOffset: string;
  wantFocus: string;
}

/** One transport button as drawn (#1042). */
export interface TransportButton {
  id: string;
  ariaLabel: string | null;
  title: string | null;
  /** Its text, trimmed: `""` when it draws an icon rather than a glyph. */
  text: string;
  /** Its computed text color. */
  color: string;
  box: Box;
  /** The icons it shows (an icon put away is not listed). */
  icons: Array<{
    /** The icon's `class`. */
    name: string | null;
    box: Box;
    viewBox: string | null;
    /** Each shape's computed fill. */
    fills: string[];
    /** Each shape's box, in the icon's own units (`getBBox`). */
    shapes: Array<{ x: number; y: number; width: number; height: number }>;
  }>;
}

/** One index stepper as a user sees it (#1041). */
export interface StepperState {
  /** The dimension it holds. */
  dim: number;
  /** Its text, whitespace collapsed: name, coordinate and range. */
  text: string;
  /** The coordinate shown beside it, `""` for none. */
  coordinate: string | null;
  /** The position in its number box, counted from 1 (#2422). */
  index: string;
  /** What a screen reader reads for its slider. */
  valueText: string | null;
  box: Box;
  /** The name span and the range span: each is one line when its box is no
   *  taller than a line (#1393). */
  nameBox: Box;
  lenBox: Box;
  /** The number box's and the coordinate's boxes (#2702). */
  numberBox: Box;
  coordinateBox: Box;
  /** The slider's box: on a line of its own under the name (#2309). */
  sliderBox: Box;
  /** The furthest left and right any part of it is drawn: its slider, number
   *  box, coordinate and range, text that runs past its own box included
   *  (#1729). */
  reach: { left: number; right: number };
  /** The lines its coordinate is drawn on, as drawn (#1841). */
  coordinateLines: string[];
  /** The `::after` content of its range: the dot to the next stepper, or none. */
  after: string;
}

/** Field A's steppers and the Compare row's Field B steppers (#1041). */
export interface SteppersState {
  main: StepperState[];
  fieldB: StepperState[];
  /** Each container's whole text, separators included. */
  mainText: string;
  fieldBText: string;
  /** Each container's left rule and background, as computed. */
  mainStyle: string;
  fieldBStyle: string;
}

/** The toolbar as laid out (#1429). */
export interface ToolbarLayout {
  /** Its content box: inside its border and padding. */
  box: Box;
  /** Every row, group or control drawn past either side of `box`. */
  outside: Array<{ what: string; box: Box }>;
  /** The Bounds row's Manual fields, `null` while they are not shown. */
  boundsFields: Box | null;
  /** The tallest of the Bounds row's own controls (its radios and zoom
   *  buttons): one control row's height. */
  controlHeight: number;
  /** The tallest single Manual field or its label. */
  manualHeight: number;
  /** Whether the page is wider than its window, and the window's width. */
  pageScrollsSideways: boolean;
  viewportWidth: number;
  /** How far the Bounds fields' line is scrolled sideways, and how far it
   *  can be; `null` for a panel with no Bounds row. */
  boundsScroll: { left: number; room: number } | null;
  /** Which edges of that line fade, for more beyond them. */
  boundsFade: { left: boolean; right: boolean } | null;
  /** The cue drawn at each end of the line, `''` for none. */
  boundsCue: { left: string; right: string } | null;
  /** Its lat and lon pairs: each axis label and its two fields. */
  boundsPairs: Array<{ label: string; labelBox: Box; inputs: Box[]; clipped: number[]; values: string[]; titles: string[]; need: number; paged: boolean }>;
  /** Whether the page canceled the last `wheelY` a drive turned, `null`
   *  before any. */
  wheelPrevented: boolean | null;
  /** Whether the page canceled the last `key` a drive pressed, `null` before
   *  any (#1059): a key the page cancels does not do what the browser
   *  would, such as Enter pressing a button. */
  keyPrevented: boolean | null;
  /** How many times the status line a screen reader hears (`#status-said`)
   *  has changed since the page loaded, and what it says now (#1059). */
  liveWrites: number;
  liveSaid: string | null;
  /** The focused control, when it is in the toolbar, and its id. */
  focused: Box | null;
  focusedId: string | null;
}

/** The line plot as a user sees it (#1037). */
export interface LinePlotState {
  /** Whether the Line plot box takes up room on screen. */
  boxShown: boolean;
  checked: boolean;
  /** Whether the plot itself is on screen. */
  shown: boolean;
  /** The axis picker's label as read, with the axis chosen in place of the
   *  picker; `null` while the picker is put away (a zonal average). */
  label: string | null;
  caption: string;
  /** What the plot draws, in page pixels (#1043). */
  plot: LinePlotGeometry;
}

/** One section of the controls drawer (#1054). */
export interface DrawerSectionState {
  id: string;
  label: string;
  open: boolean;
  /** Whether it takes up room on screen: a section with nothing to show for
   *  the panel is not drawn. */
  shown: boolean;
  box: Box;
}

/** The map-first layout (#1054). */
export interface PanelLayout {
  /** The controls drawer, `null` on a page without one. */
  drawer: {
    box: Box;
    /** The toggle's `aria-expanded`. */
    expanded: string | null;
    toggleTitle: string | null;
    /** Whether the controls themselves are on screen. */
    bodyShown: boolean;
    scrollTop: number;
    /** Its computed `overscroll-behavior-y`. */
    overscroll: string;
    sections: DrawerSectionState[];
  } | null;
  /** What the page saved of the drawer in its webview state, `null` for none. */
  saved: { open: boolean; closed: string[]; last: string | null } | null;
  /** Every key of the page's saved state. */
  savedKeys: string[];
  /** Boxes on the page, `null` for one not on screen. */
  header: Box | null;
  renderArea: Box | null;
  status: Box | null;
  /** The strip under the map that holds every status line. */
  statusStrip: Box | null;
  linePanel: Box | null;
  toolbar: Box | null;
  /** The id of every element on screen that comes before the map in the
   *  page's order, outside it and not holding it. */
  aboveMap: string[];
  scrollY: number;
  viewportWidth: number;
}

/** A box on the page, from `getBoundingClientRect`. */
export interface Box {
  left: number;
  top: number;
  right: number;
  bottom: number;
}

/** One axis label as drawn: its text and where it sits. */
export interface AxisLabel {
  text: string;
  box: Box;
}

/** The line plot's marks (#1043). */
export interface LinePlotGeometry {
  /** Whether it is drawn as a vertical profile. */
  profile: boolean;
  /** Each sample's dot, by its index along the axis, at the dot's center. */
  points: Array<{ index: number; x: number; y: number }>;
  /** The line's `d`: one `M` per run, so two unjoined points are two `M`s
   *  and no `L`. */
  path: string;
  /** The dashed rule through the slice on screen, `null` for none. */
  rule: { x1: number; y1: number; x2: number; y2: number } | null;
  /** The tick labels on each axis. */
  x: AxisLabel[];
  y: AxisLabel[];
  /** The plot itself. */
  box: Box;
}

/** A cross-section's axis rails and what sits around them (#1043). */
export interface RailsState {
  /** Whether the rails are shown. */
  shown: boolean;
  /** The tick labels down the left of the image, top first. */
  y: AxisLabel[];
  /** The tick labels under it, left first. */
  x: AxisLabel[];
  /** The caption naming the two axes (`x: time · y: lat`), and whether it
   *  is shown (#1408). */
  caption: string;
  /** The caption as the lines it is drawn on (#1429). */
  captionLines: string[];
  /** Whether any of its text is drawn outside its box or the page (#1429). */
  captionClipped: boolean;
  captionShown: boolean;
  /** The Y rail's box (#1529). */
  railY: Box;
  /** The image, the color bar, and the cross-section note above. */
  image: Box;
  colorbar: Box | null;
  /** The color bar's end labels; `null` when one is not shown (#1414). */
  colorbarMax: Box | null;
  colorbarMin: Box | null;
  note: Box | null;
}

/** What a color bar says (#1064), `ColorbarRecord` as the page writes it. */
export interface ColorbarRecordState {
  ticks: Array<{ value: number; text: string; at: number; center?: true }>;
  above: boolean;
  below: boolean;
  noData: boolean;
  noDataLabel: string;
  units: string;
  name: string;
}

/** The color bar on screen (#1064). */
export interface ColorbarState {
  /** What the bar says, as the page drew it. */
  record: ColorbarRecordState;
  /** The bar's box on the page. */
  box: Box;
  /** The canvas's pixels as a PNG data URL, at its backing size, and that
   *  size over its size on the page. */
  pixels: string;
  ratio: number;
  /** The bar's own ramp and frame, from its layout, in page pixels from the
   *  bar's top left. */
  ramp: { top: number; bottom: number };
  barWidth: number;
  /** How many times the page has painted the bar (#1064). */
  paints: number;
  /** The words laid over the bar, in page order, each shown or not and its
   *  box: what a screen reader reads (`hidden` words are not read). */
  words: Array<{ id: string; text: string; read: boolean; seen: boolean; box: Box }>;
  /** The bar's role and label. */
  role: string | null;
  label: string | null;
}

/** The color bar the last Export PNG drew (#1064). */
export interface ExportedColorbar {
  record: ColorbarRecordState;
  /** Its column `[x, y, width, height]` in the PNG. */
  box: [number, number, number, number];
  bar: { x: number; y: number; w: number; h: number };
  ramp: { top: number; bottom: number };
  /** The caption as the PNG wrote it, cut with `…` where it did not fit
   *  (#2675), and where its line starts in the PNG; `null` for none. */
  caption: { units: string; name: string; x: number } | null;
}

/** The page-side reader of every `<button>` (#1118), as script text: the
 *  driver's and the dump-panel test's pages both run it. */
export const PANEL_BUTTONS_SCRIPT = `
// Every button on the page (#1118): what it computed, beside the theme
// variables it should take, resolved by a probe element so the test needs
// no copy of the theme's colors. A high-contrast theme sets no secondary
// colors, so the primary button's are the ones it should take.
function panelButtons() {
  const probe = document.createElement('span');
  probe.style.display = 'none';
  document.body.appendChild(probe);
  const resolve = (prop, value) => {
    probe.style[prop] = '';
    probe.style[prop] = value;
    return getComputedStyle(probe)[prop];
  };
  const out = Array.from(document.querySelectorAll('button')).map((b) => {
    const s = getComputedStyle(b);
    // An enabled and a disabled copy beside it: toggling the real button
    // would blur it, and one (Cancel, #1060) is disabled until there is
    // something to cancel.
    const copy = b.cloneNode(true);
    b.after(copy);
    copy.disabled = false;
    const opacity = getComputedStyle(copy).opacity;
    copy.disabled = true;
    const disabledOpacity = getComputedStyle(copy).opacity;
    copy.remove();
    return {
      id: b.id || b.className,
      text: b.textContent.trim(),
      shown: b.getClientRects().length > 0,
      background: s.backgroundColor,
      color: s.color,
      borderColor: s.borderTopColor,
      borderWidth: s.borderTopWidth,
      wantBackground: resolve('backgroundColor', 'var(--vscode-button-secondaryBackground, var(--vscode-button-background))'),
      wantColor: resolve('color', 'var(--vscode-button-secondaryForeground, var(--vscode-button-foreground))'),
      wantBorder: resolve('borderTopColor', 'var(--vscode-button-border, var(--vscode-contrastBorder, transparent))'),
      disabledOpacity,
      opacity,
      focused: document.activeElement === b,
      focusOutlineColor: s.outlineColor,
      focusOutlineStyle: s.outlineStyle,
      focusOutlineWidth: s.outlineWidth,
      focusOutlineOffset: s.outlineOffset,
      wantFocus: resolve('color', 'var(--vscode-focusBorder)'),
    };
  });
  probe.remove();
  return out;
}
`;

/** Added to the panel's page ahead of its own script. It keeps the webview API
 *  the panel acquires, so it can answer on the same channel, and on each
 *  `test:drive` sets the named controls, fires their `change` like a user's
 *  edit, and reports the page. `test:probe` clicks the middle of the image, as
 *  a user reads a value; `test:wheel` and `test:drag` zoom and pan it. A
 *  message is handled after every one posted before it, so the report
 *  follows whatever the page did with those. */
const DRIVER = `
  (function () {
    const acquire = window.acquireVsCodeApi;
    let api = null;
    window.acquireVsCodeApi = function () {
      if (!api) {
        api = acquire();
        // The state VS Code hands a webview it opens again after a window
        // reload (#1065): there before the page's script reads it.
        const preset = window.__fieldglassPresetState;
        if (preset !== undefined && !api.getState()) api.setState(preset);
      }
      return api;
    };
    const byId = (id) => document.getElementById(id);
    // Every error the window reports, for a test that pins there are none
    // new (a ResizeObserver loop is one, #1309).
    const pageErrors = [];
    window.addEventListener('error', (e) => pageErrors.push(String(e.message)));
    // Every focus() the page makes, with whether it asked for the ring
    // (#2678): after a click, the browser shows no ring for a script's
    // focus unless it is asked to, and a test can't click.
    const focusCalls = [];
    const realFocus = HTMLElement.prototype.focus;
    HTMLElement.prototype.focus = function (options) {
      focusCalls.push({ id: this.id || null, inventoryRow: this.classList && this.classList.contains('inv-draw') ? (this.dataset.messageIndex ?? null) : null, focusVisible: !!(options && options.focusVisible) });
      return realFocus.call(this, options);
    };
    // The page keeps a dot with the text before it by a no-break space
    // (#1429); a test reads the text a user reads, with a plain space.
    const plain = (t) => (t == null ? t : String(t).replace(/\\u00a0/g, ' '));
    let wheelPrevented = null;
    let keyPrevented = null;
    // The stand-in clipboard and focus, once a test installs them (#2343).
    let clipboardStandIn = null;
    // The window getting the focus, as the stand-in has it.
    const clipboardFocus = () => {
      const s = clipboardStandIn;
      s.focused = true;
      s.focusedAt.push(performance.now() - s.since);
      window.dispatchEvent(new Event('focus'));
    };
    // Each change to the status line a screen reader hears (#1059).
    let liveWrites = 0;
    document.addEventListener('DOMContentLoaded', () => {
      const said = byId('status-said');
      if (said) new MutationObserver(() => { liveWrites++; }).observe(said, { childList: true, characterData: true, subtree: true });
    });
    const labelOf = (id) => (byId(id) ? byId(id).closest('label') : null);
    // Each control a grid can rule out, by the element a user would see go.
    const CONTROLS = {
      projection: () => labelOf('picker-projection'),
      resampling: () => labelOf('picker-resampling'),
      overlay: () => byId('overlay-fieldset'),
      contours: () => byId('contour-layer'),
      arrows: () => byId('vector-fieldset'),
      zonal: () => labelOf('zonal-toggle'),
    };
    function controlsBy(read) {
      const out = {};
      for (const key of Object.keys(CONTROLS)) {
        const el = CONTROLS[key]();
        out[key] = el ? read(el) : null;
      }
      return out;
    }
    function unavailableLine() {
      const line = byId('unavailable');
      if (!line) return null;
      const summary = line.querySelector('summary');
      const before = line.previousElementSibling;
      return {
        display: getComputedStyle(line).display,
        open: line.open === true,
        summary: summary ? summary.textContent : '',
        items: Array.from(line.querySelectorAll('li')).map((li) => ({
          kind: li.getAttribute('data-kind'),
          text: li.textContent,
        })),
        live: line.hasAttribute('aria-live') || !!line.querySelector('[aria-live]'),
        after: before ? before.tagName.toLowerCase() + (before.id ? '#' + before.id : '') : null,
        summaryFocusable: !!summary && summary.tabIndex >= 0,
        summaryRing: summary && document.activeElement === summary
          ? (({ outlineStyle, outlineWidth, outlineOffset }) => ({ style: outlineStyle, width: outlineWidth, offset: outlineOffset }))(getComputedStyle(summary))
          : null,
      };
    }
    function linePlot() {
      // A GRIB panel has the plot, for its zonal average, but no Line plot
      // box or axis picker.
      if (!byId('line-panel')) return null;
      const toggle = byId('line-toggle');
      const label = byId('line-axis-label');
      const read = (node) => node.tagName === 'SELECT'
        ? (node.selectedOptions[0] ? node.selectedOptions[0].textContent : '')
        : node.textContent;
      return {
        boxShown: !!toggle && labelOf('line-toggle').getClientRects().length > 0,
        checked: !!toggle && toggle.checked,
        shown: byId('line-panel').getClientRects().length > 0,
        label: label && label.getClientRects().length > 0 ? Array.from(label.childNodes).map(read).join('') : null,
        caption: plain(byId('line-caption').textContent),
        plot: lineGeometry(),
      };
    }
    function boxOf(el) {
      const r = el.getBoundingClientRect();
      return { left: r.left, top: r.top, right: r.right, bottom: r.bottom };
    }
    // 'visible' when an element is drawn and visible, else 'hidden': hidden
    // by its own hidden attribute or an ancestor's, or by visibility.
    function seen(el) {
      return el.getClientRects().length > 0 && getComputedStyle(el).visibility === 'visible' ? 'visible' : 'hidden';
    }
    // The map-first layout (#1054): the drawer, its sections, what the page
    // saved of them, and where the pieces around the map sit. A page from
    // before the drawer reports \`drawer: null\`.
    function panelLayout() {
      const drawer = byId('drawer');
      const toggle = byId('drawer-toggle');
      const body = byId('drawer-body');
      const shownBox = (el) => (el && el.getClientRects().length > 0 ? boxOf(el) : null);
      const saved = api && api.getState ? api.getState() : null;
      return {
        drawer: drawer ? {
          box: boxOf(drawer),
          expanded: toggle ? toggle.getAttribute('aria-expanded') : null,
          toggleTitle: toggle ? toggle.title : null,
          bodyShown: !!body && body.getClientRects().length > 0,
          scrollTop: drawer.scrollTop,
          overscroll: getComputedStyle(drawer).overscrollBehaviorY,
          sections: Array.from(document.querySelectorAll('.drawer-section')).map((el) => ({
            id: el.dataset.section,
            label: el.querySelector('summary') ? el.querySelector('summary').textContent : '',
            open: el.open === true,
            shown: el.getClientRects().length > 0,
            box: boxOf(el),
          })),
        } : null,
        // The drawer is the page's own, under \`page\` in its saved view (#1065).
        saved: saved && saved.page && saved.page.drawer ? saved.page.drawer : null,
        // The view's keys and the page's own keys beside them.
        savedKeys: saved ? Object.keys(saved).concat(Object.keys(saved.page || {})) : [],
        header: shownBox(byId('panel-header')),
        renderArea: shownBox(byId('render-area')),
        status: shownBox(byId('status')),
        statusStrip: shownBox(byId('status-strip')),
        linePanel: shownBox(byId('line-panel')),
        toolbar: shownBox(document.querySelector('.toolbar')),
        // What comes before the map in the page's order, by id.
        aboveMap: (() => {
          const area = byId('render-area');
          if (!area) return [];
          return Array.from(document.querySelectorAll('[id]'))
            .filter((el) => el.getClientRects().length > 0 && !el.contains(area) && !area.contains(el)
              && (el.compareDocumentPosition(area) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0)
            .map((el) => el.id);
        })(),
        scrollY: window.scrollY,
        viewportWidth: window.innerWidth,
      };
    }
    const labelsIn = (root, selector) => Array.from(root.querySelectorAll(selector))
      .filter((el) => el.getClientRects().length > 0)
      .map((el) => ({ text: el.textContent, box: boxOf(el) }));
    function lineGeometry() {
      const svg = byId('line-plot');
      const trace = svg.querySelector('path.trace');
      const rule = svg.querySelector('line.rule');
      // From the SVG's own units to the page's, so a dot and a label compare.
      const m = svg.getScreenCTM();
      const toPage = (x, y) => {
        const p = svg.createSVGPoint();
        p.x = x; p.y = y;
        const q = m ? p.matrixTransform(m) : p;
        return { x: q.x, y: q.y };
      };
      const n = (el, a) => Number(el.getAttribute(a));
      return {
        profile: svg.classList.contains('profile'),
        points: Array.from(svg.querySelectorAll('circle')).map((c) => Object.assign(
          { index: Number(c.getAttribute('data-index')) }, toPage(n(c, 'cx'), n(c, 'cy')))),
        path: trace ? trace.getAttribute('d') : '',
        rule: rule ? (() => {
          const a = toPage(n(rule, 'x1'), n(rule, 'y1'));
          const b = toPage(n(rule, 'x2'), n(rule, 'y2'));
          return { x1: a.x, y1: a.y, x2: b.x, y2: b.y };
        })() : null,
        x: labelsIn(svg, 'text.tick-label[data-axis="x"]'),
        y: labelsIn(svg, 'text.tick-label[data-axis="y"]'),
        box: boxOf(svg),
      };
    }
    function rails() {
      const railY = byId('axis-y');
      const railX = byId('axis-x');
      if (!railY || !railX) return null;
      const colorbar = byId('colorbar');
      const note = byId('cross-section-note');
      return {
        shown: railY.getClientRects().length > 0,
        y: labelsIn(railY, 'span'),
        x: labelsIn(railX, 'span'),
        caption: byId('axis-caption') ? plain(byId('axis-caption').textContent) : '',
        captionLines: byId('axis-caption') ? textLines(byId('axis-caption')).map(plain) : [],
        captionClipped: !!byId('axis-caption') && clipped(byId('axis-caption')),
        captionShown: !!byId('axis-caption') && byId('axis-caption').getClientRects().length > 0,
        railY: boxOf(railY),
        image: boxOf(byId('canvas')),
        colorbar: colorbar && colorbar.getClientRects().length > 0 ? boxOf(colorbar) : null,
        colorbarMax: byId('cb-max') && byId('cb-max').getClientRects().length > 0 && getComputedStyle(byId('cb-max')).visibility !== 'hidden' ? boxOf(byId('cb-max')) : null,
        colorbarMin: byId('cb-min') && byId('cb-min').getClientRects().length > 0 && getComputedStyle(byId('cb-min')).visibility !== 'hidden' ? boxOf(byId('cb-min')) : null,
        note: note && note.getClientRects().length > 0 ? boxOf(note) : null,
      };
    }
    // An element's text as the lines it is drawn on (#1429): every character
    // is placed by a Range, and the characters sharing a line's top are
    // that line, in order. Whatever spans or pseudo-content the page builds
    // it from, this is what a user reads.
    function textLines(el) {
      const lines = [];
      const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
      const range = document.createRange();
      for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        for (let i = 0; i < node.data.length; i++) {
          range.setStart(node, i);
          range.setEnd(node, i + 1);
          const r = Array.from(range.getClientRects()).find((q) => q.width > 0 || q.height > 0);
          if (!r) continue;
          let line = lines.find((l) => Math.abs(l.top - r.top) < r.height / 2);
          if (!line) { line = { top: r.top, text: '' }; lines.push(line); }
          line.text += node.data[i];
        }
      }
      return lines.sort((a, b) => a.top - b.top).map((l) => l.text.trim()).filter((t) => t !== '');
    }
    // Whether any character of el's text is drawn outside el's own box, or
    // outside the page (#1429): a unit cut off at the edge.
    function clipped(el) {
      const box = el.getBoundingClientRect();
      const right = Math.min(box.right, document.documentElement.clientWidth);
      const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
      const range = document.createRange();
      for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        for (let i = 0; i < node.data.length; i++) {
          if (/\s/.test(node.data[i])) continue;
          range.setStart(node, i);
          range.setEnd(node, i + 1);
          for (const r of Array.from(range.getClientRects())) {
            if (r.right > right + 0.5 || r.left < box.left - 0.5) return true;
          }
        }
      }
      return el.scrollWidth > el.clientWidth + 1;
    }
    // The toolbar as laid out (#1429): its content box, every control or
    // group in it that is drawn past that box, and the Bounds row's Manual
    // fields beside the height of one of its controls.
    function toolbarLayout() {
      const bar = document.querySelector('.toolbar');
      const r = bar.getBoundingClientRect();
      const cs = getComputedStyle(bar);
      const px = (v) => parseFloat(v) || 0;
      const box = {
        left: r.left + px(cs.borderLeftWidth) + px(cs.paddingLeft),
        top: r.top + px(cs.borderTopWidth) + px(cs.paddingTop),
        right: r.right - px(cs.borderRightWidth) - px(cs.paddingRight),
        bottom: r.bottom - px(cs.borderBottomWidth) - px(cs.paddingBottom),
      };
      const describe = (el) => {
        const id = el.id || (el.querySelector('[id]') ? 'with #' + el.querySelector('[id]').id : '');
        return el.tagName.toLowerCase() + (id && el.id ? '#' + id : id ? ' (' + id + ')' : '');
      };
      // A line that scrolls sideways (the Bounds fields, #1429) is held to
      // the toolbar itself; what it holds is reached by scrolling it, and is
      // judged where focus scrolls it to, not here.
      const scrolls = (el) => /^(auto|scroll)$/.test(getComputedStyle(el).overflowX);
      const scrolled = (el) => {
        for (let up = el.parentElement; up && up !== bar; up = up.parentElement) if (scrolls(up)) return true;
        return false;
      };
      const outside = Array.from(bar.querySelectorAll('fieldset, .toolbar-row, label, input, select, button, span'))
        .filter((el) => el.getClientRects().length > 0 && !scrolled(el))
        .map((el) => ({ what: describe(el), box: boxOf(el) }))
        .filter((c) => c.box.right > c.box.left && (c.box.right > box.right + 0.5 || c.box.left < box.left - 0.5));
      const fields = byId('bounds-manual-fields');
      const boundsShown = !!fields && fields.getClientRects().length > 0;
      const controls = byId('bounds-fieldset')
        ? Array.from(byId('bounds-fieldset').querySelectorAll('label, button, input'))
          .filter((el) => el.getClientRects().length > 0 && !fields.contains(el))
        : [];
      return {
        box,
        outside,
        boundsFields: boundsShown ? boxOf(fields) : null,
        controlHeight: controls.reduce((h, el) => Math.max(h, el.getBoundingClientRect().height), 0),
        manualHeight: boundsShown
          ? Array.from(fields.querySelectorAll('label, input'))
            .reduce((h, el) => Math.max(h, el.getBoundingClientRect().height), 0)
          : 0,
        pageScrollsSideways: document.documentElement.scrollWidth > document.documentElement.clientWidth + 1,
        viewportWidth: document.documentElement.clientWidth,
        boundsScroll: fields ? { left: fields.scrollLeft, room: fields.scrollWidth - fields.clientWidth } : null,
        boundsFade: fields ? { left: fields.classList.contains('fade-left'), right: fields.classList.contains('fade-right') } : null,
        // The chevrons drawn at the line's ends while there is more that way:
        // their content as the page computes it, '' for none.
        boundsCue: fields && fields.parentElement
          ? {
            left: (() => { const c = getComputedStyle(fields.parentElement, '::before').content; return c === 'none' ? '' : c.replace(/"/g, ''); })(),
            right: (() => { const c = getComputedStyle(fields.parentElement, '::after').content; return c === 'none' ? '' : c.replace(/"/g, ''); })(),
          }
          : null,
        boundsPairs: fields
          ? Array.from(fields.querySelectorAll('.bounds-pair')).map((pair) => ({
            label: pair.querySelector('.bounds-axis').textContent,
            labelBox: boxOf(pair.querySelector('.bounds-axis')),
            inputs: Array.from(pair.querySelectorAll('input')).map(boxOf),
            // How far each field's text is wider than the room inside it,
            // measured in the field's own font (a focused field's scroll
            // width also counts its caret).
            clipped: Array.from(pair.querySelectorAll('input')).map((el) => {
              const cs = getComputedStyle(el);
              const ctx = document.createElement('canvas').getContext('2d');
              ctx.font = cs.font;
              const room = el.clientWidth - parseFloat(cs.paddingLeft) - parseFloat(cs.paddingRight);
              return Math.max(0, Math.ceil(ctx.measureText(el.value).width - room));
            }),
            values: Array.from(pair.querySelectorAll('input')).map((el) => el.value),
            titles: Array.from(pair.querySelectorAll('input')).map((el) => el.title),
            paged: fields.classList.contains('paged'),
            need: Math.round(pair.scrollWidth),
          }))
          : [],
        wheelPrevented,
        keyPrevented,
        liveWrites,
        liveSaid: byId('status-said') ? plain(byId('status-said').textContent) : null,
        focusedId: document.activeElement ? document.activeElement.id || null : null,
        focused: document.activeElement && document.activeElement !== document.body && bar.contains(document.activeElement)
          ? boxOf(document.activeElement) : null,
      };
    }
    function report() {
      const overlays = byId('overlay-fieldset');
      const vectors = byId('vector-fieldset');
      const picker = byId('picker-projection');
      const variable = byId('slice-variable');
      const chosen = variable && variable.selectedOptions[0];
      const messages = byId('message-pick');
      const messageRow = byId('message-pick-row');
      const picked = messages && messages.selectedOptions[0];
      const fieldB = byId('compare-field-b');
      const displayOf = (id) => (byId(id) ? getComputedStyle(byId(id)).display : null);
      const describe = (el) => el.tagName.toLowerCase() + (el.id ? '#' + el.id : '') +
        (typeof el.className === 'string' && el.className.trim() ? '.' + el.className.trim().split(/\\s+/).join('.') : '');
      return {
        resampling: byId('picker-resampling') ? byId('picker-resampling').value : null,
        messageRowDisplay: displayOf('message-pick-row'),
        animateRowDisplay: displayOf('animate-row'),
        shownWhileHidden: Array.from(document.querySelectorAll('[hidden]'))
          .filter((el) => getComputedStyle(el).display !== 'none')
          .map(describe),
        messageOffers: messages && messageRow && !messageRow.hidden
          ? Array.from(messages.options).map((o) => o.textContent)
          : null,
        messagePicked: picked ? picked.textContent : '',
        compareFieldB: fieldB ? fieldB.value : null,
        compareShown: byId('compare-fieldset') ? byId('compare-fieldset').getClientRects().length > 0 : null,
        compareFieldBControl: (() => {
          const el = fieldB ? fieldB.closest('label') : byId('compare-dims');
          if (!el) return null;
          return {
            visibility: seen(el),
            controls: Array.from(el.querySelectorAll('select, input')).map(seen),
            box: boxOf(el),
            rowHeight: (() => {
              const cs = getComputedStyle(el);
              const px = (v) => parseFloat(v) || 0;
              const tallest = Array.from(el.querySelectorAll('select, input'))
                .reduce((h, c) => Math.max(h, c.getBoundingClientRect().height), 0);
              return tallest + px(cs.paddingTop) + px(cs.paddingBottom) + px(cs.borderTopWidth) + px(cs.borderBottomWidth);
            })(),
            steppers: el.querySelectorAll('.slice-index').length,
            cut: (() => {
              const r = el.getBoundingClientRect();
              return Array.from(el.querySelectorAll('.slice-index')).filter((c) => {
                const b = c.getBoundingClientRect();
                return b.left < r.left - 0.5 || b.right > r.right + 0.5 || b.top < r.top - 0.5 || b.bottom > r.bottom + 0.5;
              }).length;
            })(),
          };
        })(),
        vectorFieldVisibility: Object.fromEntries(
          ['vector-field-v-label', 'vector-spacing-label']
            .map((id) => [id, byId(id) ? seen(byId(id)) : null])),
        canvasPainted: (() => {
          const canvas = byId('canvas');
          const ctx = canvas && canvas.width > 0 && canvas.height > 0 ? canvas.getContext('2d') : null;
          if (!ctx) return false;
          const data = ctx.getImageData(0, 0, canvas.width, canvas.height).data;
          for (let i = 3; i < data.length; i += 4) if (data[i] !== 0) return true;
          return false;
        })(),
        colorbarShown: !!byId('colorbar') && byId('colorbar').getClientRects().length > 0,
        colorbarLabels: [byId('cb-min').textContent, byId('cb-max').textContent],
        colorbar: (function () {
          const bar = byId('colorbar');
          const canvas = byId('cb-canvas');
          if (!bar || !canvas || bar.getClientRects().length === 0 || !bar.dataset.drawn) return null;
          const drawn = JSON.parse(bar.dataset.drawn);
          const cssW = canvas.getBoundingClientRect().width;
          return {
            record: drawn,
            box: boxOf(bar),
            pixels: canvas.width > 0 ? canvas.toDataURL('image/png') : '',
            ratio: cssW > 0 ? canvas.width / cssW : 1,
            ramp: JSON.parse(bar.dataset.ramp || '{"top":0,"bottom":0}'),
            barWidth: Number(bar.dataset.barWidth || 0),
            paints: Number(bar.dataset.paints || 0),
            words: Array.from(bar.querySelectorAll('span')).filter((w) => w.id !== 'cb-ticks').map((w) => ({
              id: w.id || w.className,
              text: w.textContent,
              read: !w.closest('[hidden]') && getComputedStyle(w).display !== 'none',
              seen: w.getClientRects().length > 0 && getComputedStyle(w).visibility !== 'hidden',
              box: boxOf(w),
            })),
            role: bar.getAttribute('role'),
            label: bar.getAttribute('aria-label'),
          };
        })(),
        overlayHidden: !!(overlays && overlays.hasAttribute('hidden')),
        vectorNote: vectors ? byId('vector-note').textContent : null,
        vectorNoteShown: vectors ? seen(byId('vector-note')) === 'visible' : null,
        vectorPairNote: vectors ? byId('vector-pair-note').textContent : null,
        vectorSearchNote: vectors ? byId('vector-search-note').textContent : null,
        vectorSearchNoteShown: vectors ? seen(byId('vector-search-note')) === 'visible' : null,
        vectorFrameShown: vectors && byId('vector-frame-label') ? seen(byId('vector-frame-label')) === 'visible' : null,
        paletteNote: byId('palette-note') && !byId('palette-note').hidden ? byId('palette-note').textContent : null,
        pageErrors: pageErrors.slice(),
        vectorRow: vectors && byId('vector-fieldset').getClientRects().length > 0
          ? {
            height: byId('vector-fieldset').getBoundingClientRect().height,
            control: byId('overlay-vectors').parentElement.getBoundingClientRect().height,
          }
          : null,
        coastlines: byId('overlay-coastlines').checked,
        graticule: byId('overlay-graticule').checked,
        contours: byId('overlay-contours').checked,
        controlDisplay: controlsBy((el) => getComputedStyle(el).display),
        controlShown: controlsBy((el) => el.getClientRects().length > 0),
        unavailable: unavailableLine(),
        docHasFocus: document.hasFocus(),
        focusCalls: focusCalls.slice(),
        focusRing: (() => {
          const el = document.activeElement;
          if (!el || el === document.body) return null;
          const cs = getComputedStyle(el);
          return { focusVisible: el.matches(':focus-visible'), outlineStyle: cs.outlineStyle, outlineWidth: cs.outlineWidth, outlineColor: cs.outlineColor };
        })(),
        copiedImageBytes: document.body.dataset.copiedImageBytes ? Number(document.body.dataset.copiedImageBytes) : null,
        focused: document.activeElement ? describe(document.activeElement) + (document.activeElement.closest('#unavailable') ? ' in #unavailable' : '') : null,
        projection: picker.value,
        projectionDisabled: picker.disabled,
        projectionOffers: Array.from(picker.options).map((o) => o.value),
        // The readout's two lines (#1973): the reading, and how it was obtained.
        probe: plain((byId('probe').querySelector('.probe-value') || { textContent: '' }).textContent),
        probeHow: plain((byId('probe').querySelector('.probe-how') || { textContent: '' }).textContent),
        sliceVariable: variable ? (chosen ? chosen.textContent : '') : null,
        sliceVariables: variable ? Array.from(variable.options).map((o) => o.textContent) : null,
        sliceVariablesDisabled: variable
          ? Array.from(variable.options).filter((o) => o.disabled).map((o) => o.textContent + ' | ' + o.title)
          : null,
        title: byId('title-line').textContent,
        breadcrumb: byId('crumbs') ? plain(byId('crumbs').textContent) : '',
        badge: byId('format-badge') && !byId('format-badge').hidden ? byId('format-badge').textContent : null,
        turnedNote: byId('grid-turned-note') && !byId('grid-turned-note').hidden
          ? byId('grid-turned-line').textContent
          : null,
        turnedDisclosure: (() => {
          const note = byId('grid-turned-note');
          if (!note || note.hidden) return null;
          const line = byId('grid-turned-line');
          const full = byId('grid-turned-full');
          // A closed disclosure's body keeps its boxes on a newer Chromium.
          const shown = note.open && full.getClientRects().length > 0 && getComputedStyle(full).visibility === 'visible';
          let whole = null;
          if (shown) {
            const r = full.getBoundingClientRect();
            const hit = document.elementFromPoint(r.left + r.width / 2, r.bottom - 8);
            whole = {
              text: full.textContent,
              box: boxOf(full),
              overflows: full.scrollWidth > full.clientWidth + 1 || full.scrollHeight > full.clientHeight + 1,
              covered: hit ? !full.contains(hit) : null,
            };
          }
          return {
            open: note.open === true,
            expanded: line.getAttribute('aria-expanded'),
            tag: line.tagName.toLowerCase(),
            tabIndex: line.tabIndex,
            focused: document.activeElement === line,
            title: line.title,
            full: whole,
          };
        })(),
        caption: byId('projection-summary').textContent,
        drawnControlsShown: Object.fromEntries(Object.entries({
          frame: document.querySelector('.render-area'),
          linePlot: labelOf('line-toggle'),
          zonal: labelOf('zonal-toggle'),
          crossSectionNote: byId('cross-section-note'),
          flipY: labelOf('flip-y'),
          projection: labelOf('picker-projection'),
          colormap: labelOf('picker-colormap'),
          range: document.querySelector('input[name="range-mode"]'),
          overlay: byId('overlay-fieldset'),
        }).map(([k, el]) => [k, el ? el.getClientRects().length > 0 : null])),
        sliceAxesShown: byId('slice-y')
          ? {
            y: byId('slice-y').getClientRects().length > 0,
            x: byId('slice-x').getClientRects().length > 0,
            steppers: Array.from(byId('slice-dims').querySelectorAll('.slice-index'))
              .some((el) => el.getClientRects().length > 0),
          }
          : null,
        text: [plain(document.body.innerText)].concat(
          Array.from(document.querySelectorAll('[title], [aria-label], [placeholder]'))
            .filter((el) => el.getClientRects().length > 0)
            .flatMap((el) => ['title', 'aria-label', 'placeholder'].map((a) => el.getAttribute(a) || '')),
        ).join('\\n'),
        status: plain(byId('status').textContent),
        contourStatus: byId('contour-status').textContent,
        fieldVisibility: Object.fromEntries(
          ['graticule-spacing-label', 'contour-interval-label', 'contours-only-label', 'bounds-manual-fields']
            .map((id) => [id, byId(id) ? seen(byId(id)) : null])),
        vectorStatus: byId('vector-status').textContent,
        vectorPicked: ['vector-field-u', 'vector-field-v'].map((id) => {
          const sel = byId(id);
          const o = sel && sel.selectedIndex >= 0 ? sel.options[sel.selectedIndex] : null;
          return o ? o.textContent.trim() : null;
        }),
        vectorScale: byId('vector-scale') ? byId('vector-scale').textContent : null,
        overlayStatus: byId('overlay-status').textContent,
        exportStatus: byId('export-status').textContent,
        exportStatusClipped: clipped(byId('export-status')),
        exportStatusFailed: byId('export-status').classList.contains('failed'),
        rangeNote: byId('range-note') && byId('range-note').getClientRects().length > 0
          ? byId('range-note').textContent : null,
        logBox: byId('scale-log')
          ? {
            checked: byId('scale-log').checked,
            disabled: byId('scale-log').disabled,
            title: byId('scale-log').title,
            labelTitle: byId('scale-log').closest('label').title,
            describedBy: byId('scale-log').getAttribute('aria-describedby'),
            reasonNode: byId('scale-log-reason') ? byId('scale-log-reason').textContent : null,
          }
          : null,
        disabledControls: Array.from(document.querySelectorAll('input:disabled, button:disabled, select:disabled')).map((el) => {
          const label = el.closest('label');
          const box = el.closest('[id]:not(input):not(button):not(select)');
          const ids = (el.getAttribute('aria-describedby') || '').split(/\\s+/).filter((s) => s);
          return {
            id: el.id || ((box ? box.id : '') + '[data-dim=' + el.getAttribute('data-dim') + ']'),
            shown: el.getClientRects().length > 0,
            title: el.title,
            labelTitle: label ? label.title : null,
            description: ids.length === 0 ? null
              : ids.map((id) => byId(id) ? byId(id).textContent : '<missing ' + id + '>').join(' '),
          };
        }),
        focusedId: document.activeElement ? document.activeElement.id || '' : '',
        variableNote: byId('slice-variable-note') ? byId('slice-variable-note').textContent : null,
        keptNote: byId('kept-note') && byId('kept-note').getClientRects().length > 0
          ? byId('kept-note').textContent : null,
        canvasOpacity: byId('canvas') ? getComputedStyle(byId('canvas')).opacity : null,
        rangeInvalid: ['range-min', 'range-max']
          .filter((id) => byId(id) && byId(id).getAttribute('aria-invalid') === 'true'),
        compareBox: byId('compare-dims') ? (() => {
          const box = getComputedStyle(byId('compare-dims'));
          return {
            background: box.backgroundColor,
            toolbarBackground: getComputedStyle(byId('compare-dims').closest('.toolbar')).backgroundColor,
            border: box.borderTopColor,
            borderWidth: box.borderTopWidth,
          };
        })() : null,
        rangeFields: ['range-min', 'range-max'].map((id) => (byId(id) ? byId(id).value : null)),
        playDisabled: !!(byId('anim-play') && byId('anim-play').disabled),
        busy: byId('busy') ? {
          shown: !byId('busy').hidden,
          text: byId('busy-text') ? byId('busy-text').textContent : '',
          cancelEnabled: !!byId('cancel-work') && !byId('cancel-work').disabled,
          visibility: getComputedStyle(byId('busy')).visibility,
          ...(() => {
            const a = byId('busy').getAnimations()[0];
            return {
              showDelayMs: a ? Number(a.effect.getTiming().delay) : null,
              showDone: !!a && a.playState === 'finished',
            };
          })(),
        } : null,
        busyPlace: byId('busy') ? (() => {
          const busy = byId('busy');
          const shown = (el) => (el && el.getClientRects().length > 0 ? boxOf(el) : null);
          const hit = (id) => {
            const el = byId(id);
            if (!el || el.getClientRects().length === 0) return null;
            const r = el.getBoundingClientRect();
            const top = document.elementFromPoint((r.left + r.right) / 2, (r.top + r.bottom) / 2);
            return !!top && el.contains(top);
          };
          const others = {};
          for (const el of document.querySelectorAll('[id]')) {
            if (busy.contains(el) || el.getClientRects().length === 0) continue;
            others[el.id] = boxOf(el);
          }
          // What is left of the window once every ancestor that clips has cut
          // it: the part of the page the box can be seen in.
          const seen = { left: 0, top: 0, right: window.innerWidth, bottom: window.innerHeight };
          for (let at = busy.parentElement; at && at !== document.body; at = at.parentElement) {
            const style = getComputedStyle(at);
            if (style.overflowX === 'visible' && style.overflowY === 'visible') continue;
            const r = at.getBoundingClientRect();
            seen.left = Math.max(seen.left, r.left);
            seen.top = Math.max(seen.top, r.top);
            seen.right = Math.min(seen.right, r.right);
            seen.bottom = Math.min(seen.bottom, r.bottom);
          }
          // The box's corners and middle at which something else is on top.
          const covered = [];
          const b = busy.getBoundingClientRect();
          if (busy.getClientRects().length > 0) {
            for (const [fx, fy] of [[0, 0], [1, 0], [0, 1], [1, 1], [0.5, 0.5]]) {
              const x = b.left + 3 + (b.width - 6) * fx;
              const y = b.top + 3 + (b.height - 6) * fy;
              const top = document.elementFromPoint(x, y);
              if (!top || !busy.contains(top)) covered.push(fx + ',' + fy + ':' + (top ? top.id || top.className || top.tagName : 'nothing'));
            }
          }
          const drawn = getComputedStyle(busy);
          // Just past each side of the map's box, whether the picture or its
          // lines are on screen there. The overlay is let be hit to see it.
          const wrap = document.querySelector('.canvas-wrap').getBoundingClientRect();
          const lines = byId('overlay');
          lines.style.pointerEvents = 'auto';
          const pictureOutside = [];
          for (const [side, x, y] of [['left', wrap.left - 6, (wrap.top + wrap.bottom) / 2], ['right', wrap.right + 6, (wrap.top + wrap.bottom) / 2]]) {
            for (const top of document.elementsFromPoint(x, y)) {
              if (top === lines || top === byId('canvas')) pictureOutside.push(side + ':' + top.id);
            }
          }
          lines.style.pointerEvents = '';
          const img = byId('canvas').getBoundingClientRect();
          const middle = document.elementFromPoint((img.left + img.right) / 2, (img.top + img.bottom) / 2);
          return {
            mapMiddle: middle ? middle.id : '',
            pictureOutside,
            box: shown(busy),
            seen,
            covered,
            paint: { background: drawn.backgroundColor, border: drawn.borderTopColor },
            cancel: shown(byId('cancel-work')),
            image: boxOf(byId('canvas')),
            keptNote: shown(byId('kept-note')),
            colorbar: shown(byId('colorbar')),
            hits: { 'drawer-toggle': hit('drawer-toggle'), 'open-new-panel': hit('open-new-panel'), 'cancel-work': hit('cancel-work') },
            userSelect: getComputedStyle(busy).userSelect,
            cursor: getComputedStyle(busy).cursor,
            others,
          };
        })() : null,
        canvasVisibility: byId('canvas').style.visibility,
        image: boxOf(byId('canvas')),
        viewportHeight: window.innerHeight,
        layout: panelLayout(),
        plotRow: boxOf(document.querySelector('.plot-row')),
        linePlot: linePlot(),
        rails: rails(),
        toolbar: toolbarLayout(),
        drawnLines: {
          status: textLines(byId('status')).map(plain),
          probe: textLines(byId('probe')).map(plain),
          breadcrumb: byId('crumbs') ? textLines(byId('crumbs')).map(plain) : [],
          lineCaption: textLines(byId('line-caption')).map(plain),
        },
        steppers: steppers(),
        animateLabel: byId('anim-frame') ? byId('anim-frame').textContent : null,
        transport: transport(),
        panelButtons: panelButtons(),
        exports: Array.from(document.querySelectorAll('.toolbar button'))
          .filter((b) => /^Export /.test(b.textContent.trim()))
          .map((b) => ({
            id: b.id,
            text: b.textContent.trim(),
            row: Array.from(document.querySelectorAll('.toolbar-row')).indexOf(b.closest('.toolbar-row')),
            shown: b.getClientRects().length > 0,
            title: b.getAttribute('title'),
          })),
        themeKind: document.body.getAttribute('data-vscode-theme-kind') || document.body.className,
        contoursColor: (document.getElementById('color-contours') || {}).value || null,
        coastlineColor: (document.getElementById('color-coastline') || {}).value || null,
        vectorsColor: (document.getElementById('color-vectors') || {}).value || null,
        foreground: getComputedStyle(document.documentElement).getPropertyValue('--vscode-foreground').trim(),
        vectorKey: vectorKey(),
        exportedKey: document.body.dataset.exportedKey ? JSON.parse(document.body.dataset.exportedKey) : null,
        exportedColorbarLabels: document.body.dataset.exportedLabels ? JSON.parse(document.body.dataset.exportedLabels) : null,
        exportedLabelBoxes: document.body.dataset.exportedLabelBoxes ? JSON.parse(document.body.dataset.exportedLabelBoxes) : null,
        exportedColorbar: document.body.dataset.exportedColorbar ? JSON.parse(document.body.dataset.exportedColorbar) : null,
        exportedMap: document.body.dataset.exportedMap ? JSON.parse(document.body.dataset.exportedMap) : null,
        // What the PNG wrote in the color bar's place under Contours "only".
        exportedContourKey: document.body.dataset.exportedContourKey || '',
        exportedFooter: document.body.dataset.exportedFooter || '',
        exportedHeading: document.body.dataset.exportedHeading || '',
        exportedSubLine: document.body.dataset.exportedSubLine || '',
        exportedContourKeyLines: document.body.dataset.exportedContourKeyLines
          ? JSON.parse(document.body.dataset.exportedContourKeyLines) : [],
        // Which of the bar and the contour key are on screen, and the key's text.
        colorBar: !!byId('colorbar') && byId('colorbar').getClientRects().length > 0,
        // A key held unseen, keeping its room (#2131), shows no text.
        contourKey: byId('contour-key') && byId('contour-key').getClientRects().length > 0
          && getComputedStyle(byId('contour-key')).visibility !== 'hidden'
          ? byId('contour-key').textContent.replace(/\\u00a0/g, ' ') : null,
        contourKeyLines: byId('contour-key') && byId('contour-key').getClientRects().length > 0
          ? visualLines(byId('contour-key')) : null,
        canvasWidth: byId('canvas').getBoundingClientRect().width,
        renderAreaWidth: byId('render-area').getBoundingClientRect().width,
        renderAreaRight: byId('render-area').getBoundingClientRect().right,
        contourKeyRight: byId('contour-key').getBoundingClientRect().right,
        contourKeyOverflows: !!byId('contour-key')
          && Array.from(byId('contour-key').children).some((c) => c.scrollWidth > byId('contour-key').clientWidth + 1),
        contourInk: contourInk(),
        coastlineInk: layerInk('color-coastline'),
        graticuleInk: layerInk('color-graticule', 40),
        inventory: inventory(),
        groupSteppers: groupSteppers(),
      };
    }
    // Draw message \`n\` from the list: its own row, or its group's sliders
    // when its group is the one drawn. Each slider but the last is moved as
    // a drag moves it, and the last is let go, so one message is asked for.
    function drawMessage(n) {
      const row = document.querySelector('#inventory button.inv-draw[data-message-index="' + n + '"]');
      const data = JSON.parse(document.querySelector('script[type="application/json"]#fieldglass-page-data').textContent);
      const groups = data.groups || [];
      let group = -1;
      let cell = null;
      groups.forEach((g, i) => g.cells.forEach((c) => { if (c.message === n) { group = i; cell = c; } }));
      if (row) { row.click(); return; }
      if (group < 0) throw new Error('no row and no group for message ' + n);
      const shown = document.querySelector('#group-label');
      if (!shown || shown.textContent !== groups[group].label) {
        throw new Error('message ' + n + ' is in "' + groups[group].label + '", not the group drawn');
      }
      const sliders = Array.from(document.querySelectorAll('#group-dims input[data-gdim]'));
      const moved = sliders.filter((s) => Number(s.value) !== cell.at[Number(s.dataset.gdim)]);
      if (moved.length === 0) throw new Error('message ' + n + ' is drawn already');
      moved.forEach((s, i) => {
        s.value = String(cell.at[Number(s.dataset.gdim)]);
        s.dispatchEvent(new Event(i === moved.length - 1 ? 'change' : 'input', { bubbles: true }));
      });
    }
    // A GRIB group's sliders (#2293), \`null\` on a page without the row.
    function groupSteppers() {
      const row = byId('group-row');
      if (!row) return null;
      return {
        shown: row.getClientRects().length > 0,
        label: (byId('group-label') || {}).textContent || '',
        note: (byId('group-note') || {}).textContent || '',
        box: boxOf(byId('group-dims')),
        fitted: byId('group-dims').dataset.fitted === String(byId('group-dims').getBoundingClientRect().width),
        sliders: Array.from(row.querySelectorAll('#group-dims .group-index')).map((l) => {
          const input = l.querySelector('input[type="range"]');
          const coord = l.querySelector('.slice-coord');
          return {
            nameBox: boxOf(l.querySelector('.slice-name')),
            sliderBox: boxOf(l.querySelector('.group-slider')),
            textBox: boxOf(coord),
            placeBox: boxOf(l.querySelector('.slice-len')),
            textLines: coord ? textLines(coord) : [],
            fullText: coord && coord.hasAttribute('title') ? coord.getAttribute('title') : null,
            name: (l.querySelector('.slice-name') || {}).textContent || '',
            value: input ? Number(input.value) : null,
            max: input ? Number(input.max) : null,
            valueText: input ? input.getAttribute('aria-valuetext') : null,
            label: input ? input.getAttribute('aria-label') : null,
            text: coord ? plain(coord.textContent) : '',
            missing: !!coord && coord.classList.contains('missing'),
            place: (l.querySelector('.slice-len') || {}).textContent || '',
            placeAfter: l.querySelector('.slice-len') ? getComputedStyle(l.querySelector('.slice-len'), '::after').content : '',
            marks: Array.from(l.querySelectorAll('.group-marks > i')).map((i) => (i.classList.contains('gone') ? 'gone' : 'here')),
            focused: document.activeElement === input,
          };
        }),
      };
    }
    // The editor's list of the file's contents (#1055), \`null\` on a page
    // without one.
    function squish(t) { return String(t).replace(/\\s+/g, ' ').trim(); }
    function inventory() {
      const inv = byId('inventory');
      if (!inv) return null;
      const body = byId('inventory-body');
      const open = byId('open-new-panel');
      return {
        shown: !!body && body.getClientRects().length > 0,
        label: (inv.querySelector('.inv-label') || {}).textContent || '',
        box: boxOf(inv),
        sections: Array.from(inv.querySelectorAll('details.inv-section')).map((d) => ({
          id: d.dataset.section,
          title: d.querySelector('.inv-title').textContent,
          open: d.open,
          chips: Array.from(d.querySelectorAll('.inv-chips li')).map((li) => li.textContent),
        })),
        rows: Array.from(inv.querySelectorAll('.inv-row')).map((row) => {
          const b = row.querySelector('button.inv-draw');
          const section = row.closest('details.inv-section');
          const reason = row.querySelector('.inv-reason');
          const said = reason && reason.querySelector('.reason-text');
          const marker = reason && reason.querySelector('.not-drawn');
          const issue = reason && reason.querySelector('a.reason-issue');
          return {
            section: section ? section.dataset.section : null,
            name: squish((row.querySelector('.inv-name') || {}).textContent || ''),
            meta: squish((row.querySelector('.inv-meta') || {}).textContent || ''),
            button: b ? { tag: b.tagName.toLowerCase(), type: b.type, message: b.dataset.messageIndex ?? null, variable: b.dataset.variableIndex ?? null, group: b.dataset.group ?? null } : null,
            current: !!b && b.getAttribute('aria-current') === 'true',
            reason: reason ? (said ? squish(said.textContent) : '') : null,
            notDrawn: marker ? { text: squish(marker.textContent), label: marker.getAttribute('aria-label'), shown: marker.getClientRects().length > 0 } : null,
            issue: issue ? { href: issue.getAttribute('href'), text: squish(issue.textContent) } : null,
            chooseGrid: !!(reason && reason.querySelector('button.choose-grid')),
            details: Array.from(row.querySelectorAll('.inv-details dt')).map((dt) => [dt.textContent, squish(dt.nextElementSibling.textContent)]),
          };
        }),
        focusedRow: document.activeElement && document.activeElement.classList.contains('inv-draw')
          ? (document.activeElement.dataset.messageIndex ?? 'v' + document.activeElement.dataset.variableIndex)
          : null,
        openNewPanel: open ? { shown: open.getClientRects().length > 0, text: open.textContent, title: open.title } : null,
        cursor: (() => {
          const b = inv.querySelector('button.inv-draw');
          return b ? getComputedStyle(b).cursor : null;
        })(),
      };
    }
    // The text of an element as the browser broke it into lines: each character
    // is placed by a Range, and the ones sharing a top share a line (#1510).
    function visualLines(el) {
      const lines = [];
      let bottom = null;
      const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
      for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        for (let i = 0; i < node.length; i++) {
          const r = document.createRange();
          r.setStart(node, i);
          r.setEnd(node, i + 1);
          const box = r.getClientRects()[0];
          if (!box) continue;
          if (bottom === null || box.top >= bottom - 1) { lines.push(''); bottom = box.bottom; }
          lines[lines.length - 1] += node.data[i];
        }
      }
      return lines.map((l) => l.replace(/\\u00a0/g, ' ').trim());
    }
    // How many of the overlay canvas's pixels are near the Contours color
    // (#1484): 0 when no isoline is on screen. Read only with Contours on.
    function contourInk() {
      const o = byId('overlay');
      const picked = (byId('color-contours') || {}).value;
      if (!o || !picked || !byId('overlay-contours').checked || !o.width || !o.height) return 0;
      const want = [1, 3, 5].map((i) => parseInt(picked.slice(i, i + 2), 16));
      const px = o.getContext('2d').getImageData(0, 0, o.width, o.height).data;
      let n = 0;
      for (let i = 0; i < px.length; i += 4) {
        if (px[i + 3] > 100 && want.every((v, k) => Math.abs(px[i + k] - v) < 60)) n++;
      }
      return n;
    }
    // How many of the overlay canvas's pixels are near a layer's color, the
    // coastline's (#2131) or the graticule's (#2142), ticked or not: an
    // unticked layer must not be on screen. The graticule is stroked at
    // 0.35 alpha, so its pixels are read down to \`minAlpha\`.
    function layerInk(colorId, minAlpha = 100) {
      const o = byId('overlay');
      const picked = (byId(colorId) || {}).value;
      if (!o || !picked || !o.width || !o.height) return 0;
      const want = [1, 3, 5].map((i) => parseInt(picked.slice(i, i + 2), 16));
      const px = o.getContext('2d').getImageData(0, 0, o.width, o.height).data;
      let n = 0;
      for (let i = 0; i < px.length; i += 4) {
        if (px[i + 3] > minAlpha && want.every((v, k) => Math.abs(px[i + k] - v) < 60)) n++;
      }
      return n;
    }
    // The arrow key (#1046): what the page says it drew, and the shaft as the
    // canvas holds it. A pixel counts as the shaft's when it is at least half
    // way from the key's backing to the arrow's color, and on the line
    // between the two: the label beside it is another color.
    function vectorKey() {
      const o = byId('overlay');
      if (!o || !o.dataset.vectorKey) return null;
      const drawn = JSON.parse(o.dataset.vectorKey);
      const ctx = o.getContext('2d');
      const [bx, by, bw] = drawn.box;
      const x0 = Math.max(0, Math.floor(bx));
      const x1 = Math.min(o.width, Math.ceil(bx + bw));
      const row = ctx.getImageData(x0, Math.floor(drawn.y), x1 - x0, 1).data;
      const back = ctx.getImageData(Math.floor(bx) + 1, Math.floor(by) + 1, 1, 1).data;
      const hex = drawn.color.replace('#', '');
      const ink = [0, 2, 4].map((k) => parseInt(hex.slice(k, k + 2), 16));
      const span = ink.reduce((sum, c, k) => sum + (c - back[k]) * (c - back[k]), 0);
      let from = -1;
      let to = -1;
      for (let x = 0; x < x1 - x0; x++) {
        let dot = 0;
        for (let k = 0; k < 3; k++) dot += (row[x * 4 + k] - back[k]) * (ink[k] - back[k]);
        const t = span > 0 ? dot / span : 0;
        let off = 0;
        for (let k = 0; k < 3; k++) {
          const d = row[x * 4 + k] - back[k] - t * (ink[k] - back[k]);
          off += d * d;
        }
        if (t >= 0.5 && Math.sqrt(off) < 60) {
          if (from < 0) from = x;
          to = x + 1;
        }
      }
      return {
        drawn: drawn,
        measured: from < 0 ? null : { from: x0 + from, to: x0 + to },
        canvas: { width: o.width, height: o.height },
        dpr: window.devicePixelRatio || 1,
      };
    }
    // The Animate row's transport buttons as drawn (#1042): each button's box
    // and labels, and the icons it shows, with every shape's box in the
    // icon's own 16 × 16 grid.
    function transport() {
      const row = document.querySelector('.animate-transport');
      if (!row) return null;
      return Array.from(row.querySelectorAll('button')).map((b) => ({
        id: b.id,
        ariaLabel: b.getAttribute('aria-label'),
        title: b.getAttribute('title'),
        text: b.textContent.trim(),
        color: getComputedStyle(b).color,
        box: boxOf(b),
        icons: Array.from(b.querySelectorAll('svg'))
          .filter((svg) => svg.getClientRects().length > 0)
          .map((svg) => ({
            name: svg.getAttribute('class'),
            box: boxOf(svg),
            viewBox: svg.getAttribute('viewBox'),
            fills: Array.from(svg.querySelectorAll('path')).map((p) => getComputedStyle(p).fill),
            shapes: Array.from(svg.querySelectorAll('path')).map((p) => {
              const r = p.getBBox();
              return { x: r.x, y: r.y, width: r.width, height: r.height };
            }),
          })),
      }));
    }
    ${PANEL_BUTTONS_SCRIPT}
    // The page's theme as drawn (#1056), for \`theme()\`.
    ${THEME_PROBE_SCRIPT}
    // A slice panel's index steppers, Field A's and Field B's (#1041).
    function steppers() {
      const main = byId('slice-dims');
      if (!main) return null;
      const read = (root) => Array.from(root.querySelectorAll('.slice-index')).map((el) => {
        const coord = el.querySelector('.slice-coord');
        const number = el.querySelector('.slice-number');
        return {
          dim: Number(number.dataset.dim),
          text: el.textContent.replace(/\\s+/g, ' ').trim(),
          coordinate: coord ? coord.textContent : null,
          coordinateLines: coord ? textLines(coord) : [],
          index: number.value,
          valueText: el.querySelector('input[type="range"]').getAttribute('aria-valuetext'),
          box: boxOf(el),
          nameBox: boxOf(el.querySelector('.slice-name')),
          lenBox: boxOf(el.querySelector('.slice-len')),
          numberBox: boxOf(number),
          coordinateBox: boxOf(coord),
          sliderBox: boxOf(el.querySelector('input[type="range"]')),
          reach: Array.from(el.querySelectorAll('*')).filter((p) => p.getClientRects().length > 0).reduce(
            (r, p) => { const b = p.getBoundingClientRect(); return { left: Math.min(r.left, b.left), right: Math.max(r.right, b.right, b.left + p.scrollWidth) }; },
            { left: Infinity, right: -Infinity }),
          after: getComputedStyle(el.querySelector('.slice-len'), '::after').content,
        };
      });
      const fieldB = byId('compare-dims');
      const style = (el) => {
        const s = getComputedStyle(el);
        return s.borderLeftStyle + ' ' + s.borderLeftWidth + ' ' + s.backgroundColor;
      };
      return {
        main: read(main),
        fieldB: fieldB ? read(fieldB) : [],
        mainText: main.textContent,
        fieldBText: fieldB ? fieldB.textContent : '',
        mainStyle: style(main),
        fieldBStyle: fieldB ? style(fieldB) : '',
      };
    }
    // Every control on the page with an id, by id, and each radio group's
    // choice, by name: what a snapshot has to carry across a rebuild (#1027).
    const settable = (el) => el.type !== 'button' && el.type !== 'file' && el.type !== 'radio';
    function controls() {
      const out = {};
      document.querySelectorAll('input[id], select[id]').forEach((el) => {
        if (settable(el)) out[el.id] = el.type === 'checkbox' ? el.checked : el.value;
      });
      document.querySelectorAll('input[type="radio"][name]:checked').forEach((el) => {
        out['radio:' + el.name] = el.value;
      });
      return out;
    }
    // Move every enabled control off its value, as a user would, firing the
    // events a user's edit fires. \`values\` gives a control a value of the
    // test's choosing; \`skip\` leaves one alone. Reports what moved, what
    // could not move (a select with one option), and what the driver did not
    // know how to move.
    function perturb(skip, values) {
      const moved = [];
      const stuck = [];
      const unknown = [];
      const fire = (el) => {
        el.dispatchEvent(new Event('input', { bubbles: true }));
        el.dispatchEvent(new Event('change', { bubbles: true }));
      };
      document.querySelectorAll('input[id], select[id]').forEach((el) => {
        if (!settable(el) || skip.includes(el.id) || el.matches(':disabled')) return;
        const before = el.type === 'checkbox' ? el.checked : el.value;
        if (el.id in values) el.value = String(values[el.id]);
        else if (el.type === 'checkbox') el.checked = !el.checked;
        else if (el.tagName === 'SELECT') {
          const other = Array.from(el.options).filter((o) => o.value !== el.value).pop();
          if (!other) { stuck.push(el.id); return; }
          el.value = other.value;
        } else if (el.type === 'number') {
          const step = Number(el.step) || 1;
          const now = el.value === '' ? NaN : Number(el.value);
          let next = Number.isFinite(now) ? now + step : (el.min !== '' ? Number(el.min) : 0) + step;
          if (el.max !== '' && next > Number(el.max)) next = (Number.isFinite(now) ? now : Number(el.max)) - step;
          el.value = String(next);
        } else if (el.type === 'color') {
          el.value = el.value.toLowerCase() === '#123456' ? '#654321' : '#123456';
        } else {
          unknown.push(el.id);
          return;
        }
        if ((el.type === 'checkbox' ? el.checked : el.value) !== before) moved.push(el.id);
        fire(el);
      });
      const groups = new Set();
      document.querySelectorAll('input[type="radio"][name]').forEach((el) => groups.add(el.name));
      groups.forEach((name) => {
        if (skip.includes('radio:' + name)) return;
        const other = Array.from(document.querySelectorAll('input[type="radio"][name="' + name + '"]'))
          .find((el) => !el.checked && !el.matches(':disabled'));
        if (!other) return;
        other.checked = true;
        moved.push('radio:' + name);
        fire(other);
      });
      return { moved: moved, stuck: stuck, unknown: unknown };
    }
    // Whether the rails and the line plot are fitted to their current size,
    // by the size each records it was last fitted for (data-fitted).
    function fitted() {
      const key = (el) => {
        const r = el.getBoundingClientRect();
        return Math.round(r.width) + 'x' + Math.round(r.height);
      };
      const rail = byId('axis-y');
      const railsOk = !rail || rail.getClientRects().length === 0 ||
        byId('plot-wrap').dataset.fitted === key(byId('canvas')) + '|' + Math.round(rail.getBoundingClientRect().width);
      const svg = byId('line-plot');
      const plotOk = !svg || svg.getClientRects().length === 0 || svg.dataset.fitted === key(svg);
      // The Bounds line pages from a ResizeObserver, which can run after this
      // check's first timer: until then it is laid out for the old width, and
      // on VS Code 1.85 also scrolled to its end (#1877). It is fitted once
      // whether it pages agrees with its width and the least width it needs.
      const line = byId('bounds-manual-fields');
      const need = line ? parseFloat(line.parentElement.style.getPropertyValue('--bounds-need')) : NaN;
      const boundsOk = !line || line.getClientRects().length === 0 || !(need > 0) ||
        line.classList.contains('paged') === (line.clientWidth < need);
      // A GRIB group's slider values are fitted to their row's width from a
      // ResizeObserver as well (#2702), and record the width they were
      // fitted at.
      const steps = byId('group-dims');
      const stepsOk = !steps || steps.getClientRects().length === 0 || steps.children.length === 0 ||
        steps.dataset.fitted === String(steps.getBoundingClientRect().width);
      return railsOk && plotOk && boundsOk && stepsOk;
    }
    // Run done once fitted() holds, checked every 16 ms (not by frames, which
    // a throttled page may not paint), or after five
    // seconds regardless, so a test reads what is there and says why.
    function whenFitted(done) {
      const start = Date.now();
      let nudged = false;
      const check = () => {
        if (fitted() || Date.now() - start > 5000) { done(); return; }
        // A resize the page has not seen after a while is told it the way a
        // window resize would; the page refits only what is stale.
        if (!nudged && Date.now() - start > 250) {
          nudged = true;
          window.dispatchEvent(new Event('resize'));
        }
        setTimeout(check, 16);
      };
      setTimeout(check, 0);
    }
    window.addEventListener('message', (ev) => {
      const m = ev.data;
      ${THEME_PROBE_HANDLER}
      if (m && m.type === 'test:controls') {
        api.postMessage({ type: 'test:controls', tag: m.tag, controls: controls() });
        return;
      }
      // What the page saved with setState, as VS Code keeps it (#1065).
      if (m && m.type === 'test:saved') {
        api.postMessage({ type: 'test:saved', tag: m.tag, saved: api.getState() ?? null });
        return;
      }
      // A timer of the page's own, answered when it fires. Timers fire in
      // the order they fall due, throttled or not, so its answer means a
      // shorter one the page set before it has fired too (#1259).
      if (m && m.type === 'test:timer') {
        setTimeout(() => api.postMessage({ type: 'test:timer', tag: m.tag }), m.ms);
        return;
      }
      // A window resize event with nothing resized, as a window that is
      // moved or that the browser tells of twice sends one (#1064).
      if (m && m.type === 'test:refit') {
        window.dispatchEvent(new Event('resize'));
        api.postMessage({ type: 'test:refit', tag: m.tag });
        return;
      }
      // A message posted to the provider as it is, as some page of this
      // panel's would post it: one already replaced, say (#1202).
      if (m && m.type === 'test:send') {
        api.postMessage(m.message);
        return;
      }
      // A message delivered to the page's own listeners from \`m.origin\`, or
      // from the page's own origin when that is null, as another frame
      // would deliver one (#1809). Listeners run as it is dispatched, so the
      // answer comes after they have.
      if (m && m.type === 'test:deliver') {
        const origin = m.origin === null ? window.origin : m.origin;
        window.dispatchEvent(new MessageEvent('message', { data: m.message, origin }));
        api.postMessage({ type: 'test:delivered', tag: m.tag });
        return;
      }
      // A stand-in for the clipboard and for the window's focus (#2343), so
      // a test checks what Copy Image does with the focus whatever the
      // display does with it. Xvfb without a window manager never gives
      // the window the focus, and with one it can come late. From the
      // first 'install', document.hasFocus() answers the stand-in's focus,
      // and the window's own focus and blur events stop at the window
      // before the page hears them; only the stand-in's reach it.
      // navigator.clipboard.write is refused with NotAllowedError, as the
      // browser refuses a page without the focus, while the stand-in has
      // none, and with the error set otherwise. 'install' sets the focus
      // and starts a fresh record; blurOnWrite takes the focus away at the
      // next writes, as VS Code can as the panel is revealed, and
      // refocusMs gives it back that long after each (none if null).
      // 'focus' gives the focus now. The answer is the record.
      if (m && m.type === 'test:clipboard') {
        if (!clipboardStandIn) {
          const s = { focused: false, writes: [], blurOnWrite: 0, refocusMs: null, error: null, since: 0, focusedAt: [] };
          clipboardStandIn = s;
          const stopReal = (e) => { if (e.target === window && e.isTrusted) e.stopImmediatePropagation(); };
          window.addEventListener('focus', stopReal, true);
          window.addEventListener('blur', stopReal, true);
          document.hasFocus = () => s.focused;
          Object.defineProperty(navigator, 'clipboard', { configurable: true, value: {
            write(items) {
              const w = { at: performance.now() - s.since, focused: null, types: [], bytes: null };
              s.writes.push(w);
              for (const item of items) w.types.push(...item.types);
              if (items[0] && items[0].types.includes('image/png')) {
                items[0].getType('image/png').then((b) => { w.bytes = b.size; }, () => undefined);
              }
              if (s.blurOnWrite > 0) {
                s.blurOnWrite--;
                s.focused = false;
                window.dispatchEvent(new Event('blur'));
                if (s.refocusMs !== null) setTimeout(clipboardFocus, s.refocusMs);
              }
              w.focused = s.focused;
              if (!s.focused) {
                return Promise.reject(new DOMException("Failed to execute 'write' on 'Clipboard': Document is not focused.", 'NotAllowedError'));
              }
              return s.error ? Promise.reject(new Error(s.error)) : Promise.resolve();
            },
          } });
        }
        const s = clipboardStandIn;
        if (m.op === 'install') {
          Object.assign(s, { focused: !!m.focused, writes: [], blurOnWrite: m.blurOnWrite || 0,
            refocusMs: m.refocusMs ?? null, error: m.error ?? null, since: performance.now(), focusedAt: [] });
        } else if (m.op === 'focus') clipboardFocus();
        api.postMessage({ type: 'test:clipboard', tag: m.tag, record: {
          focused: s.focused, writes: s.writes.map((w) => Object.assign({}, w)), focusedAt: s.focusedAt.slice(),
        } });
        return;
      }
      if (m && m.type === 'test:perturb') {
        const done = perturb(m.skip, m.values);
        api.postMessage({ type: 'test:perturbed', tag: m.tag, moved: done.moved, stuck: done.stuck, unknown: done.unknown });
        return;
      }
      // A wheel turn or a drag over the image, at fractions of its width and
      // height from the top left, as a user zooms or pans (#1147). A drag
      // ends with the click a browser fires after the button comes up, or,
      // released outside the image (m.outside), with none: the browser fires
      // a click on what the press and the release share, not on the image.
      // A wheel can instead name a point of the page (m.client), as a pointer
      // held still while the map under it is redrawn (#1228); the reply says
      // which point it turned at.
      if (m && (m.type === 'test:wheel' || m.type === 'test:drag')) {
        const r = byId('canvas').getBoundingClientRect();
        const at = (f) => ({ clientX: r.left + r.width * f[0], clientY: r.top + r.height * f[1] });
        const wrap = document.querySelector('.canvas-wrap');
        let point = null;
        // Whether the page canceled the wheel, so the browser would not
        // scroll the page with it (#1269).
        let prevented = null;
        // The preview the image is drawn under, either side of the gesture:
        // a wheel the page takes moves it at once (#1257).
        const transform = [byId('canvas').style.transform];
        if (m.type === 'test:wheel') {
          point = m.client ? { clientX: m.client[0], clientY: m.client[1] } : at(m.at);
          prevented = !wrap.dispatchEvent(new WheelEvent('wheel', Object.assign(
            { bubbles: true, cancelable: true, deltaY: m.deltaY }, point)));
        } else {
          // Either end can be a client point ({ client }) instead.
          const end = (f) => (f.client ? { clientX: f.client[0], clientY: f.client[1] } : at(f));
          const from = end(m.from);
          const to = end(m.to);
          const mid = { clientX: (from.clientX + to.clientX) / 2, clientY: (from.clientY + to.clientY) / 2 };
          // The press can land on an element over the image instead (#2687).
          const down = m.pressOn ? byId(m.pressOn) : wrap;
          down.dispatchEvent(new MouseEvent('mousedown', Object.assign({ bubbles: true, button: 0 }, from)));
          window.dispatchEvent(new MouseEvent('mousemove', Object.assign({ bubbles: true }, mid)));
          window.dispatchEvent(new MouseEvent('mousemove', Object.assign({ bubbles: true }, to)));
          const up = m.outside ? document.body : wrap;
          up.dispatchEvent(new MouseEvent('mouseup', Object.assign({ bubbles: true, button: 0 }, to)));
          if (!m.outside) wrap.dispatchEvent(new MouseEvent('click', Object.assign({ bubbles: true, button: 0 }, to)));
        }
        transform.push(byId('canvas').style.transform);
        api.postMessage({
          type: 'test:gestured', tag: m.tag, width: r.width, height: r.height, prevented: prevented, transform,
          point: point && [point.clientX, point.clientY], rect: [r.left, r.top, r.width, r.height],
        });
        return;
      }
      if (!m || (m.type !== 'test:drive' && m.type !== 'test:probe')) return;
      if (m.type === 'test:probe') {
        const r = byId('canvas').getBoundingClientRect();
        const point = {
          bubbles: true,
          button: 0,
          // Halfway across and down unless the test names fractions of the
          // width and height.
          clientX: m.client ? m.client[0] : r.left + r.width * (typeof m.fx === 'number' ? m.fx : 0.5),
          clientY: m.client ? m.client[1] : r.top + r.height * (typeof m.fy === 'number' ? m.fy : 0.5),
        };
        // A press, a release and the click, as a user's click arrives.
        const wrap = document.querySelector('.canvas-wrap');
        wrap.dispatchEvent(new MouseEvent('mousedown', point));
        wrap.dispatchEvent(new MouseEvent('mouseup', point));
        wrap.dispatchEvent(new MouseEvent('click', point));
        api.postMessage({
          type: 'test:probed', tag: m.tag, width: r.width, height: r.height,
          point: [point.clientX, point.clientY], rect: [r.left, r.top, r.width, r.height],
        });
        return;
      }
      // A width change is fitted by the page's ResizeObserver, whenever the
      // browser delivers it: the report waits until the page says it has
      // fitted the rails and the plot to the sizes they now have (#1043).
      let resized = false;
      // An action that cannot be taken (no such element) is reported back
      // as the report's failure, not left for the test to time out on.
      const failed = (e) => api.postMessage({ type: 'test:state', tag: m.tag, error: String((e && e.stack) || e) });
      try {
        for (const a of m.actions) {
          // A GRIB message, drawn from the list as a user would (#2293).
          if ('message' in a) { drawMessage(a.message); continue; }
          // A control with no id (a slice stepper) is named by a selector.
          const el = a.selector ? document.querySelector(a.selector) : a.id === 'body' ? document.body : byId(a.id);
          if (!el) throw new Error('no ' + (a.selector || '#' + a.id));
          // A disclosure opens the way a click on its summary opens it.
          if ('open' in a) { if (el.open !== a.open) el.querySelector('summary').click(); continue; }
          if ('pointerFocus' in a) {
            window.focus();
            el.focus({ focusVisible: false });
            continue;
          }
          if ('focus' in a) {
            // As the Tab key moves focus: the page has focus, and the focus is
            // keyboard-visible whatever the pointer did last, so a ring shows.
            window.focus();
            el.focus({ focusVisible: true });
            continue;
          }
          // A button pressed as a user presses it.
          if ('click' in a) { el.click(); continue; }
          // A press of the left button at its middle, with the release and
          // the click a user's press makes, for a page that listens for the
          // press as well (#2731): el.click() fires the click alone.
          if ('press' in a) {
            const r = el.getBoundingClientRect();
            const at = { bubbles: true, cancelable: true, button: 0, clientX: r.left + r.width / 2, clientY: r.top + r.height / 2 };
            for (const type of ['mousedown', 'mouseup', 'click']) el.dispatchEvent(new MouseEvent(type, at));
            continue;
          }
          // The page scrolled until the element is at the top of the window.
          if ('scroll' in a) { el.scrollIntoView({ block: 'start' }); continue; }
          // A wheel turned over the element, at its middle. Whether the page
          // canceled it, so the browser would not also scroll the page, is
          // reported as wheelPrevented.
          if ('wheelY' in a) {
            const r = el.getBoundingClientRect();
            wheelPrevented = !el.dispatchEvent(new WheelEvent('wheel', {
              bubbles: true, cancelable: true, deltaY: a.wheelY, ctrlKey: !!a.ctrlKey,
              clientX: r.left + r.width / 2, clientY: r.top + r.height / 2,
            }));
            continue;
          }
          // An element the page hid shown again (#2731), for a state the
          // page reaches only on another file.
          if ('unhide' in a) { el.hidden = false; continue; }
          // A narrower or wider panel, as a user drags its edge.
          if ('width' in a) { el.style.width = a.width; resized = true; continue; }
          // An element taken out of the layout and put back. Not
          // waited on and no resize is nudged, so the page is left to notice.
          if ('display' in a) { el.style.display = a.display; continue; }
          // Keys typed into a field, one at a time, as a user types them. Unlike
          // setting the value, this keeps text a number field cannot parse
          // (1e999, a lone minus sign) in the field: its value reads '' and
          // validity.badInput is set. An empty string is the Delete key. The
          // page fires what the keys fire and nothing more: no change, no blur.
          if ('keys' in a) {
            if (document.activeElement !== el) { el.focus(); el.select(); }
            if (a.keys === '') document.execCommand('delete');
            else for (const ch of a.keys) document.execCommand('insertText', false, ch);
            continue;
          }
          // Text pasted into a field: a paste event carrying it goes to the
          // field, and if the page leaves it alone the text is inserted, as the
          // browser does by default. Then the change a user's Tab would fire.
          if ('paste' in a) {
            el.focus();
            el.select();
            const data = new DataTransfer();
            data.setData('text/plain', a.paste);
            const ev = new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true });
            if (el.dispatchEvent(ev)) document.execCommand('insertText', false, a.paste);
            el.dispatchEvent(new Event('change', { bubbles: true }));
            continue;
          }
          // Leaving the field, as Tab does: the browser fires a change only if
          // the value differs from when it was entered.
          if ('blur' in a) { el.blur(); continue; }
          // A key pressed in it. Whether the page canceled it is reported
          // as keyPrevented. A script's key press does not do what the
          // browser does for a user's (Enter presses no button), so a test
          // presses the button itself after.
          if ('key' in a) {
            keyPrevented = !el.dispatchEvent(new KeyboardEvent('keydown', { key: a.key, bubbles: true, cancelable: true }));
            continue;
          }
          if ('type' in a) {
            el.focus();
            el.select();
            document.execCommand('insertText', false, a.type);
          } else if ('checked' in a) el.checked = a.checked; else el.value = String(a.value);
          // A color picker fires \`input\` as the color is chosen, and the
          // panel marks the color as the user's on it (#1340).
          if (el.type === 'color') el.dispatchEvent(new Event('input', { bubbles: true }));
          el.dispatchEvent(new Event('change', { bubbles: true }));
        }
      } catch (e) {
        failed(e);
        return;
      }
      const send = () => {
        let state;
        try { state = report(); } catch (e) {
          failed(e);
          return;
        }
        api.postMessage({ type: 'test:state', tag: m.tag, state });
      };
      if (resized) whenFitted(send); else send();
    });
  })();
`;

/** The page with the driver ahead of the panel's script, under its nonce. */
function withDriver(html: string, presetState?: unknown): string {
  const nonce = /<script nonce="([^"]+)"/.exec(html);
  assert.ok(nonce, "the panel script carries a nonce");
  // The saved state a page opened again after a reload finds (#1065), as
  // JSON a script can hold: `<` escaped so it cannot close the tag.
  const preset = presetState === undefined
    ? ""
    : `window.__fieldglassPresetState = ${JSON.stringify(presetState).replace(/</g, "\\u003c")};\n`;
  return html.replace("</head>", `<script nonce="${nonce[1]}">${preset}${DRIVER}</script>\n</head>`);
}

/** Where a click or a wheel landed, as client coordinates of the page, and
 *  the image's box (left, top, width, height) as the page had it then. */
export interface Pointed {
  point: [number, number];
  rect: [number, number, number, number];
}

/** What a test asks of the page's stand-in clipboard (`RealPanel.clipboard`). */
export type ClipboardStandInOp =
  | {
      op: "install";
      /** What `document.hasFocus()` answers to begin with. */
      focused: boolean;
      /** How many of the next writes take the page's focus away as they
       *  are made, and so are refused, as VS Code can as it reveals the
       *  panel. */
      blurOnWrite?: number;
      /** How long after each such write the focus comes back; never when
       *  left out. */
      refocusMs?: number;
      /** The message a write made with the focus is refused with, as an
       *  `Error`. Left out, such a write succeeds. */
      error?: string;
    }
  | { op: "focus" }
  | { op: "record" };

/** What the page's stand-in clipboard saw since it was installed. Times are
 *  milliseconds since then, by the page's clock. */
export interface ClipboardStandInRecord {
  /** What `document.hasFocus()` answers now. */
  focused: boolean;
  /** Each write, in order: when, whether the page had the focus as it was
   *  made (after any `blurOnWrite` took it), the types written, and the
   *  PNG's size (`null` until read). */
  writes: { at: number; focused: boolean; types: string[]; bytes: number | null }[];
  /** Each time the stand-in gave the page the focus. */
  focusedAt: number[];
}

export interface RealPanel {
  /** What the page sent the provider, oldest first. */
  received: Msg[];
  /** What the provider posted to the page, oldest first. */
  sent: Msg[];
  /** Set controls as a user would, then read the page back. */
  drive(
    actions: Array<{
      /** The control's id; or `selector`, for one with no id. */
      id?: string;
      selector?: string;
      value?: string | number;
      /** Text typed into the field with the keyboard, in place of its value. */
      type?: string;
      /** Keys typed one at a time, with no change or blur fired for them; an empty string is Delete. */
      keys?: string;
      /** Text pasted into the field, as a paste event carries it. */
      paste?: string;
      /** Leave the field. */
      blur?: boolean;
      /** Press this key in the field. */
      key?: string;
      checked?: boolean;
      open?: boolean;
      focus?: boolean;
      /** Focus it as a click of the mouse leaves it: focused, with no ring,
       *  as the browser keeps a ring for the keyboard (#2678). Where the
       *  browser does not read `focusVisible`, this is `focus`. */
      pointerFocus?: boolean;
      /** Click it, as a user presses a button. */
      click?: boolean;
      /** Press and release the left button at its middle, firing the press,
       *  the release and the click. */
      press?: boolean;
      /** Clear its `hidden` attribute. */
      unhide?: boolean;
      /** Scroll the page until it is at the top of the window. */
      scroll?: boolean;
      /** Turn the mouse wheel this far over it, with Ctrl held if `ctrlKey`. */
      wheelY?: number;
      ctrlKey?: boolean;
      width?: string;
      /** `none` takes it out of the layout, an empty string puts it back. */
      display?: string;
      /** Draw GRIB message `n` from the editor's list as a user does
       *  (#2293): its row's button when it has one of its own, or else the
       *  sliders of its group, which must be the group drawn. */
      message?: number;
    }>,
  ): Promise<PageState>;
  /** Click the middle of the image, as a user reads the value there, or the
   *  point `fy` of the way down it and `fx` of the way across. Resolves once
   *  the page has sent the click; the reply comes after. */
  probe(fy?: number, fx?: number): Promise<Pointed>;
  /** Click the page at the client point `client`, wherever the image is
   *  now (#1228). */
  probeAt(client: [number, number]): Promise<Pointed>;
  /** Turn the mouse wheel by `deltaY` over the point `at` of the image, as
   *  fractions of its width and height from the top left, or over the client
   *  point `{ client }` of the page, wherever the image is now (#1228).
   *  Resolves to where it turned, where the image was, whether the page
   *  canceled the wheel (one it lets through scrolls the page, #1269), and
   *  the image's preview transform before and after the turn: a wheel the
   *  page takes as a zoom changes it (#1257). */
  wheel(
    at: [number, number] | { client: [number, number] },
    deltaY: number,
  ): Promise<Pointed & { prevented: boolean; transform: [string, string] }>;
  /** Drag the image with the left button from `from` to `to`, fractions as
   *  for `wheel`, ending with the click a browser fires on release. With
   *  `outside`, the button comes up off the image, and no click follows.
   *  Either end can be a client point of the page instead (#1228). With
   *  `pressOn`, the press is fired on the element of that id, as a press
   *  on something over the image (#2687). */
  drag(
    from: [number, number] | { client: [number, number] },
    to: [number, number] | { client: [number, number] },
    outside?: boolean,
    pressOn?: string,
  ): Promise<void>;
  /** Post `m` to the page as the provider would. */
  post(m: Msg): Promise<void>;
  /** Have the page post `m` to the provider exactly as given, unnumbered
   *  unless `m.page` says otherwise, as a page this panel showed before
   *  would have posted it (#1202). Resolves once the provider has heard it. */
  sendAsPage(m: Msg): Promise<void>;
  /** Deliver `m` to the page's listeners from `origin`, or from the page's
   *  own origin when it is null, as a message event another frame would
   *  raise (#1809). Resolves once the listeners have run. */
  deliverFrom(origin: string | null, m: Msg): Promise<void>;
  /** Every control on the page, by id (radio groups as `radio:<name>`). */
  controls(): Promise<Record<string, string | boolean>>;
  /** What the page last saved with `setState`, which VS Code keeps through
   *  a window reload (#1065); `null` for nothing. */
  saved(): Promise<unknown>;
  /** Resolves once a timer of `ms` the page sets now has fired: after every
   *  shorter wait the page started before it, such as a wheel settling,
   *  however much a hidden page's timers are held back. */
  pageTimer(ms: number): Promise<void>;
  /** Fire the page's window resize handler with nothing resized. */
  refit(): Promise<void>;
  /** The page's stand-in clipboard and window focus (#2343), for a test of
   *  Copy Image that doesn't depend on the display giving the window the
   *  focus. `install` puts them in place (once; again starts over) with the
   *  focus as `focused`; `focus` gives the page the focus now; `record`
   *  only reads. Resolves to what the stand-in saw, read in the same task
   *  as the op, so after `focus` it holds no write the focus led to. */
  clipboard(op: ClipboardStandInOp): Promise<ClipboardStandInRecord>;
  /** What the page draws in the current theme (#1056): see \`themeProbe\`. */
  theme(spec: ThemeSpec): Promise<ThemeState>;
  /** Move every enabled control off its value, as a user would. `values`
   *  chooses a control's value; `skip` leaves controls alone. */
  perturb(
    skip: string[],
    values: Record<string, string | number>,
  ): Promise<{ moved: string[]; stuck: string[]; unknown: string[] }>;
  /** Wait for the provider to post a message matching `pred`, after `from`. */
  waitSent(pred: (m: Msg) => boolean, from: number, what: string): Promise<Msg>;
  /** Write the panel again the way an imported colormap does, which reloads
   *  the page from its HTML and restores its saved state. */
  rebuild(): void;
  /** Hide the panel's tab behind another editor and show it again, as a user
   *  switching tabs does. The panel keeps no context while hidden, so the page
   *  is loaded again from the HTML the provider last wrote, and restores its
   *  saved state. Resolves once the panel is visible again.
   *
   *  The page is hidden only once it has read everything already posted to
   *  it, as a user switches tabs after seeing the picture (#1579). A
   *  `waitSent` resolves when the provider posts an answer, before the page
   *  reads it; a page hidden with an answer still on its way saves the
   *  picture before it and asks for that one first when shown again (#1427),
   *  so the first answer after the show would be of the earlier picture. A
   *  test that means to hide the page before an answer arrives keeps it back
   *  with `hold`. */
  hideShow(): Promise<void>;
  /** Give this panel focus in its own column, as a click on its tab does.
   *  `workbench.action.focusActiveEditorGroup` focuses whichever group is
   *  active, which can hold another editor an earlier test left open
   *  (#1257). */
  takeFocus(): void;
  /** The editor column the panel is in, as `WebviewPanel.viewColumn`. */
  column(): vscode.ViewColumn | undefined;
  /** Whether the panel is on screen, as `WebviewPanel.visible`. */
  visible(): boolean;
  /** `WebviewPanel.reveal` in `column`. */
  reveal(column: vscode.ViewColumn, preserveFocus: boolean): void;
  /** The page as the provider last wrote it, driver included. */
  html(): string;
  /** The panel's tab title, as the provider last set it. */
  title(): string;
  /** Run `cb` once, as the provider next writes the page, before the new page
   *  can send anything. */
  onNextWrite(cb: () => void): void;
  /** Keep back what the provider posts that `pred` accepts, as if it were
   *  still on its way. `deliver` posts the held messages `which` accepts, in
   *  order, and keeps holding; `release` posts the rest and stops. Held
   *  messages are in `sent` only once delivered. */
  hold(pred: (m: Msg) => boolean): {
    held: Msg[];
    deliver: (which: (m: Msg) => boolean) => Promise<void>;
    release: () => Promise<void>;
  };
  dispose(): void;
}

/** The requests of each kind a test waits on, and what the host answers them
 *  with. A newer request of a kind supersedes an older one. */
const EXCHANGES = {
  render: { requests: ["ready", "rerenderRequest"], answers: ["gridReady", "gridError"] },
  overlay: { requests: ["overlayRequest"], answers: ["overlayReady", "overlayError"] },
  vector: { requests: ["vectorRequest"], answers: ["vectorResult"] },
};

/** The answer to the last request of `kind` the page made since `from` in
 *  `panel.received`, once at least `asks` of them were made and `ready` (if
 *  given) accepts the last.
 *
 *  The host answers only the newest request of a kind from a panel: one made
 *  while an older is being worked on supersedes it, and the older answer is
 *  dropped (#1060). An older answer can still arrive if it was made before the
 *  newer request came. So "the next answer" may be a stale one, and "one
 *  answer per request" may never come; wait for the answer whose `seq` is the
 *  last request's. `from` is `marked(panel)` taken before the requests: a page
 *  loaded again numbers its requests afresh (#1810), so only what came after
 *  it is looked at. */
export async function answerTo(
  kind: keyof typeof EXCHANGES,
  panel: RealPanel,
  from: Mark,
  what: string,
  asks = 1,
  ready?: (last: Msg) => boolean,
): Promise<Msg> {
  const { requests, answers } = EXCHANGES[kind];
  return waitUntil(() => {
    const made = panel.received.slice(from.received).filter((m: Msg) => m && requests.includes(m.type));
    const last = made[made.length - 1];
    if (made.length < asks || (ready && !ready(last))) return undefined;
    return panel.sent.slice(from.sent).find((m: Msg) => m && answers.includes(m.type) && m.seq === last.seq);
  }, what);
}

/** {@link answerTo} for a render: `gridReady` or `gridError`. */
export function answerToRender(
  panel: RealPanel,
  from: Mark,
  what: string,
  asks = 1,
  ready?: (last: Msg) => boolean,
): Promise<Msg> {
  return answerTo("render", panel, from, what, asks, ready);
}

/** How many messages `panel` has received and sent so far. */
export interface Mark {
  received: number;
  sent: number;
}

/** Where `panel`'s messages stand now, for `answerTo`. */
export function marked(panel: RealPanel): Mark {
  return { received: panel.received.length, sent: panel.sent.length };
}

export async function waitUntil<T>(get: () => T | undefined, what: string, ms = 15_000): Promise<T> {
  const until = Date.now() + ms;
  for (;;) {
    const got = get();
    if (got !== undefined) return got;
    if (Date.now() > until) throw new Error(`timed out waiting for ${what}`);
    await new Promise((r) => setTimeout(r, 20));
  }
}

/** Pass every page written to `webview` through `edit` on its way in, then
 *  call `written`. */
export function interceptHtml(webview: vscode.Webview, edit: (html: string) => string, written?: () => void): void {
  let proto = Object.getPrototypeOf(webview);
  let html: PropertyDescriptor | undefined;
  while (proto && !(html = Object.getOwnPropertyDescriptor(proto, "html"))) {
    proto = Object.getPrototypeOf(proto);
  }
  assert.ok(html?.get && html.set, "the webview's html is an accessor");
  const { get, set } = html;
  Object.defineProperty(webview, "html", {
    configurable: true,
    get: () => get.call(webview),
    set: (v: string) => {
      set.call(webview, edit(v));
      written?.();
    },
  });
}

/** Run `open`, which makes `p` create one render panel, and hand back that real
 *  panel with the driver on its page and both directions recorded. An `open`
 *  that returns a promise is a click on a real page, whose message reaches the
 *  provider later: the panel is waited for. */
export async function openReal(
  p: FieldglassEditorProvider,
  open: () => void | Promise<void> | Thenable<unknown>,
  // Where the panel comes from: one the provider creates (a render panel, or
  // a Zarr store's page), or the editor VS Code opens on a file, whose page
  // is the map with the file's contents beside it (#1055).
  from: "panel" | "editor" = "panel",
  // `presetState`: the state VS Code hands back to a webview it opens again
  // after a window reload (#1065), which the page finds already saved.
  opts: { presetState?: unknown } = {},
): Promise<RealPanel> {
  const received: Msg[] = [];
  const sent: Msg[] = [];
  // Where in `received` the page's latest load starts: it is written, or
  // shown again after it was hidden. Its `ready` says it has loaded.
  let loadFrom = 0;
  let made: vscode.WebviewPanel | undefined;
  let nextWrite: (() => void) | undefined;
  let holding: ((m: Msg) => boolean) | undefined;
  const held: Msg[] = [];
  let deliver: ((m: Msg) => Thenable<boolean>) | undefined;
  const origCreate = vscode.window.createWebviewPanel;
  const origResolve = p.resolveCustomEditor;
  const instrument = (panel: vscode.WebviewPanel): vscode.WebviewPanel => {
    const webview = panel.webview;
    // The provider writes the page through `html`; the driver goes in on the way.
    interceptHtml(webview, (html) => withDriver(html, opts.presetState), () => {
      // A page written anew loads from here (see `ask`).
      loadFrom = received.length;
      const cb = nextWrite;
      nextWrite = undefined;
      cb?.();
    });
    const post = webview.postMessage.bind(webview);
    deliver = (m: Msg) => {
      sent.push(m);
      return post(m);
    };
    webview.postMessage = (m: Msg) => {
      if (holding?.(m)) {
        held.push(m);
        return Promise.resolve(true);
      }
      sent.push(m);
      return post(m);
    };
    webview.onDidReceiveMessage((m) => received.push(m));
    // A hidden page is torn down (`retainContextWhenHidden: false`) and loads
    // again when it is shown, by any means: a click on its tab, `reveal`, the
    // editor in front of it closing. What it says after it was hidden is the
    // next load's, so `ask` waits for that load's `ready`. On VS Code 1.85
    // the `postMessage` of a question posted before it never settles, which
    // hung every Compare With… test (#2682).
    panel.onDidChangeViewState(() => {
      if (!panel.visible) loadFrom = received.length;
    });
    made = panel;
    return panel;
  };
  if (from === "editor") {
    p.resolveCustomEditor = (document, panel) => {
      // Only the first: a render panel the editor opens is not this one.
      if (!made) instrument(panel);
      return origResolve.call(p, document, panel);
    };
  } else {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (vscode.window as any).createWebviewPanel = (...args: Parameters<typeof origCreate>) =>
      instrument(origCreate.apply(vscode.window, args));
  }
  try {
    const opening = open();
    if (opening) {
      await opening;
      await waitUntil(() => made, "the render panel");
    }
  } finally {
    vscode.window.createWebviewPanel = origCreate;
    p.resolveCustomEditor = origResolve;
  }
  const panel = made;
  assert.ok(panel, "a render panel was created");
  // The builder `trackRenderPanel` keeps for this panel: what an imported
  // colormap runs to write every open panel again.
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const builders = (p as any)._renderPanelBuilders as Map<unknown, () => void>;
  const build = builders.get(panel);
  assert.ok(build, "the panel is tracked for rebuilds");
  let tag = 0;
  // A question for the page, posted once the page has loaded. On VS Code
  // 1.85 a message posted to a page still loading can go unanswered, and
  // the test would wait on it until it timed out (#2125).
  const loaded = () =>
    waitUntil(() => (received.slice(loadFrom).some((m) => m && m.type === "ready") ? true : undefined), "the page loaded");
  const ask = async (m: Msg): Promise<void> => {
    await loaded();
    await panel.webview.postMessage(m);
  };
  const gesture = async (m: Msg): Promise<Msg> => {
    const mine = ++tag;
    await ask({ ...m, tag: mine });
    const reply = await waitUntil(
      () => received.find((r) => r.type === "test:gestured" && r.tag === mine),
      `the page's gesture ${mine}`,
    );
    assert.ok(reply.width > 0 && reply.height > 0, "the image is laid out, so the gesture lands on it");
    return reply;
  };
  // The page's controls. Messages reach the page in the order posted, so the
  // reply also says the page has handled everything posted before it.
  const controls = async (): Promise<Record<string, string | boolean>> => {
    const mine = ++tag;
    await ask({ type: "test:controls", tag: mine });
    const reply = await waitUntil(
      () => received.find((m) => m.type === "test:controls" && m.tag === mine),
      `the page's controls ${mine}`,
    );
    return reply.controls;
  };
  const click = async (where: { fy?: number; fx?: number; client?: [number, number] }): Promise<Pointed> => {
    const mine = ++tag;
    await ask({ type: "test:probe", tag: mine, ...where });
    const reply = await waitUntil(
      () => received.find((m) => m.type === "test:probed" && m.tag === mine),
      `the page's click ${mine}`,
    );
    assert.ok(reply.width > 0 && reply.height > 0, "the image is laid out, so a click lands on it");
    return { point: reply.point, rect: reply.rect };
  };
  return {
    received,
    sent,
    drive: async (actions) => {
      const mine = ++tag;
      await ask({ type: "test:drive", tag: mine, actions });
      const reply = await waitUntil(
        () => received.find((m) => m.type === "test:state" && m.tag === mine),
        `the page's report ${mine}`,
      );
      // The driver's own failure, rather than a timeout that hides it.
      if (reply.error) throw new Error(`the page's report ${mine} failed: ${reply.error}`);
      return reply.state as PageState;
    },
    probe: async (fy?: number, fx?: number) => click({ fy, fx }),
    probeAt: async (client) => click({ client }),
    wheel: async (at, deltaY) => {
      const reply = await gesture(
        Array.isArray(at) ? { type: "test:wheel", at, deltaY } : { type: "test:wheel", client: at.client, deltaY },
      );
      return { point: reply.point, rect: reply.rect, prevented: reply.prevented, transform: reply.transform };
    },
    drag: async (from, to, outside, pressOn) => {
      await gesture({ type: "test:drag", from, to, outside: outside === true, pressOn: pressOn ?? null });
    },
    post: async (m) => {
      // Recorded in `sent` by the wrapper above, like the provider's own.
      await panel.webview.postMessage(m);
    },
    sendAsPage: async (m) => {
      const from = received.length;
      const wire = JSON.stringify(m);
      await ask({ type: "test:send", message: m });
      // The provider's handler and this recorder hear the same event.
      await waitUntil(
        () => (received.slice(from).some((r) => JSON.stringify(r) === wire) ? true : undefined),
        `the page's ${m.type}`,
      );
    },
    deliverFrom: async (origin, m) => {
      const mine = ++tag;
      await ask({ type: "test:deliver", tag: mine, origin, message: m });
      await waitUntil(
        () => received.find((r) => r.type === "test:delivered" && r.tag === mine),
        `the page's delivery ${mine}`,
      );
    },
    controls,
    saved: async () => {
      const mine = ++tag;
      await ask({ type: "test:saved", tag: mine });
      const reply = await waitUntil(
        () => received.find((m) => m.type === "test:saved" && m.tag === mine),
        `the page's saved state ${mine}`,
      );
      return reply.saved;
    },
    theme: async (spec) => {
      const mine = ++tag;
      await ask({ type: "test:theme", tag: mine, spec });
      const reply = await waitUntil(
        () => received.find((m) => m.type === "test:theme" && m.tag === mine),
        `the page's theme report ${mine}`,
      );
      if (reply.error) throw new Error(`the page's theme report ${mine} failed: ${reply.error}`);
      return reply.state as ThemeState;
    },
    pageTimer: async (ms) => {
      const mine = ++tag;
      await ask({ type: "test:timer", tag: mine, ms });
      await waitUntil(
        () => received.find((m) => m.type === "test:timer" && m.tag === mine),
        `the page's timer ${mine}`,
        60_000,
      );
    },
    refit: async () => {
      const mine = ++tag;
      await ask({ type: "test:refit", tag: mine });
      await waitUntil(() => received.find((m) => m.type === "test:refit" && m.tag === mine), `the page's refit ${mine}`);
    },
    clipboard: async (op) => {
      const mine = ++tag;
      await ask({ type: "test:clipboard", tag: mine, ...op });
      const reply = await waitUntil(
        () => received.find((m) => m.type === "test:clipboard" && m.tag === mine),
        `the page's clipboard record ${mine}`,
      );
      return reply.record as ClipboardStandInRecord;
    },
    perturb: async (skip, values) => {
      const mine = ++tag;
      await ask({ type: "test:perturb", tag: mine, skip, values });
      const reply = await waitUntil(
        () => received.find((m) => m.type === "test:perturbed" && m.tag === mine),
        `the page's perturbation ${mine}`,
      );
      return { moved: reply.moved, stuck: reply.stuck, unknown: reply.unknown };
    },
    waitSent: (pred, from, what) =>
      waitUntil(() => sent.slice(from).find(pred), what).catch((err: Error) => {
        // Say what did arrive, which is usually the reason.
        const got = sent.slice(from).map((m) => (m.error ? `${m.type}: ${m.error}` : m.type));
        throw new Error(`${err.message}; the provider sent [${got.join(", ")}]`);
      }),
    rebuild: build,
    hideShow: async () => {
      // What the provider has posted is read before the page goes (#1579).
      await controls();
      const column = panel.viewColumn;
      const doc = await vscode.workspace.openTextDocument({ content: "" });
      await vscode.window.showTextDocument(doc, { viewColumn: column, preview: false });
      await waitUntil(() => (panel.visible ? undefined : true), "the panel hidden");
      // Shown again, the page is loaded again (see `ask`).
      loadFrom = received.length;
      panel.reveal(column, false);
      await waitUntil(() => (panel.visible ? true : undefined), "the panel shown");
      await loaded();
      // The editor that hid it goes, unsaved.
      for (const group of vscode.window.tabGroups.all) {
        for (const tab of group.tabs) {
          if (tab.input instanceof vscode.TabInputText && tab.input.uri.toString() === doc.uri.toString()) {
            await vscode.window.tabGroups.close(tab, true);
          }
        }
      }
    },
    takeFocus: () => panel.reveal(panel.viewColumn, false),
    column: () => panel.viewColumn,
    visible: () => panel.visible,
    reveal: (column, preserveFocus) => panel.reveal(column, preserveFocus),
    html: () => panel.webview.html,
    title: () => panel.title,
    onNextWrite: (cb) => {
      nextWrite = cb;
    },
    hold: (pred) => {
      assert.ok(!holding, "one hold at a time");
      holding = pred;
      const post = async (which: (m: Msg) => boolean) => {
        const send = deliver;
        assert.ok(send, "the panel was made");
        const go = held.filter(which);
        held.splice(0, held.length, ...held.filter((m) => !go.includes(m)));
        for (const m of go) await send(m);
      };
      return {
        held,
        deliver: post,
        release: async () => {
          holding = undefined;
          await post(() => true);
        },
      };
    },
    dispose: () => panel.dispose(),
  };
}

/** An editor opened on a file, through a stand-in editor webview whose message
 *  handler the test calls the way the table's page does. */
export interface Editor {
  /** Send the provider a message as the table's page would: numbered as the
   *  page the provider last wrote (#1217), unless `m` carries its own `page`. */
  send(m: object): void;
  /** The editor page's HTML as the provider last wrote it. */
  html(): string;
  /** The webview options the provider set on the editor page. */
  options(): vscode.WebviewOptions;
  /** Every message the provider has posted to the editor page. */
  sent: Msg[];
  /** Post the `ready` the editor's page posts each time it is written. A
   *  map page (#1055) asks for its field again with it, and moves to the
   *  document's handle, as a render panel's page does; this stand-in page
   *  runs no script, so a test says when. */
  asksAgain(): void;
  /** The document the editor is open on. */
  document: FieldglassDocument;
  /** Close the editor tab, which drops the document's reader handle once no
   *  editor on it is left. */
  close(): void;
}

/** A render panel of its own on `variable` of the Zarr store at `store` (its
 *  first listed variable when not given), with the driver on its page, as a
 *  user opens one: Open Zarr Store, a pick from the store's list, then Open
 *  in New Panel. The store's page is closed once the panel is open, so the
 *  panel has the window to itself (#1055). */
export async function openStorePanel(p: FieldglassEditorProvider, store: vscode.Uri, variable?: string): Promise<RealPanel> {
  const page = await openStore(p, store, variable);
  try {
    await page.waitSent(isType("gridReady"), 0, "the store's first render");
    return await openReal(p, () => page.drive([{ id: "open-new-panel", click: true }]).then(() => undefined));
  } finally {
    page.dispose();
  }
}

/** Open the Zarr store at `store` as Open Zarr Store does, with the driver on
 *  its page, and draw `variable` (the store's first listed variable when not
 *  given) from the page's list as a user would. A store opens drawing its
 *  first variable (#2293); another is then picked from the list. A page that
 *  opens asking for a pick (#1055) is answered with one. */
export async function openStore(p: FieldglassEditorProvider, store: vscode.Uri, variable?: string): Promise<RealPanel> {
  const panel = await openReal(p, () => p.openZarrStore(store));
  const first = await panel.waitSent((m) => m && (m.type === "gridReady" || m.type === "gridError"), 0, "the store's first answer");
  const listed = (inventoryOf(panel.html())?.rows ?? []).filter((r) => r.draws !== null);
  const other = variable !== undefined && first.type === "gridReady" &&
    listed.find((r) => r.name === variable)?.draws !== first.slice?.variableIndex;
  if (other) {
    const index = listed.find((r) => r.name === variable)?.draws ?? undefined;
    assert.ok(index !== undefined, `the store lists ${variable}`);
    await panel.drive([{ selector: `#inventory button.inv-draw[data-variable-index="${index}"]`, click: true }]);
  } else if (first.type === "gridError" && first.choose === true) {
    // Read from the page, not the reader: the packaged smoke test loads this
    // file beside the package, and nothing here may load the checkout's
    // modules (#1869). The variables are numbered in the store's order, so
    // the first listed is the lowest number a row draws.
    const rows = (inventoryOf(panel.html())?.rows ?? []).filter((r) => r.draws !== null);
    const index = variable === undefined
      ? rows.reduce<number | undefined>((least, r) => (least === undefined || r.draws! < least ? r.draws! : least), undefined)
      : rows.find((r) => r.name === variable)?.draws ?? undefined;
    assert.ok(index !== undefined, `the store lists ${variable ?? "a variable"}`);
    await panel.drive([{ selector: `#inventory button.inv-draw[data-variable-index="${index}"]`, click: true }]);
  }
  return panel;
}

/** Open `file` in the editor. */
export async function openEditor(p: FieldglassEditorProvider, file: string): Promise<Editor> {
  const doc = (await p.openCustomDocument(
    vscode.Uri.file(file),
    {} as vscode.CustomDocumentOpenContext,
    new vscode.CancellationTokenSource().token,
  )) as FieldglassDocument;
  // Every listener the provider registers hears each message, as on a real
  // webview: the editor's own and, on a map page (#1055), its render panel's.
  const handlers: Array<(m: object) => void> = [];
  const sent: Msg[] = [];
  const onDispose: Array<() => void> = [];
  const editor = {
    webview: {
      html: "",
      options: {},
      cspSource: "vscode-webview:",
      asWebviewUri,
      onDidReceiveMessage: (cb: (m: object) => void) => {
        handlers.push(cb);
        return { dispose: () => undefined };
      },
      postMessage: (m: Msg) => {
        sent.push(m);
        return Promise.resolve(true);
      },
    },
    onDidDispose: (cb: () => void) => {
      onDispose.push(cb);
      return { dispose: () => undefined };
    },
    onDidChangeViewState: () => ({ dispose: () => undefined }),
    dispose: () => undefined,
  };
  await p.resolveCustomEditor(doc, editor as unknown as vscode.WebviewPanel);
  assert.ok(handlers.length > 0, "the editor registers a message handler");
  const send = (m: object) => { for (const h of handlers) h(m); };
  return {
    send: (m) => {
      // A render panel of its own for a message or a variable, as Open in
      // New Panel opens one. The file page's Render buttons that asked for
      // it are gone (#1055), and the tests that drive a panel open one so.
      const named = m as { type?: string; messageIndex?: number; variableIndex?: number };
      if (named.type === "decodeGrid" || named.type === "renderVariable") {
        openFieldPanel(p, doc, named);
        return;
      }
      send({ page: pageNumberOf(editor.webview.html), ...m });
    },
    asksAgain: () => send({ page: pageNumberOf(editor.webview.html), type: "ready", seq: 1 }),
    html: () => editor.webview.html,
    options: () => editor.webview.options,
    sent,
    document: doc,
    close: () => {
      for (const cb of onDispose.splice(0)) cb();
    },
  };
}

/** Open a render panel of its own on the document's message
 *  (`decodeGrid`) or variable (`renderVariable`), through the provider's own
 *  openers. A message that can't be drawn opens nothing. */
function openFieldPanel(
  p: FieldglassEditorProvider,
  doc: FieldglassDocument,
  m: { type?: string; messageIndex?: number; variableIndex?: number },
): void {
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const opener = p as any;
  if (m.type === "renderVariable") {
    opener.openNetcdfRenderPanel(doc, m.variableIndex);
    return;
  }
  const handle = opener._handlesByDoc.get(doc.uri.toString());
  const index = m.messageIndex;
  if (!handle || typeof index !== "number" || index < 0 || index >= handle.count()) return;
  const meta = handle.messageListing(index);
  if (meta.placement === "placed" || meta.placement === "unplaceable") opener.openRenderPanel(doc, meta, handle);
}

/** HTML text as a reader sees it: tags dropped, entities read, whitespace
 *  collapsed. */
function readText(html: string): string {
  return html
    .replace(/<[^>]*>/g, " ")
    .replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&amp;/g, "&")
    .replace(/\s+/g, " ")
    .trim();
}

/** The editor's list of a file's contents (#1055), read from the page's
 *  HTML: each section's dimension chips, and each row's name, its line under
 *  the name, the index its button draws (`null` for a row that can't be
 *  drawn), and the reason one can't be. `null` when the page has no list. */
export function inventoryOf(html: string): {
  label: string;
  sections: Array<{ id: string; chips: string[] }>;
  rows: Array<{ section: string; name: string; meta: string; draws: number | null; reason: string | null }>;
} | null {
  if (!html.includes('id="inventory"')) return null;
  const label = /<div class="inv-label">([\s\S]*?)<\/div>/.exec(html);
  const sections: Array<{ id: string; chips: string[] }> = [];
  const rows: Array<{ section: string; name: string; meta: string; draws: number | null; reason: string | null }> = [];
  const parts = html.split('<details class="inv-section" data-section="').slice(1);
  for (const part of parts) {
    const id = part.slice(0, part.indexOf('"'));
    const chips = /<ul class="inv-chips">([\s\S]*?)<\/ul>/.exec(part);
    sections.push({ id, chips: chips ? [...chips[1].matchAll(/<li>([\s\S]*?)<\/li>/g)].map((m) => readText(m[1])) : [] });
    for (const m of part.matchAll(/<li class="inv-row[^"]*">([\s\S]*?)<\/li>/g)) {
      const row = m[1];
      const name = /<span class="inv-name">([\s\S]*?)<\/span>/.exec(row);
      const meta = /<span class="inv-meta">([\s\S]*?)<\/span><\/(?:button|div)>/.exec(row);
      const draws = /<button type="button" class="inv-draw" data-(?:message|variable)-index="(\d+)"/.exec(row);
      const reason = /<div class="inv-reason">([\s\S]*?)<\/div>/.exec(row);
      // The sentence after the row's "Not drawn" marker (#2389), empty for a
      // row marked with no line.
      const said = reason ? /<span class="reason-text">([\s\S]*?)<\/span>/.exec(reason[1]) : null;
      rows.push({
        section: id,
        name: name ? readText(name[1]) : "",
        meta: meta ? readText(meta[1]) : "",
        draws: draws ? Number(draws[1]) : null,
        reason: reason ? (said ? readText(said[1]) : "") : null,
      });
    }
  }
  return { label: label ? readText(label[1]) : "", sections, rows };
}

/** The text a reader sees in the row named `name` of the editor's list
 *  (#1055), details included: tags dropped, entities read, whitespace
 *  collapsed. `undefined` when the page lists no such row. */
export function inventoryRowText(html: string, name: string): string | undefined {
  const named = `<span class="inv-name">${name.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;")}</span>`;
  const at = html.indexOf(named);
  if (at < 0) return undefined;
  return readText(html.slice(html.lastIndexOf("<li", at), html.indexOf("</li>", at)));
}

/** The number the provider wrote the page `html` with, which the page sends
 *  back on every message (#1202). A stand-in webview that posts what the page
 *  would has to carry it too, or the provider takes the message for a page it
 *  has replaced. */
export function pageNumberOf(html: string): number {
  const page = pageData(html).page;
  assert.ok(typeof page === "number", "the panel script is numbered");
  return page;
}

export const isType = (type: string) => (m: Msg) => m && m.type === type;
export const overlayTraffic = (m: Msg) =>
  m && ["overlayRequest", "contourRequest", "vectorRequest"].includes(m.type);
export const refusals = (m: Msg) =>
  m && ["overlayError", "contourError", "gridError"].includes(m.type);

/** A classic NetCDF (CDF-1) file, written by hand: `dims` by name and length,
 *  and float64 variables over them with text attributes, or float64 ones
 *  given as a number, in that order. A variable with `int` set is NC_INT
 *  (int32) instead of float64 (#1950). Enough of the format for a test file
 *  the editor opens like any other. */
export function classicNetcdf(
  dims: Array<[string, number]>,
  vars: Array<{ name: string; dims: string[]; attrs: Record<string, string | number>; values: number[]; int?: boolean }>,
): Buffer {
  const parts: Buffer[] = [];
  const int = (v: number) => {
    const b = Buffer.alloc(4);
    b.writeInt32BE(v);
    return b;
  };
  const name = (s: string) => {
    const text = Buffer.from(s, "utf8");
    return Buffer.concat([int(text.length), text, Buffer.alloc((4 - (text.length % 4)) % 4)]);
  };
  const header = (begins: number[]) => {
    const out: Buffer[] = [Buffer.from("CDF\x01", "latin1"), int(0)];
    out.push(int(0x0a), int(dims.length));
    for (const [n, len] of dims) out.push(name(n), int(len));
    out.push(int(0), int(0)); // no global attributes
    out.push(int(0x0b), int(vars.length));
    vars.forEach((v, k) => {
      out.push(name(v.name), int(v.dims.length));
      for (const d of v.dims) out.push(int(dims.findIndex(([n]) => n === d)));
      const attrs = Object.entries(v.attrs);
      out.push(int(0x0c), int(attrs.length));
      for (const [an, av] of attrs) {
        if (typeof av === "string") {
          out.push(name(an), int(2), name(av)); // NC_CHAR
        } else {
          const d = Buffer.alloc(8);
          d.writeDoubleBE(av);
          out.push(name(an), int(6), int(1), d); // NC_DOUBLE, one value
        }
      }
      out.push(int(v.int ? 4 : 6), int(v.values.length * (v.int ? 4 : 8)), int(begins[k])); // NC_INT or NC_DOUBLE
    });
    return Buffer.concat(out);
  };
  // The header's length does not depend on the offsets in it.
  let at = header(vars.map(() => 0)).length;
  const begins = vars.map((v) => {
    const b = at;
    at += v.values.length * (v.int ? 4 : 8);
    return b;
  });
  parts.push(header(begins));
  for (const v of vars) {
    const width = v.int ? 4 : 8;
    const data = Buffer.alloc(v.values.length * width);
    v.values.forEach((x, i) => (v.int ? data.writeInt32BE(x, i * 4) : data.writeDoubleBE(x, i * 8)));
    parts.push(data);
  }
  return Buffer.concat(parts);
}

/** An 8-bit RGB or RGBA PNG, non-interlaced, as canvas `toDataURL` writes. */
export function decodePng(png: Buffer): { width: number; height: number; rgba: Uint8Array } {
  assert.strictEqual(png.subarray(0, 8).toString("hex"), "89504e470d0a1a0a", "a PNG signature");
  let at = 8;
  let width = 0;
  let height = 0;
  let channels = 0;
  const idat: Buffer[] = [];
  while (at < png.length) {
    const length = png.readUInt32BE(at);
    const type = png.toString("ascii", at + 4, at + 8);
    const data = png.subarray(at + 8, at + 8 + length);
    if (type === "IHDR") {
      width = data.readUInt32BE(0);
      height = data.readUInt32BE(4);
      assert.strictEqual(data[8], 8, "8-bit samples");
      assert.ok(data[9] === 6 || data[9] === 2, `RGB or RGBA, got color type ${data[9]}`);
      channels = data[9] === 6 ? 4 : 3;
      assert.strictEqual(data[12], 0, "not interlaced");
    } else if (type === "IDAT") {
      idat.push(data);
    } else if (type === "IEND") {
      break;
    }
    at += 12 + length;
  }
  const raw = zlib.inflateSync(Buffer.concat(idat));
  const stride = width * channels;
  const rows = new Uint8Array(stride * height);
  for (let y = 0; y < height; y++) {
    const filter = raw[y * (stride + 1)];
    const line = raw.subarray(y * (stride + 1) + 1, (y + 1) * (stride + 1));
    for (let x = 0; x < stride; x++) {
      const a = x >= channels ? rows[y * stride + x - channels] : 0;
      const b = y > 0 ? rows[(y - 1) * stride + x] : 0;
      const c = x >= channels && y > 0 ? rows[(y - 1) * stride + x - channels] : 0;
      let v = line[x];
      if (filter === 1) v += a;
      else if (filter === 2) v += b;
      else if (filter === 3) v += Math.floor((a + b) / 2);
      else if (filter === 4) {
        const p = a + b - c;
        const pa = Math.abs(p - a);
        const pb = Math.abs(p - b);
        const pc = Math.abs(p - c);
        v += pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
      }
      rows[y * stride + x] = v & 0xff;
    }
  }
  const rgba = new Uint8Array(width * height * 4);
  for (let i = 0; i < width * height; i++) {
    for (let k = 0; k < 3; k++) rgba[i * 4 + k] = rows[i * channels + k];
    rgba[i * 4 + 3] = channels === 4 ? rows[i * channels + 3] : 255;
  }
  return { width, height, rgba };
}

/** A GRIB panel drawn from a copy of `fixture`, whose message can then be
 *  made to go: `gone()` writes the file over with two copies of it, so the
 *  message drawn matches two and the provider offers the messages to pick
 *  from (#959). Resolves once the panel's first render is sent; `gone`
 *  resolves once the page has the offer. */
export async function goneMessagePanel(fixture: string): Promise<{
  panel: RealPanel;
  gone(): Promise<void>;
  /** Write the file over with bytes that do not open, and open it again, so
   *  the panel has no file to read a pick from (#1508). Resolves once the
   *  panel has said so. */
  dropFile(): Promise<void>;
  close(): void;
}> {
  const p = await provider();
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fieldglass-gone-"));
  const file = path.join(dir, path.basename(fixture));
  const bytes = fs.readFileSync(fixture);
  fs.writeFileSync(file, bytes);
  let editor = await openEditor(p, file);
  const panel = await openReal(p, () => editor.send({ type: "decodeGrid", messageIndex: 0 }));
  await panel.waitSent(isType("gridReady"), 0, "the first render");
  return {
    panel,
    async gone() {
      editor.close();
      fs.writeFileSync(file, Buffer.concat([bytes, bytes]));
      editor = await openEditor(p, file);
      const from = panel.sent.length;
      // Any request now finds the message gone.
      await panel.drive([{ id: "flip-y", checked: !(await panel.controls())["flip-y"] }]);
      const refused = await panel.waitSent(isType("gridError"), from, "the refusal");
      assert.ok(refused.pickMessages, `the messages are offered: ${JSON.stringify(refused)}`);
      await panel.drive([]);
    },
    async dropFile() {
      editor.close();
      fs.writeFileSync(file, Buffer.alloc(0));
      const from = panel.sent.length;
      editor = await openEditor(p, file);
      await panel.waitSent(isType("gridError"), from, "the refusal of the file that does not open");
    },
    close() {
      panel.dispose();
      editor.close();
      fs.rmSync(dir, { recursive: true, force: true });
    },
  };
}

/** A Zarr v2 store with a time × level × lat × lon variable `t`: two axes to
 *  animate along besides the map's, which no committed fixture has. */
export function fourDimensionStore(root: string): void {
  fs.mkdirSync(root);
  fs.writeFileSync(path.join(root, ".zgroup"), JSON.stringify({ zarr_format: 2 }));
  const array = (name: string, dims: string[], shape: number[], values: number[], units: string) => {
    const dir = path.join(root, name);
    fs.mkdirSync(dir);
    fs.writeFileSync(
      path.join(dir, ".zarray"),
      JSON.stringify({
        zarr_format: 2,
        shape,
        chunks: shape,
        dtype: "<f4",
        compressor: null,
        fill_value: null,
        order: "C",
        filters: null,
      }),
    );
    fs.writeFileSync(path.join(dir, ".zattrs"), JSON.stringify({ _ARRAY_DIMENSIONS: dims, units }));
    const bytes = Buffer.alloc(values.length * 4);
    values.forEach((v, i) => bytes.writeFloatLE(v, i * 4));
    fs.writeFileSync(path.join(dir, shape.map(() => "0").join(".")), bytes);
  };
  array("lat", ["lat"], [3], [-10, 0, 10], "degrees_north");
  array("lon", ["lon"], [4], [0, 90, 180, 270], "degrees_east");
  array("time", ["time"], [2], [0, 1], "days since 2000-01-01");
  array("level", ["level"], [2], [1000, 500], "hPa");
  array("t", ["time", "level", "lat", "lon"], [2, 2, 3, 4], Array.from({ length: 48 }, (_, i) => 250 + i), "K");
  // The same axes with time second: a default kept by position would animate
  // `level` here.
  array("u", ["level", "time", "lat", "lon"], [2, 2, 3, 4], Array.from({ length: 48 }, (_, i) => i), "m s-1");
}

/** Hold every call to `p`'s drawing thread for one of `methods` until it is
 *  canceled or `release` is called. Other calls run as usual. */
export function holdCalls(p: FieldglassEditorProvider, methods: string[]): { held(): number; release(): void } {
  const offThread = p.offThread;
  const run = offThread.run;
  let release!: () => void;
  const released = new Promise<void>((resolve) => (release = resolve));
  let held = 0;
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  (offThread as any).run = async (...call: Parameters<typeof run>) => {
    if (!methods.includes(String(call[1]))) return run.apply(offThread, call);
    const signal = call[3];
    held += 1;
    await new Promise<void>((resolve) => {
      void released.then(resolve);
      signal?.addEventListener("abort", () => resolve(), { once: true });
    });
    signal?.throwIfAborted();
    return run.apply(offThread, call);
  };
  return {
    held: () => held,
    release: () => {
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      delete (offThread as any).run;
      release();
    },
  };
}

/** Run `act` with `methods` held, then press Cancel once `count` calls are
 *  held and wait for the canceled answer `answer` picks. With `unmarked`,
 *  any answer `answer` picks: one the provider does not mark canceled. */
export async function cancelDuring(
  panel: RealPanel,
  methods: string[],
  act: () => Promise<void>,
  answer: (m: Msg) => boolean,
  what: string,
  count = 1,
  unmarked = false,
): Promise<Msg> {
  const from = panel.sent.length;
  const hold = holdCalls(await provider(), methods);
  try {
    await act();
    await waitUntil(() => (hold.held() >= count ? true : undefined), `${what}: the request held`);
    await panel.drive([{ id: "cancel-work", click: true }]);
    const reply = await panel.waitSent((m: Msg) => answer(m) && (unmarked || m.canceled === true), from, `${what}: the canceled answer`);
    return reply;
  } finally {
    hold.release();
  }
}
